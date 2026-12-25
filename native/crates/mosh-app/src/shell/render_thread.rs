//! Background Vulkan render thread (`RenderThread`, `Command`, `UserEvent`, and `render_main`).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mosh_core::{ClipId, ControlEvent, Layer, MidiBinding, Project, ShowMode};
use mosh_render::{FramePacer, RenderError, WaitTimer};
use mosh_video::{RecordConfig, VideoRecorder};
use winit::event_loop::EventLoopProxy;

use crate::budget::{BudgetWatch, WARMUP_FRAMES};
use crate::core::{AppCore, AudioCaptureConfig, Lamps, Status};
use crate::editor::model::NoteSeverity;
use crate::monitor::{LayerMix, MasterMix};
use crate::preview::{
    PREVIEW_WIDTH, PREVIEW_WIDTH_COMPACT, Picture, PreviewClock, ThumbQueue, ThumbRequest,
    has_thumbnail,
};
use crate::settings::{AppSettings, PowerBudget};
use crate::shaders_watch::ShaderWatcher;
use crate::song::{AsdLoadOutcome, SongDeck, SongState};
use crate::virtual_out::{SHM_NAME, SPOUT_SENDER_NAME, VirtualOutput};
use crate::win::WindowHandle;

use super::persistence::recording_output_path;
use super::scene::{Pictures, Scene, VideoBank, render_frame};

const RETRY_AFTER: Duration = Duration::from_millis(500);
const ERROR_REPEAT: Duration = Duration::from_secs(10);
const IDLE_TICK: Duration = Duration::from_millis(16);
const HIDDEN_AUDIO_TICK: Duration = Duration::from_millis(40);
const DEEP_IDLE_TICK: Duration = Duration::from_millis(100);
const EDIT_IDLE_GRACE: Duration = Duration::from_secs(2);

/// Whether low-power 12 FPS idle throttling is allowed at `now`.
///
/// Returns `false` for 2 seconds after a live project, control, selection, or mix edit so
/// parameter tweaks render responsively even while audio transport is stopped and silent.
pub(crate) fn idle_allowed(last_edit: Option<Instant>, now: Instant) -> bool {
    last_edit.is_none_or(|at| now.saturating_duration_since(at) >= EDIT_IDLE_GRACE)
}

/// Whether this frame drops to the 12 FPS idle pace: only offscreen, with the transport stopped
/// and silent, and nothing else waiting for frames. A visible stage keeps its normal pace between
/// songs, because the audience is still looking at it.
fn low_power_pace(
    transport_idle: bool,
    has_stage: bool,
    export_active: bool,
    thumb_work: bool,
    last_edit: Option<Instant>,
    now: Instant,
) -> bool {
    transport_idle
        && !has_stage
        && !export_active
        && !thumb_work
        && idle_allowed(last_edit, now)
}

/// Apply a UI `MasterMix` update only when `base_rev >= current_rev`, preventing a stale UI frame
/// from overwriting a concurrent MIDI Blackout/Hold/Crossfader change.
pub(crate) fn apply_ui_master_mix(
    current_rev: u64,
    current: &mut MasterMix,
    base_rev: u64,
    next: MasterMix,
) -> bool {
    if base_rev < current_rev || *current == next {
        return false;
    }
    *current = next;
    true
}

/// Apply a UI `LayerMix` update only when `base_rev >= current_rev`, preventing a stale UI frame
/// from overwriting a concurrent MIDI Bypass/Solo toggle.
pub(crate) fn apply_ui_layer_mix(
    current_rev: u64,
    current: &mut LayerMix,
    base_rev: u64,
    next: LayerMix,
) -> bool {
    if base_rev < current_rev || *current == next {
        return false;
    }
    *current = next;
    true
}

fn target_pacer_fps(base_fps: u32, budget: PowerBudget) -> u32 {
    if base_fps == 0 {
        if budget.active_label == "Performance" {
            0
        } else {
            budget.stage_fps
        }
    } else {
        budget.stage_fps.min(base_fps)
    }
}
/// Maximum width of UI preview frames forwarded while full-res export (`MP4` / `Spout2`) runs.
const EXPORT_UI_PREVIEW_MAX_WIDTH: u32 = 480;
/// Commands from the window thread to the render thread.
pub(super) enum Command {
    Resize(u32, u32),
    /// The stage window (re)appeared or moved: rebuild the surface on this handle.
    ReplaceSurface {
        handle: WindowHandle,
        size: (u32, u32),
        monitor: Option<u32>,
    },
    /// There is no stage window: keep the show running offscreen.
    DetachSurface,
    SetMode(ShowMode),
    /// An edited project from the control window: hot-applied live in place without retriggering.
    SetProject(Project),
    /// A control event from the control window (a launch, a stop, a live parameter).
    Control(ControlEvent),
    /// Live master output controls (opacity, blackout, hold, monitor source).
    SetMasterMix { base_rev: u64, mix: MasterMix },
    /// Per-layer performance mix overrides (bypass, solo).
    SetLayerMix { base_rev: u64, mix: LayerMix },
    /// Currently selected clip in the editor, for MonitorSource::SelectedClip.
    SetSelectedClip(Option<ClipId>),
    /// Tap-tempo beat pulse.
    TapTempo,
    /// Manual BPM override (`None` returns to Live/Loopback).
    SetManualBpm(Option<f32>),
    /// Multiply current tempo by `factor` (e.g. `0.5` for ÷2, `2.0` for ×2).
    NudgeBpmFactor(f32),
    /// Scrub standalone Arrangement playhead to `ppq` beats.
    ScrubArrangement(f64),
    /// Apply updated Audio/MIDI/Recording/GPU user preferences live.
    UpdateSettings(AppSettings),
    /// Set Song Player speaker volume (`0.0..=1.0`).
    SongSetVolume(f32),
    /// Arm or cancel MIDI Learn for the next incoming Note/CC.
    ArmMidiLearn(Option<ControlEvent>),
    /// Toggle hardware H.264 MP4 recording.
    ToggleRecording,
    /// Toggle Windows shared-memory virtual output (`Local\ilanaVisual_Output`).
    ToggleVirtualOut,
    /// Load, compile, register (`custom:<stem>`), and watch a `.wgsl` file for hot-reload.
    LoadCustomShader(PathBuf),
    /// Add an `.mp3` / `.wav` song to the built-in player (plays now if idle, else joins Up Next).
    EnqueueSong { path: PathBuf, play_now: bool },
    /// Attach an Ableton `.asd` warp grid to the active song, or load/queue its companion audio.
    LoadAsd {
        audio: Option<PathBuf>,
        info: mosh_als::AsdInfo,
        play_now: bool,
    },
    /// Play / pause the built-in song player.
    SongTogglePlay,
    /// Skip to next queued song (or restart current).
    SongNext,
    /// Seek current song to `seconds`.
    SongSeek(f64),
    /// Immediately play queued song at index `usize`.
    SongPlayQueued(usize),
    /// Remove queued song at index `usize`.
    SongRemoveQueued(usize),
    /// Clear the Up-Next song queue.
    SongClearQueue,
    /// Eject current song and return audio input to Live / System Loopback.
    SongEject,
    /// Apply resolved battery / iGPU power budget limits live.
    SetPowerBudget(PowerBudget),
    /// Send preview frames of the stage, or stop sending them.
    SetPreview(bool),
    /// Adjust live preview readback width (`PREVIEW_WIDTH_COMPACT` vs `PREVIEW_WIDTH`).
    SetPreviewWidth(u32),
    /// Draw one clip thumbnail.
    Thumb(ThumbRequest),
    Quit,
}

