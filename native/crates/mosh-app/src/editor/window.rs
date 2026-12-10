//! The control window: the editors' winit window, on its own OpenGL context.
//!
//! **Why OpenGL and not Vulkan.** The stage is a Vulkan device (`mosh-render`, ash) driven by a
//! render thread that presents with FIFO on the stage's swapchain. A second renderer on that
//! device would share its queue and its pacing: a control-window repaint could push a stage frame
//! late, which is the one thing the design forbids ("the control window must cost nothing on
//! stage"). `egui_glow` paints the control window through the desktop OpenGL driver (WGL on
//! Windows) on a context that the Vulkan device cannot see, from the window thread, and only when
//! this module decides a frame is due (up to the monitor's refresh rate, and nothing at all while
//! the performer is not touching it). The alternative in the brief — an ash renderer on its own
//! device and queue — costs a second Vulkan device and a second set of pipelines for the same result.
//!
//! Swap interval is `DontWait`: this window is painted on the same thread that runs the winit
//! event loop, so waiting for vsync here would hold up the stage window's events. The frame limit
//! is [`MAX_PERIOD`] instead.
//!
//! Nothing in here is covered by the crate's tests: windowed runs are coordinator-only
//! (AGENTS.md). The model and the widget tree it paints are tested without a window.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{FullOutput, ViewportId};
use glutin::config::{ConfigTemplateBuilder, GlConfig};
use glutin::context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext, Version};
use glutin::display::GetGlDisplay;
use glutin::prelude::*;
use glutin::surface::{Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::{DisplayBuilder, GlWindow};
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::ActiveEventLoop;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Window, WindowAttributes};

use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::{self, EditorUi};
use crate::monitor::{Chrome, SavedWindow};

/// Fallback control-window frame interval when the display refresh rate is unavailable (60 Hz).
pub const MAX_PERIOD: Duration = Duration::from_millis(16);

/// Detect the current monitor's frame interval (clamped to 30..=240 Hz, defaulting to 60 Hz).
fn monitor_frame_period(window: &Window) -> Duration {
    let mhz = window
        .current_monitor()
        .and_then(|m| m.refresh_rate_millihertz())
        .unwrap_or(60_000)
        .clamp(30_000, 240_000);
    Duration::from_secs_f64(1_000.0 / f64::from(mhz))
}

/// Repaint delays longer than this (including `Duration::MAX`) mean "nothing is pending": the
/// window goes idle instead of waking up later for a frame nothing asked for. Finite timers up to
/// this ceiling (e.g. 4–5 s status-toast auto-dismiss) are scheduled accurately.
const MAX_FINITE_REPAINT_DELAY: Duration = Duration::from_secs(60);

/// Pure, GL-free repaint scheduler for the control window.
///
/// Tracks the monitor's native refresh period separately from any power-profile cap so moving or
/// resizing the control window never erases a Battery/Balanced UI Hz cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintPacer {
    monitor_period: Duration,
    cap_period: Duration,
    last_paint: Option<Instant>,
    next_paint: Option<Instant>,
}

impl PaintPacer {
    pub fn new(monitor_period: Duration, initial_paint: Instant) -> Self {
        Self {
            monitor_period,
            cap_period: Duration::ZERO,
            last_paint: None,
            next_paint: Some(initial_paint),
        }
    }

    /// Effective minimum interval between repaints (`max(monitor_period, cap_period)`).
    pub fn frame_period(&self) -> Duration {
        self.monitor_period.max(self.cap_period)
    }

    /// Update the native refresh interval of the hosting monitor without touching `cap_period`.
    pub fn set_monitor_period(&mut self, monitor_period: Duration) {
        self.monitor_period = monitor_period;
    }

    /// Cap control-window repaint cadence (e.g. Battery / Balanced iGPU power profiles).
    pub fn set_max_hz(&mut self, hz: u32) {
        self.cap_period = Duration::from_secs_f64(1.0 / f64::from(hz.max(1)));
    }

    /// Request a paint at or after `at`, keeping any earlier pending request.
    pub fn request_paint_at(&mut self, at: Instant) {
        self.next_paint = Some(match self.next_paint {
            Some(existing) => existing.min(at),
            None => at,
        });
    }

    /// Ask for an immediate frame at `now`.
    pub fn request_paint(&mut self, now: Instant) {
        self.request_paint_at(now);
    }

    /// Record a completed paint at `now` and schedule the next wake from egui's `repaint_delay`.
    pub fn schedule_after(&mut self, now: Instant, delay: Duration) {
        self.last_paint = Some(now);
        self.next_paint = if delay == Duration::MAX || delay > MAX_FINITE_REPAINT_DELAY {
            None
        } else {
            now.checked_add(delay.max(self.frame_period()))
        };
    }

