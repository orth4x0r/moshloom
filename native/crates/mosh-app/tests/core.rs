//! The app's decisions, driven with fake inputs and no window.
//!
//! These are Task 2.6's tests: the show must start with no plugin and no second monitor, fall
//! back to loopback and back, restart its intensity history on a song marker, follow a playhead
//! jump, and fit the performance budgets. Nothing here opens a window or a device: the audio and
//! control sources are scripts.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mosh_app::core::{
    AppCore, AudioSource, ControlSource, Controls, InputMux, ModeName, SourceKind, SourceName,
    Status, TempoSource, arrangement_project, default_project, simple_clip, stage_placement_label,
    title_for,
};
use mosh_app::monitor::{MonitorInfo, StagePlacement, monitor_choice as choose_monitor};
use mosh_core::{
    AudioBlock, ControlEvent, EffectKind, EventFlags, LaunchQuantize, Layer, ParamRange, Project,
    SceneRow, SessionGrid, ShowMode, TransitionKind, Transport, TransportSource,
};

/// A scripted audio source: `alive` plus the block it hands out, both changeable mid-test.
#[derive(Clone, Default)]
struct Script {
    state: Arc<Mutex<ScriptState>>,
}

#[derive(Default)]
struct ScriptState {
    alive: bool,
    block: Option<AudioBlock>,
}

impl Script {
    /// A live, silent loopback device: 256 frames of zeros at 48 kHz, no transport.
    fn silent() -> Script {
        Script::with_block(zero_block(48_000, None))
    }

    fn with_block(block: AudioBlock) -> Script {
        let script = Script::default();
        {
            let mut state = script.state.lock().unwrap();
            state.alive = true;
            state.block = Some(block);
        }
        script
    }

    fn set_alive(&self, alive: bool) {
        self.state.lock().unwrap().alive = alive;
    }

    fn set_block(&self, block: AudioBlock) {
        self.state.lock().unwrap().block = Some(block);
    }

    fn clear_block(&self) {
        self.state.lock().unwrap().block = None;
    }
}

impl AudioSource for Script {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        let state = self.state.lock().unwrap();
        if state.alive
            && let Some(block) = &state.block
        {
            out.push(block.clone());
        }
        state.alive
    }

    fn label(&self) -> &'static str {
        "script"
    }
}

/// Control events queued for the next poll, like a controller gesture waiting in a ring.
struct QueuedControls {
    events: Vec<ControlEvent>,
    label: &'static str,
}

impl ControlSource for QueuedControls {
    fn poll(&mut self, out: &mut Vec<ControlEvent>) {
        out.append(&mut self.events);
    }

    fn label(&self) -> &'static str {
        self.label
    }
}

fn zero_block(sample_rate: u32, transport: Option<Transport>) -> AudioBlock {
    AudioBlock {
        transport,
        sample_rate,
        channels: 2,
        samples: vec![0.0; 512],
    }
}

/// A block at Ableton's playhead position `ppq`, 120 BPM, 4/4.
fn transport_block(ppq: f64) -> AudioBlock {
    let measure = ppq.rem_euclid(4.0);
    zero_block(
        48_000,
        Some(Transport {
            tempo_bpm: 120.0,
            ppq,
            bar_start_ppq: ppq - measure,
            sig_num: 4,
            sig_den: 4,
            playing: true,
            sample_pos: 0,
        }),
    )
}

/// A one-layer project in Session mode with two one-clip scenes and no launch quantization.
fn session_project() -> Project {
    Project {
        mode: ShowMode::Session,
        clips: vec![simple_clip(1, "tunnel"), simple_clip(2, "loom")],
        session: SessionGrid {
            layers: vec![Layer::default()],
            scenes: vec![
                SceneRow {
                    name: "one".to_string(),
                    cells: vec![Some(1)],
                },
                SceneRow {
                    name: "two".to_string(),
                    cells: vec![Some(2)],
                },
            ],
            quantize: LaunchQuantize::None,
            ..SessionGrid::default()
        },
        ..Project::default()
    }
}

// Review Focus item 1 and 5: the app starts before Live and before the second monitor exists.
#[test]
fn starts_with_no_plugin_and_no_monitor() {
    // No IPC writer (Live is not running yet) and no second monitor.
    assert_eq!(choose_monitor(&[]), StagePlacement::Hidden);

    let mux = InputMux::new(None, Some(Box::new(Script::silent())));
    let mut core = AppCore::new(default_project(), mux, Controls::new(Vec::new()));
    let start = Instant::now();

    for i in 0..10 {
        let frame = core.step(start + Duration::from_millis(16 * i));
        // The loopback carries no transport: the show holds its last tempo and keeps drawing.
        assert_eq!(frame.source, SourceKind::Loopback);
        assert_eq!(frame.analysis.source, TransportSource::None);
        assert_eq!(frame.mode, ShowMode::Autopilot);
        // The default project is a two-layer 24-scene grid, so every frame has a full plan.
        assert_eq!(frame.plan.layers.len(), 2);
        assert!(frame.plan.layers.iter().all(|layer| layer.blend != mosh_core::BlendMode::LumaKey));
    }
    assert_eq!(core.frames(), 10);
}

