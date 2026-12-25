//! The control window's widgets: they read the model and return commands, and never change it.
//!
//! ```text
//! +--------------------------------------------------------------------------------------+
//! | top bar: menu | tempo | launch | bar | stage follows | audio | energy | view | output | START
//! +-----------+-----------------------------------------------------------+--------------+
//! | browser   |  the main view: SESSION (clip grid) or ARRANGEMENT        |  the stage   |
//! | (B)       |  (timeline); Tab toggles                                  |              |
//! +-----------+-----------------------------------------------------------+--------------+
//! | info view |  detail: the selected clip, its layer, the master (Shift+Tab)            |
//! | (?)       |                                                                          |
//! +-----------+--------------------------------------------------------------------------+
//! | status: undo, the last message, controller, panel toggles, lock                      |
//! +--------------------------------------------------------------------------------------+
//! ```
//!
//! Keeping the egui tree in its own module is what makes the control window's cost measurable
//! without a display (`tests/ui.rs` runs this against a headless `egui::Context`), and it is
//! also the rule of the editor: the layer here maps widgets to [`Command`]s; applying them, and
//! every decision about the running show, stays in [`super::model`] and the shell.
//!
//! Drafts (a path, a name being typed, a block being dragged) are widget state and live in
//! [`EditorUi`]: dragging a block is not an edit to the show until the mouse button is released.

mod arrangement;
mod browser;
mod detail;
mod lock;
mod monitor;
mod session;
mod settings_modal;
mod show_view;
mod topbar;
pub mod widgets;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use egui::{Align2, Key, Rect, Sense};
use mosh_core::{ClipId, ClipParams, ControlEvent, EffectKind, LaunchQuantize, ShowMode};

use crate::editor::model::{ClipSource, Command, EditorModel, NoteSeverity, View};
use crate::editor::theme;
use crate::editor::ui::widgets::Tip;
use crate::monitor::{LayerMix, MasterMix, OutputMode};
use crate::preview::{Picture, ThumbRequest, has_thumbnail, thumb_key};

pub use arrangement::{SpanDrag, SpanZone, TimeAxis, drag_result, hit_span};
pub use detail::{DetailPage, DetailPlan, detail_plan};
pub use lock::{REFUSED, UNLOCK_HOLD};
pub use monitor::dock_width as monitor_dock_width;
pub use session::{
    HeaderDrawn, HeaderRects, MIN_COLUMN, TWO_ROW_COLUMN, cell_height, column_layout,
    column_width, header_height,
    header_layout, scene_width,
};
pub use topbar::{TopBarPlan, top_bar_plan};

/// Active tab of the left-hand tabbed browser.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BrowserTab {
    #[default]
    Visuals,
    Fx,
    Songs,
    Presets,
    Show,
}

/// Active context tab of the detail panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailTab {
    #[default]
    Clip,
    Layer,
    Master,
}

/// Pending destructive show-replacement action awaiting unsaved-changes confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PendingDestructive {
    NewShow,
    OpenShow,
    OpenRecent(String),
}

/// How many thumbnails the cache keeps (256 x 144 RGBA each: 147 KB, so about 35 MB when full).
const THUMB_CACHE: usize = 240;
/// A look must hold still this long before its thumbnail is drawn, so dragging a slider does
/// not queue a picture per frame.
const THUMB_SETTLE_S: f64 = 0.25;
/// Thumbnails asked for and not yet delivered, at most.
const THUMB_PENDING: usize = 12;
/// The recent-projects list.
pub const RECENT_MAX: usize = 8;

/// What is being dragged from the browser or the grid.
#[derive(Clone, Debug, PartialEq)]
pub enum DragPayload {
    /// A visualizer or a preset from the browser: dropping it makes a clip.
    Source(ClipSource, String),
    /// A session slot: dropping it on another swaps the two.
    Cell { layer: usize, scene: usize },
    /// An FX device dragged from the browser onto a clip slot.
    Effect(EffectKind),
}

/// Things the control window asks of the shell rather than of the model.
#[derive(Clone, Debug, PartialEq)]
pub enum UiAction {
    /// Explicit Resolume-style output routing selection from the top bar or monitor dock.
    SetOutputMode(OutputMode),
    /// Put the stage full screen on the projector, or wait for one to be connected.
    OpenProjector,
    /// `F11` or `Alt+Enter`: cycle/toggle the external stage output.
    ToggleStageFullscreen,
    /// Immediate master output controls (opacity, blackout, hold, monitor source, crossfader).
    SetMasterMix(MasterMix),
    /// Immediate per-layer performance mix overrides (bypass, solo, A/B crossfader bus).
    SetLayerMix(LayerMix),
    /// Tap-tempo beat pulse (sets manual BPM & resyncs beat phase).
    TapTempo,
    /// Explicit manual BPM override (`Some(bpm)`), or `None` to return to Live/Loopback tempo.
    SetManualBpm(Option<f32>),
    /// Arm (or cancel with `None`) live MIDI Learn for the next incoming Note/CC message.
    ArmMidiLearn(Option<ControlEvent>),
    /// Start or stop hardware H.264 `.mp4` recording of the stage output.
    ToggleRecording,
    /// Enable or disable the Windows shared-memory virtual output (`Local\ilanaVisual_Output`).
    ToggleVirtualOut,
    /// Compile, register (`custom:<stem>`), and watch a `.wgsl` file for hot-reloading.
    LoadCustomShader(PathBuf),
    /// Open native Windows multi-select file dialog to pick audio song or Ableton `.asd` warp files.
    PickSongFiles,
    /// Open native Windows file dialog to pick an Ableton `.asd` warp-grid file.
    PickAsdFile,
    /// Toggle play / pause on the built-in song player.
    SongTogglePlay,
    /// Advance to the next song in the Up-Next queue (or restart current).
    SongNext,
    /// Seek the currently playing song to `seconds`.
    SongSeek(f64),
    /// Immediately play queued song at index `usize`.
    SongPlayQueued(usize),
    /// Remove queued song at index `usize` from the Up-Next queue.
    SongRemoveQueued(usize),
    /// Clear all songs from the Up-Next queue.
    SongClearQueue,
    /// Eject the current song and return audio input to Live / Loopback.
    SongEject,
    /// Set built-in song player speaker output volume (`0.0..=1.0`).
    SongSetVolume(f32),
    /// Multiply the current tempo by `factor` (e.g. `0.5` for ÷2, `2.0` for ×2).
    NudgeBpmFactor(f32),
    /// Scrub standalone Arrangement playhead to `ppq` beats.
    ScrubArrangement(f64),
    /// Persist & apply updated Audio/MIDI/Recording/GPU settings.
    UpdateSettings(crate::settings::AppSettings),
    /// Re-enumerate Windows audio & MIDI devices.
    RefreshDevices,
    /// Open the MP4 recordings folder in Windows Explorer.
    OpenRecordFolder,
    /// Open the folder with this run's log and the ones before it in Windows Explorer.
    OpenLogFolder,
    /// Install the built `mosh-tap` VST3 plugin for Ableton Live.
    InstallTapPlugin,
    /// Recover the crash-recovery autosave project.
    RecoverAutosave,
    /// Dismiss and remove the crash-recovery autosave banner.
    DismissAutosave,
    /// Unsaved-changes close guard: save project and exit.
    ConfirmQuitSave,
    /// Unsaved-changes close guard: discard edits and exit immediately.
    ConfirmQuitDiscard,
    /// Open native Windows file picker to open a `.ron` show project.
    PickOpenProject,
    /// Open native Windows Save As dialog to save the current `.ron` show project.
    PickSaveProject,
    /// Open native Windows file picker to assign a video file to `ClipId`.
    PickVideoFile(ClipId),
    /// Reset Browser / Detail / Monitor panel widths & heights to defaults and persist layout.
    ResetPanelLayout,
}

/// One detected OS display shown in the top bar's Output dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageDisplay {
    pub index: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// What the shell tells the widgets about the stage window and available displays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageInfo {
    pub output_mode: OutputMode,
    pub displays: Vec<StageDisplay>,
    pub fullscreen: bool,
    /// The stage shares the control window's monitor.
    pub shared_monitor: bool,
    /// The render thread has stopped reporting: the picture is not moving.
    pub stalled: bool,
}

/// Clip thumbnails: asked for by look, drawn once on the render thread, cached here.
#[derive(Default)]
pub struct Thumbs {
    textures: HashMap<u64, egui::TextureHandle>,
    order: VecDeque<u64>,
    /// Asked for and not delivered yet.
    pending: HashSet<u64>,
    /// Looks that have no picture (the render thread said so): never asked for again.
    blank: HashSet<u64>,
    outbox: Vec<ThumbRequest>,
    /// Per slot (a clip, a browser row): the look it wants, since when, and the look it shows.
    slots: HashMap<u64, (u64, f64, Option<u64>)>,
}

impl Thumbs {
    /// The texture to draw for `slot`, asking for a new one when its look has settled.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        slot: u64,
        visualizer: &str,
        params: &ClipParams,
    ) -> Option<egui::TextureId> {
        if !has_thumbnail(visualizer) {
            return None;
        }
        let now = ctx.input(|input| input.time);
        let key = thumb_key(visualizer, params);
        let entry = self.slots.entry(slot).or_insert((key, now, None));
        if entry.0 != key {
            entry.0 = key;
            entry.1 = now;
        }
        if self.textures.contains_key(&key) {
            entry.2 = Some(key);
        } else if !self.pending.contains(&key) && !self.blank.contains(&key) {
            if now - entry.1 < THUMB_SETTLE_S {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(THUMB_SETTLE_S));
            } else if self.pending.len() < THUMB_PENDING {
                self.pending.insert(key);
                self.outbox.push(ThumbRequest {
                    key,
                    visualizer: visualizer.to_string(),
                    params: *params,
                });
            }
        }
        let shown = entry.2?;
        self.textures.get(&shown).map(egui::TextureHandle::id)
    }

    /// The requests made since the last call, for the shell to send to the render thread.
    pub fn take_requests(&mut self) -> Vec<ThumbRequest> {
        std::mem::take(&mut self.outbox)
    }

    /// The render thread could not take this request now: ask again next time on screen.
    pub fn retry(&mut self, key: u64) {
        self.pending.remove(&key);
    }

    /// A thumbnail arrived (`None`: that look has no picture).
    pub fn deliver(&mut self, ctx: &egui::Context, key: u64, picture: Option<Picture>) {
        self.pending.remove(&key);
        let Some(picture) = picture else {
            self.blank.insert(key);
            return;
        };
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [picture.width as usize, picture.height as usize],
            &picture.rgba,
        );
        let texture = ctx.load_texture(
            format!("thumb-{key:016x}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        self.textures.insert(key, texture);
        self.order.push_back(key);
        while self.order.len() > THUMB_CACHE {
            if let Some(old) = self.order.pop_front() {
                self.textures.remove(&old);
            }
        }
    }

    pub fn cached(&self) -> usize {
        self.textures.len()
    }
}