/// Events from the render thread to the window thread.
#[derive(Clone, Debug)]
pub enum UserEvent {
    Status(Status),
    /// The surface was lost (a monitor went away): re-place the stage window.
    SurfaceLost,
    /// A user-visible status bar notification (e.g. song loaded / queued, recording error).
    StatusNote(NoteSeverity, String),
    /// One frame of the stage preview.
    Preview(Picture),
    /// A clip thumbnail, or `None` when that look has no picture.
    Thumb { key: u64, picture: Option<Picture> },
    /// A thumbnail request that could not be taken now: the control window asks again.
    ThumbRetry(u64),
    /// A MIDI controller binding captured during MIDI Learn mode.
    MidiLearned(MidiBinding),
    /// Live mix state updated by MIDI controller events (crossfader, blackout, bypass, solo).
    SyncMix {
        rev: u64,
        master: MasterMix,
        layer_mix: LayerMix,
    },
    /// Default transition duration adjusted live by MIDI controller.
    SyncDefaultTransitionBeats(f32),
    /// Clip parameter adjusted live by an external MIDI controller.
    SyncLiveParam {
        layer: usize,
        index: usize,
        value: f32,
    },
    /// Mix of a master device adjusted live by an external MIDI controller.
    SyncLiveMasterEffect {
        kind: mosh_core::EffectKind,
        value: f32,
    },
    /// Layer opacity adjusted live by an external MIDI controller.
    SyncLiveOpacity {
        layer: usize,
        value: f32,
    },
    /// Recording & Spout2/SHM virtual output live state.
    StreamState {
        recording: bool,
        elapsed_s: f32,
        virtual_out: bool,
        spout_active: bool,
    },
    /// Active Vulkan GPU adapter and connected hardware MIDI controller name.
    DeviceInfo {
        gpu_name: String,
        connected_midi: Option<String>,
    },
    /// A custom `.wgsl` shader finished compiling (name without `custom:` prefix).
    CustomShaderLoaded {
        name: String,
        ok: bool,
        message: String,
    },
    /// Live state of the built-in `.mp3` / `.wav` song player and Up-Next queue.
    SongState(SongState),
    /// Files selected in the background Windows Open File dialog.
    PickedSongs(Vec<PathBuf>),
    /// An Ableton `.asd` warp-grid file selected in the background Open File dialog.
    PickedAsd(PathBuf),
    /// A `.ron` show project selected in the background Open File dialog.
    PickedOpenProject(PathBuf),
    /// A `.ron` destination chosen in the background Save As dialog (`None` when canceled).
    PickedSaveProject(Option<PathBuf>),
    /// A video file selected for an overlay clip in the background Open File dialog.
    PickedVideoFile(ClipId, PathBuf),
}

pub(super) struct RenderHandle {
    pub(super) tx: Sender<Command>,
    pub(super) thread: Option<JoinHandle<()>>,
}

/// The render thread's state.
pub(super) struct RenderThread {
    core: AppCore,
    project_layers: Vec<Layer>,
    scene: Option<Scene>,
    videos: VideoBank,
    handle: Option<WindowHandle>,
    monitor: Option<u32>,
    size: (u32, u32),
    master: MasterMix,
    layer_mix: LayerMix,
    /// Monotonic revision incremented on render-thread/MIDI mix mutations to reject stale UI overwrites.
    mix_rev: u64,
    /// Timestamp of the last live project/control/mix/selection edit (holds off 12 FPS idle throttling).
    last_edit_at: Option<Instant>,
    selected_clip: Option<ClipId>,
    rx: Receiver<Command>,
    proxy: EventLoopProxy<UserEvent>,
    budget: BudgetWatch,
    /// `ILANAVISUAL_BUDGET_LOG=1`: log every budget window's averages, not only an exceed.
    budget_log: Option<Instant>,
    /// The frame rate cap: renders at most this many frames a second.
    pacer: FramePacer,
    /// CLI `--fps` baseline (before Battery / Balanced tier caps are applied).
    base_fps: u32,
    /// Currently configured `pacer` cap (avoids re-creating `FramePacer` when unchanged).
    current_pacer_fps: u32,
    /// Active battery / iGPU budget resolved by the shell.
    power_budget: PowerBudget,
    /// Adaptive resolution multiplier (`1.0`, `0.80`, `0.65`) driven by sustained GPU load.
    adaptive_scale: f32,
    over_budget_since: Option<Instant>,
    under_budget_since: Option<Instant>,
    /// 12 FPS cap used while audio is silent and Ableton/Song transport is stopped.
    idle_clock: PreviewClock,
    /// Cadence for sending `UserEvent::Status` updates to the UI thread.
    status_interval: Duration,
    /// Target FPS for recording metadata (`--fps`, or 60 when uncapped).
    record_fps: u32,
    /// High-resolution waitable timer for frame pacing.
    timer: WaitTimer,
    paced_frames: u64,
    /// The control window is showing the output monitor / preview.
    preview_on: bool,
    /// Target UI preview width (`PREVIEW_WIDTH_COMPACT` when narrow, `PREVIEW_WIDTH` when expanded).
    preview_width: u32,
    /// Re-composite stacked target once without reallocating VRAM when mix changes under HOLD.
    hold_dirty: bool,
    /// Remaining frames to flush updated preview through AsyncReadback while HOLD is active.
    hold_flush_frames: u8,
    preview_clock: PreviewClock,
    /// Rate limiter for forwarding frames to the control window when full-rate export is running.
    preview_send_clock: PreviewClock,
    /// Hot-reloading watcher for custom `.wgsl` files.
    shader_watcher: ShaderWatcher,
    /// Built-in `.mp3` / `.wav` song player & Up-Next queue.
    song_deck: SongDeck,
    last_song_changes: u64,
    last_sent_song: SongState,
    /// Active H.264/AAC `.mp4` recorder, if recording.
    recorder: Option<VideoRecorder>,
    /// Active Spout2 + Windows shared-memory virtual output, if enabled.
    virtual_out: Option<VirtualOutput>,
    /// Reusable RGBA resize scratch buffers for recorder / virtual output dimension mismatches.
    rec_resize_buf: Vec<u8>,
    vout_resize_buf: Vec<u8>,
    /// Live user preferences (Audio input, MIDI port, Recording config, GPU choice).
    settings: AppSettings,
    /// Last reported tempo BPM (used by ÷2 / ×2 nudge).
    last_tempo_bpm: f32,
    /// Last connected MIDI port name mirrored to the UI.
    last_midi_port: Option<String>,
    /// Last active Vulkan GPU name mirrored to the UI.
    last_gpu_name: String,
    /// Clip thumbnails waiting for a frame: one per frame, none while the renderer warms up.
    thumb_queue: ThumbQueue,
    lamps: Lamps,
    started: Instant,
    last_status: Option<Instant>,
    last_error: Option<(Instant, String)>,
    retry_at: Option<Instant>,
}