#[test]
fn switches_to_loopback_and_back() {
    let plugin = Script::with_block(zero_block(48_000, Some(Transport::default())));
    let loopback = Script::with_block(zero_block(44_100, None));
    let handle = plugin.clone();
    let mut mux = InputMux::new(Some(Box::new(plugin)), Some(Box::new(loopback)));
    let mut out = Vec::new();
    let start = Instant::now();

    assert_eq!(mux.poll(start, &mut out), SourceKind::Plugin);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].sample_rate, 48_000);
    out.clear();

    // The writer dies (Live closed, or the plugin was removed): inside the grace period the
    // plugin stays selected and nothing new arrives.
    handle.set_alive(false);
    assert_eq!(
        mux.poll(start + Duration::from_millis(1_000), &mut out),
        SourceKind::Plugin
    );
    assert!(out.is_empty());
    assert_eq!(
        mux.poll(start + Duration::from_millis(2_900), &mut out),
        SourceKind::Plugin
    );
    assert!(out.is_empty());

    // Two seconds after the last heartbeat the loopback takes over.
    assert_eq!(
        mux.poll(start + Duration::from_millis(3_100), &mut out),
        SourceKind::Loopback
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].sample_rate, 44_100);
    assert_eq!(mux.fallbacks(), 1);
    out.clear();

    // A fresh heartbeat hands back immediately: stale loopback audio is not the picture.
    handle.set_alive(true);
    assert_eq!(
        mux.poll(start + Duration::from_millis(4_000), &mut out),
        SourceKind::Plugin
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].sample_rate, 48_000);
}

// The plugin is loaded but Live's audio engine is off: it is found again every 30 s, still silent,
// and must not take the input from the loopback for a grace period each time.
#[test]
fn a_plugin_that_was_never_heard_does_not_take_over() {
    let plugin = Script::with_block(zero_block(48_000, Some(Transport::default())));
    plugin.clone().set_alive(false);
    let loopback = Script::with_block(zero_block(44_100, None));
    let mut mux = InputMux::new(Some(Box::new(plugin)), Some(Box::new(loopback)));
    let mut out = Vec::new();
    let start = Instant::now();
    for i in 0..200 {
        let source = mux.poll(start + Duration::from_millis(16 * i), &mut out);
        assert_eq!(source, SourceKind::Loopback, "frame {i}");
    }
    assert_eq!(mux.switches(), 1);
}

#[test]
fn song_source_takes_priority_and_falls_back_on_eject() {
    let plugin = Script::with_block(zero_block(48_000, Some(Transport::default())));
    let song = Script::with_block(zero_block(44_100, None));
    let song_handle = song.clone();
    let mut mux = InputMux::new(Some(Box::new(plugin)), None);
    mux.set_song(Box::new(song));

    let mut out = Vec::new();
    let start = Instant::now();

    // While a song is loaded, SourceKind::Song takes priority over Plugin/Loopback.
    assert_eq!(mux.poll(start, &mut out), SourceKind::Song);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].sample_rate, 44_100);
    out.clear();

    // When the song is ejected (returns alive=false), InputMux immediately falls back to Plugin.
    song_handle.set_alive(false);
    assert_eq!(
        mux.poll(start + Duration::from_millis(50), &mut out),
        SourceKind::Plugin
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].sample_rate, 48_000);
}

// Review Focus item 4: history restarts at song markers.
#[test]
fn song_marker_resets_intensity() {
    let project = arrangement_project(&[(1, 0.0, 64.0), (2, 64.0, 128.0)], &[("one", 0.0), ("two", 64.0)]);
    let source = Script::with_block(transport_block(10.0));
    let handle = source.clone();
    let mut core = AppCore::new(
        project,
        InputMux::new(Some(Box::new(source)), None),
        Controls::new(Vec::new()),
    );
    let start = Instant::now();

    // Entering the first song is a reset too: the app may well start mid-song.
    let first = core.step(start);
    assert!(first.analysis.events.contains(EventFlags::SONG_START));
    assert_eq!(first.song, Some(0));
    assert_eq!(core.song_starts(), 1);

    // A frame that stays in the same song carries no SONG_START.
    handle.set_block(transport_block(12.0));
    let inside = core.step(start + Duration::from_millis(16));
    assert!(!inside.analysis.events.contains(EventFlags::SONG_START));
    assert_eq!(core.song_starts(), 1);

    // Crossing the marker at ppq 64 restarts the model: level back to 1, intensity to 0, and the
    // frame says SONG_START exactly once.
    handle.set_block(transport_block(70.0));
    let crossed = core.step(start + Duration::from_millis(32));
    assert!(crossed.analysis.events.contains(EventFlags::SONG_START));
    assert_eq!(crossed.song, Some(1));
    assert_eq!(crossed.analysis.level, 1);
    assert_eq!(crossed.analysis.intensity, 0.0);
    assert_eq!(core.song_starts(), 2);

    handle.set_block(transport_block(74.0));
    let after = core.step(start + Duration::from_millis(48));
    assert!(!after.analysis.events.contains(EventFlags::SONG_START));
    assert_eq!(core.song_starts(), 2);
}

// Review Focus item 2: Live jumps back, loops, or is scrubbed. The arrangement answers from the
// playhead every frame, so the clip under it is the one shown on the next frame.
#[test]
fn playhead_jump_reselects_clip() {
    let project = arrangement_project(&[(1, 0.0, 16.0), (2, 16.0, 32.0)], &[]);
    let source = Script::with_block(transport_block(20.0));
    let handle = source.clone();
    let mut core = AppCore::new(
        project,
        InputMux::new(Some(Box::new(source)), None),
        Controls::new(Vec::new()),
    );
    let start = Instant::now();

    let late = core.step(start);
    assert_eq!(late.plan.layers[0].clip, Some(2));

    // Jump back eight bars: the earlier clip, on this frame, with no stale clip behind it.
    handle.set_block(transport_block(4.0));
    let back = core.step(start + Duration::from_millis(16));
    assert_eq!(back.plan.layers[0].clip, Some(1));

    // And forward again.
    handle.set_block(transport_block(18.0));
    let forward = core.step(start + Duration::from_millis(32));
    assert_eq!(forward.plan.layers[0].clip, Some(2));
}

