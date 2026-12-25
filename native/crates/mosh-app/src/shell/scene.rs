//! Vulkan `Scene`, `VideoBank`, and per-frame offscreen/stage rendering (`render_frame`).

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use mosh_core::{
    AnalysisFrame, BlendMode, Clip, ClipId, ClipTransform, EffectKind, Layer, LayerKind,
    LayerState, Project, RenderPlan, TransitionKind,
};
use mosh_render::{
    AsyncReadback, BlockFormat, CompositeTarget, Compositor, FrameRecorder, Gpu, LayerTarget,
    OutputImage, Readback, RenderError, StackInput, Stage,
};
use mosh_video::hap::HapTextureFormat;
use mosh_visuals::master::MasterChain;
use mosh_visuals::stack::{Stack, StackLayer};
use mosh_visuals::{LayerSlot, Visuals};

use crate::monitor::{LayerMix, MasterMix, MonitorSource};
use crate::preview::{
    PREVIEW_WIDTH_COMPACT, Picture, THUMB_SIZE, ThumbRequest, preview_size, thumb_frame,
};
use crate::settings::GpuChoice;
use crate::win::WindowHandle;

use super::test_card::TestCard;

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
    /// The test card, from its first use until the output's size changes.
    test_card: Option<TestCard>,
    /// Adjustment and Mask layers (`mosh_visuals::stack`): allocates nothing until a show has one.
    stack: Stack,
    /// The master's devices, applied to `stacked`: allocates nothing until a show has one.
    master_chain: MasterChain,
    pub(super) slots: Vec<LayerSlot>,
    /// Which slots hold a picture that is playing. A stopped layer's target keeps its last frame,
    /// and that must not stay on the stage; frozen, the stage keeps what was playing.
    showing: Vec<bool>,
    /// Where a clip thumbnail is drawn (`crate::preview`), built on first use.
    pub(super) thumb: Option<LayerTarget>,
    /// Scratch targets for live solo auditioning when `MonitorSource::SelectedClip` is on an idle clip.
    clip_preview: Option<LayerTarget>,
    clip_preview_fx: Option<LayerTarget>,
    /// Transformed copy of the `SelectedClip` preview source when its `ClipTransform` is non-identity.
    clip_preview_xformed: Option<LayerTarget>,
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
                crate::log::line(format!(
                    "{:?} GPU unavailable ({error}); falling back to {:?}",
                    gpu_choice, fallback
                ));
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
            test_card: None,
            stack: Stack::new(),
            master_chain: MasterChain::new(),
            slots: Vec::with_capacity(layers.len()),
            showing: Vec::new(),
            thumb: None,
            clip_preview: None,
            clip_preview_fx: None,
            clip_preview_xformed: None,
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
        // The last frames may still be reading these targets, and this also runs under load, when
        // the adaptive scale steps down.
        gpu.wait_idle();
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
        let gpu = self
            .gpu
            .as_ref()
            .ok_or_else(|| RenderError::Stage("no device".into()))?;
        let (w, h) = internal_size(out, 0.5);
        // The targets dropped below may still be in a frame the GPU is drawing.
        gpu.wait_idle();
        // Building the visuals compiles every shader, so a new size (the projector, a resized
        // window) resizes the ones there are instead of holding the stage still meanwhile.
        let mut rebuilt_visuals = false;
        match self.visuals.as_mut() {
            Some(visuals) if self.visuals_size != (w, h) => visuals.resize(gpu, w, h),
            Some(_) => {}
            None => {
                self.visuals = Some(Visuals::new(gpu, w, h)?);
                rebuilt_visuals = true;
            }
        }
        self.visuals_size = (w, h);
        self.out = out;
        self.offscreen_out = None;
        self.stacked = None;
        self.master_chain = MasterChain::new();
        self.test_card = None;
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

    /// Follow the stage window to fullscreen, to a window or to another monitor. While the window
    /// is the same one its surface stays, and the `rescale` that follows sizes the swapchain: the
    /// AMD driver refuses a new surface on a window that has just gone fullscreen.
    pub(super) fn move_stage(&mut self, handle: WindowHandle, monitor: Option<u32>) -> Result<(), RenderError> {
        match (self.stage.as_mut(), handle.raw()) {
            (Some(stage), Some(raw)) if stage.is_on(raw) => {
                stage.set_monitor(monitor.map(mosh_render::MonitorId));
                Ok(())
            }
            _ => self.attach_stage(handle, monitor),
        }
    }

    pub(super) fn detach_stage(&mut self) {
        self.stage = None;
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        // Everything here is destroyed as it is dropped, before the device gets to wait for it.
        if let Some(gpu) = self.gpu.as_ref() {
            gpu.wait_idle();
        }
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
    player: mosh_video::VideoPlayer,
    last_t_s: Option<f64>,
    accum_s: f64,
    /// The bank's frame it was last asked for in.
    used: u64,
}

/// What clips that are not playing may keep in memory. A clip that comes back is there at once
/// while it is kept, and is opened again (a few frames without it) when it was not.
const IDLE_MEDIA_BYTES: usize = 512 << 20;

