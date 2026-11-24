//! The window shell: two windows and one render thread.
//!
//! The design's shape, once:
//!
//! - the **stage** window never shows UI. With a second monitor it is borderless fullscreen
//!   there. On a single screen it is an ordinary window *beside* the control window, so the
//!   controls are never covered; `F11` (in either window) takes it in and out of fullscreen, and
//!   `Esc` on the stage leaves fullscreen and brings the control window to the front.
//!   `crate::monitor::window_plan` decides both windows' places.
//! - the **control** window is the editor: its own winit window on its own OpenGL context
//!   (`crate::editor`), painted only when something changes and at most 30 times a second, so it
//!   costs the stage nothing while the performer is not touching it. Closing it quits the app.
//! - the control window's two pictures of the show, the **stage preview** and the **clip
//!   thumbnails**, ride in the stage's own frames and are sent over as bytes (`crate::preview`):
//!   no wait on the render thread, at most one thumbnail per frame, the preview only while the
//!   control window is on screen and showing it.
//! - the **render thread** owns the analysis, the show and the GPU. It presents with a FIFO
//!   swapchain, so the frame loop blocks on the display and never busy-waits.
//!
//! Nothing here is exercised by the crate's tests: windowed runs are coordinator-only on the
//! reference machine (AGENTS.md). The decisions it implements are unit-tested in `core`,
//! `monitor` and `budget`.
//!
//! Recovery, in the order it is tried: a render error rebuilds the stage (surface and swapchain);
//! if that fails the device is recreated together with the visuals; if that fails too the app
//! keeps ticking and tries again a second later. No dialog, no exit, no panic: a set must survive
//! a monitor unplug, a device reset or a driver restart.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mosh_core::{
    AnalysisFrame, BlendMode, Clip, ClipId, ControlEvent, Layer, LayerKind, MidiBinding, Project,
    RenderPlan, ShowMode,
};
use mosh_render::{
    AsyncReadback, BlockFormat, CompositeTarget, Compositor, FramePacer, FrameRecorder, Gpu,
    GpuPreference, LayerTarget, OutputImage, Readback, RenderError, Stage, WaitTimer,
};
use mosh_video::VideoRecorder;
use mosh_video::hap::HapTextureFormat;
use mosh_visuals::stack::{Stack, StackLayer};
use mosh_visuals::{LayerSlot, Visuals};
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::monitor::MonitorHandle;
use winit::platform::windows::MonitorHandleExtWindows;
use winit::raw_window_handle::HasWindowHandle;
use winit::window::{Fullscreen, Window, WindowId};

use crate::budget::{BudgetWatch, WARMUP_FRAMES};
use crate::core::{AppCore, Lamps, Status, default_project, window_title};
use crate::editor::model::Command as EditorCommand;
use crate::editor::ui::{AlsSummary, BrowserTab, StageDisplay, StageInfo, UiAction};
use crate::editor::{EditorModel, EditorUi, EditorWindow};
use crate::monitor::{
    Area, Chrome, LayerMix, MasterMix, MonitorInfo, MonitorSource, OutputMode, SavedLayout,
    SavedWindow, StageWindow, control_plan_standalone, format_layouts, parse_layouts, recall,
    remember, setup_key, stage_window_for_mode, usable,
};
use crate::preview::{
    PREVIEW_FPS, PREVIEW_WIDTH, PREVIEW_WIDTH_COMPACT, Picture, PreviewClock, THUMB_SIZE,
    ThumbQueue, ThumbRequest, has_thumbnail, preview_size, thumb_frame,
};
use crate::shaders_watch::ShaderWatcher;
use crate::song::{SongDeck, SongState};
use crate::virtual_out::{SHM_NAME, VirtualOutput};
use crate::win::WindowHandle;

/// How often the monitor list is re-read, so an unplugged or replugged stage is noticed without
/// the human touching anything.
const MONITOR_CHECK: Duration = Duration::from_secs(2);
/// Stats are sent to the window thread at this rate.
const STATUS_INTERVAL: Duration = Duration::from_millis(100);
/// How often the control window repaints for a changed status: ten times a second moves the
/// playhead and the meters smoothly enough to read, and an unchanged status paints nothing.
const STATUS_PAINT: Duration = Duration::from_millis(100);
/// Backoff after a failed rebuild.
const RETRY_AFTER: Duration = Duration::from_millis(500);
/// How often the same render error is logged again.
const ERROR_REPEAT: Duration = Duration::from_secs(10);
/// The tick when there is nothing to present, in place of a vsync wait.
const IDLE_TICK: Duration = Duration::from_millis(16);
/// Default offscreen render resolution when no secondary stage window is attached.
const OFFSCREEN_SIZE: (u32, u32) = (1280, 720);
/// Recording & shared-memory virtual output resolution (even dimensions for H.264 4:2:0).
const EXPORT_SIZE: (u32, u32) = (1280, 720);

/// The renderer and every target it needs, rebuilt as a unit.
///
/// Field order is the drop order: `mosh-render` says targets, pipelines and the compositor keep a
/// clone of the device handle and must be dropped before the `Gpu`, so the device is last.
struct Scene {
    stage: Option<Stage>,
    /// Offscreen composite + async readbacks used when `stage` is `None` (`OutputMode::Off`).
    offscreen_compositor: Option<Compositor>,
    offscreen_out: Option<OutputImage>,
    offscreen_preview: Option<AsyncReadback>,
    offscreen_capture: Option<AsyncReadback>,
    offscreen_capture_ready: VecDeque<Readback>,
    /// The whole stack composited, when the show has an Adjustment or a Mask layer: the stack
    /// writes it and the stage presents it as one layer. Output-sized; dropped on a resize.
    stacked: Option<LayerTarget>,
    /// Adjustment and Mask layers (`mosh_visuals::stack`): allocates nothing until a show has one.
    stack: Stack,
    slots: Vec<LayerSlot>,
    /// Where a clip thumbnail is drawn (`crate::preview`), built on first use.
    thumb: Option<LayerTarget>,
    /// Scratch targets for live solo auditioning when `MonitorSource::SelectedClip` is on an idle clip.
    clip_preview: Option<LayerTarget>,
    clip_preview_fx: Option<LayerTarget>,
    visuals: Option<Visuals>,
    /// The internal size `visuals` was built for.
    visuals_size: (u32, u32),
    gpu: Option<Gpu>,
    out: (u32, u32),
}

impl Scene {
    /// A device, the visuals and one slot per layer. The stage is attached separately, because a
    /// surface can fail while the show is perfectly able to keep drawing.
    fn new(out: (u32, u32), layers: &[Layer]) -> Result<Scene, RenderError> {
        // The reference machine's integrated GPU is the one the design budgets against. A machine
        // without one (a development desktop) still runs the show on its only GPU, on a path that
        // is never the reference: the log says so, once.
        let gpu = match Gpu::new(GpuPreference::Integrated) {
            Ok(gpu) => gpu,
            Err(error) => {
                static LOGGED: std::sync::Once = std::sync::Once::new();
                LOGGED.call_once(|| {
                    eprintln!(
                        "ilanaVisual: integrated GPU unavailable ({error}); falling back to the discrete GPU"
                    )
                });
                Gpu::new(GpuPreference::Discrete)?
            }
        };
        let (w, h) = internal_size(out, 0.5);
        let visuals = Visuals::new(&gpu, w, h)?;
        let mut scene = Scene {
            stage: None,
            offscreen_compositor: None,
            offscreen_out: None,
            offscreen_preview: None,
            offscreen_capture: None,
            offscreen_capture_ready: VecDeque::new(),
            stacked: None,
            stack: Stack::new(),
            slots: Vec::with_capacity(layers.len()),
            thumb: None,
            clip_preview: None,
            clip_preview_fx: None,
            visuals: Some(visuals),
            visuals_size: (w, h),
            gpu: Some(gpu),
            out,
        };
        scene.rebuild_slots(layers);
        Ok(scene)
    }

    fn gpu(&self) -> Result<&Gpu, RenderError> {
        self.gpu
            .as_ref()
            .ok_or_else(|| RenderError::Stage("no device".into()))
    }

    fn rebuild_slots(&mut self, layers: &[Layer]) {
        let gpu = match self.gpu.as_ref() {
            Some(gpu) => gpu,
            None => return,
        };
        self.slots.clear();
        for (index, layer) in layers.iter().enumerate() {
            let (w, h) = internal_size(self.out, layer.internal_scale);
            self.slots.push(LayerSlot::new(gpu, index, w, h));
            // The new targets are cleared to black, so a mosh layer's feedback buffer - the
            // readable image of the layer's own `post[0]` - no longer holds its last picture.
            // `Visuals` (and so `MoshPass`) survives a resize that keeps the internal size, and
            // its `valid` flag would still say the buffer was there. Forget it layer by layer, so
            // a rebuild cannot leave the mosh carrying black.
            //
            // With today's `LayerSlot` this is belt and braces: a fresh slot has `last_clip: None`,
            // so the next `draw_layer` sees a clip change and takes an I-frame anyway
            // (`shell::tests::rebuilding_the_slots_forgets_the_mosh_buffer` passes either way).
            // It is here so the invariant does not depend on that accident.
            if let Some(visuals) = self.visuals.as_mut() {
                visuals.mosh.invalidate(index);
            }
        }
    }

