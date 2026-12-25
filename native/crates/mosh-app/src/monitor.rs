//! Where the two windows go.
//!
//! * **Two monitors**: the stage is fullscreen on the first non-primary one, the control window
//!   fills the laptop screen's work area.
//! * **One monitor**: the stage is an ordinary window *beside* the control window, so the
//!   controls are never covered. The controls take the left 58% of the work area, the stage the
//!   rest, with a 16:9 picture. `F11` makes the stage fullscreen and back, `Esc` twice closes
//!   it and brings the control window to the front.
//!
//! Everything is placed inside the monitor's **work area** (the desktop without the taskbar),
//! and a window's rectangle here is its **outer** rectangle, title bar and borders included:
//! [`Chrome`] is the difference to the client area. The first version placed client areas
//! against the whole monitor, and on the reference laptop the control window came out taller
//! than the screen.
//!
//! The performer's own arrangement wins over the plan: [`SavedLayout`] is the two windows'
//! last positions and sizes, kept per monitor setup ([`setup_key`]), and used again as long as
//! the window would still be on a screen ([`usable`]).
//!
//! [`monitor_choice`] picks the stage's monitor; [`window_plan`] turns that and the performer's
//! `F11` choice into the two windows' rectangles. All of it is pure, so it is tested without a
//! window manager; the shell re-runs it whenever the monitor list changes.

/// A rectangle in physical pixels: a monitor's work area relative to the monitor's top-left
/// corner, or a window's outer rectangle relative to the same corner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    pub fn right(self) -> i32 {
        self.x + self.width as i32
    }

    pub fn bottom(self) -> i32 {
        self.y + self.height as i32
    }

    /// Whether two areas share any pixel.
    pub fn overlaps(self, other: Area) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Whether `other` lies wholly inside this area.
    pub fn contains(self, other: Area) -> bool {
        other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// The width and height of the part of `other` that is inside this area.
    pub fn visible_part(self, other: Area) -> (u32, u32) {
        let width = self.right().min(other.right()) - self.x.max(other.x);
        let height = self.bottom().min(other.bottom()) - self.y.max(other.y);
        (width.max(0) as u32, height.max(0) as u32)
    }

    /// The client size of a window whose outer rectangle is this area.
    pub fn inner(self, chrome: Chrome) -> (u32, u32) {
        (
            self.width.saturating_sub(chrome.width).max(1),
            self.height.saturating_sub(chrome.height).max(1),
        )
    }
}

/// What a window's frame adds to its client area: outer size minus inner size, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chrome {
    pub width: u32,
    pub height: u32,
}

impl Chrome {
    /// A guess for a monitor's scale factor, used until a real window has been measured: a
    /// 31-point title bar and the 8-point resize borders Windows puts around a window (invisible,
    /// but part of its outer rectangle).
    pub fn estimate(scale: f64) -> Chrome {
        let scale = scale.clamp(1.0, 4.0);
        Chrome {
            width: (16.0 * scale).round() as u32,
            height: (39.0 * scale).round() as u32,
        }
    }
}

/// One monitor as the shell sees it. `index` is the position in the shell's monitor list, which
/// is also the id handed to `mosh_render::MonitorId`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: u32,
    /// The OS's name for the output (`\\.\DISPLAY2`), which can move to another monitor.
    pub name: String,
    /// The monitor's device interface path: its model and the connector it is on. Two monitors of
    /// one model have different paths, and a monitor plugged back in gets its old one.
    pub device_path: Option<String>,
    /// The laptop panel, as the OS names it.
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    /// The monitor's top-left corner on the desktop.
    pub x: i32,
    pub y: i32,
    /// The desktop without the taskbar, relative to the monitor's top-left corner.
    pub work: Area,
}

impl MonitorInfo {
    /// A monitor at the desktop's origin whose work area is all of it.
    pub fn new(index: u32, name: impl Into<String>, primary: bool, width: u32, height: u32) -> Self {
        MonitorInfo {
            index,
            name: name.into(),
            device_path: None,
            primary,
            width,
            height,
            x: 0,
            y: 0,
            work: Area {
                x: 0,
                y: 0,
                width,
                height,
            },
        }
    }

    /// The monitor's place on the desktop.
    pub fn at(mut self, x: i32, y: i32) -> Self {
        self.x = x;
        self.y = y;
        self
    }

    /// The device interface path, when the OS gives one.
    pub fn with_device_path(mut self, path: Option<String>) -> Self {
        self.device_path = path;
        self
    }

    /// The whole monitor in desktop coordinates.
    pub fn screen(&self) -> Area {
        Area {
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
        }
    }

    /// The work area, relative to the monitor's corner. One that is empty or not on the monitor
    /// (a bad answer from the OS) is ignored.
    pub fn with_work(mut self, work: Area) -> Self {
        let whole = Area {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        };
        if work.width >= 320 && work.height >= 240 && whole.contains(work) {
            self.work = work;
        }
        self
    }
}

/// What the stage window should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StagePlacement {
    /// Borderless fullscreen on this monitor (idle UI-free output).
    Fullscreen(u32),
    /// No second monitor: the stage shares this monitor (the laptop screen) with the control
    /// window, as a window beside it unless the performer asks for fullscreen.
    Laptop(u32),
    /// No monitors at all: the stage hides until one comes back.
    Hidden,
}

impl StagePlacement {
    /// The monitor to present on, if there is one.
    pub fn monitor(self) -> Option<u32> {
        match self {
            StagePlacement::Fullscreen(index) | StagePlacement::Laptop(index) => Some(index),
            StagePlacement::Hidden => None,
        }
    }

    /// True when the stage should take the whole monitor through a fullscreen window.
    pub fn is_fullscreen(self) -> bool {
        matches!(self, StagePlacement::Fullscreen(_))
    }

    /// True when there is nothing to present on.
    pub fn is_hidden(self) -> bool {
        matches!(self, StagePlacement::Hidden)
    }
}

/// Pick the stage monitor from whatever monitors exist.
///
/// The first non-primary monitor wins, in the OS order; with a single monitor (or a primary-only
/// list) the stage shares it; with none the stage hides.
pub fn monitor_choice(monitors: &[MonitorInfo]) -> StagePlacement {
    if monitors.len() >= 2
        && let Some(second) = monitors.iter().find(|monitor| !monitor.primary)
    {
        return StagePlacement::Fullscreen(second.index);
    }
    match monitors.iter().find(|monitor| monitor.primary).or_else(|| monitors.first()) {
        Some(monitor) => StagePlacement::Laptop(monitor.index),
        None => StagePlacement::Hidden,
    }
}

/// What the stage window should be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageWindow {
    /// Borderless fullscreen on this monitor.
    Fullscreen { monitor: u32 },
    /// An ordinary, resizable window on this monitor; `area` is its outer rectangle.
    Windowed { monitor: u32, area: Area },
    /// No monitor: nothing to present on.
    Hidden,
}

impl StageWindow {
    pub fn monitor(self) -> Option<u32> {
        match self {
            StageWindow::Fullscreen { monitor } | StageWindow::Windowed { monitor, .. } => {
                Some(monitor)
            }
            StageWindow::Hidden => None,
        }
    }

    pub fn is_fullscreen(self) -> bool {
        matches!(self, StageWindow::Fullscreen { .. })
    }
}