impl RenderThread {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        project: Project,
        handle: Option<WindowHandle>,
        size: (u32, u32),
        monitor: Option<u32>,
        rx: Receiver<Command>,
        proxy: EventLoopProxy<UserEvent>,
        fps: u32,
        settings: AppSettings,
    ) -> RenderThread {
        let project_layers = project.session.layers.clone();
        let layer_mix = LayerMix::from_saved(&project.layer_mix, project_layers.len());
        let mut song_deck = SongDeck::new();
        song_deck.set_volume(settings.song_volume);
        let mut core = AppCore::open(project);
        core.set_song_source(Box::new(song_deck.audio_source()));
        core.set_audio_config(AudioCaptureConfig {
            kind: settings.audio_mode.capture_kind(),
            device: settings.audio_device.clone(),
            allow_plugin: settings.audio_mode.allow_plugin(),
            gain: settings.audio_gain,
        });
        core.set_midi_port(settings.midi_port.clone());
        let power_budget = settings
            .power_profile
            .resolve(crate::win::is_on_battery(), false, fps);
        let pacer_fps = target_pacer_fps(fps, power_budget);
        RenderThread {
            core,
            project_layers,
            scene: None,
            videos: VideoBank::default(),
            handle,
            monitor,
            size,
            master: MasterMix {
                mosh_disabled: settings.mosh_disabled,
                ..MasterMix::default()
            },
            layer_mix,
            mix_rev: 0,
            last_edit_at: None,
            selected_clip: None,
            rx,
            proxy,
            budget: BudgetWatch::new(),
            budget_log: std::env::var_os("ILANAVISUAL_BUDGET_LOG").map(|_| Instant::now()),
            pacer: FramePacer::new(pacer_fps),
            base_fps: fps,
            current_pacer_fps: pacer_fps,
            power_budget,
            adaptive_scale: 1.0,
            over_budget_since: None,
            under_budget_since: None,
            idle_clock: PreviewClock::new(12),
            status_interval: Duration::from_millis(power_budget.status_interval_ms),
            record_fps: if fps == 0 { 60 } else { fps.clamp(15, 60) },
            timer: WaitTimer::new(),
            paced_frames: 0,
            preview_on: false,
            preview_width: PREVIEW_WIDTH_COMPACT,
            hold_dirty: false,
            hold_flush_frames: 0,
            preview_clock: PreviewClock::new(power_budget.preview_fps),
            preview_send_clock: PreviewClock::new(power_budget.preview_fps),
            shader_watcher: ShaderWatcher::new(),
            song_deck,
            last_song_changes: 0,
            last_sent_song: SongState::default(),
            recorder: None,
            virtual_out: None,
            rec_resize_buf: Vec::new(),
            vout_resize_buf: Vec::new(),
            settings,
            last_tempo_bpm: 120.0,
            last_midi_port: None,
            last_gpu_name: String::new(),
            thumb_queue: ThumbQueue::new(),
            lamps: Lamps::default(),
            started: Instant::now(),
            last_status: None,
            last_error: None,
            retry_at: Some(Instant::now()),
        }
    }

    fn effective_layers(&self) -> Vec<Layer> {
        let has_stage = self.handle.is_some();
        let export_active = self.recorder.is_some() || self.virtual_out.is_some();
        let offscreen_cap = if !has_stage && !export_active {
            (self.preview_width.max(320) as f32 / self.size.0.max(1) as f32).clamp(0.25, 1.0)
        } else {
            1.0
        };
        let max_scale = self.power_budget.max_layer_scale.min(offscreen_cap);
        let adapt = self.adaptive_scale;
        self.project_layers
            .iter()
            .copied()
            .map(|mut layer| {
                layer.internal_scale = (layer.internal_scale.min(max_scale) * adapt).clamp(0.25, 1.0);
                layer
            })
            .collect()
    }

    fn effective_scales(&self) -> Vec<f32> {
        self.effective_layers()
            .iter()
            .map(|layer| layer.internal_scale)
            .collect()
    }

    fn rebuild_slots_for_power(&mut self) {
        let effective = self.effective_layers();
        if let Some(scene) = self.scene.as_mut() {
            scene.rebuild_slots(&effective);
        }
    }

    fn sync_effective_slots(&mut self, old_scales: &[f32]) {
        if self.effective_scales() != old_scales {
            self.rebuild_slots_for_power();
        }
    }

    fn apply_power_budget(&mut self, budget: PowerBudget) {
        let old_scales = self.effective_scales();
        self.power_budget = budget;
        if !budget.adaptive_scaling {
            self.adaptive_scale = 1.0;
            self.over_budget_since = None;
            self.under_budget_since = None;
        }
        self.status_interval = Duration::from_millis(budget.status_interval_ms);
        self.preview_clock.set_fps(budget.preview_fps);
        self.preview_send_clock.set_fps(budget.preview_fps);
        let next_fps = target_pacer_fps(self.base_fps, budget);
        if next_fps != self.current_pacer_fps {
            self.pacer = FramePacer::new(next_fps);
            self.current_pacer_fps = next_fps;
        }
        self.sync_effective_slots(&old_scales);
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Resize(width, height) => {
                if width == 0 || height == 0 {
                    return;
                }
                self.size = (width, height);
                let effective = self.effective_layers();
                let result = match self.scene.as_mut() {
                    Some(scene) => scene.rescale(self.size, &effective),
                    None => Ok(false),
                };
                match result {
                    Ok(true) => self.reapply_custom_shaders(),
                    Ok(false) => {}
                    Err(error) => self.recover(&error),
                }
            }
            Command::ReplaceSurface {
                handle,
                size,
                monitor,
            } => {
                self.handle = Some(handle);
                self.monitor = monitor;
                if size.0 > 0 && size.1 > 0 {
                    self.size = size;
                }
                if self.scene.is_none() {
                    self.build();
                    return;
                }
                let effective = self.effective_layers();
                let result = match self.scene.as_mut() {
                    Some(scene) => scene
                        .move_stage(handle, self.monitor)
                        .and_then(|()| scene.rescale(self.size, &effective)),
                    None => Ok(false),
                };
                match result {
                    Ok(rebuilt) => {
                        self.retry_at = None;
                        if rebuilt {
                            self.reapply_custom_shaders();
                        }
                    }
                    Err(error) => self.recover(&error),
                }
            }
            Command::DetachSurface => {
                let old_scales = self.effective_scales();
                self.handle = None;
                self.monitor = None;
                if let Some(scene) = self.scene.as_mut() {
                    scene.detach_stage();
                }
                self.sync_effective_slots(&old_scales);
            }
            Command::SetMode(mode) => self.core.set_mode(mode),
            Command::SetProject(project) => {
                self.last_edit_at = Some(Instant::now());
                self.videos.retain_clips(&project.clips);
                let old_scales = self.effective_scales();
                self.project_layers = project.session.layers.clone();
                self.sync_effective_slots(&old_scales);
                // If a currently playing clip switched visualizers (e.g. tunnel -> loom), drop its
                // carried mosh buffer so the new look appears immediately without smearing the old one.
                if let Some(scene) = self.scene.as_mut()
                    && let Some(visuals) = scene.visuals.as_mut()
                {
                    let old_clips = &self.core.show().project().clips;
                    for (layer_idx, slot) in scene.slots.iter().enumerate() {
                        let Some(clip_id) = slot.last_clip else { continue };
                        let old_vis = old_clips
                            .iter()
                            .find(|c| c.id == clip_id)
                            .map(|c| c.visualizer.as_str());
                        let new_vis = project
                            .clips
                            .iter()
                            .find(|c| c.id == clip_id)
                            .map(|c| c.visualizer.as_str());
                        if old_vis != new_vis {
                            visuals.mosh.invalidate(layer_idx);
                        }
                    }
                }
                let before_mix = self.layer_mix;
                self.layer_mix.clamp_layers(self.project_layers.len());
                if self.layer_mix != before_mix {
                    self.mix_rev = self.mix_rev.wrapping_add(1);
                    let _ = self.proxy.send_event(UserEvent::SyncMix {
                        rev: self.mix_rev,
                        master: self.master,
                        layer_mix: self.layer_mix,
                    });
                }
                self.core.update_project(project);
                if self.master.hold {
                    self.hold_dirty = true;
                    self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                }
            }
            Command::Control(event) => {
                self.last_edit_at = Some(Instant::now());
                self.core.queue_control(event);
            }
            Command::SetMasterMix { base_rev, mix } => {
                self.last_edit_at = Some(Instant::now());
                if apply_ui_master_mix(self.mix_rev, &mut self.master, base_rev, mix) {
                    self.hold_dirty = true;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                }
            }
            Command::SetLayerMix { base_rev, mix } => {
                self.last_edit_at = Some(Instant::now());
                if apply_ui_layer_mix(self.mix_rev, &mut self.layer_mix, base_rev, mix) {
                    self.hold_dirty = true;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                }
            }
            Command::SetSelectedClip(selected) => {
                self.last_edit_at = Some(Instant::now());
                if self.selected_clip != selected {
                    self.selected_clip = selected;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                }
            }
            Command::TapTempo => {
                self.core.tap_tempo(Instant::now());
            }
            Command::SetManualBpm(bpm) => {
                self.core.set_manual_bpm(bpm, Instant::now());
            }
            Command::NudgeBpmFactor(factor) => {
                let base = self
                    .core
                    .manual_bpm()
                    .unwrap_or(self.last_tempo_bpm)
                    .clamp(40.0, 240.0);
                let next = (base * factor).clamp(40.0, 240.0);
                self.core.set_manual_bpm(Some(next), Instant::now());
                self.status_note(format!("tempo set to {next:.1} BPM"));
            }
            Command::ScrubArrangement(ppq) => {
                self.core.scrub_ppq(ppq);
            }
            Command::UpdateSettings(next) => {
                let gpu_changed = next.gpu_choice != self.settings.gpu_choice;
                if self.master.mosh_disabled != next.mosh_disabled {
                    self.master.mosh_disabled = next.mosh_disabled;
                    self.hold_dirty = true;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                }
                self.core.set_audio_config(AudioCaptureConfig {
                    kind: next.audio_mode.capture_kind(),
                    device: next.audio_device.clone(),
                    allow_plugin: next.audio_mode.allow_plugin(),
                    gain: next.audio_gain,
                });
                self.core.set_midi_port(next.midi_port.clone());
                self.song_deck.set_volume(next.song_volume);
                self.settings = next;
                if gpu_changed {
                    self.scene = None;
                    self.retry_at = Some(Instant::now());
                    self.status_note(format!(
                        "switching Vulkan GPU to {:?}…",
                        self.settings.gpu_choice
                    ));
                }
            }
            Command::SongSetVolume(vol) => {
                self.song_deck.set_volume(vol);
                self.settings.song_volume = vol.clamp(0.0, 1.0);
                self.send_song_state(true);
            }
            Command::ArmMidiLearn(target) => {
                self.core.arm_midi_learn(target);
            }
            Command::ToggleRecording => self.toggle_recording(),
            Command::ToggleVirtualOut => self.toggle_virtual_out(),
            Command::LoadCustomShader(path) => self.load_custom_shader(&path),
            Command::EnqueueSong { path, play_now } => {
                let msg = self.song_deck.enqueue(path, play_now);
                self.status_note(msg);
                self.send_song_state(true);
            }
            Command::LoadAsd {
                audio,
                info,
                play_now,
            } => {
                let has_grid = !info.warp_markers.is_empty() || info.bpm.is_some();
                match self.song_deck.load_asd(audio, info, play_now) {
                    AsdLoadOutcome::Attached(msg) => {
                        self.core.set_manual_bpm(None, Instant::now());
                        self.status_note(msg);
                        self.send_song_state(true);
                    }
                    AsdLoadOutcome::Loading(msg) => {
                        if has_grid {
                            self.core.set_manual_bpm(None, Instant::now());
                        }
                        self.status_note(msg);
                        self.send_song_state(true);
                    }
                    AsdLoadOutcome::BpmOnly { bpm, message } => {
                        self.core.set_manual_bpm(Some(bpm), Instant::now());
                        self.status_note(message);
                    }
                    AsdLoadOutcome::Unusable(msg) => {
                        self.status_note_with(NoteSeverity::Warn, msg);
                    }
                }
            }
            Command::SongTogglePlay => {
                self.song_deck.toggle_play();
                self.send_song_state(true);
            }
            Command::SongNext => {
                if let Some(msg) = self.song_deck.next_song() {
                    self.status_note(msg);
                }
                self.send_song_state(true);
            }
            Command::SongSeek(seconds) => {
                self.song_deck.seek_s(seconds);
                self.send_song_state(true);
            }
            Command::SongPlayQueued(index) => {
                if let Some(msg) = self.song_deck.play_queued(index) {
                    self.status_note(msg);
                }
                self.send_song_state(true);
            }
            Command::SongRemoveQueued(index) => {
                self.song_deck.remove_queued(index);
                self.send_song_state(true);
            }
            Command::SongClearQueue => {
                self.song_deck.clear_queue();
                self.status_note("cleared Up-Next song queue".to_string());
                self.send_song_state(true);
            }
            Command::SongEject => {
                self.song_deck.eject();
                self.status_note("song ejected — listening to Live / System Loopback".to_string());
                self.send_song_state(true);
            }
            Command::SetPowerBudget(budget) => self.apply_power_budget(budget),
            Command::SetPreview(on) => {
                self.preview_on = on;
                if on && self.master.hold {
                    self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                }
            }
            Command::SetPreviewWidth(w) => {
                let clamped = w.clamp(128, PREVIEW_WIDTH);
                if self.preview_width != clamped {
                    let old_scales = self.effective_scales();
                    self.preview_width = clamped;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                    self.sync_effective_slots(&old_scales);
                }
            }
            Command::Thumb(request) => {
                if !has_thumbnail(&request.visualizer) {
                    self.send_thumb(request.key, None);
                } else if let Some(dropped) = self.thumb_queue.push(request) {
                    let _ = self.proxy.send_event(UserEvent::ThumbRetry(dropped.key));
                }
            }
            Command::Quit => {}
        }
    }

    /// One frame: wait for its slot, analyse, decide, draw, present (or composite offscreen), report.
    fn frame(&mut self) {
        if self.pacer.is_capped() {
            let wait = self.pacer.wait_for(Instant::now());
            if !wait.is_zero() {
                self.timer.wait(wait);
                self.pacer.resync_if_stalled(Instant::now());
                self.paced_frames += 1;
            }
        }
        let frame_start = Instant::now();
        for msg in self.song_deck.poll() {
            if msg.starts_with("could not load song ") {
                self.status_note_with(NoteSeverity::Error, msg);
            } else {
                self.status_note(msg);
            }
        }
        let song_changes = self.song_deck.song_changes();
        if song_changes != self.last_song_changes {
            self.last_song_changes = song_changes;
            self.core.trigger_song_start();
            self.send_song_state(true);
        }
        self.core.set_song_paused(self.song_deck.is_paused());
        let frame = self.core.step(frame_start);
        if frame.analysis.tempo_bpm >= 40.0 {
            self.last_tempo_bpm = frame.analysis.tempo_bpm;
        }
        // Forward live audio blocks to the MP4 AAC audio stream when recording with audio enabled.
        if let Some(rec) = self.recorder.as_mut()
            && rec.has_audio()
        {
            for block in self.core.last_audio_blocks() {
                rec.push_audio(block.sample_rate, block.channels, &block.samples);
            }
        }
        self.lamps.note(frame.analysis.events, frame_start);

        if let Some(binding) = frame.learned_midi {
            let _ = self.proxy.send_event(UserEvent::MidiLearned(binding));
        }
        if !frame.live_events.is_empty() {
            let mut mix_dirty = false;
            for ev in &frame.live_events {
                match *ev {
                    ControlEvent::SetCrossfader(x) => {
                        self.master.crossfader = x.clamp(0.0, 1.0);
                        self.hold_dirty = true;
                        if self.master.hold {
                            self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                        }
                        mix_dirty = true;
                    }
                    ControlEvent::SetMasterOpacity(op) => {
                        self.master.opacity = op.clamp(0.0, 1.0);
                        self.hold_dirty = true;
                        if self.master.hold {
                            self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                        }
                        mix_dirty = true;
                    }
                    ControlEvent::ToggleBlackout => {
                        self.master.blackout = !self.master.blackout;
                        self.hold_dirty = true;
                        if self.master.hold {
                            self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                        }
                        mix_dirty = true;
                    }
                    ControlEvent::ToggleHold => {
                        self.master.hold = !self.master.hold;
                        self.hold_dirty = true;
                        if self.master.hold {
                            self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                        }
                        mix_dirty = true;
                    }
                    ControlEvent::ToggleBypass(layer) => {
                        self.layer_mix.toggle_bypass(layer);
                        self.hold_dirty = true;
                        if self.master.hold {
                            self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                        }
                        mix_dirty = true;
                    }
                    ControlEvent::ToggleSolo(layer) => {
                        self.layer_mix.toggle_solo(layer);
                        self.hold_dirty = true;
                        if self.master.hold {
                            self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                        }
                        mix_dirty = true;
                    }
                    ControlEvent::SetDefaultTransitionBeats(beats) => {
                        let _ = self
                            .proxy
                            .send_event(UserEvent::SyncDefaultTransitionBeats(beats));
                    }
                    ControlEvent::SetParam {
                        layer,
                        index,
                        value,
                    } => {
                        let _ = self.proxy.send_event(UserEvent::SyncLiveParam {
                            layer,
                            index,
                            value,
                        });
                    }
                    ControlEvent::SetMasterEffect { kind, value } => {
                        let _ = self
                            .proxy
                            .send_event(UserEvent::SyncLiveMasterEffect { kind, value });
                    }
                    ControlEvent::SetOpacity { layer, value } => {
                        let _ = self
                            .proxy
                            .send_event(UserEvent::SyncLiveOpacity { layer, value });
                    }
                    _ => {}
                }
            }
            if mix_dirty {
                self.mix_rev = self.mix_rev.wrapping_add(1);
                let _ = self.proxy.send_event(UserEvent::SyncMix {
                    rev: self.mix_rev,
                    master: self.master,
                    layer_mix: self.layer_mix,
                });
            }
        }

        // Poll custom `.wgsl` files for live hot-reload (at most once per 250 ms).
        let reloaded = self.shader_watcher.poll(frame_start);
        if !reloaded.is_empty() {
            for (name, source) in reloaded {
                self.compile_custom_shader(&name, &source);
            }
        }

        let mut work_start = frame_start;
        if self.scene.is_none() && self.retry_at.is_none_or(|at| frame_start >= at) {
            self.build();
            self.thumb_queue.renderer_rebuilt();
            self.budget.warm_up(WARMUP_FRAMES);
            self.note(format!(
                "renderer built in {:.0} ms (not a frame: the budget counts from the next one)",
                frame_start.elapsed().as_secs_f32() * 1_000.0
            ));
            work_start = Instant::now();
        }
        let wants_stage = self.scene.as_ref().is_some_and(|scene| scene.stage.is_none());
        if wants_stage && self.handle.is_some() && self.retry_at.is_none_or(|at| frame_start >= at) {
            self.attach_stage();
            work_start = Instant::now();
        }

        // Detect background MP4 encoder failure immediately so UI never stays stuck on "REC".
        if self.recorder.as_ref().is_some_and(VideoRecorder::is_failed)
            && let Some(rec) = self.recorder.take()
        {
            match rec.finish() {
                Ok(_) => self.status_note_with(
                    NoteSeverity::Error,
                    "MP4 recording stopped unexpectedly".to_string(),
                ),
                Err(err) => self.status_note_with(
                    NoteSeverity::Error,
                    format!("MP4 recording stopped (encoder error): {err}"),
                ),
            }
            self.send_stream_state();
        }

        let mut cpu_ms = 0.0;
        let mut gpu_ms = 0.0;
        let has_stage = self.scene.as_ref().is_some_and(|scene| scene.stage.is_some());
        let export_active = self.recorder.is_some() || self.virtual_out.is_some();
        let thumb_work = self.thumb_queue.has_work();
        // In offscreen mode (`OutputMode::Off`, no export):
        // - If nobody is watching (minimized / preview off & no thumbs), skip GPU rendering (0%).
        // - If Master HOLD has finished flushing its frozen frame (& no thumbs), skip GPU rendering (0%).
        // - When Ableton / audio transport is stopped and silent, drop GPU work to 12 FPS idle.
        // - Otherwise pace offscreen rendering to `preview_clock` (15-30 FPS).
        let offscreen_idle = !has_stage && !export_active && !self.preview_on && !thumb_work;
        let offscreen_held = !has_stage
            && !export_active
            && self.master.hold
            && self.hold_flush_frames == 0
            && !thumb_work;
        let low_power_wait = low_power_pace(
            frame.low_power_idle,
            has_stage,
            export_active,
            thumb_work,
            self.last_edit_at,
            frame_start,
        );
        let offscreen_due = if offscreen_idle || offscreen_held {
            false
        } else if low_power_wait {
            self.idle_clock.due(frame_start)
        } else if !has_stage && !export_active {
            self.preview_clock.due(frame_start) || thumb_work
        } else {
            true
        };

        if self.scene.is_some() && offscreen_due {
            let preview_req = if !has_stage && !export_active {
                self.preview_on
            } else {
                self.preview_on && self.preview_clock.due(frame_start)
            };
            let export_size = self
                .recorder
                .as_ref()
                .map(VideoRecorder::size)
                .or_else(|| self.virtual_out.as_ref().map(VirtualOutput::size))
                .unwrap_or_else(|| self.settings.record_resolution.dimensions(self.size));
            let pictures = Pictures {
                preview: preview_req,
                export: export_active,
                export_size,
                preview_width: self.preview_width,
                thumb: self.thumb_queue.next_frame(),
            };
            let hold_refresh = std::mem::take(&mut self.hold_dirty);
            if self.master.hold && self.hold_flush_frames > 0 {
                self.hold_flush_frames -= 1;
            }
            let asked = pictures.thumb.as_ref().map(|request| request.visualizer.clone());
            let from_states: Vec<Option<mosh_core::LayerState>> = (0..frame.plan.layers.len())
                .map(|index| self.core.show().transition_from_state(index, &frame.analysis))
                .collect();
            if let Some(scene) = self.scene.as_mut() {
                let t = self.started.elapsed().as_secs_f32();
                match render_frame(
                    scene,
                    &frame.plan,
                    &from_states,
                    &frame.analysis,
                    t,
                    work_start,
                    &mut self.videos,
                    self.core.show().project(),
                    pictures,
                    self.master,
                    self.layer_mix,
                    self.selected_clip,
                    hold_refresh,
                ) {
                    Ok(outcome) => {
                        cpu_ms = outcome.cpu_ms;
                        gpu_ms = outcome.gpu_ms;
                        if outcome.surface_lost {
                            let _ = self.proxy.send_event(UserEvent::SurfaceLost);
                        }
                        if let Some(picture) = outcome.preview {
                            if let Some(rec) = self.recorder.as_mut() {
                                let (rw, rh) = rec.size();
                                if (picture.width, picture.height) == (rw, rh) {
                                    rec.push_rgba(picture.width, picture.height, &picture.rgba);
                                } else if resize_rgba_into(
                                    picture.width,
                                    picture.height,
                                    &picture.rgba,
                                    rw,
                                    rh,
                                    &mut self.rec_resize_buf,
                                ) {
                                    rec.push_rgba(rw, rh, &self.rec_resize_buf);
                                }
                            }
                            if let Some(vout) = self.virtual_out.as_mut() {
                                let (vw, vh) = vout.size();
                                if (picture.width, picture.height) == (vw, vh) {
                                    vout.publish_rgba(picture.width, picture.height, &picture.rgba);
                                } else if resize_rgba_into(
                                    picture.width,
                                    picture.height,
                                    &picture.rgba,
                                    vw,
                                    vh,
                                    &mut self.vout_resize_buf,
                                ) {
                                    vout.publish_rgba(vw, vh, &self.vout_resize_buf);
                                }
                            }
                            let send_ui = self.preview_on
                                && (!export_active || self.preview_send_clock.due(frame_start));
                            if send_ui {
                                let ui_picture = if export_active {
                                    downscale_preview_picture(picture, self.preview_width)
                                } else {
                                    picture
                                };
                                let _ = self.proxy.send_event(UserEvent::Preview(ui_picture));
                            }
                        }
                        for (key, picture) in outcome.thumbs {
                            self.thumb_queue.settled(key);
                            self.send_thumb(key, Some(picture));
                        }
                        if let Some(key) = outcome.thumb_failed {
                            self.thumb_queue.settled(key);
                            self.status_error_once(format!(
                                "thumbnail of {} could not be drawn",
                                asked.as_deref().unwrap_or("a clip")
                            ));
                            self.send_thumb(key, None);
                        }
                    }
                    Err(error) => {
                        if let Some(visuals) = scene.visuals.as_mut() {
                            visuals.overlay.forget_frames();
                        }
                        self.recover(&error);
                    }
                }
            }
            for key in self.thumb_queue.lost() {
                let _ = self.proxy.send_event(UserEvent::ThumbRetry(key));
            }
            // Idle offscreen frames say little about load. A stage runs at full pace even when the
            // music stops, so it still needs the scaling to hold that pace.
            if self.power_budget.adaptive_scaling
                && (has_stage || !frame.low_power_idle)
                && gpu_ms > 0.0
            {
                let target_fps = target_pacer_fps(self.base_fps, self.power_budget).max(15) as f32;
                let budget_ms = 1000.0 / target_fps;
                let prev_scale = self.adaptive_scale;
                if gpu_ms > budget_ms * 0.72 && gpu_ms < 500.0 {
                    self.under_budget_since = None;
                    let since = *self.over_budget_since.get_or_insert(frame_start);
                    if frame_start.saturating_duration_since(since) >= Duration::from_secs(2)
                        && self.adaptive_scale > 0.66
                    {
                        self.adaptive_scale = if self.adaptive_scale > 0.85 {
                            0.80
                        } else {
                            0.65
                        };
                        self.over_budget_since = Some(frame_start);
                    }
                } else if gpu_ms < budget_ms * 0.35 {
                    self.over_budget_since = None;
                    let since = *self.under_budget_since.get_or_insert(frame_start);
                    if frame_start.saturating_duration_since(since) >= Duration::from_secs(6)
                        && self.adaptive_scale < 0.99
                    {
                        self.adaptive_scale = if self.adaptive_scale < 0.75 {
                            0.80
                        } else {
                            1.0
                        };
                        self.under_budget_since = Some(frame_start);
                    }
                } else {
                    self.over_budget_since = None;
                    self.under_budget_since = None;
                }
                if (self.adaptive_scale - prev_scale).abs() > 1e-3 {
                    self.rebuild_slots_for_power();
                }
            } else {
                self.over_budget_since = None;
                self.under_budget_since = None;
            }
            if !has_stage && !self.pacer.is_capped() {
                // Without vsync or a frame cap, yield precisely so offscreen mode never spins hot.
                let wait = if low_power_wait {
                    self.idle_clock
                        .remaining(frame_start)
                        .clamp(Duration::from_millis(1), Duration::from_millis(50))
                } else {
                    IDLE_TICK
                };
                self.timer.wait(wait);
            }
        } else {
            // No GPU device yet, or frame skipped (idle / HOLD / stopped-transport / preview pace).
            let status_rem = self.last_status.map_or(Duration::ZERO, |at| {
                self.status_interval
                    .saturating_sub(frame_start.saturating_duration_since(at))
            });
            let render_rem = if offscreen_idle || offscreen_held {
                if frame.low_power_idle {
                    DEEP_IDLE_TICK
                } else {
                    HIDDEN_AUDIO_TICK
                }
            } else if low_power_wait {
                self.idle_clock.remaining(frame_start)
            } else if !has_stage && !export_active {
                self.preview_clock.remaining(frame_start)
            } else {
                Duration::from_millis(8)
            };
            let max_wait = if offscreen_idle && frame.low_power_idle {
                DEEP_IDLE_TICK
            } else {
                Duration::from_millis(50)
            };
            let wait = render_rem
                .min(status_rem.max(Duration::from_millis(1)))
                .clamp(Duration::from_millis(1), max_wait);
            self.timer.wait(wait);
        }

        for line in self.budget.sample(cpu_ms, gpu_ms, Instant::now()) {
            crate::log::line(line);
        }
        if let Some(at) = self.budget_log
            && at.elapsed() >= Duration::from_secs(1)
        {
            self.budget_log = Some(Instant::now());
            crate::log::line(format!(
                "budget window: render thread {:.2} ms, GPU {:.2} ms per frame",
                self.budget.last_cpu_ms(),
                self.budget.last_gpu_ms()
            ));
        }

        if self
            .last_status
            .is_none_or(|at| frame_start.saturating_duration_since(at) >= self.status_interval)
        {
            self.last_status = Some(frame_start);
            let status =
                Status::from_frame(&frame, gpu_ms, cpu_ms, self.lamps.levels(frame_start));
            let _ = self.proxy.send_event(UserEvent::Status(status));
            if self.recorder.is_some() || self.virtual_out.is_some() {
                self.send_stream_state();
            }
            self.send_song_state(false);
            let midi_now = self.core.connected_midi_port();
            let gpu_now = self
                .scene
                .as_ref()
                .map(Scene::adapter_name)
                .unwrap_or_default();
            if midi_now != self.last_midi_port || (!gpu_now.is_empty() && gpu_now != self.last_gpu_name) {
                self.last_midi_port = midi_now.clone();
                if !gpu_now.is_empty() {
                    self.last_gpu_name = gpu_now.clone();
                }
                let _ = self.proxy.send_event(UserEvent::DeviceInfo {
                    gpu_name: self.last_gpu_name.clone(),
                    connected_midi: midi_now,
                });
            }
        }
    }

    fn send_song_state(&mut self, force: bool) {
        let next = self.song_deck.state();
        let changed = force
            || next.current != self.last_sent_song.current
            || next.playing != self.last_sent_song.playing
            || next.loading != self.last_sent_song.loading
            || next.queue != self.last_sent_song.queue
            || (next.volume - self.last_sent_song.volume).abs() >= 0.01
            || (next.playing && (next.position_s - self.last_sent_song.position_s).abs() >= 0.25);
        if changed {
            self.last_sent_song = next.clone();
            let _ = self.proxy.send_event(UserEvent::SongState(next));
        }
    }

    fn status_note(&self, text: String) {
        self.status_note_with(NoteSeverity::Info, text);
    }

    fn status_note_with(&self, severity: NoteSeverity, text: String) {
        self.note(text.clone());
        let _ = self
            .proxy
            .send_event(UserEvent::StatusNote(severity, text));
    }

    fn send_stream_state(&self) {
        let _ = self.proxy.send_event(UserEvent::StreamState {
            recording: self.recorder.is_some(),
            elapsed_s: self.recorder.as_ref().map_or(0.0, VideoRecorder::elapsed_s),
            virtual_out: self.virtual_out.is_some(),
            spout_active: self
                .virtual_out
                .as_ref()
                .is_some_and(VirtualOutput::spout_active),
        });
    }

    fn toggle_recording(&mut self) {
        let old_scales = self.effective_scales();
        if let Some(rec) = self.recorder.take() {
            let path = rec.path().to_path_buf();
            match rec.finish() {
                Ok(stats) => self.status_note(format!(
                    "saved MP4 ({} frames, {} dropped{}): {}",
                    stats.frames_written,
                    stats.frames_dropped,
                    if stats.audio_samples_written > 0 {
                        ", with AAC audio"
                    } else {
                        ""
                    },
                    path.display()
                )),
                Err(err) => self.status_note_with(
                    NoteSeverity::Error,
                    format!("MP4 finalize error: {err}"),
                ),
            }
        } else {
            let path = recording_output_path(self.settings.record_dir.as_deref());
            let (w, h) = self.settings.record_resolution.dimensions(self.size);
            let cfg = RecordConfig {
                width: w,
                height: h,
                fps: self.record_fps,
                bitrate_bps: Some(self.settings.record_bitrate_mbps.clamp(4, 40) * 1_000_000),
                audio_sample_rate: self.settings.record_audio.then_some(48_000),
            };
            match VideoRecorder::start_with_config(&path, cfg) {
                Ok(rec) => {
                    let audio_tag = if rec.has_audio() { " + AAC" } else { "" };
                    self.status_note(format!(
                        "recording {w}x{h} @ {} fps H.264{audio_tag} -> {}",
                        self.record_fps,
                        path.display()
                    ));
                    self.recorder = Some(rec);
                }
                Err(err) => self.status_note_with(
                    NoteSeverity::Error,
                    format!("could not start MP4 recording: {err}"),
                ),
            }
        }
        self.sync_effective_slots(&old_scales);
        self.send_stream_state();
    }

    fn toggle_virtual_out(&mut self) {
        let old_scales = self.effective_scales();
        if self.virtual_out.take().is_some() {
            self.status_note("virtual output (Spout2 / SHM) stopped".to_string());
        } else {
            let (w, h) = self.settings.record_resolution.dimensions(self.size);
            match VirtualOutput::open(SHM_NAME, w, h) {
                Ok(vout) => {
                    let msg = if vout.spout_active() {
                        format!(
                            "Spout2 sender \"{SPOUT_SENDER_NAME}\" LIVE ({w}x{h}) + SHM {SHM_NAME}"
                        )
                    } else {
                        format!("virtual output live at {SHM_NAME} ({w}x{h} RGBA8)")
                    };
                    self.status_note(msg);
                    self.virtual_out = Some(vout);
                }
                Err(err) => self.status_note_with(
                    NoteSeverity::Error,
                    format!("could not open virtual output: {err}"),
                ),
            }
        }
        self.sync_effective_slots(&old_scales);
        self.send_stream_state();
    }

    fn load_custom_shader(&mut self, path: &Path) {
        match self.shader_watcher.register(path) {
            Ok((name, source)) => self.compile_custom_shader(&name, &source),
            Err(err) => {
                self.note(err.clone());
                let _ = self.proxy.send_event(UserEvent::CustomShaderLoaded {
                    name: String::new(),
                    ok: false,
                    message: err,
                });
            }
        }
    }

    fn compile_custom_shader(&mut self, name: &str, source: &str) {
        let Some(scene) = self.scene.as_mut() else {
            return;
        };
        let (Some(gpu), Some(visuals)) = (scene.gpu.as_ref(), scene.visuals.as_mut()) else {
            return;
        };
        match visuals.scenes.set_custom(gpu, name, source) {
            Ok(()) => {
                let msg = format!("custom shader compiled: custom:{name} (watching for edits)");
                self.note(msg.clone());
                let _ = self.proxy.send_event(UserEvent::CustomShaderLoaded {
                    name: name.to_string(),
                    ok: true,
                    message: msg,
                });
            }
            Err(err) => {
                let msg = format!("shader error in custom:{name}: {err}");
                self.note(msg.clone());
                let _ = self.proxy.send_event(UserEvent::CustomShaderLoaded {
                    name: name.to_string(),
                    ok: false,
                    message: msg,
                });
            }
        }
    }

    fn reapply_custom_shaders(&mut self) {
        if self.shader_watcher.is_empty() {
            return;
        }
        for (name, source) in self.shader_watcher.cached_sources() {
            self.compile_custom_shader(&name, &source);
        }
    }

    fn finish_outputs(&mut self) {
        self.song_deck.eject();
        if let Some(rec) = self.recorder.take() {
            let _ = rec.finish();
        }
        self.virtual_out = None;
    }

    fn send_thumb(&self, key: u64, picture: Option<Picture>) {
        let _ = self.proxy.send_event(UserEvent::Thumb { key, picture });
    }

    fn build(&mut self) {
        self.scene = None;
        let effective = self.effective_layers();
        match Scene::new_with_gpu(self.size, &effective, self.settings.gpu_choice) {
            Ok(mut scene) => {
                if let Some(handle) = self.handle
                    && let Err(error) = scene.attach_stage(handle, self.monitor)
                {
                    self.note_once(format!("stage could not be built: {error}"));
                }
                if let Err(error) = scene.rescale(self.size, &effective) {
                    self.note_once(format!("layer stack could not be built: {error}"));
                }
                let gpu_name = scene.adapter_name();
                self.last_gpu_name = gpu_name.clone();
                let _ = self.proxy.send_event(UserEvent::DeviceInfo {
                    gpu_name,
                    connected_midi: self.core.connected_midi_port(),
                });
                self.scene = Some(scene);
                self.retry_at = None;
                self.reapply_custom_shaders();
            }
            Err(error) => {
                self.note_once(format!("renderer could not be built: {error}"));
                self.retry_at = Some(Instant::now() + RETRY_AFTER);
            }
        }
    }

    fn attach_stage(&mut self) {
        let Some(handle) = self.handle else { return };
        let result = match self.scene.as_mut() {
            Some(scene) => scene.attach_stage(handle, self.monitor),
            None => return,
        };
        match result {
            Ok(()) => self.retry_at = None,
            Err(error) => {
                self.note_once(format!("stage could not be built: {error}"));
                self.retry_at = Some(Instant::now() + RETRY_AFTER);
            }
        }
    }

    /// Rebuild after a render error: the stage first (when attached), then the device and visuals.
    fn recover(&mut self, error: &RenderError) {
        let now = Instant::now();
        self.note_once(format!("render error: {error}; rebuilding"));
        if self.retry_at.is_some_and(|at| now < at) {
            return;
        }
        self.retry_at = Some(now + RETRY_AFTER);

        if self.scene.is_some() && self.handle.is_some() {
            let stage_step = match (self.scene.as_mut(), self.handle) {
                (Some(scene), Some(handle)) => scene.attach_stage(handle, self.monitor),
                _ => Err(RenderError::Stage("no surface".into())),
            };
            if stage_step.is_ok() {
                let effective = self.effective_layers();
                let rescale = match self.scene.as_mut() {
                    Some(scene) => scene.rescale(self.size, &effective),
                    None => Ok(false),
                };
                if let Ok(rebuilt) = rescale {
                    self.retry_at = None;
                    if rebuilt {
                        self.reapply_custom_shaders();
                    }
                    return;
                }
            }
        }
        self.scene = None;
        self.build();
    }

    fn note_once(&mut self, text: String) {
        let now = Instant::now();
        let repeat = self
            .last_error
            .as_ref()
            .is_none_or(|(at, last)| *last != text || at.elapsed() >= ERROR_REPEAT);
        if repeat {
            self.last_error = Some((now, text.clone()));
            self.note(text);
        }
    }

    fn status_error_once(&mut self, text: String) {
        let now = Instant::now();
        let repeat = self
            .last_error
            .as_ref()
            .is_none_or(|(at, last)| *last != text || at.elapsed() >= ERROR_REPEAT);
        if repeat {
            self.last_error = Some((now, text.clone()));
            self.status_note_with(NoteSeverity::Error, text);
        }
    }

    /// A line for the log (a recovered error, a missing device). Not through the window thread,
    /// which may be the one that is stuck.
    fn note(&self, text: String) {
        crate::log::line(text);
    }
}

