//! Overlay video layers: decoded frames (mosh-video) uploaded and drawn into a layer. Owner:
//! V-overlay (Task 2.8); the HAP/transparency path is O-hap's. Existing signatures are frozen.
//!
//! Two kinds of frame arrive here from `mosh_video::VideoSource`, one per decoder:
//!
//! * a Media Foundation frame: BGRA, handed over with [`OverlayLayer::set_frame`], uploaded into a
//!   `B8G8R8A8_UNORM` texture and drawn with cover scaling (opaque, as v1 always was);
//! * a HAP frame: BC1/BC3/BC4 blocks, handed over with [`OverlayLayer::set_hap_frame`] and copied
//!   straight into a block-compressed texture — no CPU pixel decode — then drawn by the HAP cover
//!   pass, which applies HAP Q's scaled YCoCg and HAP's alpha.
//!
//! # Alpha
//!
//! HAP stores **straight** (un-premultiplied) colour with alpha: `Hap5`'s BC3 alpha channel, or
//! `HapM` (HAP Q Alpha)'s separate BC4 plane. The HAP pass premultiplies in the shader, once, so
//! the layer target holds a premultiplied picture. That is what the compositor's
//! `BlendMode::Normal` expects (`src + dst * (1 - alpha)`), so a transparent part of a HAP overlay
//! shows the layers underneath instead of black.
//!
//! # Cost
//!
//! Both halves of an overlay — the staging copy and the cover draw — are recorded into the
//! `FrameRecorder`'s command buffer, so an overlay layer adds no submission and no fence wait to
//! the frame (it used to be 1.7-2.6 ms of CPU wait per layer per frame in debug builds). The
//! staging buffer it writes belongs to the frame slot the recorder will claim, so the CPU never
//! overwrites bytes a queued copy is still reading.
//!
//! One texture set per layer index, reused for every frame of that size; a clip change or a resize
//! reallocates once. A layer with no frame draws transparent black, so a stopped overlay never
//! shows a stale picture.

use mosh_core::ClipParams;
use mosh_render::upload::{BlockFormat, CoverPass, HapCoverPass, OverlayTransform, VideoTexture};
use mosh_render::{FrameRecorder, Gpu, LayerTarget, RenderError};

/// The eight parameters of an `"overlay"` (Video) clip — all neutral at `0.0` so a default clip
/// draws unmodified cover-scaled video at `1.0x` speed (matching `camera`):
/// - `p[0]` Speed: `0.0` = `1.0x`, `1.0` = `4.0x`
/// - `p[1]` Zoom: `0.0` = `1.0x`, `1.0` = `3.0x`
/// - `p[2]` Fit: `0.0` = Cover (fill/crop), `1.0` = Contain (letterbox)
/// - `p[3]` Luma Key: `0.0` = Off, `> 0.0` keys dark pixels transparent
/// - `p[4]` Mirror: `0..0.25` Off, `0.25..0.5` Horiz, `0.5..0.75` Vert, `0.75..1.0` Quad
/// - `p[5]` Loop: `< 0.5` Forward loop, `>= 0.5` Ping-Pong
/// - `p[6]` Rotate: `0.0` = `0°`, `0.0..1.0` = `0°..360°`
/// - `p[7]` Bright: `0.0` = `1.0x`, `1.0` = `2.0x`
pub const PARAMS: [&str; 8] = [
    "Speed", "Zoom", "Fit", "Luma Key", "Mirror", "Loop", "Rotate", "Bright",
];

/// Map `p[0]` to a playback speed multiplier (`0.0 -> 1.0x`, `1.0 -> 4.0x`).
pub fn playback_speed(p0: f32) -> f64 {
    1.0 + f64::from(p0.clamp(0.0, 1.0)) * 3.0
}

/// True when `p[5]` selects ping-pong looping (`>= 0.5`).
pub fn is_ping_pong(p5: f32) -> bool {
    p5 >= 0.5
}