#[test]
fn control_events_reach_the_show() {
    let start = Instant::now();
    let mut core = AppCore::new(
        session_project(),
        InputMux::new(None, Some(Box::new(Script::silent()))),
        Controls::new(vec![Box::new(QueuedControls {
            events: vec![ControlEvent::LaunchClip { layer: 0, scene: 1 }],
            label: "queued",
        })]),
    );

    // A launch from the Control plugin (or an APC mini) lands on this frame's plan.
    let launched = core.step(start);
    assert_eq!(launched.plan.layers[0].clip, Some(2));

    // And stays there: nothing else was asked for.
    let held = core.step(start + Duration::from_millis(16));
    assert_eq!(held.plan.layers[0].clip, Some(2));
}

// Review Focus item 5: the stage monitor is chosen from whatever monitors exist.
#[test]
fn monitor_choice() {
    let laptop = MonitorInfo::new(0, "laptop", true, 1920, 1080);
    let stage = MonitorInfo::new(1, "stage", false, 2560, 1440);
    assert_eq!(choose_monitor(&[]), StagePlacement::Hidden);
    assert_eq!(
        choose_monitor(std::slice::from_ref(&laptop)),
        StagePlacement::Laptop(0)
    );
    assert_eq!(
        choose_monitor(&[laptop.clone(), stage.clone()]),
        StagePlacement::Fullscreen(1)
    );
    // Unplugging the stage monitor falls back to the laptop screen, not to no output.
    assert_eq!(
        choose_monitor(std::slice::from_ref(&laptop)),
        StagePlacement::Laptop(0)
    );
    // Plugging it back in returns the stage to it.
    assert_eq!(
        choose_monitor(&[laptop, stage]),
        StagePlacement::Fullscreen(1)
    );
}

// The params of a default clip are the identity range, so the default project draws as authored.
#[test]
fn default_project_is_a_twenty_four_scene_grid() {
    let project = default_project();
    assert_eq!(project.mode, ShowMode::Autopilot);
    assert_eq!(project.session.scenes.len(), 24);
    assert_eq!(project.session.layers.len(), 2);
    assert_eq!(project.clips.len(), 48);
    assert!(project.session.scenes.iter().all(|scene| scene.cells.len() == 2));
    let range: ParamRange = ParamRange::default();
    assert_eq!(range.lo, 0.0);
    assert_eq!(range.hi, 1.0);
}

// Every default clip has some datamosh, so a drop has something to turn up, and none has enough to
// hide its scene: at 0.5 and more the smear outlives the picture under it.
#[test]
fn every_default_clip_opens_with_a_mosh_effect() {
    let project = default_project();
    let amounts: Vec<f32> = project
        .clips
        .iter()
        .map(|clip| {
            let slots: Vec<f32> = clip
                .effects
                .iter()
                .filter(|slot| slot.kind == EffectKind::Mosh)
                .map(|slot| slot.amount)
                .collect();
            assert_eq!(slots.len(), 1, "{} has {:?}", clip.name, clip.effects);
            let amount = slots[0];
            assert!(
                (0.15..=0.40).contains(&amount),
                "{} mosh {amount} is outside 0.15..=0.40",
                clip.name
            );
            amount
        })
        .collect();
    let low = amounts.iter().copied().fold(f32::INFINITY, f32::min);
    let high = amounts.iter().copied().fold(0.0f32, f32::max);
    assert!(high - low > 0.2, "all the same: {amounts:?}");
}

// Autopilot picks scenes by their energy; one the table does not know is only guessed at.
#[test]
fn every_default_scene_has_an_energy() {
    let project = default_project();
    let energies: Vec<f32> = project
        .clips
        .iter()
        .map(|clip| {
            mosh_show::energy::scene_energy(&clip.visualizer)
                .unwrap_or_else(|| panic!("{} is not in mosh_show::energy", clip.visualizer))
        })
        .collect();
    let calm = energies.iter().filter(|&&e| e <= mosh_show::energy::REST_ENERGY).count();
    let peak = energies.iter().filter(|&&e| e >= 0.70).count();
    assert!(calm >= 4 && peak >= 4, "{calm} calm and {peak} peak cells");
}

// The pulse moves every parameter inside its range, and p3 picks a classic scene's variant.
#[test]
fn a_beat_never_flips_the_variant_of_a_default_classic_scene() {
    for clip in default_project().clips {
        if mosh_shaders::VISUALIZERS.iter().any(|info| info.id == clip.visualizer) {
            assert!(clip.ranges.iter().all(|level| level[3].lo == level[3].hi), "{}", clip.name);
        }
    }
}

// About four clips in five enter with a Datamosh, as the web app's `R()<.2?0:2` does, with a
// transition length `mosh-show` can spend (`beats` of 1..=4).
#[test]
fn most_default_clips_enter_with_a_datamosh_transition() {
    let project = default_project();
    let datamosh = project
        .clips
        .iter()
        .filter(|clip| clip.transition_in.kind == TransitionKind::Datamosh)
        .count();
    assert!(
        datamosh * 10 >= project.clips.len() * 7,
        "{datamosh} of {} default clips enter with a datamosh",
        project.clips.len()
    );
    for clip in &project.clips {
        match clip.transition_in.kind {
            TransitionKind::Datamosh => assert!(
                (1.0..=4.0).contains(&clip.transition_in.beats),
                "{} enters over {} beats",
                clip.name,
                clip.transition_in.beats
            ),
            TransitionKind::Cut => assert_eq!(
                clip.transition_in.beats, 0.0,
                "{} is a cut with beats",
                clip.name
            ),
            other => panic!("{} enters with {other:?}", clip.name),
        }
    }
}