    /// Resize the layer stack. The device and the window survive; only targets are rebuilt.
    /// Returns `true` when `Visuals` was freshly created (requiring custom shaders to be recompiled).
    fn rescale(&mut self, out: (u32, u32), layers: &[Layer]) -> Result<bool, RenderError> {
        let gpu = self.gpu()?;
        let (w, h) = internal_size(out, 0.5);
        // The visuals (every pipeline, the fluid and mosh targets) are rebuilt only when their
        // size changes. Starting up used to build them twice (once for the window's size, once
        // more when the swapchain reported the same size), which was most of the first second.
        let mut rebuilt_visuals = false;
        if self.visuals.is_none() || self.visuals_size != (w, h) {
            // Build the new visuals before dropping the old ones: if this fails the old scene
            // is still intact and the next frame can try again.
            let visuals = Visuals::new(gpu, w, h)?;
            self.visuals = Some(visuals);
            self.visuals_size = (w, h);
            rebuilt_visuals = true;
        }
        self.out = out;
        self.offscreen_out = None;
        self.stacked = None;
        self.rebuild_slots(layers);
        if let Some(stage) = self.stage.as_mut() {
            stage.resize(out.0, out.1);
        }
        Ok(rebuilt_visuals)
    }

    /// Rebuild the surface and the swapchain on `handle`.
    fn attach_stage(&mut self, handle: WindowHandle, monitor: Option<u32>) -> Result<(), RenderError> {
        // Drop the old stage before asking for a new one: a lost surface usually means the window
        // moved to another monitor.
        self.stage = None;
        let gpu = self.gpu()?;
        let raw = handle.raw().ok_or(RenderError::UnsupportedWindow)?;
        let stage = Stage::new(gpu, raw, monitor.map(mosh_render::MonitorId))?;
        let extent = stage.extent();
        if extent[0] > 0 && extent[1] > 0 {
            self.out = (extent[0], extent[1]);
        }
        self.stage = Some(stage);
        Ok(())
    }

    fn detach_stage(&mut self) {
        self.stage = None;
    }
}

/// The internal render size of a layer: the output size times its scale, never zero.
fn internal_size(out: (u32, u32), scale: f32) -> (u32, u32) {
    let scale = scale.clamp(0.125, 1.0);
    (
        ((out.0 as f32 * scale) as u32).max(16),
        ((out.1 as f32 * scale) as u32).max(16),
    )
}

/// The texture format a HAP plane uploads as.
fn block_format(format: HapTextureFormat) -> BlockFormat {
    match format {
        HapTextureFormat::Bc1 => BlockFormat::Bc1,
        HapTextureFormat::Bc3 => BlockFormat::Bc3,
        HapTextureFormat::Bc3YCoCg => BlockFormat::Bc3YCoCg,
        HapTextureFormat::Bc4Alpha => BlockFormat::Bc4,
    }
}

/// Video for overlay layers, opened on first use and reloaded if a clip's path changes.
#[derive(Default)]
struct VideoBank {
    sources: BTreeMap<u32, (String, mosh_video::VideoSource)>,
    failed: BTreeMap<u32, String>,
}

impl VideoBank {
    fn frame_for(&mut self, clip: &Clip, t_s: f64) -> Option<&mosh_video::VideoFrame> {
        let path = clip.video.as_ref()?;
        let needs_open = self
            .sources
            .get(&clip.id)
            .is_none_or(|(loaded_path, _)| loaded_path != path);
        if needs_open {
            self.sources.remove(&clip.id);
            if self.failed.get(&clip.id).is_some_and(|p| p == path) {
                return None;
            }
            self.failed.remove(&clip.id);
            match mosh_video::VideoSource::open(path) {
                Ok(source) => {
                    self.sources.insert(clip.id, (path.clone(), source));
                }
                Err(error) => {
                    eprintln!("ilanaVisual: overlay video {} ({path}): {error}", clip.id);
                    self.failed.insert(clip.id, path.clone());
                    return None;
                }
            }
        }
        self.sources.get_mut(&clip.id)?.1.frame_at(t_s)
    }

    /// Release decoders for clips that were removed or pointed to a different file.
    fn retain_clips(&mut self, clips: &[Clip]) {
        self.sources.retain(|id, (path, _)| {
            clips
                .iter()
                .find(|c| c.id == *id)
                .and_then(|c| c.video.as_ref())
                .is_some_and(|cur| cur == path)
        });
        self.failed.retain(|id, path| {
            clips
                .iter()
                .find(|c| c.id == *id)
                .and_then(|c| c.video.as_ref())
                .is_some_and(|cur| cur == path)
        });
    }
}

/// What one presented frame measured, and the pictures that came back with it.
struct Outcome {
    cpu_ms: f32,
    gpu_ms: f32,
    surface_lost: bool,
    /// A preview picture recorded two frames ago.
    preview: Option<Picture>,
    /// Thumbnails recorded two frames ago, by key.
    thumbs: Vec<(u64, Picture)>,
    /// The thumbnail asked for this frame could not be drawn.
    thumb_failed: Option<u64>,
}

/// The control window's pictures a frame is asked to take along.
#[derive(Default)]
struct Pictures {
    /// Blit the presented image into the preview (or full 720p export readback when `export` is true).
    preview: bool,
    /// Full-resolution 720p readback active for MP4 recording and/or shared-memory virtual output.
    export: bool,
    /// Target width for the live UI preview (`PREVIEW_WIDTH_COMPACT` or `PREVIEW_WIDTH`).
    preview_width: u32,
    /// Draw this clip thumbnail at the end of the frame.
    thumb: Option<ThumbRequest>,
}

