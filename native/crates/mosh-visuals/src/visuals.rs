//! The facade the app calls once per layer per frame. Owner: V-scenes (Task 2.1) may change the
//! bodies; the public signatures are frozen by the coordinator.

use mosh_core::{AnalysisFrame, ClipParams, EffectKind, EffectSlot, LayerState, TransitionKind};
use mosh_render::{FlashLimiter, FrameRecorder, Gpu, LayerTarget, RenderError};

use crate::camera::CameraLayer;
use crate::effects::EffectChain;
use crate::fluid::FluidVisualizer;
use crate::mosh::MoshPass;
use crate::overlay::OverlayLayer;
use crate::particles::Particles;
use crate::scenes::{SceneClock, Scenes};
use crate::text::TextLayer;
use crate::transitions::TransitionPass;

/// The mosh strength a Datamosh clip change runs at, even when the clip has no mosh slot of its
/// own. `0.9` sits above the coarse block threshold (`0.85`), matching a strong datamosh cut.
const CARRY_AMOUNT: f32 = 0.9;

/// Base sub-layer index used by outgoing transition clips so their overlay/camera/text media stays
/// disjoint from active layers (`0..8`) and the preview audition slot (`8`).
pub const TRANSITION_FROM_LAYER_BASE: usize = 16;

/// Sub-layer index for `layer`'s outgoing transition clip.
pub fn transition_from_layer(layer: usize) -> usize {
    TRANSITION_FROM_LAYER_BASE + layer
}

/// Which target holds a layer's current picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Scene,
    Mosh,
    Effects,
    Transition,
}

/// Per-layer GPU state: one scene target and three post targets at the layer's internal size.
///
/// The scene target holds a ping-pong pair so [`MoshPass`] can read last frame's source picture
/// directly for its residual (`src - prev_src`) without a per-frame full-size copy pass. The mosh
/// and effects targets also keep a ping-pong pair for feedback and echo history; only the
/// transition output target holds a single image.
pub struct LayerSlot {
    pub layer: usize,
    pub scene: LayerTarget,
    /// [mosh, effects, transition]
    pub post: [LayerTarget; 3],
    /// Where this frame's picture ended up.
    pub output_stage: Stage,
    /// Where last frame's picture ended up (a transition's "from" picture).
    pub last_output_stage: Stage,
    /// The clip drawn last frame, to notice a clip change.
    pub last_clip: Option<u32>,
    /// Full state drawn on the previous frame (fallback outgoing clip when caller uses `draw_layer`).
    last_state: Option<LayerState>,
    /// Captured outgoing clip state preserved for the duration of an active blending transition.
    from_state: Option<LayerState>,
    /// Lazy ping-pong effects target for non-Mosh FX on a live outgoing clip during transitions.
    from_effects: Option<LayerTarget>,
    /// The scene clock of the clip on this layer, and of the clip a transition is leaving.
    clock: SceneClock,
    from_clock: SceneClock,
}

impl LayerSlot {
    pub fn new(gpu: &Gpu, layer: usize, width: u32, height: u32) -> LayerSlot {
        LayerSlot {
            layer,
            scene: LayerTarget::new(gpu, width, height),
            post: [
                LayerTarget::new(gpu, width, height),
                LayerTarget::new(gpu, width, height),
                LayerTarget::new_single(gpu, width, height),
            ],
            output_stage: Stage::Scene,
            last_output_stage: Stage::Scene,
            last_clip: None,
            last_state: None,
            from_state: None,
            from_effects: None,
            clock: SceneClock::default(),
            from_clock: SceneClock::default(),
        }
    }

    pub fn target(&self, stage: Stage) -> &LayerTarget {
        match stage {
            Stage::Scene => &self.scene,
            Stage::Mosh => &self.post[0],
            Stage::Effects => &self.post[1],
            Stage::Transition => &self.post[2],
        }
    }

    /// The picture to composite this frame.
    pub fn output(&self) -> &LayerTarget {
        self.target(self.output_stage)
    }
}

/// Everything that draws layers. One per app, shared by all layers.
pub struct Visuals {
    pub scenes: Scenes,
    pub fluid: FluidVisualizer,
    pub overlay: OverlayLayer,
    pub camera: CameraLayer,
    pub text: TextLayer,
    pub particles: Particles,
    pub mosh: MoshPass,
    pub effects: EffectChain,
    pub transitions: TransitionPass,
    pub flash: FlashLimiter,
}