/// Where the show's output is sent.
///
/// Startup always defaults to [`OutputMode::Off`] (Resolume behavior: internal monitor only,
/// never hijacking a connected display until the performer explicitly routes output).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    /// Internal Output Monitor only; no secondary OS stage window.
    #[default]
    Off,
    /// Bordered, resizable stage window at the given client dimensions.
    Windowed { width: u32, height: u32 },
    /// Borderless fullscreen stage window on the display at `monitor_index`.
    Fullscreen { monitor_index: u32 },
    /// The fullscreen display went away (it was at `monitor_index`): no stage window until the
    /// same display is back or the performer routes the output somewhere else.
    Waiting { monitor_index: u32 },
}

impl OutputMode {
    /// Whether the output is routed to a stage, including one that waits for its display.
    pub fn is_active(self) -> bool {
        !matches!(self, OutputMode::Off)
    }

    pub fn is_fullscreen(self) -> bool {
        matches!(self, OutputMode::Fullscreen { .. })
    }

    pub fn monitor_index(self) -> Option<u32> {
        match self {
            OutputMode::Fullscreen { monitor_index } => Some(monitor_index),
            OutputMode::Off | OutputMode::Windowed { .. } | OutputMode::Waiting { .. } => None,
        }
    }
}

/// The display the performer sent the stage to, by identity: its index in the monitor list
/// changes when other displays come and go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageTarget {
    name: String,
    device_path: Option<String>,
    primary: bool,
    /// Any display but the primary one will do: nobody has seen the projector yet.
    any: bool,
    /// Where the display was when the stage was last put on it; `None` until it has been.
    pub shown_at: Option<Area>,
}

impl StageTarget {
    /// The display a fullscreen `mode` points at; `None` for any other mode.
    pub fn of(mode: OutputMode, monitors: &[MonitorInfo]) -> Option<StageTarget> {
        let index = mode.monitor_index()?;
        let info = monitors.iter().find(|monitor| monitor.index == index)?;
        Some(StageTarget {
            name: info.name.clone(),
            device_path: info.device_path.clone(),
            primary: info.primary,
            any: false,
            shown_at: None,
        })
    }

    /// The display remembered from an earlier run. It is never the primary one, so a display that
    /// has become the primary since then does not get a stage over the controls.
    pub fn remembered(display: &crate::settings::RememberedDisplay) -> StageTarget {
        StageTarget {
            name: display.name.clone(),
            device_path: display.device_path.clone(),
            primary: false,
            any: false,
            shown_at: None,
        }
    }

    /// The projector that will be plugged in: whichever display that is not the primary one comes
    /// first.
    pub fn any_external() -> StageTarget {
        StageTarget {
            name: String::new(),
            device_path: None,
            primary: false,
            any: true,
            shown_at: None,
        }
    }

    /// Whether this still stands for no display in particular.
    pub fn is_any(&self) -> bool {
        self.any
    }

    /// What to remember of this display for the next run; nothing for the primary one, where the
    /// controls are.
    pub fn to_remember(&self) -> Option<crate::settings::RememberedDisplay> {
        (!self.primary && !self.any).then(|| crate::settings::RememberedDisplay {
            name: self.name.clone(),
            device_path: self.device_path.clone(),
        })
    }

    /// Whether `monitor` is this display. The device path decides; the output's name only stands
    /// in when the OS did not give a path for one of the two.
    fn is(&self, monitor: &MonitorInfo) -> bool {
        if self.any {
            return !monitor.primary;
        }
        match (&self.device_path, &monitor.device_path) {
            (Some(ours), Some(theirs)) => ours == theirs,
            _ => self.name == monitor.name,
        }
    }
}

/// Where the output goes now that the monitor list is `monitors`: a fullscreen stage follows its
/// display to a new index, waits while the display is gone, and returns when it is back.
///
/// An empty list is a display mode change in progress and changes nothing. A display that comes
/// back as the primary one is where the controls are, so the stage does not return to it unless
/// it was the primary when the performer chose it.
pub fn follow_target(
    mode: OutputMode,
    target: Option<&StageTarget>,
    monitors: &[MonitorInfo],
) -> OutputMode {
    let (OutputMode::Fullscreen { monitor_index } | OutputMode::Waiting { monitor_index }) = mode
    else {
        return mode;
    };
    if monitors.is_empty() {
        return mode;
    }
    let Some(target) = target else {
        // A display nobody can identify: better no stage than one over the controls.
        return OutputMode::Off;
    };
    let away = matches!(mode, OutputMode::Waiting { .. });
    // While waiting, a monitor whose path is not known yet may be another one on the same output:
    // the next check knows. A stage that is already up is not closed for that.
    let known = |monitor: &MonitorInfo| {
        !away || target.device_path.is_none() || monitor.device_path.is_some()
    };
    match monitors.iter().find(|monitor| target.is(monitor) && known(monitor)) {
        Some(info) if !away || !info.primary || target.primary => OutputMode::Fullscreen {
            monitor_index: info.index,
        },
        _ => OutputMode::Waiting { monitor_index },
    }
}

/// The projector among `monitors`: the display that had the stage last time if it is here, else
/// the first one that is not the primary. `None` with only the computer's own screen.
pub fn projector(
    monitors: &[MonitorInfo],
    remembered: Option<&crate::settings::RememberedDisplay>,
) -> Option<u32> {
    let last = remembered.map(StageTarget::remembered);
    let mut external = monitors.iter().filter(|monitor| !monitor.primary);
    external
        .clone()
        .find(|monitor| last.as_ref().is_some_and(|last| last.is(monitor)))
        .or_else(|| external.next())
        .map(|monitor| monitor.index)
}

/// Whether a fullscreen stage has to be put on its display again: the OS moved the window to
/// another monitor, or the display changed place or size and the window did not follow.
pub fn stage_strayed(
    shown_at: Area,
    display: &MonitorInfo,
    on_display: bool,
    window: Area,
) -> bool {
    !on_display || (shown_at != display.screen() && window != display.screen())
}

/// What the top-right Output Monitor viewport displays.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MonitorSource {
    /// Final composited stage output (after master opacity / blackout / solo / bypass).
    #[default]
    Program,
    /// The currently selected clip's layer output, if that clip is live on a layer.
    SelectedClip,
}

/// Crossfader bus assignment for a layer (Resolume A/B deck routing).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CrossfaderBus {
    /// Unaffected by the A/B crossfader (always 100% gain).
    #[default]
    Thru,
    /// Bus A: 100% at crossfader `0.0`, fades out linearly toward `1.0`.
    A,
    /// Bus B: 0% at crossfader `0.0`, fades in linearly toward `1.0`.
    B,
}

impl CrossfaderBus {
    pub fn next(self) -> Self {
        match self {
            CrossfaderBus::Thru => CrossfaderBus::A,
            CrossfaderBus::A => CrossfaderBus::B,
            CrossfaderBus::B => CrossfaderBus::Thru,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CrossfaderBus::Thru => "—",
            CrossfaderBus::A => "A",
            CrossfaderBus::B => "B",
        }
    }
}

/// Live master output controls applied immediately in the render thread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MasterMix {
    pub opacity: f32,
    pub blackout: bool,
    pub hold: bool,
    pub monitor_source: MonitorSource,
    /// Resolume A/B crossfader position: `0.0` = full A, `0.5` = center, `1.0` = full B.
    pub crossfader: f32,
    /// Global Datamosh kill-switch: when `true`, strips all Mosh effects across every layer/clip
    /// and downgrades Datamosh transitions to clean Crossfades immediately.
    pub mosh_disabled: bool,
    /// The output shows the test card instead of the show (Blackout still wins over it).
    pub test_card: bool,
}