/// Widget state that is not part of the project.
pub struct EditorUi {
    /// The name for a preset saved from the selected clip (`""` takes the clip's name).
    pub preset_name: String,
    /// Where the project is saved to, or read from.
    pub project_path: String,
    /// Projects opened or saved lately, newest first.
    pub recent: Vec<String>,
    /// The browser's filter text.
    pub filter: String,
    /// Active tab of the left browser.
    pub browser_tab: BrowserTab,
    /// Active context tab of the detail panel.
    pub detail_tab: DetailTab,
    /// Which browser sections are open: visualizers, presets, project.
    pub sections: [bool; 3],
    /// The visualizer groups (catalog packs) the performer folded away.
    pub folded: Vec<String>,
    /// The intensity level whose ranges the detail panel edits; `None` follows the live level.
    pub level_tab: Option<u8>,
    /// Which half of the clip a narrow detail panel shows.
    pub detail_page: DetailPage,
    /// Live master output state mirrored to the render thread.
    pub master: MasterMix,
    /// Live per-layer Bypass/Solo state mirrored to the render thread.
    pub layer_mix: LayerMix,
    /// Currently inspected layer index (for the detail panel's Layer tab).
    pub selected_layer: usize,
    /// The arrangement's horizontal scale and scroll.
    pub px_per_beat: f32,
    pub scroll_beats: f64,
    /// Keep the playhead in view while Live plays.
    pub follow: bool,
    /// A block being dragged on the arrangement.
    pub drag: Option<SpanDrag>,
    /// A song marker being dragged: its index and where it is now, in beats.
    pub marker_drag: Option<(usize, f64)>,
    /// The field being typed in.
    pub draft: Option<widgets::TextDraft>,
    pub thumbs: Thumbs,
    /// The name in the top bar, uploaded the first time it is drawn (see [`EditorUi::wordmark`]).
    pub wordmark: Option<egui::TextureHandle>,
    /// The live preview of the stage and its aspect (width / height).
    pub preview: Option<(egui::TextureHandle, f32)>,
    /// The performer's choice for the preview (`P`, or a click on it). `None` is default: on.
    pub preview_on: Option<bool>,
    /// The preview was drawn this frame, so the shell keeps the render thread sending it.
    pub preview_shown: bool,
    pub stage: StageInfo,
    /// Requests for the shell, drained after each frame.
    pub actions: Vec<UiAction>,
    /// What each layer header drew this frame (see [`HeaderDrawn`]): the layout tests read it.
    pub header_probe: Vec<HeaderDrawn>,
    /// Where the Session drew each slot this frame, `(layer, scene, rect)`: the tests read it.
    pub slot_probe: Vec<(usize, usize, Rect)>,
    /// How tall the Arrangement drew its lanes this frame.
    pub lane_h: f32,
    /// Live rectangles of `[browser, detail, stage dock]` for this frame.
    pub panel_rects: [Option<Rect>; 3],
    /// Restored resizable panel dimensions `[browser_w, detail_h, monitor_w]` from `windows.txt`.
    pub saved_panels: Option<[u32; 3]>,
    /// Expand the right Output Monitor dock wide (~48% of window) for big live visual previewing.
    pub preview_expanded: bool,
    /// Ableton-style MIDI Learn mode (`Ctrl+M` or top-bar `MIDI` button).
    pub midi_learn_mode: bool,
    /// The control currently armed and waiting for an incoming MIDI message.
    pub midi_armed: Option<ControlEvent>,
    /// Live H.264 MP4 recording active on the render thread.
    pub recording: bool,
    /// Elapsed seconds of the current MP4 recording.
    pub record_elapsed_s: f32,
    /// Live Windows shared-memory virtual output active on the render thread.
    pub virtual_out: bool,
    /// Display name of an OS file currently being dragged over the control window.
    pub hovered_file: Option<String>,
    /// Registered custom `.wgsl` shader names (without the `custom:` prefix).
    pub custom_shaders: Vec<String>,
    /// Live state of the built-in `.mp3` / `.wav` song player and Up-Next queue.
    pub song: crate::song::SongState,
    /// Persisted Audio/MIDI/Recording/GPU user preferences.
    pub settings: crate::settings::AppSettings,
    /// Whether the Settings modal window is currently open.
    pub settings_open: bool,
    /// Enumerated WASAPI render devices (for Loopback picker).
    pub render_devices: Vec<String>,
    /// Enumerated WASAPI capture devices (for Line-In / Mic picker).
    pub input_devices: Vec<String>,
    /// Enumerated OS MIDI input ports.
    pub midi_ports: Vec<String>,
    /// Currently connected hardware MIDI port name, if any.
    pub connected_midi: Option<String>,
    /// True when transport/BPM is currently locked to external MIDI Clock (`0xF8`).
    pub midi_sync: bool,
    /// Active Vulkan GPU name reported by the render thread.
    pub gpu_name: String,
    /// True when the native Spout2 sender (`ilanaVisual`) is actively broadcasting.
    pub spout_active: bool,
    /// Ableton Tap VST3 plugin installation status.
    pub tap_status: crate::settings::TapPluginStatus,
    /// True when the system is running on battery or Windows Battery Saver.
    pub on_battery: bool,
    /// Battery charge percentage (0..=100), if reported by the OS.
    pub battery_percent: Option<u8>,
    /// Active resolved power tier label (`"Battery"`, `"Balanced"`, `"Performance"`).
    pub active_power_label: &'static str,
    /// Stage `--fps` CLI baseline cap (`0` = uncapped, default `60`).
    pub cli_fps: u32,
    /// True when an unsaved crash-recovery `autosave.ron` exists on disk.
    pub autosave_available: bool,
    /// True when the user clicked Close with unsaved changes.
    pub quit_confirm_open: bool,
    /// When `Some(layer_idx)`, shows a confirmation dialog before deleting that layer.
    pub confirm_delete_layer: Option<usize>,
    /// The show view is open (see `show_view.rs`): the state of the show instead of the editors.
    pub perform_mode: bool,
    /// The show lock: the window takes no input but Blackout, Freeze and Unlock (see `lock.rs`).
    pub controls_locked: bool,
    /// Since when Unlock is being held (`egui` input time).
    pub unlock_held_since: Option<f64>,
    /// When `false` (default), the Clip tab shows simple direct sliders; when `true`, reveals
    /// per-intensity-level `[min..max]` brackets, Pulse depth, and per-parameter audio modulation.
    pub show_reactive_ranges: bool,
    /// The strip under the top bar that says what is still missing for a show (see `Help`).
    pub show_quickstart: bool,
    /// The Info View, bottom left as in Live: what the thing under the pointer does (`?`).
    pub info_view: bool,
    /// Where the Info View goes this frame.
    pub info_rect: Option<Rect>,
    /// When `Start show` was pressed (`egui` input time).
    pub show_started_at: Option<f64>,
    /// Since when Live has been playing without a sound (`egui` input time).
    pub quiet_since: Option<f64>,
    /// One-shot flag (`Ctrl+F`) to focus the Browser search box on the next frame.
    pub focus_search: bool,
    /// Live search filter inside the `F1` / `?` Keyboard Shortcuts overlay.
    pub help_filter: String,
    /// Copied clip buffer for `Ctrl+C` / `Ctrl+V` and right-click Paste.
    pub clipboard_clip: Option<mosh_core::Clip>,
    /// The dice button's generator state.
    pub seed_state: u64,
    /// Selected empty Session slot `(layer, scene)` for click-to-paste or Browser `+`.
    pub selected_empty_cell: Option<(usize, usize)>,
    /// Timeline beat position where a context menu was opened.
    pub timeline_ctx_ppq: Option<f64>,
    /// Last seen status message text and timestamp for auto-dismiss and dismissal tracking.
    pub message_seen: Option<(String, f64)>,
    /// In-progress recording folder edit buffer inside Settings.
    pub record_dir_draft: Option<String>,
    /// Continuous BPM value while dragging the top-bar BPM readout.
    pub bpm_drag_value: Option<f32>,
    /// Whether the top-bar click-to-type BPM field is currently open.
    pub bpm_edit_open: bool,
    /// Draft text for the top-bar click-to-type BPM field.
    pub bpm_edit_buf: String,
    /// Seed text captured when opening the BPM field so clicking away unchanged never overrides tempo.
    pub bpm_edit_seed: String,
    /// Pending GPU adapter switch staged while a stage output, recording, or virtual stream is live.
    pub pending_gpu_choice: Option<crate::settings::GpuChoice>,
    /// Timestamp (`egui` input time) of the first `0` press arming the 2-second Stop All confirmation.
    pub stop_all_armed_at: Option<f64>,
    /// Pending New/Open action waiting on unsaved-changes confirmation.
    pub pending_destructive: Option<PendingDestructive>,
    /// Independent search filter text per Browser tab.
    pub browser_filters: [String; 5],
    /// Whether the Output Monitor dock's 24-band audio spectrum is expanded.
    pub monitor_audio_open: bool,
    /// Transient UI-only status toast `(text, shown_at_s)`.
    pub(crate) ui_toast: Option<(String, f64)>,
    /// Active 2D stage transform drag inside the Output Monitor preview viewport.
    pub(crate) preview_drag: Option<PreviewTransformDrag>,
}

/// Which handle is being dragged inside the Stage Preview viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreviewDragMode {
    Move,
    ScaleCorner(usize),
    Rotate,
}

/// In-flight direct manipulation state inside the Stage Preview viewport.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PreviewTransformDrag {
    pub(crate) clip: mosh_core::ClipId,
    pub(crate) mode: PreviewDragMode,
    pub(crate) start_transform: mosh_core::ClipTransform,
    pub(crate) start_pos: egui::Pos2,
    pub(crate) center_screen: egui::Pos2,
    pub(crate) start_metric: f32,
}

impl Default for EditorUi {
    fn default() -> EditorUi {
        EditorUi {
            preset_name: String::new(),
            project_path: "show.ron".to_string(),
            recent: Vec::new(),
            filter: String::new(),
            browser_tab: BrowserTab::default(),
            detail_tab: DetailTab::default(),
            sections: [true, true, true],
            // Retro and literal looks are kept for old projects, folded away by default.
            folded: vec![mosh_visuals::catalog::LEGACY.to_string()],
            level_tab: None,
            detail_page: DetailPage::default(),
            master: MasterMix::default(),
            layer_mix: LayerMix::default(),
            selected_layer: 0,
            px_per_beat: 14.0,
            scroll_beats: 0.0,
            follow: true,
            drag: None,
            marker_drag: None,
            draft: None,
            thumbs: Thumbs::default(),
            wordmark: None,
            preview: None,
            preview_on: None,
            preview_shown: false,
            stage: StageInfo::default(),
            actions: Vec::new(),
            header_probe: Vec::new(),
            slot_probe: Vec::new(),
            lane_h: 0.0,
            panel_rects: [None; 3],
            saved_panels: None,
            preview_expanded: false,
            midi_learn_mode: false,
            midi_armed: None,
            recording: false,
            record_elapsed_s: 0.0,
            virtual_out: false,
            hovered_file: None,
            custom_shaders: Vec::new(),
            song: crate::song::SongState::default(),
            settings: crate::settings::AppSettings::default(),
            settings_open: false,
            render_devices: Vec::new(),
            input_devices: Vec::new(),
            midi_ports: Vec::new(),
            connected_midi: None,
            midi_sync: false,
            gpu_name: String::new(),
            spout_active: false,
            tap_status: crate::settings::TapPluginStatus::default(),
            on_battery: false,
            battery_percent: None,
            active_power_label: "Balanced",
            cli_fps: mosh_render::DEFAULT_MAX_FPS,
            autosave_available: false,
            quit_confirm_open: false,
            confirm_delete_layer: None,
            perform_mode: false,
            controls_locked: false,
            unlock_held_since: None,
            show_reactive_ranges: false,
            show_quickstart: false,
            info_view: true,
            info_rect: None,
            show_started_at: None,
            quiet_since: None,
            focus_search: false,
            help_filter: String::new(),
            clipboard_clip: None,
            seed_state: 0x9e37_79b9_7f4a_7c15,
            selected_empty_cell: None,
            timeline_ctx_ppq: None,
            message_seen: None,
            record_dir_draft: None,
            bpm_drag_value: None,
            bpm_edit_open: false,
            bpm_edit_buf: String::new(),
            bpm_edit_seed: String::new(),
            pending_gpu_choice: None,
            stop_all_armed_at: None,
            pending_destructive: None,
            browser_filters: std::array::from_fn(|_| String::new()),
            monitor_audio_open: false,
            ui_toast: None,
            preview_drag: None,
        }
    }
}

impl EditorUi {
    /// The picture of the program's name. It is drawn far smaller than it is kept, so it needs
    /// mipmaps to stay clean.
    pub(crate) fn wordmark(&mut self, ctx: &egui::Context) -> egui::TextureHandle {
        self.wordmark
            .get_or_insert_with(|| {
                let options =
                    egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
                ctx.load_texture("wordmark", crate::icon::wordmark(), options)
            })
            .clone()
    }