/// Video for overlay layers, opened on first use and reloaded if a clip's path changes.
#[derive(Default)]
pub(super) struct VideoBank {
    sources: BTreeMap<u32, VideoEntry>,
    failed: BTreeMap<u32, String>,
    frame: u64,
}

/// Which idle clips to let go, `(id, last used, bytes)`, longest unused first, so that the rest
/// fits in `budget`.
fn clips_to_release(mut idle: Vec<(u32, u64, usize)>, budget: usize) -> Vec<u32> {
    let mut held: usize = idle.iter().map(|clip| clip.2).sum();
    idle.sort_by_key(|clip| clip.1);
    let mut release = Vec::new();
    for (id, _, bytes) in idle {
        if held <= budget {
            break;
        }
        held -= bytes;
        release.push(id);
    }
    release
}

impl VideoBank {
    /// A new frame starts: clips that stopped playing beyond what may be kept are closed. Without
    /// this, a show with many photos or videos holds every one it has played so far.
    fn begin_frame(&mut self) {
        self.frame += 1;
        // Not every frame: nothing here is urgent.
        if !self.frame.is_multiple_of(64) {
            return;
        }
        let idle = self
            .sources
            .iter()
            .filter(|(_, entry)| entry.used + 2 < self.frame)
            .map(|(id, entry)| (*id, entry.used, entry.player.idle_bytes()))
            .collect();
        for id in clips_to_release(idle, IDLE_MEDIA_BYTES) {
            self.sources.remove(&id);
        }
    }