// Not just the project file: Autopilot's own launches must put the (light) mosh effect on the layer,
// and a scene launched by hand its Datamosh transition, which is the `LayerState` the render path consumes.
#[test]
fn autopilot_plays_the_default_mosh() {
    let source = Script::with_block(transport_block(0.0));
    let handle = source.clone();
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(Some(Box::new(source)), None),
        Controls::new(Vec::new()),
    );
    let start = Instant::now();

    // ppq 0 is the first bar line, so Autopilot starts scene 1 on this frame; the next two bars
    // keep it. Every frame of it must carry the mosh the scene clip asks for.
    for (bar, ppq) in [0.0, 4.0, 8.0].into_iter().enumerate() {
        handle.set_block(transport_block(ppq));
        let frame = core.step(start + Duration::from_millis(16 * bar as u64));
        let layer = &frame.plan.layers[0];
        assert_eq!(
            layer.clip,
            Some(1),
            "bar {bar}: autopilot did not keep the first scene"
        );
        let mosh = layer
            .effects
            .iter()
            .find(|slot| slot.kind == EffectKind::Mosh)
            .unwrap_or_else(|| panic!("bar {bar}: no mosh on {:?}", layer.effects));
        assert!(
            mosh.amount > 0.0 && mosh.amount <= 0.35,
            "bar {bar}: mosh {}",
            mosh.amount
        );
    }

    // Ask for scene 2 and cross onto the next bar line: the clip change carries its Datamosh
    // transition into the plan, which is what keeps the carried mosh buffer running.
    core.queue_control(ControlEvent::LaunchClip { layer: 0, scene: 1 });
    handle.set_block(transport_block(12.0));
    let changed = core.step(start + Duration::from_millis(48));
    assert_eq!(changed.plan.layers[0].clip, Some(3));
    let transition = changed.plan.layers[0]
        .transition
        .unwrap_or_else(|| panic!("scene 2 entered with a cut"));
    assert_eq!(transition.kind, TransitionKind::Datamosh);
    assert_eq!(transition.from, Some(1));
    assert!(transition.progress < 1.0, "progress {}", transition.progress);
    assert!(
        changed.plan.layers[0]
            .effects
            .iter()
            .any(|slot| slot.kind == EffectKind::Mosh),
        "the clip change dropped the mosh effect: {:?}",
        changed.plan.layers[0].effects
    );
}

// The control window has no scene yet (Task 2.7 builds it), so its title is the stats line: it
// must change only when the numbers do, and it must carry every number the brief lists.
#[test]
fn control_title_changes_only_when_the_numbers_change() {
    let status = Status {
        mode: ModeName::Autopilot,
        source: SourceName(SourceKind::Plugin),
        tempo_bpm: 128.0,
        bar: 7,
        bar_phase: 0.5,
        level: 3,
        gpu_ms: 4.25,
        cpu_ms: 0.8,
        ..Status::default()
    };
    let title = title_for(None, &status).expect("first title");
    for expected in [
        "autopilot",
        "plugin",
        "128.0 BPM",
        "bar 8",
        "L3",
        "GPU 4.25 ms",
        "CPU 0.80 ms",
    ] {
        assert!(title.contains(expected), "{expected} missing from {title}");
    }

    // The same numbers do not ask for another redraw.
    assert_eq!(title_for(Some(&title), &status), None);

    // A level change does.
    let louder = Status { level: 4, ..status };
    let next = title_for(Some(&title), &louder).expect("a changed line");
    assert!(next.contains("L4"), "{next}");
}

#[test]
fn stage_placement_label_names_the_monitor() {
    let laptop = MonitorInfo::new(0, "laptop", true, 1920, 1080);
    let stage = MonitorInfo::new(1, "stage", false, 2560, 1440);
    let monitors = [laptop, stage];
    assert_eq!(
        stage_placement_label(StagePlacement::Fullscreen(1), &monitors),
        "stage on stage (fullscreen)"
    );
    assert_eq!(
        stage_placement_label(StagePlacement::Laptop(0), &monitors),
        "stage on laptop (borderless)"
    );
    assert_eq!(
        stage_placement_label(StagePlacement::Hidden, &monitors),
        "stage hidden (no monitor)"
    );
}

// A project file is the app's only input; a broken one must not stop the show. The shell falls
// back to the default project, which this test pins to something that can draw.
#[test]
fn the_default_project_plan_has_content_without_audio() {
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(None, Some(Box::new(Script::silent()))),
        Controls::new(Vec::new()),
    );
    let start = Instant::now();
    let mut launched = false;
    for i in 0..40 {
        let frame = core.step(start + Duration::from_millis(16 * i));
        launched |= frame.plan.layers.iter().any(|layer| layer.clip.is_some());
    }
    // Autopilot starts the first scene by itself, with no input at all.
    assert!(launched, "autopilot never launched a clip: {:?}", core.show().mode());
}

/// Switching inputs starts the analyzer over: the loopback heard before Live pressed play must
/// not become the history the plugin's music is judged against (seen live: the intro climbed to
/// level 4 in four bars after a loopback start, and held level 2 when the plugin was there first).
#[test]
fn an_input_switch_starts_a_fresh_analyzer() {
    let plugin = Script::with_block(zero_block(48_000, Some(Transport::default())));
    let handle = plugin.clone();
    let loopback = Script::with_block(zero_block(44_100, None));
    let mux = InputMux::new(Some(Box::new(plugin)), Some(Box::new(loopback)));
    let mut core = AppCore::new(default_project(), mux, Controls::new(Vec::new()));
    let start = Instant::now();

    assert_eq!(core.step(start).source, SourceKind::Plugin);
    assert_eq!(core.analyzer_resets(), 0, "the first input is not a switch");
    handle.set_alive(false);
    assert_eq!(core.step(start + Duration::from_millis(100)).source, SourceKind::Plugin);
    assert_eq!(core.step(start + Duration::from_millis(2_500)).source, SourceKind::Loopback);
    assert_eq!(core.analyzer_resets(), 1);
    assert_eq!(core.step(start + Duration::from_millis(2_600)).source, SourceKind::Loopback);
    assert_eq!(core.analyzer_resets(), 1, "staying on one input is not a switch");
    handle.set_alive(true);
    assert_eq!(core.step(start + Duration::from_millis(3_000)).source, SourceKind::Plugin);
    assert_eq!(core.analyzer_resets(), 2);
}

