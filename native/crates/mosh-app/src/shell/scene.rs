//! Vulkan `Scene`, `VideoBank`, and per-frame offscreen/stage rendering (`render_frame`).

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use mosh_core::{
    AnalysisFrame, BlendMode, Clip, ClipId, Layer, LayerKind, Project, RenderPlan,
};
use mosh_render::{
    AsyncReadback, BlockFormat, CompositeTarget, Compositor, FrameRecorder, Gpu, LayerTarget,
    OutputImage, Readback, RenderError, Stage,
};
use mosh_video::hap::HapTextureFormat;
use mosh_visuals::stack::{Stack, StackLayer};
use mosh_visuals::{LayerSlot, Visuals};

use crate::monitor::{LayerMix, MasterMix, MonitorSource};
use crate::preview::{
    PREVIEW_WIDTH_COMPACT, Picture, THUMB_SIZE, ThumbRequest, preview_size, thumb_frame,
};
use crate::settings::GpuChoice;
use crate::win::WindowHandle;

/// Default export resolution fallback (even dimensions for H.264 4:2:0).
pub(super) const EXPORT_SIZE: (u32, u32) = (1280, 720);

/// The renderer and every target it needs, rebuilt as a unit.
///
/// Field order is the drop order: `mosh-render` says targets, pipelines and the compositor keep a
/// clone of the device handle and must be dropped before the `Gpu`, so the device is last.
pub(super) struct Scene {
    pub(super) stage: Option<Stage>,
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
    pub(super) slots: Vec<LayerSlot>,
    /// Where a clip thumbnail is drawn (`crate::preview`), built on first use.
    pub(super) thumb: Option<LayerTarget>,
    /// Scratch targets for live solo auditioning when `MonitorSource::SelectedClip` is on an idle clip.
    clip_preview: Option<LayerTarget>,
    clip_preview_fx: Option<LayerTarget>,
    pub(super) visuals: Option<Visuals>,
    /// The internal size `visuals` was built for.
    visuals_size: (u32, u32),
    pub(super) gpu: Option<Gpu>,
    pub(super) out: (u32, u32),
}