    /// Show a new preview frame.
    pub fn set_preview(&mut self, ctx: &egui::Context, picture: Picture) {
        let aspect = picture.width as f32 / picture.height.max(1) as f32;
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [picture.width as usize, picture.height as usize],
            &picture.rgba,
        );
        match self.preview.as_mut() {
            Some((texture, old)) => {
                texture.set(image, egui::TextureOptions::LINEAR);
                *old = aspect;
            }
            None => {
                let texture = ctx.load_texture("stage-preview", image, egui::TextureOptions::LINEAR);
                self.preview = Some((texture, aspect));
            }
        }
    }

    /// Whether the preview is switched on (by the performer, or automatically).
    pub fn preview_enabled(&self) -> bool {
        self.preview_on.unwrap_or(true)
    }

    /// Whether the render thread should be sending preview frames: the preview is on *and* the
    /// top bar had room to draw it.
    pub fn wants_preview(&self) -> bool {
        self.preview_enabled() && self.preview_shown
    }

    /// A new seed for the dice button: a xorshift step, so every roll differs and no clock or
    /// OS randomness is involved (a roll in a test is the same roll every run).
    pub fn roll_seed(&mut self) -> u64 {
        let mut x = self.seed_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed_state = x;
        x
    }

    /// Put `path` at the top of the recent list.
    pub fn note_recent(&mut self, path: &str) {
        push_recent(&mut self.recent, path);
    }
}

/// Put `path` first in a recent-files list: no duplicates (case-insensitive, as Windows paths
/// are), at most [`RECENT_MAX`] entries.
pub fn push_recent(recent: &mut Vec<String>, path: &str) {
    let path = path.trim();
    if path.is_empty() {
        return;
    }
    recent.retain(|other| !other.eq_ignore_ascii_case(path));
    recent.insert(0, path.to_string());
    recent.truncate(RECENT_MAX);
}

/// The largest browser width, detail height and (normal) monitor width, in points: nothing in
/// them reads better any larger. `Wide` and Perform give the preview more room than its ceiling.
pub const PANEL_MAX: [f32; 3] = [360.0, 440.0, 560.0];
/// The smallest browser width, detail height and monitor width.
pub const PANEL_MIN: [f32; 3] = [160.0, 160.0, 300.0];

/// The default panel sizes `[browser_w, detail_h, monitor_w]`.
pub fn default_panels() -> [u32; 3] {
    [browser::WIDTH as u32, detail::HEIGHT as u32, monitor::WIDTH as u32]
}

/// Panel sizes read from disk. Releases before this one let the panels grow by themselves and
/// saved wherever they got to, so a size past its ceiling goes back to the default.
pub fn restored_panels(saved: [u32; 3]) -> [u32; 3] {
    let default = default_panels();
    std::array::from_fn(|i| {
        if saved[i] as f32 > PANEL_MAX[i] || (saved[i] as f32) < PANEL_MIN[i] {
            default[i]
        } else {
            saved[i]
        }
    })
}

/// The panel sizes to remember after a frame: the *outer* sizes, which is what
/// `Panel::default_size` takes. A hidden panel keeps what it had, and the monitor's temporary
/// `Wide` / Perform width is never taken for the one the performer chose.
pub fn panels_to_remember(state: &EditorUi) -> Option<[u32; 3]> {
    if state.panel_rects.iter().all(Option::is_none) {
        return state.saved_panels;
    }
    let mut next = state.saved_panels.unwrap_or_else(default_panels);
    let [browser, detail, monitor] = state.panel_rects;
    if let Some(rect) = browser {
        next[0] = rect.width().round() as u32;
    }
    if let Some(rect) = detail {
        next[1] = rect.height().round() as u32;
    }
    if let Some(rect) = monitor
        && !state.preview_expanded
        && !state.perform_mode
    {
        next[2] = rect.width().round() as u32;
    }
    Some(next)
}

/// The thumbnail slot of a clip (browser rows use their own ids, far above any clip id).
pub(crate) fn clip_slot(clip: ClipId) -> u64 {
    u64::from(clip)
}

/// The parameters a clip's thumbnail is drawn with: its look at level 3, a little after a beat.
pub(crate) fn thumb_params(clip: &mosh_core::Clip) -> ClipParams {
    ClipParams {
        p: mosh_show::mapping::resolve_params(clip, 3, 0.3, &clip.params.p),
        palette: clip.params.palette,
        seed: clip.params.seed,
    }
}

/// The launch quantizes, in the order both of their pickers list them.
const QUANTIZES: [LaunchQuantize; 4] = [
    LaunchQuantize::None,
    LaunchQuantize::Beat,
    LaunchQuantize::Bar,
    LaunchQuantize::Phrase,
];

fn quantize_label(quantize: LaunchQuantize) -> &'static str {
    match quantize {
        LaunchQuantize::None => "None",
        LaunchQuantize::Beat => "1 Beat",
        LaunchQuantize::Bar => "1 Bar",
        LaunchQuantize::Phrase => "4 Bars",
    }
}

/// The least height left for the Session grid or the Arrangement when the detail panel is open.
const CENTRAL_MIN: f32 = 196.0;

/// The inside of a panel: exactly the panel's rectangle, whatever `add` draws.
///
/// A resizable egui panel takes the size its content reported as its next size, so content that
/// is a pixel too large (a margin, a scroll bar, a wrapped label) makes the panel grow a pixel
/// *every frame*. Here the content lives in a child of its own that reports nothing back: it is
/// clipped to the panel, and only dragging the border changes the panel's size.
fn panel_body(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let rect = ui.max_rect();
    let mut body = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("panel_body")
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.shrink_clip_rect(rect.expand(1.0));
    add(&mut body);
    ui.allocate_rect(rect, Sense::hover());
}

/// Draw the whole control window and return what the performer asked for.
///
/// One frame of widgets, one batch of commands: the caller applies them in order, so a frame
/// that emits several (a clip selected and its parameter dragged) cannot interleave.
pub fn draw(root: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel) -> Vec<Command> {
    let mut out = Vec::new();
    state.preview_shown = false;
    state.header_probe.clear();
    state.slot_probe.clear();
    state.panel_rects = [None; 3];

    let target_zoom = state.settings.ui_scale.clamp(1.0, 1.5);
    if (root.ctx().zoom_factor() - target_zoom).abs() > 1e-3 {
        root.ctx().set_zoom_factor(target_zoom);
    }

    let ctx = root.ctx().clone();
    show_view::listen(state, model, ctx.input(|input| input.time));
    if lock::chord_pressed(&ctx) {
        if state.controls_locked {
            lock::unlock(state, model);
        } else {
            lock::lock(&ctx, state, model, &mut out);
        }
    }
    if state.perform_mode {
        draw_show_view(root, state, model, &mut out);
        release_focus(&ctx, state);
        return out;
    }
    let locked = state.controls_locked.then(|| {
        lock::shortcuts(&ctx, state);
        egui::Panel::bottom("lock_bar")
            .exact_size(theme::ROW)
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::BG))
            .show(root, |ui| lock::bar(ui, state, model));
        // Everything drawn from here on ignores the pointer, and looks the same as unlocked: the
        // performer still reads the show from it.
        root.visuals_mut().disabled_alpha = 1.0;
        root.disable();
        (
            out.len(),
            state.actions.len(),
            state.master,
            state.layer_mix,
            state.settings.clone(),
        )
    });
    if locked.is_none() {
        shortcuts(root, state, model, &mut out);
    }

    let screen = root.ctx().content_rect();
    let window_w = screen.width();

    egui::Panel::top("top_bar")
        .exact_size(theme::TOP_BAR)
        .resizable(false)
        .frame(egui::Frame::new().fill(theme::PANEL))
        .show(root, |ui| topbar::draw(ui, state, model, &mut out));
    if state.show_quickstart {
        egui::Panel::top("quickstart_bar")
            .exact_size(theme::QUICKSTART)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(egui::Margin::symmetric(12, 0)),
            )
            .show(root, |ui| show_view::strip(ui, state, model, &mut out));
    }
    if locked.is_none() {
        egui::Panel::bottom("status_bar")
            .exact_size(theme::ROW)
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::BG))
            .show(root, |ui| status_bar(ui, state, model, &mut out));
    }
    let panels = model.panels();
    let wide = window_w >= monitor::MIN_WINDOW_WIDTH;
    if !wide && panels.monitor {
        egui::Panel::bottom("compact_monitor")
            .exact_size(monitor::COMPACT_STRIP_HEIGHT)
            .resizable(false)
            .frame(egui::Frame::new().fill(theme::PANEL))
            .show(root, |ui| monitor::draw_compact_strip(ui, state, model, &mut out));
    }
    let [def_browser, def_detail, def_column] = match state.saved_panels {
        Some([b, d, m]) => [b as f32, d as f32, m as f32],
        None => [browser::WIDTH, detail::HEIGHT, monitor::WIDTH],
    };
    // Live's arrangement of the window: the detail view along the bottom, the Info View in its
    // left corner, and the browser, the grid and the stage above them. In a narrow window the
    // browser goes down to the bottom, so that the detail view and the grid are one column.
    let info_width = state.info_view.then(|| info_view_width(window_w, def_browser)).flatten();
    state.info_rect = None;
    let info_in_browser = state.info_view && info_width.is_none_or(|_| !panels.detail);
    let detail_panel = |root: &mut egui::Ui, state: &mut EditorUi, out: &mut Vec<Command>| {
        // What is left above it always holds a layer header, a row of clips and the mixer.
        let spare = root.available_rect_before_wrap().height() - CENTRAL_MIN;
        let detail_max = spare.clamp(PANEL_MIN[1], PANEL_MAX[1]);
        let resp = egui::Panel::bottom("detail")
            .default_size(def_detail.clamp(PANEL_MIN[1], detail_max))
            .size_range(PANEL_MIN[1]..=detail_max)
            .resizable(true)
            .frame(egui::Frame::new().fill(theme::PANEL))
            .show(root, |ui| {
                panel_body(ui, |ui| {
                    let mut area = ui.max_rect();
                    ui.painter().hline(area.x_range(), area.top() + 0.5, theme::line());
                    if let Some(width) = info_width.filter(|_| wide) {
                        let info = area.with_max_x(area.left() + width);
                        ui.painter().vline(info.right() + 0.5, info.y_range(), theme::line());
                        state.info_rect = Some(info);
                        area.min.x = info.right() + 1.0;
                    }
                    let inner = area.shrink(theme::GAP * 2.0);
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt("detail_body")
                            .max_rect(inner)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    child.shrink_clip_rect(inner.expand(1.0));
                    detail::draw(&mut child, state, model, out);
                });
            });
        state.panel_rects[1] = Some(resp.response.rect);
    };
    if panels.detail && wide {
        detail_panel(root, state, &mut out);
    }
    if wide && panels.monitor {
        let wide_max = (window_w * 0.62).clamp(PANEL_MIN[2], 820.0);
        let (panel_id, panel_def, column_max) = if state.preview_expanded {
            ("stage_column_wide", (window_w * 0.44).clamp(320.0, wide_max), wide_max)
        } else {
            let max = wide_max.min(PANEL_MAX[2]);
            ("stage_column", def_column.clamp(PANEL_MIN[2], max), max)
        };
        let resp = egui::Panel::right(panel_id)
            .default_size(panel_def)
            .size_range(PANEL_MIN[2]..=column_max)
            .resizable(true)
            .frame(egui::Frame::new().fill(theme::PANEL))
            .show(root, |ui| panel_body(ui, |ui| monitor::draw(ui, state, model, &mut out)));
        state.panel_rects[2] = Some(resp.response.rect);
    }
    egui::Panel::left("library_rail")
        .exact_size(theme::RAIL)
        .resizable(false)
        .frame(egui::Frame::new().fill(theme::PANEL))
        .show(root, |ui| browser::draw_rail(ui, state, model, &mut out));
    if panels.browser {
        let browser_max = (window_w * 0.40).clamp(PANEL_MIN[0], PANEL_MAX[0]);
        let resp = egui::Panel::left("browser")
            .default_size(def_browser.clamp(PANEL_MIN[0], browser_max))
            .size_range(PANEL_MIN[0]..=browser_max)
            .resizable(true)
            .frame(egui::Frame::new().fill(theme::PANEL).inner_margin(theme::GAP * 2.0))
            .show(root, |ui| {
                panel_body(ui, |ui| {
                    let area = ui.max_rect();
                    if info_in_browser && area.height() >= INFO_IN_BROWSER * 3.0 {
                        let info = area.with_min_y(area.bottom() - INFO_IN_BROWSER);
                        ui.painter().hline(info.x_range(), info.top(), theme::line());
                        state.info_rect = Some(info.expand2(egui::vec2(theme::GAP * 2.0, 0.0)));
                        let mut child = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt("browser_body")
                                .max_rect(area.with_max_y(info.top() - 4.0))
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        child.shrink_clip_rect(area.with_max_y(info.top()).expand2(egui::vec2(1.0, 0.0)));
                        browser::draw(&mut child, state, model, &mut out);
                    } else {
                        browser::draw(ui, state, model, &mut out);
                    }
                });
            });
        state.panel_rects[0] = Some(resp.response.rect);
    }
    if panels.detail && !wide {
        detail_panel(root, state, &mut out);
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(theme::BG))
        .show(root, |ui| {
            panel_body(ui, |ui| match model.view() {
                View::Arrangement => arrangement::draw(ui, state, model, &mut out),
                View::Session => session::draw(ui, state, model, &mut out),
            });
        });

    let any_modal = any_modal_open(state, model);
    if !any_modal {
        draw_resize_grips(root, state.panel_rects);
    }
    if let Some(rect) = state.info_rect {
        info_view(root, rect);
    }
    overlays(root, state, model, &mut out);

    // A widget that reads the pointer directly does not know it is disabled: the lock lets nothing
    // but its own strip through.
    if let Some((commands, actions, master, layer_mix, settings)) = locked {
        out.truncate(commands);
        state.actions.truncate(actions);
        state.master = master;
        state.layer_mix = layer_mix;
        state.settings = settings;
    }

    // The Info View this frame had takes the next frame's tips.
    widgets::begin_tips(&ctx, state.info_rect.is_some());
    release_focus(&ctx, state);
    out
}