/// Run one frame loop until the window thread asks it to stop.
pub(super) fn render_main(mut thread: RenderThread) {
    loop {
        let mut quit = false;
        while let Ok(command) = thread.rx.try_recv() {
            if matches!(command, Command::Quit) {
                quit = true;
                break;
            }
            thread.apply(command);
        }
        if quit {
            thread.finish_outputs();
            break;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| thread.frame()));
        if result.is_err() {
            thread.scene = None;
            thread.note_once("render thread panicked; rebuilding the renderer".to_string());
            thread.retry_at = Some(Instant::now() + RETRY_AFTER);
            std::thread::sleep(RETRY_AFTER);
        }
    }
}

/// Fixed-point bilinear RGBA8 resize into a reusable destination buffer.
/// Returns `false` if any dimension is zero, overflows, or `src` is too short.
fn resize_rgba_into(
    src_w: u32,
    src_h: u32,
    src: &[u8],
    dst_w: u32,
    dst_h: u32,
    dst: &mut Vec<u8>,
) -> bool {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return false;
    }
    let Some(src_bytes) = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    let Some(dst_bytes) = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    if src.len() < src_bytes {
        return false;
    }
    dst.resize(dst_bytes, 0);
    if (src_w, src_h) == (dst_w, dst_h) {
        dst.copy_from_slice(&src[..src_bytes]);
        return true;
    }

    let sw_f = src_w as f32;
    let dw_f = dst_w as f32;
    let max_sx = (src_w - 1) as f32;
    let x_lut: Vec<(usize, usize, u32)> = (0..dst_w)
        .map(|dx| {
            let sx = ((dx as f32 + 0.5) * sw_f / dw_f - 0.5).clamp(0.0, max_sx);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = ((sx - x0 as f32) * 256.0).round() as u32;
            ((x0 as usize) * 4, (x1 as usize) * 4, fx)
        })
        .collect();

    let sh_f = src_h as f32;
    let dh_f = dst_h as f32;
    let max_sy = (src_h - 1) as f32;
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (dst_w as usize) * 4;

    for dy in 0..dst_h as usize {
        let sy = ((dy as f32 + 0.5) * sh_f / dh_f - 0.5).clamp(0.0, max_sy);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = ((sy - y0 as f32) * 256.0).round() as u32;
        let iy = 256 - fy;

        let row0 = &src[(y0 as usize) * src_stride..(y0 as usize + 1) * src_stride];
        let row1 = &src[(y1 as usize) * src_stride..(y1 as usize + 1) * src_stride];
        let out_row = &mut dst[dy * dst_stride..(dy + 1) * dst_stride];

        for (dx, &(x0, x1, fx)) in x_lut.iter().enumerate() {
            let ix = 256 - fx;
            let w00 = ix * iy;
            let w10 = fx * iy;
            let w01 = ix * fy;
            let w11 = fx * fy;
            let dst_px = dx * 4;
            for c in 0..4 {
                let p00 = u32::from(row0[x0 + c]);
                let p10 = u32::from(row0[x1 + c]);
                let p01 = u32::from(row1[x0 + c]);
                let p11 = u32::from(row1[x1 + c]);
                let acc = p00 * w00 + p10 * w10 + p01 * w01 + p11 * w11 + 32_768;
                out_row[dst_px + c] = (acc >> 16) as u8;
            }
        }
    }
    true
}