impl Scene {
    /// A device, the visuals and one slot per layer. The stage is attached separately, because a
    /// surface can fail while the show is perfectly able to keep drawing.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn new(out: (u32, u32), layers: &[Layer]) -> Result<Scene, RenderError> {
        Self::new_with_gpu(out, layers, GpuChoice::Auto)
    }

    pub(super) fn new_with_gpu(
        out: (u32, u32),
        layers: &[Layer],
        gpu_choice: GpuChoice,
    ) -> Result<Scene, RenderError> {
        let primary = gpu_choice.primary_preference();
        let fallback = gpu_choice.fallback_preference();
        let gpu = match Gpu::new(primary) {
            Ok(gpu) => gpu,
            Err(error) => {
                eprintln!(
                    "ilanaVisual: {:?} GPU unavailable ({error}); falling back to {:?}",
                    gpu_choice, fallback
                );
                Gpu::new(fallback)?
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

    pub(super) fn adapter_name(&self) -> String {
        self.gpu
            .as_ref()
            .map(|g| g.adapter_name().to_string())
            .unwrap_or_default()
    }

    fn gpu(&self) -> Result<&Gpu, RenderError> {
        self.gpu
            .as_ref()
            .ok_or_else(|| RenderError::Stage("no device".into()))
    }

    pub(super) fn rebuild_slots(&mut self, layers: &[Layer]) {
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
    pub(super) fn rescale(&mut self, out: (u32, u32), layers: &[Layer]) -> Result<bool, RenderError> {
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
    pub(super) fn attach_stage(&mut self, handle: WindowHandle, monitor: Option<u32>) -> Result<(), RenderError> {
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

    pub(super) fn detach_stage(&mut self) {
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

struct VideoEntry {
    path: String,
    source: mosh_video::VideoSource,
    last_t_s: Option<f64>,
    accum_s: f64,
}

/// Video for overlay layers, opened on first use and reloaded if a clip's path changes.
#[derive(Default)]
pub(super) struct VideoBank {
    sources: BTreeMap<u32, VideoEntry>,
    failed: BTreeMap<u32, String>,
}

impl VideoBank {
    fn frame_for_params(
        &mut self,
        clip: &Clip,
        t_s: f64,
        params: &mosh_core::ClipParams,
    ) -> Option<&mosh_video::VideoFrame> {
        let path = clip.video.as_ref()?;
        let needs_open = self
            .sources
            .get(&clip.id)
            .is_none_or(|entry| entry.path != *path);
        if needs_open {
            self.sources.remove(&clip.id);
            if self.failed.get(&clip.id).is_some_and(|p| p == path) {
                return None;
            }
            self.failed.remove(&clip.id);
            match mosh_video::VideoSource::open(path) {
                Ok(source) => {
                    self.sources.insert(
                        clip.id,
                        VideoEntry {
                            path: path.clone(),
                            source,
                            last_t_s: None,
                            accum_s: 0.0,
                        },
                    );
                }
                Err(error) => {
                    eprintln!("ilanaVisual: overlay video {} ({path}): {error}", clip.id);
                    self.failed.insert(clip.id, path.clone());
                    return None;
                }
            }
        }
        let entry = self.sources.get_mut(&clip.id)?;
        let speed = mosh_visuals::overlay::playback_speed(params.p[0]);
        let ping_pong = mosh_visuals::overlay::is_ping_pong(params.p[5]);
        if let Some(prev) = entry.last_t_s {
            let dt = (t_s - prev).clamp(0.0, 0.25);
            entry.accum_s += dt * speed;
        }
        entry.last_t_s = Some(t_s);
        entry.source.frame_at_ex(entry.accum_s, ping_pong)
    }

    /// Release decoders for clips that were removed or pointed to a different file.
    pub(super) fn retain_clips(&mut self, clips: &[Clip]) {
        self.sources.retain(|id, entry| {
            clips
                .iter()
                .find(|c| c.id == *id)
                .and_then(|c| c.video.as_ref())
                .is_some_and(|cur| cur == &entry.path)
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
pub(super) struct Outcome {
    pub(super) cpu_ms: f32,
    pub(super) gpu_ms: f32,
    pub(super) surface_lost: bool,
    /// A preview picture recorded two frames ago.
    pub(super) preview: Option<Picture>,
    /// Thumbnails recorded two frames ago, by key.
    pub(super) thumbs: Vec<(u64, Picture)>,
    /// The thumbnail asked for this frame could not be drawn.
    pub(super) thumb_failed: Option<u64>,
}

/// The control window's pictures a frame is asked to take along.
#[derive(Default)]
pub(super) struct Pictures {
    /// Blit the presented image into the preview (or full export readback when `export` is true).
    pub(super) preview: bool,
    /// Full-resolution readback active for MP4 recording and/or Spout2/SHM virtual output.
    pub(super) export: bool,
    /// Target export dimensions (`1280×720`, `1920×1080`, or stage-native) when `export` is true.
    pub(super) export_size: (u32, u32),
    /// Target width for the live UI preview (`PREVIEW_WIDTH_COMPACT` or `PREVIEW_WIDTH`).
    pub(super) preview_width: u32,
    /// Draw this clip thumbnail at the end of the frame.
    pub(super) thumb: Option<ThumbRequest>,
}

/// Draw every visible layer of `plan` and present the result (either to the attached stage swapchain
/// or to the offscreen composite image when `OutputMode::Off`). `frame_start` is when the frame's
/// CPU work began, so `cpu_ms` covers analysis, the show and the recording but not the vsync wait.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_frame(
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
                    let Some(video) = videos.frame_for_params(clip, analysis.time_s, &state.params) else {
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
                    if let Some(video) =
                        videos.frame_for_params(clip, analysis.time_s, &clip.params)
                    {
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
    let export_dim = if pictures.export_size.0 >= 16 && pictures.export_size.1 >= 16 {
        pictures.export_size
    } else {
        EXPORT_SIZE
    };
    if let Some(stage) = scene.stage.as_mut() {
        let extent = stage.extent();
        let target_preview_size = if pictures.export {
            export_dim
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
        export_dim
    } else {
        preview_size((scene.out.0.max(1), scene.out.1.max(1)), preview_w)
    };
    let out_size = if pictures.export {
        export_dim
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