    /// When the next paint is due, including the effective `frame_period` floor after `last_paint`.
    pub fn next_paint_at(&self) -> Option<Instant> {
        let asked = self.next_paint?;
        Some(match self.last_paint {
            Some(at) => asked.max(at + self.frame_period()),
            None => asked,
        })
    }

    /// Whether a paint should run at `now`.
    pub fn wants_paint(&self, now: Instant) -> bool {
        self.next_paint_at().is_some_and(|at| now >= at)
    }
}

/// The editor's background: `theme::BG`, as the linear floats the clear takes.
const CLEAR: [f32; 4] = [0.063, 0.071, 0.086, 1.0];

/// The control window and everything needed to paint it.
pub struct EditorWindow {
    window: Window,
    egui: egui::Context,
    state: egui_winit::State,
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    painter: egui_glow::Painter,
    pacer: PaintPacer,
    error: Option<String>,
}

impl EditorWindow {
    /// Build the control window and its OpenGL context.
    ///
    /// The window is created through glutin's builder so the config it gets is the one the
    /// context is made with; that is why the shell does not create it with `create_window`.
    ///
    /// `place` is where the window goes: its outer position on the desktop and its client size
    /// (from `crate::monitor`: the plan, or where the performer left it), or `None` to let the
    /// OS decide.
    pub fn new(
        event_loop: &ActiveEventLoop,
        title: &str,
        place: Option<SavedWindow>,
    ) -> Result<EditorWindow, Box<dyn std::error::Error>> {
        let attributes = control_attributes(title, place);
        let template = ConfigTemplateBuilder::new()
            .with_alpha_size(8)
            .with_depth_size(0)
            .with_multisampling(0);
        let (window, gl_config) = DisplayBuilder::new()
            .with_window_attributes(Some(attributes))
            .build(event_loop, template, |configs| {
                // egui anti-aliases its own geometry with feathered triangles; prefer 0x MSAA
                // (fewest samples) so the control window never wastes 8x-16x MSAA fill-rate and
                // VRAM on every UI repaint.
                configs
                    .reduce(|best, config| {
                        if config.num_samples() < best.num_samples() {
                            config
                        } else {
                            best
                        }
                    })
                    .expect("no OpenGL configuration for the control window")
            })?;
        let window = window.ok_or("the platform created no control window")?;

        let raw = window.window_handle()?.as_raw();
        if let Some(win_handle) = crate::win::WindowHandle::from_raw(raw) {
            crate::win::enable_dark_titlebar(win_handle.hwnd);
        }
        let context_attributes = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .build(Some(raw));
        let display = gl_config.display();
        // Ask for GL 3.3 (what egui_glow's shaders assume on desktop); a driver that cannot give
        // it may still give a context the painter accepts, and a failure here is logged by the
        // shell rather than ending a set.
        let not_current = unsafe { display.create_context(&gl_config, &context_attributes) }
            .or_else(|_| {
                let plain = ContextAttributesBuilder::new().build(Some(raw));
                unsafe { display.create_context(&gl_config, &plain) }
            })?;
        let surface_attributes = window
            .build_surface_attributes(SurfaceAttributesBuilder::<WindowSurface>::new())?;
        let surface = unsafe { display.create_window_surface(&gl_config, &surface_attributes)? };
        let context = not_current.make_current(&surface)?;
        // Never block the event loop thread on a swapchain: see the module docs.
        surface.set_swap_interval(&context, SwapInterval::DontWait)?;

        let gl = unsafe {
            glow::Context::from_loader_function_cstr(|name| display.get_proc_address(name))
        };
        let painter = egui_glow::Painter::new(Arc::new(gl), "", None, true)?;

        let egui = egui::Context::default();
        theme::apply(&egui);
        let state = egui_winit::State::new(
            egui.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(painter.max_texture_side()),
        );

        let monitor_period = monitor_frame_period(&window);
        Ok(EditorWindow {
            window,
            egui,
            state,
            surface,
            context,
            painter,
            pacer: PaintPacer::new(monitor_period, Instant::now()),
            error: None,
        })
    }

    pub fn window(&self) -> &Window {
        &self.window
    }

    /// Frame interval matching the current monitor's refresh rate and power-profile cap.
    pub fn frame_period(&self) -> Duration {
        self.pacer.frame_period()
    }

    /// Cap control-window repaint cadence under Battery / Balanced iGPU power profiles.
    pub fn set_max_hz(&mut self, hz: u32) {
        self.pacer.set_max_hz(hz);
    }

