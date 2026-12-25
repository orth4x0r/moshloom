//! The window shell: two windows and one render thread.

mod persistence;
mod presence;
mod render_thread;
mod scene;
mod stage_keys;
mod test_card;

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use mosh_core::{ClipId, Project};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::monitor::MonitorHandle;
use winit::platform::windows::MonitorHandleExtWindows;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Fullscreen, Window, WindowId};

use crate::core::{default_project, window_title};
use crate::editor::model::{
    ClipSource, Command as EditorCommand, EditorError, EditorOutcome, NoteSeverity,
};
use crate::editor::ui::{BrowserTab, REFUSED, StageDisplay, StageInfo, UiAction};
use crate::editor::{EditorModel, EditorUi, EditorWindow};
use crate::monitor::{
    Area, Chrome, LayerMix, MonitorInfo, OutputMode, SavedLayout, SavedWindow, StageTarget,
    StageWindow, control_plan_standalone, follow_target, projector, recall, remember, setup_key,
    stage_strayed, stage_window_for_mode, usable,
};
use crate::preview::{PREVIEW_WIDTH, PREVIEW_WIDTH_COMPACT};
use crate::settings::{
    AppSettings, GpuChoice, PowerBudget, PowerProfile, is_integrated_gpu_name,
};
use crate::song::is_supported_audio;
use crate::win::WindowHandle;

use persistence::{read_layouts, read_recent, write_layouts, write_recent};
use presence::{Awake, KeepAwake, hides_cursor};
use render_thread::{Command, RenderHandle, RenderThread, UserEvent, render_main};
#[cfg(test)]
use scene::Scene;
use stage_keys::{StageKeyAction, StageKeys};

const MONITOR_CHECK: Duration = Duration::from_secs(2);
/// The render thread reports several times a second; after this long without a word the picture
/// is not moving any more.
const STALLED_AFTER: Duration = Duration::from_secs(4);
/// How soon the control window shows again when the window in front of it goes away.
const COVERED_CHECK: Duration = Duration::from_millis(200);
const POWER_CHECK: Duration = Duration::from_secs(10);
const SETTINGS_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);
const OFFSCREEN_SIZE: (u32, u32) = (1280, 720);
/// The window thread's state.
struct Shell {
    /// The editing model behind the control window: it owns the project the app runs.
    model: EditorModel,
    editor_ui: EditorUi,
    note: Option<String>,
    proxy: EventLoopProxy<UserEvent>,
    stage_window: Option<Window>,
    /// The control window and its OpenGL context.
    editor: Option<EditorWindow>,
    monitors: Vec<MonitorHandle>,
    monitor_list: Vec<MonitorInfo>,
    /// Resolume-style output routing: always starts [`OutputMode::Off`] (internal monitor only).
    output_mode: OutputMode,
    /// Deferred output-mode request from UI widgets, applied on `about_to_wait` with event loop.
    pending_output_mode: Option<OutputMode>,
    /// The display a fullscreen `output_mode` was chosen for, followed across monitor changes.
    stage_target: Option<StageTarget>,
    /// Last applied OS stage placement, so unchanged monitor polls do nothing.
    stage_applied: StageWindow,
    /// Modifiers and the pending `Esc` of the stage window.
    stage_keys: StageKeys,
    /// Last selected clip forwarded to the render thread (for MonitorSource::SelectedClip).
    last_selected: Option<ClipId>,
    render: Option<RenderHandle>,
    /// The frame rate cap (`--fps`, default 60).
    fps: u32,
    title: Option<String>,
    last_status_paint: Option<Instant>,
    /// When the render thread last reported.
    last_status: Option<Instant>,
    /// The render thread has gone quiet, and the control window says so.
    stalled: bool,
    next_monitor_check: Option<Instant>,
    /// Whether the render thread was last told to send preview frames.
    preview_sent: bool,
    /// Last preview readback width sent to the render thread.
    preview_width_sent: u32,
    chrome: Chrome,
    layouts: Vec<(String, SavedLayout)>,
    layout_dirty: bool,
    /// Full paths of registered custom `.wgsl` shaders so they persist inside `.ron` projects.
    custom_shader_paths: Vec<String>,
    /// Periodic crash-recovery autosave timer (`%APPDATA%\ilanaVisual\autosave.ron`).
    last_autosave: Instant,
    /// Set by `ConfirmQuitSave` / `ConfirmQuitDiscard` so `about_to_wait` exits cleanly.
    pending_exit: bool,
    /// When `Save & Quit` opens a Save As dialog, exit right after `PickedSaveProject` completes.
    pending_quit_after_save: bool,
    startup_songs: Vec<PathBuf>,
    started: bool,
    control_focused: bool,
    /// Other windows hide all of the control window: it paints nothing and asks for no preview.
    control_covered: bool,
    next_covered_check: Instant,
    on_battery: bool,
    battery_percent: Option<u8>,
    integrated_gpu: bool,
    last_power_check: Instant,
    power_budget: PowerBudget,
    /// True once initial startup power-budget sync has completed (gates Auto switch toast).
    power_synced: bool,
    /// Latest mix revision acknowledged from `UserEvent::SyncMix` (sent as `base_rev` on UI mix edits).
    mix_rev: u64,
    /// Trailing-edge debounce timestamp for persisting `settings.txt` after UI slider/toggle changes.
    settings_dirty_at: Option<Instant>,
    keep_awake: KeepAwake,
    /// The stage last asked winit to hide the cursor.
    cursor_hidden: bool,
}

impl Shell {
    #[allow(clippy::too_many_arguments)]
    fn new(
        project: Project,
        path: Option<String>,
        named: bool,
        note: Option<String>,
        proxy: EventLoopProxy<UserEvent>,
        fps: u32,
        gpu_override: Option<GpuChoice>,
        startup_songs: Vec<PathBuf>,
    ) -> Shell {
        let mut settings = AppSettings::load();
        if let Some(gpu) = gpu_override {
            settings.gpu_choice = gpu;
        }
        let ps = crate::win::power_status();
        let on_battery = ps.on_battery || ps.battery_saver;
        let power_budget = settings.power_profile.resolve(on_battery, false, fps);
        let custom_shader_paths = project.custom_shaders.clone();
        let layer_mix = LayerMix::from_saved(&project.layer_mix, project.session.layers.len());
        // A show nobody asked for by name may be older than the autosave: offer both.
        let resumed = path.is_some() && !named;
        let autosave_available = (path.is_none() || resumed)
            && crate::settings::autosave_path().is_some_and(|p| p.is_file());
        let mut editor_ui = EditorUi {
            recent: read_recent(),
            layer_mix,
            settings: settings.clone(),
            render_devices: mosh_capture::list_render_devices(),
            input_devices: mosh_capture::list_input_devices(),
            midi_ports: mosh_midi::port_names().unwrap_or_default(),
            tap_status: crate::settings::tap_plugin_status(),
            on_battery,
            battery_percent: ps.percent,
            active_power_label: power_budget.active_label,
            cli_fps: fps,
            autosave_available,
            // Started for the venue: what is wrong, if anything, is the first thing to see.
            perform_mode: settings.resume_show,
            ..EditorUi::default()
        };
        editor_ui.song.volume = settings.song_volume;
        editor_ui.master.mosh_disabled = settings.mosh_disabled;
        if let Some(path) = path.as_deref() {
            editor_ui.project_path = path.to_string();
            editor_ui.note_recent(path);
            write_recent(&editor_ui.recent);
        } else {
            editor_ui.show_quickstart = true;
        }
        if !startup_songs.is_empty() {
            editor_ui.browser_tab = BrowserTab::Songs;
        }
        let mut model = EditorModel::new(project).with_path(path);
        if let Some(note) = note.as_deref() {
            model.note(note);
        } else if autosave_available {
            model.note("autosave snapshot found — open Show tab to recover or dismiss");
        }
        Shell {
            model,
            editor_ui,
            note,
            proxy,
            stage_window: None,
            editor: None,
            monitors: Vec::new(),
            monitor_list: Vec::new(),
            output_mode: OutputMode::Off,
            pending_output_mode: None,
            stage_target: None,
            stage_applied: StageWindow::Hidden,
            stage_keys: StageKeys::default(),
            last_selected: None,
            render: None,
            fps,
            title: None,
            last_status_paint: None,
            last_status: None,
            stalled: false,
            next_monitor_check: None,
            preview_sent: false,
            preview_width_sent: PREVIEW_WIDTH_COMPACT,
            chrome: Chrome::estimate(1.0),
            layouts: read_layouts(),
            layout_dirty: false,
            custom_shader_paths,
            last_autosave: Instant::now(),
            pending_exit: false,
            pending_quit_after_save: false,
            startup_songs,
            started: false,
            control_focused: true,
            control_covered: false,
            next_covered_check: Instant::now(),
            on_battery,
            battery_percent: ps.percent,
            integrated_gpu: false,
            last_power_check: Instant::now(),
            power_budget,
            power_synced: false,
            mix_rev: 0,
            settings_dirty_at: None,
            keep_awake: KeepAwake::default(),
            cursor_hidden: false,
        }
    }

    fn saved_layout(&self) -> Option<SavedLayout> {
        recall(&self.layouts, &setup_key(&self.monitor_list))
    }

    fn planned(&self, monitor: u32, area: Area) -> Option<SavedWindow> {
        let info = self.monitor_list.iter().find(|info| info.index == monitor)?;
        let (width, height) = area.inner(self.chrome);
        Some(SavedWindow {
            x: info.x + area.x,
            y: info.y + area.y,
            width,
            height,
        })
    }

    /// Control window placement: saved position if still on screen, else full primary work area.
    fn control_place(&self) -> Option<SavedWindow> {
        let saved = self
            .saved_layout()
            .and_then(|layout| layout.control)
            .filter(|window| usable(*window, &self.monitor_list, self.chrome));
        saved.or_else(|| {
            let (monitor, area) = control_plan_standalone(&self.monitor_list)?;
            self.planned(monitor, area)
        })
    }

    fn stage_place(&self, monitor: u32, area: Area) -> Option<SavedWindow> {
        let saved = self
            .saved_layout()
            .and_then(|layout| layout.stage)
            .filter(|window| usable(*window, &self.monitor_list, self.chrome));
        saved.or_else(|| self.planned(monitor, area))
    }

    fn save_layout(&mut self) {
        if !std::mem::take(&mut self.layout_dirty) {
            return;
        }
        let mut layout = self.saved_layout().unwrap_or_default();
        if let Some(place) = self.editor.as_ref().and_then(EditorWindow::placement) {
            layout.control = Some(place);
        }
        if let Some(panels) = self.editor_ui.saved_panels {
            layout.panels = Some(panels);
        }
        let windowed = matches!(self.stage_applied, StageWindow::Windowed { .. });
        if windowed
            && let Some(window) = self.stage_window.as_ref()
            && !window.is_minimized().unwrap_or(false)
            && window.fullscreen().is_none()
            && let Ok(position) = window.outer_position()
        {
            let size = window.inner_size();
            if size.width > 0 && size.height > 0 {
                layout.stage = Some(SavedWindow {
                    x: position.x,
                    y: position.y,
                    width: size.width,
                    height: size.height,
                });
            }
        }
        let key = setup_key(&self.monitor_list);
        if recall(&self.layouts, &key) != Some(layout) {
            remember(&mut self.layouts, &key, layout);
            write_layouts(&self.layouts);
        }
    }