/// Convert a clip's `ClipParams` into the GPU overlay shader's [`OverlayTransform`].
/// Strictly neutral (`OverlayTransform::default()`) when `params.p == [0.0; 8]`.
pub fn transform_from_params(params: &ClipParams) -> OverlayTransform {
    let p = params.p;
    let zoom = 1.0 + p[1].clamp(0.0, 1.0) * 2.0;
    let fit = p[2].clamp(0.0, 1.0);
    let luma_key = p[3].clamp(0.0, 1.0);
    let mirror = if p[4] < 0.25 {
        0
    } else if p[4] < 0.5 {
        1
    } else if p[4] < 0.75 {
        2
    } else {
        3
    };
    let rotation_rad = p[6].clamp(0.0, 1.0) * std::f32::consts::TAU;
    let brightness = 1.0 + p[7].clamp(0.0, 1.0);
    OverlayTransform {
        zoom,
        fit,
        luma_key,
        mirror,
        rotation_rad,
        brightness,
    }
}

/// The shader module this pass needs (`mosh-shaders/wgsl/overlay_video.wgsl`).
const SHADER: &str = "overlay_video";

/// A show has far fewer layers than this; the cap only stops a bogus index from growing the
/// per-layer vector without bound.
const MAX_LAYERS: usize = 32;

/// What one layer index is currently showing.
///
/// Boxed: a `VideoTexture` is a large value (its staging ring is inline) and a HAP layer holds two
/// of them, so the enum would otherwise be three textures wide.
enum LayerTexture {
    /// A decoded BGRA frame (Media Foundation).
    Bgra(Box<VideoTexture>),
    /// A HAP frame: the colour plane plus, for HAP Q Alpha, a separate BC4 alpha plane.
    Hap(Box<HapTexture>),
}

impl LayerTexture {
    fn is_pending(&self) -> bool {
        match self {
            LayerTexture::Bgra(video) => video.is_pending(),
            LayerTexture::Hap(hap) => {
                hap.color.is_pending() || hap.alpha.as_ref().is_some_and(VideoTexture::is_pending)
            }
        }
    }
}

struct HapTexture {
    color: VideoTexture,
    alpha: Option<VideoTexture>,
    /// The clip's display size; the textures are padded up to 4x4 blocks from it.
    display: (u32, u32),
}

struct OverlaySlot {
    texture: LayerTexture,
    /// True once at least one frame for the current clip has been uploaded; cleared on
    /// `clear_layer` or when a clip changes without receiving a new frame (`clear_if_stale`).
    active: bool,
    /// Set by `set_frame`/`set_hap_frame` and consumed by `clear_if_stale` / `draw_transformed`.
    fresh: bool,
    /// Which picture the texture holds (see [`OverlayLayer::keep_frame`]).
    picture: Option<u64>,
}

impl OverlaySlot {
    fn new(texture: LayerTexture) -> Self {
        Self {
            texture,
            active: true,
            fresh: true,
            picture: None,
        }
    }
}

pub struct OverlayLayer {
    /// One cover pass for every BGRA layer: it only holds the pipeline, which is per-draw state,
    /// not per-layer state.
    cover: CoverPass,
    /// The HAP cover pass, when the device can sample block-compressed textures at all. `None`
    /// leaves BGRA overlays working on a device without `textureCompressionBC`; a HAP frame then
    /// returns an error instead of drawing.
    hap: Option<HapCoverPass>,
    /// One texture slot per layer index, created by that layer's first frame.
    layers: Vec<Option<OverlaySlot>>,
}

impl OverlayLayer {
    pub fn new(gpu: &Gpu) -> Result<OverlayLayer, RenderError> {
        let spirv = mosh_shaders::spirv(SHADER).ok_or(RenderError::EmptyShader)?;
        Ok(OverlayLayer {
            cover: CoverPass::new(gpu, spirv)?,
            // A device without block compression is not an error for ordinary overlays.
            hap: HapCoverPass::new(gpu).ok(),
            layers: Vec::new(),
        })
    }

    /// True when this device can draw HAP overlays (block-compressed textures).
    pub fn hap_supported(&self) -> bool {
        self.hap.is_some()
    }

    /// True when `layer` holds an active uploaded overlay frame for the current frame.
    pub fn is_active(&self, layer: usize) -> bool {
        self.layers
            .get(layer)
            .and_then(Option::as_ref)
            .is_some_and(|slot| slot.active)
    }