    /// Detected refresh rate of the monitor hosting the control window, in Hz.
    pub fn refresh_hz(&self) -> u32 {
        let secs = self.pacer.frame_period().as_secs_f64().max(1.0 / 240.0);
        (1.0 / secs).round().clamp(30.0, 240.0) as u32
    }

    /// The egui context, for the shell to hand pictures to (thumbnails, the stage preview).
    pub fn ctx(&self) -> &egui::Context {
        &self.egui
    }

    /// Bring the control window back in front (after the stage leaves fullscreen).
    pub fn bring_to_front(&self) {
        if self.window.is_minimized().unwrap_or(false) {
            self.window.set_minimized(false);
        }
        self.window.focus_window();
    }

    /// Whether the window is minimised: it paints nothing and asks for no preview.
    pub fn is_hidden(&self) -> bool {
        self.hidden()
    }

    /// What the window's frame adds to its client area, measured on the real window.
    pub fn chrome(&self) -> Chrome {
        let (outer, inner) = (self.window.outer_size(), self.window.inner_size());
        Chrome {
            width: outer.width.saturating_sub(inner.width),
            height: outer.height.saturating_sub(inner.height),
        }
    }

    /// Where the window is now, in the form it can be put back in. `None` while it is
    /// minimised or maximised: neither is a place worth remembering.
    pub fn placement(&self) -> Option<SavedWindow> {
        if self.hidden() || self.window.is_maximized() {
            return None;
        }
        let position = self.window.outer_position().ok()?;
        let size = self.window.inner_size();
        (size.width > 0 && size.height > 0).then_some(SavedWindow {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        })
    }

    /// Move and size the window.
    pub fn place(&self, place: SavedWindow) {
        self.window
            .set_outer_position(PhysicalPosition::new(place.x, place.y));
        let _ = self
            .window
            .request_inner_size(PhysicalSize::new(place.width, place.height));
    }

    /// Ask for a frame (after a window event, a status line, or an applied command).
    pub fn request_paint(&mut self, now: Instant) {
        self.pacer.request_paint(now);
    }

    /// Schedule a deferred paint at or after `at` (e.g. rate-limited status updates).
    pub fn request_paint_at(&mut self, at: Instant) {
        self.pacer.request_paint_at(at);
    }

    /// Whether a frame should be painted now: something asked for one, the monitor refresh limit
    /// since the last one has passed, and the window is on screen.
    ///
    /// A minimised control window paints nothing at all (the design's "can be hidden during a
    /// set"): every event is still handled, so restoring it paints the current state.
    pub fn wants_paint(&self, now: Instant) -> bool {
        !self.hidden() && self.pacer.wants_paint(now)
    }

    /// When the window next wants a frame, including the monitor refresh floor, if anything is
    /// pending.
    pub fn next_paint_at(&self) -> Option<Instant> {
        if self.hidden() {
            return None;
        }
        self.pacer.next_paint_at()
    }

    fn hidden(&self) -> bool {
        self.window.is_minimized().unwrap_or(false)
    }

    /// Forward one window event to egui. Returns whether egui used it (so the shell does not also
    /// treat a typed `1` as a mode key).
    pub fn on_window_event(&mut self, event: &WindowEvent) -> bool {
        if matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
        ) {
            self.pacer.set_monitor_period(monitor_frame_period(&self.window));
        }
        if let WindowEvent::Resized(size) = event
            && size.width > 0
            && size.height > 0
        {
            self.window.resize_surface(&self.surface, &self.context);
        }
        let response = self.state.on_window_event(&self.window, event);
        let scale_changed = matches!(event, WindowEvent::ScaleFactorChanged { .. });
        if scale_changed {
            let size = self.window.inner_size();
            if size.width > 0 && size.height > 0 {
                self.window.resize_surface(&self.surface, &self.context);
            }
        }
        if response.repaint || scale_changed {
            self.request_paint(Instant::now());
        }
        response.consumed
    }

    /// Build one frame of widgets, paint it and return the commands the performer asked for.
    pub fn draw(&mut self, state: &mut EditorUi, model: &EditorModel) -> Vec<Command> {
        let input = self.state.take_egui_input(&self.window);
        let mut commands = Vec::new();
        let output = self.egui.run_ui(input, |root| {
            commands = ui::draw(root, state, model);
        });
        self.paint(output);
        commands
    }

    fn paint(&mut self, output: FullOutput) {
        let FullOutput {
            platform_output,
            shapes,
            textures_delta,
            pixels_per_point,
            viewport_output,
            ..
        } = output;
        self.state.handle_platform_output(&self.window, platform_output);

        let primitives = self.egui.tessellate(shapes, pixels_per_point);
        let size = self.window.inner_size();
        let screen = [size.width.max(1), size.height.max(1)];
        self.painter.clear(screen, CLEAR);
        // The painter drains the delta as it uploads, which is why it is passed by `&mut` and not
        // copied: a `TexturesDelta` dropped with unapplied deltas panics (by design).
        let mut textures_delta = textures_delta;
        self.painter.paint_and_update_textures(
            screen,
            pixels_per_point,
            &primitives,
            &mut textures_delta,
        );
        if let Err(error) = self.surface.swap_buffers(&self.context) {
            self.error = Some(format!("control window swap: {error}"));
        }

        let now = Instant::now();
        // egui asks for another frame when it is animating, a cursor is blinking, or a finite
        // status-toast timer is pending; the effective refresh floor keeps a busy editor from
        // spinning faster than the display or power cap.
        let delay = viewport_output
            .get(&ViewportId::ROOT)
            .map_or(self.pacer.frame_period(), |viewport| viewport.repaint_delay);
        self.pacer.schedule_after(now, delay);
    }

    /// The last painting failure, once, for the shell to log.
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }
}