/// Draw every visible layer of `plan` and present the result (either to the attached stage swapchain
/// or to the offscreen composite image when `OutputMode::Off`). `frame_start` is when the frame's
/// CPU work began, so `cpu_ms` covers analysis, the show and the recording but not the vsync wait.
#[allow(clippy::too_many_arguments)]
fn render_frame(
    scene: &mut Scene,
    plan: &RenderPlan,
    analysis: &AnalysisFrame,
    t: f32,
    frame_start: Instant,
    videos: &mut VideoBank,
    project: &Project,
    pictures: Pictures,
    master: MasterMix,
    layer_mix: LayerMix,
    selected_clip: Option<ClipId>,
    hold_refresh: bool,
) -> Result<Outcome, RenderError> {
    let Some(gpu) = scene.gpu.as_ref() else {
        return Err(RenderError::Stage("no device".into()));
    };

    // One slot per layer, with at least as many as the plan draws.
    while scene.slots.len() < plan.layers.len() {
        let index = scene.slots.len();
        let (w, h) = internal_size(scene.out, 0.5);
        scene.slots.push(LayerSlot::new(gpu, index, w, h));
    }

    // What each layer is: an Adjustment or a Mask changes how the stack is composited.
    let kinds: Vec<LayerKind> = plan
        .layers
        .iter()
        .map(|state| {
            project
                .session
                .layers
                .get(state.layer)
                .map_or(LayerKind::Visualizer, |layer| layer.kind)
        })
        .collect();

    let master_alpha = if master.blackout {
        0.0
    } else {
        master.opacity.clamp(0.0, 1.0)
    };

    // Selected-clip monitor tap: if the monitor is in SelectedClip mode and the selected clip is
    // live on a visual layer, tap that layer's target directly instead of the final Program mix
    // (unless MP4 recording or Virtual Output is active, which always captures clean Program output).
    let preview_source_idx: Option<usize> =
        if !pictures.export && master.monitor_source == MonitorSource::SelectedClip {
            selected_clip.and_then(|clip_id| {
                plan.layers
                    .iter()
                    .enumerate()
                    .find(|(idx, state)| {
                        state.clip == Some(clip_id) && kinds[*idx] != LayerKind::Adjustment
                    })
                    .map(|(idx, _)| idx)
            })
        } else {
            None
        };

    // Visibility culling: skip scene shaders, fluid, mosh, FX, and media uploads for any layer
    // whose effective opacity is 0 (Master Blackout, Bypass, Solo-muted, Crossfader-faded, or
    // 0% opacity), unless it is tapped as the SelectedClip monitor or masks a visible layer above.
    let layer_count = plan.layers.len();
    let eff_opacities: Vec<f32> = plan
        .layers
        .iter()
        .enumerate()
        .map(|(index, state)| {
            let gain = layer_mix.effective_gain(index, master.crossfader);
            (state.opacity * gain).clamp(0.0, 1.0)
        })
        .collect();
    let mut visible = vec![false; layer_count];
    for index in 0..layer_count {
        if Some(index) == preview_source_idx {
            visible[index] = true;
            continue;
        }
        if master_alpha <= 0.0 {
            continue;
        }
        if matches!(kinds[index], LayerKind::Visualizer | LayerKind::Overlay)
            && eff_opacities[index] > 0.0
            && plan.layers[index].visualizer.is_some()
        {
            visible[index] = true;
        }
    }
    // A Mask layer only needs to draw if the picture layer directly above it is visible.
    for index in 0..layer_count {
        if kinds[index] == LayerKind::Mask
            && index + 1 < layer_count
            && visible[index + 1]
            && matches!(kinds[index + 1], LayerKind::Visualizer | LayerKind::Overlay)
        {
            visible[index] = true;
        }
    }

    let stacked = master_alpha > 0.0
        && kinds.iter().enumerate().any(|(i, kind)| match kind {
            LayerKind::Adjustment => eff_opacities[i] > 0.0,
            LayerKind::Mask => visible[i],
            _ => false,
        });

    // Media goes into a visible layer before it is drawn. Frozen while Master HOLD is active.
    if !master.hold
        && let Some(visuals) = scene.visuals.as_mut()
    {
        for (index, state) in plan.layers.iter().enumerate() {
            if !visible[index] {
                continue;
            }
            let Some(clip_id) = state.clip else { continue };
            let Some(clip) = project.clips.iter().find(|clip| clip.id == clip_id) else {
                continue;
            };
            let media = clip.video.as_deref().unwrap_or("");
            match state.visualizer.as_deref() {
                Some("overlay") => {
                    let Some(video) = videos.frame_for(clip, analysis.time_s) else {
                        continue;
                    };
                    match video.hap() {
                        Some(hap) => {
                            let Some(format) = hap.format.map(block_format) else {
                                continue;
                            };
                            if !visuals.overlay.hap_supported() {
                                continue;
                            }
                            let alpha = hap.alpha.as_ref().map(|plane| plane.data.as_slice());
                            visuals.overlay.set_hap_frame(
                                gpu, index, video.w, video.h, format, &hap.data, alpha,
                            )?;
                        }
                        None => {
                            visuals
                                .overlay
                                .set_frame(gpu, index, video.w, video.h, &video.bgra)?;
                        }
                    }
                }
                Some("camera") => {
                    let device = media.strip_prefix("camera:").unwrap_or("").trim();
                    visuals
                        .camera
                        .set_source(index, (!device.is_empty()).then_some(device));
                }
                Some("text") => {
                    let words = media.strip_prefix("text:").unwrap_or("");
                    visuals.text.set_text(gpu, index, words);
                }
                _ => {}
            }
        }
    }

    let mut recorder = FrameRecorder::new(gpu);
    let mut recorded_draws = false;
    {
        let Some(visuals) = scene.visuals.as_mut() else {
            return Err(RenderError::Stage("no visuals".into()));
        };
        if !master.hold {
            for (index, state) in plan.layers.iter().enumerate() {
                if !visible[index] || kinds[index] == LayerKind::Adjustment {
                    continue;
                }
                visuals.draw_layer(&mut recorder, &mut scene.slots[index], state, analysis, t)?;
                recorded_draws = true;
            }
        }
        if !stacked && master_alpha > 0.0 {
            for (index, state) in plan.layers.iter().enumerate() {
                let opacity = (eff_opacities[index] * master_alpha).clamp(0.0, 1.0);
                if opacity <= 0.0 || !matches!(kinds[index], LayerKind::Visualizer | LayerKind::Overlay)
                {
                    continue;
                }
                recorder.layer(scene.slots[index].output(), state.blend, opacity);
            }
        }
    }
    // Wall time of the stack's composite, which is mostly waiting for the GPU (the layers, then
    // the adjustment's own passes): it is counted as GPU time, not as render-thread work.
    let mut stack_ms = 0.0f32;
    if stacked {
        let out = scene.out;
        let frozen = master.hold && !hold_refresh && scene.stacked.is_some();
        let target = scene
            .stacked
            .get_or_insert_with(|| LayerTarget::new(gpu, out.0, out.1));
        if !frozen {
            let flow = scene
                .visuals
                .as_ref()
                .and_then(|visuals| visuals.fluid.velocity());
            let layers: Vec<StackLayer<'_>> = plan
                .layers
                .iter()
                .enumerate()
                .map(|(index, state)| {
                    StackLayer::new(
                        &scene.slots[index],
                        kinds[index],
                        state.blend,
                        eff_opacities[index],
                        state,
                    )
                })
                .collect();
            let composed = Instant::now();
            scene.stack.compose(
                recorder,
                flow,
                &layers,
                CompositeTarget::Layer(target),
                analysis,
                t,
            )?;
            stack_ms = composed.elapsed().as_secs_f32() * 1_000.0;
            recorder = FrameRecorder::new(gpu);
            recorded_draws = false;
        }
        recorder.layer(target, BlendMode::Normal, master_alpha);
    }

    // Live audition for `MonitorSource::SelectedClip` when the selected clip isn't currently live
    // on any layer: renders the clip + its FX chain at preview resolution into a scratch target so
    // the performer can preview & tweak any clip before launching it on stage.
    const AUDITION_LAYER: usize = 8;
    let mut audition_used_fx = false;
    let mut audition_drawn = false;
    if !pictures.export
        && master.monitor_source == MonitorSource::SelectedClip
        && preview_source_idx.is_none()
        && let Some(clip) = selected_clip.and_then(|id| project.clips.iter().find(|c| c.id == id))
    {
        let audition_size = (PREVIEW_WIDTH_COMPACT, PREVIEW_WIDTH_COMPACT * 9 / 16);
        let dst = scene
            .clip_preview
            .get_or_insert_with(|| LayerTarget::new_single(gpu, audition_size.0, audition_size.1));
        if let Some(visuals) = scene.visuals.as_mut() {
            let level = analysis.level.clamp(1, 4);
            let pulse = mosh_show::mapping::beat_pulse(analysis.beat_phase);
            let p = mosh_show::mapping::resolve_params_modulated(
                clip,
                level,
                pulse,
                &clip.params.p,
                analysis,
            );
            let params = mosh_core::ClipParams {
                p,
                palette: clip.params.palette,
                seed: clip.params.seed,
            };
            let media = clip.video.as_deref().unwrap_or("");
            let draw_ok = match clip.visualizer.as_str() {
                "fluid" => visuals.fluid.draw(&mut recorder, dst, analysis, &params, t).is_ok(),
                "particles" => visuals
                    .particles
                    .draw(&mut recorder, AUDITION_LAYER, dst, analysis, &params, t)
                    .is_ok(),
                "text" => {
                    let words = media.strip_prefix("text:").unwrap_or("");
                    visuals.text.set_text(gpu, AUDITION_LAYER, words);
                    visuals
                        .text
                        .draw(&mut recorder, AUDITION_LAYER, dst, analysis, &params, t)
                        .is_ok()
                }
                "camera" => {
                    let device = media.strip_prefix("camera:").unwrap_or("").trim();
                    visuals
                        .camera
                        .set_source(AUDITION_LAYER, (!device.is_empty()).then_some(device));
                    visuals
                        .camera
                        .draw(&mut recorder, AUDITION_LAYER, dst, &params)
                        .is_ok()
                }
                "overlay" => {
                    if let Some(video) = videos.frame_for(clip, analysis.time_s) {
                        match video.hap() {
                            Some(hap) if visuals.overlay.hap_supported() => {
                                if let Some(format) = hap.format.map(block_format) {
                                    let alpha = hap.alpha.as_ref().map(|pl| pl.data.as_slice());
                                    let _ = visuals.overlay.set_hap_frame(
                                        gpu,
                                        AUDITION_LAYER,
                                        video.w,
                                        video.h,
                                        format,
                                        &hap.data,
                                        alpha,
                                    );
                                }
                            }
                            None => {
                                let _ = visuals.overlay.set_frame(
                                    gpu,
                                    AUDITION_LAYER,
                                    video.w,
                                    video.h,
                                    &video.bgra,
                                );
                            }
                            _ => {}
                        }
                    }
                    visuals.overlay.draw(&mut recorder, AUDITION_LAYER, dst).is_ok()
                }
                other => visuals
                    .scenes
                    .draw(&mut recorder, dst, other, analysis, &params, t)
                    .is_ok(),
            };
            if draw_ok {
                audition_drawn = true;
                recorded_draws = true;
                if !clip.effects.is_empty() {
                    let fx_dst = scene.clip_preview_fx.get_or_insert_with(|| {
                        LayerTarget::new(gpu, audition_size.0, audition_size.1)
                    });
                    if visuals
                        .effects
                        .apply(&mut recorder, dst, fx_dst, &clip.effects, analysis, t)
                        .unwrap_or(false)
                    {
                        audition_used_fx = true;
                    }
                }
            }
        }
    }

    let preview_source: Option<&LayerTarget> = if let Some(idx) = preview_source_idx {
        Some(scene.slots[idx].output())
    } else if audition_drawn {
        if audition_used_fx {
            scene.clip_preview_fx.as_ref()
        } else {
            scene.clip_preview.as_ref()
        }
    } else {
        None
    };

    // A clip thumbnail, when this frame carries one: works both with a stage and offscreen.
    let mut capture = None;
    let mut thumb_failed = None;
    if let Some(request) = pictures.thumb.as_ref() {
        let target = scene
            .thumb
            .get_or_insert_with(|| LayerTarget::new_single(gpu, THUMB_SIZE.0, THUMB_SIZE.1));
        let drawn = match scene.visuals.as_mut() {
            Some(visuals) => visuals.scenes.draw(
                &mut recorder,
                target,
                &request.visualizer,
                &thumb_frame(analysis),
                &request.params,
                t,
            ),
            None => Err(RenderError::Stage("no visuals".into())),
        };
        match drawn {
            Ok(()) => {
                capture = Some((&*target, request.key));
                recorded_draws = true;
            }
            Err(_) => thumb_failed = Some(request.key),
        }
    }

    let cpu_ms = (frame_start.elapsed().as_secs_f32() * 1_000.0 - stack_ms).max(0.0);
    let preview_w = pictures.preview_width.max(16);
    if let Some(stage) = scene.stage.as_mut() {
        let extent = stage.extent();
        let target_preview_size = if pictures.export {
            EXPORT_SIZE
        } else {
            preview_size((extent[0], extent[1]), preview_w)
        };
        let preview_ready = stage
            .set_preview_size(gpu, Some(target_preview_size))
            .is_ok();
        if (pictures.preview || pictures.export) && preview_ready {
            stage.request_preview();
        }
        if capture.is_some() && stage.set_capture_size(gpu, THUMB_SIZE.0, THUMB_SIZE.1).is_err() {
            thumb_failed = capture.take().map(|(_, key)| key);
        }
        let present = stage.present_with_sources(recorder, capture, preview_source);
        let preview = stage.take_preview().map(Picture::from);
        let mut thumbs = Vec::new();
        while let Some(picture) = stage.take_capture() {
            thumbs.push((picture.tag, Picture::from(picture)));
        }
        return Ok(Outcome {
            cpu_ms,
            gpu_ms: stage.timings().frame_ms + stack_ms,
            surface_lost: present.surface_lost,
            preview,
            thumbs,
            thumb_failed,
        });
    }

    // Offscreen path (`OutputMode::Off`): skip submitting an empty layer command buffer when
    // nothing was drawn (e.g. Master Blackout or HOLD), then composite straight into an
    // appropriately sized offscreen image (preview-sized when not exporting -> up to 11x fewer
    // compositor fragments than 1280x720!).
    let layers: Vec<(&LayerTarget, BlendMode, f32)> = recorder.layers().to_vec();
    let layer_ms = if recorded_draws {
        let ticket = recorder.submit();
        gpu.wait_frame(ticket).frame_ms
    } else {
        drop(recorder);
        0.0
    };

    let preview = scene
        .offscreen_preview
        .as_mut()
        .and_then(AsyncReadback::begin_frame)
        .map(Picture::from);
    if let Some(picture) = scene
        .offscreen_capture
        .as_mut()
        .and_then(AsyncReadback::begin_frame)
    {
        if scene.offscreen_capture_ready.len() >= 8 {
            scene.offscreen_capture_ready.pop_front();
        }
        scene.offscreen_capture_ready.push_back(picture);
    }

    if scene.offscreen_compositor.is_none() {
        scene.offscreen_compositor = Some(Compositor::new(gpu)?);
    }
    let want_preview = if pictures.export {
        EXPORT_SIZE
    } else {
        preview_size((scene.out.0.max(1), scene.out.1.max(1)), preview_w)
    };
    let out_size = if pictures.export {
        EXPORT_SIZE
    } else {
        want_preview
    };
    let rebuild_out = scene
        .offscreen_out
        .as_ref()
        .is_none_or(|img| (img.width(), img.height()) != out_size);
    if rebuild_out {
        scene.offscreen_out = Some(OutputImage::new(gpu, out_size.0, out_size.1));
    }
    let out_image = scene.offscreen_out.as_ref().expect("offscreen_out");

    let preview_arg = if pictures.preview || pictures.export {
        let rebuild = scene
            .offscreen_preview
            .as_ref()
            .is_none_or(|rb| rb.size() != want_preview);
        if rebuild {
            scene.offscreen_preview = AsyncReadback::new(gpu, want_preview.0, want_preview.1).ok();
        }
        scene
            .offscreen_preview
            .as_mut()
            .map(|rb| (rb, preview_source))
    } else {
        None
    };

    let capture_arg = if let Some((target, key)) = capture {
        let rebuild = scene
            .offscreen_capture
            .as_ref()
            .is_none_or(|rb| rb.size() != THUMB_SIZE);
        if rebuild {
            scene.offscreen_capture = AsyncReadback::new(gpu, THUMB_SIZE.0, THUMB_SIZE.1).ok();
        }
        match scene.offscreen_capture.as_mut() {
            Some(rb) => Some((rb, target, key)),
            None => {
                thumb_failed = Some(key);
                None
            }
        }
    } else {
        None
    };

    let compositor = scene
        .offscreen_compositor
        .as_mut()
        .ok_or_else(|| RenderError::Stage("no offscreen compositor".into()))?;
    compositor.composite_with_readback(&layers, out_image, preview_arg, capture_arg)?;
    let composite_ms = compositor.timings().frame_ms;

    let mut thumbs = Vec::new();
    while let Some(picture) = scene.offscreen_capture_ready.pop_front() {
        thumbs.push((picture.tag, Picture::from(picture)));
    }

    Ok(Outcome {
        cpu_ms,
        gpu_ms: layer_ms + composite_ms + stack_ms,
        surface_lost: false,
        preview,
        thumbs,
        thumb_failed,
    })
}

