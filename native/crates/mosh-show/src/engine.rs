//! The show engine: one `AnalysisFrame` plus controller input in, one `RenderPlan` out.
//!
//! The order of the frame is the behaviour:
//!
//! 1. transitions advance with the playhead, before anything can replace them,
//! 2. control input is handled: manual launches are queued, lock, back to arrangement, parameters,
//! 3. how long each clip has played is counted on bar lines,
//! 4. builds are counted; `BUILD_START` starts a hold and `DROP` (or eight bars) ends it,
//! 5. automation runs unless it is locked: timed follow actions, `LEVEL_UP`/`DROP` launches, and
//!    autopilot's idle start,
//! 6. launches that came due are applied, before the arrangement is read, so a manual launch on a
//!    bar line wins over the clip the arrangement would have shown,
//! 7. the arrangement is read for every layer no Session launch has taken over,
//! 8. the plan: parameters resolved for this frame's level and beat pulse, plus the flash request.

use mosh_core::{
    ActiveTransition, AnalysisFrame, Clip, ClipId, ClipParams, ControlEvent, EffectKind, EventFlags,
    FollowAction, LaunchQuantize, LayerState, Project, RenderPlan, ShowMode, Transition,
    TransitionKind,
};
use rand_pcg::Pcg64;
use rand_pcg::rand_core::{Rng, SeedableRng};

use crate::arrangement;
use crate::energy;
use crate::mapping;
use crate::procedural;
use crate::session;

/// ppq tolerance for "the playhead reached a boundary". Frame phases are `f32`, so a boundary
/// derived from one carries about 1e-7 of a beat; 1e-4 beats (50 us at 120 BPM) absorbs that and
/// still fires a launch well inside one frame.
const EPS: f64 = 1e-4;

/// How many bars a `BUILD_START` holds automation before releasing it anyway.
pub const BUILD_HOLD_BARS: u32 = 8;

/// Autopilot rests when the short-term loudness has been under this many dB ...
const REST_BELOW_DB: f32 = -50.0;
/// ... for this long. The loudness is a 3 s average, so a stop before a drop never gets here: the
/// room has to be silent for about six seconds.
const REST_AFTER_S: f64 = 2.5;
/// Sound this loud ends the rest; the gap to `REST_BELOW_DB` keeps a noisy input from flapping.
const WAKE_ABOVE_DB: f32 = -44.0;
/// How long the picture takes to settle into the resting scene, and how long one is shown.
const REST_FADE_S: f64 = 6.0;
const REST_SCENE_S: f64 = 45.0;

/// The most datamosh Autopilot plays outside a drop, whatever the clip asks for: from about 0.5 up
/// the smear outlives the scene under it and every scene looks the same.
const MOSH_EVERYDAY_MAX: f32 = 0.35;
/// How much of that each level gets.
const MOSH_BY_LEVEL: [f32; 4] = [0.30, 0.60, 0.85, 1.0];
/// A drop plays at least this much on every clip that has any datamosh ...
const MOSH_DROP_MIN: f32 = 0.85;
/// ... for this many beats, and lets go of it over this many more.
const MOSH_DROP_HOLD_BEATS: f64 = 8.0;
const MOSH_DROP_FADE_BEATS: f64 = 16.0;

/// Bars a scene Autopilot just launched is safe from a change that is only about the level: a drop
/// raises the level for the next bars too, and each step used to replace the drop's scene.
const LEVEL_COOLDOWN_BARS: u32 = 4;

/// Autopilot would rather leave the energy it is after than show one of its last scenes again.
const RECENT_SCENES: usize = 6;

/// What a queued launch will do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Cell { layer: usize, scene: usize },
    Scene(usize),
    Stop(usize),
}

impl Action {
    /// The layer this action owns, if it owns one; `None` for a scene launch.
    fn layer(self) -> Option<usize> {
        match self {
            Action::Cell { layer, .. } => Some(layer),
            Action::Stop(layer) => Some(layer),
            Action::Scene(_) => None,
        }
    }

    fn is_scene(self) -> bool {
        matches!(self, Action::Scene(_))
    }
}

/// An open build: automated launches wait for the drop, for at most `BUILD_HOLD_BARS` bars.
#[derive(Clone, Copy, Debug)]
struct BuildHold {
    bars: u32,
}

/// Musical intent behind an automated `Autopilot` scene change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutoLaunchKind {
    Start,
    LevelUp,
    Drop,
    LevelDown,
    Breakdown,
    PhraseEvolve,
    SongStart,
    /// The music stopped: a calm scene until it comes back.
    Rest,
}

impl AutoLaunchKind {
    /// Must the scene match the moment even if it was on a minute ago? A drop on a still picture
    /// or a breakdown under a peak one is worse than a repeat.
    fn wants_exact_energy(self) -> bool {
        matches!(self, AutoLaunchKind::Drop | AutoLaunchKind::Breakdown | AutoLaunchKind::Rest)
    }
}

/// What a queued launch will do.
#[derive(Clone, Copy, Debug)]
struct Pending {
    action: Action,
    /// ppq the launch is due at.
    target_ppq: f64,
    /// ppq the launch was requested at, so a jump backwards can be noticed.
    since_ppq: f64,
    quantize: LaunchQuantize,
    manual: bool,
    auto_kind: Option<AutoLaunchKind>,
}

/// Outgoing clip runtime snapshot preserved for the duration of an active transition so the
/// renderer can keep animating the previous clip live while blending into the new one.
#[derive(Clone, Debug)]
struct FromClipRt {
    clip: ClipId,
    base: [f32; 8],
    seed: u64,
    manual_p: [Option<f32>; 8],
}

/// What one layer is doing.
#[derive(Clone, Debug)]
struct LayerRt {
    clip: Option<ClipId>,
    /// The scene the clip was launched from; `None` for an arrangement clip.
    scene: Option<usize>,
    /// Parameter positions 0..1 inside the current level's ranges.
    base: [f32; 8],
    /// The procedural seed behind `base` (`Clip.params.seed` for a fixed look).
    seed: u64,
    transition: Option<ActiveTransition>,
    /// Beat duration of the active transition (resolved at launch from clip or default transition).
    transition_beats: f32,
    /// Outgoing clip parameter/seed snapshot kept while `transition` is active.
    from_rt: Option<FromClipRt>,
    /// Bar boundaries the clip has been playing.
    bars_playing: u32,
    /// A Session launch holds this layer against the arrangement.
    overridden: bool,
    manual_p: [Option<f32>; 8],
    opacity: Option<f32>,
}

impl Default for LayerRt {
    fn default() -> Self {
        LayerRt {
            clip: None,
            scene: None,
            base: [0.0; 8],
            seed: 0,
            transition: None,
            transition_beats: 0.0,
            from_rt: None,
            bars_playing: 0,
            overridden: false,
            manual_p: [None; 8],
            opacity: None,
        }
    }
}

/// Maximum `bar_phase` past a bar boundary that still counts as arriving on the bar line when
/// `EventFlags::BAR` was not explicitly set (e.g. a dropped frame right after the downbeat,
/// versus a seek/jump that landed mid-bar).
const BAR_LINE_WINDOW: f32 = 0.15;

/// Which boundaries this frame crossed.
#[derive(Clone, Copy, Debug, Default)]
struct Boundary {
    bar: bool,
    /// True when this frame crossed a bar boundary and actually sits on/near that bar line
    /// (`EventFlags::BAR` or small `bar_phase`), rather than jumping straight into mid-bar.
    on_bar_line: bool,
}