/// Tab is a view switch here, not a walk through the widgets: give back the focus egui just
/// moved, unless it is in a text field (where Tab and every other key belong to the field).
fn release_focus(ctx: &egui::Context, state: &EditorUi) {
    if !ctx.text_edit_focused() && !state.bpm_edit_open {
        ctx.memory_mut(|memory| {
            if let Some(id) = memory.focused() {
                memory.surrender_focus(id);
            }
        });
    }
}

/// What lies over the window: a drag's label, the drop hint, and the dialogs.
fn overlays(
    root: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    drag_label(root);
    if let Some(file_name) = state.hovered_file.as_deref() {
        file_drop_overlay(root, file_name);
    }
    if any_modal_open(state, model) {
        // The Info View is behind the dialog: its tips stand beside what they explain.
        widgets::begin_tips(root.ctx(), false);
    }
    if model.panels().help {
        help(root, state, out);
    }
    if state.settings_open {
        settings_modal::draw_settings(root.ctx(), state);
    }
    if state.quit_confirm_open {
        settings_modal::draw_quit_confirm(root.ctx(), state, model, out);
    }
    if state.confirm_delete_layer.is_some() {
        settings_modal::draw_delete_layer_confirm(root.ctx(), state, model, out);
    }
    if state.pending_destructive.is_some() {
        settings_modal::draw_destructive_confirm(root.ctx(), state, model, out);
    }
}

/// The show view and its strip, instead of everything else in the window.
fn draw_show_view(
    root: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let ctx = root.ctx().clone();
    widgets::begin_tips(&ctx, false);
    let locked = state.controls_locked;
    if locked {
        lock::shortcuts(&ctx, state);
    } else {
        shortcuts(root, state, model, out);
    }
    egui::Panel::bottom("show_bar")
        .exact_size(theme::ROW)
        .resizable(false)
        .frame(egui::Frame::new().fill(theme::BG))
        .show(root, |ui| {
            if locked {
                lock::bar(ui, state, model);
            } else {
                show_view::bar(ui, state, model, out);
            }
        });
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(theme::BG))
        .show(root, |ui| panel_body(ui, |ui| show_view::draw(ui, state, model, out)));
    if !locked {
        overlays(root, state, model, out);
    }
}

/// The Info View's height at the bottom of the browser, when there is no detail view beside it.
const INFO_IN_BROWSER: f32 = 92.0;

/// The Info View's width beside the detail view: as wide as the browser above it where the detail
/// view keeps room for all its columns, slimmer if need be, `None` if not even that fits.
fn info_view_width(window: f32, browser: f32) -> Option<f32> {
    const LEAST: f32 = 190.0;
    let room = window - detail::FULL_WIDTH - theme::GAP * 4.0 - 1.0;
    (room >= LEAST).then(|| (theme::RAIL + browser).min(room))
}

/// What the thing under the pointer does, in the corner where Live says it.
fn info_view(ui: &mut egui::Ui, rect: Rect) {
    let inner = rect.shrink2(egui::vec2(theme::GAP * 2.0, theme::GAP * 2.0));
    let painter = ui.painter().with_clip_rect(rect);
    let tip = widgets::current_tip(ui.ctx());
    let color = if tip.is_some() { theme::TEXT } else { theme::FAINT };
    let text = tip.unwrap_or_else(|| {
        "Point at anything to read here what it does.\nPress ? to hide this, F1 for the shortcuts."
            .to_string()
    });
    let galley = painter.layout(text, theme::small(), color, inner.width());
    painter.galley(inner.min, galley, color);
}

/// What the test card is for, on both of its switches.
pub(crate) const TEST_CARD_TIP: &str = "Show a still picture with borders, a circle, colour bars and the resolution, to check the projector";

/// The application menu: `File`, `Edit`, `View`, `Output`, `Help`, each a submenu of the button
/// at the left end of the top bar.
pub(crate) fn app_menu(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    ui.set_min_width(130.0);
    ui.menu_button("File", |ui| {
        ui.set_min_width(220.0);
        if ui.button("New Show                  Ctrl+N").clicked() {
            request_destructive(state, model, PendingDestructive::NewShow, out);
            ui.close();
        }
        if ui.button("Open Show…               Ctrl+O").clicked() {
            request_destructive(state, model, PendingDestructive::OpenShow, out);
            ui.close();
        }
        if !state.recent.is_empty() {
            ui.menu_button("Open Recent", |ui| {
                let mut pick = None;
                for path in &state.recent {
                    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
                    if ui.button(name).tip(path.as_str()).clicked() {
                        pick = Some(path.clone());
                        ui.close();
                    }
                }
                if let Some(path) = pick {
                    request_destructive(state, model, PendingDestructive::OpenRecent(path), out);
                }
            });
        }
        ui.separator();
        if ui.button("Save                         Ctrl+S").clicked() {
            if model.path().is_some() {
                out.push(Command::Save);
            } else {
                state.actions.push(UiAction::PickSaveProject);
            }
            ui.close();
        }
        if ui.button("Save As…          Ctrl+Shift+S").clicked() {
            state.actions.push(UiAction::PickSaveProject);
            ui.close();
        }
        ui.separator();
        if ui.button("Add Song (.mp3 / .wav / .flac)…").clicked() {
            state.actions.push(UiAction::PickSongFiles);
            ui.close();
        }
        if ui.button("Load Ableton Warp Grid (.asd)…").clicked() {
            state.actions.push(UiAction::PickAsdFile);
            ui.close();
        }
        ui.separator();
        if ui.button("Settings…                 Ctrl+,").clicked() {
            state.settings_open = true;
            state.actions.push(UiAction::RefreshDevices);
            ui.close();
        }
    });

    ui.menu_button("Edit", |ui| {
        ui.set_min_width(230.0);
        if ui
            .add_enabled(model.can_undo(), egui::Button::new("Undo                  Ctrl+Z"))
            .clicked()
        {
            out.push(Command::Undo);
            ui.close();
        }
        if ui
            .add_enabled(model.can_redo(), egui::Button::new("Redo                  Ctrl+Y"))
            .clicked()
        {
            out.push(Command::Redo);
            ui.close();
        }
        ui.separator();
        let has_clip = model.selected_clip().is_some();
        if ui
            .add_enabled(has_clip, egui::Button::new("Copy Clip             Ctrl+C"))
            .clicked()
        {
            if let Some(clip) = model.selected_clip() {
                let now = ui.input(|i| i.time);
                state.ui_toast = Some((
                    format!("Copied '{}' — Ctrl+V in the Session to paste", clip.name),
                    now,
                ));
                state.clipboard_clip = Some(clip.clone());
            }
            ui.close();
        }
        let can_paste = model.view() == View::Session
            && state.clipboard_clip.is_some()
            && !model.project().session.layers.is_empty()
            && !model.project().session.scenes.is_empty();
        if ui
            .add_enabled(can_paste, egui::Button::new("Paste Clip            Ctrl+V"))
            .clicked()
        {
            paste_clip_in_session(state, model, out);
            ui.close();
        }
        ui.separator();
        let layer_count = model.project().session.layers.len();
        let sel_layer = state.selected_layer.min(layer_count.saturating_sub(1));
        if ui
            .add_enabled(
                layer_count < crate::editor::model::MAX_LAYERS,
                egui::Button::new("Add Layer"),
            )
            .clicked()
        {
            out.push(Command::AddLayer);
            ui.close();
        }
        if ui
            .add_enabled(
                layer_count > 1,
                egui::Button::new(format!("Delete Layer {}", sel_layer + 1)),
            )
            .clicked()
        {
            state.confirm_delete_layer = Some(sel_layer);
            ui.close();
        }
        let scene_count = model.project().session.scenes.len();
        let sel_scene = model
            .selected_scene()
            .unwrap_or(0)
            .min(scene_count.saturating_sub(1));
        if ui
            .add_enabled(
                scene_count > 0,
                egui::Button::new(format!("Duplicate Scene {}", sel_scene + 1)),
            )
            .clicked()
        {
            out.push(Command::DuplicateScene(sel_scene));
            ui.close();
        }
        if ui
            .add_enabled(
                scene_count > 1,
                egui::Button::new(format!("Delete Scene {}", sel_scene + 1)),
            )
            .clicked()
        {
            out.push(Command::RemoveScene(sel_scene));
            ui.close();
        }
        ui.separator();
        let mut mosh_off = state.master.mosh_disabled;
        if ui
            .checkbox(&mut mosh_off, "Disable Datamosh FX Globally")
            .clicked()
        {
            state.master.mosh_disabled = mosh_off;
            state.settings.mosh_disabled = mosh_off;
            state.actions.push(UiAction::SetMasterMix(state.master));
            state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
            ui.close();
        }
        let midi_txt = if state.midi_learn_mode {
            "Exit MIDI Learn Mode   Ctrl+M"
        } else {
            "MIDI Learn Mode        Ctrl+M"
        };
        if ui.button(midi_txt).clicked() {
            state.midi_learn_mode = !state.midi_learn_mode;
            if !state.midi_learn_mode {
                state.midi_armed = None;
                state.actions.push(UiAction::ArmMidiLearn(None));
            }
            ui.close();
        }
    });

    ui.menu_button("View", |ui| {
        ui.set_min_width(220.0);
        if ui
            .selectable_label(model.view() == View::Session, "Session                 Tab")
            .clicked()
        {
            out.push(Command::SelectView(View::Session));
            ui.close();
        }
        if ui
            .selectable_label(model.view() == View::Arrangement, "Arrangement             Tab")
            .clicked()
        {
            out.push(Command::SelectView(View::Arrangement));
            ui.close();
        }
        if ui
            .button("Back to Arrangement")
            .tip("Give the layers that Session clips took over back to the Arrangement")
            .clicked()
        {
            out.push(Command::BackToArrangement);
            ui.close();
        }
        ui.separator();
        if ui
            .button("Show View")
            .tip("The state of the show and the stage, large, for while you play")
            .clicked()
        {
            state.perform_mode = true;
            ui.close();
        }
        if ui.button("Lock Controls            Ctrl+Shift+L").clicked() {
            lock::lock(ui.ctx(), state, model, out);
            ui.close();
        }
        let panels = model.panels();
        if ui
            .selectable_label(panels.browser, "Browser (B)")
            .clicked()
        {
            out.push(Command::SetBrowser(!panels.browser));
            ui.close();
        }
        if ui
            .selectable_label(panels.detail, "Detail View (Shift+Tab)")
            .clicked()
        {
            out.push(Command::SetDetail(!panels.detail));
            ui.close();
        }
        if ui.selectable_label(state.info_view, "Info View (?)").clicked() {
            state.info_view = !state.info_view;
            ui.close();
        }
        if ui
            .selectable_label(panels.monitor, "Stage Preview")
            .clicked()
        {
            out.push(Command::SetMonitor(!panels.monitor));
            ui.close();
        }
        ui.separator();
        ui.menu_button("UI Scale", |ui| {
            for (scale, label) in [
                (1.0f32, "100% (Default)"),
                (1.15, "115% (Comfortable)"),
                (1.30, "130% (Large)"),
                (1.45, "145% (Extra Large)"),
            ] {
                let sel = (state.settings.ui_scale - scale).abs() < 0.03;
                if ui.selectable_label(sel, label).clicked() {
                    state.settings.ui_scale = scale;
                    state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
                    ui.close();
                }
            }
        });
        let mut calm = state.settings.reduced_motion;
        if ui
            .checkbox(&mut calm, "Calm / Reduced Motion")
            .clicked()
        {
            state.settings.reduced_motion = calm;
            state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
            ui.close();
        }
        ui.separator();
        if ui.button("Reset Panel Layout").clicked() {
            state.saved_panels = None;
            state.preview_expanded = false;
            state.info_view = true;
            state.actions.push(UiAction::ResetPanelLayout);
            ui.ctx().memory_mut(|m| {
                m.data.remove_by_type::<egui::containers::panel::PanelState>();
            });
            ui.close();
        }
    });

    ui.menu_button("Output", |ui| {
        ui.set_min_width(230.0);
        let mode = state.stage.output_mode;
        if ui
            .selectable_label(mode == OutputMode::Off, "Internal Preview Only")
            .clicked()
        {
            state.actions.push(UiAction::SetOutputMode(OutputMode::Off));
            ui.close();
        }
        if ui
            .selectable_label(
                matches!(mode, OutputMode::Windowed { .. }),
                "Windowed Stage (1280×720)",
            )
            .clicked()
        {
            state.actions.push(UiAction::SetOutputMode(OutputMode::Windowed {
                width: 1280,
                height: 720,
            }));
            ui.close();
        }
        for display in &state.stage.displays {
            let target = OutputMode::Fullscreen {
                monitor_index: display.index,
            };
            let label = format!(
                "Fullscreen Display {} ({}×{}){}",
                display.index + 1,
                display.width,
                display.height,
                if display.primary { " · Primary" } else { "" }
            );
            if ui.selectable_label(mode == target, label).clicked() {
                state.actions.push(UiAction::SetOutputMode(target));
                ui.close();
            }
        }
        ui.separator();
        if ui.checkbox(&mut state.master.test_card, "Test Card").tip(TEST_CARD_TIP).clicked() {
            state.actions.push(UiAction::SetMasterMix(state.master));
            ui.close();
        }
        let rec_txt = if state.recording {
            format!("Stop MP4 Recording ({:.0}s)", state.record_elapsed_s)
        } else {
            "Record MP4 Video".to_string()
        };
        if ui.selectable_label(state.recording, rec_txt).clicked() {
            state.actions.push(UiAction::ToggleRecording);
            ui.close();
        }
        let obs_txt = if state.virtual_out {
            "OBS / Spout2 Stream: LIVE"
        } else {
            "Start OBS / Spout2 Stream"
        };
        if ui.selectable_label(state.virtual_out, obs_txt).clicked() {
            state.actions.push(UiAction::ToggleVirtualOut);
            ui.close();
        }
    });

    ui.menu_button("Help", |ui| {
        ui.set_min_width(210.0);
        if ui
            .checkbox(&mut state.show_quickstart, "Show Checklist")
            .clicked()
        {
            ui.close();
        }
        if ui.button("Keyboard Shortcuts…     F1").clicked() {
            out.push(Command::SetHelp(true));
            ui.close();
        }
        if ui.button("Open log folder").clicked() {
            state.actions.push(UiAction::OpenLogFolder);
            ui.close();
        }
        ui.separator();
        ui.add_enabled(
            false,
            egui::Button::new(concat!("ilanaVisual ", env!("CARGO_PKG_VERSION"))),
        );
    });
}

