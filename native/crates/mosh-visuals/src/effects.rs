//! The effects lane: 14 non-Mosh FX applied in ONE pass (Mosh is not here; see `mosh`).
//! Owner: V-fx (Task 2.3). Public signatures (`EffectChain::new`, `EffectChain::apply`) are frozen.
//!
//! Reference: `gpu.js` (read-only) spreads the original eight effects over three passes — `WG_PRE`
//! (mirror, fold, crush, streak), `WG_FB` (zoom, spin, echo) and `WG_OUT` (negative) — because the
//! web app keeps that buffer next to its scene. The native chain draws a layer as
//! scene -> mosh -> effects -> transition with one target per stage (`lib.rs`), so the whole lane
//! is the single fragment pass in `mosh-shaders/wgsl/fx_effects.wgsl`.
//!
//! Amounts are clamped to 0..1 and 0 is the exact identity for every effect, so an inactive slot
//! cannot move a pixel. Audio features (`low`, `onset`, `beat_phase`, `intensity`) and `t` drive
//! the audio- and time-reactive effects (`Zoom`, `Spin`, `RgbSplit`, `Bloom`, `Strobe`, `Vhs`,
//! `Ripple`), and premultiplied source alpha is preserved across the pass.

use mosh_core::{AnalysisFrame, EffectKind, EffectSlot};
use mosh_render::{FrameRecorder, Gpu, LayerTarget, Pipeline, RenderError};

/// Bytes of the effect pass's uniform block, which is the size of
/// `struct EU` in `fx_effects.wgsl` (10 x `vec4<f32>`).
const EFFECT_UNIFORM_BYTES: usize = 160;

/// Safety cap for strobe shutter cycling (2.5 Hz => minimum 400 ms period, matching `FlashLimiter`).
const MAX_STROBE_HZ: f32 = 2.5;

/// One draw of every non-Mosh slot, in one fullscreen fragment pass.
pub struct EffectChain {
    pipeline: Pipeline,
}

impl EffectChain {
    pub fn new(gpu: &Gpu) -> Result<EffectChain, RenderError> {
        let spirv = mosh_shaders::spirv("fx_effects").ok_or(RenderError::EmptyShader)?;
        let pipeline =
            Pipeline::fullscreen(gpu, spirv, EFFECT_UNIFORM_BYTES, 2)?.with_name("fx_effects");
        Ok(EffectChain { pipeline })
    }

    /// Apply every non-Mosh slot with amount > 0 to `src`, writing `dst`. Returns `Ok(false)`
    /// (and writes nothing) when there is nothing to apply.
    pub fn apply(
        &mut self,
        rec: &mut FrameRecorder<'_>,
        src: &LayerTarget,
        dst: &LayerTarget,
        effects: &[EffectSlot],
        frame: &AnalysisFrame,
        t: f32,
    ) -> Result<bool, RenderError> {
        let uniforms =
            EffectUniforms::build([src.width() as f32, src.height() as f32], effects, frame, t);
        if !uniforms.any() {
            return Ok(false);
        }
        // `dst` is also the echo history: its front image is last frame's effects output.
        rec.draw(&self.pipeline, dst, &uniforms.as_bytes(), &[src, dst])?;
        Ok(true)
    }
}

fn clean01(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn clean_phase(value: f32) -> f32 {
    if value.is_finite() {
        value.rem_euclid(1.0)
    } else {
        0.0
    }
}

/// The pass's uniform block. Field order and padding must match `struct EU` in
/// `fx_effects.wgsl`; the unit test below asserts the size against the reflected shader struct.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct EffectUniforms {
    res: [f32; 2],
    echo_decay: f32,
    t: f32,
    /// low, onset, beat_phase, intensity
    audio: [f32; 4],
    /// fold, mirror, zoom, spin
    fxa: [f32; 4],
    /// streak, crush, echo, negative
    fxb: [f32; 4],
    /// rgb_split, bloom, hue_grade, strobe
    fxc: [f32; 4],
    /// vhs, ripple, strobe_phase, pad0
    fxd: [f32; 4],
    /// fold wedges, mirror mode, zoom dir, spin speed
    fpa: [f32; 4],
    /// streak bands, crush block size, echo decay, negative invert/tint
    fpb: [f32; 4],
    /// rgb_split angle/spread, bloom threshold, hue_grade shift, strobe subdivision
    fpc: [f32; 4],
    /// vhs scanlines, ripple frequency, strobe_hz, pad1
    fpd: [f32; 4],
}