/// Commands from the window thread to the render thread.
enum Command {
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
    SetMasterMix(MasterMix),
    /// Per-layer performance mix overrides (bypass, solo).
    SetLayerMix(LayerMix),
    /// Currently selected clip in the editor, for MonitorSource::SelectedClip.
    SetSelectedClip(Option<ClipId>),
    /// Tap-tempo beat pulse.
    TapTempo,
    /// Manual BPM override (`None` returns to Live/Loopback).
    SetManualBpm(Option<f32>),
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
    /// A line for the terminal (a recovered error, a missing device).
    Note(String),
    /// A user-visible status bar notification (e.g. song loaded / queued).
    StatusNote(String),
    /// One frame of the stage preview.
    Preview(Picture),
    /// A clip thumbnail, or `None` when that look has no picture.
    Thumb { key: u64, picture: Option<Picture> },
    /// A thumbnail request that could not be taken now: the control window asks again.
    ThumbRetry(u64),
    /// A MIDI controller binding captured during MIDI Learn mode.
    MidiLearned(MidiBinding),
    /// Live mix state updated by MIDI controller events (crossfader, blackout, bypass, solo).
    SyncMix(MasterMix, LayerMix),
    /// Default transition duration adjusted live by MIDI controller.
    SyncDefaultTransitionBeats(f32),
    /// Clip parameter adjusted live by an external MIDI controller.
    SyncLiveParam {
        layer: usize,
        index: usize,
        value: f32,
    },
    /// Layer opacity adjusted live by an external MIDI controller.
    SyncLiveOpacity {
        layer: usize,
        value: f32,
    },
    /// Recording & shared-memory virtual output live state.
    StreamState {
        recording: bool,
        elapsed_s: f32,
        virtual_out: bool,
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
    /// An Ableton Live Set (`.als`) selected in the background Open File dialog.
    PickedAls(PathBuf),
    /// A `.ron` show project selected in the background Open File dialog.
    PickedOpenProject(PathBuf),
    /// A `.ron` destination chosen in the background Save As dialog.
    PickedSaveProject(PathBuf),
    /// A video file selected for an overlay clip in the background Open File dialog.
    PickedVideoFile(ClipId, PathBuf),
}

struct RenderHandle {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

/// The render thread's state.
struct RenderThread {
    core: AppCore,
    project_layers: Vec<Layer>,
    scene: Option<Scene>,
    videos: VideoBank,
    handle: Option<WindowHandle>,
    monitor: Option<u32>,
    size: (u32, u32),
    master: MasterMix,
    layer_mix: LayerMix,
    selected_clip: Option<ClipId>,
    rx: Receiver<Command>,
    proxy: EventLoopProxy<UserEvent>,
    budget: BudgetWatch,
    /// `ILANAVISUAL_BUDGET_LOG=1`: log every budget window's averages, not only an exceed.
    budget_log: Option<Instant>,
    /// The frame rate cap: renders at most this many frames a second.
    pacer: FramePacer,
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
    /// Active H.264 `.mp4` recorder, if recording.
    recorder: Option<VideoRecorder>,
    /// Active Windows shared-memory virtual output, if enabled.
    virtual_out: Option<VirtualOutput>,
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
    fn new(
        project: Project,
        handle: Option<WindowHandle>,
        size: (u32, u32),
        monitor: Option<u32>,
        rx: Receiver<Command>,
        proxy: EventLoopProxy<UserEvent>,
        fps: u32,
    ) -> RenderThread {
        let project_layers = project.session.layers.clone();
        let song_deck = SongDeck::new();
        let mut core = AppCore::open(project);
        core.set_song_source(Box::new(song_deck.audio_source()));
        RenderThread {
            core,
            project_layers,
            scene: None,
            videos: VideoBank::default(),
            handle,
            monitor,
            size,
            master: MasterMix::default(),
            layer_mix: LayerMix::default(),
            selected_clip: None,
            rx,
            proxy,
            budget: BudgetWatch::new(),
            budget_log: std::env::var_os("ILANAVISUAL_BUDGET_LOG").map(|_| Instant::now()),
            pacer: FramePacer::new(fps),
            record_fps: if fps == 0 { 60 } else { fps.clamp(15, 60) },
            timer: WaitTimer::new(),
            paced_frames: 0,
            preview_on: false,
            preview_width: PREVIEW_WIDTH_COMPACT,
            hold_dirty: false,
            hold_flush_frames: 0,
            preview_clock: PreviewClock::new(PREVIEW_FPS),
            preview_send_clock: PreviewClock::new(PREVIEW_FPS),
            shader_watcher: ShaderWatcher::new(),
            song_deck,
            last_song_changes: 0,
            last_sent_song: SongState::default(),
            recorder: None,
            virtual_out: None,
            thumb_queue: ThumbQueue::new(),
            lamps: Lamps::default(),
            started: Instant::now(),
            last_status: None,
            last_error: None,
            retry_at: Some(Instant::now()),
        }
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Resize(width, height) => {
                if width == 0 || height == 0 {
                    return;
                }
                self.size = (width, height);
                let result = match self.scene.as_mut() {
                    Some(scene) => scene.rescale(self.size, &self.project_layers),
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
                let result = match self.scene.as_mut() {
                    Some(scene) => scene
                        .attach_stage(handle, self.monitor)
                        .and_then(|()| scene.rescale(self.size, &self.project_layers)),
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
                self.handle = None;
                self.monitor = None;
                if let Some(scene) = self.scene.as_mut() {
                    scene.detach_stage();
                }
            }
            Command::SetMode(mode) => self.core.set_mode(mode),
            Command::SetProject(project) => {
                self.videos.retain_clips(&project.clips);
                let shape = |layers: &[Layer]| -> Vec<f32> {
                    layers.iter().map(|layer| layer.internal_scale).collect()
                };
                if shape(&project.session.layers) != shape(&self.project_layers) {
                    let layers = project.session.layers.clone();
                    if let Some(scene) = self.scene.as_mut() {
                        scene.rebuild_slots(&layers);
                    }
                }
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
                self.project_layers = project.session.layers.clone();
                let before_mix = self.layer_mix;
                self.layer_mix.clamp_layers(self.project_layers.len());
                if self.layer_mix != before_mix {
                    let _ = self
                        .proxy
                        .send_event(UserEvent::SyncMix(self.master, self.layer_mix));
                }
                self.core.update_project(project);
                if self.master.hold {
                    self.hold_dirty = true;
                    self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                }
            }
            Command::Control(event) => self.core.queue_control(event),
            Command::SetMasterMix(master) => {
                if self.master != master {
                    self.master = master;
                    self.hold_dirty = true;
                    if master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                }
            }
            Command::SetLayerMix(layer_mix) => {
                if self.layer_mix != layer_mix {
                    self.layer_mix = layer_mix;
                    self.hold_dirty = true;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
                }
            }
            Command::SetSelectedClip(selected) => {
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
            Command::SetPreview(on) => {
                self.preview_on = on;
                if on && self.master.hold {
                    self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                }
            }
            Command::SetPreviewWidth(w) => {
                let clamped = w.clamp(128, PREVIEW_WIDTH);
                if self.preview_width != clamped {
                    self.preview_width = clamped;
                    if self.master.hold {
                        self.hold_flush_frames = mosh_render::READBACK_DELAY as u8 + 2;
                    }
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
            self.status_note(msg);
        }
        let song_changes = self.song_deck.song_changes();
        if song_changes != self.last_song_changes {
            self.last_song_changes = song_changes;
            self.core.trigger_song_start();
            self.send_song_state(true);
        }
        self.core.set_song_paused(self.song_deck.is_paused());
        let frame = self.core.step(frame_start);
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
                    ControlEvent::SetOpacity { layer, value } => {
                        let _ = self
                            .proxy
                            .send_event(UserEvent::SyncLiveOpacity { layer, value });
                    }
                    _ => {}
                }
            }
            if mix_dirty {
                let _ = self
                    .proxy
                    .send_event(UserEvent::SyncMix(self.master, self.layer_mix));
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
                Ok(_) => self.note("MP4 recording stopped unexpectedly".to_string()),
                Err(err) => self.note(format!("MP4 recording stopped (encoder error): {err}")),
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
        // - Otherwise pace rendering to `preview_clock` (30 FPS) so zero rendered frames are discarded.
        let offscreen_idle = !has_stage && !export_active && !self.preview_on && !thumb_work;
        let offscreen_held = !has_stage
            && !export_active
            && self.master.hold
            && self.hold_flush_frames == 0
            && !thumb_work;
        let offscreen_due = if !has_stage && !export_active {
            !offscreen_idle
                && !offscreen_held
                && (self.preview_clock.due(frame_start) || thumb_work)
        } else {
            true
        };

        if self.scene.is_some() && offscreen_due {
            let preview_req = if !has_stage && !export_active {
                self.preview_on
            } else {
                self.preview_on && self.preview_clock.due(frame_start)
            };
            let pictures = Pictures {
                preview: preview_req,
                export: export_active,
                preview_width: self.preview_width,
                thumb: self.thumb_queue.next_frame(),
            };
            let hold_refresh = std::mem::take(&mut self.hold_dirty);
            if self.master.hold && self.hold_flush_frames > 0 {
                self.hold_flush_frames -= 1;
            }
            let asked = pictures.thumb.as_ref().map(|request| request.visualizer.clone());
            if let Some(scene) = self.scene.as_mut() {
                let t = self.started.elapsed().as_secs_f32();
                match render_frame(
                    scene,
                    &frame.plan,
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
                                rec.push_rgba(picture.width, picture.height, &picture.rgba);
                            }
                            if let Some(vout) = self.virtual_out.as_mut() {
                                vout.publish_rgba(picture.width, picture.height, &picture.rgba);
                            }
                            let send_ui = self.preview_on
                                && (!export_active || self.preview_send_clock.due(frame_start));
                            if send_ui {
                                let _ = self.proxy.send_event(UserEvent::Preview(picture));
                            }
                        }
                        for (key, picture) in outcome.thumbs {
                            self.thumb_queue.settled(key);
                            self.send_thumb(key, Some(picture));
                        }
                        if let Some(key) = outcome.thumb_failed {
                            self.thumb_queue.settled(key);
                            self.note_once(format!(
                                "thumbnail of {} could not be drawn",
                                asked.as_deref().unwrap_or("a clip")
                            ));
                            self.send_thumb(key, None);
                        }
                    }
                    Err(error) => self.recover(&error),
                }
            }
            for key in self.thumb_queue.lost() {
                let _ = self.proxy.send_event(UserEvent::ThumbRetry(key));
            }
            if !has_stage && !self.pacer.is_capped() {
                // Without vsync or a frame cap, yield briefly so offscreen mode never spins hot.
                std::thread::sleep(IDLE_TICK);
            }
        } else {
            // No GPU device yet, or offscreen frame skipped (idle / HOLD / pacing): yield cleanly.
            std::thread::sleep(if offscreen_idle || offscreen_held {
                IDLE_TICK
            } else {
                Duration::from_millis(8)
            });
        }

        for line in self.budget.sample(cpu_ms, gpu_ms, Instant::now()) {
            eprintln!("ilanaVisual: {line}");
        }
        if let Some(at) = self.budget_log
            && at.elapsed() >= Duration::from_secs(1)
        {
            self.budget_log = Some(Instant::now());
            eprintln!(
                "ilanaVisual: budget window: render thread {:.2} ms, GPU {:.2} ms per frame",
                self.budget.last_cpu_ms(),
                self.budget.last_gpu_ms()
            );
        }

        if self
            .last_status
            .is_none_or(|at| frame_start.saturating_duration_since(at) >= STATUS_INTERVAL)
        {
            self.last_status = Some(frame_start);
            let status =
                Status::from_frame(&frame, gpu_ms, cpu_ms, self.lamps.levels(frame_start));
            let _ = self.proxy.send_event(UserEvent::Status(status));
            if self.recorder.is_some() || self.virtual_out.is_some() {
                self.send_stream_state();
            }
            self.send_song_state(false);
        }
    }