/// The keyboard: everything that is not typing into a field.
fn shortcuts(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let ctx = ui.ctx().clone();
    if ctx.text_edit_focused() {
        return;
    }
    let project = model.project();
    let layers = model.lane_count();
    let any_modal = any_modal_open(state, model);
    ctx.input(|input| {
        let plain = !input.modifiers.command && !input.modifiers.alt;
        let shift = input.modifiers.shift;
        let pressed = |key: Key| input.key_pressed(key);
        let typed = |text: &str| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Text(typed) if typed == text))
        };

        if any_modal {
            if pressed(Key::Escape) {
                if state.confirm_delete_layer.is_some() {
                    state.confirm_delete_layer = None;
                } else if state.pending_destructive.is_some() {
                    state.pending_destructive = None;
                } else if state.quit_confirm_open {
                    state.quit_confirm_open = false;
                } else if state.settings_open {
                    state.settings_open = false;
                    state.record_dir_draft = None;
                    state.pending_gpu_choice = None;
                } else if model.panels().help {
                    out.push(Command::SetHelp(false));
                }
            }
            return;
        }

        if pressed(Key::Tab) && plain {
            if shift {
                if state.perform_mode {
                    state.perform_mode = false;
                    out.push(Command::SetDetail(true));
                } else {
                    out.push(Command::SetDetail(!model.panels().detail));
                }
            } else if state.perform_mode {
                state.perform_mode = false;
            } else {
                out.push(Command::ToggleView);
            }
        }
        if pressed(Key::B) && plain {
            if shift {
                state.master.blackout = !state.master.blackout;
                state.actions.push(UiAction::SetMasterMix(state.master));
            } else if state.perform_mode {
                state.perform_mode = false;
                out.push(Command::SetBrowser(true));
            } else {
                out.push(Command::SetBrowser(!model.panels().browser));
            }
        }
        if pressed(Key::H) && plain && shift {
            state.master.hold = !state.master.hold;
            state.actions.push(UiAction::SetMasterMix(state.master));
        }
        if pressed(Key::F1) {
            out.push(Command::SetHelp(!model.panels().help));
        }
        if typed("?") && !state.perform_mode {
            state.info_view = !state.info_view;
        }
        if pressed(Key::Escape) && state.midi_learn_mode {
            state.midi_learn_mode = false;
            state.midi_armed = None;
            state.actions.push(UiAction::ArmMidiLearn(None));
        }
        if pressed(Key::F11) || (pressed(Key::Enter) && input.modifiers.alt) {
            state.actions.push(UiAction::ToggleStageFullscreen);
        }
        if pressed(Key::P) && plain {
            state.preview_on = Some(!state.preview_enabled());
        }
        if pressed(Key::F) && plain {
            state.follow = !state.follow;
        }
        if pressed(Key::M) && plain && !state.perform_mode {
            out.push(Command::SetMode(match project.mode {
                ShowMode::Arrangement => ShowMode::Session,
                ShowMode::Session => ShowMode::Autopilot,
                ShowMode::Autopilot => ShowMode::Arrangement,
            }));
        }
        if pressed(Key::L) && plain {
            out.push(Command::Lock(!model.status().locked));
        }
        if pressed(Key::T) && plain && !shift {
            state.actions.push(UiAction::TapTempo);
        }
        if pressed(Key::Space) && plain && !shift && state.song.current.is_some() {
            state.actions.push(UiAction::SongTogglePlay);
        }

        if let Some(armed_at) = state.stop_all_armed_at
            && (!armed_at.is_finite() || (input.time - armed_at) > 2.0)
        {
            state.stop_all_armed_at = None;
        }

        // 1-9 launch scenes, 0 stops every layer (guarded double-press within 2s when playing).
        if plain && !shift {
            const DIGITS: [Key; 9] = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
                Key::Num8,
                Key::Num9,
            ];
            for (scene, key) in DIGITS.into_iter().enumerate() {
                if pressed(key) && scene < project.session.scenes.len() {
                    out.push(Command::LaunchScene(scene));
                }
            }
            if pressed(Key::Num0) {
                if model.status().playing.iter().any(Option::is_some) {
                    if let Some(armed_at) = state.stop_all_armed_at
                        && (input.time - armed_at) <= 2.0
                    {
                        state.stop_all_armed_at = None;
                        state.ui_toast = None;
                        for layer in 0..layers {
                            out.push(Command::StopLayer(layer));
                        }
                    } else {
                        state.stop_all_armed_at = Some(input.time);
                        state.ui_toast = Some((
                            "Press 0 again within 2s to stop all layers".to_string(),
                            input.time,
                        ));
                    }
                } else {
                    state.stop_all_armed_at = None;
                }
            }
        }

        // The rest edits the show, and the show view does not show what it would change.
        if state.perform_mode {
            return;
        }

        if input.modifiers.command && input.modifiers.alt {
            if pressed(Key::B) {
                out.push(Command::SetBrowser(!model.panels().browser));
            }
            if pressed(Key::L) {
                out.push(Command::SetDetail(!model.panels().detail));
            }
        } else if input.modifiers.command {
            if pressed(Key::T) && layers < crate::editor::model::MAX_LAYERS {
                out.push(Command::AddLayer);
            }
            if pressed(Key::I) {
                out.push(Command::AddScene);
            }
            if pressed(Key::D) && model.view() == View::Session {
                duplicate_in_session(state, model, input.time, out);
            }
            if pressed(Key::Z) {
                out.push(if shift { Command::Redo } else { Command::Undo });
            }
            if pressed(Key::Y) {
                out.push(Command::Redo);
            }
            if pressed(Key::S) {
                if shift || model.path().is_none() {
                    state.actions.push(UiAction::PickSaveProject);
                } else {
                    out.push(Command::Save);
                }
            }
            if pressed(Key::N) && !shift {
                request_destructive(state, model, PendingDestructive::NewShow, out);
            }
            if pressed(Key::O) && !shift {
                request_destructive(state, model, PendingDestructive::OpenShow, out);
            }
            if pressed(Key::F) && !shift {
                state.perform_mode = false;
                if !model.panels().browser {
                    out.push(Command::SetBrowser(true));
                }
                if matches!(state.browser_tab, BrowserTab::Songs | BrowserTab::Show) {
                    state.browser_tab = BrowserTab::Visuals;
                }
                state.focus_search = true;
            }
            if pressed(Key::Plus) || pressed(Key::Equals) {
                state.settings.ui_scale = (state.settings.ui_scale + 0.15).min(1.45);
                state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
            }
            if pressed(Key::Minus) {
                state.settings.ui_scale = (state.settings.ui_scale - 0.15).max(1.0);
                state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
            }
            if pressed(Key::Num0) {
                state.settings.ui_scale = 1.0;
                state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
            }
            if pressed(Key::D)
                && model.view() == View::Arrangement
                && let Some(span) = model.selected_span()
            {
                out.push(Command::DuplicateSpan(span));
            }
            if pressed(Key::C)
                && !shift
                && let Some(clip) = model.selected_clip()
            {
                state.ui_toast = Some((
                    format!("Copied '{}' — Ctrl+V in the Session to paste", clip.name),
                    input.time,
                ));
                state.clipboard_clip = Some(clip.clone());
            }
            if pressed(Key::V) && !shift {
                if model.view() == View::Session {
                    paste_clip_in_session(state, model, out);
                } else if state.clipboard_clip.is_some() {
                    state.ui_toast = Some((
                        "Switch to the Session (Tab) to paste into a slot".to_string(),
                        input.time,
                    ));
                }
            }
            if pressed(Key::M) {
                state.midi_learn_mode = !state.midi_learn_mode;
                if !state.midi_learn_mode {
                    state.midi_armed = None;
                    state.actions.push(UiAction::ArmMidiLearn(None));
                }
            }
            if pressed(Key::Comma) {
                state.settings_open = !state.settings_open;
                if state.settings_open {
                    state.actions.push(UiAction::RefreshDevices);
                } else {
                    state.record_dir_draft = None;
                    state.pending_gpu_choice = None;
                }
            }
        }

        if (pressed(Key::Delete) || pressed(Key::Backspace)) && plain {
            match model.view() {
                View::Arrangement => {
                    if let Some(span) = model.selected_span() {
                        out.push(Command::RemoveSpan(span));
                    }
                }
                View::Session => {
                    if state.selected_empty_cell.is_none()
                        && let Some((layer, scene)) = selected_cell(model)
                    {
                        out.push(Command::ClearCell { layer, scene });
                    }
                }
            }
        }
        if plain && !shift && model.view() == View::Session {
            for (key, across, down) in [
                (Key::ArrowLeft, -1, 0),
                (Key::ArrowRight, 1, 0),
                (Key::ArrowUp, 0, -1),
                (Key::ArrowDown, 0, 1),
            ] {
                if pressed(key) {
                    move_selection(state, model, across, down, out);
                }
            }
        }
        if pressed(Key::Enter)
            && plain
            && state.selected_empty_cell.is_none()
            && let Some((layer, scene)) = selected_cell(model)
        {
            out.push(Command::Launch { layer, scene });
        }
    });
}