impl Drop for EditorWindow {
    fn drop(&mut self) {
        // The painter's buffers belong to this context: make it current before they are deleted.
        let _ = self.context.make_current(&self.surface);
        self.painter.destroy();
    }
}

/// Kept out of `new` so the text does not fight the GL setup.
fn control_attributes(title: &str, place: Option<SavedWindow>) -> WindowAttributes {
    let mut attributes = Window::default_attributes()
        .with_title(title)
        .with_min_inner_size(LogicalSize::new(800.0, 560.0));
    if let Some(icon) = crate::icon::window_icon() {
        attributes = attributes.with_window_icon(Some(icon));
    }
    match place {
        Some(place) => attributes
            .with_inner_size(PhysicalSize::new(place.width, place.height))
            .with_position(PhysicalPosition::new(place.x, place.y)),
        None => attributes.with_inner_size(LogicalSize::new(1280.0, 800.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_change_preserves_battery_30hz_cap_on_120hz_monitor() {
        let t0 = Instant::now();
        let period_60hz = Duration::from_secs_f64(1.0 / 60.0);
        let period_120hz = Duration::from_secs_f64(1.0 / 120.0);
        let period_30hz = Duration::from_secs_f64(1.0 / 30.0);

        let mut pacer = PaintPacer::new(period_60hz, t0);
        assert_eq!(pacer.frame_period(), period_60hz);

        // Battery profile caps UI repaints at 30 Hz.
        pacer.set_max_hz(30);
        assert_eq!(pacer.frame_period(), period_30hz);

        // Moving or resizing onto a 120 Hz monitor must not erase the 30 Hz cap.
        pacer.set_monitor_period(period_120hz);
        assert_eq!(pacer.frame_period(), period_30hz);

        // A paint at t0 with immediate repaint still respects the 30 Hz floor.
        pacer.schedule_after(t0, Duration::ZERO);
        assert_eq!(pacer.next_paint_at(), Some(t0 + period_30hz));
        assert!(!pacer.wants_paint(t0 + period_120hz));
        assert!(pacer.wants_paint(t0 + period_30hz));
    }

    #[test]
    fn finite_toast_delay_schedules_next_paint_while_max_sets_idle() {
        let t0 = Instant::now();
        let period_60hz = Duration::from_secs_f64(1.0 / 60.0);
        let mut pacer = PaintPacer::new(period_60hz, t0);

        // A 4.0 s status-toast auto-dismiss delay must schedule a wake instead of being dropped.
        let toast_delay = Duration::from_secs(4);
        pacer.schedule_after(t0, toast_delay);
        assert_eq!(pacer.next_paint_at(), Some(t0 + toast_delay));
        assert!(!pacer.wants_paint(t0 + Duration::from_secs(3)));
        assert!(pacer.wants_paint(t0 + toast_delay));

        // Duration::MAX (or delays > 60 s) put the pacer into idle (`None`).
        pacer.schedule_after(t0 + toast_delay, Duration::MAX);
        assert_eq!(pacer.next_paint_at(), None);
        assert!(!pacer.wants_paint(t0 + Duration::from_secs(10)));

        pacer.schedule_after(t0 + toast_delay, Duration::from_secs(61));
        assert_eq!(pacer.next_paint_at(), None);

        // Deferred status paint schedules a wake and does not delay an earlier request.
        let deferred = t0 + Duration::from_secs(5);
        pacer.request_paint_at(deferred);
        assert_eq!(pacer.next_paint_at(), Some(deferred));
        let earlier = t0 + Duration::from_millis(4200);
        pacer.request_paint_at(earlier);
        assert_eq!(pacer.next_paint_at(), Some(earlier));
    }
}