impl Boundary {
    /// Bar lines come from the frame itself: the analysis' `BAR` flag, or the bar counter or phase
    /// moving, which keeps working when frames are dropped or flags are late. A frame that did not
    /// move forward (a stalled or repeated position) crosses nothing, so a repeated `BAR` flag
    /// cannot count the same bar twice.
    fn detect(prev: Option<&AnalysisFrame>, f: &AnalysisFrame) -> Boundary {
        let Some(prev) = prev else {
            let bar = f.events.contains(EventFlags::BAR);
            return Boundary { bar, on_bar_line: bar };
        };
        if f.ppq <= prev.ppq + EPS {
            return Boundary::default();
        }
        let has_bar_flag = f.events.contains(EventFlags::BAR);
        let bar = has_bar_flag || f.bar_index != prev.bar_index || f.bar_phase < prev.bar_phase;
        let on_bar_line = bar && (has_bar_flag || f.bar_phase < BAR_LINE_WINDOW);
        Boundary { bar, on_bar_line }
    }
}

/// The show: the project plus everything it has decided so far.
pub struct Show {
    project: Project,
    mode: ShowMode,
    rng: Pcg64,
    layers: Vec<LayerRt>,
    pending: Vec<Pending>,
    last: Option<AnalysisFrame>,
    build: Option<BuildHold>,
    locked: bool,
    bias: f32,
    /// The song under the playhead (Arrangement) or picked by `SelectSong`.
    song: Option<usize>,
    /// The scene the grid is on, for autopilot's advance.
    scene: Option<usize>,
    /// A strobe transition asked for a full-frame flash this frame.
    flash: bool,
    /// Ring buffer of recently played Autopilot scenes (oldest first, max 6) to avoid repeats.
    played_scenes: Vec<usize>,
    /// Musical intent of the most recent automated Autopilot launch.
    last_auto_kind: Option<AutoLaunchKind>,
    /// Dynamic accent multiplier (`0.0` at Level 1/Breakdown .. `1.0` at Peak/Drop) for secondary layers.
    accent_gain: f32,
    /// Continuous 0..1 musical tension accumulated during a `BUILD_START` ramp into the drop.
    build_tension: f32,
    /// Bars played since Autopilot last switched scenes; `None` before the first switch. Counted,
    /// not a bar number: the playhead goes back to bar 1 with every song.
    bars_since_switch: Option<u32>,
    /// Seconds the input has been silent.
    quiet_s: f64,
    /// The input is silent and Autopilot shows a calm scene; the seconds that scene has been on.
    resting: Option<f64>,
    /// Beats since the last drop; `None` once its datamosh has faded.
    drop_age: Option<f64>,
}

impl Show {
    /// A show from `p`, with the default procedural seed.
    pub fn new(p: Project) -> Show {
        Show::with_seed(p, procedural::DEFAULT_SEED)
    }

    /// A show whose procedural draws start from `seed`, so a set can be replayed exactly.
    pub fn with_seed(p: Project, seed: u64) -> Show {
        let layers = p.session.layers.len().max(p.arrangement.lanes.len());
        Show {
            mode: p.mode,
            project: p,
            rng: Pcg64::seed_from_u64(seed),
            layers: vec![LayerRt::default(); layers],
            pending: Vec::new(),
            last: None,
            build: None,
            locked: false,
            bias: 0.0,
            song: None,
            scene: None,
            flash: false,
            played_scenes: Vec::new(),
            last_auto_kind: None,
            accent_gain: 0.0,
            build_tension: 0.0,
            bars_since_switch: None,
            quiet_s: 0.0,
            resting: None,
            drop_age: None,
        }
    }

    pub fn mode(&self) -> ShowMode {
        self.mode
    }