/// True whenever any modal overlay is currently open.
pub(crate) fn any_modal_open(state: &EditorUi, model: &EditorModel) -> bool {
    state.settings_open
        || state.quit_confirm_open
        || state.confirm_delete_layer.is_some()
        || state.pending_destructive.is_some()
        || model.panels().help
}

/// Interactive full-screen scrim on `Order::Middle` so `Order::Foreground` modal windows sit above it
/// and background controls cannot be clicked through it.
pub(crate) fn draw_modal_backdrop(ctx: &egui::Context, id_salt: &str) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique(id_salt))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, theme::alpha(theme::BG, 0.72));
        });
}

/// Ask for confirmation before discarding unsaved edits on New/Open, or run immediately if clean.
pub(crate) fn request_destructive(
    state: &mut EditorUi,
    model: &EditorModel,
    action: PendingDestructive,
    out: &mut Vec<Command>,
) {
    if model.modified() {
        state.pending_destructive = Some(action);
    } else {
        execute_destructive(state, action, out);
    }
}

/// Execute a New Show / Open Show / Open Recent action.
pub(crate) fn execute_destructive(
    state: &mut EditorUi,
    action: PendingDestructive,
    out: &mut Vec<Command>,
) {
    match action {
        PendingDestructive::NewShow => out.push(Command::NewProject),
        PendingDestructive::OpenShow => state.actions.push(UiAction::PickOpenProject),
        PendingDestructive::OpenRecent(path) => {
            state.project_path = path.clone();
            out.push(Command::OpenProject { path });
        }
    }
}

/// Paste `state.clipboard_clip` into a Session slot.
fn paste_clip_in_session(state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    if model.view() != View::Session {
        return;
    }
    let layers = model.project().session.layers.len();
    let scenes = model.project().session.scenes.len();
    if layers == 0 || scenes == 0 {
        return;
    }
    let Some(clip) = state.clipboard_clip.clone() else {
        return;
    };
    let target = state
        .selected_empty_cell
        .take()
        .filter(|&(l, s)| l < layers && s < scenes)
        .or_else(|| selected_cell(model))
        .unwrap_or((
            state.selected_layer.min(layers - 1),
            model.selected_scene().unwrap_or(0).min(scenes - 1),
        ));
    out.push(Command::PasteClip {
        layer: target.0,
        scene: target.1,
        clip: Box::new(clip),
    });
}

/// The arrow keys: select the slot next to the selected one, empty or not.
fn move_selection(
    state: &mut EditorUi,
    model: &EditorModel,
    across: isize,
    down: isize,
    out: &mut Vec<Command>,
) {
    let session = &model.project().session;
    let (layers, scenes) = (session.layers.len(), session.scenes.len());
    if layers == 0 || scenes == 0 {
        return;
    }
    let from = state.selected_empty_cell.or_else(|| selected_cell(model));
    // Nothing selected yet: the first press selects the first slot.
    let (layer, scene) = from.map_or((0, 0), |(layer, scene)| {
        (
            layer.saturating_add_signed(across).min(layers - 1),
            scene.saturating_add_signed(down).min(scenes - 1),
        )
    });
    if from == Some((layer, scene)) {
        return;
    }
    state.selected_layer = layer;
    match session.scenes[scene].cells.get(layer).copied().flatten() {
        Some(clip) => {
            state.selected_empty_cell = None;
            out.push(Command::SelectClip(Some(clip)));
        }
        None => state.selected_empty_cell = Some((layer, scene)),
    }
    out.push(Command::SelectScene(scene));
}

/// `Ctrl+D` in the Session: a copy of the selected clip in the next empty slot under it.
fn duplicate_in_session(
    state: &mut EditorUi,
    model: &EditorModel,
    now: f64,
    out: &mut Vec<Command>,
) {
    if state.selected_empty_cell.is_some() {
        return;
    }
    let (Some((layer, from)), Some(clip)) = (selected_cell(model), model.selected_clip()) else {
        return;
    };
    let scenes = &model.project().session.scenes;
    let empty = (from + 1..scenes.len())
        .find(|&scene| scenes[scene].cells.get(layer).copied().flatten().is_none());
    match empty {
        Some(scene) => out.push(Command::PasteClip {
            layer,
            scene,
            clip: Box::new(clip.clone()),
        }),
        None => {
            let text = "No empty slot under this clip: Ctrl+I adds a scene";
            state.ui_toast = Some((text.to_string(), now));
        }
    }
}

/// The session slot the selection is in: prefers the selected row, falling back to the first slot
/// holding the selected clip so Enter / Delete work immediately on startup or after Inspect Clip.
pub(crate) fn selected_cell(model: &EditorModel) -> Option<(usize, usize)> {
    let clip = model.selected()?;
    let scenes = &model.project().session.scenes;
    if let Some(scene) = model.selected_scene()
        && let Some(row) = scenes.get(scene)
        && let Some(layer) = row.cells.iter().position(|cell| *cell == Some(clip))
    {
        return Some((layer, scene));
    }
    for (scene, row) in scenes.iter().enumerate() {
        if let Some(layer) = row.cells.iter().position(|cell| *cell == Some(clip)) {
            return Some((layer, scene));
        }
    }
    None
}

/// Short MIDI badge (e.g. `Ch1 CC7`) if `target` already has a learned binding in the project.
pub(crate) fn midi_badge(model: &EditorModel, target: ControlEvent) -> Option<String> {
    model
        .project()
        .midi_learn
        .iter()
        .find(|b| b.event.same_target(target))
        .map(|b| b.short_label())
}

/// Ableton-style purple MIDI Learn overlay: when `state.midi_learn_mode` is active, renders an
/// armable overlay ON TOP of `rect` (left-click arms, right-click clears) and returns `true` so
/// the caller can suppress the underlying widget's action while keeping its visuals visible.
pub(crate) fn midi_learn_overlay(
    ui: &mut egui::Ui,
    rect: Rect,
    state: &mut EditorUi,
    model: &EditorModel,
    salt: impl std::hash::Hash + std::fmt::Debug,
    target: ControlEvent,
    out: &mut Vec<Command>,
) -> bool {
    if !state.midi_learn_mode {
        return false;
    }
    let armed = state
        .midi_armed
        .is_some_and(|cur| cur.same_target(target));
    let bound = midi_badge(model, target);
    let resp = ui
        .interact(rect, ui.scope_id().with(("midi_map", salt)), Sense::click())
        .tip(if armed {
            "Listening for MIDI... move a knob, fader, or pad (right-click to clear)"
        } else if bound.is_some() {
            "MIDI mapped — left-click to re-learn, right-click to clear"
        } else {
            "Click to arm MIDI Learn for this control"
        });
    let fill = if armed {
        theme::alpha(theme::AMBER, 0.34)
    } else if bound.is_some() {
        theme::alpha(theme::PURPLE, 0.32)
    } else if resp.hovered() {
        theme::alpha(theme::PURPLE, 0.24)
    } else {
        theme::alpha(theme::PURPLE, 0.14)
    };
    let stroke = if armed {
        egui::Stroke::new(1.5, theme::AMBER)
    } else {
        egui::Stroke::new(1.0, theme::PURPLE)
    };
    ui.painter().rect_filled(rect, theme::RADIUS, fill);
    ui.painter()
        .rect_stroke(rect, theme::RADIUS, stroke, egui::StrokeKind::Inside);
    if let Some(tag) = if armed {
        Some("MIDI?".to_string())
    } else {
        bound
    } {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            tag,
            theme::small(),
            if armed { theme::AMBER } else { theme::TEXT },
        );
    }
    if resp.clicked() {
        let next = if armed { None } else { Some(target) };
        state.midi_armed = next;
        state.actions.push(UiAction::ArmMidiLearn(next));
    }
    if resp.secondary_clicked() {
        out.push(Command::RemoveMidiBindingForEvent(target));
        if armed {
            state.midi_armed = None;
            state.actions.push(UiAction::ArmMidiLearn(None));
        }
    }
    true
}

/// Full-window translucent overlay shown while dragging a file from Windows Explorer over the app.
fn file_drop_overlay(ui: &mut egui::Ui, file_name: &str) {
    let ctx = ui.ctx();
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("file_drop_overlay"),
    ));
    painter.rect_filled(screen, 0.0, theme::alpha(theme::BG, 0.78));
    let card = Rect::from_center_size(screen.center(), egui::vec2(440.0, 96.0));
    painter.rect_filled(card, 8.0, theme::PANEL);
    painter.rect_stroke(
        card,
        8.0,
        egui::Stroke::new(2.0, theme::ACCENT),
        egui::StrokeKind::Inside,
    );
    painter.text(
        egui::pos2(card.center().x, card.top() + 34.0),
        Align2::CENTER_CENTER,
        format!("Drop to import: {file_name}"),
        theme::strong(),
        theme::TEXT,
    );
    painter.text(
        egui::pos2(card.center().x, card.top() + 62.0),
        Align2::CENTER_CENTER,
        "Supports mp3/wav/flac/ogg/m4a · .asd warp · mp4/mov/png/jpg/webp · wgsl · ron",
        theme::small(),
        theme::DIM,
    );
}