    fn send(&self, command: Command) {
        if let Some(render) = self.render.as_ref() {
            let _ = render.tx.send(command);
        }
    }

    fn refresh_monitors(&mut self, event_loop: &ActiveEventLoop) {
        self.monitors.clear();
        self.monitor_list.clear();
        // A display unplugged since the enumeration has nothing to say and is left out. Only
        // `win::display` may ask: winit's own `name` and `size` panic on it.
        let present = event_loop
            .available_monitors()
            .filter_map(|monitor| Some((crate::win::display(monitor.hmonitor())?, monitor)));
        for (index, (display, monitor)) in present.enumerate() {
            let device_path = crate::win::monitor_device_path(&display.name);
            let (x, y, width, height) = display.work;
            let info = MonitorInfo::new(
                index as u32,
                display.name,
                display.primary,
                display.width,
                display.height,
            )
            .at(display.x, display.y)
            .with_device_path(device_path)
            .with_work(Area {
                x,
                y,
                width,
                height,
            });
            self.monitor_list.push(info);
            self.monitors.push(monitor);
        }
    }

    fn stage_displays(&self) -> Vec<StageDisplay> {
        self.monitor_list
            .iter()
            .map(|m| StageDisplay {
                index: m.index,
                name: m.name.clone(),
                width: m.width,
                height: m.height,
                primary: m.primary,
            })
            .collect()
    }

    fn control_scale(&self) -> f64 {
        let index = self
            .monitor_list
            .iter()
            .position(|info| info.primary)
            .unwrap_or(0);
        self.monitors
            .get(index)
            .map_or(1.0, MonitorHandle::scale_factor)
    }

    fn monitor(&self, index: u32) -> Option<MonitorHandle> {
        self.monitors.get(index as usize).cloned()
    }