impl EffectUniforms {
    /// One slot per kind: the amounts of duplicate kinds are merged by `max`, later slots win ties
    /// and carry their parameter. Mosh slots belong to `mosh`, and are ignored here.
    fn build(
        res: [f32; 2],
        effects: &[EffectSlot],
        frame: &AnalysisFrame,
        t: f32,
    ) -> EffectUniforms {
        let t_clean = if t.is_finite() { t } else { 0.0 };
        let beat_phase = clean_phase(frame.beat_phase);
        let mut uniforms = EffectUniforms {
            res,
            t: t_clean,
            audio: [
                clean01(frame.bands[0]),
                clean01(frame.onset),
                beat_phase,
                clean01(frame.intensity),
            ],
            ..EffectUniforms::default()
        };
        for slot in effects {
            let amount = clean01(slot.amount);
            if amount <= 0.0 {
                continue;
            }
            let param = clean01(slot.param);
            let (amount_slot, param_slot) = match slot.kind {
                EffectKind::Fold => (&mut uniforms.fxa[0], &mut uniforms.fpa[0]),
                EffectKind::Mirror => (&mut uniforms.fxa[1], &mut uniforms.fpa[1]),
                EffectKind::Zoom => (&mut uniforms.fxa[2], &mut uniforms.fpa[2]),
                EffectKind::Spin => (&mut uniforms.fxa[3], &mut uniforms.fpa[3]),
                EffectKind::Streak => (&mut uniforms.fxb[0], &mut uniforms.fpb[0]),
                EffectKind::Crush => (&mut uniforms.fxb[1], &mut uniforms.fpb[1]),
                EffectKind::Echo => (&mut uniforms.fxb[2], &mut uniforms.fpb[2]),
                EffectKind::Negative => (&mut uniforms.fxb[3], &mut uniforms.fpb[3]),
                EffectKind::RgbSplit => (&mut uniforms.fxc[0], &mut uniforms.fpc[0]),
                EffectKind::Bloom => (&mut uniforms.fxc[1], &mut uniforms.fpc[1]),
                EffectKind::HueGrade => (&mut uniforms.fxc[2], &mut uniforms.fpc[2]),
                EffectKind::Strobe => (&mut uniforms.fxc[3], &mut uniforms.fpc[3]),
                EffectKind::Vhs => (&mut uniforms.fxd[0], &mut uniforms.fpd[0]),
                EffectKind::Ripple => (&mut uniforms.fxd[1], &mut uniforms.fpd[1]),
                EffectKind::Mosh => continue,
            };
            if amount >= *amount_slot {
                *amount_slot = amount;
                *param_slot = param;
            }
        }
        // Derive echo decay from the winning Echo slot's param so weaker duplicate slots cannot
        // overwrite it.
        if uniforms.fxb[2] > 0.0 {
            uniforms.echo_decay = 0.72 + 0.22 * uniforms.fpb[2];
        }
        // Derive flash-safe strobe phase and rate (capped at MAX_STROBE_HZ = 2.5 Hz / >= 400 ms).
        if uniforms.fxc[3] > 0.0 {
            let bpm = if frame.tempo_bpm.is_finite() && frame.tempo_bpm > 1.0 {
                frame.tempo_bpm
            } else {
                120.0
            };
            let beats_per_sec = bpm / 60.0;
            let desired_subdiv = if uniforms.fpc[3] < 0.25 {
                0.25
            } else if uniforms.fpc[3] < 0.50 {
                0.50
            } else if uniforms.fpc[3] < 0.75 {
                1.00
            } else {
                2.00
            };
            let safe_hz = (beats_per_sec * desired_subdiv).min(MAX_STROBE_HZ);
            let safe_subdiv = safe_hz / beats_per_sec;
            let phase = if frame.playing || frame.beat_index != 0 || beat_phase > 0.0 {
                ((frame.beat_index as f64 + f64::from(beat_phase)) * f64::from(safe_subdiv))
                    .rem_euclid(1.0) as f32
            } else {
                (f64::from(t_clean) * f64::from(safe_hz)).rem_euclid(1.0) as f32
            };
            uniforms.fxd[2] = phase;
            uniforms.fpd[2] = safe_hz;
        }
        uniforms
    }

    /// True when at least one non-Mosh effect slot is active.
    fn any(&self) -> bool {
        self.fxa
            .iter()
            .chain(&self.fxb)
            .chain(&self.fxc)
            .chain(&self.fxd[..2])
            .any(|value| *value > 0.0)
    }