/// The strip at the bottom: history on the left, the last message in the middle, launch
/// quantize and the right column's switches on the right.
fn status_bar(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let rect = ui.max_rect();
    ui.painter()
        .hline(rect.x_range(), rect.top(), theme::line());
    let panels = model.panels();
    let pad = theme::GAP * 2.0;
    let button = |x: f32, width: f32| {
        Rect::from_min_size(
            egui::pos2(x, rect.top() + 3.0),
            egui::vec2(width, rect.height() - 6.0),
        )
    };

    let divider = |ui: &egui::Ui, x: f32| {
        ui.painter().vline(
            x.round() + 0.5,
            (rect.top() + 8.0)..=(rect.bottom() - 7.0),
            egui::Stroke::new(1.0, theme::SELECTED),
        );
    };

    let mut left_edge = rect.left() + pad;
    let wide_left = rect.width() >= 960.0;
    let left_pad = if wide_left { pad } else { 6.0 };
    // One-click Undo / Redo / Save controls in the status strip on wider windows.
    if wide_left {
        for (label, id, width, enabled, tip, command) in [
            (
                "Undo",
                "status_undo",
                42.0,
                model.can_undo(),
                "Undo last edit (Ctrl+Z)",
                Command::Undo,
            ),
            (
                "Redo",
                "status_redo",
                42.0,
                model.can_redo(),
                "Redo edit (Ctrl+Y)",
                Command::Redo,
            ),
        ] {
            let area = button(left_edge, width);
            if enabled {
                if widgets::ghost_button(ui, area, id, label, theme::DIM, false)
                    .tip(tip)
                    .clicked()
                {
                    out.push(command);
                }
            } else {
                ui.painter().text(
                    area.center(),
                    Align2::CENTER_CENTER,
                    label,
                    theme::small(),
                    theme::alpha(theme::FAINT, 0.55),
                );
            }
            left_edge = area.right();
        }
        let modified = model.modified();
        let save = button(left_edge, 46.0);
        if widgets::ghost_button(
            ui,
            save,
            "status_save",
            if modified { "Save*" } else { "Save" },
            if modified { theme::AMBER } else { theme::DIM },
            false,
        )
        .tip(if modified {
            "Unsaved changes — click or press Ctrl+S to save show"
        } else {
            "Save show (Ctrl+S)"
        })
        .clicked()
        {
            if model.path().is_some() {
                out.push(Command::Save);
            } else {
                state.actions.push(UiAction::PickSaveProject);
            }
        }
        left_edge = save.right();
    }
    let pwr = button(left_edge, if wide_left { 40.0 } else { 36.0 });
    let (pwr_label, pwr_color) = match state.active_power_label {
        "Battery" => ("BAT", theme::AMBER),
        "Balanced" => ("ECO", theme::ACCENT),
        _ => ("PERF", theme::DIM),
    };
    let bat_note = if state.on_battery {
        match state.battery_percent {
            Some(pct) => format!("on battery {pct}%"),
            None => "on battery".to_string(),
        }
    } else {
        "on AC".to_string()
    };
    let pwr_tip = format!(
        "Power mode: {} ({bat_note}) — click to adjust Battery / iGPU limits",
        state.active_power_label
    );
    if widgets::ghost_button(ui, pwr, "status_power", pwr_label, pwr_color, false)
        .tip(pwr_tip)
        .clicked()
    {
        state.settings_open = true;
        state.actions.push(UiAction::RefreshDevices);
    }
    left_edge = pwr.right() + left_pad;
    divider(ui, left_edge);
    left_edge += left_pad;
    let lock_btn = button(rect.right() - pad - 24.0, 24.0);
    if widgets::ghost_icon(ui, lock_btn, "lock_controls", theme::DIM, false, widgets::lock_icon)
        .tip("Lock the controls for the show: only Blackout, Freeze and MIDI keep working (Ctrl+Shift+L)")
        .clicked()
    {
        lock::lock(ui.ctx(), state, model, out);
    }
    let detail = button(lock_btn.left() - 2.0 - 64.0, 64.0);
    if panel_toggle(
        ui,
        detail,
        "toggle_detail",
        "Detail",
        panels.detail,
    )
    .tip("Show or hide the detail view: the selected clip, its layer, the master (Shift+Tab)")
    .clicked()
    {
        out.push(Command::SetDetail(!panels.detail));
    }
    let mut right_edge = detail.left() - 2.0;

    if rect.width() >= monitor::MIN_WINDOW_WIDTH {
        let monitor_btn = button(right_edge - 46.0, 46.0);
        if panel_toggle(ui, monitor_btn, "toggle_monitor", "Stage", panels.monitor)
            .tip("Show or hide the stage preview and its controls")
            .clicked()
        {
            out.push(Command::SetMonitor(!panels.monitor));
        }
        right_edge = monitor_btn.left() - pad;
    } else {
        right_edge -= pad - 2.0;
    }

    divider(ui, right_edge);
    right_edge -= pad;
    // Launch quantize: a segmented control, because it is changed mid-rehearsal.
    let quantize = model.project().session.quantize;
    let kinds = QUANTIZES;
    let labels: Vec<&str> = kinds.iter().map(|kind| quantize_label(*kind)).collect();
    let segment = 4.0 * 46.0;
    let quantize_rect = button(right_edge - segment, segment);
    let wide = rect.width() >= 760.0;
    // The top bar has it where it has the room.
    if wide && !top_bar_plan(rect.width()).compact {
        right_edge -= 4.0;
    } else if wide {
        if let Some(index) = widgets::segmented(
            ui,
            quantize_rect,
            "quantize",
            &labels,
            kinds.iter().position(|kind| *kind == quantize),
            &[
                "Launch clips immediately (no queue wait)",
                "Queue clip launches until the next beat (instant if no beat grid)",
                "Queue clip launches until the next bar (instant if no beat grid)",
                "Queue clip launches until the next 4-bar phrase (instant if no beat grid)",
            ],
        ) {
            out.push(Command::SetQuantize(kinds[index]));
        }
        ui.painter().text(
            egui::pos2(quantize_rect.left() - pad, rect.center().y),
            Align2::RIGHT_CENTER,
            "launch on",
            theme::small(),
            theme::FAINT,
        );
        right_edge = quantize_rect.left() - pad - 56.0;
    }
    if wide {
        if model.status().pads {
            ui.painter().text(
                egui::pos2(right_edge - pad, rect.center().y),
                Align2::RIGHT_CENTER,
                "APC mini",
                theme::small(),
                theme::ACCENT,
            );
            right_edge -= 60.0;
        }
        let midi_rect = button(right_edge - 48.0, 44.0);
        let midi_resp = ui
            .interact(midi_rect, ui.scope_id().with("toggle_midi_learn"), Sense::click())
            .tip(if state.midi_learn_mode {
                "MIDI Learn ON (Ctrl+M / Esc to exit): click any control, then move a MIDI knob or pad"
            } else {
                "Toggle Ableton-style MIDI Learn mode (Ctrl+M)"
            });
        ui.painter().rect_filled(
            midi_rect,
            theme::RADIUS,
            if state.midi_learn_mode {
                theme::PURPLE
            } else if midi_resp.hovered() {
                theme::HOVER
            } else {
                theme::BG
            },
        );
        ui.painter().text(
            midi_rect.center(),
            Align2::CENTER_CENTER,
            "MIDI",
            theme::small(),
            if state.midi_learn_mode {
                theme::ON_ACCENT
            } else {
                theme::DIM
            },
        );
        if midi_resp.clicked() {
            state.midi_learn_mode = !state.midi_learn_mode;
            if !state.midi_learn_mode {
                state.midi_armed = None;
                state.actions.push(UiAction::ArmMidiLearn(None));
            }
        }
        right_edge = midi_rect.left() - pad;
    }

    let now = ui.input(|i| i.time);
    match model.message() {
        Some(msg) => {
            let changed = state
                .message_seen
                .as_ref()
                .is_none_or(|(prev, _)| prev != msg);
            if changed {
                state.message_seen = Some((msg.to_string(), now));
                state.ui_toast = None;
            }
        }
        None => {
            state.message_seen = None;
        }
    }
    if let Some((_, at)) = state.ui_toast
        && (!at.is_finite() || (now - at) >= 5.0)
    {
        state.ui_toast = None;
    }

    let msg_right = right_edge - pad;
    let mut msg_left = left_edge;

    // Compact left mode badges: MIDI LEARN (plus optional "No MIDI device — Setup") and RECORDING.
    // Keeping these as compact pills ensures Info / Warn / Error messages always stay visible beside them.
    if state.midi_learn_mode && msg_right - msg_left >= 76.0 {
        let (pill_text, bg, stroke, fg, tip) = if state.midi_armed.is_some() {
            (
                "MIDI ARMED",
                theme::AMBER_DIM,
                theme::AMBER,
                theme::AMBER,
                "MIDI LEARN ARMED — move a MIDI knob, fader, or pad to bind (Esc to cancel)",
            )
        } else {
            (
                "MIDI LEARN",
                theme::PURPLE_DIM,
                theme::PURPLE,
                theme::TEXT,
                "MIDI LEARN — click any purple control to arm, right-click to clear (Ctrl+M to exit)",
            )
        };
        let pill_w = 78.0_f32.min(msg_right - msg_left);
        let pill = button(msg_left, pill_w);
        ui.painter().rect_filled(pill, theme::RADIUS, bg);
        ui.painter().rect_stroke(
            pill,
            theme::RADIUS,
            egui::Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        widgets::clipped_text(
            ui.painter(),
            pill.shrink2(egui::vec2(4.0, 0.0)),
            Align2::CENTER_CENTER,
            pill_text,
            theme::tiny(),
            fg,
        );
        ui.interact(pill, ui.scope_id().with("status_midi_learn_pill"), Sense::hover())
            .tip(tip);
        msg_left = pill.right() + 4.0;

        if state.connected_midi.is_none()
            && (state.midi_armed.is_some() || state.midi_ports.is_empty())
            && msg_right - msg_left >= 110.0
        {
            let warn_w = 138.0_f32.min(msg_right - msg_left);
            let warn_pill = button(msg_left, warn_w);
            let warn_resp = ui
                .interact(
                    warn_pill,
                    ui.scope_id().with("status_no_midi_setup"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .tip("No MIDI controller connected — click to open Setup & refresh MIDI ports");
            let hot = warn_resp.hovered();
            ui.painter().rect_filled(
                warn_pill,
                theme::RADIUS,
                if hot { theme::AMBER } else { theme::AMBER_DIM },
            );
            ui.painter().rect_stroke(
                warn_pill,
                theme::RADIUS,
                egui::Stroke::new(1.0, theme::AMBER),
                egui::StrokeKind::Inside,
            );
            widgets::clipped_text(
                ui.painter(),
                warn_pill.shrink2(egui::vec2(5.0, 0.0)),
                Align2::CENTER_CENTER,
                "No MIDI device — Setup",
                theme::tiny(),
                if hot { theme::ON_ACCENT } else { theme::AMBER },
            );
            if warn_resp.clicked() {
                state.settings_open = true;
                state.actions.push(UiAction::RefreshDevices);
            }
            msg_left = warn_pill.right() + 4.0;
        }
    }

    if state.recording && msg_right - msg_left >= 64.0 {
        let secs = state.record_elapsed_s.max(0.0) as u32;
        let rec_label = format!("REC {:02}:{:02}", secs / 60, secs % 60);
        let rec_w = 78.0_f32.min(msg_right - msg_left);
        let rec_pill = button(msg_left, rec_w);
        ui.painter()
            .rect_filled(rec_pill, theme::RADIUS, theme::DANGER_DIM);
        ui.painter().rect_stroke(
            rec_pill,
            theme::RADIUS,
            egui::Stroke::new(1.0, theme::DANGER),
            egui::StrokeKind::Inside,
        );
        ui.painter().circle_filled(
            egui::pos2(rec_pill.left() + 8.0, rec_pill.center().y),
            3.0,
            theme::DANGER,
        );
        widgets::clipped_text(
            ui.painter(),
            Rect::from_min_max(
                egui::pos2(rec_pill.left() + 14.0, rec_pill.top()),
                egui::pos2(rec_pill.right() - 4.0, rec_pill.bottom()),
            ),
            Align2::LEFT_CENTER,
            &rec_label,
            theme::tiny(),
            theme::TEXT,
        );
        ui.interact(rec_pill, ui.scope_id().with("status_rec_pill"), Sense::hover())
            .tip("RECORDING MP4 — click REC again to stop & save to Videos\\ilanaVisual");
        msg_left = rec_pill.right() + 4.0;
    }

    enum StatusDisplay<'a> {
        Toast {
            text: &'a str,
            severity: NoteSeverity,
            is_local: bool,
        },
        Hint(&'a str),
    }

    let default_hint = if state.midi_learn_mode {
        if state.midi_armed.is_some() {
            "Move a MIDI knob, fader, or pad to bind · Esc to cancel"
        } else {
            "Click any purple control to arm · right-click to clear · Esc to exit"
        }
    } else if state.recording {
        "Click REC again to stop & save MP4 to Videos\\ilanaVisual"
    } else if model.modified() {
        "Unsaved changes · Ctrl+S to save · Click × on a layer header to delete it · F1 shortcuts"
    } else {
        "Click + on any visual to add · Click play triangle to launch · Space plays song · F1 shortcuts"
    };

    let display = if let Some((msg, at)) = state.ui_toast.as_ref() {
        let remaining = 5.0 - (now - *at);
        if remaining > 0.0 {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(remaining.max(1.0)));
        }
        StatusDisplay::Toast {
            text: msg.as_str(),
            severity: NoteSeverity::Info,
            is_local: true,
        }
    } else if let Some(msg) = model.message() {
        let severity = model.message_severity();
        let seen_at = state.message_seen.as_ref().map_or(now, |(_, t)| *t);
        let active = if !seen_at.is_finite() {
            false
        } else if severity != NoteSeverity::Info {
            true
        } else {
            let remaining = 5.0 - (now - seen_at);
            if remaining > 0.0 {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(remaining.max(1.0)));
                true
            } else {
                false
            }
        };
        if active {
            StatusDisplay::Toast {
                text: msg,
                severity,
                is_local: false,
            }
        } else {
            StatusDisplay::Hint(default_hint)
        }
    } else {
        StatusDisplay::Hint(default_hint)
    };

    let message = Rect::from_min_max(
        egui::pos2(msg_left, rect.top() + 3.0),
        egui::pos2(msg_right.max(msg_left), rect.bottom() - 3.0),
    );
    match display {
        StatusDisplay::Toast {
            text,
            severity,
            is_local,
        } => {
            if message.width() > 40.0 {
                let (bg, stroke, dot) = match severity {
                    NoteSeverity::Info => (theme::PANEL, egui::Stroke::NONE, theme::ACCENT),
                    NoteSeverity::Warn => (
                        theme::PANEL,
                        egui::Stroke::new(1.0, theme::AMBER),
                        theme::AMBER,
                    ),
                    NoteSeverity::Error => (
                        theme::DANGER_DIM,
                        egui::Stroke::new(1.0, theme::DANGER),
                        theme::DANGER,
                    ),
                };
                ui.painter().rect_filled(message, theme::RADIUS, bg);
                if stroke != egui::Stroke::NONE {
                    ui.painter().rect_stroke(
                        message,
                        theme::RADIUS,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
                ui.painter().circle_filled(
                    egui::pos2(message.left() + 10.0, message.center().y),
                    3.0,
                    dot,
                );
                let dismiss_w = 20.0;
                let text_rect = Rect::from_min_max(
                    egui::pos2(message.left() + 20.0, message.top()),
                    egui::pos2(
                        (message.right() - dismiss_w - 2.0).max(message.left() + 20.0),
                        message.bottom(),
                    ),
                );
                widgets::clipped_text(
                    ui.painter(),
                    text_rect,
                    Align2::LEFT_CENTER,
                    text,
                    theme::small(),
                    theme::TEXT,
                );
                let dismiss_rect = Rect::from_min_max(
                    egui::pos2(message.right() - dismiss_w, message.top()),
                    message.max,
                );
                let dismiss_resp = ui
                    .interact(
                        dismiss_rect,
                        ui.scope_id().with("status_toast_dismiss"),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .tip("Dismiss message");
                widgets::close_icon(
                    ui.painter(),
                    dismiss_rect,
                    if dismiss_resp.hovered() {
                        theme::TEXT
                    } else {
                        theme::DIM
                    },
                );
                if dismiss_resp.clicked() {
                    if is_local {
                        state.ui_toast = None;
                    } else if let Some((_, t)) = state.message_seen.as_mut() {
                        *t = f64::NEG_INFINITY;
                    }
                }
            }
        }
        StatusDisplay::Hint(hint) => {
            if message.width() > 24.0 {
                widgets::clipped_text(
                    ui.painter(),
                    message,
                    Align2::LEFT_CENTER,
                    hint,
                    theme::small(),
                    theme::FAINT,
                );
            }
        }
    }
}

/// A panel's switch in the status bar: lighter while its panel is open.
fn panel_toggle(ui: &mut egui::Ui, rect: Rect, id: &str, label: &str, on: bool) -> egui::Response {
    if on {
        ui.painter().rect_filled(rect, theme::RADIUS, theme::RAISED);
    }
    let ink = if on { theme::TEXT } else { theme::FAINT };
    widgets::ghost_button(ui, rect, id, label, ink, false)
}

/// Subtle visual grip pills along resizable panel edges so users immediately notice panels can be
/// dragged wider or taller (highlights in accent when the pointer nears the edge).
fn draw_resize_grips(ui: &mut egui::Ui, rects: [Option<Rect>; 3]) {
    let ctx = ui.ctx();
    let pointer = ctx.pointer_hover_pos();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("panel_resize_grips"),
    ));
    let pill = |center: egui::Pos2, vertical: bool| {
        let hot = pointer.is_some_and(|p| {
            if vertical {
                (p.x - center.x).abs() <= 7.0 && (p.y - center.y).abs() <= 44.0
            } else {
                (p.y - center.y).abs() <= 7.0 && (p.x - center.x).abs() <= 64.0
            }
        });
        let color = if hot {
            theme::ACCENT
        } else {
            theme::alpha(theme::DIM, 0.22)
        };
        let size = if vertical {
            egui::vec2(2.5, 28.0)
        } else {
            egui::vec2(36.0, 2.5)
        };
        painter.rect_filled(Rect::from_center_size(center, size), 1.5, color);
    };
    if let Some(browser) = rects[0] {
        pill(egui::pos2(browser.right() - 1.0, browser.center().y), true);
    }
    if let Some(detail) = rects[1] {
        pill(egui::pos2(detail.center().x, detail.top() + 1.0), false);
    }
    if let Some(monitor) = rects[2] {
        pill(egui::pos2(monitor.left() + 1.0, monitor.center().y), true);
    }
}

/// What is being dragged, next to the pointer.
fn drag_label(ui: &mut egui::Ui) {
    let ctx = ui.ctx();
    let Some(payload) = egui::DragAndDrop::payload::<DragPayload>(ctx) else {
        return;
    };
    let Some(pointer) = ctx.pointer_latest_pos() else {
        return;
    };
    let label = match payload.as_ref() {
        DragPayload::Source(_, name) => name.clone(),
        DragPayload::Cell { layer, scene } => format!("slot {}.{}", layer + 1, scene + 1),
        DragPayload::Effect(kind) => format!("+ {}", widgets::fx_name(*kind)),
    };
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::unique("drag_label"),
    ));
    let galley = painter.layout_no_wrap(label, theme::body(), theme::ON_ACCENT);
    let rect = Rect::from_min_size(
        pointer + egui::vec2(12.0, 8.0),
        galley.size() + egui::vec2(theme::GAP * 4.0, theme::GAP * 2.0),
    );
    painter.rect_filled(rect, theme::RADIUS, theme::ACCENT);
    painter.galley(
        rect.min + egui::vec2(theme::GAP * 2.0, theme::GAP),
        galley,
        theme::ON_ACCENT,
    );
}