// Drum and bass stem taps feed the analysis next to the master, block for block, but only while
// the master comes from the plugin: next to a loopback fallback they would be another clock.
#[test]
fn stem_taps_feed_the_analyzer_only_beside_the_plugin() {
    let plugin = Script::with_block(transport_block(4.0));
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(Some(Box::new(plugin.clone())), None),
        Controls::new(Vec::new()),
    );
    let drums = Script::silent();
    let bass = Script::silent();
    core.stems_mut()
        .set_source(mosh_core::ShowRole::Drums, Box::new(drums.clone()));
    core.stems_mut()
        .set_source(mosh_core::ShowRole::Bass, Box::new(bass));
    // A role the analyzer does not read is not a stem tap.
    core.stems_mut()
        .set_source(mosh_core::ShowRole::Vocal, Box::new(Script::silent()));
    let start = Instant::now();
    for frame in 0..3u32 {
        core.step(start + Duration::from_millis(16 * u64::from(frame)));
    }
    // One master block a frame, each with one drum and one bass block.
    assert_eq!(core.stems_mut().fed(), 6);

    // A drum tap that stops is dropped from the feed; the bass carries on.
    drums.set_alive(false);
    core.step(start + Duration::from_millis(48));
    assert_eq!(core.stems_mut().fed(), 7);

    // The master falls back to loopback: no stems at all, even live ones.
    let loopback = Script::silent();
    let mut fallback = AppCore::new(
        default_project(),
        InputMux::new(None, Some(Box::new(loopback))),
        Controls::new(Vec::new()),
    );
    fallback
        .stems_mut()
        .set_source(mosh_core::ShowRole::Drums, Box::new(Script::silent()));
    for frame in 0..3u32 {
        fallback.step(start + Duration::from_millis(16 * u64::from(frame)));
    }
    assert_eq!(fallback.stems_mut().fed(), 0);
}

// The app opens on abstract looks: the retro web scenes stay loadable but are not in the
// default grid Autopilot plays through.
#[test]
fn the_default_project_has_no_legacy_scene() {
    let legacy: Vec<&str> = mosh_visuals::catalog::catalog()
        .into_iter()
        .filter(|entry| entry.group == mosh_visuals::catalog::LEGACY)
        .map(|entry| entry.id)
        .collect();
    assert_eq!(legacy.len(), 4);
    let known: Vec<&str> = mosh_visuals::catalog::catalog().into_iter().map(|e| e.id).collect();
    for clip in default_project().clips {
        assert!(!legacy.contains(&clip.visualizer.as_str()), "{} is legacy", clip.visualizer);
        assert!(known.contains(&clip.visualizer.as_str()), "{} is not in the catalog", clip.visualizer);
    }
}

#[test]
fn tap_tempo_and_manual_bpm_override_drive_beat_grid() {
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(None, Some(Box::new(Script::silent()))),
        Controls::new(Vec::new()),
    );
    let start = Instant::now();

    // Tap four quarter notes at 120 BPM (500 ms apart).
    core.tap_tempo(start);
    core.tap_tempo(start + Duration::from_millis(500));
    core.tap_tempo(start + Duration::from_millis(1_000));
    core.tap_tempo(start + Duration::from_millis(1_500));

    let f0 = core.step(start + Duration::from_millis(1_500));
    assert!(f0.manual_bpm);
    assert!((f0.analysis.tempo_bpm - 120.0).abs() < 0.1, "bpm = {}", f0.analysis.tempo_bpm);

    // Advance ~560 ms at 60fps -> crosses a beat boundary at 120 BPM.
    let mut saw_beat = false;
    let mut last_ppq = f0.analysis.ppq;
    for step in 1..=35 {
        let f = core.step(start + Duration::from_millis(1_500 + step * 16));
        last_ppq = f.analysis.ppq;
        if f.analysis.events.contains(EventFlags::BEAT) {
            saw_beat = true;
        }
    }
    assert!(last_ppq > f0.analysis.ppq);
    assert!(saw_beat, "manual clock should emit BEAT on quarter-note boundary");

    // Direct manual BPM override + clearing back to Auto.
    core.set_manual_bpm(Some(140.0), start + Duration::from_millis(2_100));
    let f2 = core.step(start + Duration::from_millis(2_116));
    assert!(f2.manual_bpm);
    assert!((f2.analysis.tempo_bpm - 140.0).abs() < 0.1);

    core.set_manual_bpm(None, start + Duration::from_millis(2_200));
    let f3 = core.step(start + Duration::from_millis(2_216));
    assert!(!f3.manual_bpm);
}