/// Downscale a full-resolution export picture to UI preview size before crossing to the OpenGL thread.
fn downscale_preview_picture(picture: Picture, preview_width: u32) -> Picture {
    let max_w = preview_width.clamp(16, EXPORT_UI_PREVIEW_MAX_WIDTH);
    let (tw, th) = crate::preview::preview_size((picture.width, picture.height), max_w);
    if picture.width <= tw && picture.height <= th {
        return picture;
    }
    let mut rgba = Vec::new();
    if resize_rgba_into(picture.width, picture.height, &picture.rgba, tw, th, &mut rgba) {
        Picture {
            width: tw,
            height: th,
            rgba,
        }
    } else {
        picture
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_visible_stage_never_drops_to_the_idle_pace() {
        let now = Instant::now();
        let long_ago = now.checked_sub(EDIT_IDLE_GRACE * 2);
        for last_edit in [None, long_ago, Some(now)] {
            assert!(!low_power_pace(true, true, false, false, last_edit, now));
        }
    }

    #[test]
    fn offscreen_idles_only_when_quiet_and_nothing_needs_the_frames() {
        let now = Instant::now();
        assert!(low_power_pace(true, false, false, false, None, now));
        assert!(low_power_pace(true, false, false, false, Some(now), now + EDIT_IDLE_GRACE));

        assert!(!low_power_pace(false, false, false, false, None, now), "transport running");
        assert!(!low_power_pace(true, false, true, false, None, now), "export");
        assert!(!low_power_pace(true, false, false, true, None, now), "thumbnail");
        assert!(!low_power_pace(true, false, false, false, Some(now), now), "recent edit");
    }

    #[test]
    fn resize_rgba_handles_downscale_and_upscale_for_virtual_out_mismatch() {
        // 1920x1080 -> 1280x720 with solid color preserves every pixel.
        let mut src_1080 = vec![0u8; 1920 * 1080 * 4];
        for px in src_1080.as_chunks_mut::<4>().0 {
            *px = [20, 140, 220, 255];
        }
        let mut dst_720 = Vec::new();
        assert!(resize_rgba_into(1920, 1080, &src_1080, 1280, 720, &mut dst_720));
        assert_eq!(dst_720.len(), 1280 * 720 * 4);
        assert_eq!(&dst_720[0..4], &[20, 140, 220, 255]);
        assert_eq!(
            &dst_720[dst_720.len() - 4..],
            &[20, 140, 220, 255]
        );

        // Publish the resized mismatched frame to a test VirtualOutput.
        let name = format!("Local\\ilanaVisual_MismatchTest_{}", std::process::id());
        let mut vout = VirtualOutput::open(&name, 1280, 720).expect("open shm");
        vout.publish_rgba(1280, 720, &dst_720);
        assert_eq!(vout.frames_published(), 1);

        // 1280x720 -> 1920x1080 upscale preserves quadrant colors.
        let mut src_720 = vec![0u8; 1280 * 720 * 4];
        for y in 0..720usize {
            for x in 0..1280usize {
                let off = (y * 1280 + x) * 4;
                if x < 640 && y < 360 {
                    src_720[off..off + 4].copy_from_slice(&[255, 0, 0, 255]);
                } else {
                    src_720[off..off + 4].copy_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let mut dst_1080 = Vec::new();
        assert!(resize_rgba_into(1280, 720, &src_720, 1920, 1080, &mut dst_1080));
        assert_eq!(dst_1080.len(), 1920 * 1080 * 4);
        assert_eq!(&dst_1080[0..4], &[255, 0, 0, 255]);
        assert_eq!(
            &dst_1080[dst_1080.len() - 4..],
            &[0, 0, 255, 255]
        );
    }

    #[test]
    fn downscale_preview_picture_caps_1080p_export_for_ui() {
        let full = Picture {
            width: 1920,
            height: 1080,
            rgba: vec![99u8; 1920 * 1080 * 4],
        };
        let expanded = downscale_preview_picture(full.clone(), PREVIEW_WIDTH);
        assert_eq!((expanded.width, expanded.height), (480, 270));
        assert_eq!(expanded.rgba.len(), 480 * 270 * 4);

        let compact = downscale_preview_picture(full, PREVIEW_WIDTH_COMPACT);
        assert_eq!((compact.width, compact.height), (384, 216));
        assert_eq!(compact.rgba.len(), 384 * 216 * 4);

        let small = Picture {
            width: 384,
            height: 216,
            rgba: vec![77u8; 384 * 216 * 4],
        };
        let untouched = downscale_preview_picture(small.clone(), PREVIEW_WIDTH);
        assert_eq!(untouched, small);
    }

    #[test]
    fn idle_allowed_holds_off_for_two_seconds_after_edit() {
        let t0 = Instant::now();
        assert!(idle_allowed(None, t0));
        assert!(!idle_allowed(Some(t0), t0));
        assert!(!idle_allowed(Some(t0), t0 + Duration::from_millis(1999)));
        assert!(idle_allowed(Some(t0), t0 + Duration::from_secs(2)));
        assert!(idle_allowed(Some(t0), t0 + Duration::from_secs(5)));
    }

    #[test]
    fn ui_mix_update_rejects_stale_revision_after_midi_change() {
        // Render thread starts at mix_rev = 0; MIDI toggles Blackout and Hold, bumping rev to 1.
        let mut master = MasterMix {
            blackout: true,
            hold: true,
            opacity: 1.0,
            ..MasterMix::default()
        };
        let render_rev = 1u64;

        // A stale UI slider drag built against base_rev = 0 must NOT overwrite MIDI Blackout/Hold.
        let stale_ui_master = MasterMix {
            blackout: false,
            hold: false,
            opacity: 0.75,
            ..MasterMix::default()
        };
        assert!(!apply_ui_master_mix(render_rev, &mut master, 0, stale_ui_master));
        assert!(master.blackout);
        assert!(master.hold);
        assert!((master.opacity - 1.0).abs() < 1e-6);

        // Once the UI processes SyncMix { rev: 1, .. } and sends base_rev = 1, the edit applies.
        let synced_ui_master = MasterMix {
            blackout: true,
            hold: true,
            opacity: 0.75,
            ..MasterMix::default()
        };
        assert!(apply_ui_master_mix(render_rev, &mut master, 1, synced_ui_master));
        assert!(master.blackout);
        assert!(master.hold);
        assert!((master.opacity - 0.75).abs() < 1e-6);

        // Same protection for LayerMix (MIDI bypass/solo toggle vs stale UI update).
        let mut layer_mix = LayerMix::default();
        layer_mix.toggle_bypass(0);
        let stale_layer_mix = LayerMix::default();
        assert!(!apply_ui_layer_mix(render_rev, &mut layer_mix, 0, stale_layer_mix));
        assert!(layer_mix.bypass[0]);

        let mut synced_layer_mix = layer_mix;
        synced_layer_mix.toggle_solo(1);
        assert!(apply_ui_layer_mix(render_rev, &mut layer_mix, 1, synced_layer_mix));
        assert!(layer_mix.bypass[0]);
        assert!(layer_mix.solo[1]);
    }
}