    /// Marks `layer` inactive without freeing its GPU texture allocation so subsequent draws emit
    /// transparent black until another frame is uploaded.
    pub fn clear_layer(&mut self, layer: usize) {
        if let Some(Some(slot)) = self.layers.get_mut(layer) {
            slot.active = false;
            slot.fresh = false;
        }
    }

    /// On clip entry inside `Visuals::draw_layer`: keeps the slot active if a new frame was just
    /// uploaded for the incoming clip, otherwise deactivates the stale frame from the old clip.
    pub(crate) fn clear_if_stale(&mut self, layer: usize) {
        if let Some(Some(slot)) = self.layers.get_mut(layer) {
            if slot.fresh {
                slot.fresh = false;
            } else {
                slot.active = false;
            }
        }
    }

    /// Show the picture `layer` already holds, when that is `picture`. Returns `false` when it holds
    /// another one, which then has to be handed over ([`Self::set_frame`], [`Self::set_hap_frame`])
    /// and named with [`Self::name_frame`].
    ///
    /// A photo is one picture for as long as it plays and a 30 fps video changes on every second
    /// frame of the stage: without this they are copied to the GPU again on each of them.
    pub fn keep_frame(&mut self, layer: usize, picture: u64) -> bool {
        let Some(Some(slot)) = self.layers.get_mut(layer) else {
            return false;
        };
        // A copy that no frame has taken yet belongs to one frame's staging buffer: hand it over
        // again, for the frame being drawn now.
        if slot.picture != Some(picture) || slot.texture.is_pending() {
            return false;
        }
        slot.active = true;
        slot.fresh = true;
        true
    }

    /// Say which picture was just handed over for `layer`.
    pub fn name_frame(&mut self, layer: usize, picture: u64) {
        if let Some(Some(slot)) = self.layers.get_mut(layer) {
            slot.picture = Some(picture);
        }
    }

    /// A frame was lost, and maybe the copies in it: every picture has to be handed over again.
    pub fn forget_frames(&mut self) {
        for slot in self.layers.iter_mut().flatten() {
            slot.picture = None;
        }
    }

    /// Hand over this frame's video picture for `layer` (BGRA8, `width * height * 4` bytes,
    /// rows tightly packed). Called by the app before `Visuals::draw_layer`.
    ///
    /// Nothing is submitted here: the copy to the GPU is recorded into the next [`Self::draw`],
    /// and a frame of the same size reuses the image, the staging buffers and the pipeline.
    pub fn set_frame(
        &mut self,
        gpu: &Gpu,
        layer: usize,
        width: u32,
        height: u32,
        bgra: &[u8],
    ) -> Result<(), RenderError> {
        if layer >= MAX_LAYERS {
            return Err(RenderError::TooManyLayers {
                max: MAX_LAYERS,
                got: layer + 1,
            });
        }
        if self.layers.len() <= layer {
            self.layers.resize_with(layer + 1, || None);
        }
        if !matches!(
            self.layers[layer],
            Some(OverlaySlot {
                texture: LayerTexture::Bgra(_),
                ..
            })
        ) {
            self.layers[layer] = Some(OverlaySlot::new(LayerTexture::Bgra(Box::new(
                VideoTexture::new(gpu, width, height)?,
            ))));
        }
        let Some(slot) = self.layers[layer].as_mut() else {
            unreachable!("the texture was created just above");
        };
        let LayerTexture::Bgra(video) = &mut slot.texture else {
            unreachable!("the texture was created as Bgra just above");
        };
        slot.picture = None;
        video.upload(gpu, width, height, bgra)?;
        slot.active = true;
        slot.fresh = true;
        Ok(())
    }