    fn as_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(EFFECT_UNIFORM_BYTES);
        let fields = [self.res[0], self.res[1], self.echo_decay, self.t]
            .into_iter()
            .chain(self.audio)
            .chain(self.fxa)
            .chain(self.fxb)
            .chain(self.fxc)
            .chain(self.fxd)
            .chain(self.fpa)
            .chain(self.fpb)
            .chain(self.fpc)
            .chain(self.fpd);
        for value in fields {
            out.extend_from_slice(&value.to_le_bytes());
        }
        debug_assert_eq!(out.len(), EFFECT_UNIFORM_BYTES);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::size_of;

    fn slot(kind: EffectKind, amount: f32, param: f32) -> EffectSlot {
        EffectSlot {
            kind,
            amount,
            param,
        }
    }

    #[test]
    fn uniform_block_matches_the_shader() {
        assert_eq!(size_of::<EffectUniforms>(), EFFECT_UNIFORM_BYTES);
        assert_eq!(
            mosh_shaders::uniform_bytes("fx_effects"),
            Some(EFFECT_UNIFORM_BYTES as u32),
            "fx_effects.wgsl struct EU and EffectUniforms disagree"
        );
        let frame = AnalysisFrame {
            bands: [0.25, 0.5, 0.75],
            onset: 0.6,
            beat_phase: 0.4,
            intensity: 0.8,
            ..AnalysisFrame::default()
        };
        let empty = EffectUniforms::build([320.0, 180.0], &[], &frame, 12.5);
        let bytes = empty.as_bytes();
        assert_eq!(bytes.len(), EFFECT_UNIFORM_BYTES);
        let at = |idx: usize| {
            f32::from_le_bytes([
                bytes[idx * 4],
                bytes[idx * 4 + 1],
                bytes[idx * 4 + 2],
                bytes[idx * 4 + 3],
            ])
        };
        assert_eq!(at(0), 320.0);
        assert_eq!(at(1), 180.0);
        assert_eq!(at(2), 0.0);
        assert_eq!(at(3), 12.5);
        assert_eq!(at(4), 0.25);
        assert_eq!(at(5), 0.6);
        assert_eq!(at(6), 0.4);
        assert_eq!(at(7), 0.8);
    }

    #[test]
    fn only_active_slots_reach_the_uniform() {
        let active_frame = AnalysisFrame {
            bands: [0.9, 0.3, 0.1],
            onset: 0.7,
            beat_phase: 0.25,
            intensity: 0.85,
            tempo_bpm: 128.0,
            playing: true,
            ..AnalysisFrame::default()
        };
        let zero = EffectUniforms::build(
            [64.0, 36.0],
            &[
                slot(EffectKind::Fold, 0.0, 0.5),
                slot(EffectKind::Strobe, 0.0, 0.9),
                slot(EffectKind::Mosh, 1.0, 0.5),
            ],
            &active_frame,
            5.0,
        );
        assert!(
            !zero.any(),
            "zeroed FX and Mosh slots are nothing to apply even when audio/t are non-zero"
        );

        let one = EffectUniforms::build(
            [64.0, 36.0],
            &[
                slot(EffectKind::Fold, 0.5, 0.3),
                slot(EffectKind::Fold, 0.75, 0.6),
            ],
            &AnalysisFrame::default(),
            0.0,
        );
        assert_eq!(one.fxa[0], 0.75, "duplicate kinds merge by max");
        assert_eq!(one.fpa[0], 0.6, "the winning amount carries its parameter");
        assert!(one.any());

        // Echo duplicate-slot bug check: a weaker trailing slot must NOT overwrite echo_decay.
        let echo_strong_first = EffectUniforms::build(
            [64.0, 36.0],
            &[
                slot(EffectKind::Echo, 0.9, 0.8),
                slot(EffectKind::Echo, 0.3, 0.1),
            ],
            &AnalysisFrame::default(),
            0.0,
        );
        assert_eq!(echo_strong_first.fxb[2], 0.9);
        assert_eq!(echo_strong_first.fpb[2], 0.8);
        assert!((echo_strong_first.echo_decay - (0.72 + 0.22 * 0.8)).abs() < 1e-6);

        let echo_strong_second = EffectUniforms::build(
            [64.0, 36.0],
            &[
                slot(EffectKind::Echo, 0.5, 0.2),
                slot(EffectKind::Echo, 0.8, 0.9),
            ],
            &AnalysisFrame::default(),
            0.0,
        );
        assert_eq!(echo_strong_second.fxb[2], 0.8);
        assert_eq!(echo_strong_second.fpb[2], 0.9);
        assert!((echo_strong_second.echo_decay - (0.72 + 0.22 * 0.9)).abs() < 1e-6);

        // Every kind lands in its own slot and nothing else moves.
        for (kind, bank, lane) in [
            (EffectKind::Fold, 0, 0),
            (EffectKind::Mirror, 0, 1),
            (EffectKind::Zoom, 0, 2),
            (EffectKind::Spin, 0, 3),
            (EffectKind::Streak, 1, 0),
            (EffectKind::Crush, 1, 1),
            (EffectKind::Echo, 1, 2),
            (EffectKind::Negative, 1, 3),
            (EffectKind::RgbSplit, 2, 0),
            (EffectKind::Bloom, 2, 1),
            (EffectKind::HueGrade, 2, 2),
            (EffectKind::Strobe, 2, 3),
            (EffectKind::Vhs, 3, 0),
            (EffectKind::Ripple, 3, 1),
        ] {
            let uniforms = EffectUniforms::build(
                [8.0, 8.0],
                &[slot(kind, 0.4, 0.9)],
                &AnalysisFrame::default(),
                0.0,
            );
            let amount_banks = [uniforms.fxa, uniforms.fxb, uniforms.fxc, uniforms.fxd];
            let param_banks = [uniforms.fpa, uniforms.fpb, uniforms.fpc, uniforms.fpd];
            assert_eq!(amount_banks[bank][lane], 0.4, "{kind:?} amount");
            assert_eq!(param_banks[bank][lane], 0.9, "{kind:?} param");

            // Check the 14 effect amount slots (skip derived strobe_phase at bank 3 lane 2).
            let mut other_active = 0usize;
            for (b, row) in amount_banks.iter().enumerate() {
                let limit = if b == 3 { 2 } else { 4 };
                for (l, &val) in row.iter().enumerate().take(limit) {
                    if (b, l) != (bank, lane) && val > 0.0 {
                        other_active += 1;
                    }
                }
            }
            assert_eq!(other_active, 0, "{kind:?} moved another slot");
        }
    }