#[test]
fn scrub_arrangement_in_loopback_and_silent_advances_beat_clock_and_quantized_launches() {
    // Part A: Loopback mode without Ableton plugin or manual BPM.
    let project = arrangement_project(&[(1, 0.0, 16.0), (2, 16.0, 32.0)], &[]);
    let mut core = AppCore::new(
        project,
        InputMux::new(None, Some(Box::new(Script::silent()))),
        Controls::new(Vec::new()),
    );
    let t0 = Instant::now();

    core.scrub_ppq(16.0);
    let f0 = core.step(t0);
    assert_eq!(f0.source, SourceKind::Loopback);
    assert!(!f0.manual_bpm);
    assert!((f0.analysis.ppq - 16.0).abs() < 1e-6);
    assert_eq!(f0.analysis.bar_index, 4);
    assert_eq!(f0.plan.layers[0].clip, Some(2));

    let mut saw_beat = false;
    let mut saw_bar = false;
    let mut last = f0;
    for step in 1..=140 {
        last = core.step(t0 + Duration::from_millis(step * 16));
        if last.analysis.events.contains(EventFlags::BEAT) {
            saw_beat = true;
        }
        if last.analysis.events.contains(EventFlags::BAR) {
            saw_bar = true;
        }
    }
    assert!(
        last.analysis.ppq > 20.0,
        "scrubbed playhead froze at ppq = {}",
        last.analysis.ppq
    );
    assert!(last.analysis.bar_index >= 5);
    assert!((last.analysis.bar_phase - 0.0).abs() > 1e-4);
    assert!(saw_beat, "scrubbed loopback clock should emit BEAT");
    assert!(saw_bar, "scrubbed loopback clock should emit BAR");

    // Part B: Silent mode with Bar-quantized Session launches.
    let mut proj = session_project();
    proj.session.quantize = LaunchQuantize::Bar;
    let mut silent_core = AppCore::new(proj, InputMux::new(None, None), Controls::new(Vec::new()));
    silent_core.scrub_ppq(8.5);
    let s0 = silent_core.step(t0);
    assert_eq!(s0.source, SourceKind::Silent);
    assert_eq!(s0.plan.layers[0].clip, None);

    silent_core.queue_control(ControlEvent::LaunchClip { layer: 0, scene: 0 });
    let s1 = silent_core.step(t0 + Duration::from_millis(16));
    // Still inside bar 2 (ppq < 12.0), so launch waits for bar 3 boundary.
    assert_eq!(s1.plan.layers[0].clip, None);

    let mut launched_at_bar = false;
    for step in 2..=130 {
        let f = silent_core.step(t0 + Duration::from_millis(step * 16));
        if f.plan.layers[0].clip == Some(1) {
            assert!(
                f.analysis.ppq >= 12.0 - 1e-4,
                "launched prematurely at ppq = {}",
                f.analysis.ppq
            );
            launched_at_bar = true;
            break;
        }
    }
    assert!(launched_at_bar, "Bar-quantized launch stalled after scrub in Silent mode");
}

#[test]
fn plugin_playback_start_clears_stale_manual_bpm_and_exits_low_power_idle() {
    let plugin = Script::with_block(AudioBlock::default());
    let handle = plugin.clone();
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(Some(Box::new(plugin)), None),
        Controls::new(Vec::new()),
    );
    let t0 = Instant::now();

    // Cold stopped/silent frame enters low_power_idle.
    let idle = core.step(t0);
    assert!(idle.low_power_idle, "stopped silent state should enter low_power_idle");

    // Set a manual BPM override (e.g. leftover tap tempo before opening Live).
    core.set_manual_bpm(Some(138.0), t0 + Duration::from_millis(16));
    let manual = core.step(t0 + Duration::from_millis(32));
    assert!(manual.manual_bpm);

    // Rising edge of Ableton Live Tap transport playback clears manual_bpm and exits idle.
    handle.set_block(transport_block(0.0));
    let live = core.step(t0 + Duration::from_millis(48));
    assert_eq!(live.source, SourceKind::Plugin);
    assert!(!live.manual_bpm, "Ableton playback start should clear stale manual_bpm");
    assert!(!live.low_power_idle, "playing transport must exit low_power_idle");
}

struct MockMidiClockControl {
    snap: Arc<Mutex<Option<mosh_midi::MidiClockSnapshot>>>,
}

impl ControlSource for MockMidiClockControl {
    fn poll(&mut self, _out: &mut Vec<ControlEvent>) {}

    fn label(&self) -> &'static str {
        "mock-midi"
    }

    fn midi_clock(&self, _now: Instant) -> Option<mosh_midi::MidiClockSnapshot> {
        *self.snap.lock().unwrap()
    }
}

#[test]
fn external_midi_clock_drives_grid_and_clears_stale_manual_bpm() {
    let snap = Arc::new(Mutex::new(None));
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(None, None),
        Controls::new(vec![Box::new(MockMidiClockControl {
            snap: Arc::clone(&snap),
        })]),
    );
    let t0 = Instant::now();
    core.set_manual_bpm(Some(142.0), t0);
    assert!(core.step(t0 + Duration::from_millis(16)).manual_bpm);

    // Incoming MIDI Clock Start (126 BPM at beat 0.0 -> 4.1) clears stale manual BPM and locks grid.
    *snap.lock().unwrap() = Some(mosh_midi::MidiClockSnapshot {
        playing: true,
        bpm: 126.0,
        ppq: 0.0,
    });
    let f0 = core.step(t0 + Duration::from_millis(32));
    assert!(f0.midi_sync);
    assert_eq!(f0.tempo_source, TempoSource::Midi);
    assert!(!f0.manual_bpm);
    assert!(!f0.low_power_idle);
    assert_eq!(f0.analysis.source, TransportSource::Plugin);
    assert!((f0.analysis.tempo_bpm - 126.0).abs() < 0.01);

    *snap.lock().unwrap() = Some(mosh_midi::MidiClockSnapshot {
        playing: true,
        bpm: 126.0,
        ppq: 4.1,
    });
    let f1 = core.step(t0 + Duration::from_millis(48));
    assert!(f1.midi_sync);
    assert_eq!(f1.tempo_source, TempoSource::Midi);
    assert!(f1.analysis.events.contains(EventFlags::BAR));
    assert!(f1.analysis.events.contains(EventFlags::BEAT));
    assert_eq!(f1.analysis.bar_index, 1);

    // Stopping MIDI Clock reports MidiStopped without overwriting analysis; restarting back to
    // beat 0.0 must still emit downbeat BEAT | BAR.
    *snap.lock().unwrap() = Some(mosh_midi::MidiClockSnapshot {
        playing: false,
        bpm: 126.0,
        ppq: 4.1,
    });
    let stopped = core.step(t0 + Duration::from_millis(64));
    assert!(!stopped.midi_sync);
    assert_eq!(stopped.tempo_source, TempoSource::MidiStopped);
    assert!(!stopped.analysis.playing);

    *snap.lock().unwrap() = Some(mosh_midi::MidiClockSnapshot {
        playing: true,
        bpm: 126.0,
        ppq: 0.0,
    });
    let restarted = core.step(t0 + Duration::from_millis(80));
    assert!(restarted.midi_sync);
    assert_eq!(restarted.tempo_source, TempoSource::Midi);
    assert!(restarted.analysis.events.contains(EventFlags::BEAT));
    assert!(restarted.analysis.events.contains(EventFlags::BAR));
    assert_eq!(restarted.analysis.bar_index, 0);
}