/// The shortcuts, in the order a show is built: views, building, rehearsing, the stage.
pub const SHORTCUTS: [(&str, &[(&str, &str)]); 4] = [
    (
        "Views",
        &[
            ("Tab", "Session / Arrangement"),
            ("Shift+Tab or Ctrl+Alt+L", "detail view"),
            ("B or Ctrl+Alt+B", "browser"),
            ("P", "pause / resume internal output monitor"),
            ("Ctrl+,", "open Settings (Audio, MIDI, Recording, GPU)"),
            ("?", "Info View: what the thing under the pointer does"),
            ("F1", "this overlay"),
        ],
    ),
    (
        "Building",
        &[
            ("drag from the browser", "make a clip in a slot or on a lane"),
            ("click", "select a clip, edit it in the detail view"),
            ("drag a block", "move it (snaps to bars, Alt: free)"),
            ("drag a block's edge", "make it longer or shorter"),
            ("double-click a lane", "new block there"),
            ("double-click the ruler", "song marker"),
            ("Ctrl+C / Ctrl+V", "copy / paste selected clip (Session)"),
            ("arrow keys", "move the selection in the Session"),
            ("Ctrl+D", "duplicate the clip or the block"),
            ("Ctrl+T / Ctrl+I", "new layer / new scene"),
            ("Delete", "remove the block / clear the slot"),
            ("Ctrl+Z / Ctrl+Y", "undo / redo"),
            ("Ctrl+F", "search the browser's visuals & FX"),
            ("Ctrl+S / Ctrl+Shift+S", "save / Save As show"),
            ("Ctrl+N / Ctrl+O", "new / open show"),
            ("Ctrl++ / Ctrl+- / Ctrl+0", "zoom UI text scale"),
        ],
    ),
    (
        "Rehearsing",
        &[
            ("1 - 9", "launch a scene"),
            ("0", "stop every layer (press twice within 2s)"),
            ("Enter", "launch the selected slot"),
            ("Space", "play / pause loaded song"),
            ("M", "what drives the stage: Arrangement, Manual, Autopilot"),
            ("View > Back to Arrangement", "give Session overrides back"),
            ("L", "lock automation (manual launches still work)"),
            ("T", "tap tempo (double-click BPM for Auto)"),
            ("Ctrl+M", "MIDI Learn mode (click control, move MIDI)"),
            ("F", "Arrangement follows the playhead"),
            ("Ctrl+wheel / wheel", "zoom / scroll the Arrangement"),
        ],
    ),
    (
        "Output & Master",
        &[
            ("Ctrl+Shift+L", "lock the controls for the show (MIDI, Shift+B and Shift+H still work)"),
            ("Shift+B", "instant master blackout (also on the stage)"),
            ("Shift+H", "freeze / hold current visual frame (also on the stage)"),
            ("Datamosh FX toggle", "disable Datamosh globally (Master tab or Edit menu)"),
            ("F11 / Alt+Enter", "toggle fullscreen stage output"),
            ("Esc twice (on stage)", "detach stage back to Internal Monitor Only"),
            ("close this window", "quit ilanaVisual"),
        ],
    ),
];

/// One line of the help overlay: the keys in their own column, what they do wrapped beside them,
/// so a long description grows its row and never the window.
fn shortcut_row(ui: &mut egui::Ui, keys: &str, what: &str) {
    let width = ui.available_width();
    let key_w = 164.0_f32.min(width * 0.5);
    let layout = |text: &str, color, wrap: f32| {
        ui.painter().layout(text.to_string(), theme::body(), color, wrap)
    };
    let keys = layout(keys, theme::TEXT, key_w - 8.0);
    let what = layout(what, theme::DIM, (width - key_w).max(40.0));
    let height = keys.size().y.max(what.size().y) + 4.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let top = rect.top() + 2.0;
    ui.painter().galley(egui::pos2(rect.left(), top), keys, theme::TEXT);
    ui.painter().galley(egui::pos2(rect.left() + key_w, top), what, theme::DIM);
}

/// The `?` / `F1` overlay: searchable shortcuts modal on top of everything, closed by `Esc` or Close.
fn help(ui: &mut egui::Ui, state: &mut EditorUi, out: &mut Vec<Command>) {
    let ctx = ui.ctx().clone();
    let screen = ctx.content_rect();
    draw_modal_backdrop(&ctx, "help_backdrop_area");

    let mut open = true;
    egui::Window::new("ilanaVisual — Keyboard Shortcuts")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .fixed_size(egui::vec2(
            (screen.width() - 64.0).clamp(240.0, 860.0),
            (screen.height() - 112.0).clamp(220.0, 560.0),
        ))
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(egui::Stroke::new(1.0, theme::ACCENT_DIM))
                .corner_radius(8.0)
                .inner_margin(16.0),
        )
        .show(&ctx, |ui| {
            ui.horizontal(|ui| {
                let clear_w = if state.help_filter.is_empty() { 0.0 } else { 64.0 };
                ui.add(
                    egui::TextEdit::singleline(&mut state.help_filter)
                        .hint_text("Search shortcuts (e.g. save, mosh, fullscreen, zoom)…")
                        .desired_width(ui.available_width() - clear_w),
                );
                if !state.help_filter.is_empty() && ui.button("Clear").clicked() {
                    state.help_filter.clear();
                }
            });
            ui.add_space(8.0);
            let q = state.help_filter.trim().to_lowercase();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let cols = if ui.available_width() >= 600.0 { 2 } else { 1 };
                    let draw_group = |ui: &mut egui::Ui, title: &str, rows: &[(&str, &str)]| {
                        let matching: Vec<_> = rows
                            .iter()
                            .filter(|(k, w)| {
                                q.is_empty()
                                    || k.to_lowercase().contains(&q)
                                    || w.to_lowercase().contains(&q)
                                    || title.to_lowercase().contains(&q)
                            })
                            .collect();
                        if matching.is_empty() {
                            return;
                        }
                        ui.label(
                            egui::RichText::new(title.to_uppercase())
                                .font(theme::small())
                                .strong()
                                .color(theme::ACCENT),
                        );
                        ui.add_space(3.0);
                        for (keys, what) in matching {
                            shortcut_row(ui, keys, what);
                        }
                        ui.add_space(10.0);
                    };
                    if cols == 2 {
                        ui.columns(2, |columns| {
                            draw_group(&mut columns[0], SHORTCUTS[0].0, SHORTCUTS[0].1);
                            draw_group(&mut columns[0], SHORTCUTS[1].0, SHORTCUTS[1].1);
                            draw_group(&mut columns[1], SHORTCUTS[2].0, SHORTCUTS[2].1);
                            draw_group(&mut columns[1], SHORTCUTS[3].0, SHORTCUTS[3].1);
                        });
                    } else {
                        for (title, rows) in SHORTCUTS {
                            draw_group(ui, title, rows);
                        }
                    }
                });
        });

    if !open {
        out.push(Command::SetHelp(false));
    }
}