impl Visuals {
    /// `width`/`height`: the layers' internal size (output size times `Layer::internal_scale`).
    pub fn new(gpu: &Gpu, width: u32, height: u32) -> Result<Visuals, RenderError> {
        Ok(Visuals {
            scenes: Scenes::new(gpu)?,
            fluid: FluidVisualizer::new(gpu, width, height)?,
            overlay: OverlayLayer::new(gpu)?,
            camera: CameraLayer::new(gpu)?,
            text: TextLayer::new(gpu)?,
            particles: Particles::new(gpu, width, height)?,
            mosh: MoshPass::new(gpu, width, height)?,
            effects: EffectChain::new(gpu)?,
            transitions: TransitionPass::new(gpu)?,
            flash: FlashLimiter::new(),
        })
    }

    /// The layers' internal size changed (another display, a resized window). Every pipeline, the
    /// text sheets, the open camera and the custom scenes stay: only the particles' trails are
    /// that size, and the other passes follow the target they draw into.
    pub fn resize(&mut self, gpu: &Gpu, width: u32, height: u32) {
        gpu.wait_idle();
        self.fluid.resize(width, height);
        self.particles.resize(width, height);
    }

    /// Draw one layer for this frame. `t` is seconds since the app started (for animation that
    /// does not follow the beat). Video for overlay clips is supplied through `self.overlay`.
    pub fn draw_layer(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        slot: &mut LayerSlot,
        state: &LayerState,
        frame: &AnalysisFrame,
        t: f32,
    ) -> Result<(), RenderError> {
        self.draw_layer_with_from(rec, slot, state, None, frame, t)
    }