#[test]
fn single_tap_leaves_manual_bpm_off_and_seeds_ppq_from_plugin() {
    let mut block = transport_block(64.0);
    block.transport.as_mut().unwrap().tempo_bpm = 128.0;
    let plugin = Script::with_block(block.clone());
    let handle = plugin.clone();
    let mut core = AppCore::new(
        arrangement_project(&[(1, 0.0, 64.0), (2, 64.0, 128.0)], &[]),
        InputMux::new(Some(Box::new(plugin)), None),
        Controls::new(Vec::new()),
    );
    let t0 = Instant::now();

    let f0 = core.step(t0);
    assert_eq!(f0.tempo_source, TempoSource::Live);
    assert!(!f0.manual_bpm);
    assert!((f0.analysis.ppq - 64.0).abs() < 1e-6);

    // One tap MUST NOT engage manual BPM override or disturb Live's continuous ppq.
    core.tap_tempo(t0 + Duration::from_millis(20));
    let mut next_block = transport_block(64.08);
    next_block.transport.as_mut().unwrap().tempo_bpm = 128.0;
    handle.set_block(next_block);
    let f1 = core.step(t0 + Duration::from_millis(36));
    assert!(!f1.manual_bpm, "a single tap must not engage manual BPM");
    assert_eq!(f1.tempo_source, TempoSource::Live);
    assert!(
        (f1.analysis.ppq - 64.08).abs() < 1e-3,
        "ppq jumped after single tap: {}",
        f1.analysis.ppq
    );

    // Second tap within 2.5 s engages manual BPM while continuing smoothly from ppq ~64.
    let mut b2 = transport_block(65.04);
    b2.transport.as_mut().unwrap().tempo_bpm = 128.0;
    handle.set_block(b2);
    let _ = core.step(t0 + Duration::from_millis(480));
    core.tap_tempo(t0 + Duration::from_millis(488));
    let f2 = core.step(t0 + Duration::from_millis(488));
    assert!(f2.manual_bpm);
    assert_eq!(f2.tempo_source, TempoSource::Manual);
    assert!(
        (f2.analysis.ppq - 65.0).abs() < 0.5,
        "engaging tap tempo jumped playhead away from 65: ppq = {}",
        f2.analysis.ppq
    );
    assert_eq!(f2.plan.layers[0].clip, Some(2));
}

#[test]
fn late_taps_round_to_nearest_beat_without_skipping_beats() {
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(None, Some(Box::new(Script::silent()))),
        Controls::new(Vec::new()),
    );
    let t0 = Instant::now();
    // Start manual clock at 120 BPM (500 ms/beat) at beat 0.
    core.set_manual_bpm(Some(120.0), t0);
    let start_frame = core.step(t0);
    assert_eq!(start_frame.analysis.beat_index, 0);

    // 4 taps landing 20 ms after beats 0, 1, 2, 3 (elapsed beats = 3).
    let tap_times_ms = [20u64, 520, 1_020, 1_520];
    let mut next_tap = 0usize;
    let mut last_frame = start_frame;
    for ms in (16u64..=1_536).step_by(16) {
        while next_tap < tap_times_ms.len() && tap_times_ms[next_tap] <= ms {
            core.tap_tempo(t0 + Duration::from_millis(tap_times_ms[next_tap]));
            next_tap += 1;
        }
        last_frame = core.step(t0 + Duration::from_millis(ms));
    }
    assert_eq!(next_tap, 4);
    assert!(
        last_frame.analysis.beat_index <= 3,
        "4 late taps skipped beats forward: beat_index = {} (expected <= 3)",
        last_frame.analysis.beat_index
    );
}

/// Deterministic 120 BPM kick-pulse loopback stream (48 kHz, 256 stereo frames per block) so the
/// real audio `TempoTracker` locks and emits `EventFlags::BEAT`.
struct ClickLoopback {
    sample_index: u64,
}

impl ClickLoopback {
    fn new() -> Self {
        Self { sample_index: 0 }
    }
}

impl AudioSource for ClickLoopback {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        const SR: u32 = 48_000;
        const FRAMES_PER_BLOCK: usize = 256;
        const BEAT_SAMPLES: u64 = 24_000; // 120 BPM = 0.5 s per beat at 48 kHz
        const PULSE_LEN: u64 = 1_200; // 25 ms burst per beat
        for _ in 0..3 {
            let mut samples = Vec::with_capacity(FRAMES_PER_BLOCK * 2);
            for _ in 0..FRAMES_PER_BLOCK {
                let pos = self.sample_index % BEAT_SAMPLES;
                let s = if pos < PULSE_LEN {
                    let t = pos as f32 / SR as f32;
                    let env = 1.0 - (pos as f32 / PULSE_LEN as f32);
                    (2.0 * std::f32::consts::PI * 90.0 * t).sin() * env * 0.9
                } else {
                    0.0
                };
                samples.push(s);
                samples.push(s);
                self.sample_index += 1;
            }
            out.push(AudioBlock {
                transport: None,
                sample_rate: SR,
                channels: 2,
                samples,
            });
        }
        true
    }

    fn label(&self) -> &'static str {
        "click-loopback"
    }
}