    /// Change mode. Leaving Arrangement drops every Session override, and a queued launch is
    /// dropped with the mode it was requested in.
    pub fn set_mode(&mut self, mode: ShowMode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        self.project.mode = mode;
        self.pending.clear();
        if mode == ShowMode::Arrangement {
            for layer in &mut self.layers {
                layer.overridden = false;
            }
        }
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// Replace the project in place without restarting the show or retriggering playing clips.
    ///
    /// Currently playing layers keep their active clip, transition, follow timer, and arrangement
    /// override, while any edit to a playing clip's parameters, ranges, pulse depth, audio
    /// modulation, palette, seed, visualizer, effects, or layer blend/opacity takes effect on the
    /// very next `update()` frame.
    pub fn update_project(&mut self, mut project: Project) {
        let new_layers = project.session.layers.len().max(project.arrangement.lanes.len());
        let scene_count = project.session.scenes.len();
        let quantize_changed = project.session.quantize != self.project.session.quantize;

        // When a layer was removed, preserve surviving layers' runtime state by matching their
        // playing clip to the column/lane that still holds it instead of truncating the tail.
        if new_layers < self.layers.len() {
            let old_layers = std::mem::take(&mut self.layers);
            let mut used = vec![false; old_layers.len()];
            self.layers = (0..new_layers)
                .map(|new_idx| {
                    let matched = old_layers.iter().enumerate().position(|(old_idx, rt)| {
                        !used[old_idx]
                            && rt.clip.is_some_and(|id| {
                                project
                                    .session
                                    .scenes
                                    .iter()
                                    .any(|row| row.cells.get(new_idx) == Some(&Some(id)))
                                    || project
                                        .arrangement
                                        .lanes
                                        .get(new_idx)
                                        .is_some_and(|lane| lane.iter().any(|s| s.clip == id))
                            })
                    });
                    if let Some(old_idx) = matched {
                        used[old_idx] = true;
                        old_layers[old_idx].clone()
                    } else if new_idx < old_layers.len() && !used[new_idx] {
                        used[new_idx] = true;
                        old_layers[new_idx].clone()
                    } else {
                        LayerRt::default()
                    }
                })
                .collect();
        } else {
            self.layers.resize_with(new_layers, LayerRt::default);
        }

        self.pending.retain(|p| match p.action {
            Action::Cell { layer, scene } => layer < new_layers && scene < scene_count,
            Action::Scene(scene) => scene < scene_count,
            Action::Stop(layer) => layer < new_layers,
        });

        // If the performer changed LaunchQuantize (e.g. Phrase -> Now), retarget already-queued
        // launches immediately so they don't stay stuck waiting for the old boundary.
        if quantize_changed {
            let next_q = project.session.quantize;
            for pending in &mut self.pending {
                pending.quantize = next_q;
                if let Some(last) = self.last.as_ref() {
                    let bar_len = arrangement::bar_len_at(&project.arrangement.sig_map, last.ppq);
                    pending.since_ppq = last.ppq;
                    pending.target_ppq = session::next_boundary(next_q, last, bar_len);
                }
            }
        }

        for (layer_idx, state) in self.layers.iter_mut().enumerate() {
            // If the layer's authored opacity changed in the project (slider edit / undo / redo),
            // clear any stale live override so the updated project opacity takes effect at once.
            let old_opacity = self.project.session.layers.get(layer_idx).map(|l| l.opacity);
            let new_opacity = project.session.layers.get(layer_idx).map(|l| l.opacity);
            if old_opacity != new_opacity {
                state.opacity = None;
            }

            if let Some(id) = state.clip {
                let old_clip = self.project.clips.iter().find(|c| c.id == id);
                let new_clip = project.clips.iter().find(|c| c.id == id);
                match new_clip {
                    None => {
                        state.clip = None;
                        state.scene = None;
                        state.base = [0.0; 8];
                        state.seed = 0;
                        state.transition = None;
                        state.transition_beats = 0.0;
                        state.from_rt = None;
                        state.bars_playing = 0;
                        state.manual_p = [None; 8];
                    }
                    Some(nc) => {
                        if nc.follow != FollowAction::RandomProcedural {
                            state.base = authored_positions(nc);
                            state.seed = nc.params.seed;
                        } else if let Some(oc) = old_clip {
                            for i in 0..8 {
                                if (nc.params.p[i] - oc.params.p[i]).abs() > 1e-6 {
                                    state.base[i] = nc.params.p[i].clamp(0.0, 1.0);
                                }
                            }
                            if nc.params.seed != oc.params.seed {
                                state.seed = nc.params.seed;
                            }
                        } else {
                            state.base = authored_positions(nc);
                            state.seed = nc.params.seed;
                        }

                        // Drop manual parameter freezes on any slot whose authored value, range,
                        // pulse depth, or audio modulation was edited, while keeping untouched
                        // MIDI-CC overrides intact.
                        match old_clip {
                            Some(oc) => {
                                let pulse_changed = nc.pulse_depth != oc.pulse_depth;
                                for i in 0..8 {
                                    let p_changed = (nc.params.p[i] - oc.params.p[i]).abs() > 1e-6;
                                    let range_changed =
                                        (0..4).any(|lvl| nc.ranges[lvl][i] != oc.ranges[lvl][i]);
                                    let mod_changed = nc.param_mods[i] != oc.param_mods[i];
                                    if p_changed || range_changed || mod_changed || pulse_changed {
                                        state.manual_p[i] = None;
                                    }
                                }
                            }
                            None => {
                                state.manual_p = [None; 8];
                            }
                        }

                        // Keep the layer's scene pointer aligned if rows were moved or removed.
                        if let Some(sc) = state.scene
                            && session::cell(&project.session, layer_idx, sc) != Some(id)
                        {
                            state.scene = (0..scene_count)
                                .find(|&s| session::cell(&project.session, layer_idx, s) == Some(id));
                        }
                    }
                }
            }

            if let Some(tr) = state.transition
                && tr
                    .from
                    .is_some_and(|from_id| !project.clips.iter().any(|c| c.id == from_id))
            {
                state.transition = None;
                state.transition_beats = 0.0;
                state.from_rt = None;
            }
        }

        if self.scene.is_some_and(|s| s >= scene_count) {
            self.scene = None;
        }
        self.played_scenes.retain(|&s| s < scene_count);
        let max_songs = project.arrangement.songs.len().max(scene_count);
        if self.song.is_some_and(|s| s >= max_songs) {
            self.song = None;
        }

        project.mode = self.mode;
        self.project = project;
    }

    /// The song the show is in: the arrangement marker under the playhead in Arrangement mode,
    /// or the song last selected with `SelectSong`.
    pub fn song(&self) -> Option<usize> {
        self.song
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    /// Autopilot is showing a calm scene because nothing is playing.
    pub fn resting(&self) -> bool {
        self.resting.is_some()
    }

    /// One frame: what to draw, and whether a flash is wanted.
    pub fn update(&mut self, f: &AnalysisFrame, input: &[ControlEvent]) -> RenderPlan {
        let prev = self.last;
        let boundary = Boundary::detect(prev.as_ref(), f);
        let bar_len = arrangement::bar_len_at(&self.project.arrangement.sig_map, f.ppq);
        self.flash = false;

        // 1. Transitions advance with the playhead, before anything can replace them, so a
        //    transition created this frame starts at zero instead of jumping by the frame delta.
        self.advance_transitions(f, prev.as_ref());

        // 2. Control input next: a manual launch at this frame's bar line has to win over the
        //    automation and the arrangement that are about to run.
        for event in input {
            self.handle_control(*event, f, bar_len, boundary.on_bar_line);
        }
        let woke = self.note_silence(f, prev.as_ref());
        self.note_drop(f, prev.as_ref());
        let level = if self.resting() { 1 } else { self.effective_level(f) };

        // 3. Per-bar bookkeeping: how long each clip has played.
        if boundary.bar {
            self.bars_since_switch = self.bars_since_switch.map(|bars| bars.saturating_add(1));
            for layer in &mut self.layers {
                if layer.clip.is_some() {
                    layer.bars_playing = layer.bars_playing.saturating_add(1);
                }
            }
        }

        // 4. Builds: a build counts the bars that complete after it started, is released after
        //    `BUILD_HOLD_BARS` of them, and ends early on a drop or breakdown. A drop ends a build
        //    before the automation below runs, so the change the build held lands on the downbeat.
        if boundary.bar
            && let Some(build) = self.build.as_mut()
        {
            build.bars = build.bars.saturating_add(1);
            if build.bars >= BUILD_HOLD_BARS {
                self.build = None;
            }
        }
        if f.events.contains(EventFlags::BUILD_START) {
            self.build = Some(BuildHold { bars: 0 });
        }
        if f.events.intersects(EventFlags::DROP | EventFlags::BREAKDOWN) {
            self.build = None;
            self.build_tension = 0.0;
        } else if let Some(build) = self.build {
            let target = ((build.bars as f32 + f.bar_phase.clamp(0.0, 1.0)) / 4.0).clamp(0.0, 1.0);
            self.build_tension = self.build_tension.max(target);
        } else {
            self.build_tension = (self.build_tension - 0.08).max(0.0);
        }
        self.update_accent_gain(f, prev.as_ref(), level);

        // 5. Automation, unless the human has locked it.
        if self.resting() {
            self.rest(f, bar_len);
        } else if !self.locked {
            if woke {
                self.wake(f, bar_len, boundary, level);
            }
            if boundary.bar {
                self.timed_follows(f, bar_len, boundary.bar);
            }
            self.event_launches(f, bar_len, boundary, level);
            self.autopilot_start(f, bar_len, boundary, level);
        }

        // 6. Launches that came due, before the arrangement is read.
        self.apply_pending(f, bar_len, level);

        // 7. The arrangement, for the layers nobody has taken over.
        self.sync_arrangement(f, level);

        // 8. The plan.
        if self.mode == ShowMode::Arrangement {
            self.song = arrangement::song_at(&self.project.arrangement.songs, f.ppq);
        }
        let layers = (0..self.layers.len()).map(|i| self.layer_state(i, f, level)).collect();
        // A full-frame flash is wanted on a drop's downbeat, and when a strobe transition starts.
        // mosh-render's FlashLimiter decides whether the flash happens.
        let drop = f.events.contains(EventFlags::DROP) && f.events.contains(EventFlags::BAR);
        let flash_requested = drop || self.flash;
        self.last = Some(*f);
        RenderPlan { layers, flash_requested, events: f.events }
    }

    /// The level the ranges use: the analysis' level, or one from the biased intensity when the
    /// analysis has none.
    fn effective_level(&self, f: &AnalysisFrame) -> u8 {
        if f.level == 0 {
            mapping::level_from_intensity((f.intensity + self.bias).clamp(0.0, 1.0))
        } else {
            f.level.min(4)
        }
    }

    fn handle_control(
        &mut self,
        event: ControlEvent,
        f: &AnalysisFrame,
        bar_len: f64,
        on_bar_line: bool,
    ) {
        let quantize = self.project.session.quantize;
        match event {
            ControlEvent::LaunchClip { layer, scene } => {
                if layer < self.layers.len() && scene < self.project.session.scenes.len() {
                    self.queue(
                        Action::Cell { layer, scene },
                        true,
                        quantize,
                        f,
                        bar_len,
                        on_bar_line,
                    );
                }
            }
            ControlEvent::LaunchScene(scene) => {
                if scene < self.project.session.scenes.len() {
                    self.queue(Action::Scene(scene), true, quantize, f, bar_len, on_bar_line);
                }
            }
            ControlEvent::StopLayer(layer) => {
                if layer < self.layers.len() {
                    self.queue(Action::Stop(layer), true, quantize, f, bar_len, on_bar_line);
                }
            }
            ControlEvent::Lock(on) => self.locked = on,
            ControlEvent::BackToArrangement => {
                for layer in &mut self.layers {
                    layer.overridden = false;
                }
                // Automation that was queued for a layer which is no longer overridden is stale.
                self.pending.retain(|p| p.manual);
            }
            ControlEvent::SetParam { layer, index, value } => {
                if let Some(state) = self.layers.get_mut(layer)
                    && index < state.manual_p.len()
                {
                    state.manual_p[index] = Some(value);
                }
            }
            ControlEvent::SetOpacity { layer, value } => {
                if let Some(state) = self.layers.get_mut(layer) {
                    state.opacity = Some(value.clamp(0.0, 1.0));
                }
            }
            ControlEvent::IntensityBias(bias) => self.bias = bias.clamp(-1.0, 1.0),
            ControlEvent::SelectSong(index) => {
                self.song = Some(index);
                // Outside Arrangement mode the song is picked by launching its scene.
                if self.mode != ShowMode::Arrangement && index < self.project.session.scenes.len() {
                    self.queue(Action::Scene(index), true, quantize, f, bar_len, on_bar_line);
                }
            }
            ControlEvent::SetDefaultTransitionBeats(beats) => {
                self.project.session.default_transition.beats = beats.clamp(0.0, 64.0);
                self.project.session.use_default_transition = true;
            }
            ControlEvent::SetMasterEffect { kind, value } => {
                let device = self.project.master_effects.iter_mut().find(|fx| fx.kind == kind);
                if let Some(device) = device {
                    device.amount = value.clamp(0.0, 1.0);
                }
            }
            // Live performance controls handled directly by AppCore / RenderThread.
            ControlEvent::SetCrossfader(_)
            | ControlEvent::SetMasterOpacity(_)
            | ControlEvent::ToggleBlackout
            | ControlEvent::ToggleHold
            | ControlEvent::ToggleBypass(_)
            | ControlEvent::ToggleSolo(_)
            | ControlEvent::TapTempo => {}
        }
    }

    /// Queue a launch. A manual action replaces whatever was queued for its layer, and a manual
    /// scene launch replaces everything; automation never displaces a manual launch.
    fn queue(
        &mut self,
        action: Action,
        manual: bool,
        quantize: LaunchQuantize,
        f: &AnalysisFrame,
        bar_len: f64,
        on_bar_line: bool,
    ) {
        self.queue_with_kind(action, manual, None, quantize, f, bar_len, on_bar_line);
    }

    #[allow(clippy::too_many_arguments)]
    fn queue_with_kind(
        &mut self,
        action: Action,
        manual: bool,
        auto_kind: Option<AutoLaunchKind>,
        quantize: LaunchQuantize,
        f: &AnalysisFrame,
        bar_len: f64,
        on_bar_line: bool,
    ) {
        match action.layer() {
            Some(layer) => {
                self.pending
                    .retain(|p| p.action.layer() != Some(layer) || (!manual && p.manual));
                if !manual && self.pending.iter().any(|p| p.action.layer() == Some(layer)) {
                    return;
                }
            }
            None => {
                if manual {
                    self.pending.clear();
                } else {
                    if self.pending.iter().any(|p| p.action.is_scene() && !p.manual) {
                        return;
                    }
                    self.pending.retain(|p| !(p.action.is_scene() && !p.manual));
                }
            }
        }
        self.pending.push(Pending {
            action,
            target_ppq: session::next_boundary_on(quantize, f, bar_len, on_bar_line),
            since_ppq: f.ppq,
            quantize,
            manual,
            auto_kind,
        });
    }

    /// Apply every queued launch that is due. A launch the playhead jumped behind is retargeted
    /// from the new position instead of waiting for a boundary that already went past.
    fn apply_pending(&mut self, f: &AnalysisFrame, bar_len: f64, level: u8) {
        let hold = self.build.is_some();
        let mut due: Vec<Pending> = Vec::new();
        let mut keep: Vec<Pending> = Vec::new();
        for mut pending in std::mem::take(&mut self.pending) {
            if f.ppq < pending.since_ppq - EPS {
                pending.since_ppq = f.ppq;
                pending.target_ppq = session::next_boundary(pending.quantize, f, bar_len);
            }
            let reached = f.ppq >= pending.target_ppq - EPS;
            let held = hold && !pending.manual;
            if reached && !held {
                due.push(pending);
            } else {
                keep.push(pending);
            }
        }
        self.pending = keep;
        for pending in due {
            match pending.action {
                Action::Cell { layer, scene } => {
                    self.launch_cell(layer, scene, pending.manual, level, pending.auto_kind)
                }
                Action::Scene(scene) => {
                    self.launch_scene(scene, pending.manual, level, pending.auto_kind)
                }
                Action::Stop(layer) => self.stop_layer(layer, pending.manual),
            }
        }
    }

    /// Launch the clip in a cell. An empty cell leaves the layer playing: Live's scene and clip
    /// slots behave the same way, and stopping is `StopLayer`'s job.
    fn launch_cell(
        &mut self,
        layer: usize,
        scene: usize,
        manual: bool,
        level: u8,
        auto_kind: Option<AutoLaunchKind>,
    ) {
        let Some(id) = session::cell(&self.project.session, layer, scene) else { return };
        self.set_clip(layer, id, Some(scene), manual, level, auto_kind);
    }

    fn launch_scene(
        &mut self,
        scene: usize,
        manual: bool,
        level: u8,
        auto_kind: Option<AutoLaunchKind>,
    ) {
        for layer in 0..self.layers.len() {
            self.launch_cell(layer, scene, manual, level, auto_kind);
        }
        self.scene = Some(scene);
        self.record_scene(scene);
        if auto_kind.is_some() {
            self.last_auto_kind = auto_kind;
            self.bars_since_switch = Some(0);
        } else {
            self.last_auto_kind = None;
        }
    }

    fn record_scene(&mut self, scene: usize) {
        self.played_scenes.retain(|&s| s != scene);
        self.played_scenes.push(scene);
    }

    /// Point a layer at a clip. Procedural clips (and automated Autopilot scene launches) draw a
    /// fresh seed here so recurring visual looks stay varied within the clip's energy ranges.
    fn set_clip(
        &mut self,
        layer: usize,
        id: ClipId,
        scene: Option<usize>,
        manual: bool,
        level: u8,
        auto_kind: Option<AutoLaunchKind>,
    ) {
        let Some(clip) = self.project.clips.iter().find(|c| c.id == id).cloned() else { return };
        let auto_procedural =
            !manual && self.mode == ShowMode::Autopilot && !shows_a_picture(&clip);
        let (seed, base) = if clip.follow == FollowAction::RandomProcedural || auto_procedural {
            let seed = self.rng.next_u64();
            (seed, procedural::positions(&clip, level, seed))
        } else {
            (clip.params.seed, authored_positions(&clip))
        };
        let tr = self.effective_transition_for(&clip, auto_kind);
        let (transition, transition_beats) = match self.layers[layer].clip {
            Some(from) if cuts_into(tr) => (
                Some(ActiveTransition {
                    kind: tr.kind,
                    progress: 0.0,
                    from: Some(from),
                }),
                tr.beats,
            ),
            _ => (None, 0.0),
        };
        if transition.is_some_and(|t| t.kind == TransitionKind::Strobe) {
            self.flash = true;
        }

        let state = &mut self.layers[layer];
        let prev_from = if transition.is_some() {
            state.clip.map(|from| FromClipRt {
                clip: from,
                base: state.base,
                seed: state.seed,
                manual_p: state.manual_p,
            })
        } else {
            None
        };
        state.clip = Some(id);
        state.scene = scene;
        state.base = base;
        state.seed = seed;
        state.transition = transition;
        state.transition_beats = transition_beats;
        state.from_rt = prev_from;
        state.bars_playing = 0;
        state.manual_p = [None; 8];
        state.overridden = state.overridden || (manual && self.mode == ShowMode::Arrangement);
        if scene.is_some() {
            self.scene = scene;
        }
    }

    fn stop_layer(&mut self, layer: usize, manual: bool) {
        let state = &mut self.layers[layer];
        state.clip = None;
        state.scene = None;
        state.base = [0.0; 8];
        state.seed = 0;
        state.transition = None;
        state.transition_beats = 0.0;
        state.from_rt = None;
        state.bars_playing = 0;
        state.manual_p = [None; 8];
        state.overridden = state.overridden || (manual && self.mode == ShowMode::Arrangement);
    }

    /// Can automation change this layer? Not in Arrangement mode unless a Session launch holds it.
    fn automation_allowed(&self, layer: usize) -> bool {
        self.mode != ShowMode::Arrangement || self.layers[layer].overridden
    }

    /// Is something already queued for this layer? Automation must not queue a second launch on
    /// top of a queued one, and must never displace a manual one.
    fn queued_for(&self, layer: usize) -> bool {
        self.pending.iter().any(|p| p.action.layer() == Some(layer))
    }

    fn clip_meta(&self, layer: usize) -> Option<(FollowAction, u16, bool)> {
        let id = self.layers[layer].clip?;
        self.project
            .clips
            .iter()
            .find(|c| c.id == id)
            .map(|c| (c.follow, c.follow_after_bars, c.react_to_events))
    }

    /// Follow actions due by bar count, on the bar line that completes them.
    fn timed_follows(&mut self, f: &AnalysisFrame, bar_len: f64, on_bar_line: bool) {
        if self.build.is_some() {
            return;
        }
        let quantize = self.project.session.quantize;
        for layer in 0..self.layers.len() {
            if self.queued_for(layer) || !self.automation_allowed(layer) {
                continue;
            }
            let Some((follow, after_bars, _)) = self.clip_meta(layer) else { continue };
            if follow == FollowAction::None {
                continue;
            }
            let interval = u32::from(after_bars.max(1));
            if self.layers[layer].bars_playing >= interval {
                self.schedule_follow(layer, follow, quantize, f, bar_len, on_bar_line);
            }
        }
    }

    /// Launches driven by musical structure: Autopilot switches scenes on drops, breakdowns,
    /// energy shifts, song changes, and sustained phrases; Session clips that asked for it fire
    /// their follow action. Bar-crossing drops fire immediately, mid-bar drops land on the next
    /// beat, and other events land on the bar boundary without slipping an extra bar.
    fn event_launches(
        &mut self,
        f: &AnalysisFrame,
        bar_len: f64,
        boundary: Boundary,
        level: u8,
    ) {
        // A build holds the change back so it lands on the drop (or breakdown / 8-bar release).
        if self.build.is_some() {
            return;
        }
        let events = f.events;
        let level_event = LaunchQuantize::Bar;
        match self.mode {
            ShowMode::Autopilot => {
                let bars_playing = self.layers.first().map_or(0, |l| l.bars_playing);
                let cooled_down = self
                    .bars_since_switch
                    .is_none_or(|bars| bars >= LEVEL_COOLDOWN_BARS)
                    || self.last_auto_kind == Some(AutoLaunchKind::Start);
                // The first sound after a silence already launched this song's first scene; the
                // marker or the fresh analysis that comes with it is the same song start.
                let song_started = self.last_auto_kind == Some(AutoLaunchKind::SongStart)
                    && self.bars_since_switch.is_some_and(|bars| bars < 2);
                let phrase_due = self.scene.is_some()
                    && self.pending.is_empty()
                    && ((events.contains(EventFlags::PHRASE) && bars_playing >= 8)
                        || (boundary.bar && bars_playing >= 16));

                let kind = if events.contains(EventFlags::SONG_START) && !song_started {
                    Some(AutoLaunchKind::SongStart)
                } else if events.contains(EventFlags::DROP) {
                    Some(AutoLaunchKind::Drop)
                } else if events.contains(EventFlags::BREAKDOWN) {
                    Some(AutoLaunchKind::Breakdown)
                } else if events.contains(EventFlags::LEVEL_UP) && cooled_down {
                    Some(AutoLaunchKind::LevelUp)
                } else if events.contains(EventFlags::LEVEL_DOWN) && bars_playing >= 2 && cooled_down
                {
                    Some(AutoLaunchKind::LevelDown)
                } else if phrase_due {
                    Some(AutoLaunchKind::PhraseEvolve)
                } else {
                    None
                };

                if let Some(kind) = kind
                    && let Some(scene) = self.pick_autopilot_scene(kind, level)
                {
                    let quantize = match kind {
                        AutoLaunchKind::Drop => {
                            if boundary.on_bar_line {
                                LaunchQuantize::None
                            } else {
                                LaunchQuantize::Beat
                            }
                        }
                        _ => level_event,
                    };
                    self.queue_with_kind(
                        Action::Scene(scene),
                        false,
                        Some(kind),
                        quantize,
                        f,
                        bar_len,
                        boundary.on_bar_line,
                    );
                }
            }
            ShowMode::Session | ShowMode::Arrangement => {
                if !(events.contains(EventFlags::LEVEL_UP) || events.contains(EventFlags::DROP)) {
                    return;
                }
                for layer in 0..self.layers.len() {
                    if self.queued_for(layer) || !self.automation_allowed(layer) {
                        continue;
                    }
                    let Some((follow, _, react)) = self.clip_meta(layer) else { continue };
                    if !react || follow == FollowAction::None {
                        continue;
                    }
                    self.schedule_follow(
                        layer,
                        follow,
                        level_event,
                        f,
                        bar_len,
                        boundary.on_bar_line,
                    );
                }
            }
        }
    }

    /// Autopilot with nothing playing starts the show by itself: hands-free from the first bar.
    fn autopilot_start(
        &mut self,
        f: &AnalysisFrame,
        bar_len: f64,
        boundary: Boundary,
        level: u8,
    ) {
        if self.mode != ShowMode::Autopilot || !self.pending.is_empty() {
            return;
        }
        if self.layers.iter().any(|l| l.clip.is_some()) {
            return;
        }
        if let Some(scene) = self.pick_autopilot_scene(AutoLaunchKind::Start, level) {
            self.queue_with_kind(
                Action::Scene(scene),
                false,
                Some(AutoLaunchKind::Start),
                // Now, not on the bar line: until it lands the stage is black.
                LaunchQuantize::None,
                f,
                bar_len,
                boundary.on_bar_line,
            );
        }
    }

    /// Pick the next Autopilot scene for `kind` and `level`: among those with the right energy, the one
    /// that has been off the longest. Scenes never shown come first, in grid order from this row.
    fn pick_autopilot_scene(&mut self, kind: AutoLaunchKind, level: u8) -> Option<usize> {
        let grid = &self.project.session;
        let Some(current) = self.scene else {
            return session::first_scene_with_content(grid);
        };
        let n = grid.scenes.len();
        if n == 0 {
            return None;
        }
        let has_content = |s: usize| grid.scenes[s].cells.iter().any(|c| c.is_some());
        let (lo, hi) = target_energy_range(kind, level);

        let start = current % n;
        let ordered_other: Vec<usize> = (1..n)
            .map(|step| (start + step) % n)
            .filter(|&s| s != current && has_content(s))
            .collect();

        if ordered_other.is_empty() {
            return session::next_scene_with_content(grid, current);
        }

        // When each scene was last on: `None` (never) sorts first, then the longest ago.
        let last_on = |s: usize| self.played_scenes.iter().position(|&played| played == s);
        let recent = &self.played_scenes[self.played_scenes.len().saturating_sub(RECENT_SCENES)..];
        let distance = |s: usize| {
            let e = self.scene_energy(s);
            (lo - e).max(e - hi).max(0.0)
        };

        // 1. Of the scenes that fit the moment, the one that has been off the longest, so a set
        //    goes round all of them and not only the ones that follow each other in the grid.
        let fitting = ordered_other
            .iter()
            .copied()
            .filter(|&s| distance(s) <= 0.0)
            .min_by_key(|&s| last_on(s));
        if let Some(scene) = fitting
            && (kind.wants_exact_energy() || !recent.contains(&scene))
        {
            return Some(scene);
        }
        if kind == AutoLaunchKind::Rest && distance(current) <= 0.0 {
            // The only calm scene there is, and it is on.
            return None;
        }
        // 2. Everything that fits was on a moment ago (or nothing fits): the closest of the others.
        let closest = |scenes: &mut dyn Iterator<Item = usize>| {
            scenes.min_by(|&a, &b| {
                distance(a).total_cmp(&distance(b)).then(last_on(a).cmp(&last_on(b)))
            })
        };
        if kind.wants_exact_energy() {
            return closest(&mut ordered_other.iter().copied());
        }
        closest(&mut ordered_other.iter().copied().filter(|s| !recent.contains(s)))
            .or(fitting)
            .or_else(|| ordered_other.iter().copied().min_by_key(|&s| last_on(s)))
    }

    fn scene_energy(&self, scene: usize) -> f32 {
        let Some(id) = session::cell(&self.project.session, 0, scene).or_else(|| {
            self.project
                .session
                .scenes
                .get(scene)
                .and_then(|row| row.cells.iter().flatten().copied().next())
        }) else {
            return 0.5;
        };
        let Some(clip) = self.project.clips.iter().find(|c| c.id == id) else {
            return 0.5;
        };
        if let Some(energy) = energy::scene_energy(&clip.visualizer) {
            return energy;
        }
        if let Some(mosh) = clip
            .effects
            .iter()
            .find(|e| e.kind == EffectKind::Mosh)
        {
            return mosh.amount.clamp(0.0, 1.0);
        }
        let max_pulse = clip.pulse_depth.iter().copied().fold(0.0_f32, f32::max);
        if max_pulse > 0.0 {
            max_pulse.clamp(0.0, 1.0)
        } else {
            0.5
        }
    }

    /// Follow how long the input has been silent, and leave the rest when it is not. Returns true
    /// on the frame the sound comes back.
    fn note_silence(&mut self, f: &AnalysisFrame, prev: Option<&AnalysisFrame>) -> bool {
        if self.mode != ShowMode::Autopilot || self.locked {
            self.quiet_s = 0.0;
            self.resting = None;
            return false;
        }
        let dt = prev.map_or(0.0, |p| (f.time_s - p.time_s).clamp(0.0, 0.25));
        if let Some(shown) = self.resting.as_mut() {
            *shown += dt;
            if f.loudness_db > WAKE_ABOVE_DB {
                self.resting = None;
                self.quiet_s = 0.0;
                return true;
            }
            return false;
        }
        if f.loudness_db < REST_BELOW_DB {
            self.quiet_s += dt;
        } else {
            self.quiet_s = 0.0;
        }
        if self.quiet_s >= REST_AFTER_S {
            // Infinite: the first resting scene is due now.
            self.resting = Some(f64::INFINITY);
            self.build = None;
            self.build_tension = 0.0;
            self.pending.retain(|p| p.manual);
        }
        false
    }

    /// The rest: a calm scene now, and another one every [`REST_SCENE_S`]. The clock is the wall's,
    /// because Live is usually stopped here.
    fn rest(&mut self, f: &AnalysisFrame, bar_len: f64) {
        if self.resting.is_none_or(|shown| shown < REST_SCENE_S) || !self.pending.is_empty() {
            return;
        }
        self.resting = Some(0.0);
        if let Some(scene) = self.pick_autopilot_scene(AutoLaunchKind::Rest, 1) {
            self.queue_with_kind(
                Action::Scene(scene),
                false,
                Some(AutoLaunchKind::Rest),
                LaunchQuantize::None,
                f,
                bar_len,
                false,
            );
        }
    }

    /// The sound is back: a scene for the start of a song, on the next beat.
    fn wake(&mut self, f: &AnalysisFrame, bar_len: f64, boundary: Boundary, level: u8) {
        if let Some(scene) = self.pick_autopilot_scene(AutoLaunchKind::SongStart, level) {
            self.queue_with_kind(
                Action::Scene(scene),
                false,
                Some(AutoLaunchKind::SongStart),
                LaunchQuantize::Beat,
                f,
                bar_len,
                boundary.on_bar_line,
            );
        }
    }

    /// Keep the age of the last drop, in beats of the playhead or of the clock when it stands still.
    fn note_drop(&mut self, f: &AnalysisFrame, prev: Option<&AnalysisFrame>) {
        if f.events.contains(EventFlags::DROP) {
            self.drop_age = Some(0.0);
        } else if f.events.contains(EventFlags::BREAKDOWN) || self.resting() {
            self.drop_age = None;
        } else if let Some(age) = self.drop_age.as_mut() {
            *age += beats_between(prev, f);
            if *age >= MOSH_DROP_HOLD_BEATS + MOSH_DROP_FADE_BEATS {
                self.drop_age = None;
            }
        }
    }

    /// The layer that plays a drop's datamosh: the lowest one drawing a scene that has any.
    fn drop_layer(&self) -> Option<usize> {
        self.layers.iter().position(|state| {
            state
                .clip
                .and_then(|id| self.project.clips.iter().find(|c| c.id == id))
                .is_some_and(|clip| {
                    !shows_a_picture(clip)
                        && clip.effects.iter().any(|e| e.kind == EffectKind::Mosh && e.amount > 0.0)
                })
        })
    }

    /// The datamosh Autopilot plays for a slot set to `amount`: a light one that leaves the scene
    /// readable, and a heavy one on a drop. Zero stays zero.
    ///
    /// Only one layer takes the drop's: under two heavy smears no scene is left to see.
    fn autopilot_mosh(&self, layer: usize, amount: f32, level: u8) -> f32 {
        if amount <= 0.0 || self.resting() {
            return 0.0;
        }
        let everyday = amount.min(MOSH_EVERYDAY_MAX) * MOSH_BY_LEVEL[mapping::level_index(level)];
        let Some(age) = self.drop_age.filter(|_| self.drop_layer() == Some(layer)) else {
            return everyday;
        };
        let drop = 1.0 - ((age - MOSH_DROP_HOLD_BEATS) / MOSH_DROP_FADE_BEATS).clamp(0.0, 1.0);
        everyday + (amount.max(MOSH_DROP_MIN) - everyday) * drop as f32
    }

    fn update_accent_gain(
        &mut self,
        f: &AnalysisFrame,
        prev: Option<&AnalysisFrame>,
        level: u8,
    ) {
        let mut target: f32 = if f.events.contains(EventFlags::BREAKDOWN) || level <= 1 {
            0.0
        } else {
            match level {
                2 => 0.45,
                3 => 0.78,
                _ => 1.0,
            }
        };
        if !f.events.contains(EventFlags::BREAKDOWN) && self.build_tension > 0.01 {
            target = target.max(0.45 + 0.55 * self.build_tension);
        }
        if prev.is_none() {
            self.accent_gain = target;
            return;
        }
        if self.mode != ShowMode::Autopilot || self.locked {
            return;
        }
        if f.events.contains(EventFlags::DROP) {
            self.accent_gain = self.accent_gain.max(target);
        }
        let raw_dt = prev.map_or(0.0, |p| f.time_s - p.time_s);
        let dt_s = if raw_dt > 1e-5 {
            raw_dt.clamp(0.001, 0.25) as f32
        } else {
            1.0 / 60.0
        };
        let alpha = (dt_s * 4.5).clamp(0.06, 1.0);
        self.accent_gain += (target - self.accent_gain) * alpha;
        if target == 0.0 && self.accent_gain < 0.015 {
            self.accent_gain = 0.0;
        } else if target == 1.0 && self.accent_gain > 0.985 {
            self.accent_gain = 1.0;
        }
    }

    fn schedule_follow(
        &mut self,
        layer: usize,
        follow: FollowAction,
        quantize: LaunchQuantize,
        f: &AnalysisFrame,
        bar_len: f64,
        on_bar_line: bool,
    ) {
        let Some(scene) = self.pick_follow_scene(layer, follow) else { return };
        self.queue(Action::Cell { layer, scene }, false, quantize, f, bar_len, on_bar_line);
    }

    /// Where a follow action goes: another cell of the same column, never the clip that is playing
    /// while the column has a choice, so `Random` cannot look like a stuck loop.
    fn pick_follow_scene(&mut self, layer: usize, follow: FollowAction) -> Option<usize> {
        let grid = &self.project.session;
        match follow {
            FollowAction::None => None,
            FollowAction::Next => match self.layers[layer].scene {
                Some(current) => session::next_scene_in_column(grid, layer, current)
                    .or_else(|| session::first_scene_in_column(grid, layer)),
                None => session::first_scene_in_column(grid, layer),
            },
            FollowAction::Random | FollowAction::RandomProcedural => {
                let candidates = session::column(grid, layer);
                if candidates.is_empty() {
                    return None;
                }
                let playing = self.layers[layer].clip;
                let mut pool: Vec<usize> =
                    candidates.iter().filter(|(_, id)| Some(*id) != playing).map(|(s, _)| *s).collect();
                if pool.is_empty() {
                    pool = candidates.iter().map(|(s, _)| *s).collect();
                }
                let pick = (self.rng.next_u64() % pool.len() as u64) as usize;
                pool.get(pick).copied()
            }
        }
    }

    /// The arrangement: the clip under the playhead, every frame, with no memory of the last one.
    fn sync_arrangement(&mut self, f: &AnalysisFrame, level: u8) {
        if self.mode != ShowMode::Arrangement {
            return;
        }
        for layer in 0..self.layers.len() {
            if self.locked || self.layers[layer].overridden {
                continue;
            }
            let wanted = self
                .project
                .arrangement
                .lanes
                .get(layer)
                .and_then(|lane| arrangement::clip_at(lane, f.ppq));
            match wanted {
                Some(id) if self.layers[layer].clip != Some(id) => {
                    self.set_clip(layer, id, None, false, level, None)
                }
                Some(_) => {}
                None if self.layers[layer].clip.is_some() => self.stop_layer(layer, false),
                None => {}
            }
        }
    }

    /// A transition advances with the playhead in beats and ends when it is spent.
    ///
    /// When the beat clock is paused or silent (`ppq` does not move), falls back to monotonic
    /// wall-clock `time_s` at the current tempo (or 120 BPM fallback) so scene crossfades never
    /// freeze at 0% waiting for a stopped transport.
    fn advance_transitions(&mut self, f: &AnalysisFrame, prev: Option<&AnalysisFrame>) {
        let delta = beats_between(prev, f);
        for layer in 0..self.layers.len() {
            if self.layers[layer].transition.is_none() {
                continue;
            }
            let beats = self.layers[layer].transition_beats;
            let done = if beats <= 0.0 {
                true
            } else {
                match self.layers[layer].transition.as_mut() {
                    Some(transition) => {
                        transition.progress = (transition.progress + (delta / f64::from(beats)) as f32)
                            .clamp(0.0, 1.0);
                        transition.progress >= 1.0
                    }
                    None => true,
                }
            };
            if done {
                self.layers[layer].transition = None;
                self.layers[layer].transition_beats = 0.0;
                self.layers[layer].from_rt = None;
            }
        }
    }

    /// Resolve which transition applies when `clip` enters: its per-clip override when
    /// `custom_transition` is set (or when show default transitions are disabled), otherwise the
    /// Resolume-style show `default_transition`.
    fn effective_transition_for(
        &self,
        clip: &Clip,
        auto_kind: Option<AutoLaunchKind>,
    ) -> Transition {
        if auto_kind == Some(AutoLaunchKind::Rest) {
            // Even over a clip's own transition: nothing cuts or flashes in the silence.
            let bpm = self.last.map_or(120.0, |f| f64::from(f.tempo_bpm).max(40.0));
            return Transition {
                kind: TransitionKind::Crossfade,
                beats: (REST_FADE_S * bpm / 60.0) as f32,
            };
        }
        if clip.custom_transition {
            return clip.transition_in;
        }
        if let Some(kind) = auto_kind {
            let base = if self.project.session.use_default_transition {
                self.project.session.default_transition
            } else {
                clip.transition_in
            };
            match kind {
                AutoLaunchKind::Breakdown => {
                    return Transition {
                        kind: TransitionKind::Crossfade,
                        beats: 4.0,
                    };
                }
                AutoLaunchKind::LevelDown => {
                    return Transition {
                        kind: TransitionKind::Crossfade,
                        beats: 3.0,
                    };
                }
                AutoLaunchKind::PhraseEvolve => {
                    return Transition {
                        kind: match base.kind {
                            TransitionKind::Cut => TransitionKind::Melt,
                            // Datamosh is the drop's; a phrase just moves on.
                            TransitionKind::Datamosh => TransitionKind::Crossfade,
                            other => other,
                        },
                        beats: base.beats.max(2.0),
                    };
                }
                AutoLaunchKind::LevelUp if base.kind == TransitionKind::Datamosh => {
                    return Transition {
                        kind: TransitionKind::Melt,
                        beats: base.beats.max(2.0),
                    };
                }
                AutoLaunchKind::SongStart => {
                    return Transition {
                        kind: TransitionKind::Crossfade,
                        beats: 2.0,
                    };
                }
                AutoLaunchKind::Drop => {
                    return Transition {
                        kind: if base.kind == TransitionKind::Cut {
                            TransitionKind::Datamosh
                        } else {
                            base.kind
                        },
                        beats: base.beats.max(1.5),
                    };
                }
                AutoLaunchKind::Start | AutoLaunchKind::LevelUp | AutoLaunchKind::Rest => {}
            }
        }
        self.effective_transition(clip)
    }

    fn effective_transition(&self, clip: &Clip) -> Transition {
        if clip.custom_transition || !self.project.session.use_default_transition {
            clip.transition_in
        } else {
            self.project.session.default_transition
        }
    }

    /// Live [`LayerState`] for the outgoing clip during an active transition on `layer`, so the
    /// renderer can keep animating the outgoing clip alongside the incoming one.
    pub fn transition_from_state(&self, layer: usize, f: &AnalysisFrame) -> Option<LayerState> {
        let state = self.layers.get(layer)?;
        let from_id = state.transition.and_then(|tr| tr.from)?;
        let clip = self.project.clips.iter().find(|c| c.id == from_id)?;
        let config = self.project.session.layers.get(layer).copied().unwrap_or_default();
        let opacity = self.resolved_layer_opacity(layer, state, config.opacity);
        let (base, seed, manual_p) = match state.from_rt.as_ref().filter(|rt| rt.clip == from_id) {
            Some(rt) => (rt.base, rt.seed, rt.manual_p),
            None => (authored_positions(clip), clip.params.seed, [None; 8]),
        };
        let level = if self.resting() { 1 } else { self.effective_level(f) };
        Some(self.resolve_clip_layer_state(
            layer,
            clip,
            config.blend,
            opacity,
            &base,
            seed,
            &manual_p,
            None,
            f,
            level,
        ))
    }

    fn resolved_layer_opacity(&self, layer: usize, state: &LayerRt, config_opacity: f32) -> f32 {
        let base_opacity = state.opacity.unwrap_or(config_opacity);
        if self.mode == ShowMode::Autopilot && layer > 0 && state.opacity.is_none() {
            (base_opacity * self.accent_gain).clamp(0.0, 1.0)
        } else {
            base_opacity
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_clip_layer_state(
        &self,
        layer: usize,
        clip: &Clip,
        blend: mosh_core::BlendMode,
        opacity: f32,
        base: &[f32; 8],
        seed: u64,
        manual_p: &[Option<f32>; 8],
        transition: Option<ActiveTransition>,
        f: &AnalysisFrame,
        level: u8,
    ) -> LayerState {
        // The bias may push the pulse by up to half again, never below silence.
        let tension =
            if self.mode == ShowMode::Autopilot && !self.locked && !shows_a_picture(clip) {
                self.build_tension
            } else {
                0.0
            };
        // With nothing playing there is no beat: whatever phase the clock stopped at must not hold
        // the picture half way through a pulse.
        let beat = if self.resting() { 0.0 } else { mapping::beat_pulse(f.beat_phase) };
        let pulse = beat
            * (1.0 + 0.5 * self.bias).max(0.0)
            * (1.0 + 0.35 * tension);
        let lifted_base = if tension > 0.0 {
            base.map(|v| (v + 0.18 * tension).min(1.0))
        } else {
            *base
        };
        let mut p = mapping::resolve_params_modulated(clip, level, pulse, &lifted_base, f);
        for (slot, manual) in p.iter_mut().zip(manual_p.iter()) {
            if let Some(value) = manual {
                *slot = *value;
            }
        }
        let mut effects = clip.effects.clone();
        if self.mode == ShowMode::Autopilot && !shows_a_picture(clip) {
            for slot in effects.iter_mut().filter(|slot| slot.kind == EffectKind::Mosh) {
                slot.amount = self.autopilot_mosh(layer, slot.amount, level);
            }
        }
        LayerState {
            layer,
            clip: Some(clip.id),
            visualizer: Some(clip.visualizer.clone()),
            params: ClipParams { p, palette: clip.params.palette, seed },
            effects,
            transition,
            blend,
            opacity,
            seed,
        }
    }

    fn layer_state(&self, layer: usize, f: &AnalysisFrame, level: u8) -> LayerState {
        let config = self.project.session.layers.get(layer).copied().unwrap_or_default();
        let state = &self.layers[layer];
        let opacity = self.resolved_layer_opacity(layer, state, config.opacity);
        let Some(clip) = state.clip.and_then(|id| self.project.clips.iter().find(|c| c.id == id))
        else {
            return LayerState {
                layer,
                clip: None,
                visualizer: None,
                params: ClipParams::default(),
                effects: Vec::new(),
                transition: None,
                blend: config.blend,
                opacity,
                seed: state.seed,
            };
        };
        self.resolve_clip_layer_state(
            layer,
            clip,
            config.blend,
            opacity,
            &state.base,
            state.seed,
            &state.manual_p,
            state.transition,
            f,
            level,
        )
    }
}

/// Beats from `prev` to `f`: the playhead's, or the wall clock's at the current tempo while the
/// playhead stands still (or was moved back).
fn beats_between(prev: Option<&AnalysisFrame>, f: &AnalysisFrame) -> f64 {
    let Some(prev) = prev else { return 0.0 };
    let moved = f.ppq - prev.ppq;
    if moved > 0.0 {
        return moved;
    }
    let bpm = if f.tempo_bpm >= 40.0 { f64::from(f.tempo_bpm) } else { 120.0 };
    (f.time_s - prev.time_s).max(0.0) * (bpm / 60.0)
}

fn target_energy_range(kind: AutoLaunchKind, level: u8) -> (f32, f32) {
    match kind {
        AutoLaunchKind::Rest => (0.0, energy::REST_ENERGY),
        AutoLaunchKind::Breakdown => (0.0, 0.56),
        AutoLaunchKind::LevelDown => {
            if level <= 1 {
                (0.0, 0.56)
            } else {
                (0.35, 0.70)
            }
        }
        AutoLaunchKind::Drop => (0.70, 1.0),
        AutoLaunchKind::LevelUp => match level {
            0..=2 => (0.48, 0.75),
            3 => (0.60, 0.88),
            _ => (0.70, 1.0),
        },
        AutoLaunchKind::SongStart => (0.0, 0.65),
        AutoLaunchKind::Start | AutoLaunchKind::PhraseEvolve => match level {
            0..=1 => (0.0, 0.58),
            2 => (0.48, 0.75),
            3 => (0.62, 0.88),
            _ => (0.70, 1.0),
        },
    }
}

/// The authored parameter positions, as positions inside the level's range.
fn authored_positions(clip: &Clip) -> [f32; 8] {
    clip.params.p.map(|value| value.clamp(0.0, 1.0))
}

/// Does this clip show somebody's picture (a video, a photo, a camera) and not a drawn scene?
///
/// Its parameters are neutral at 0, and moving them all at once zooms, mirrors, turns and
/// brightens the picture. The automation leaves them where the clip puts them; `RandomProcedural`,
/// the clip's own pulse and its audio modulation still move them, because they are asked for.
fn shows_a_picture(clip: &Clip) -> bool {
    matches!(clip.visualizer.as_str(), "overlay" | "camera")
}

/// Does this transition ask for something to cross from?
fn cuts_into(tr: Transition) -> bool {
    tr.kind != TransitionKind::Cut && tr.beats > 0.0
}