    /// Draw one layer with an explicit live outgoing clip state (`from_override`) during an active
    /// `Crossfade`, `Melt`, or `Strobe` transition so both scenes keep animating together.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_layer_with_from(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        slot: &mut LayerSlot,
        state: &LayerState,
        from_override: Option<&LayerState>,
        frame: &AnalysisFrame,
        t: f32,
    ) -> Result<(), RenderError> {
        slot.last_output_stage = slot.output_stage;
        slot.output_stage = Stage::Scene;
        let Some(visualizer) = state.visualizer.as_deref() else {
            if slot.last_clip.take().is_some() {
                self.mosh.invalidate(slot.layer);
                self.overlay.clear_layer(slot.layer);
                self.overlay.clear_layer(transition_from_layer(slot.layer));
                rec.clear(&slot.post[1])?;
            }
            slot.last_state = None;
            slot.from_state = None;
            return Ok(());
        };

        // Transition dispatch:
        // - Active blends (`Crossfade`, `Melt`, `Strobe` while `progress < 1.0`) render the
        //   outgoing clip live alongside the incoming clip, and take a fresh I-frame on the
        //   incoming mosh pass so `A -> B` does not mix A's stale mosh buffer into B.
        // - Finished (`progress >= 1.0`) `Crossfade` / `Melt` single-frame test entries preserve the
        //   legacy `decide()` P-frame / carry-over semantics.
        // - `Datamosh` carries the outgoing picture across via `MoshPass::carry_over`.
        let entry = state
            .transition
            .map_or(TransitionKind::Cut, |transition| transition.kind);
        let active_blend = state.transition.is_some_and(|tr| {
            matches!(
                tr.kind,
                TransitionKind::Crossfade | TransitionKind::Melt | TransitionKind::Strobe
            ) && tr.progress < 1.0
        });
        let carry_entry =
            entry == TransitionKind::Datamosh || (entry == TransitionKind::Melt && !active_blend);
        if state.clip != slot.last_clip {
            // The outgoing clip keeps running from where it was; the new one picks up from there too.
            slot.from_clock = slot.clock;
            if active_blend {
                slot.from_state = slot.last_state.clone();
                self.mosh.invalidate(slot.layer);
                let from = slot.target(slot.last_output_stage);
                self.transitions.begin(rec, slot.layer, from)?;
                if let Some(fx) = slot.from_effects.as_ref() {
                    rec.clear(fx)?;
                }
            } else {
                slot.from_state = None;
                match entry {
                    TransitionKind::Crossfade => {}
                    TransitionKind::Datamosh | TransitionKind::Melt => {
                        self.mosh.carry_over(slot.layer);
                    }
                    TransitionKind::Cut | TransitionKind::Strobe => {
                        self.mosh.invalidate(slot.layer);
                    }
                }
                if entry != TransitionKind::Cut && entry != TransitionKind::Datamosh {
                    let from = slot.target(slot.last_output_stage);
                    self.transitions.begin(rec, slot.layer, from)?;
                }
            }
            // Clear Echo history and stale overlay textures on clip entry (after copying `from`
            // so fallback snapshots still see the previous clip's effected tail).
            rec.clear(&slot.post[1])?;
            self.overlay.clear_if_stale(slot.layer);
        }
        slot.last_clip = state.clip;
        if !active_blend {
            slot.from_state = None;
            self.overlay.clear_layer(transition_from_layer(slot.layer));
        }

        if visualizer == "fluid" {
            self.fluid.draw(rec, &slot.scene, frame, &state.params, t)?;
        } else if visualizer == "overlay" {
            self.overlay
                .draw_with_params(rec, slot.layer, &slot.scene, &state.params)?;
        } else if visualizer == "camera" {
            self.camera
                .draw(rec, slot.layer, &slot.scene, &state.params)?;
        } else if visualizer == "text" {
            self.text
                .draw(rec, slot.layer, &slot.scene, frame, &state.params, t)?;
        } else if visualizer == "particles" {
            self.particles
                .draw(rec, slot.layer, &slot.scene, frame, &state.params, t)?;
        } else {
            let clock = slot.clock.advance(t, state.params.p[0]);
            self.scenes
                .draw_clocked(rec, &slot.scene, visualizer, frame, &state.params, t, clock)?;
        }

        let (mut mosh, bloom) = state
            .effects
            .iter()
            .filter(|e| e.kind == EffectKind::Mosh)
            .fold((0.0f32, 0.0f32), |(max_amt, max_bloom), e| {
                let next_bloom = if e.amount > 0.0 {
                    max_bloom.max(e.param)
                } else {
                    max_bloom
                };
                (max_amt.max(e.amount), next_bloom)
            });
        if carry_entry {
            // Taper Datamosh carry-over during the final quarter of the transition so slow/smooth
            // incoming scenes transition cleanly by `progress = 1.0` instead of snapping.
            let carry = match state.transition {
                Some(tr) if tr.kind == TransitionKind::Datamosh && tr.progress > 0.75 => {
                    let tail = ((tr.progress - 0.75) / 0.25).clamp(0.0, 1.0);
                    CARRY_AMOUNT * (1.0 - tail * 0.65)
                }
                _ => CARRY_AMOUNT,
            };
            mosh = mosh.max(carry);
        }
        let freeze = MoshPass::bloom_freeze(bloom, frame.bar_phase);
        if mosh > 0.0 {
            self.mosh.set_freeze(slot.layer, freeze);
            if self.mosh.apply(
                rec,
                slot.layer,
                slot.target(slot.output_stage),
                &slot.post[0],
                mosh,
                frame,
                self.fluid.velocity(),
            )? {
                slot.output_stage = Stage::Mosh;
            }
        } else {
            // No mosh slot on a layer that moshed last frame is an I-frame, not a gap: the web app
            // does `if (m <= 0.001) iframe = 1`, so the buffer is forgotten here instead of the
            // next mosh frame carrying a picture the show has already left behind.
            self.mosh.invalidate(slot.layer);
        }

        if self.effects.apply(
            rec,
            slot.target(slot.output_stage),
            &slot.post[1],
            &state.effects,
            frame,
            t,
        )? {
            slot.output_stage = Stage::Effects;
        } else if slot.last_output_stage == Stage::Effects {
            rec.clear(&slot.post[1])?;
        }

        let mut from_used_effects = false;
        if active_blend {
            let from_clip_state = from_override
                .filter(|s| s.visualizer.is_some())
                .or(slot.from_state.as_ref());
            if let Some(from_st) = from_clip_state
                && let Some(from_vis) = from_st.visualizer.as_deref()
            {
                let (w, h) = (slot.scene.width(), slot.scene.height());
                let from_media_layer = transition_from_layer(slot.layer);
                if let Some(from_target) =
                    self.transitions.ensure_saved(rec.gpu(), slot.layer, w, h)
                {
                    let drew_live = draw_outgoing_visualizer(
                        rec,
                        &mut self.scenes,
                        &mut self.fluid,
                        &mut self.overlay,
                        &mut self.camera,
                        &mut self.text,
                        &mut self.particles,
                        slot.layer,
                        from_media_layer,
                        visualizer,
                        from_vis,
                        from_target,
                        frame,
                        &from_st.params,
                        t,
                        &mut slot.from_clock,
                    )?;
                    if drew_live && has_non_mosh_effects(&from_st.effects) {
                        let fx_rebuild = slot
                            .from_effects
                            .as_ref()
                            .is_none_or(|fx| (fx.width(), fx.height()) != (w, h));
                        if fx_rebuild {
                            slot.from_effects = Some(LayerTarget::new(rec.gpu(), w, h));
                        }
                        if let Some(fx_dst) = slot.from_effects.as_ref()
                            && self.effects.apply(
                                rec,
                                from_target,
                                fx_dst,
                                &from_st.effects,
                                frame,
                                t,
                            )?
                        {
                            from_used_effects = true;
                        }
                    }
                }
            }
        }

        if let Some(transition) = &state.transition {
            let applied = if from_used_effects
                && let Some(fx_dst) = slot.from_effects.as_ref()
            {
                self.transitions.apply_from(
                    rec,
                    slot.layer,
                    fx_dst,
                    slot.target(slot.output_stage),
                    &slot.post[2],
                    transition,
                    frame,
                    &mut self.flash,
                )?
            } else {
                self.transitions.apply(
                    rec,
                    slot.layer,
                    slot.target(slot.output_stage),
                    &slot.post[2],
                    transition,
                    frame,
                    &mut self.flash,
                )?
            };
            if applied {
                slot.output_stage = Stage::Transition;
            }
        }

        let mut saved_state = state.clone();
        saved_state.transition = None;
        slot.last_state = Some(saved_state);
        Ok(())
    }
}