impl Default for MasterMix {
    fn default() -> MasterMix {
        MasterMix {
            opacity: 1.0,
            blackout: false,
            hold: false,
            monitor_source: MonitorSource::Program,
            crossfader: 0.5,
            mosh_disabled: false,
            test_card: false,
        }
    }
}

/// Per-layer performance mix overrides (Bypass / Solo / A-B Crossfader Bus) applied immediately
/// in the render thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerMix {
    pub bypass: [bool; 8],
    pub solo: [bool; 8],
    pub bus: [CrossfaderBus; 8],
}

impl LayerMix {
    /// Whether `layer` contributes to the composite under current Bypass/Solo state.
    pub fn is_active(&self, layer: usize) -> bool {
        if layer >= 8 {
            return true;
        }
        if self.bypass[layer] {
            return false;
        }
        let any_solo = self.solo.iter().any(|&s| s);
        !any_solo || self.solo[layer]
    }

    /// Effective composite gain (`0.0..=1.0`) combining Bypass, Solo, and A/B crossfader bus.
    pub fn effective_gain(&self, layer: usize, crossfader: f32) -> f32 {
        if !self.is_active(layer) {
            return 0.0;
        }
        let x = crossfader.clamp(0.0, 1.0);
        match self.bus.get(layer).copied().unwrap_or(CrossfaderBus::Thru) {
            CrossfaderBus::Thru => 1.0,
            CrossfaderBus::A => (1.0 - x).clamp(0.0, 1.0),
            CrossfaderBus::B => x,
        }
    }

    pub fn bus_of(&self, layer: usize) -> CrossfaderBus {
        self.bus.get(layer).copied().unwrap_or(CrossfaderBus::Thru)
    }

    pub fn cycle_bus(&mut self, layer: usize) {
        if layer < 8 {
            self.bus[layer] = self.bus[layer].next();
        }
    }

    pub fn set_bus(&mut self, layer: usize, bus: CrossfaderBus) {
        if layer < 8 {
            self.bus[layer] = bus;
        }
    }

    pub fn is_bypassed(&self, layer: usize) -> bool {
        layer < 8 && self.bypass[layer]
    }

    pub fn is_soloed(&self, layer: usize) -> bool {
        layer < 8 && self.solo[layer]
    }

    pub fn has_solo(&self) -> bool {
        self.solo.iter().any(|&s| s)
    }

    pub fn toggle_bypass(&mut self, layer: usize) {
        if layer < 8 {
            self.bypass[layer] = !self.bypass[layer];
        }
    }

    pub fn toggle_solo(&mut self, layer: usize) {
        if layer < 8 {
            self.solo[layer] = !self.solo[layer];
        }
    }

    /// Shift per-layer mix states left when layer `index` is removed, preventing orphaned Solo
    /// flags on deleted layer indices from silently blacking out all surviving layers.
    pub fn remove_layer(&mut self, index: usize) {
        if index >= 8 {
            return;
        }
        for i in index..7 {
            self.bypass[i] = self.bypass[i + 1];
            self.solo[i] = self.solo[i + 1];
            self.bus[i] = self.bus[i + 1];
        }
        self.bypass[7] = false;
        self.solo[7] = false;
        self.bus[7] = CrossfaderBus::Thru;
    }

    /// Clear any bypass/solo/bus flags on layer indices `>= count` (e.g. after Undo/Open/New).
    pub fn clamp_layers(&mut self, count: usize) {
        for i in count.min(8)..8 {
            self.bypass[i] = false;
            self.solo[i] = false;
            self.bus[i] = CrossfaderBus::Thru;
        }
    }

    /// Convert to serializable `mosh_core::SavedLayerMix` slice for saving inside `.ron` projects.
    pub fn to_saved(&self, layer_count: usize) -> Vec<mosh_core::SavedLayerMix> {
        (0..layer_count.min(8))
            .map(|i| mosh_core::SavedLayerMix {
                bypass: self.bypass[i],
                solo: self.solo[i],
                bus: match self.bus[i] {
                    CrossfaderBus::Thru => mosh_core::CrossfaderAssign::Thru,
                    CrossfaderBus::A => mosh_core::CrossfaderAssign::A,
                    CrossfaderBus::B => mosh_core::CrossfaderAssign::B,
                },
            })
            .collect()
    }

    /// Restore from persisted `Project::layer_mix`.
    pub fn from_saved(saved: &[mosh_core::SavedLayerMix], layer_count: usize) -> Self {
        let mut mix = LayerMix::default();
        for (i, item) in saved.iter().take(layer_count.min(8)).enumerate() {
            mix.bypass[i] = item.bypass;
            mix.solo[i] = item.solo;
            mix.bus[i] = match item.bus {
                mosh_core::CrossfaderAssign::Thru => CrossfaderBus::Thru,
                mosh_core::CrossfaderAssign::A => CrossfaderBus::A,
                mosh_core::CrossfaderAssign::B => CrossfaderBus::B,
            };
        }
        mix
    }
}

/// Resolve an explicit [`OutputMode`] into a concrete [`StageWindow`] placement.
pub fn stage_window_for_mode(
    mode: OutputMode,
    monitors: &[MonitorInfo],
    chrome: Chrome,
) -> StageWindow {
    match mode {
        OutputMode::Off | OutputMode::Waiting { .. } => StageWindow::Hidden,
        OutputMode::Fullscreen { monitor_index } => {
            if monitors.iter().any(|m| m.index == monitor_index) {
                StageWindow::Fullscreen {
                    monitor: monitor_index,
                }
            } else {
                StageWindow::Hidden
            }
        }
        OutputMode::Windowed { width, height } => {
            let target = monitors
                .iter()
                .find(|m| !m.primary)
                .or_else(|| monitors.iter().find(|m| m.primary))
                .or_else(|| monitors.first());
            let Some(info) = target else {
                return StageWindow::Hidden;
            };
            let outer_w = (width + chrome.width).min(info.work.width).max(320);
            let outer_h = (height + chrome.height).min(info.work.height).max(200);
            let area = Area {
                x: info.work.x + (info.work.width as i32 - outer_w as i32) / 2,
                y: info.work.y + (info.work.height as i32 - outer_h as i32) / 2,
                width: outer_w,
                height: outer_h,
            };
            StageWindow::Windowed {
                monitor: info.index,
                area,
            }
        }
    }
}

/// Full-work-area placement for the control window when running standalone (`OutputMode::Off`).
pub fn control_plan_standalone(monitors: &[MonitorInfo]) -> Option<(u32, Area)> {
    let primary = monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| monitors.first())?;
    Some((primary.index, primary.work))
}

/// Where both windows go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowPlan {
    pub stage: StageWindow,
    /// The control window's monitor and outer rectangle; `None` when there is no monitor at all.
    pub control: Option<(u32, Area)>,
    /// The stage and the control window are on the same monitor, so a fullscreen stage covers
    /// the controls (and `Esc` must bring them back).
    pub shared_monitor: bool,
}

/// The control window's share of the work area's width when the stage is beside it.
pub const CONTROL_SHARE: f32 = 0.58;
/// The stage's picture.
const STAGE_ASPECT: (u32, u32) = (16, 9);