    #[test]
    fn strobe_enforces_safe_frequency_cap() {
        for bpm in [0.0, 60.0, 120.0, 180.0, 300.0, 600.0] {
            for param in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let frame = AnalysisFrame {
                    tempo_bpm: bpm,
                    playing: true,
                    beat_index: 3,
                    beat_phase: 0.4,
                    ..AnalysisFrame::default()
                };
                let uniforms = EffectUniforms::build(
                    [64.0, 36.0],
                    &[slot(EffectKind::Strobe, 1.0, param)],
                    &frame,
                    1.25,
                );
                let hz = uniforms.fpd[2];
                let phase = uniforms.fxd[2];
                assert!(
                    hz > 0.0 && hz <= MAX_STROBE_HZ + 1e-6,
                    "bpm={bpm} param={param}: unsafe strobe frequency {hz} Hz"
                );
                assert!(
                    (0.0..1.0).contains(&phase),
                    "bpm={bpm} param={param}: phase {phase} out of [0, 1)"
                );
            }
        }

        let phase_a = EffectUniforms::build(
            [64.0, 36.0],
            &[slot(EffectKind::Strobe, 1.0, 0.5)],
            &AnalysisFrame {
                tempo_bpm: 120.0,
                playing: true,
                beat_phase: 0.1,
                ..AnalysisFrame::default()
            },
            0.0,
        )
        .fxd[2];
        let phase_b = EffectUniforms::build(
            [64.0, 36.0],
            &[slot(EffectKind::Strobe, 1.0, 0.5)],
            &AnalysisFrame {
                tempo_bpm: 120.0,
                playing: true,
                beat_phase: 0.7,
                ..AnalysisFrame::default()
            },
            0.0,
        )
        .fxd[2];
        assert_ne!(phase_a, phase_b, "strobe phase should track beat_phase");

        let time_a = EffectUniforms::build(
            [64.0, 36.0],
            &[slot(EffectKind::Strobe, 1.0, 0.5)],
            &AnalysisFrame::default(),
            0.0,
        )
        .fxd[2];
        let time_b = EffectUniforms::build(
            [64.0, 36.0],
            &[slot(EffectKind::Strobe, 1.0, 0.5)],
            &AnalysisFrame::default(),
            0.25,
        )
        .fxd[2];
        assert_ne!(time_a, time_b, "strobe phase should track time t when stopped");
    }
}