    fn create_control_window(&mut self, event_loop: &ActiveEventLoop) {
        let title = window_title(self.model.path(), self.model.modified());
        let place = self.control_place();
        let remembered = self
            .saved_layout()
            .and_then(|layout| layout.control)
            .is_some_and(|window| Some(window) == place);
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            EditorWindow::new(event_loop, &title, place)
        }));
        match built {
            Ok(Ok(editor)) => {
                self.log(format!(
                    "control window: {}x{} on OpenGL, up to {} Hz, painted on change",
                    editor.window().inner_size().width,
                    editor.window().inner_size().height,
                    editor.refresh_hz(),
                ));
                let measured = editor.chrome();
                if measured != self.chrome && measured.height > 0 {
                    self.chrome = measured;
                    if !remembered && let Some(place) = self.control_place() {
                        editor.place(place);
                    }
                }
                self.title = Some(title);
                self.editor = Some(editor);
            }
            Ok(Err(error)) => self.log(format!("control window could not be created: {error}")),
            Err(_) => self.log(
                "control window could not be created: the GL driver panicked building the context"
                    .to_string(),
            ),
        }
    }

    /// Paint the control window if it asked for a frame, and apply what the performer did.
    fn paint_editor(&mut self, now: Instant) {
        if self.control_covered || !self.editor.as_ref().is_some_and(|e| e.wants_paint(now)) {
            return;
        }
        let primary_idx = self
            .monitor_list
            .iter()
            .find(|m| m.primary)
            .map(|m| m.index)
            .unwrap_or(0);
        let shared = match self.output_mode {
            OutputMode::Fullscreen { monitor_index } => monitor_index == primary_idx,
            OutputMode::Windowed { .. } => self.monitor_list.len() <= 1,
            OutputMode::Off | OutputMode::Waiting { .. } => false,
        };
        let displays = self.stage_displays();
        self.editor_ui.stage = StageInfo {
            output_mode: self.output_mode,
            displays,
            fullscreen: self.output_mode.is_fullscreen(),
            shared_monitor: shared,
            stalled: self.stalled,
        };
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let painted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let commands = editor.draw(&mut self.editor_ui, &self.model);
            (commands, editor.take_error())
        }));
        match painted {
            Ok((commands, error)) => {
                if let Some(error) = error {
                    self.log(error);
                }
                self.run_editor_commands(commands);
                self.run_ui_requests();
            }
            Err(_) => {
                self.editor = None;
                self.send(Command::SetPreview(false));
                self.log(
                    "control window failed while painting; the editor is gone, the show is not"
                        .to_string(),
                );
            }
        }
    }

    fn run_editor_commands(&mut self, commands: Vec<EditorCommand>) -> bool {
        let mut applied = false;
        let mut all_ok = true;
        let mut live_events = Vec::new();
        let mut mix_shifted = false;
        let mut pick_media_clip = None;
        let auto_path = crate::settings::autosave_path();
        for command in commands {
            let prompt_check = media_prompt_check(&command);
            let is_save = matches!(
                command,
                EditorCommand::Save | EditorCommand::SaveProject { .. }
            );
            let file = match &command {
                EditorCommand::OpenProject { path } | EditorCommand::SaveProject { path } => {
                    Some(path.clone())
                }
                EditorCommand::Save => self.model.path().map(str::to_string),
                _ => None,
            };
            let is_autosave_file = file
                .as_deref()
                .zip(auto_path.as_deref())
                .is_some_and(|(p, auto)| paths_match(Path::new(p), auto));
            applied = true;
            let Ok(outcome_res) = apply_with_mix_sync(
                &mut self.model,
                &mut self.editor_ui.layer_mix,
                &mut self.custom_shader_paths,
                command,
            ) else {
                all_ok = false;
                continue;
            };
            if let Some(check) = prompt_check
                && let Some(clip_id) = resolve_media_picker_target(check, &self.model)
            {
                pick_media_clip = Some(clip_id);
            }
            if outcome_res.mix_shifted {
                mix_shifted = true;
            }
            if outcome_res.reset_ui {
                self.editor_ui.project_path = "show.ron".to_string();
                self.editor_ui.selected_layer = 0;
            }
            if let Some(shader_paths) = outcome_res.opened_shaders {
                for sp in shader_paths {
                    let p = PathBuf::from(&sp);
                    if p.is_file() {
                        self.send(Command::LoadCustomShader(p));
                    }
                }
            }
            if is_save {
                if let Some(auto) = auto_path.as_deref() {
                    if should_remove_autosave(self.model.path().map(Path::new), auto) {
                        let _ = std::fs::remove_file(auto);
                        self.editor_ui.autosave_available = false;
                    }
                } else {
                    self.editor_ui.autosave_available = false;
                }
            }
            if let Some(mode) = outcome_res.outcome.set_mode {
                self.send(Command::SetMode(mode));
            }
            if let Some(event) = outcome_res.outcome.launch {
                self.send(Command::Control(event));
            }
            live_events.extend(outcome_res.outcome.live);
            if let Some(path) = file
                && !is_autosave_file
            {
                self.editor_ui.note_recent(&path);
                self.editor_ui.project_path = path;
                write_recent(&self.editor_ui.recent);
            }
        }
        if mix_shifted {
            self.send(Command::SetLayerMix {
                base_rev: self.mix_rev,
                mix: self.editor_ui.layer_mix,
            });
        }
        if let Some(clip_id) = pick_media_clip {
            self.editor_ui.actions.push(UiAction::PickVideoFile(clip_id));
        }
        if let Some(project) = self.model.handoff() {
            // `SetProject` updates the running show immediately in place, so sending redundant
            // `SetParam` control overrides alongside it would freeze beat pulse and audio mod.
            self.send(Command::SetProject(project));
        } else {
            for event in live_events {
                self.send(Command::Control(event));
            }
        }
        if applied {
            self.update_title();
            if let Some(editor) = self.editor.as_mut() {
                editor.request_paint(Instant::now());
            }
        }
        all_ok
    }

    fn run_ui_requests(&mut self) {
        let mut changed_output = false;
        let mut reset_panels = false;
        for action in std::mem::take(&mut self.editor_ui.actions) {
            match action {
                UiAction::SetOutputMode(mode) => {
                    self.pending_output_mode = Some(mode);
                    changed_output = true;
                }
                UiAction::OpenProjector => {
                    let remembered = self.editor_ui.settings.stage_display.as_ref();
                    match projector(&self.monitor_list, remembered) {
                        Some(monitor_index) => {
                            self.pending_output_mode =
                                Some(OutputMode::Fullscreen { monitor_index });
                        }
                        None => self.wait_for_projector(),
                    }
                    changed_output = true;
                }
                UiAction::ToggleStageFullscreen => {
                    let next = self.next_toggled_output_mode();
                    self.pending_output_mode = Some(next);
                    changed_output = true;
                }
                UiAction::SetMasterMix(mix) => self.send(Command::SetMasterMix {
                    base_rev: self.mix_rev,
                    mix,
                }),
                UiAction::SetLayerMix(mix) => self.send(Command::SetLayerMix {
                    base_rev: self.mix_rev,
                    mix,
                }),
                UiAction::TapTempo => self.send(Command::TapTempo),
                UiAction::SetManualBpm(bpm) => self.send(Command::SetManualBpm(bpm)),
                UiAction::ArmMidiLearn(target) => self.send(Command::ArmMidiLearn(target)),
                UiAction::ToggleRecording => self.send(Command::ToggleRecording),
                UiAction::ToggleVirtualOut => self.send(Command::ToggleVirtualOut),
                UiAction::LoadCustomShader(path) => {
                    let s = path.to_string_lossy().to_string();
                    if !self.custom_shader_paths.iter().any(|p| p.eq_ignore_ascii_case(&s)) {
                        self.custom_shader_paths.push(s);
                    }
                    self.send(Command::LoadCustomShader(path));
                }
                UiAction::SongSetVolume(vol) => {
                    self.editor_ui.settings.song_volume = vol.clamp(0.0, 1.0);
                    self.settings_dirty_at = Some(Instant::now());
                    self.send(Command::SongSetVolume(vol));
                }
                UiAction::NudgeBpmFactor(factor) => self.send(Command::NudgeBpmFactor(factor)),
                UiAction::ScrubArrangement(ppq) => self.send(Command::ScrubArrangement(ppq)),
                UiAction::UpdateSettings(next) => {
                    let power_or_gpu_changed =
                        self.editor_ui.settings.power_profile != next.power_profile
                            || self.editor_ui.settings.gpu_choice != next.gpu_choice;
                    self.editor_ui.master.mosh_disabled = next.mosh_disabled;
                    self.editor_ui.settings = next.clone();
                    self.settings_dirty_at = Some(Instant::now());
                    self.send(Command::SetMasterMix {
                        base_rev: self.mix_rev,
                        mix: self.editor_ui.master,
                    });
                    self.send(Command::UpdateSettings(next));
                    if power_or_gpu_changed {
                        self.sync_power_budget(false);
                    }
                }
                UiAction::RefreshDevices => {
                    self.editor_ui.render_devices = mosh_capture::list_render_devices();
                    self.editor_ui.input_devices = mosh_capture::list_input_devices();
                    self.editor_ui.midi_ports = mosh_midi::port_names().unwrap_or_default();
                    self.editor_ui.tap_status = crate::settings::tap_plugin_status();
                }
                UiAction::OpenRecordFolder => {
                    let dir = self
                        .editor_ui
                        .settings
                        .record_dir
                        .as_deref()
                        .map(PathBuf::from)
                        .unwrap_or_else(crate::settings::default_record_dir);
                    crate::win::open_folder_in_explorer(&dir);
                }
                UiAction::OpenLogFolder => {
                    if let Some(dir) = crate::log::folder() {
                        crate::win::open_folder_in_explorer(&dir);
                    }
                }
                UiAction::InstallTapPlugin => match crate::settings::install_tap_plugin() {
                    Ok(dest) => {
                        self.editor_ui.tap_status = crate::settings::tap_plugin_status();
                        self.model.note(format!(
                            "installed Ableton Tap VST3 -> {} (rescan VST3 in Ableton Live)",
                            dest.display()
                        ));
                    }
                    Err(err) => {
                        self.model.note_with(
                            NoteSeverity::Error,
                            format!("could not install Ableton Tap VST3: {err}"),
                        );
                    }
                },
                UiAction::RecoverAutosave => {
                    if let Some(auto) = crate::settings::autosave_path()
                        && auto.is_file()
                    {
                        let s = auto.to_string_lossy().to_string();
                        if self.run_editor_commands(vec![EditorCommand::OpenProject { path: s }]) {
                            self.model.clear_path();
                            if paths_match(Path::new(&self.editor_ui.project_path), &auto) {
                                self.editor_ui.project_path = "show.ron".to_string();
                            }
                            self.editor_ui.autosave_available = false;
                            self.model
                                .note("recovered autosave snapshot — use Save As to pick a project file");
                            self.update_title();
                            if let Some(editor) = self.editor.as_mut() {
                                editor.request_paint(Instant::now());
                            }
                        }
                    }
                }
                UiAction::DismissAutosave => {
                    if let Some(auto) = crate::settings::autosave_path() {
                        let _ = std::fs::remove_file(auto);
                    }
                    self.editor_ui.autosave_available = false;
                }
                UiAction::ConfirmQuitSave => {
                    if self.model.path().is_some() {
                        if self.run_editor_commands(vec![EditorCommand::Save]) {
                            self.pending_exit = true;
                        }
                    } else {
                        self.pending_quit_after_save = true;
                        let proxy = self.proxy.clone();
                        let default_name = self.editor_ui.project_path.clone();
                        if std::thread::Builder::new()
                            .name("mosh-project-save-quit".into())
                            .spawn(move || {
                                let picked = crate::win::save_project_file_dialog(&default_name);
                                let _ = proxy.send_event(UserEvent::PickedSaveProject(picked));
                            })
                            .is_err()
                        {
                            self.pending_quit_after_save = false;
                        }
                    }
                }
                UiAction::ConfirmQuitDiscard => {
                    if let Some(auto) = crate::settings::autosave_path() {
                        let _ = std::fs::remove_file(auto);
                    }
                    self.pending_exit = true;
                }
                UiAction::PickSongFiles => {
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("mosh-song-picker".into())
                        .spawn(move || {
                            let paths = crate::win::open_audio_files_dialog();
                            if !paths.is_empty() {
                                let _ = proxy.send_event(UserEvent::PickedSongs(paths));
                            }
                        });
                }
                UiAction::PickAsdFile => {
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("mosh-asd-picker".into())
                        .spawn(move || {
                            if let Some(path) = crate::win::open_asd_file_dialog() {
                                let _ = proxy.send_event(UserEvent::PickedAsd(path));
                            }
                        });
                }
                UiAction::PickOpenProject => {
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("mosh-project-open".into())
                        .spawn(move || {
                            if let Some(path) = crate::win::open_project_file_dialog() {
                                let _ = proxy.send_event(UserEvent::PickedOpenProject(path));
                            }
                        });
                }
                UiAction::PickSaveProject => {
                    self.pending_quit_after_save = false;
                    let proxy = self.proxy.clone();
                    let default_name = self
                        .model
                        .path()
                        .unwrap_or(&self.editor_ui.project_path)
                        .to_string();
                    let _ = std::thread::Builder::new()
                        .name("mosh-project-save".into())
                        .spawn(move || {
                            let picked = crate::win::save_project_file_dialog(&default_name);
                            let _ = proxy.send_event(UserEvent::PickedSaveProject(picked));
                        });
                }
                UiAction::PickVideoFile(clip_id) => {
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("mosh-video-picker".into())
                        .spawn(move || {
                            if let Some(path) = crate::win::open_video_file_dialog() {
                                let _ = proxy.send_event(UserEvent::PickedVideoFile(clip_id, path));
                            }
                        });
                }
                UiAction::ResetPanelLayout => {
                    reset_panels = true;
                    self.editor_ui.saved_panels = None;
                    self.editor_ui.preview_expanded = false;
                    self.layout_dirty = true;
                    changed_output = true;
                }
                UiAction::SongTogglePlay => self.send(Command::SongTogglePlay),
                UiAction::SongNext => self.send(Command::SongNext),
                UiAction::SongSeek(s) => self.send(Command::SongSeek(s)),
                UiAction::SongPlayQueued(i) => self.send(Command::SongPlayQueued(i)),
                UiAction::SongRemoveQueued(i) => self.send(Command::SongRemoveQueued(i)),
                UiAction::SongClearQueue => self.send(Command::SongClearQueue),
                UiAction::SongEject => self.send(Command::SongEject),
            }
        }
        // Detect panel resize drags independently for each visible panel so sizes persist even
        // when one panel (such as the Monitor dock on narrow displays) is hidden. Never overwrite
        // the normal monitor width while the temporary `Big` expanded preview toggle is active.
        if !reset_panels {
            let next = crate::editor::ui::panels_to_remember(&self.editor_ui);
            if self.editor_ui.saved_panels != next {
                self.editor_ui.saved_panels = next;
                self.layout_dirty = true;
            }
        } else {
            self.save_layout();
        }
        let selected = self.model.selected();
        if selected != self.last_selected {
            self.last_selected = selected;
            self.send(Command::SetSelectedClip(selected));
        }
        for request in self.editor_ui.thumbs.take_requests() {
            self.send(Command::Thumb(request));
        }
        self.sync_preview();
        if changed_output
            && let Some(editor) = self.editor.as_mut()
        {
            editor.request_paint(Instant::now());
        }
    }

    fn next_toggled_output_mode(&self) -> OutputMode {
        let preferred_fullscreen = self
            .monitor_list
            .iter()
            .find(|m| !m.primary)
            .or_else(|| self.monitor_list.first())
            .map(|m| OutputMode::Fullscreen {
                monitor_index: m.index,
            });
        match self.output_mode {
            OutputMode::Off => {
                if let Some(second) = self.monitor_list.iter().find(|m| !m.primary) {
                    OutputMode::Fullscreen {
                        monitor_index: second.index,
                    }
                } else {
                    OutputMode::Windowed {
                        width: 1280,
                        height: 720,
                    }
                }
            }
            OutputMode::Windowed { .. } => preferred_fullscreen.unwrap_or(OutputMode::Off),
            OutputMode::Fullscreen { .. } | OutputMode::Waiting { .. } => OutputMode::Off,
        }
    }

    fn flush_settings_if_due(&mut self, now: Instant, force: bool) {
        let Some(dirty_at) = self.settings_dirty_at else {
            return;
        };
        if force || now.saturating_duration_since(dirty_at) >= SETTINGS_SAVE_DEBOUNCE {
            self.settings_dirty_at = None;
            self.editor_ui.settings.save();
        }
    }

    fn sync_power_budget(&mut self, notify_auto_switch: bool) {
        let ps = crate::win::power_status();
        let on_battery = ps.on_battery || ps.battery_saver;
        self.on_battery = on_battery;
        self.battery_percent = ps.percent;
        let prev_label = self.power_budget.active_label;
        let next = self.editor_ui.settings.power_profile.resolve(
            on_battery,
            self.integrated_gpu,
            self.fps,
        );
        let label_changed = prev_label != next.active_label;
        let ui_dirty = self.editor_ui.on_battery != on_battery
            || self.editor_ui.battery_percent != ps.percent
            || self.editor_ui.active_power_label != next.active_label;
        self.editor_ui.on_battery = on_battery;
        self.editor_ui.battery_percent = ps.percent;
        self.editor_ui.active_power_label = next.active_label;
        if next != self.power_budget {
            self.power_budget = next;
            if let Some(editor) = self.editor.as_mut() {
                editor.set_max_hz(next.ui_max_hz);
            }
            self.send(Command::SetPowerBudget(next));
        }
        if notify_auto_switch
            && self.power_synced
            && self.editor_ui.settings.power_profile == PowerProfile::Auto
            && label_changed
        {
            let fps_label = if next.stage_fps == 0 {
                "uncapped".to_string()
            } else {
                format!("{} fps", next.stage_fps)
            };
            self.model.note_with(
                NoteSeverity::Warn,
                format!(
                    "Power auto-switched to {} ({}, {:.2}x scale)",
                    next.active_label, fps_label, next.max_layer_scale
                ),
            );
        }
        self.power_synced = true;
        if (ui_dirty || label_changed) && let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    fn sync_preview(&mut self) {
        let visible = self
            .editor
            .as_ref()
            .is_some_and(|editor| !editor.is_hidden())
            && !self.control_covered;
        let wanted = visible && self.editor_ui.wants_preview();
        if wanted != self.preview_sent {
            self.preview_sent = wanted;
            self.send(Command::SetPreview(wanted));
        }
        let target_w = if self.editor_ui.preview_expanded
            || self.editor_ui.perform_mode
            || self.editor_ui.panel_rects[2].is_some_and(|r| r.width() > 400.0)
        {
            PREVIEW_WIDTH
        } else {
            PREVIEW_WIDTH_COMPACT
        };
        if target_w != self.preview_width_sent {
            self.preview_width_sent = target_w;
            self.send(Command::SetPreviewWidth(target_w));
        }
    }

    /// See whether Live, or anything else, hides the control window. During a set on one laptop it
    /// is behind Live for hours, and painting it is work nobody sees.
    fn check_covered(&mut self, now: Instant) {
        if now < self.next_covered_check {
            return;
        }
        self.next_covered_check = now + COVERED_CHECK;
        // The window with the keyboard is in front.
        let covered = !self.control_focused
            && self.editor.as_ref().is_some_and(|editor| {
                editor
                    .window()
                    .window_handle()
                    .ok()
                    .and_then(|handle| WindowHandle::from_raw(handle.as_raw()))
                    .is_some_and(|handle| crate::win::is_covered(handle.hwnd))
            });
        self.set_control_covered(covered);
    }

    fn set_control_covered(&mut self, covered: bool) {
        if self.control_covered == covered {
            return;
        }
        self.control_covered = covered;
        self.sync_preview();
        if !covered && let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    fn update_title(&mut self) {
        let title = window_title(self.model.path(), self.model.modified());
        if self.title.as_deref() == Some(title.as_str()) {
            return;
        }
        if let Some(editor) = self.editor.as_ref() {
            editor.window().set_title(&title);
        }
        self.title = Some(title);
    }

    /// Detach the secondary stage window and revert to `OutputMode::Off` without quitting.
    fn detach_stage_to_off(&mut self) {
        self.output_mode = OutputMode::Off;
        self.pending_output_mode = None;
        self.stage_target = None;
        self.stage_window = None;
        self.stage_applied = StageWindow::Hidden;
        self.stage_keys.reset();
        self.send(Command::DetachSurface);
        self.log("stage output off (internal monitor only)".to_string());
        if let Some(editor) = self.editor.as_mut() {
            editor.bring_to_front();
            editor.request_paint(Instant::now());
        }
    }

    /// Say in the control window why something the OS asked for did not happen.
    fn refuse_while_locked(&mut self, why: &str) {
        self.model.show_note(NoteSeverity::Warn, format!("{REFUSED} {why}"));
        if let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    /// Carry out a key pressed on the stage. Notes go to the control window, never the picture.
    fn run_stage_key(&mut self, action: StageKeyAction) {
        match action {
            StageKeyAction::None => return,
            StageKeyAction::ToggleFullscreen => {
                self.pending_output_mode = Some(self.next_toggled_output_mode());
                return;
            }
            StageKeyAction::ToggleBlackout | StageKeyAction::ToggleHold => {
                let master = &mut self.editor_ui.master;
                if action == StageKeyAction::ToggleBlackout {
                    master.blackout = !master.blackout;
                } else {
                    master.hold = !master.hold;
                }
                // The same revision check as `UiAction::SetMasterMix`: a newer MIDI change wins.
                self.send(Command::SetMasterMix {
                    base_rev: self.mix_rev,
                    mix: self.editor_ui.master,
                });
            }
            StageKeyAction::ConfirmDetach => self.model.note_with(
                NoteSeverity::Warn,
                "Esc on the stage: press it twice within 1.5 s to close the output",
            ),
            StageKeyAction::Detach => {
                self.model.note("stage output closed");
                self.detach_stage_to_off();
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    /// No projector is connected yet: the stage opens on the first display that is.
    fn wait_for_projector(&mut self) {
        if self.stage_window.is_some() || matches!(self.output_mode, OutputMode::Waiting { .. }) {
            return;
        }
        self.pending_output_mode = None;
        self.stage_target = Some(StageTarget::any_external());
        self.output_mode = OutputMode::Waiting { monitor_index: 1 };
        self.log("stage output: waiting for a projector to be connected".to_string());
    }

    /// Whether the render thread stopped reporting, checked once per tick.
    fn check_stalled(&mut self, now: Instant) {
        let stalled = self
            .last_status
            .is_some_and(|at| now.saturating_duration_since(at) >= STALLED_AFTER);
        if stalled != self.stalled {
            self.stalled = stalled;
            self.log(if stalled {
                "the render thread stopped reporting".to_string()
            } else {
                "the render thread reports again".to_string()
            });
            if let Some(editor) = self.editor.as_mut() {
                editor.request_paint(now);
            }
        }
    }

    /// Route the output where the performer asked; this ends any wait for a lost display.
    fn choose_output(&mut self, mode: OutputMode, event_loop: &ActiveEventLoop) {
        self.output_mode = mode;
        self.stage_target = StageTarget::of(mode, &self.monitor_list);
        // The list can be a whole check old, and the display gone or renumbered since.
        self.refresh_monitors(event_loop);
        self.remember_stage_display();
        self.sync_stage_window(event_loop);
    }

    /// Keep the stage's display for the next run. It is kept when the output is turned off: that is
    /// how a night ends, not a change of projector.
    fn remember_stage_display(&mut self) {
        if let Some(display) = self.stage_target.as_ref().and_then(StageTarget::to_remember)
            && self.editor_ui.settings.stage_display.as_ref() != Some(&display)
        {
            self.editor_ui.settings.stage_display = Some(display);
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    /// Follow the chosen display through a monitor change: wait for it, return to it, or take its
    /// new index.
    fn follow_stage_display(&mut self) {
        let before = self.output_mode;
        self.output_mode = follow_target(before, self.stage_target.as_ref(), &self.monitor_list);
        let (severity, note) = match (before, self.output_mode) {
            (OutputMode::Fullscreen { .. }, OutputMode::Waiting { monitor_index }) => (
                NoteSeverity::Warn,
                format!(
                    "Display {} was lost: the output returns to it when it is reconnected",
                    monitor_index + 1
                ),
            ),
            (OutputMode::Waiting { .. }, OutputMode::Fullscreen { monitor_index }) => {
                // The projector that was waited for is this display from now on.
                if self.stage_target.as_ref().is_some_and(StageTarget::is_any) {
                    self.stage_target = StageTarget::of(self.output_mode, &self.monitor_list);
                    self.remember_stage_display();
                }
                // Never shown yet: the display remembered from the last run, just found.
                let first = self.stage_target.as_ref().is_some_and(|t| t.shown_at.is_none());
                let what = if first { "has the stage" } else { "is back" };
                (
                    NoteSeverity::Info,
                    format!("Display {} {what}", monitor_index + 1),
                )
            }
            _ => return,
        };
        self.log(note.clone());
        self.model.show_note(severity, note);
        if let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    /// Check a fullscreen stage against its display, now at index `monitor`: take the new index
    /// when the window is in place, close it (to be opened again) when the OS swept it away.
    fn check_stage_place(&mut self, monitor: u32) {
        let Some(window) = self.stage_window.as_ref() else {
            return;
        };
        let Some(info) = self.monitor_list.iter().find(|info| info.index == monitor) else {
            return;
        };
        let Some(target) = self.stage_target.as_mut() else {
            return;
        };
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let position = window.outer_position().unwrap_or_default();
        let size = window.outer_size();
        let area = Area {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        };
        let on_display = window.current_monitor().as_ref() == self.monitors.get(monitor as usize);
        let shown_at = match target.shown_at {
            Some(shown_at) => shown_at,
            // The performer chose the display the stage is already on, or should be on.
            None if self.stage_applied == (StageWindow::Fullscreen { monitor })
                || (on_display && self.stage_applied.is_fullscreen()) =>
            {
                info.screen()
            }
            None => return,
        };
        if stage_strayed(shown_at, info, on_display, area) {
            self.send(Command::DetachSurface);
            self.stage_keys.reset();
            self.stage_window = None;
            self.stage_applied = StageWindow::Hidden;
        } else {
            target.shown_at = Some(info.screen());
            self.stage_applied = StageWindow::Fullscreen { monitor };
        }
    }

    /// The display was unplugged while the stage was being put on it: wait for it as for any other
    /// lost display. The next monitor check finds out where it went.
    fn lose_stage_window(&mut self, monitor: u32) {
        self.send(Command::DetachSurface);
        self.stage_keys.reset();
        self.stage_window = None;
        self.stage_applied = StageWindow::Hidden;
        self.output_mode = OutputMode::Waiting {
            monitor_index: monitor,
        };
        self.log("the display went away while the stage was opening on it".to_string());
    }

    /// Synchronise the OS stage window with `self.output_mode` (hot-spawn, reconfigure, or drop).
    fn sync_stage_window(&mut self, event_loop: &ActiveEventLoop) {
        let was_waiting = matches!(self.output_mode, OutputMode::Waiting { .. });
        self.follow_stage_display();
        if self.monitor_list.is_empty() && self.output_mode != OutputMode::Off {
            // A display mode change in progress: leave the stage alone until the list is back.
            return;
        }
        let target = stage_window_for_mode(self.output_mode, &self.monitor_list, self.chrome);
        let waiting = matches!(self.output_mode, OutputMode::Waiting { .. });
        let front = crate::win::foreground_window();
        let stage_had_focus = self.stage_window.as_ref().is_some_and(Window::has_focus);
        if let StageWindow::Fullscreen { monitor } = target {
            self.check_stage_place(monitor);
        }
        if target == self.stage_applied && (target == StageWindow::Hidden) == self.stage_window.is_none()
        {
            return;
        }
        match target {
            StageWindow::Hidden => {
                self.stage_window = None;
                self.stage_applied = StageWindow::Hidden;
                self.stage_keys.reset();
                self.send(Command::DetachSurface);
                if !waiting {
                    self.log("stage output off (internal monitor only)".to_string());
                }
                if let Some(editor) = self.editor.as_ref()
                    && (!waiting || stage_had_focus)
                {
                    editor.bring_to_front();
                }
            }
            StageWindow::Fullscreen { monitor } => {
                let Some(handle) = self.monitor(monitor) else {
                    self.detach_stage_to_off();
                    return;
                };
                self.log(stage_label(target, &self.monitor_list));
                let screen = self
                    .monitor_list
                    .iter()
                    .find(|info| info.index == monitor)
                    .map(MonitorInfo::screen);
                let shown_before = self
                    .stage_target
                    .as_mut()
                    .and_then(|display| std::mem::replace(&mut display.shown_at, screen));
                // Not chosen just now: the stage returns by itself, and must not take the
                // keyboard from whatever has it.
                let returning = was_waiting || shown_before.is_some();
                if let Some(window) = self.stage_window.as_ref() {
                    window.set_visible(true);
                    window.set_decorations(false);
                    if !fill_display(window, handle) {
                        self.lose_stage_window(monitor);
                        return;
                    }
                    window.focus_window();
                    self.stage_applied = target;
                    self.send_replace_surface(Some(monitor));
                } else {
                    let mut attributes = Window::default_attributes()
                        .with_title("ilanaVisual - stage (Esc twice to detach)")
                        .with_visible(true)
                        .with_decorations(false);
                    // Made fullscreen once it exists: winit forces a window created fullscreen to
                    // the foreground, and cannot say that the display is gone.
                    if let Some(screen) = screen {
                        attributes = attributes
                            .with_active(!returning)
                            .with_position(PhysicalPosition::new(screen.x, screen.y))
                            .with_inner_size(PhysicalSize::new(screen.width, screen.height));
                    }
                    if let Some(icon) = crate::icon::window_icon() {
                        attributes = attributes.with_window_icon(Some(icon));
                    }
                    match event_loop.create_window(attributes) {
                        Ok(window) => {
                            if !fill_display(&window, handle) {
                                self.lose_stage_window(monitor);
                                return;
                            }
                            if returning {
                                if !stage_had_focus {
                                    crate::win::restore_foreground(front);
                                }
                            } else {
                                window.focus_window();
                            }
                            self.stage_window = Some(window);
                            self.stage_applied = target;
                            self.send_replace_surface(Some(monitor));
                        }
                        Err(error) => {
                            self.log(format!("stage window could not be created: {error}"));
                            if returning {
                                // The display may still be settling: the next check tries again.
                                self.output_mode = OutputMode::Waiting {
                                    monitor_index: monitor,
                                };
                                return;
                            }
                            self.detach_stage_to_off();
                        }
                    }
                }
            }
            StageWindow::Windowed { monitor, area } => {
                let place = self.stage_place(monitor, area);
                self.log(stage_label(target, &self.monitor_list));
                if let Some(window) = self.stage_window.as_ref() {
                    window.set_visible(true);
                    window.set_fullscreen(None);
                    window.set_decorations(true);
                    if let Some(place) = place {
                        window.set_outer_position(PhysicalPosition::new(place.x, place.y));
                        let _ =
                            window.request_inner_size(PhysicalSize::new(place.width, place.height));
                    }
                    self.stage_applied = target;
                    self.send_replace_surface(Some(monitor));
                } else {
                    let mut attributes = Window::default_attributes()
                        .with_title("ilanaVisual - stage (Esc twice to detach)")
                        .with_visible(true)
                        .with_decorations(true);
                    if let Some(icon) = crate::icon::window_icon() {
                        attributes = attributes.with_window_icon(Some(icon));
                    }
                    if let Some(place) = place {
                        attributes = attributes
                            .with_inner_size(PhysicalSize::new(place.width, place.height))
                            .with_position(PhysicalPosition::new(place.x, place.y));
                    }
                    match event_loop.create_window(attributes) {
                        Ok(window) => {
                            self.stage_window = Some(window);
                            self.stage_applied = target;
                            self.send_replace_surface(Some(monitor));
                            if let Some(editor) = self.editor.as_ref() {
                                editor.bring_to_front();
                            }
                        }
                        Err(error) => {
                            self.log(format!("stage window could not be created: {error}"));
                            self.detach_stage_to_off();
                        }
                    }
                }
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    /// Match the power request and the stage's cursor to the stage as it is now. Runs once per
    /// tick, so every path that opens, switches or drops the stage window is covered.
    fn sync_presence(&mut self) {
        let exporting = self.editor_ui.recording || self.editor_ui.virtual_out;
        self.request_awake(Awake::wanted(self.stage_window.is_some(), exporting));

        let hide = self.stage_window.is_some() && hides_cursor(self.stage_applied);
        if hide {
            // Repeated every tick: winit keeps one hidden flag for all windows, and the control
            // window's late "mouse left" message clears it after the stage has set it.
            if let Some(window) = self.stage_window.as_ref() {
                window.set_cursor_visible(false);
            }
        } else if self.cursor_hidden {
            // A stage dropped under the cursor leaves that flag set, so any live window clears it.
            let control = self.editor.as_ref().map(|editor| editor.window());
            if let Some(window) = self.stage_window.as_ref().or(control) {
                window.set_cursor_visible(true);
            }
        }
        self.cursor_hidden = hide;
    }

    fn request_awake(&mut self, wanted: Awake) {
        let Some(awake) = self.keep_awake.change(wanted) else {
            return;
        };
        let ok = crate::win::keep_awake(awake != Awake::Released, awake == Awake::Display);
        if !ok && !self.keep_awake.failure_logged {
            self.keep_awake.failure_logged = true;
            self.log("Windows refused the request to keep the display on".to_string());
        }
    }

    fn send_replace_surface(&mut self, monitor: Option<u32>) {
        let Some(window) = self.stage_window.as_ref() else {
            self.send(Command::DetachSurface);
            return;
        };
        let Ok(handle) = window.window_handle() else {
            self.send(Command::DetachSurface);
            return;
        };
        let Some(handle) = WindowHandle::from_raw(handle.as_raw()) else {
            self.log("the stage window is not a Win32 window".to_string());
            self.send(Command::DetachSurface);
            return;
        };
        let size = window.inner_size();
        self.send(Command::ReplaceSurface {
            handle,
            size: (size.width.max(1), size.height.max(1)),
            monitor,
        });
    }

    fn start_render(&mut self) {
        if self.render.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let project = self.model.project().clone();
        let proxy = self.proxy.clone();
        let fps = self.fps;
        let settings = self.editor_ui.settings.clone();
        match std::thread::Builder::new()
            .name("mosh-render".into())
            .spawn(move || {
                render_main(RenderThread::new(
                    project,
                    None,
                    OFFSCREEN_SIZE,
                    None,
                    rx,
                    proxy,
                    fps,
                    settings,
                ))
            }) {
            Ok(thread) => {
                self.render = Some(RenderHandle {
                    tx,
                    thread: Some(thread),
                })
            }
            Err(error) => self.log(format!("render thread could not start: {error}")),
        }
    }

    fn handle_dropped_file(&mut self, path: PathBuf) {
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("clip")
            .to_string();
        let path_str = path.to_string_lossy().to_string();
        match ext.as_str() {
            "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" => {
                self.editor_ui.browser_tab = BrowserTab::Songs;
                self.editor_ui.perform_mode = false;
                if !self.model.panels().browser {
                    self.run_editor_commands(vec![EditorCommand::SetBrowser(true)]);
                }
                self.send(Command::EnqueueSong {
                    path,
                    play_now: false,
                });
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            "mp4" | "mov" | "mkv" | "avi" | "webm" | "png" | "jpg" | "jpeg" | "webp" | "bmp"
            | "gif" | "tif" | "tiff" | "ico" => {
                self.run_editor_commands(vec![EditorCommand::ImportMedia {
                    visualizer: "overlay".to_string(),
                    name: stem,
                    video: Some(path_str),
                }]);
            }
            "wgsl" => {
                let clean = crate::shaders_watch::sanitize_name(&stem);
                if clean.is_empty() {
                    self.model.note_with(
                        NoteSeverity::Warn,
                        format!("invalid WGSL shader filename: {}", path.display()),
                    );
                    if let Some(editor) = self.editor.as_mut() {
                        editor.request_paint(Instant::now());
                    }
                    return;
                }
                let vis = format!("custom:{clean}");
                if !self
                    .custom_shader_paths
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&path_str))
                {
                    self.custom_shader_paths.push(path_str);
                }
                self.send(Command::LoadCustomShader(path));
                self.run_editor_commands(vec![EditorCommand::ImportMedia {
                    visualizer: vis,
                    name: stem,
                    video: None,
                }]);
            }
            "asd" => {
                self.import_asd_path(path);
            }
            "ron" => {
                self.run_editor_commands(vec![EditorCommand::OpenProject { path: path_str }]);
            }
            _ => {
                self.model.note_with(
                    NoteSeverity::Warn,
                    format!(
                        "unsupported drop file type: .{ext} (use mp3/wav/flac/ogg/m4a/aac · asd · mp4/mov/png/jpg/webp · wgsl · ron)"
                    ),
                );
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
        }
    }

    fn import_asd_path(&mut self, path: PathBuf) {
        self.editor_ui.browser_tab = BrowserTab::Songs;
        self.editor_ui.perform_mode = false;
        if !self.model.panels().browser {
            self.run_editor_commands(vec![EditorCommand::SetBrowser(true)]);
        }
        match mosh_als::read_asd(&path) {
            Ok(info) => {
                self.send(Command::LoadAsd {
                    audio: info.companion_audio.clone(),
                    info,
                    play_now: false,
                });
            }
            Err(err) => {
                self.model.note_with(
                    NoteSeverity::Error,
                    format!("could not read {}: {err}", path.display()),
                );
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    fn log(&self, text: String) {
        crate::log::line(text);
    }

    fn shutdown(&mut self) {
        self.request_awake(Awake::Released);
        self.flush_settings_if_due(Instant::now(), true);
        self.save_layout();
        self.send(Command::Quit);
        if let Some(mut render) = self.render.take()
            && let Some(thread) = render.thread.take()
        {
            let _ = thread.join();
        }
    }
}

struct AppliedCommand {
    outcome: EditorOutcome,
    mix_shifted: bool,
    reset_ui: bool,
    opened_shaders: Option<Vec<String>>,
}

/// Apply one `EditorCommand` while keeping `layer_mix` and `custom_shader_paths` synchronized
/// across `OpenProject`, `NewProject`, `AddLayer`, `RemoveLayer`, `Undo`, `Redo`, and `Save`.
fn apply_with_mix_sync(
    model: &mut EditorModel,
    layer_mix: &mut LayerMix,
    custom_shader_paths: &mut Vec<String>,
    command: EditorCommand,
) -> Result<AppliedCommand, EditorError> {
    let is_save = matches!(
        command,
        EditorCommand::Save | EditorCommand::SaveProject { .. }
    );
    let is_open = matches!(command, EditorCommand::OpenProject { .. });
    let is_new = matches!(command, EditorCommand::NewProject);
    let is_undo = matches!(command, EditorCommand::Undo);
    let is_redo = matches!(command, EditorCommand::Redo);
    let is_layer_struct = matches!(
        command,
        EditorCommand::AddLayer | EditorCommand::RemoveLayer(_)
    );
    let removed_layer = match &command {
        EditorCommand::RemoveLayer(layer) => Some(*layer),
        _ => None,
    };
    let before_layers = model.project().session.layers.len();
    if is_save || is_layer_struct || is_undo || is_redo {
        model.sync_project_metadata(
            custom_shader_paths.clone(),
            layer_mix.to_saved(before_layers),
        );
    }
    let outcome = model.apply(command)?;
    let mut mix_shifted = false;
    let mut reset_ui = false;
    let mut opened_shaders = None;
    if is_open {
        let proj = model.project();
        *layer_mix = LayerMix::from_saved(&proj.layer_mix, proj.session.layers.len());
        mix_shifted = true;
        let shader_paths = proj.custom_shaders.clone();
        *custom_shader_paths = shader_paths.clone();
        opened_shaders = Some(shader_paths);
    }
    if is_new {
        *layer_mix = LayerMix::default();
        mix_shifted = true;
        custom_shader_paths.clear();
        reset_ui = true;
    }
    if let Some(layer) = removed_layer {
        layer_mix.remove_layer(layer);
        mix_shifted = true;
    }
    if is_layer_struct {
        let after_layers = model.project().session.layers.len();
        model.sync_project_metadata(
            custom_shader_paths.clone(),
            layer_mix.to_saved(after_layers),
        );
    }
    if is_undo || is_redo {
        let after_layers = model.project().session.layers.len();
        if after_layers != before_layers {
            let proj = model.project();
            if proj.layer_mix.len() == after_layers.min(8) {
                *layer_mix = LayerMix::from_saved(&proj.layer_mix, after_layers);
                mix_shifted = true;
            }
        }
    }
    let before_clamp = *layer_mix;
    layer_mix.clamp_layers(model.project().session.layers.len());
    if *layer_mix != before_clamp {
        mix_shifted = true;
    }
    Ok(AppliedCommand {
        outcome,
        mix_shifted,
        reset_ui,
        opened_shaders,
    })
}

fn normalize_lexical(path: &Path) -> String {
    use std::path::Component;
    let mut parts: Vec<String> = Vec::new();
    let mut prefix_or_root = String::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                prefix_or_root.push_str(&p.as_os_str().to_string_lossy());
            }
            Component::RootDir => {
                prefix_or_root.push(std::path::MAIN_SEPARATOR);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = parts.pop();
            }
            Component::Normal(s) => {
                parts.push(s.to_string_lossy().into_owned());
            }
        }
    }
    let mut out = prefix_or_root;
    for (i, part) in parts.iter().enumerate() {
        if i > 0 && !out.ends_with(std::path::MAIN_SEPARATOR) {
            out.push(std::path::MAIN_SEPARATOR);
        }
        out.push_str(part);
    }
    out
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if let (Ok(ca), Ok(cb)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return ca == cb;
    }
    let na = normalize_lexical(a);
    let nb = normalize_lexical(b);
    #[cfg(windows)]
    {
        na.eq_ignore_ascii_case(&nb)
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

fn should_remove_autosave(saved_path: Option<&Path>, autosave: &Path) -> bool {
    saved_path.is_some_and(|saved| !paths_match(saved, autosave))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MediaPickerTarget {
    Selected,
    Clip(ClipId),
}

fn media_prompt_check(command: &EditorCommand) -> Option<MediaPickerTarget> {
    match command {
        EditorCommand::SetCell {
            source: ClipSource::Visualizer(visualizer),
            ..
        }
        | EditorCommand::AddSpan {
            source: ClipSource::Visualizer(visualizer),
            ..
        } if visualizer == "overlay" => Some(MediaPickerTarget::Selected),
        EditorCommand::SetVisualizer { clip, visualizer } if visualizer == "overlay" => {
            Some(MediaPickerTarget::Clip(*clip))
        }
        _ => None,
    }
}

fn resolve_media_picker_target(target: MediaPickerTarget, model: &EditorModel) -> Option<ClipId> {
    let clip_id = match target {
        MediaPickerTarget::Selected => model.selected()?,
        MediaPickerTarget::Clip(id) => id,
    };
    let clip = model.clip(clip_id)?;
    let empty_media = clip
        .video
        .as_deref()
        .is_none_or(|path| path.trim().is_empty());
    (clip.visualizer == "overlay" && empty_media).then_some(clip_id)
}

/// Where the stage is, for the log.
fn stage_label(stage: StageWindow, monitors: &[MonitorInfo]) -> String {
    let name_of = |index: u32| {
        monitors
            .iter()
            .find(|monitor| monitor.index == index)
            .map_or_else(|| "monitor".to_string(), |monitor| monitor.name.clone())
    };
    match stage {
        StageWindow::Fullscreen { monitor } => {
            format!("stage on {} (fullscreen; Esc twice detaches output)", name_of(monitor))
        }
        StageWindow::Windowed { monitor, area } => format!(
            "stage on {} (window {}x{}; F11 fullscreen, Esc twice detaches)",
            name_of(monitor),
            area.width,
            area.height
        ),
        StageWindow::Hidden => "stage output off (internal monitor only)".to_string(),
    }
}

/// Make `window` fill the display, or `false` when the display is gone.
///
/// winit panics when the display is unplugged while it works on this. A projector's cable must
/// never close the app, so that panic stops here; `winit` holds no lock when it happens.
fn fill_display(window: &Window, display: MonitorHandle) -> bool {
    crate::win::display(display.hmonitor()).is_some()
        && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            window.set_fullscreen(Some(Fullscreen::Borderless(Some(display))));
        }))
        .is_ok()
}

impl ApplicationHandler<UserEvent> for Shell {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.started {
            return;
        }
        self.started = true;
        if let Some(note) = self.note.clone() {
            self.log(note);
        }
        self.log(if self.fps == 0 {
            "stage frame rate: uncapped (FIFO, the panel's refresh)".to_string()
        } else {
            format!(
                "stage frame rate: at most {} fps (--fps, default {}), whatever the panel's refresh",
                self.fps,
                mosh_render::DEFAULT_MAX_FPS
            )
        });
        let settings = &self.editor_ui.settings;
        let remembered = settings.stage_display.clone().filter(|_| settings.resume_show);
        if let Some(display) = remembered {
            self.log(format!(
                "output mode: waiting for the last stage display ({})",
                display.name
            ));
            self.stage_target = Some(StageTarget::remembered(&display));
            self.output_mode = OutputMode::Waiting { monitor_index: 0 };
        } else {
            self.log("output mode: Off (Internal Monitor Only) — choose a display in the Output menu to open a stage".to_string());
        }
        self.refresh_monitors(event_loop);
        if let Some(panels) = self.saved_layout().and_then(|l| l.panels) {
            self.editor_ui.saved_panels = Some(crate::editor::ui::restored_panels(panels));
        }
        self.chrome = Chrome::estimate(self.control_scale());
        // The control window first: a remembered stage display is taken by the first monitor check.
        self.create_control_window(event_loop);
        if let Some(editor) = self.editor.as_mut() {
            editor.set_max_hz(self.power_budget.ui_max_hz);
        }
        self.start_render();
        self.sync_power_budget(false);
        for sp in &self.custom_shader_paths {
            let p = PathBuf::from(sp);
            if p.is_file() {
                self.send(Command::LoadCustomShader(p));
            }
        }
        for song in std::mem::take(&mut self.startup_songs) {
            self.send(Command::EnqueueSong {
                path: song,
                play_now: false,
            });
        }
        if let Some(editor) = self.editor.as_ref() {
            editor.bring_to_front();
        }
        let first_check = if self.output_mode == OutputMode::Off {
            Instant::now() + MONITOR_CHECK
        } else {
            Instant::now()
        };
        self.next_monitor_check = Some(first_check);
        event_loop.set_control_flow(ControlFlow::WaitUntil(first_check));
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let is_control = self
            .editor
            .as_ref()
            .map(|editor| editor.window().id())
            == Some(window_id);
        let is_stage = self.stage_window.as_ref().map(Window::id) == Some(window_id);

        if is_control
            && let Some(editor) = self.editor.as_mut()
        {
            editor.on_window_event(&event);
        }

        match event {
            WindowEvent::CloseRequested if self.editor_ui.controls_locked => {
                self.refuse_while_locked("unlock them before closing a window");
            }
            WindowEvent::CloseRequested => {
                if is_control {
                    if self.model.modified() && !self.pending_exit {
                        self.editor_ui.quit_confirm_open = true;
                        if let Some(editor) = self.editor.as_mut() {
                            editor.request_paint(Instant::now());
                        }
                    } else {
                        event_loop.exit();
                    }
                } else if is_stage {
                    // Closing the secondary stage window detaches output back to Off; never quits.
                    self.detach_stage_to_off();
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        physical_key,
                        state: ElementState::Pressed,
                        repeat,
                        ..
                    },
                // winit invents presses for keys already held when the stage gets the focus.
                is_synthetic: false,
                ..
            } if is_stage => {
                let action =
                    self.stage_keys
                        .press(&logical_key, physical_key, repeat, Instant::now());
                let action = if self.editor_ui.controls_locked {
                    action.while_locked()
                } else {
                    action
                };
                self.run_stage_key(action);
            }
            WindowEvent::ModifiersChanged(modifiers) if is_stage => {
                self.stage_keys.set_modifiers(modifiers.state());
            }
            WindowEvent::Focused(false) if is_stage => self.stage_keys.reset(),
            WindowEvent::Moved(_) => {
                if is_stage || is_control {
                    self.layout_dirty = true;
                }
                if is_stage && self.stage_applied.is_fullscreen() {
                    // The OS moves the stage off a lost display, onto the controls: look now.
                    self.next_monitor_check = None;
                }
            }
            WindowEvent::Resized(size) => {
                if is_stage || is_control {
                    self.layout_dirty = true;
                }
                if is_stage && size.width > 0 && size.height > 0 {
                    self.send(Command::Resize(size.width, size.height));
                }
                if is_control {
                    self.sync_preview();
                }
            }
            WindowEvent::Focused(focused) if is_control => {
                self.control_focused = focused;
                if focused {
                    self.set_control_covered(false);
                }
                self.sync_preview();
            }
            WindowEvent::HoveredFile(path) if is_control && !self.editor_ui.controls_locked => {
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file")
                    .to_string();
                self.editor_ui.hovered_file = Some(name);
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            WindowEvent::HoveredFileCancelled if is_control => {
                self.editor_ui.hovered_file = None;
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            WindowEvent::DroppedFile(path) if is_control => {
                self.editor_ui.hovered_file = None;
                if self.editor_ui.controls_locked {
                    self.refuse_while_locked("unlock them before adding files");
                } else {
                    self.handle_dropped_file(path);
                }
            }
            WindowEvent::Destroyed => {
                if is_stage && self.output_mode.is_fullscreen() {
                    // Not the performer (that is `CloseRequested`): the next monitor check opens
                    // the stage again, or waits for its display.
                    self.stage_keys.reset();
                    self.stage_window = None;
                    self.stage_applied = StageWindow::Hidden;
                    self.send(Command::DetachSurface);
                } else if is_stage {
                    self.detach_stage_to_off();
                } else if is_control {
                    self.editor = None;
                    self.send(Command::SetPreview(false));
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Status(status) => {
                self.last_status = Some(Instant::now());
                self.editor_ui.midi_sync = status.midi_sync;
                let changed = self.model.set_status(status);
                let visible = self
                    .editor
                    .as_ref()
                    .is_some_and(|editor| !editor.is_hidden())
                    && !self.control_covered;
                let min_interval = if !self.control_focused {
                    Duration::from_millis(400)
                } else {
                    Duration::from_millis(self.power_budget.status_interval_ms)
                };
                let now = Instant::now();
                let due_at = self.last_status_paint.map(|at| at + min_interval);
                let due = due_at.is_none_or(|at| now >= at);
                if changed
                    && visible
                    && let Some(editor) = self.editor.as_mut()
                {
                    if due {
                        editor.request_paint(now);
                        self.last_status_paint = Some(now);
                    } else if let Some(at) = due_at {
                        editor.request_paint_at(at);
                    }
                }
            }
            UserEvent::Preview(picture) => {
                if let Some(editor) = self.editor.as_mut() {
                    self.editor_ui.set_preview(editor.ctx(), picture);
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::Thumb { key, picture } => {
                if let Some(editor) = self.editor.as_mut() {
                    self.editor_ui.thumbs.deliver(editor.ctx(), key, picture);
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::ThumbRetry(key) => self.editor_ui.thumbs.retry(key),
            UserEvent::SurfaceLost => {
                self.refresh_monitors(event_loop);
                self.sync_stage_window(event_loop);
                if self.stage_window.is_some() {
                    self.send_replace_surface(self.stage_applied.monitor());
                }
            }
            // The render thread logged this one and the shader messages below when they happened.
            UserEvent::StatusNote(severity, text) => {
                self.model.show_note(severity, text);
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::MidiLearned(binding) => {
                // Keep `midi_learn_mode` active so binding multiple controls in a row works smoothly.
                self.editor_ui.midi_armed = None;
                self.run_editor_commands(vec![EditorCommand::SetMidiBinding(binding)]);
            }
            UserEvent::SyncMix {
                rev,
                master,
                layer_mix,
            } => {
                if rev >= self.mix_rev {
                    self.mix_rev = rev;
                    self.editor_ui.master = master;
                    self.editor_ui.layer_mix = layer_mix;
                    if let Some(editor) = self.editor.as_mut() {
                        editor.request_paint(Instant::now());
                    }
                }
            }
            UserEvent::SyncDefaultTransitionBeats(beats) => {
                if self.model.sync_default_transition_beats(beats)
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::SyncLiveParam {
                layer,
                index,
                value,
            } => {
                if self.model.sync_live_param(layer, index, value)
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::SyncLiveMasterEffect { kind, value } => {
                if self.model.sync_live_master_effect(kind, value)
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::SyncLiveOpacity { layer, value } => {
                if self.model.sync_live_opacity(layer, value)
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::StreamState {
                recording,
                elapsed_s,
                virtual_out,
                spout_active,
            } => {
                let changed = self.editor_ui.recording != recording
                    || self.editor_ui.virtual_out != virtual_out
                    || self.editor_ui.spout_active != spout_active
                    || (self.editor_ui.record_elapsed_s - elapsed_s).abs() >= 0.5;
                self.editor_ui.recording = recording;
                self.editor_ui.record_elapsed_s = elapsed_s;
                self.editor_ui.virtual_out = virtual_out;
                self.editor_ui.spout_active = spout_active;
                if changed
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::DeviceInfo {
                gpu_name,
                connected_midi,
            } => {
                let was_empty_gpu = self.editor_ui.gpu_name.is_empty();
                let gpu_changed = self.editor_ui.gpu_name != gpu_name;
                let changed = gpu_changed || self.editor_ui.connected_midi != connected_midi;
                self.editor_ui.gpu_name = gpu_name.clone();
                self.editor_ui.connected_midi = connected_midi;
                if gpu_changed {
                    self.integrated_gpu = is_integrated_gpu_name(&gpu_name);
                    self.sync_power_budget(!was_empty_gpu);
                }
                if changed
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::CustomShaderLoaded { name, ok, message } => {
                let severity = if ok {
                    NoteSeverity::Info
                } else {
                    NoteSeverity::Error
                };
                self.model.show_note(severity, message);
                if ok && !name.is_empty() && !self.editor_ui.custom_shaders.contains(&name) {
                    self.editor_ui.custom_shaders.push(name);
                }
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::SongState(next) => {
                self.editor_ui.song = next;
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::PickedSongs(paths) => {
                self.editor_ui.browser_tab = BrowserTab::Songs;
                self.editor_ui.perform_mode = false;
                if !self.model.panels().browser {
                    self.run_editor_commands(vec![EditorCommand::SetBrowser(true)]);
                }
                for path in paths {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_ascii_lowercase)
                        .unwrap_or_default();
                    match ext.as_str() {
                        "asd" => self.import_asd_path(path),
                        _ => self.send(Command::EnqueueSong {
                            path,
                            play_now: false,
                        }),
                    }
                }
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::PickedAsd(path) => self.import_asd_path(path),
            UserEvent::PickedOpenProject(path) => {
                let s = path.to_string_lossy().to_string();
                self.editor_ui.project_path = s.clone();
                self.run_editor_commands(vec![EditorCommand::OpenProject { path: s }]);
            }
            UserEvent::PickedSaveProject(Some(path)) => {
                let s = path.to_string_lossy().to_string();
                let saved =
                    self.run_editor_commands(vec![EditorCommand::SaveProject { path: s.clone() }]);
                if saved {
                    self.editor_ui.project_path = s;
                }
                let quit_after = std::mem::take(&mut self.pending_quit_after_save);
                if quit_after && saved {
                    self.pending_exit = true;
                }
            }
            UserEvent::PickedSaveProject(None) => {
                self.pending_quit_after_save = false;
            }
            UserEvent::PickedVideoFile(clip, path) => {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let s = path.to_string_lossy().to_string();
                let mut cmds = vec![EditorCommand::SetVideo {
                    clip,
                    path: Some(s),
                }];
                if !stem.is_empty()
                    && self.model.clip(clip).is_some_and(|c| {
                        matches!(c.name.as_str(), "Video" | "Video / Image" | "overlay")
                    })
                {
                    cmds.push(EditorCommand::RenameClip { clip, name: stem });
                }
                self.run_editor_commands(cmds);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.pending_exit {
            event_loop.exit();
            return;
        }
        let now = Instant::now();
        self.flush_settings_if_due(now, false);
        self.check_stalled(now);
        if let Some(mode) = self.pending_output_mode.take() {
            self.choose_output(mode, event_loop);
        }
        if self.next_monitor_check.is_none_or(|at| now >= at) {
            self.next_monitor_check = Some(now + MONITOR_CHECK);
            self.refresh_monitors(event_loop);
            self.sync_stage_window(event_loop);
            self.sync_preview();
            self.save_layout();
            if now.saturating_duration_since(self.last_power_check) >= POWER_CHECK {
                self.last_power_check = now;
                self.sync_power_budget(true);
            }
            // Crash-recovery autosave every 30s whenever the project has unsaved edits.
            if self.model.modified() && self.last_autosave.elapsed() >= Duration::from_secs(30) {
                self.last_autosave = now;
                if let Some(auto) = crate::settings::autosave_path() {
                    if let Some(dir) = auto.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let mut snap = self.model.project().clone();
                    snap.custom_shaders = self.custom_shader_paths.clone();
                    snap.layer_mix = self
                        .editor_ui
                        .layer_mix
                        .to_saved(snap.session.layers.len());
                    let _ = mosh_show::io::save(&snap, &auto);
                }
            }
        }
        self.check_covered(now);
        self.paint_editor(now);
        if self.pending_exit {
            event_loop.exit();
            return;
        }
        // Apply any output mode requested during this paint immediately on the same tick.
        if let Some(mode) = self.pending_output_mode.take() {
            self.choose_output(mode, event_loop);
        }
        self.sync_presence();
        let mut next = self.next_monitor_check.unwrap_or(now + MONITOR_CHECK);
        if let Some(dirty_at) = self.settings_dirty_at {
            next = next.min(dirty_at + SETTINGS_SAVE_DEBOUNCE);
        }
        if self.control_covered {
            next = next.min(self.next_covered_check);
        } else if let Some(editor) = self.editor.as_ref()
            && let Some(at) = editor.next_paint_at()
        {
            next = next.min(at);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

/// Run the app: the project (`.ron`), Ableton warp file (`.asd`), or song (`.mp3`/`.wav`) from
/// the first argument, or the default Autopilot show.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, fps) = parse_args(&args);
    let gpu_override = parse_gpu_arg(&args);
    let mut startup_songs = Vec::new();
    let named = path.is_some();
    let path = path.or_else(last_show);
    let (project, path, note) = match path {
        None => (default_project(), None, None),
        Some(path) => {
            let p = PathBuf::from(&path);
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            if is_supported_audio(&p) {
                startup_songs.push(p);
                (default_project(), None, None)
            } else {
                match ext.as_str() {
                    "asd" => match mosh_als::read_asd(&p) {
                        Ok(info) => {
                            if let Some(audio) = info.companion_audio {
                                let title = crate::song::display_name(&audio);
                                startup_songs.push(audio);
                                let note = info
                                    .bpm
                                    .map(|b| {
                                        format!("loaded {title} with .asd warp grid ({b:.1} BPM)")
                                    })
                                    .unwrap_or_else(|| {
                                        format!("loaded {title} via .asd companion audio")
                                    });
                                (default_project(), None, Some(note))
                            } else {
                                let note = info
                                    .bpm
                                    .map(|b| {
                                        format!(
                                            "read .asd tempo {b:.1} BPM (no companion audio found)"
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        format!("no companion audio found for {path}")
                                    });
                                (default_project(), None, Some(note))
                            }
                        }
                        Err(error) => (
                            default_project(),
                            None,
                            Some(format!("Ableton .asd {path} could not be read ({error})")),
                        ),
                    },
                    _ => match mosh_show::io::load(&path) {
                        Ok(mut project) => {
                            if let Some(dir) = p.parent() {
                                project.resolve_relative_media(dir);
                            }
                            // The recent list outlives this folder: keep where the show really is.
                            let full = std::path::absolute(&p)
                                .map_or(path, |full| full.to_string_lossy().into_owned());
                            (project, Some(full), None)
                        }
                        Err(error) => (
                            default_project(),
                            None,
                            Some(format!(
                                "project {path} could not be read ({error}); running the default show"
                            )),
                        ),
                    },
                }
            }
        }
    };

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let mut shell = Shell::new(
        project,
        path,
        named,
        note,
        proxy,
        fps,
        gpu_override,
        startup_songs,
    );
    event_loop.run_app(&mut shell)?;
    shell.shutdown();
    Ok(())
}

/// The show to start with when the command line names none: the last one opened or saved, if the
/// performer asked for that and it is still there.
fn last_show() -> Option<String> {
    if !AppSettings::load().resume_show {
        return None;
    }
    let last = read_recent().into_iter().next()?;
    Path::new(&last).is_file().then_some(last)
}

/// The command line: `ilanaVisual [project.ron] [--fps <n>] [--gpu auto|discrete|integrated]`.
pub fn parse_args(args: &[String]) -> (Option<String>, u32) {
    let mut path = None;
    let mut fps = mosh_render::DEFAULT_MAX_FPS;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--fps" => {
                if let Some(value) = args.get(index + 1).and_then(|value| value.parse().ok()) {
                    fps = value;
                }
                index += 2;
            }
            "--gpu" => {
                index += 2;
            }
            other => {
                if path.is_none() {
                    path = Some(other.to_string());
                }
                index += 1;
            }
        }
    }
    (path, fps)
}

/// Parse optional `--gpu auto|discrete|integrated` flag from CLI arguments.
pub fn parse_gpu_arg(args: &[String]) -> Option<GpuChoice> {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "--gpu"
            && let Some(val) = args.get(index + 1)
        {
            return Some(GpuChoice::parse(val));
        }
        index += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{parse_args, Scene};
    use mosh_core::{
        AnalysisFrame, BlendMode, ClipParams, EffectKind, EffectSlot, Layer, LayerState,
    };
    use mosh_render::FrameRecorder;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn the_frame_cap_is_a_setting_that_defaults_to_sixty() {
        assert_eq!(parse_args(&args(&[])), (None, 60));
        assert_eq!(parse_args(&args(&["show.ron"])), (Some("show.ron".into()), 60));
        assert_eq!(
            parse_args(&args(&["show.ron", "--fps", "30"])),
            (Some("show.ron".into()), 30)
        );
        assert_eq!(
            parse_args(&args(&["--fps", "120", "show.ron"])),
            (Some("show.ron".into()), 120)
        );
        // 0 is the uncapped setting, and a missing or unreadable value leaves the default.
        assert_eq!(parse_args(&args(&["--fps", "0"])), (None, 0));
        assert_eq!(parse_args(&args(&["--fps"])), (None, 60));
        assert_eq!(parse_args(&args(&["--fps", "fast"])), (None, 60));
    }

    /// A rebuilt layer slot holds black targets, so the mosh buffer that lived in the old ones is
    /// gone. Without forgetting it, the next P-frame carries black over the whole layer - the
    /// resize bug: dragging the stage window made a mosh layer go black and stay black.
    ///
    /// Offscreen: `Scene::new` builds a device and the visuals with no window, and the check is
    /// the layer's own picture, read back after a frame.
    #[test]
    fn rebuilding_the_slots_forgets_the_mosh_buffer() {
        fn mean_abs_difference(a: &[u8], b: &[u8]) -> f32 {
            let sum: u64 = a
                .iter()
                .zip(b.iter())
                .map(|(x, y)| u64::from(x.abs_diff(*y)))
                .sum();
            if a.is_empty() {
                0.0
            } else {
                sum as f32 / a.len() as f32
            }
        }

        let layers = [Layer::default()];
        let mut scene = Scene::new((256, 144), &layers).expect("scene");
        let state = LayerState {
            layer: 0,
            clip: Some(1),
            visualizer: Some("tunnel".to_string()),
            // p[0] is the scene's clock rate (engine.c's `speed`): at 0 the tunnel stands still,
            // and a still picture has a zero residual and zero vectors.
            params: ClipParams {
                p: [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                ..ClipParams::default()
            },
            effects: vec![EffectSlot {
                kind: EffectKind::Mosh,
                amount: 0.8,
                param: 0.0,
            }],
            transition: None,
            blend: BlendMode::Normal,
            opacity: 1.0,
            seed: 0,
        };
        let frame = AnalysisFrame::default();
        let draw = |scene: &mut Scene, t: f32| -> f32 {
            // Field-by-field, so the device and the layer's slot are not borrowed through `self`.
            let gpu = scene.gpu.as_ref().expect("device");
            let visuals = scene.visuals.as_mut().expect("visuals");
            let mut recorder = FrameRecorder::new(gpu);
            visuals
                .draw_layer(&mut recorder, &mut scene.slots[0], &state, &frame, t)
                .expect("draw layer");
            gpu.wait_frame(recorder.submit());
            let slot = &scene.slots[0];
            mean_abs_difference(&gpu.read_back(slot.output()), &gpu.read_back(&slot.scene))
        };

        // The scene animates with `t`, so a carried buffer differs from this frame's scene.
        let mut carried = 0.0;
        for step in 0..6 {
            carried = draw(&mut scene, step as f32 * 0.2);
        }
        scene.rebuild_slots(&layers);
        let rebuilt = draw(&mut scene, 1.2);
        println!(
            "mosh 0.8, tunnel: carried {carried:.2}/255 from the scene, first frame after a slot \
             rebuild {rebuilt:.2}/255"
        );
        assert!(
            carried > 1.0,
            "the mosh did not carry anything ({carried:.2}/255)"
        );
        assert!(
            rebuilt < 0.01,
            "after rebuilding the slots the first mosh frame was not an I-frame \
             ({rebuilt:.2}/255 from the scene): the buffer that survived held black"
        );
    }

    /// Opening the stage on a display of another size used to compile every shader again while the
    /// picture stood still. The visuals now follow the size, and what is drawn after it is the
    /// same picture that visuals built for that size draw.
    #[test]
    fn a_new_stage_size_keeps_the_visuals_and_their_picture() {
        // Unoptimised, on Windows, this needs more than the 2 MB of a test's thread.
        std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(check_a_new_stage_size)
            .expect("thread")
            .join()
            .expect("the check passes");
    }

    fn check_a_new_stage_size() {
        let layers = [Layer::default()];
        let small = (256, 144);
        let large = (512, 288);
        // Not waited for: a resize has to be safe with this frame still on the GPU.
        let submit = |scene: &mut Scene, visualizer: &str, t: f32| {
            let state = LayerState {
                layer: 0,
                clip: Some(1),
                visualizer: Some(visualizer.to_string()),
                params: ClipParams::default(),
                effects: Vec::new(),
                transition: None,
                blend: BlendMode::Normal,
                opacity: 1.0,
                seed: 0,
            };
            let gpu = scene.gpu.as_ref().expect("device");
            let visuals = scene.visuals.as_mut().expect("visuals");
            let mut recorder = FrameRecorder::new(gpu);
            visuals
                .draw_layer(&mut recorder, &mut scene.slots[0], &state, &AnalysisFrame::default(), t)
                .expect("draw layer");
            recorder.submit();
        };
        let picture = |scene: &Scene| -> Vec<u8> {
            scene.gpu.as_ref().expect("device").read_back(scene.slots[0].output())
        };
        for visualizer in ["tunnel", "particles", "fluid"] {
            let mut fresh = Scene::new(large, &layers).expect("scene");
            submit(&mut fresh, visualizer, 0.5);
            let expected = picture(&fresh);

            let mut scene = Scene::new(small, &layers).expect("scene");
            let started = std::time::Instant::now();
            assert!(!scene.rescale(large, &layers).expect("rescale"), "nothing was rebuilt");
            println!("{visualizer}: rescale took {:.1} ms", started.elapsed().as_secs_f64() * 1e3);
            submit(&mut scene, visualizer, 0.5);
            assert!(picture(&scene) == expected, "{visualizer} differs after a resize");

            submit(&mut scene, visualizer, 1.0);
            scene.rescale(small, &layers).expect("rescale");
            submit(&mut scene, visualizer, 1.5);
            scene.rebuild_slots(&layers);
            submit(&mut scene, visualizer, 2.0);
            let messages = scene.gpu.as_ref().expect("device").validation_messages();
            assert!(messages.is_empty(), "{messages:?}");
        }
    }

    #[test]
    fn autosave_guard_refuses_deleting_saved_destination_and_recovery_clears_path() {
        use std::path::{Path, PathBuf};
        use super::should_remove_autosave;

        let dir = std::env::temp_dir().join(format!(
            "ilana_autosave_guard_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let auto = dir.join("autosave.ron");
        let show = dir.join("my_show.ron");
        let proj = crate::core::default_project();
        mosh_show::io::save(&proj, &auto).expect("write autosave");

        assert!(!should_remove_autosave(None, &auto));
        assert!(!should_remove_autosave(Some(&auto), &auto));
        let alt_auto = PathBuf::from(auto.to_string_lossy().replace('\\', "/").to_uppercase());
        assert!(!should_remove_autosave(Some(&alt_auto), &auto));
        assert!(should_remove_autosave(Some(&show), &auto));

        let mut model = super::EditorModel::new(crate::core::default_project());
        let mut mix = super::LayerMix::default();
        let mut shaders = Vec::new();
        super::apply_with_mix_sync(
            &mut model,
            &mut mix,
            &mut shaders,
            super::EditorCommand::OpenProject {
                path: auto.to_string_lossy().to_string(),
            },
        )
        .expect("open autosave");
        model.clear_path();
        assert_eq!(model.path(), None);
        assert!(model.modified());
        assert_eq!(
            model.apply(super::EditorCommand::Save),
            Err(super::EditorError::NoPath)
        );

        super::apply_with_mix_sync(
            &mut model,
            &mut mix,
            &mut shaders,
            super::EditorCommand::SaveProject {
                path: show.to_string_lossy().to_string(),
            },
        )
        .expect("save real project");
        assert!(should_remove_autosave(model.path().map(Path::new), &auto));
        std::fs::remove_file(&auto).expect("remove autosave");
        assert!(!auto.exists());
        assert!(show.is_file());

        let _ = std::fs::remove_file(&show);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn remove_layer_undo_and_redo_preserve_layer_mix_alignment() {
        use crate::monitor::CrossfaderBus;

        let mut model = super::EditorModel::new(crate::core::default_project());
        let mut mix = super::LayerMix::default();
        let mut shaders = vec!["custom.wgsl".to_string()];

        // Default project has 2 layers; add a 3rd so we can delete middle layer (index 1).
        super::apply_with_mix_sync(
            &mut model,
            &mut mix,
            &mut shaders,
            super::EditorCommand::AddLayer,
        )
        .expect("add layer 3");
        assert_eq!(model.project().session.layers.len(), 3);

        mix.bypass[2] = true;
        mix.bus[1] = CrossfaderBus::A;
        mix.bus[2] = CrossfaderBus::B;

        // Remove layer 1 -> layer 2 shifts onto index 1.
        super::apply_with_mix_sync(
            &mut model,
            &mut mix,
            &mut shaders,
            super::EditorCommand::RemoveLayer(1),
        )
        .expect("remove layer 1");
        assert_eq!(model.project().session.layers.len(), 2);
        assert!(!mix.bypass[2]);
        assert!(mix.bypass[1]);
        assert_eq!(mix.bus[1], CrossfaderBus::B);

        // Undo restores 3 layers and original LayerMix alignment.
        super::apply_with_mix_sync(&mut model, &mut mix, &mut shaders, super::EditorCommand::Undo)
            .expect("undo remove layer");
        assert_eq!(model.project().session.layers.len(), 3);
        assert!(!mix.bypass[1]);
        assert!(mix.bypass[2]);
        assert_eq!(mix.bus[1], CrossfaderBus::A);
        assert_eq!(mix.bus[2], CrossfaderBus::B);

        // Redo re-applies removal and shifted LayerMix.
        super::apply_with_mix_sync(&mut model, &mut mix, &mut shaders, super::EditorCommand::Redo)
            .expect("redo remove layer");
        assert_eq!(model.project().session.layers.len(), 2);
        assert!(mix.bypass[1]);
        assert_eq!(mix.bus[1], CrossfaderBus::B);

        // NewProject resets LayerMix and custom_shader_paths cleanly.
        super::apply_with_mix_sync(
            &mut model,
            &mut mix,
            &mut shaders,
            super::EditorCommand::NewProject,
        )
        .expect("new project");
        assert_eq!(mix, super::LayerMix::default());
        assert!(shaders.is_empty());
    }

    #[test]
    fn adding_overlay_clip_prompts_file_picker_only_when_empty() {
        let mut model = super::EditorModel::new(crate::core::default_project());
        let cmd_overlay = super::EditorCommand::SetCell {
            layer: 0,
            scene: 0,
            source: super::ClipSource::Visualizer("overlay".to_string()),
        };
        let check = super::media_prompt_check(&cmd_overlay).expect("overlay prompts");
        model.apply(cmd_overlay).expect("set overlay cell");
        let clip_id = model.selected().expect("selected clip");
        assert_eq!(
            super::resolve_media_picker_target(check, &model),
            Some(clip_id),
            "fresh empty overlay clip must auto-open file browser"
        );

        // Once a file path is set, changing again / re-checking no longer prompts.
        model
            .apply(super::EditorCommand::SetVideo {
                clip: clip_id,
                path: Some("C:/media/logo.png".to_string()),
            })
            .expect("set video path");
        assert_eq!(super::resolve_media_picker_target(check, &model), None);

        // Non-overlay visualizers and ImportMedia never open the browser.
        assert_eq!(
            super::media_prompt_check(&super::EditorCommand::SetCell {
                layer: 0,
                scene: 1,
                source: super::ClipSource::Visualizer("tunnel".to_string()),
            }),
            None
        );
        assert_eq!(
            super::media_prompt_check(&super::EditorCommand::ImportMedia {
                visualizer: "overlay".to_string(),
                name: "pic".to_string(),
                video: Some("C:/media/pic.png".to_string()),
            }),
            None
        );
    }
}