    fn send_song_state(&mut self, force: bool) {
        let next = self.song_deck.state();
        let changed = force
            || next.current != self.last_sent_song.current
            || next.playing != self.last_sent_song.playing
            || next.loading != self.last_sent_song.loading
            || next.queue != self.last_sent_song.queue
            || (next.playing && (next.position_s - self.last_sent_song.position_s).abs() >= 0.25);
        if changed {
            self.last_sent_song = next.clone();
            let _ = self.proxy.send_event(UserEvent::SongState(next));
        }
    }

    fn status_note(&self, text: String) {
        self.note(text.clone());
        let _ = self.proxy.send_event(UserEvent::StatusNote(text));
    }

    fn send_stream_state(&self) {
        let _ = self.proxy.send_event(UserEvent::StreamState {
            recording: self.recorder.is_some(),
            elapsed_s: self.recorder.as_ref().map_or(0.0, VideoRecorder::elapsed_s),
            virtual_out: self.virtual_out.is_some(),
        });
    }

    fn toggle_recording(&mut self) {
        if let Some(rec) = self.recorder.take() {
            let path = rec.path().to_path_buf();
            match rec.finish() {
                Ok(stats) => self.note(format!(
                    "saved MP4 recording ({} frames, {} dropped): {}",
                    stats.frames_written,
                    stats.frames_dropped,
                    path.display()
                )),
                Err(err) => self.note(format!("MP4 finalize error: {err}")),
            }
        } else {
            let path = recording_output_path();
            match VideoRecorder::start(&path, EXPORT_SIZE.0, EXPORT_SIZE.1, self.record_fps) {
                Ok(rec) => {
                    self.note(format!(
                        "recording {}x{} @ {} fps H.264 MP4 -> {}",
                        EXPORT_SIZE.0,
                        EXPORT_SIZE.1,
                        self.record_fps,
                        path.display()
                    ));
                    self.recorder = Some(rec);
                }
                Err(err) => self.note(format!("could not start MP4 recording: {err}")),
            }
        }
        self.send_stream_state();
    }