/// Place the stage and the control window on whatever monitors exist.
///
/// `fullscreen` is the performer's `F11` choice: `None` until they press it, which means
/// "fullscreen when the stage has a monitor of its own, a window when it shares one". `chrome`
/// is what a window frame adds to a client area, so the stage's *picture* is 16:9, not its frame.
pub fn window_plan(
    monitors: &[MonitorInfo],
    fullscreen: Option<bool>,
    chrome: Chrome,
) -> WindowPlan {
    let placement = monitor_choice(monitors);
    let Some(stage_monitor) = placement.monitor() else {
        return WindowPlan {
            stage: StageWindow::Hidden,
            control: None,
            shared_monitor: false,
        };
    };
    let find = |index: u32| monitors.iter().find(|monitor| monitor.index == index);
    let stage_info = find(stage_monitor);
    // The control window goes on the laptop panel: the primary monitor, or with none flagged the
    // first monitor that is not the stage's.
    let control_info = if placement.is_fullscreen() {
        monitors
            .iter()
            .find(|monitor| monitor.primary && monitor.index != stage_monitor)
            .or_else(|| monitors.iter().find(|monitor| monitor.index != stage_monitor))
    } else {
        stage_info
    };
    let shared = control_info.map(|monitor| monitor.index) == Some(stage_monitor);
    let work = |info: Option<&MonitorInfo>| {
        info.map_or(
            Area {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            |monitor| monitor.work,
        )
    };

    let wants_fullscreen = fullscreen.unwrap_or(!shared);
    let (control, stage_area) = if shared {
        side_by_side(work(stage_info), chrome)
    } else {
        (work(control_info), centred(work(stage_info), chrome))
    };
    WindowPlan {
        stage: if wants_fullscreen {
            StageWindow::Fullscreen {
                monitor: stage_monitor,
            }
        } else {
            StageWindow::Windowed {
                monitor: stage_monitor,
                area: stage_area,
            }
        },
        control: control_info.map(|monitor| (monitor.index, control)),
        shared_monitor: shared,
    }
}

/// The outer height of a window `outer_width` wide whose client area is 16:9, at most `limit`.
fn stage_height(outer_width: u32, chrome: Chrome, limit: u32) -> u32 {
    let picture = outer_width.saturating_sub(chrome.width).max(16);
    (picture * STAGE_ASPECT.1 / STAGE_ASPECT.0 + chrome.height).min(limit)
}

/// One monitor for both: the control window fills the left of the work area top to bottom, the
/// stage takes the rest of the width, top right, with a 16:9 picture.
fn side_by_side(work: Area, chrome: Chrome) -> (Area, Area) {
    let control_width = (work.width as f32 * CONTROL_SHARE).round() as u32;
    let control = Area {
        x: work.x,
        y: work.y,
        width: control_width,
        height: work.height,
    };
    let stage_width = work.width - control_width;
    let stage = Area {
        x: control.right(),
        y: work.y,
        width: stage_width,
        height: stage_height(stage_width, chrome, work.height),
    };
    (control, stage)
}

/// A windowed stage on its own monitor (the performer pressed `F11` to leave fullscreen): a
/// window in the middle of the work area, 60% of its width, with a 16:9 picture.
fn centred(work: Area, chrome: Chrome) -> Area {
    let width = (work.width as f32 * 0.6).round() as u32;
    let height = stage_height(width, chrome, work.height);
    Area {
        x: work.x + (work.width as i32 - width as i32) / 2,
        y: work.y + (work.height as i32 - height as i32) / 2,
        width,
        height,
    }
}

/// A window as the performer left it: its outer position on the desktop and its client size
/// (the two things the window system reports and takes back unchanged).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SavedWindow {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Both windows (and resizable panel dimensions) as the performer left them, for one monitor setup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SavedLayout {
    pub control: Option<SavedWindow>,
    /// The stage as a window; a fullscreen stage has no rectangle worth keeping.
    pub stage: Option<SavedWindow>,
    /// Remembered resizable panel sizes in logical points: `[browser_w, detail_h, monitor_w]`.
    pub panels: Option<[u32; 3]>,
}

/// Monitor setups remembered, at most (the laptop alone, the laptop and each venue's screen).
pub const LAYOUTS_KEPT: usize = 12;
/// The least of a saved window that must still be on a screen for it to be used again.
const VISIBLE_AT_LEAST: (u32, u32) = (240, 160);

/// A name for a monitor setup: every monitor's size, place and whether it is the primary one,
/// in a fixed order. The same monitors plugged in again give the same key; a different
/// projector, or the same one at another resolution, gives another.
pub fn setup_key(monitors: &[MonitorInfo]) -> String {
    let mut parts: Vec<String> = monitors
        .iter()
        .map(|monitor| {
            format!(
                "{}x{}@{},{}{}",
                monitor.width,
                monitor.height,
                monitor.x,
                monitor.y,
                if monitor.primary { "*" } else { "" }
            )
        })
        .collect();
    parts.sort();
    parts.join("|")
}

/// Whether a saved window can be used on these monitors: enough of it is inside some monitor's
/// work area to grab, and it is not larger than that work area (a window saved on a 4K screen
/// does not open across a laptop panel).
pub fn usable(window: SavedWindow, monitors: &[MonitorInfo], chrome: Chrome) -> bool {
    let outer = Area {
        x: window.x,
        y: window.y,
        width: window.width + chrome.width,
        height: window.height + chrome.height,
    };
    monitors.iter().any(|monitor| {
        let work = Area {
            x: monitor.x + monitor.work.x,
            y: monitor.y + monitor.work.y,
            ..monitor.work
        };
        let (width, height) = work.visible_part(outer);
        width >= VISIBLE_AT_LEAST.0.min(outer.width)
            && height >= VISIBLE_AT_LEAST.1.min(outer.height)
            && outer.width <= work.width + chrome.width
            && outer.height <= work.height + chrome.height
            // The title bar is what a window is dragged by: it must not be above the screen.
            && outer.y >= work.y - chrome.height as i32
    })
}

/// Put `layout` in the list under `key`, newest first, keeping [`LAYOUTS_KEPT`] setups.
pub fn remember(layouts: &mut Vec<(String, SavedLayout)>, key: &str, layout: SavedLayout) {
    layouts.retain(|(other, _)| other != key);
    layouts.insert(0, (key.to_string(), layout));
    layouts.truncate(LAYOUTS_KEPT);
}

/// The saved layout for a monitor setup, if there is one.
pub fn recall(layouts: &[(String, SavedLayout)], key: &str) -> Option<SavedLayout> {
    layouts
        .iter()
        .find(|(other, _)| other == key)
        .map(|(_, layout)| *layout)
}

/// The layouts as the text the app keeps in `%APPDATA%\ilanaVisual\windows.txt`: one setup a
/// line, `key <tab> control=x,y,w,h <tab> stage=x,y,w,h <tab> panels=bw,dh,mw`.
pub fn format_layouts(layouts: &[(String, SavedLayout)]) -> String {
    let window = |name: &str, window: Option<SavedWindow>| match window {
        Some(window) => format!(
            "\t{name}={},{},{},{}",
            window.x, window.y, window.width, window.height
        ),
        None => String::new(),
    };
    let panels = |sizes: Option<[u32; 3]>| match sizes {
        Some([b, d, m]) => format!("\tpanels={b},{d},{m}"),
        None => String::new(),
    };
    layouts
        .iter()
        .map(|(key, layout)| {
            format!(
                "{key}{}{}{}\n",
                window("control", layout.control),
                window("stage", layout.stage),
                panels(layout.panels)
            )
        })
        .collect()
}