    fn frame_for_params(
        &mut self,
        clip: &Clip,
        t_s: f64,
        params: &mosh_core::ClipParams,
    ) -> Option<(&mosh_video::VideoFrame, u64)> {
        let path = clip.video.as_ref()?;
        if path.trim().is_empty() {
            return None;
        }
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
            // Opened and decoded on the player's own thread: the layer stays empty until the first
            // picture is there, and the rest of the show never waits for it.
            match mosh_video::VideoPlayer::open(path) {
                Ok(player) => {
                    self.sources.insert(
                        clip.id,
                        VideoEntry {
                            path: path.clone(),
                            player,
                            last_t_s: None,
                            accum_s: 0.0,
                            used: self.frame,
                        },
                    );
                }
                Err(error) => {
                    crate::log::line(format!("overlay video {} ({path}): {error}", clip.id));
                    self.failed.insert(clip.id, path.clone());
                    return None;
                }
            }
        }
        if let Some(entry) = self.sources.get(&clip.id)
            && let Some(error) = entry.player.take_error()
        {
            crate::log::line(format!("overlay video {} ({path}): {error}", clip.id));
            if entry.player.failed() {
                self.sources.remove(&clip.id);
                self.failed.insert(clip.id, path.clone());
                return None;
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
        entry.used = self.frame;
        entry.player.frame_at(entry.accum_s, ping_pong)?;
        entry.player.current()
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
    from_states: &[Option<LayerState>],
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

    videos.begin_frame();

    // The test card takes the place of every layer: the show goes on underneath, undrawn.
    let test_card = master.test_card && !master.blackout;
    let no_layers = RenderPlan::default();
    let (plan, master) = if test_card {
        let program = MasterMix {
            monitor_source: MonitorSource::Program,
            ..master
        };
        (&no_layers, program)
    } else {
        (plan, master)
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
    let (mut eff_opacities, visible, mut stacked) = compute_layer_visibility(
        plan,
        &kinds,
        master_alpha,
        master.crossfader,
        layer_mix,
        preview_source_idx,
    );
    // The master's devices work on the finished picture, so a show that has any composites its
    // stack first. Without them nothing here changes.
    let mut master_fx = mosh_show::mapping::resolve_master_effects(&project.master_effects, analysis);
    if master.mosh_disabled {
        master_fx.retain(|slot| slot.kind != EffectKind::Mosh);
    }
    let master_fx_on = !master_fx.is_empty() && master_alpha > 0.0 && !plan.layers.is_empty();
    stacked |= master_fx_on;
    if scene.showing.len() < plan.layers.len() {
        scene.showing.resize(plan.layers.len(), false);
    }
    for (index, opacity) in eff_opacities.iter_mut().enumerate() {
        if kinds[index] == LayerKind::Adjustment {
            continue;
        }
        if !master.hold {
            scene.showing[index] = plan.layers[index].visualizer.is_some();
        }
        if !scene.showing[index] {
            *opacity = 0.0;
        }
    }

    let effective_states: Vec<Cow<'_, LayerState>> = plan
        .layers
        .iter()
        .map(|state| effective_layer_state(state, master.mosh_disabled))
        .collect();
    let effective_from_states: Vec<Option<LayerState>> = effective_states
        .iter()
        .enumerate()
        .map(|(index, state)| {
            if !visible[index] || kinds[index] == LayerKind::Adjustment {
                return None;
            }
            let active_blend = state.transition.is_some_and(|tr| {
                matches!(
                    tr.kind,
                    TransitionKind::Crossfade | TransitionKind::Melt | TransitionKind::Strobe
                ) && tr.progress < 1.0
            });
            if !active_blend {
                return None;
            }
            from_states
                .get(index)
                .and_then(|opt| opt.as_ref())
                .filter(|fs| fs.visualizer.is_some())
                .map(|fs| effective_layer_state(fs, master.mosh_disabled).into_owned())
        })
        .collect();

    // Resolve SelectedClip audition metadata before media pre-staging so overlay/camera/text
    // audition frames are staged alongside live layers prior to `FrameRecorder::new(gpu)`.
    const AUDITION_LAYER: usize = 8;
    let audition_info: Option<(&Clip, mosh_core::ClipParams)> = if !pictures.export
        && master.monitor_source == MonitorSource::SelectedClip
        && preview_source_idx.is_none()
    {
        selected_clip
            .and_then(|id| project.clips.iter().find(|c| c.id == id))
            .map(|clip| {
                let level = analysis.level.clamp(1, 4);
                let pulse = mosh_show::mapping::beat_pulse(analysis.beat_phase);
                let p = mosh_show::mapping::resolve_params_modulated(
                    clip,
                    level,
                    pulse,
                    &clip.params.p,
                    analysis,
                );
                (
                    clip,
                    mosh_core::ClipParams {
                        p,
                        palette: clip.params.palette,
                        seed: clip.params.seed,
                    },
                )
            })
    } else {
        None
    };

    // Pre-stage all media (live layers + audition + camera capture frames) before opening a
    // `FrameRecorder`, keeping `VideoTexture` staging slots synchronized with the recorder.
    if let Some(visuals) = scene.visuals.as_mut() {
        if !master.hold {
            for (index, state) in plan.layers.iter().enumerate() {
                if !visible[index] {
                    continue;
                }
                let clip = state
                    .clip
                    .and_then(|clip_id| project.clips.iter().find(|clip| clip.id == clip_id));
                let media = clip.and_then(|c| c.video.as_deref()).unwrap_or("");
                match state.visualizer.as_deref() {
                    Some("overlay") => match clip {
                        Some(clip) => stage_overlay_clip(
                            gpu,
                            &mut visuals.overlay,
                            videos,
                            index,
                            clip,
                            analysis.time_s,
                            &state.params,
                        )?,
                        None => visuals.overlay.clear_layer(index),
                    },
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
            for (index, from_opt) in effective_from_states.iter().enumerate() {
                let from_slot = mosh_visuals::transition_from_layer(index);
                if let Some(from_st) = from_opt.as_ref() {
                    let from_clip = from_st
                        .clip
                        .and_then(|clip_id| project.clips.iter().find(|clip| clip.id == clip_id));
                    let from_media = from_clip.and_then(|c| c.video.as_deref()).unwrap_or("");
                    let incoming_vis = effective_states[index].visualizer.as_deref();
                    match from_st.visualizer.as_deref() {
                        Some("overlay") => match from_clip {
                            Some(clip) => stage_overlay_clip(
                                gpu,
                                &mut visuals.overlay,
                                videos,
                                from_slot,
                                clip,
                                analysis.time_s,
                                &from_st.params,
                            )?,
                            None => visuals.overlay.clear_layer(from_slot),
                        },
                        Some("text") => {
                            let words = from_media.strip_prefix("text:").unwrap_or("");
                            visuals.text.set_text(gpu, from_slot, words);
                        }
                        Some("camera") => {
                            let device = from_media.strip_prefix("camera:").unwrap_or("").trim();
                            let device_opt = (!device.is_empty()).then_some(device);
                            if incoming_vis != Some("camera") {
                                visuals.camera.set_source(index, device_opt);
                            } else {
                                let in_clip = effective_states[index]
                                    .clip
                                    .and_then(|id| project.clips.iter().find(|c| c.id == id));
                                let in_media =
                                    in_clip.and_then(|c| c.video.as_deref()).unwrap_or("");
                                let in_device =
                                    in_media.strip_prefix("camera:").unwrap_or("").trim();
                                if in_device != device {
                                    visuals.camera.set_source(from_slot, device_opt);
                                }
                            }
                        }
                        _ => visuals.overlay.clear_layer(from_slot),
                    }
                } else {
                    visuals.overlay.clear_layer(from_slot);
                }
            }
        }
        if let Some((clip, params)) = audition_info.as_ref() {
            let media = clip.video.as_deref().unwrap_or("");
            match clip.visualizer.as_str() {
                "overlay" => stage_overlay_clip(
                    gpu,
                    &mut visuals.overlay,
                    videos,
                    AUDITION_LAYER,
                    clip,
                    analysis.time_s,
                    params,
                )?,
                "camera" => {
                    let device = media.strip_prefix("camera:").unwrap_or("").trim();
                    visuals
                        .camera
                        .set_source(AUDITION_LAYER, (!device.is_empty()).then_some(device));
                }
                "text" => {
                    let words = media.strip_prefix("text:").unwrap_or("");
                    visuals.text.set_text(gpu, AUDITION_LAYER, words);
                }
                _ => {}
            }
        }
        if !master.hold {
            visuals.camera.stage_all(gpu)?;
        } else if audition_info
            .as_ref()
            .is_some_and(|(clip, _)| clip.visualizer == "camera")
        {
            visuals.camera.stage_frame(gpu, AUDITION_LAYER)?;
        }
    }

    let mut recorder = FrameRecorder::new(gpu);
    let mut recorded_draws = false;
    let mut audition_used_fx = false;
    let mut audition_drawn = false;
    let mut presented_meta: Vec<(Option<usize>, BlendMode, f32, ClipTransform)> = Vec::new();
    {
        let Some(visuals) = scene.visuals.as_mut() else {
            return Err(RenderError::Stage("no visuals".into()));
        };
        if !master.hold {
            for (index, state) in effective_states.iter().enumerate() {
                if !visible[index] || kinds[index] == LayerKind::Adjustment {
                    continue;
                }
                visuals.draw_layer_with_from(
                    &mut recorder,
                    &mut scene.slots[index],
                    state,
                    effective_from_states[index].as_ref(),
                    analysis,
                    t,
                )?;
                recorded_draws = true;
            }
        }
        if !stacked && master_alpha > 0.0 {
            for (index, state) in effective_states.iter().enumerate() {
                let opacity = (eff_opacities[index] * master_alpha).clamp(0.0, 1.0);
                if opacity <= 0.0 || !matches!(kinds[index], LayerKind::Visualizer | LayerKind::Overlay)
                {
                    continue;
                }
                let xform = clip_transform(project, state.clip, analysis);
                recorder.layer_transformed(scene.slots[index].output(), state.blend, opacity, xform);
                presented_meta.push((Some(index), state.blend, opacity, xform));
            }
        }
        // Live audition for `MonitorSource::SelectedClip` when the selected clip isn't currently
        // live on any layer: recorded into the same `FrameRecorder` whose media was pre-staged.
        if let Some((clip, params)) = audition_info.as_ref() {
            let audition_size = (PREVIEW_WIDTH_COMPACT, PREVIEW_WIDTH_COMPACT * 9 / 16);
            let dst = scene
                .clip_preview
                .get_or_insert_with(|| LayerTarget::new_single(gpu, audition_size.0, audition_size.1));
            let draw_ok = match clip.visualizer.as_str() {
                "fluid" => visuals.fluid.draw(&mut recorder, dst, analysis, params, t).is_ok(),
                "particles" => visuals
                    .particles
                    .draw(&mut recorder, AUDITION_LAYER, dst, analysis, params, t)
                    .is_ok(),
                "text" => visuals
                    .text
                    .draw(&mut recorder, AUDITION_LAYER, dst, analysis, params, t)
                    .is_ok(),
                "camera" => visuals
                    .camera
                    .draw(&mut recorder, AUDITION_LAYER, dst, params)
                    .is_ok(),
                "overlay" => visuals
                    .overlay
                    .draw_with_params(&mut recorder, AUDITION_LAYER, dst, params)
                    .is_ok(),
                other => visuals
                    .scenes
                    .draw(&mut recorder, dst, other, analysis, params, t)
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
            let layers: Vec<StackLayer<'_>> = effective_states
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
                    .with_transform(clip_transform(project, state.clip, analysis))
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
            recorded_draws = scene.master_chain.apply(
                &mut recorder,
                target,
                if master_fx_on { &master_fx } else { &[] },
                analysis,
                t,
                flow,
            )?;
        }
        let program = scene.master_chain.output().unwrap_or(target);
        recorder.layer(program, BlendMode::Normal, master_alpha);
        presented_meta.clear();
        presented_meta.push((None, BlendMode::Normal, master_alpha, ClipTransform::IDENTITY));
    } else {
        scene.master_chain.reset();
    }

    if test_card {
        let out = scene.out;
        if !scene.test_card.as_ref().is_some_and(|card| card.fits(out)) {
            // Until it is drawn there is no card, so a failed draw is tried again.
            scene.test_card = None;
            scene.test_card = Some(TestCard::new(gpu, &mut recorder, out)?);
            recorded_draws = true;
        }
        if let Some(card) = scene.test_card.as_ref() {
            recorder.layer(card.target(), BlendMode::Normal, 1.0);
        }
    }

    #[derive(Clone, Copy)]
    enum PreviewSrc {
        Slot(usize),
        AuditionFx,
        Audition,
    }
    let preview_src_kind = if let Some(idx) = preview_source_idx {
        Some(PreviewSrc::Slot(idx))
    } else if audition_drawn {
        Some(if audition_used_fx {
            PreviewSrc::AuditionFx
        } else {
            PreviewSrc::Audition
        })
    } else {
        None
    };
    fn resolve_preview_src<'a>(
        slots: &'a [LayerSlot],
        audition: Option<&'a LayerTarget>,
        audition_fx: Option<&'a LayerTarget>,
        kind: Option<PreviewSrc>,
    ) -> Option<&'a LayerTarget> {
        match kind? {
            PreviewSrc::Slot(idx) => Some(slots[idx].output()),
            PreviewSrc::AuditionFx => audition_fx,
            PreviewSrc::Audition => audition,
        }
    }
    let selected_xform = clip_transform(project, selected_clip, analysis);
    let wants_xformed_preview = pictures.preview
        && !pictures.export
        && master.monitor_source == MonitorSource::SelectedClip
        && preview_src_kind.is_some()
        && !selected_xform.is_identity();

    // A clip thumbnail, when this frame carries one: works both with a stage and offscreen.
    let mut capture_thumb_key = None;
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
                capture_thumb_key = Some(request.key);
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
        let mut xformed_ready = false;
        if wants_xformed_preview {
            gpu.wait_frame(recorder.submit());
            recorder = FrameRecorder::new(gpu);
            for (slot_idx, blend, opacity, xform) in &presented_meta {
                if let Some(t_ref) = match slot_idx {
                    Some(i) => Some(scene.slots[*i].output()),
                    None => scene.master_chain.output().or(scene.stacked.as_ref()),
                } {
                    recorder.layer_transformed(t_ref, *blend, *opacity, *xform);
                }
            }
            let raw_src = resolve_preview_src(
                &scene.slots,
                scene.clip_preview.as_ref(),
                scene.clip_preview_fx.as_ref(),
                preview_src_kind,
            );
            if scene.offscreen_compositor.is_none() {
                scene.offscreen_compositor = Some(Compositor::new(gpu)?);
            }
            if let (Some(compositor), Some(src)) = (scene.offscreen_compositor.as_mut(), raw_src) {
                xformed_ready = transform_preview_target(
                    gpu,
                    compositor,
                    &mut scene.clip_preview_xformed,
                    src,
                    selected_xform,
                );
            }
        }
        let preview_source = if xformed_ready {
            scene.clip_preview_xformed.as_ref()
        } else {
            resolve_preview_src(
                &scene.slots,
                scene.clip_preview.as_ref(),
                scene.clip_preview_fx.as_ref(),
                preview_src_kind,
            )
        };
        let capture = scene.thumb.as_ref().zip(capture_thumb_key);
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
        let (capture, mut thumb_failed) = if capture.is_some()
            && stage.set_capture_size(gpu, THUMB_SIZE.0, THUMB_SIZE.1).is_err()
        {
            (None, capture_thumb_key.or(thumb_failed))
        } else {
            (capture, thumb_failed)
        };
        let present = stage.present_with_sources(recorder, capture, preview_source);
        let preview = stage.take_preview().map(Picture::from);
        let mut thumbs = Vec::new();
        while let Some(picture) = stage.take_capture() {
            thumbs.push((picture.tag, Picture::from(picture)));
        }
        let _ = &mut thumb_failed;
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
    let layers = recorder.stack_inputs();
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
    let mut xformed_ready = false;
    if wants_xformed_preview {
        let raw_src = resolve_preview_src(
            &scene.slots,
            scene.clip_preview.as_ref(),
            scene.clip_preview_fx.as_ref(),
            preview_src_kind,
        );
        if let (Some(compositor), Some(src)) = (scene.offscreen_compositor.as_mut(), raw_src) {
            xformed_ready = transform_preview_target(
                gpu,
                compositor,
                &mut scene.clip_preview_xformed,
                src,
                selected_xform,
            );
        }
    }
    let preview_source = if xformed_ready {
        scene.clip_preview_xformed.as_ref()
    } else {
        resolve_preview_src(
            &scene.slots,
            scene.clip_preview.as_ref(),
            scene.clip_preview_fx.as_ref(),
            preview_src_kind,
        )
    };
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

    let capture_arg = if let Some(key) = capture_thumb_key {
        let rebuild = scene
            .offscreen_capture
            .as_ref()
            .is_none_or(|rb| rb.size() != THUMB_SIZE);
        if rebuild {
            scene.offscreen_capture = AsyncReadback::new(gpu, THUMB_SIZE.0, THUMB_SIZE.1).ok();
        }
        match (scene.offscreen_capture.as_mut(), scene.thumb.as_ref()) {
            (Some(rb), Some(target)) => Some((rb, target, key)),
            _ => {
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
    compositor.composite_stack_with_readback(&layers, out_image, preview_arg, capture_arg)?;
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

/// Compute per-layer effective opacities, visibility flags, and whether `Stack::compose` is needed.
pub(super) fn compute_layer_visibility(
    plan: &RenderPlan,
    kinds: &[LayerKind],
    master_alpha: f32,
    crossfader: f32,
    layer_mix: LayerMix,
    preview_source_idx: Option<usize>,
) -> (Vec<f32>, Vec<bool>, bool) {
    let layer_count = plan.layers.len().min(kinds.len());
    let eff_opacities: Vec<f32> = plan
        .layers
        .iter()
        .take(layer_count)
        .enumerate()
        .map(|(index, state)| {
            let gain = layer_mix.effective_gain(index, crossfader);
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
    // A Mask layer only draws if its own effective opacity is > 0 (not bypassed/solo-muted/
    // crossfaded out) AND the picture layer directly above it is visible.
    for index in 0..layer_count {
        if kinds[index] == LayerKind::Mask
            && Some(index) != preview_source_idx
            && master_alpha > 0.0
            && eff_opacities[index] > 0.0
            && plan.layers[index].visualizer.is_some()
            && index + 1 < layer_count
            && eff_opacities[index + 1] > 0.0
            && visible[index + 1]
            && matches!(kinds[index + 1], LayerKind::Visualizer | LayerKind::Overlay)
        {
            visible[index] = true;
        }
    }
    let stacked = master_alpha > 0.0
        && kinds.iter().take(layer_count).enumerate().any(|(i, kind)| match kind {
            LayerKind::Adjustment => eff_opacities[i] > 0.0,
            LayerKind::Mask => {
                visible[i] && eff_opacities[i] > 0.0 && plan.layers[i].clip.is_some()
            }
            _ => false,
        });
    (eff_opacities, visible, stacked)
}

fn clip_transform(
    project: &Project,
    clip_id: Option<ClipId>,
    analysis: &AnalysisFrame,
) -> ClipTransform {
    clip_id
        .and_then(|id| project.clips.iter().find(|c| c.id == id))
        .map_or(ClipTransform::IDENTITY, |clip| {
            mosh_show::mapping::resolve_clip_transform(clip, analysis)
        })
}

fn transform_preview_target(
    gpu: &Gpu,
    compositor: &mut Compositor,
    slot: &mut Option<LayerTarget>,
    src: &LayerTarget,
    transform: ClipTransform,
) -> bool {
    if !compositor.supports_masks() || transform.is_identity() {
        return false;
    }
    let w = src.width().max(1);
    let h = src.height().max(1);
    let rebuild = slot.as_ref().is_none_or(|t| (t.width(), t.height()) != (w, h));
    if rebuild {
        *slot = Some(LayerTarget::new(gpu, w, h));
    }
    let Some(dst) = slot.as_ref() else {
        return false;
    };
    compositor
        .composite_into(
            None,
            &[StackInput::new(src, BlendMode::Normal, 1.0).with_transform(transform)],
            dst,
        )
        .is_ok()
}

/// Upload the current frame for an overlay clip into `layer`, or clear the layer so missing/empty
/// media never leaves a stale cached frame behind.
fn stage_overlay_clip(
    gpu: &Gpu,
    overlay: &mut mosh_visuals::overlay::OverlayLayer,
    videos: &mut VideoBank,
    layer: usize,
    clip: &Clip,
    time_s: f64,
    params: &mosh_core::ClipParams,
) -> Result<(), RenderError> {
    let Some((video, picture)) = videos.frame_for_params(clip, time_s, params) else {
        overlay.clear_layer(layer);
        return Ok(());
    };
    if overlay.keep_frame(layer, picture) {
        return Ok(());
    }
    match video.hap() {
        Some(hap) => {
            let Some(format) = hap.format.map(block_format) else {
                overlay.clear_layer(layer);
                return Ok(());
            };
            if !overlay.hap_supported() {
                overlay.clear_layer(layer);
                return Ok(());
            }
            let alpha = hap.alpha.as_ref().map(|plane| plane.data.as_slice());
            overlay.set_hap_frame(gpu, layer, video.w, video.h, format, &hap.data, alpha)?;
        }
        None => {
            overlay.set_frame(gpu, layer, video.w, video.h, &video.bgra)?;
        }
    }
    overlay.name_frame(layer, picture);
    Ok(())
}

/// Return `state` unchanged when Datamosh is allowed, or a sanitized copy with all `EffectKind::Mosh`
/// slots removed and any `TransitionKind::Datamosh` downgraded to `TransitionKind::Crossfade` when
/// the global `mosh_disabled` kill-switch is active.
pub(super) fn effective_layer_state(state: &LayerState, mosh_disabled: bool) -> Cow<'_, LayerState> {
    if !mosh_disabled {
        return Cow::Borrowed(state);
    }
    let has_mosh_fx = state.effects.iter().any(|e| e.kind == EffectKind::Mosh);
    let has_mosh_tr = state
        .transition
        .is_some_and(|t| t.kind == TransitionKind::Datamosh);
    if !has_mosh_fx && !has_mosh_tr {
        return Cow::Borrowed(state);
    }
    let mut clean = state.clone();
    clean.effects.retain(|e| e.kind != EffectKind::Mosh);
    if let Some(tr) = clean.transition.as_mut()
        && tr.kind == TransitionKind::Datamosh
    {
        tr.kind = TransitionKind::Crossfade;
    }
    Cow::Owned(clean)
}

#[cfg(test)]
mod media_tests {
    use super::*;

    #[test]
    fn idle_media_is_released_longest_unused_first_and_only_over_the_budget() {
        let idle = vec![(1, 50, 400), (2, 10, 400), (3, 30, 400)];
        assert!(clips_to_release(idle.clone(), 1200).is_empty());
        assert_eq!(clips_to_release(idle.clone(), 1199), [2]);
        assert_eq!(clips_to_release(idle.clone(), 400), [2, 3]);
        assert_eq!(clips_to_release(idle, 0), [2, 3, 1]);
    }
}

#[cfg(test)]
mod mosh_disable_tests {
    use super::*;
    use mosh_core::{ActiveTransition, ClipParams, EffectSlot};

    #[test]
    fn mosh_disabled_strips_mosh_fx_and_converts_datamosh_transition() {
        let state = LayerState {
            layer: 0,
            clip: Some(1),
            visualizer: Some("tunnel".into()),
            params: ClipParams::default(),
            effects: vec![
                EffectSlot { kind: EffectKind::Mosh, amount: 0.7, param: 0.2 },
                EffectSlot { kind: EffectKind::Echo, amount: 0.4, param: 0.5 },
            ],
            transition: Some(ActiveTransition {
                kind: TransitionKind::Datamosh,
                progress: 0.3,
                from: Some(2),
            }),
            blend: BlendMode::Normal,
            opacity: 1.0,
            seed: 1,
        };
        let enabled = effective_layer_state(&state, false);
        assert_eq!(enabled.effects.len(), 2);
        assert_eq!(enabled.transition.unwrap().kind, TransitionKind::Datamosh);

        let disabled = effective_layer_state(&state, true);
        assert_eq!(disabled.effects.len(), 1);
        assert_eq!(disabled.effects[0].kind, EffectKind::Echo);
        assert_eq!(disabled.transition.unwrap().kind, TransitionKind::Crossfade);
    }

    /// Offscreen, on the real device: a stopped layer leaves the output, alone or under another
    /// one; frozen, what was playing stays, and what had stopped before does not come back.
    #[test]
    fn a_stopped_layer_leaves_the_output() {
        let (w, h) = (320u32, 180u32);
        let layers = [mosh_core::Layer::default(), mosh_core::Layer::default()];
        let mut scene = Scene::new((w, h), &layers).expect("scene");
        let mut videos = VideoBank::default();
        let project = crate::core::default_project();
        let mut step = 0;
        // The brightest channel of the output, with each layer playing or stopped.
        let mut brightest = |playing: [bool; 2], hold: bool| {
            let layers = playing.into_iter().enumerate().map(|(layer, on)| LayerState {
                layer,
                clip: None,
                visualizer: on.then(|| "tunnel".to_string()),
                params: ClipParams::default(),
                effects: Vec::new(),
                transition: None,
                blend: BlendMode::Normal,
                opacity: 1.0,
                seed: 0,
            });
            let plan = RenderPlan {
                layers: layers.collect(),
                ..RenderPlan::default()
            };
            let mut last = None;
            for _ in 0..5 {
                step += 1;
                let outcome = render_frame(
                    &mut scene,
                    &plan,
                    &[None, None],
                    &AnalysisFrame::default(),
                    step as f32 * 0.1,
                    Instant::now(),
                    &mut videos,
                    &project,
                    Pictures {
                        export: true,
                        export_size: (w, h),
                        ..Pictures::default()
                    },
                    MasterMix {
                        hold,
                        ..MasterMix::default()
                    },
                    LayerMix::default(),
                    None,
                    false,
                )
                .expect("frame");
                last = outcome.preview.or(last);
            }
            let rgba = last.expect("a picture came back").rgba;
            let pixels = rgba.as_chunks::<4>().0.iter();
            pixels.flat_map(|pixel| pixel[..3].iter().copied()).max().unwrap_or(0)
        };
        assert!(brightest([true, true], false) > 100, "both play");
        assert!(brightest([true, false], false) > 100, "one plays");
        assert_eq!(brightest([false, false], false), 0, "all stopped: black");
        assert_eq!(brightest([false, false], true), 0, "freezing brings nothing back");
        assert!(brightest([false, true], false) > 100, "plays again");
        assert!(brightest([false, false], true) > 100, "frozen: the picture stays");
        assert_eq!(brightest([false, false], false), 0, "released: black");
    }

    /// Offscreen, on the real device: a master device changes the whole output, over every layer;
    /// the datamosh switch, blackout and an empty chain each give what they gave before.
    #[test]
    fn master_devices_change_the_whole_output() {
        use mosh_core::MasterEffect;
        let (w, h) = (320u32, 180u32);
        let layers = [mosh_core::Layer::default()];
        let analysis = AnalysisFrame::default();
        let plan = RenderPlan {
            layers: vec![LayerState {
                layer: 0,
                clip: None,
                visualizer: Some("tunnel".into()),
                params: ClipParams::default(),
                effects: Vec::new(),
                transition: None,
                blend: BlendMode::Normal,
                opacity: 1.0,
                seed: 0,
            }],
            ..RenderPlan::default()
        };
        // The same moment every time, so the pictures differ only by the master.
        let picture = |chain: &[EffectKind], master: MasterMix| -> Vec<u8> {
            let mut scene = Scene::new((w, h), &layers).expect("scene");
            let mut project = crate::core::default_project();
            project.master_effects = chain
                .iter()
                .map(|&kind| MasterEffect { amount: 1.0, param: 0.0, ..MasterEffect::new(kind) })
                .collect();
            let mut last = None;
            for _ in 0..5 {
                let outcome = render_frame(
                    &mut scene,
                    &plan,
                    &[None],
                    &analysis,
                    1.0,
                    Instant::now(),
                    &mut VideoBank::default(),
                    &project,
                    Pictures { export: true, export_size: (w, h), ..Pictures::default() },
                    master,
                    LayerMix::default(),
                    None,
                    false,
                )
                .expect("frame");
                last = outcome.preview.or(last);
            }
            last.expect("a picture came back").rgba
        };
        let mean = |rgba: &[u8]| {
            let pixels = rgba.as_chunks::<4>().0.iter();
            let sum: u64 = pixels.flat_map(|p| p[..3].iter().map(|v| u64::from(*v))).sum();
            sum as f64 / (f64::from(w * h) * 3.0)
        };
        let far = |a: &[u8], b: &[u8]| a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max();
        let mix = MasterMix::default();
        let plain = picture(&[], mix);
        let negative = picture(&[EffectKind::Negative], mix);
        // The inverse is in linear light, the picture that came back is sRGB.
        let linear = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        let off = plain
            .iter()
            .zip(&negative)
            .enumerate()
            .filter(|(at, _)| at % 4 != 3)
            .map(|(_, (a, b))| (linear(*a) + linear(*b) - 1.0).abs())
            .fold(0.0f32, f32::max);
        println!("mean {:.1}, negative {:.1}, off by {off}", mean(&plain), mean(&negative));
        assert!(off < 0.02, "off by {off}");

        let no_mosh = MasterMix { mosh_disabled: true, ..mix };
        assert!(far(&plain, &picture(&[EffectKind::Mosh], no_mosh)) <= Some(1));
        let dark = MasterMix { blackout: true, ..mix };
        assert_eq!(mean(&picture(&[EffectKind::Negative], dark)), 0.0, "blackout is black");
    }

    #[test]
    fn mask_visibility_and_effective_opacity_respect_bypass_solo_and_crossfader() {
        use crate::monitor::CrossfaderBus;
        let state = |layer: usize, clip: u32| LayerState {
            layer,
            clip: Some(clip),
            visualizer: Some("tunnel".into()),
            params: ClipParams::default(),
            effects: Vec::new(),
            transition: None,
            blend: BlendMode::Normal,
            opacity: 1.0,
            seed: 1,
        };
        let plan = RenderPlan {
            layers: vec![state(0, 10), state(1, 20), state(2, 30)],
            flash_requested: false,
            events: mosh_core::EventFlags::empty(),
        };
        let kinds = [
            LayerKind::Mask,
            LayerKind::Visualizer,
            LayerKind::Adjustment,
        ];

        // Active mask below visible picture -> visible, opacity 1.0, stacked.
        let (op, vis, stacked) =
            compute_layer_visibility(&plan, &kinds, 1.0, 0.5, LayerMix::default(), None);
        assert_eq!(op, vec![1.0, 1.0, 1.0]);
        assert!(vis[0] && vis[1]);
        assert!(stacked);

        // Bypassed mask -> eff_opacity 0.0, not visible, and without an adjustment above
        // stacked stays false.
        let mut bypassed = LayerMix::default();
        bypassed.bypass[0] = true;
        let plan_two = RenderPlan {
            layers: plan.layers[..2].to_vec(),
            flash_requested: false,
            events: mosh_core::EventFlags::empty(),
        };
        let (op2, vis2, stacked2) =
            compute_layer_visibility(&plan_two, &kinds[..2], 1.0, 0.5, bypassed, None);
        assert_eq!(op2, vec![0.0, 1.0]);
        assert!(!vis2[0] && vis2[1]);
        assert!(!stacked2);

        // With active Adjustment above, bypassed mask still passes eff_opacity 0.0 so Stack skips it.
        let (op3, vis3, stacked3) =
            compute_layer_visibility(&plan, &kinds, 1.0, 0.5, bypassed, None);
        assert_eq!(op3[0], 0.0);
        assert!(!vis3[0]);
        assert!(stacked3);

        // Soloed picture above un-soloed mask -> mask gets eff_opacity 0.0 and is skipped.
        let mut solo_pic = LayerMix::default();
        solo_pic.solo[1] = true;
        let (op_solo, vis_solo, stacked_solo) =
            compute_layer_visibility(&plan_two, &kinds[..2], 1.0, 0.5, solo_pic, None);
        assert_eq!(op_solo, vec![0.0, 1.0]);
        assert!(!vis_solo[0] && vis_solo[1]);
        assert!(!stacked_solo);

        // Crossfader-faded mask (Bus A at crossfader = 1.0) -> eff_opacity 0.0.
        let mut bus_a = LayerMix::default();
        bus_a.bus[0] = CrossfaderBus::A;
        let (op_bus, vis_bus, stacked_bus) =
            compute_layer_visibility(&plan_two, &kinds[..2], 1.0, 1.0, bus_a, None);
        assert_eq!(op_bus, vec![0.0, 1.0]);
        assert!(!vis_bus[0]);
        assert!(!stacked_bus);
    }
}