    fn toggle_virtual_out(&mut self) {
        if self.virtual_out.take().is_some() {
            self.note("virtual output (SHM) stopped".to_string());
        } else {
            match VirtualOutput::open(SHM_NAME, EXPORT_SIZE.0, EXPORT_SIZE.1) {
                Ok(vout) => {
                    self.note(format!(
                        "virtual output live at {SHM_NAME} ({}x{} RGBA8)",
                        EXPORT_SIZE.0, EXPORT_SIZE.1
                    ));
                    self.virtual_out = Some(vout);
                }
                Err(err) => self.note(format!("could not open virtual output: {err}")),
            }
        }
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
        match Scene::new(self.size, &self.project_layers) {
            Ok(mut scene) => {
                if let Some(handle) = self.handle
                    && let Err(error) = scene.attach_stage(handle, self.monitor)
                {
                    self.note_once(format!("stage could not be built: {error}"));
                }
                if let Err(error) = scene.rescale(self.size, &self.project_layers) {
                    self.note_once(format!("layer stack could not be built: {error}"));
                }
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
                let rescale = match self.scene.as_mut() {
                    Some(scene) => scene.rescale(self.size, &self.project_layers),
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

    fn note(&self, text: String) {
        let _ = self.proxy.send_event(UserEvent::Note(text));
    }
}

/// Run one frame loop until the window thread asks it to stop.
fn render_main(mut thread: RenderThread) {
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
    /// Last applied OS stage placement, so unchanged monitor polls do nothing.
    stage_applied: StageWindow,
    /// Last selected clip forwarded to the render thread (for MonitorSource::SelectedClip).
    last_selected: Option<ClipId>,
    render: Option<RenderHandle>,
    /// The frame rate cap (`--fps`, default 60).
    fps: u32,
    title: Option<String>,
    last_status_paint: Option<Instant>,
    next_monitor_check: Option<Instant>,
    /// Whether the render thread was last told to send preview frames.
    preview_sent: bool,
    /// Last preview readback width sent to the render thread.
    preview_width_sent: u32,
    chrome: Chrome,
    layouts: Vec<(String, SavedLayout)>,
    layout_dirty: bool,
    startup_songs: Vec<PathBuf>,
    started: bool,
}

impl Shell {
    fn new(
        project: Project,
        path: Option<String>,
        note: Option<String>,
        proxy: EventLoopProxy<UserEvent>,
        fps: u32,
        als_summary: Option<AlsSummary>,
        startup_songs: Vec<PathBuf>,
    ) -> Shell {
        let mut editor_ui = EditorUi {
            recent: read_recent(),
            ..EditorUi::default()
        };
        if let Some(path) = path.as_deref() {
            editor_ui.project_path = path.to_string();
        }
        if let Some(summary) = als_summary {
            editor_ui.als_path = summary.path.clone();
            editor_ui.als_summary = Some(summary);
            editor_ui.browser_tab = BrowserTab::Songs;
        } else if !startup_songs.is_empty() {
            editor_ui.browser_tab = BrowserTab::Songs;
        }
        let mut model = EditorModel::new(project).with_path(path);
        if let Some(note) = note.as_deref() {
            model.note(note);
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
            stage_applied: StageWindow::Hidden,
            last_selected: None,
            render: None,
            fps,
            title: None,
            last_status_paint: None,
            next_monitor_check: None,
            preview_sent: false,
            preview_width_sent: PREVIEW_WIDTH_COMPACT,
            chrome: Chrome::estimate(1.0),
            layouts: read_layouts(),
            layout_dirty: false,
            startup_songs,
            started: false,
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
        let primary = event_loop.primary_monitor();
        self.monitors.clear();
        self.monitor_list.clear();
        for (index, monitor) in event_loop.available_monitors().enumerate() {
            let size = monitor.size();
            let position = monitor.position();
            let name = monitor.name().unwrap_or_else(|| format!("Display {}", index + 1));
            let is_primary = match primary.as_ref() {
                Some(primary) => same_monitor(primary, &monitor),
                None => index == 0,
            };
            let mut info = MonitorInfo::new(
                index as u32,
                name,
                is_primary,
                size.width,
                size.height,
            )
            .at(position.x, position.y);
            if let Some((x, y, width, height)) = crate::win::work_area(monitor.hmonitor()) {
                info = info.with_work(Area {
                    x,
                    y,
                    width,
                    height,
                });
            }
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
                    "control window: {}x{} on OpenGL, at most 30 fps, painted on change",
                    editor.window().inner_size().width,
                    editor.window().inner_size().height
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
        if !self.editor.as_ref().is_some_and(|e| e.wants_paint(now)) {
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
            OutputMode::Off => false,
        };
        let displays = self.stage_displays();
        self.editor_ui.stage = StageInfo {
            output_mode: self.output_mode,
            displays,
            fullscreen: self.output_mode.is_fullscreen(),
            shared_monitor: shared,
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

    fn run_editor_commands(&mut self, commands: Vec<EditorCommand>) {
        let mut applied = false;
        let mut live_events = Vec::new();
        let mut mix_shifted = false;
        for command in commands {
            let file = match &command {
                EditorCommand::OpenProject { path } | EditorCommand::SaveProject { path } => {
                    Some(path.clone())
                }
                EditorCommand::Save => self.model.path().map(str::to_string),
                _ => None,
            };
            let removed_layer = match &command {
                EditorCommand::RemoveLayer(layer) => Some(*layer),
                _ => None,
            };
            applied = true;
            let Ok(outcome) = self.model.apply(command) else {
                continue;
            };
            if let Some(layer) = removed_layer {
                self.editor_ui.layer_mix.remove_layer(layer);
                mix_shifted = true;
            }
            if let Some(mode) = outcome.set_mode {
                self.send(Command::SetMode(mode));
            }
            if let Some(event) = outcome.launch {
                self.send(Command::Control(event));
            }
            live_events.extend(outcome.live);
            if let Some(path) = file {
                self.editor_ui.note_recent(&path);
                self.editor_ui.project_path = path;
                write_recent(&self.editor_ui.recent);
            }
        }
        let before_mix = self.editor_ui.layer_mix;
        self.editor_ui
            .layer_mix
            .clamp_layers(self.model.project().session.layers.len());
        if mix_shifted || self.editor_ui.layer_mix != before_mix {
            self.send(Command::SetLayerMix(self.editor_ui.layer_mix));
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
                UiAction::ToggleStageFullscreen => {
                    let next = self.next_toggled_output_mode();
                    self.pending_output_mode = Some(next);
                    changed_output = true;
                }
                UiAction::SetMasterMix(mix) => self.send(Command::SetMasterMix(mix)),
                UiAction::SetLayerMix(mix) => self.send(Command::SetLayerMix(mix)),
                UiAction::TapTempo => self.send(Command::TapTempo),
                UiAction::SetManualBpm(bpm) => self.send(Command::SetManualBpm(bpm)),
                UiAction::ArmMidiLearn(target) => self.send(Command::ArmMidiLearn(target)),
                UiAction::ToggleRecording => self.send(Command::ToggleRecording),
                UiAction::ToggleVirtualOut => self.send(Command::ToggleVirtualOut),
                UiAction::LoadCustomShader(path) => self.send(Command::LoadCustomShader(path)),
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
                UiAction::PickAlsFile => {
                    let proxy = self.proxy.clone();
                    let _ = std::thread::Builder::new()
                        .name("mosh-als-picker".into())
                        .spawn(move || {
                            if let Some(path) = crate::win::open_als_file_dialog() {
                                let _ = proxy.send_event(UserEvent::PickedAls(path));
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
                    let proxy = self.proxy.clone();
                    let default_name = self
                        .model
                        .path()
                        .unwrap_or(&self.editor_ui.project_path)
                        .to_string();
                    let _ = std::thread::Builder::new()
                        .name("mosh-project-save".into())
                        .spawn(move || {
                            if let Some(path) = crate::win::save_project_file_dialog(&default_name) {
                                let _ = proxy.send_event(UserEvent::PickedSaveProject(path));
                            }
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
                UiAction::ImportAlsFile(path) => self.import_als_path(path),
                UiAction::EnqueueSongPath { path, play_now } => {
                    self.send(Command::EnqueueSong { path, play_now });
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
        if !reset_panels && self.editor_ui.panel_rects.iter().any(Option::is_some) {
            let mut next = self.editor_ui.saved_panels.unwrap_or([212, 268, 280]);
            if let Some(b) = self.editor_ui.panel_rects[0] {
                next[0] = b.width().round().max(160.0) as u32;
            }
            if let Some(d) = self.editor_ui.panel_rects[1] {
                next[1] = d.height().round().max(160.0) as u32;
            }
            if !self.editor_ui.preview_expanded
                && let Some(m) = self.editor_ui.panel_rects[2]
            {
                next[2] = m.width().round().max(220.0) as u32;
            }
            if self.editor_ui.saved_panels != Some(next) {
                self.editor_ui.saved_panels = Some(next);
                self.layout_dirty = true;
            }
        } else if reset_panels {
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
            OutputMode::Fullscreen { .. } => OutputMode::Off,
        }
    }

    fn sync_preview(&mut self) {
        let visible = self
            .editor
            .as_ref()
            .is_some_and(|editor| !editor.is_hidden());
        let wanted = visible && self.editor_ui.wants_preview();
        if wanted != self.preview_sent {
            self.preview_sent = wanted;
            self.send(Command::SetPreview(wanted));
        }
        let target_w = if self.editor_ui.preview_expanded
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
        self.stage_window = None;
        self.stage_applied = StageWindow::Hidden;
        self.send(Command::DetachSurface);
        self.log("stage output off (internal monitor only)".to_string());
        if let Some(editor) = self.editor.as_mut() {
            editor.bring_to_front();
            editor.request_paint(Instant::now());
        }
    }

    /// Synchronise the OS stage window with `self.output_mode` (hot-spawn, reconfigure, or drop).
    fn sync_stage_window(&mut self, event_loop: &ActiveEventLoop) {
        let target = stage_window_for_mode(self.output_mode, &self.monitor_list, self.chrome);
        if target == StageWindow::Hidden && self.output_mode != OutputMode::Off {
            self.output_mode = OutputMode::Off;
        }
        if target == self.stage_applied && (target == StageWindow::Hidden) == self.stage_window.is_none()
        {
            return;
        }
        match target {
            StageWindow::Hidden => {
                self.stage_window = None;
                self.stage_applied = StageWindow::Hidden;
                self.send(Command::DetachSurface);
                self.log("stage output off (internal monitor only)".to_string());
                if let Some(editor) = self.editor.as_ref() {
                    editor.bring_to_front();
                }
            }
            StageWindow::Fullscreen { monitor } => {
                let Some(handle) = self.monitor(monitor) else {
                    self.detach_stage_to_off();
                    return;
                };
                self.log(stage_label(target, &self.monitor_list));
                if let Some(window) = self.stage_window.as_ref() {
                    window.set_visible(true);
                    window.set_decorations(false);
                    window.set_fullscreen(Some(Fullscreen::Borderless(Some(handle))));
                    window.focus_window();
                    self.stage_applied = target;
                    self.send_replace_surface(Some(monitor));
                } else {
                    let mut attributes = Window::default_attributes()
                        .with_title("ilanaVisual - stage (Esc to detach)")
                        .with_visible(true)
                        .with_decorations(false)
                        .with_fullscreen(Some(Fullscreen::Borderless(Some(handle))));
                    if let Some(icon) = crate::icon::window_icon() {
                        attributes = attributes.with_window_icon(Some(icon));
                    }
                    match event_loop.create_window(attributes) {
                        Ok(window) => {
                            window.focus_window();
                            self.stage_window = Some(window);
                            self.stage_applied = target;
                            self.send_replace_surface(Some(monitor));
                        }
                        Err(error) => {
                            self.log(format!("stage window could not be created: {error}"));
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
                        .with_title("ilanaVisual - stage (Esc to detach)")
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
            "mp3" | "wav" => {
                self.editor_ui.browser_tab = BrowserTab::Songs;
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
            "mp4" | "mov" | "mkv" | "avi" | "webm" => {
                self.run_editor_commands(vec![EditorCommand::ImportMedia {
                    visualizer: "overlay".to_string(),
                    name: stem,
                    video: Some(path_str),
                }]);
            }
            "wgsl" => {
                let clean = crate::shaders_watch::sanitize_name(&stem);
                if clean.is_empty() {
                    self.model
                        .note(format!("invalid WGSL shader filename: {}", path.display()));
                    if let Some(editor) = self.editor.as_mut() {
                        editor.request_paint(Instant::now());
                    }
                    return;
                }
                let vis = format!("custom:{clean}");
                self.send(Command::LoadCustomShader(path));
                self.run_editor_commands(vec![EditorCommand::ImportMedia {
                    visualizer: vis,
                    name: stem,
                    video: None,
                }]);
            }
            "als" => {
                self.import_als_path(path);
            }
            "asd" => {
                self.import_asd_path(path);
            }
            "ron" => {
                self.run_editor_commands(vec![EditorCommand::OpenProject { path: path_str }]);
            }
            _ => {
                self.model.note(format!(
                    "unsupported drop file type: .{ext} (use .mp3/.wav/.als/.asd/.mp4/.mov/.wgsl/.ron)"
                ));
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
        }
    }

    fn import_als_path(&mut self, path: PathBuf) {
        let path_str = path.to_string_lossy().to_string();
        self.editor_ui.als_path = path_str.clone();
        match mosh_als::read_als(&path) {
            Ok(info) => {
                self.editor_ui.als_summary = Some(als_summary_from(&path, &info));
                self.editor_ui.browser_tab = BrowserTab::Songs;
                if !self.model.panels().browser {
                    self.run_editor_commands(vec![EditorCommand::SetBrowser(true)]);
                }
                self.run_editor_commands(vec![EditorCommand::ImportAls { path: path_str }]);
            }
            Err(err) => {
                self.model
                    .note(format!("could not import {}: {err}", path.display()));
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
        }
    }

    fn import_asd_path(&mut self, path: PathBuf) {
        self.editor_ui.browser_tab = BrowserTab::Songs;
        if !self.model.panels().browser {
            self.run_editor_commands(vec![EditorCommand::SetBrowser(true)]);
        }
        match mosh_als::read_asd(&path) {
            Ok(info) => {
                if let Some(audio) = info.companion_audio {
                    let title = crate::song::display_name(&audio);
                    let detail = match info.bpm {
                        Some(bpm) => format!(
                            "loading {title} with Ableton .asd warp grid ({bpm:.1} BPM, {} markers)",
                            info.warp_markers.len()
                        ),
                        None => format!("loading {title} via Ableton .asd companion audio"),
                    };
                    self.model.note(detail);
                    self.send(Command::EnqueueSong {
                        path: audio,
                        play_now: false,
                    });
                } else if let Some(bpm) = info.bpm {
                    self.send(Command::SetManualBpm(Some(bpm)));
                    self.model.note(format!(
                        "applied .asd tempo: {bpm:.1} BPM ({} warp markers) — place matching .wav/.mp3 beside it to play audio",
                        info.warp_markers.len()
                    ));
                } else {
                    self.model.note(format!(
                        "no companion .wav/.mp3 or warp tempo found for {}",
                        path.display()
                    ));
                }
            }
            Err(err) => {
                self.model
                    .note(format!("could not read {}: {err}", path.display()));
            }
        }
        if let Some(editor) = self.editor.as_mut() {
            editor.request_paint(Instant::now());
        }
    }

    fn log(&self, text: String) {
        eprintln!("ilanaVisual: {text}");
    }

    fn shutdown(&mut self) {
        self.save_layout();
        self.send(Command::Quit);
        if let Some(mut render) = self.render.take()
            && let Some(thread) = render.thread.take()
        {
            let _ = thread.join();
        }
    }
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
            format!("stage on {} (fullscreen; Esc detaches output)", name_of(monitor))
        }
        StageWindow::Windowed { monitor, area } => format!(
            "stage on {} (window {}x{}; F11 fullscreen, Esc detaches)",
            name_of(monitor),
            area.width,
            area.height
        ),
        StageWindow::Hidden => "stage output off (internal monitor only)".to_string(),
    }
}

/// `MonitorHandle` has no identity of its own, so two handles are the same monitor when they
/// agree on the name, size and position (all the OS tells us).
fn same_monitor(a: &MonitorHandle, b: &MonitorHandle) -> bool {
    a.name() == b.name() && a.size() == b.size() && a.position() == b.position()
}

/// Output file path for live MP4 recordings: `%USERPROFILE%\Videos\ilanaVisual\ilanaVisual-<unix_ts>.mp4`.
fn recording_output_path() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Videos").join("ilanaVisual"))
        .unwrap_or_else(|| std::env::temp_dir().join("ilanaVisual"));
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    base.join(format!("ilanaVisual-{ts}.mp4"))
}

/// Where the recent-projects list is kept: `%APPDATA%\ilanaVisual\recent.txt`, one path a line.
fn recent_file() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join("ilanaVisual").join("recent.txt"))
}

fn read_recent() -> Vec<String> {
    let Some(path) = recent_file() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut recent = Vec::new();
    for line in text.lines().rev() {
        crate::editor::ui::push_recent(&mut recent, line);
    }
    recent
}

/// Where the windows' remembered places are kept: `%APPDATA%\ilanaVisual\windows.txt`.
fn layouts_file() -> Option<std::path::PathBuf> {
    recent_file().map(|path| path.with_file_name("windows.txt"))
}

fn read_layouts() -> Vec<(String, SavedLayout)> {
    layouts_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse_layouts(&text))
        .unwrap_or_default()
}

fn write_layouts(layouts: &[(String, SavedLayout)]) {
    let Some(path) = layouts_file() else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(path, format_layouts(layouts));
}

fn write_recent(recent: &[String]) {
    let Some(path) = recent_file() else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(path, recent.join("\n"));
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
        self.log("output mode: Off (Internal Monitor Only) — choose a display in the Output menu to open a stage".to_string());
        self.refresh_monitors(event_loop);
        if let Some(panels) = self.saved_layout().and_then(|l| l.panels) {
            self.editor_ui.saved_panels = Some(panels);
        }
        self.chrome = Chrome::estimate(self.control_scale());
        // Resolume startup default: only open the control window; never auto-open a stage window.
        self.create_control_window(event_loop);
        self.start_render();
        for song in std::mem::take(&mut self.startup_songs) {
            self.send(Command::EnqueueSong {
                path: song,
                play_now: false,
            });
        }
        if let Some(editor) = self.editor.as_ref() {
            editor.bring_to_front();
        }
        self.next_monitor_check = Some(Instant::now() + MONITOR_CHECK);
        event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + MONITOR_CHECK));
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
            WindowEvent::CloseRequested => {
                if is_control {
                    event_loop.exit();
                } else if is_stage {
                    // Closing the secondary stage window detaches output back to Off; never quits.
                    self.detach_stage_to_off();
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                ..
            } if is_stage => match logical_key {
                Key::Named(NamedKey::Escape) => self.detach_stage_to_off(),
                Key::Named(NamedKey::F11) => {
                    self.pending_output_mode = Some(self.next_toggled_output_mode());
                }
                _ => {}
            },
            WindowEvent::Moved(_) => {
                if is_stage || is_control {
                    self.layout_dirty = true;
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
            WindowEvent::HoveredFile(path) if is_control => {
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
                self.handle_dropped_file(path);
            }
            WindowEvent::Destroyed => {
                if is_stage {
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
                let changed = self.model.set_status(status);
                let due = self
                    .last_status_paint
                    .is_none_or(|at| at.elapsed() >= STATUS_PAINT);
                if changed
                    && due
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                    self.last_status_paint = Some(Instant::now());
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
            UserEvent::Note(text) => self.log(text),
            UserEvent::StatusNote(text) => {
                self.model.note(text);
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::MidiLearned(binding) => {
                self.editor_ui.midi_armed = None;
                self.run_editor_commands(vec![EditorCommand::SetMidiBinding(binding)]);
            }
            UserEvent::SyncMix(master, layer_mix) => {
                self.editor_ui.master = master;
                self.editor_ui.layer_mix = layer_mix;
                if let Some(editor) = self.editor.as_mut() {
                    editor.request_paint(Instant::now());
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
            } => {
                let changed = self.editor_ui.recording != recording
                    || self.editor_ui.virtual_out != virtual_out
                    || (self.editor_ui.record_elapsed_s - elapsed_s).abs() >= 0.5;
                self.editor_ui.recording = recording;
                self.editor_ui.record_elapsed_s = elapsed_s;
                self.editor_ui.virtual_out = virtual_out;
                if changed
                    && let Some(editor) = self.editor.as_mut()
                {
                    editor.request_paint(Instant::now());
                }
            }
            UserEvent::CustomShaderLoaded { name, ok, message } => {
                self.model.note(message);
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
                        "als" => self.import_als_path(path),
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
            UserEvent::PickedAls(path) => {
                if mosh_als::asd::is_asd_path(&path) {
                    self.import_asd_path(path);
                } else {
                    self.import_als_path(path);
                }
            }
            UserEvent::PickedOpenProject(path) => {
                let s = path.to_string_lossy().to_string();
                self.editor_ui.project_path = s.clone();
                self.run_editor_commands(vec![EditorCommand::OpenProject { path: s }]);
            }
            UserEvent::PickedSaveProject(path) => {
                let s = path.to_string_lossy().to_string();
                self.editor_ui.project_path = s.clone();
                self.run_editor_commands(vec![EditorCommand::SaveProject { path: s }]);
            }
            UserEvent::PickedVideoFile(clip, path) => {
                let s = path.to_string_lossy().to_string();
                self.run_editor_commands(vec![EditorCommand::SetVideo {
                    clip,
                    path: Some(s),
                }]);
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(mode) = self.pending_output_mode.take() {
            self.output_mode = mode;
            self.sync_stage_window(event_loop);
        }
        if self.next_monitor_check.is_none_or(|at| now >= at) {
            self.next_monitor_check = Some(now + MONITOR_CHECK);
            self.refresh_monitors(event_loop);
            self.sync_stage_window(event_loop);
            self.sync_preview();
            self.save_layout();
        }
        self.paint_editor(now);
        // Apply any output mode requested during this paint immediately on the same tick.
        if let Some(mode) = self.pending_output_mode.take() {
            self.output_mode = mode;
            self.sync_stage_window(event_loop);
        }
        let mut next = self.next_monitor_check.unwrap_or(now + MONITOR_CHECK);
        if let Some(editor) = self.editor.as_ref()
            && let Some(at) = editor.next_paint_at()
        {
            next = next.min(at);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }
}

fn als_summary_from(path: &Path, info: &mosh_als::AlsInfo) -> AlsSummary {
    AlsSummary {
        name: crate::song::display_name(path),
        path: path.to_string_lossy().to_string(),
        creator: info.creator.clone(),
        bpm: info.initial_bpm(),
        markers: info.locators.len(),
        sigs: info.time_signatures.len(),
        scenes: info.scenes.clone(),
        audio_files: info.audio_files.clone(),
    }
}

/// Run the app: the project (`.ron`), Live set (`.als`), or song (`.mp3`/`.wav`) from the first
/// argument, or the default Autopilot show.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (path, fps) = parse_args(&args);
    let mut als_summary = None;
    let mut startup_songs = Vec::new();
    let (project, path, note) = match path {
        None => (default_project(), None, None),
        Some(path) => {
            let p = PathBuf::from(&path);
            let ext = p
                .extension()
                .and_then(|s| s.to_str())
                .map(str::to_ascii_lowercase)
                .unwrap_or_default();
            match ext.as_str() {
                "als" => {
                    let mut project = default_project();
                    match mosh_als::read_als(&p) {
                        Ok(info) => {
                            let summary = als_summary_from(&p, &info);
                            let note = format!(
                                "imported {} ({} markers, {} time sigs, {} audio clips)",
                                summary.name,
                                summary.markers,
                                summary.sigs,
                                summary.audio_files.len()
                            );
                            project.arrangement.songs = info.locators;
                            project.arrangement.sig_map = info.time_signatures;
                            als_summary = Some(summary);
                            (project, None, Some(note))
                        }
                        Err(error) => (
                            project,
                            None,
                            Some(format!("Live set {path} could not be imported ({error})")),
                        ),
                    }
                }
                "asd" => match mosh_als::read_asd(&p) {
                    Ok(info) => {
                        if let Some(audio) = info.companion_audio {
                            let title = crate::song::display_name(&audio);
                            startup_songs.push(audio);
                            let note = info
                                .bpm
                                .map(|b| format!("loaded {title} with .asd warp grid ({b:.1} BPM)"))
                                .unwrap_or_else(|| format!("loaded {title} via .asd companion audio"));
                            (default_project(), None, Some(note))
                        } else {
                            let note = info
                                .bpm
                                .map(|b| format!("read .asd tempo {b:.1} BPM (no companion .wav/.mp3 found)"))
                                .unwrap_or_else(|| format!("no companion .wav/.mp3 found for {path}"));
                            (default_project(), None, Some(note))
                        }
                    }
                    Err(error) => (
                        default_project(),
                        None,
                        Some(format!("Ableton .asd {path} could not be read ({error})")),
                    ),
                },
                "mp3" | "wav" => {
                    startup_songs.push(p);
                    (default_project(), None, None)
                }
                _ => match mosh_show::io::load(&path) {
                    Ok(project) => (project, Some(path), None),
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
    };

    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let proxy = event_loop.create_proxy();
    let mut shell = Shell::new(project, path, note, proxy, fps, als_summary, startup_songs);
    event_loop.run_app(&mut shell)?;
    shell.shutdown();
    Ok(())
}

/// The command line: `ilanaVisual [project.ron] [--fps <n>]`.
///
/// `--fps` is the stage's frame rate cap, `0` for no cap; absent means
/// [`mosh_render::DEFAULT_MAX_FPS`]. A cap is what keeps a 120 Hz panel from drawing 120 frames a
/// second, which is twice the GPU time per second the design's budget is written for.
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
}