fn has_non_mosh_effects(effects: &[EffectSlot]) -> bool {
    effects
        .iter()
        .any(|e| e.kind != EffectKind::Mosh && e.amount.is_finite() && e.amount > 0.0)
}

#[allow(clippy::too_many_arguments)]
fn draw_outgoing_visualizer(
    rec: &mut FrameRecorder<'_>,
    scenes: &mut Scenes,
    fluid: &mut FluidVisualizer,
    overlay: &mut OverlayLayer,
    camera: &mut CameraLayer,
    text: &mut TextLayer,
    particles: &mut Particles,
    layer: usize,
    from_media_layer: usize,
    incoming_vis: &str,
    from_vis: &str,
    from_target: &LayerTarget,
    frame: &AnalysisFrame,
    params: &ClipParams,
    t: f32,
    from_clock: &mut SceneClock,
) -> Result<bool, RenderError> {
    match from_vis {
        "fluid" => {
            if incoming_vis == "fluid" {
                fluid.present_current(rec, from_target, frame, params, t)?;
            } else {
                fluid.draw(rec, from_target, frame, params, t)?;
            }
            Ok(true)
        }
        "overlay" => {
            if overlay.is_active(from_media_layer) {
                overlay.draw_with_params(rec, from_media_layer, from_target, params)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        "camera" => {
            if camera.has_slot(from_media_layer) {
                camera.draw(rec, from_media_layer, from_target, params)?;
                Ok(true)
            } else if incoming_vis == "camera" && camera.has_slot(layer) {
                camera.draw_current(rec, layer, from_target, params)?;
                Ok(true)
            } else if camera.has_slot(layer) {
                camera.draw(rec, layer, from_target, params)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        "text" => {
            if text.has_text(from_media_layer) {
                text.draw(rec, from_media_layer, from_target, frame, params, t)?;
                Ok(true)
            } else if incoming_vis != "text" && text.has_text(layer) {
                text.draw(rec, layer, from_target, frame, params, t)?;
                Ok(true)
            } else {
                Ok(false)
            }
        }
        "particles" => {
            let particle_layer = if incoming_vis != "particles" {
                layer
            } else {
                from_media_layer
            };
            particles.draw(rec, particle_layer, from_target, frame, params, t)?;
            Ok(true)
        }
        _ => {
            let clock = from_clock.advance(t, params.p[0]);
            scenes.draw_clocked(rec, from_target, from_vis, frame, params, t, clock)?;
            Ok(true)
        }
    }
}