/// Read [`format_layouts`]'s text back. A line or a field that does not parse is skipped: a
/// damaged file costs a remembered window, never a start.
pub fn parse_layouts(text: &str) -> Vec<(String, SavedLayout)> {
    let window = |value: &str| -> Option<SavedWindow> {
        let mut numbers = value.split(',').map(str::trim);
        let window = SavedWindow {
            x: numbers.next()?.parse().ok()?,
            y: numbers.next()?.parse().ok()?,
            width: numbers.next()?.parse().ok()?,
            height: numbers.next()?.parse().ok()?,
        };
        (numbers.next().is_none() && window.width > 0 && window.height > 0).then_some(window)
    };
    let panels = |value: &str| -> Option<[u32; 3]> {
        let mut numbers = value.split(',').map(str::trim);
        let b: u32 = numbers.next()?.parse().ok()?;
        let d: u32 = numbers.next()?.parse().ok()?;
        let m: u32 = numbers.next()?.parse().ok()?;
        (numbers.next().is_none() && b >= 120 && d >= 120 && m >= 160).then_some([b, d, m])
    };
    let mut layouts = Vec::new();
    for line in text.lines() {
        let mut fields = line.split('\t');
        let Some(key) = fields.next().filter(|key| !key.trim().is_empty()) else {
            continue;
        };
        let mut layout = SavedLayout::default();
        for field in fields {
            match field.split_once('=') {
                Some(("control", value)) => layout.control = window(value),
                Some(("stage", value)) => layout.stage = window(value),
                Some(("panels", value)) => layout.panels = panels(value),
                _ => {}
            }
        }
        if layouts.len() < LAYOUTS_KEPT && !layouts.iter().any(|(other, _)| other == key) {
            layouts.push((key.to_string(), layout));
        }
    }
    layouts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laptop() -> MonitorInfo {
        MonitorInfo::new(0, "laptop", true, 1920, 1080)
    }

    fn external() -> MonitorInfo {
        MonitorInfo::new(1, "stage", false, 2560, 1440)
    }

    /// The reference laptop: a 2560x1600 panel at 175%, the taskbar (48 points) at the bottom.
    fn reference() -> (MonitorInfo, Chrome) {
        let monitor = MonitorInfo::new(0, "laptop", true, 2560, 1600).with_work(Area {
            x: 0,
            y: 0,
            width: 2560,
            height: 1516,
        });
        (monitor, Chrome::estimate(1.75))
    }

    #[test]
    fn monitor_choice_picks_the_stage_monitor() {
        // No monitor at all: hide the stage, keep the show running.
        assert_eq!(monitor_choice(&[]), StagePlacement::Hidden);

        // One monitor: the stage shares the laptop screen, never a fullscreen request the OS
        // would have to refuse.
        assert_eq!(monitor_choice(&[laptop()]), StagePlacement::Laptop(0));

        // Two monitors: fullscreen on the second, which is the stage.
        assert_eq!(
            monitor_choice(&[laptop(), external()]),
            StagePlacement::Fullscreen(1)
        );

        // The OS order is not the laptop-first order: the primary is found by flag, not by index.
        let second_first = [
            MonitorInfo::new(0, "stage", false, 2560, 1440),
            MonitorInfo::new(1, "laptop", true, 1920, 1080),
        ];
        assert_eq!(
            monitor_choice(&second_first),
            StagePlacement::Fullscreen(0)
        );

        // Two monitors, neither flagged primary: the first non-primary one still wins.
        let no_primary = [
            MonitorInfo::new(0, "a", false, 1280, 720),
            MonitorInfo::new(1, "b", false, 1280, 720),
        ];
        assert_eq!(monitor_choice(&no_primary), StagePlacement::Fullscreen(0));

        // One monitor that is not the primary (the laptop panel is off): still the only screen.
        let only = [MonitorInfo::new(3, "stage", false, 2560, 1440)];
        assert_eq!(monitor_choice(&only), StagePlacement::Laptop(3));
    }

    #[test]
    fn placement_reports_where_it_goes() {
        assert_eq!(StagePlacement::Fullscreen(2).monitor(), Some(2));
        assert!(StagePlacement::Fullscreen(2).is_fullscreen());
        assert_eq!(StagePlacement::Laptop(0).monitor(), Some(0));
        assert!(!StagePlacement::Laptop(0).is_fullscreen());
        assert_eq!(StagePlacement::Hidden.monitor(), None);
        assert!(StagePlacement::Hidden.is_hidden());
    }

    #[test]
    fn both_windows_fit_the_reference_laptops_work_area() {
        // What the first windowed run got wrong: a control window 1504 px tall on a 1516 px work
        // area with its top 64 px down, and a stage only 853x530.
        let (monitor, chrome) = reference();
        let work = monitor.work;
        let plan = window_plan(std::slice::from_ref(&monitor), None, chrome);
        let (_, control) = plan.control.expect("a control window");
        let StageWindow::Windowed { area: stage, .. } = plan.stage else {
            panic!("one screen must not start fullscreen");
        };
        // Both wholly inside the work area (the taskbar is not covered), side by side.
        assert!(work.contains(control), "{control:?}");
        assert!(work.contains(stage), "{stage:?}");
        assert!(!control.overlaps(stage));
        // The controls: the left 58%, the full height.
        assert_eq!((control.x, control.y), (0, 0));
        assert_eq!((control.width, control.height), (1485, 1516));
        // The stage: all of the rest, and a 16:9 picture inside its frame.
        assert_eq!((stage.x, stage.y, stage.width), (1485, 0, 1075));
        let (picture_w, picture_h) = stage.inner(chrome);
        assert_eq!((picture_w, picture_h), (1047, 588));
        assert!((picture_w as f32 / picture_h as f32 - 16.0 / 9.0).abs() < 0.01);
        assert!(picture_w > 853, "wider than the first run's stage");
    }

    #[test]
    fn one_screen_puts_the_stage_beside_the_controls() {
        for (width, height, taskbar, scale) in [
            (1920, 1080, 48, 1.0),
            (2560, 1600, 84, 1.75),
            (1366, 768, 40, 1.0),
            (3840, 2160, 96, 2.0),
        ] {
            let work = Area {
                x: 0,
                y: 0,
                width,
                height: height - taskbar,
            };
            let monitors = [MonitorInfo::new(0, "laptop", true, width, height).with_work(work)];
            let chrome = Chrome::estimate(scale);
            let plan = window_plan(&monitors, None, chrome);
            let (monitor, control) = plan.control.expect("a control window");
            assert_eq!(monitor, 0);
            assert!(plan.shared_monitor);
            let StageWindow::Windowed { monitor, area } = plan.stage else {
                panic!("one screen must not start fullscreen: {:?}", plan.stage);
            };
            assert_eq!(monitor, 0);
            let what = format!("{width}x{height}: {control:?} {area:?}");
            // The whole point: the stage never covers the controls, and both are wholly on the
            // work area.
            assert!(!control.overlaps(area), "{what}");
            assert!(work.contains(control) && work.contains(area), "{what}");
            // The controls get 58% of the width and all of the height; the stage gets the rest
            // of the width, and its picture keeps the output's shape.
            let share = control.width as f32 / work.width as f32;
            assert!((share - CONTROL_SHARE).abs() < 0.001, "{what}");
            assert_eq!(control.height, work.height, "{what}");
            assert_eq!(control.width + area.width, work.width, "{what}");
            let (picture_w, picture_h) = area.inner(chrome);
            let aspect = picture_w as f32 / picture_h as f32;
            assert!((aspect - 16.0 / 9.0).abs() < 0.02, "{what}: {aspect}");

            // F11: fullscreen on the same screen, and the controls stay where they were.
            let full = window_plan(&monitors, Some(true), chrome);
            assert_eq!(full.stage, StageWindow::Fullscreen { monitor: 0 });
            assert_eq!(full.control, plan.control);
            assert!(full.shared_monitor, "Esc has to bring the controls back");
            // F11 again: back to the same window.
            assert_eq!(window_plan(&monitors, Some(false), chrome), plan);
        }

        // A taskbar on the left: the work area does not start at the monitor's corner.
        let work = Area {
            x: 72,
            y: 0,
            width: 1848,
            height: 1080,
        };
        let monitors = [MonitorInfo::new(0, "laptop", true, 1920, 1080).with_work(work)];
        let plan = window_plan(&monitors, None, Chrome::estimate(1.0));
        let (_, control) = plan.control.expect("a control window");
        assert_eq!(control.x, 72);
        assert!(work.contains(control));

        // A work area the OS got wrong (empty, or off the monitor) falls back to the monitor.
        let broken = MonitorInfo::new(0, "laptop", true, 1920, 1080).with_work(Area {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        });
        assert_eq!(broken.work.width, 1920);
    }

    #[test]
    fn a_second_monitor_gets_the_stage_fullscreen() {
        let chrome = Chrome::estimate(1.0);
        let monitors = [
            MonitorInfo::new(0, "laptop", true, 2560, 1600).with_work(Area {
                x: 0,
                y: 0,
                width: 2560,
                height: 1516,
            }),
            MonitorInfo::new(1, "stage", false, 1920, 1080).at(2560, 0),
        ];
        let plan = window_plan(&monitors, None, chrome);
        assert_eq!(plan.stage, StageWindow::Fullscreen { monitor: 1 });
        let (monitor, control) = plan.control.expect("a control window");
        assert_eq!(monitor, 0, "the controls stay on the laptop");
        assert!(!plan.shared_monitor);
        // A screen to itself: the whole work area, and not a pixel of the taskbar.
        assert_eq!(control, monitors[0].work);

        // F11 on two monitors takes the stage out of fullscreen, on its own monitor.
        let windowed = window_plan(&monitors, Some(false), chrome);
        let StageWindow::Windowed { monitor, area } = windowed.stage else {
            panic!("F11 must leave fullscreen");
        };
        assert_eq!(monitor, 1);
        assert!(monitors[1].work.contains(area));
        assert_eq!(windowed.control, plan.control);

        // The OS order is not the laptop-first order.
        let swapped = [
            MonitorInfo::new(0, "stage", false, 1920, 1080),
            MonitorInfo::new(1, "laptop", true, 2560, 1600),
        ];
        let plan = window_plan(&swapped, None, chrome);
        assert_eq!(plan.stage, StageWindow::Fullscreen { monitor: 0 });
        assert_eq!(plan.control.map(|(monitor, _)| monitor), Some(1));

        // No monitor at all: nothing to place, nothing to crash on.
        let none = window_plan(&[], None, chrome);
        assert_eq!(none.stage, StageWindow::Hidden);
        assert_eq!(none.control, None);
    }

    #[test]
    fn window_positions_are_remembered_per_monitor_setup() {
        let (laptop, chrome) = reference();
        let alone = [laptop.clone()];
        let with_projector = [
            laptop.clone(),
            MonitorInfo::new(1, "projector", false, 1920, 1080).at(2560, 0),
        ];
        // Two setups, two keys; the same setup again, the same key, whatever the OS order.
        let key_alone = setup_key(&alone);
        let key_both = setup_key(&with_projector);
        assert_eq!(key_alone, "2560x1600@0,0*");
        assert_ne!(key_alone, key_both);
        let reversed = [with_projector[1].clone(), with_projector[0].clone()];
        assert_eq!(setup_key(&reversed), key_both);

        let mine = SavedLayout {
            control: Some(SavedWindow {
                x: 0,
                y: 0,
                width: 1700,
                height: 1400,
            }),
            stage: Some(SavedWindow {
                x: 1730,
                y: 40,
                width: 800,
                height: 450,
            }),
            panels: None,
        };
        let gig = SavedLayout {
            control: Some(SavedWindow {
                x: 100,
                y: 50,
                width: 2000,
                height: 1300,
            }),
            stage: None,
            panels: Some([240, 290, 310]),
        };
        let mut layouts = Vec::new();
        remember(&mut layouts, &key_alone, mine);
        remember(&mut layouts, &key_both, gig);
        assert_eq!(recall(&layouts, &key_alone), Some(mine));
        assert_eq!(recall(&layouts, &key_both), Some(gig));
        assert_eq!(recall(&layouts, "1024x768@0,0*"), None);

        // Through the file and back, unchanged; a newer layout for a setup replaces the old one.
        let text = format_layouts(&layouts);
        assert_eq!(parse_layouts(&text), layouts);
        let moved = SavedLayout {
            stage: None,
            ..mine
        };
        remember(&mut layouts, &key_alone, moved);
        assert_eq!(layouts.len(), 2);
        assert_eq!(layouts[0], (key_alone.clone(), moved), "newest first");
        // A damaged file loses a window, not the start.
        let damaged = format!("{key_alone}\tcontrol=1,2,three,4\tstage=5,6,700,400\n\n\tjunk\n");
        assert_eq!(
            parse_layouts(&damaged),
            vec![(
                key_alone.clone(),
                SavedLayout {
                    control: None,
                    stage: Some(SavedWindow {
                        x: 5,
                        y: 6,
                        width: 700,
                        height: 400
                    }),
                    panels: None,
                }
            )]
        );
        // The list does not grow without end.
        for index in 0..40 {
            remember(&mut layouts, &format!("setup {index}"), mine);
        }
        assert_eq!(layouts.len(), LAYOUTS_KEPT);

        // A saved window is used again only where it can be seen and grabbed.
        let window = |x, y, width, height| SavedWindow {
            x,
            y,
            width,
            height,
        };
        assert!(usable(window(0, 0, 1700, 1400), &alone, chrome));
        assert!(usable(window(1730, 40, 800, 450), &alone, chrome));
        // On the projector, which is gone: not on the laptop alone, fine with it plugged in.
        assert!(!usable(window(2700, 100, 800, 450), &alone, chrome));
        assert!(usable(window(2700, 100, 800, 450), &with_projector, chrome));
        // Larger than the screen (saved on a bigger one), or with its title bar above it.
        assert!(!usable(window(0, 0, 3000, 1400), &alone, chrome));
        assert!(!usable(window(0, 0, 1700, 1580), &alone, chrome));
        assert!(!usable(window(100, -400, 800, 450), &alone, chrome));
        // Hanging off the right edge with a sliver showing: not enough to grab.
        assert!(!usable(window(2500, 100, 800, 450), &alone, chrome));
    }

    #[test]
    fn output_mode_defaults_off_and_routes_cleanly() {
        assert_eq!(OutputMode::default(), OutputMode::Off);
        assert!(!OutputMode::Off.is_active());
        let monitors = [
            MonitorInfo::new(0, "Laptop", true, 2560, 1600),
            MonitorInfo::new(1, "Projector", false, 1920, 1080).at(2560, 0),
        ];
        let chrome = Chrome::estimate(1.0);
        // Resolume default: even with 2 monitors plugged in, Off produces StageWindow::Hidden.
        assert_eq!(stage_window_for_mode(OutputMode::Off, &monitors, chrome), StageWindow::Hidden);
        assert_eq!(
            stage_window_for_mode(OutputMode::Fullscreen { monitor_index: 1 }, &monitors, chrome),
            StageWindow::Fullscreen { monitor: 1 }
        );
        // Unplugged monitor index reverts cleanly to Hidden.
        assert_eq!(
            stage_window_for_mode(OutputMode::Fullscreen { monitor_index: 5 }, &monitors, chrome),
            StageWindow::Hidden
        );
        // Windowed stage centers on external monitor if available.
        match stage_window_for_mode(OutputMode::Windowed { width: 1280, height: 720 }, &monitors, chrome) {
            StageWindow::Windowed { monitor, area } => {
                assert_eq!(monitor, 1);
                assert!(area.width >= 1280 && area.height >= 720);
            }
            other => panic!("expected windowed stage, got {other:?}"),
        }
    }

    const PROJECTOR: &str = r"\\?\DISPLAY#EPS1234#5&1a2b&0&UID4352#{e6f07b5f}";
    /// The same model on another connector.
    const TWIN: &str = r"\\?\DISPLAY#EPS1234#5&1a2b&0&UID4357#{e6f07b5f}";

    fn display(index: u32, path: Option<&str>) -> MonitorInfo {
        MonitorInfo::new(index, format!(r"\\.\DISPLAY{}", index + 1), false, 1920, 1080)
            .at(1920 * index as i32, 0)
            .with_device_path(path.map(str::to_string))
    }

    fn panel(index: u32) -> MonitorInfo {
        MonitorInfo {
            primary: true,
            ..display(index, Some("panel"))
        }
    }

    const fn fullscreen(monitor_index: u32) -> OutputMode {
        OutputMode::Fullscreen { monitor_index }
    }

    const fn waiting(monitor_index: u32) -> OutputMode {
        OutputMode::Waiting { monitor_index }
    }

    #[test]
    fn a_lost_display_is_waited_for_and_taken_back() {
        let both = [panel(0), display(1, Some(PROJECTOR))];
        let target = StageTarget::of(fullscreen(1), &both);
        let follow = |mode, monitors: &[MonitorInfo]| follow_target(mode, target.as_ref(), monitors);
        assert_eq!(follow(fullscreen(1), &both), fullscreen(1));
        // The cable is bumped: no stage, and never the laptop panel instead.
        assert_eq!(follow(fullscreen(1), &[panel(0)]), waiting(1));
        assert_eq!(follow(waiting(1), &[panel(0)]), waiting(1));
        assert_eq!(
            stage_window_for_mode(waiting(1), &both, Chrome::default()),
            StageWindow::Hidden
        );
        // Back, at its old index or at another one.
        assert_eq!(follow(waiting(1), &both), fullscreen(1));
        let moved = [panel(0), display(1, Some("tv")), display(2, Some(PROJECTOR))];
        assert_eq!(follow(waiting(1), &moved), fullscreen(2));
        // Another display on the same output, even one of the same model, is not it.
        assert_eq!(follow(waiting(1), &[panel(0), display(1, Some("tv"))]), waiting(1));
        assert_eq!(follow(waiting(1), &[panel(0), display(1, Some(TWIN))]), waiting(1));
        // Something on its output that the OS cannot name yet: not taken while waiting, but no
        // reason to close a stage that is up.
        assert_eq!(follow(waiting(1), &[panel(0), display(1, None)]), waiting(1));
        assert_eq!(follow(fullscreen(1), &[panel(0), display(1, None)]), fullscreen(1));
        // Back as the primary display: the controls are there now.
        let primary = MonitorInfo {
            primary: true,
            ..display(0, Some(PROJECTOR))
        };
        assert_eq!(follow(waiting(1), &[primary]), waiting(1));
    }

    #[test]
    fn a_present_display_keeps_the_stage_when_indices_shift() {
        let before = [panel(0), display(1, Some(TWIN)), display(2, Some(PROJECTOR))];
        let target = StageTarget::of(fullscreen(2), &before);
        let follow = |monitors: &[MonitorInfo]| {
            follow_target(fullscreen(2), target.as_ref(), monitors)
        };
        // The twin leaves; then the laptop panel turns up at the stage's old index.
        assert_eq!(follow(&[panel(0), display(1, Some(PROJECTOR))]), fullscreen(1));
        assert_eq!(
            follow(&[display(0, Some(PROJECTOR)), display(1, Some(TWIN)), panel(2)]),
            fullscreen(0)
        );
        // Of two identical models, the one that left was the stage's.
        assert_eq!(follow(&[panel(0), display(1, Some(TWIN))]), waiting(2));
        // The laptop lid closes: the projector becomes the primary with the stage already on it.
        let alone = MonitorInfo {
            primary: true,
            ..display(0, Some(PROJECTOR))
        };
        assert_eq!(follow(&[alone]), fullscreen(0));
    }

    #[test]
    fn a_remembered_display_gets_the_stage_when_it_is_there_and_never_the_controls() {
        let both = [panel(0), display(1, Some(PROJECTOR))];
        let chosen = StageTarget::of(fullscreen(1), &both).expect("the projector");
        let saved = chosen.to_remember().expect("not the primary display");
        assert_eq!(
            StageTarget::of(fullscreen(0), &both).and_then(|panel| panel.to_remember()),
            None,
            "a stage over the controls is not something to start with"
        );

        let target = StageTarget::remembered(&saved);
        let follow = |monitors: &[MonitorInfo]| follow_target(waiting(0), Some(&target), monitors);
        assert_eq!(follow(&both), fullscreen(1));
        assert_eq!(follow(&[panel(0)]), waiting(0), "started before the cable is in");
        assert_eq!(follow(&[panel(0), display(1, Some("tv"))]), waiting(0));
        let only = MonitorInfo {
            primary: true,
            ..display(0, Some(PROJECTOR))
        };
        assert_eq!(follow(&[only]), waiting(0));
    }

    #[test]
    fn an_empty_monitor_list_loses_nothing() {
        let both = [panel(0), display(1, Some(PROJECTOR))];
        let target = StageTarget::of(fullscreen(1), &both);
        let windowed = OutputMode::Windowed {
            width: 1280,
            height: 720,
        };
        for mode in [fullscreen(1), waiting(1), windowed, OutputMode::Off] {
            assert_eq!(follow_target(mode, target.as_ref(), &[]), mode);
        }
    }

    #[test]
    fn an_explicit_choice_cancels_the_wait() {
        let both = [panel(0), display(1, Some(PROJECTOR))];
        let windowed = OutputMode::Windowed {
            width: 1280,
            height: 720,
        };
        for mode in [OutputMode::Off, windowed] {
            assert_eq!(StageTarget::of(mode, &both), None);
            // Not even a target left behind brings the stage back.
            let stale = StageTarget::of(fullscreen(1), &both);
            assert_eq!(follow_target(mode, stale.as_ref(), &both), mode);
        }
        // Another display: from now on that one is followed.
        let tv = [panel(0), display(1, Some("tv"))];
        let target = StageTarget::of(fullscreen(1), &tv);
        let all = [panel(0), display(1, Some(PROJECTOR)), display(2, Some("tv"))];
        assert_eq!(follow_target(fullscreen(1), target.as_ref(), &all), fullscreen(2));
    }

    #[test]
    fn a_display_without_a_device_path_is_known_by_name() {
        let both = [panel(0), display(1, None)];
        let target = StageTarget::of(fullscreen(1), &both);
        assert_eq!(follow_target(fullscreen(1), target.as_ref(), &[panel(0)]), waiting(1));
        assert_eq!(follow_target(waiting(1), target.as_ref(), &both), fullscreen(1));
        // The OS withholds the path for one poll: still the same display.
        let known = StageTarget::of(fullscreen(1), &[panel(0), display(1, Some(PROJECTOR))]);
        assert_eq!(follow_target(fullscreen(1), known.as_ref(), &both), fullscreen(1));
    }

    #[test]
    fn a_stage_the_os_moved_is_put_back_once() {
        let info = display(1, Some(PROJECTOR));
        let home = info.screen();
        assert!(!stage_strayed(home, &info, true, home));
        // Swept onto the laptop panel while the display was away for a moment.
        assert!(stage_strayed(home, &info, false, panel(0).screen()));
        // The display came back at another resolution, with and without the window following.
        let smaller = MonitorInfo {
            width: 1280,
            height: 720,
            ..info.clone()
        };
        assert!(stage_strayed(home, &smaller, true, home));
        assert!(!stage_strayed(home, &smaller, true, smaller.screen()));
        // A window that never fits exactly is not reopened on every poll.
        let odd = Area { height: 1079, ..home };
        assert!(!stage_strayed(home, &info, true, odd));
    }

    #[test]
    fn layer_mix_bypass_and_solo_semantics() {
        let mut mix = LayerMix::default();
        for i in 0..8 {
            assert!(mix.is_active(i));
        }
        mix.bypass[1] = true;
        assert!(mix.is_active(0));
        assert!(!mix.is_active(1));
        assert!(mix.is_active(2));

        // Soloing layer 2 mutes 0 and 3, keeps 2; bypass still overrides solo.
        mix.solo[2] = true;
        assert!(!mix.is_active(0));
        assert!(!mix.is_active(1));
        assert!(mix.is_active(2));
        assert!(!mix.is_active(3));

        mix.bypass[2] = true;
        assert!(!mix.is_active(2));
    }

    #[test]
    fn crossfader_bus_gain_and_panel_layout_roundtrip() {
        let mut mix = LayerMix::default();
        mix.set_bus(0, CrossfaderBus::A);
        mix.set_bus(1, CrossfaderBus::B);
        mix.set_bus(2, CrossfaderBus::Thru);

        // Full A (0.0): A=1, B=0, Thru=1.
        assert!((mix.effective_gain(0, 0.0) - 1.0).abs() < 1e-6);
        assert!((mix.effective_gain(1, 0.0) - 0.0).abs() < 1e-6);
        assert!((mix.effective_gain(2, 0.0) - 1.0).abs() < 1e-6);

        // Center (0.5): linear 50/50 mix on A and B, 1.0 on Thru.
        assert!((mix.effective_gain(0, 0.5) - 0.5).abs() < 1e-6);
        assert!((mix.effective_gain(1, 0.5) - 0.5).abs() < 1e-6);
        assert!((mix.effective_gain(2, 0.5) - 1.0).abs() < 1e-6);

        // Full B (1.0): A=0, B=1, Thru=1.
        assert!((mix.effective_gain(0, 1.0) - 0.0).abs() < 1e-6);
        assert!((mix.effective_gain(1, 1.0) - 1.0).abs() < 1e-6);
        assert!((mix.effective_gain(2, 1.0) - 1.0).abs() < 1e-6);

        // Cycle wraps Thru -> A -> B -> Thru.
        mix.cycle_bus(2);
        assert_eq!(mix.bus[2], CrossfaderBus::A);
        mix.cycle_bus(2);
        assert_eq!(mix.bus[2], CrossfaderBus::B);
        mix.cycle_bus(2);
        assert_eq!(mix.bus[2], CrossfaderBus::Thru);

        // Panel widths/heights persist through format_layouts / parse_layouts.
        let layout = SavedLayout {
            control: None,
            stage: None,
            panels: Some([248, 312, 336]),
        };
        let encoded = format_layouts(&[("test-setup".to_string(), layout)]);
        assert!(encoded.contains("panels=248,312,336"), "{encoded}");
        assert_eq!(parse_layouts(&encoded), vec![("test-setup".to_string(), layout)]);
    }

    #[test]
    fn removing_soloed_layer_never_blacks_out_remaining_layers() {
        let mut mix = LayerMix::default();
        mix.solo[2] = true;
        mix.bypass[1] = true;
        mix.set_bus(2, CrossfaderBus::B);
        assert!(!mix.is_active(0));
        assert!(mix.is_active(2));

        // Removing the soloed layer 2 clears its solo so layer 0 becomes active again.
        mix.remove_layer(2);
        assert!(!mix.has_solo());
        assert!(mix.is_active(0));
        assert!(mix.bypass[1]);

        // Removing layer 0 shifts layer 1's bypass down to index 0.
        mix.remove_layer(0);
        assert!(mix.bypass[0]);
        assert!(!mix.bypass[1]);

        // Clamping to 1 layer clears any out-of-range solo/bypass flags.
        mix.solo[3] = true;
        mix.clamp_layers(1);
        assert!(!mix.has_solo());
    }

    /// "Start show" before the projector is plugged in: the stage waits for any display that is
    /// not the computer's own, and is never put over the controls.
    #[test]
    fn a_show_started_without_a_projector_takes_the_first_one_plugged_in() {
        let panel = MonitorInfo::new(0, r"\\.\DISPLAY1", true, 1920, 1080);
        let hdmi = MonitorInfo::new(1, r"\\.\DISPLAY2", false, 1920, 1080);
        let target = StageTarget::any_external();
        let waiting = OutputMode::Waiting { monitor_index: 1 };
        let alone = [panel.clone()];
        assert!(matches!(
            follow_target(waiting, Some(&target), &alone),
            OutputMode::Waiting { .. }
        ));
        assert_eq!(
            follow_target(waiting, Some(&target), &[panel, hdmi]),
            OutputMode::Fullscreen { monitor_index: 1 }
        );
        assert_eq!(target.to_remember(), None, "no display in particular to remember");
    }

    #[test]
    fn the_projector_is_the_remembered_display_or_the_first_external_one() {
        let monitors = [
            MonitorInfo::new(0, r"\\.\DISPLAY1", true, 1920, 1080),
            MonitorInfo::new(1, r"\\.\DISPLAY2", false, 1920, 1080),
            MonitorInfo::new(2, r"\\.\DISPLAY3", false, 1280, 720),
        ];
        let remembered = |name: &str| crate::settings::RememberedDisplay {
            name: name.to_owned(),
            device_path: None,
        };
        assert_eq!(projector(&monitors, None), Some(1));
        assert_eq!(projector(&monitors, Some(&remembered(r"\\.\DISPLAY3"))), Some(2));
        // Gone, or become the computer's own screen: any other external one will do.
        assert_eq!(projector(&monitors, Some(&remembered(r"\\.\DISPLAY9"))), Some(1));
        assert_eq!(projector(&monitors, Some(&remembered(r"\\.\DISPLAY1"))), Some(1));
        assert_eq!(projector(&monitors[..1], None), None);
    }
}