    /// Hand over this frame's HAP picture for `layer`: `data` is the colour plane's BCn block
    /// payload, `alpha` the separate BC4 plane of a `HapM` / HAP Q Alpha frame (or `None`).
    /// `width` and `height` are the clip's **display** size, which is what cover scaling and the
    /// 4x4 padding are computed against.
    ///
    /// `format` comes from `mosh_video::hap::HapFrame::format`:
    ///
    /// | `HapTextureFormat` | [`BlockFormat`] |
    /// | --- | --- |
    /// | `Bc1` | `Bc1` |
    /// | `Bc3` | `Bc3` |
    /// | `Bc3YCoCg` | `Bc3YCoCg` |
    /// | `Bc4Alpha` | `Bc4` |
    ///
    /// Nothing is submitted; the copy joins the next [`Self::draw`]'s frame, exactly like
    /// [`Self::set_frame`].
    #[allow(clippy::too_many_arguments)]
    pub fn set_hap_frame(
        &mut self,
        gpu: &Gpu,
        layer: usize,
        width: u32,
        height: u32,
        format: BlockFormat,
        data: &[u8],
        alpha: Option<&[u8]>,
    ) -> Result<(), RenderError> {
        if layer >= MAX_LAYERS {
            return Err(RenderError::TooManyLayers {
                max: MAX_LAYERS,
                got: layer + 1,
            });
        }
        if self.hap.is_none() {
            return Err(RenderError::MissingFeature("textureCompressionBC"));
        }
        if self.layers.len() <= layer {
            self.layers.resize_with(layer + 1, || None);
        }
        let same = match self.layers[layer].as_ref().map(|s| &s.texture) {
            Some(LayerTexture::Hap(hap)) => {
                hap.display == (width, height)
                    && hap.color.plane_format() == Some(format)
                    && hap.alpha.is_some() == alpha.is_some()
            }
            _ => false,
        };
        if !same {
            let color = VideoTexture::new_plane(gpu, format, width, height)?;
            let alpha_texture = match alpha {
                Some(_) => Some(VideoTexture::new_plane(gpu, BlockFormat::Bc4, width, height)?),
                None => None,
            };
            self.layers[layer] = Some(OverlaySlot::new(LayerTexture::Hap(Box::new(HapTexture {
                color,
                alpha: alpha_texture,
                display: (width, height),
            }))));
        }
        let Some(slot) = self.layers[layer].as_mut() else {
            unreachable!("the textures were created just above");
        };
        let LayerTexture::Hap(hap) = &mut slot.texture else {
            unreachable!("the textures were created as Hap just above");
        };
        slot.picture = None;
        hap.color.upload_plane(gpu, format, width, height, data)?;
        match (alpha, hap.alpha.as_mut()) {
            (Some(data), Some(texture)) => {
                texture.upload_plane(gpu, BlockFormat::Bc4, width, height, data)?;
            }
            (None, None) => {}
            _ => unreachable!("`same` checked that the alpha plane's presence matches"),
        }
        slot.active = true;
        slot.fresh = true;
        Ok(())
    }

    /// Draw `layer`'s latest picture into `dst`, scaled to cover it (aspect kept, centred), inside
    /// `rec`'s frame: one recorded copy, one recorded pass, no submission and no CPU wait.
    ///
    /// A layer that never received a frame is filled with transparent black, also inside the frame.
    pub fn draw(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        layer: usize,
        dst: &LayerTarget,
    ) -> Result<(), RenderError> {
        self.draw_transformed(rec, layer, dst, OverlayTransform::default())
    }

    /// Draw `layer`'s latest picture into `dst`, applying the clip's [`ClipParams`].
    pub fn draw_with_params(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        layer: usize,
        dst: &LayerTarget,
        params: &ClipParams,
    ) -> Result<(), RenderError> {
        self.draw_transformed(rec, layer, dst, transform_from_params(params))
    }

    fn draw_transformed(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        layer: usize,
        dst: &LayerTarget,
        xform: OverlayTransform,
    ) -> Result<(), RenderError> {
        let Some(slot) = self
            .layers
            .get_mut(layer)
            .and_then(Option::as_mut)
            .filter(|slot| slot.active)
        else {
            return rec.clear(dst);
        };
        slot.fresh = false;
        match &mut slot.texture {
            LayerTexture::Bgra(video) => {
                self.cover.record_transformed(rec, video.as_mut(), dst, xform)
            }
            LayerTexture::Hap(hap) => {
                let Some(pass) = self.hap.as_mut() else {
                    return Err(RenderError::MissingFeature("textureCompressionBC"));
                };
                pass.record_transformed(
                    rec,
                    &mut hap.color,
                    hap.alpha.as_mut(),
                    dst,
                    hap.display,
                    xform,
                )
            }
        }
    }
}