#[test]
fn stopped_midi_clock_preserves_audio_tracker_beats_and_reports_midi_stopped() {
    let snap = Arc::new(Mutex::new(Some(mosh_midi::MidiClockSnapshot {
        playing: false,
        bpm: 128.0,
        ppq: 4.0,
    })));
    let mut core = AppCore::new(
        default_project(),
        InputMux::new(None, Some(Box::new(ClickLoopback::new()))),
        Controls::new(vec![Box::new(MockMidiClockControl { snap })]),
    );
    let t0 = Instant::now();
    let mut saw_beat = false;
    // 3 blocks * 256 frames = 16 ms/step -> 500 steps = 8 s (well past TempoTracker lock window).
    for step in 0..500u64 {
        let frame = core.step(t0 + Duration::from_millis(step * 16));
        assert_eq!(frame.source, SourceKind::Loopback);
        assert!(!frame.midi_sync);
        assert_eq!(frame.tempo_source, TempoSource::MidiStopped);
        if frame.analysis.events.contains(EventFlags::BEAT) {
            saw_beat = true;
        }
    }
    assert!(
        saw_beat,
        "stopped external MIDI clock must not strip audio-tracker BEAT events"
    );
}

#[test]
fn paused_song_zeroes_reactive_audio_and_enters_low_power_idle() {
    let mut samples = Vec::with_capacity(512);
    for i in 0..256 {
        let t = i as f32 / 48_000.0;
        let s = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.85;
        samples.push(s);
        samples.push(s);
    }
    let loud_song_block = AudioBlock {
        transport: Some(Transport {
            tempo_bpm: 124.0,
            ppq: 2.0,
            bar_start_ppq: 0.0,
            sig_num: 4,
            sig_den: 4,
            playing: true,
            sample_pos: 0,
        }),
        sample_rate: 48_000,
        channels: 2,
        samples,
    };
    let song = Script::with_block(loud_song_block);
    let song_handle = song.clone();
    let mut mux = InputMux::new(None, None);
    mux.set_song(Box::new(song));
    let mut core = AppCore::new(session_project(), mux, Controls::new(Vec::new()));
    let t0 = Instant::now();

    let mut playing_frame = core.step(t0);
    for step in 1..20u64 {
        playing_frame = core.step(t0 + Duration::from_millis(step * 16));
    }
    assert_eq!(playing_frame.source, SourceKind::Song);
    assert_eq!(playing_frame.tempo_source, TempoSource::SongAsd);
    assert!(playing_frame.analysis.playing);
    assert!(
        playing_frame.analysis.loudness > 0.02,
        "expected loud song before pause, got loudness = {}",
        playing_frame.analysis.loudness
    );
    assert!(!playing_frame.low_power_idle);

    // Pausing the song player stops emitting audio blocks and zeroes all reactive audio fields.
    core.set_song_paused(true);
    song_handle.clear_block();
    let paused = core.step(t0 + Duration::from_millis(20 * 16));
    assert_eq!(paused.source, SourceKind::Song);
    assert!(!paused.analysis.playing);
    assert_eq!(paused.analysis.loudness, 0.0);
    assert_eq!(paused.analysis.bands, [0.0; 3]);
    assert_eq!(paused.analysis.mel, [0.0; 24]);
    assert_eq!(paused.analysis.onset, 0.0);
    assert_eq!(paused.analysis.brightness, 0.0);
    assert_eq!(paused.analysis.intensity, 0.0);
    assert!(
        paused.low_power_idle,
        "paused song must engage low_power_idle cleanly"
    );
}


/// Every scene of the default grid gets its turn in a set, not only the ones that follow each
/// other in the grid (light_rush, kaleido and three more never came up in two hours).
#[test]
fn autopilot_goes_round_every_scene() {
    let project = default_project();
    let scenes = project.session.scenes.len();
    let mut show = mosh_show::Show::new(project);
    let mut bars_on = vec![0u32; scenes];
    // (level, bars, event on the first one): twenty songs, one after the other.
    let song = [
        (1, 8, EventFlags::SONG_START),
        (2, 16, EventFlags::LEVEL_UP),
        (3, 8, EventFlags::LEVEL_UP),
        (4, 16, EventFlags::DROP),
        (1, 12, EventFlags::BREAKDOWN),
        (4, 16, EventFlags::DROP),
        (2, 8, EventFlags::LEVEL_DOWN),
    ];
    let mut bar = 0i64;
    for _ in 0..20 {
        for (level, bars, event) in song {
            for i in 0..bars {
                let mut events = EventFlags::BAR | EventFlags::BEAT;
                if i == 0 {
                    events |= event;
                }
                if bar % 8 == 0 {
                    events |= EventFlags::PHRASE;
                }
                let frame = mosh_core::AnalysisFrame {
                    time_s: bar as f64 * 2.0,
                    ppq: bar as f64 * 4.0,
                    beat_index: bar * 4,
                    bar_index: bar,
                    tempo_bpm: 120.0,
                    playing: true,
                    source: TransportSource::Plugin,
                    loudness_db: -12.0,
                    level,
                    events,
                    ..mosh_core::AnalysisFrame::default()
                };
                let clip = show.update(&frame, &[]).layers[0].clip;
                let row = show.project().session.scenes.iter().position(|s| s.cells[0] == clip);
                bars_on[row.expect("a scene is on")] += 1;
                bar += 1;
            }
        }
    }
    let total: u32 = bars_on.iter().sum();
    for (row, &on) in bars_on.iter().enumerate() {
        let share = 100.0 * f64::from(on) / f64::from(total);
        assert!((1.0..=10.0).contains(&share), "scene {} is on {share:.1}%: {bars_on:?}", row + 1);
    }
}
