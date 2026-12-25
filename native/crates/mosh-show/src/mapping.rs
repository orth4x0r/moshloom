//! How a level and the rhythm turn a clip's parameters into the values a frame draws.
//!
//! The design's rule is `p[i] = lerp(range.lo, range.hi, base + pulse_depth[level] * beat_pulse)`:
//! the level picks the range, and the beat moves the value inside it.

use mosh_core::{
    AnalysisFrame, AudioModSource, Clip, ClipTransform, EffectSlot, MasterEffect,
    TransformMotionMode,
};

/// The web app's beat pulse (`fPulse` in `engine.c`): `exp(-4 * beat_phase)`, 1 on the beat and
/// down to `exp(-4) = 0.018` just before the next one.
pub fn beat_pulse(beat_phase: f32) -> f32 {
    (-4.0 * beat_phase.clamp(0.0, 1.0)).exp()
}

/// Sample one per-parameter audio modulation source from `frame` and `pulse` (0..=1).
pub fn sample_mod_source(source: AudioModSource, frame: &AnalysisFrame, pulse: f32) -> f32 {
    match source {
        AudioModSource::None => 0.0,
        AudioModSource::Low => frame.bands[0].clamp(0.0, 1.0),
        AudioModSource::Mid => frame.bands[1].clamp(0.0, 1.0),
        AudioModSource::High => frame.bands[2].clamp(0.0, 1.0),
        AudioModSource::Loudness => frame.loudness.clamp(0.0, 1.0),
        AudioModSource::Brightness => frame.brightness.clamp(0.0, 1.0),
        AudioModSource::Onset => frame.onset.clamp(0.0, 1.0),
        AudioModSource::Beat => pulse.clamp(0.0, 1.0),
    }
}

/// The intensity level 1..=4 for a continuous intensity, used when the analysis reports none
/// (`AnalysisFrame::level == 0`). The analysis owns the level otherwise; it has the hysteresis.
pub fn level_from_intensity(intensity: f32) -> u8 {
    let i = intensity.clamp(0.0, 1.0);
    if i < 0.25 {
        1
    } else if i < 0.5 {
        2
    } else if i < 0.75 {
        3
    } else {
        4
    }
}

/// Index 0..=3 for a level 1..=4, clamped so a bad level cannot index out of `ranges`.
pub fn level_index(level: u8) -> usize {
    (level.clamp(1, 4) - 1) as usize
}

/// The eight parameter values for this clip at `level`, from positions in 0..1 and the beat pulse.
pub fn resolve_params(clip: &Clip, level: u8, pulse: f32, base: &[f32; 8]) -> [f32; 8] {
    let level_index = level_index(level);
    let depth = clip.pulse_depth[level_index];
    let mut out = [0.0f32; 8];
    for (i, slot) in out.iter_mut().enumerate() {
        let position = (base[i] + depth * pulse).clamp(0.0, 1.0);
        let range = clip.ranges[level_index][i];
        *slot = range.lo + (range.hi - range.lo) * position;
    }
    out
}

/// Like [`resolve_params`], adding per-parameter FFT band / envelope modulation from `frame`.
pub fn resolve_params_modulated(
    clip: &Clip,
    level: u8,
    pulse: f32,
    base: &[f32; 8],
    frame: &AnalysisFrame,
) -> [f32; 8] {
    let level_index = level_index(level);
    let depth = clip.pulse_depth[level_index];
    let mut out = [0.0f32; 8];
    for (i, slot) in out.iter_mut().enumerate() {
        let pm = clip.param_mods[i];
        let mod_offset = if pm.source == AudioModSource::None {
            0.0
        } else {
            pm.amount.clamp(-1.0, 1.0) * sample_mod_source(pm.source, frame, pulse)
        };
        let position = (base[i] + depth * pulse + mod_offset).clamp(0.0, 1.0);
        let range = clip.ranges[level_index][i];
        *slot = range.lo + (range.hi - range.lo) * position;
    }
    out
}

/// What the master chain plays this frame, in its order: each device that is on, with what the
/// music adds to its amount. Devices that end up at 0 stay in, so the chain can tell a pause
/// between two hits from a device that was taken out.
pub fn resolve_master_effects(chain: &[MasterEffect], frame: &AnalysisFrame) -> Vec<EffectSlot> {
    let pulse = beat_pulse(frame.beat_phase);
    chain
        .iter()
        .filter(|device| device.on)
        .map(|device| {
            let device = device.sanitized();
            let signal = sample_mod_source(device.react.source, frame, pulse);
            let signal = if signal.is_finite() { signal } else { 0.0 };
            EffectSlot {
                kind: device.kind,
                amount: (device.amount + device.react.amount * signal).clamp(0.0, 1.0),
                param: device.param,
            }
        })
        .collect()
}

/// Deterministic SplitMix64 hash in `[-1.0, 1.0]` keyed by `(seed, beat, channel)`.
fn beat_hash_signed(seed: u64, beat: i64, channel: u64) -> f32 {
    let mut x = seed
        ^ (beat as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ channel.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    let unit = ((x >> 40) as f32) / ((1u32 << 24) as f32 - 1.0);
    (unit * 2.0 - 1.0).clamp(-1.0, 1.0)
}

fn sample_wiggle(seed: u64, beat: i64, channel: u64, variability: f32) -> f32 {
    let raw = beat_hash_signed(seed, beat, channel);
    let sign = if raw < 0.0 { -1.0 } else { 1.0 };
    let mag = (1.0 - variability) + variability * raw.abs();
    sign * mag
}

/// Effective stage 2D transform for `clip` at `frame`: static placement plus any beat/audio
/// `TransformReact` motion (`Unipolar`, `Bipolar`, or `Wiggle` with `variability` & `smooth`).
pub fn resolve_clip_transform(clip: &Clip, frame: &AnalysisFrame) -> ClipTransform {
    let base = clip.transform.sanitized();
    let r = clip.transform_react.sanitized();
    if r.is_inactive() {
        return base;
    }

    let bp = frame.beat_phase.clamp(0.0, 1.0);
    let beat = frame.beat_index;
    let seed = clip
        .params
        .seed
        ^ u64::from(clip.id).wrapping_mul(0x9E37_79B9_7F4A_7C15);

    let sig = if r.source == AudioModSource::Beat {
        (-(6.0 - 4.5 * r.smooth) * bp).exp()
    } else {
        sample_mod_source(r.source, frame, beat_pulse(bp))
    };

    let factor_for = |ch: u64| -> f32 {
        match r.mode {
            TransformMotionMode::Unipolar => sig,
            TransformMotionMode::Bipolar => {
                let sign = if beat.rem_euclid(2) == 0 { 1.0 } else { -1.0 };
                if r.source == AudioModSource::Beat {
                    let osc = sign * (bp * std::f32::consts::PI).cos();
                    sign * sig * (1.0 - r.smooth) + osc * r.smooth
                } else {
                    sign * sig
                }
            }
            TransformMotionMode::Wiggle => {
                let curr = sample_wiggle(seed, beat, ch, r.variability);
                let prev = sample_wiggle(seed, beat - 1, ch, r.variability);
                let u = bp * bp * (3.0 - 2.0 * bp);
                let kick = curr * sig;
                let env = if r.source == AudioModSource::Beat { 1.0 } else { sig };
                let drift = (prev + (curr - prev) * u) * env;
                kick * (1.0 - r.smooth) + drift * r.smooth
            }
        }
    };

    let dx = r.move_x * 0.25 * factor_for(0);
    let dy = r.move_y * 0.25 * factor_for(1);
    let ds = r.scale * 0.40 * factor_for(2);
    let dr = r.rotation * 45.0 * factor_for(3);

    ClipTransform {
        x: base.x + dx,
        y: base.y + dy,
        scale: base.scale + ds,
        rotation: base.rotation + dr,
    }
    .sanitized()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mosh_core::{ClipParams, ParamRange};

    #[test]
    fn pulse_is_one_on_the_beat_and_decays() {
        assert_eq!(beat_pulse(0.0), 1.0);
        assert!((beat_pulse(0.5) - (-2.0f32).exp()).abs() < 1e-6);
        assert!(beat_pulse(0.99) < 0.02);
        // Out-of-range phases are clamped rather than amplified.
        assert_eq!(beat_pulse(-1.0), 1.0);
        assert_eq!(beat_pulse(2.0), beat_pulse(1.0));
    }

    #[test]
    fn levels_follow_intensity_thresholds() {
        assert_eq!(level_from_intensity(0.0), 1);
        assert_eq!(level_from_intensity(0.24), 1);
        assert_eq!(level_from_intensity(0.25), 2);
        assert_eq!(level_from_intensity(0.6), 3);
        assert_eq!(level_from_intensity(0.75), 4);
        assert_eq!(level_from_intensity(4.0), 4);
        assert_eq!(level_from_intensity(-1.0), 1);
    }

    #[test]
    fn level_index_never_leaves_the_table() {
        assert_eq!(level_index(0), 0);
        assert_eq!(level_index(1), 0);
        assert_eq!(level_index(4), 3);
        assert_eq!(level_index(9), 3);
    }

    #[test]
    fn ranges_and_pulse_combine() {
        let mut ranges = [[ParamRange::default(); 8]; 4];
        ranges[3][0] = ParamRange { lo: 10.0, hi: 20.0 };
        let clip = Clip {
            id: 1,
            name: "c".to_string(),
            visualizer: "tunnel".to_string(),
            params: ClipParams { p: [0.5; 8], palette: 0, seed: 0 },
            ranges,
            pulse_depth: [0.25; 4],
            param_mods: [mosh_core::ParamMod::default(); 8],
            effects: Vec::new(),
            transition_in: mosh_core::Transition::default(),
            custom_transition: false,
            follow: mosh_core::FollowAction::None,
            follow_after_bars: 1,
            react_to_events: false,
            video: None,
            transform: mosh_core::ClipTransform::default(),
            transform_react: mosh_core::TransformReact::default(),
        };
        let base = [0.5f32; 8];
        let flat = resolve_params(&clip, 4, 0.0, &base);
        assert!((flat[0] - 15.0).abs() < 1e-6);
        let pulsed = resolve_params(&clip, 4, 1.0, &base);
        assert!((pulsed[0] - 17.5).abs() < 1e-6);
    }

    #[test]
    fn transform_react_supports_unipolar_bipolar_and_wiggle() {
        let mut clip = Clip {
            id: 7,
            name: "motion".to_string(),
            visualizer: "tunnel".to_string(),
            params: ClipParams { p: [0.5; 8], palette: 0, seed: 42 },
            ranges: [[ParamRange::default(); 8]; 4],
            pulse_depth: [0.0; 4],
            param_mods: [mosh_core::ParamMod::default(); 8],
            effects: Vec::new(),
            transition_in: mosh_core::Transition::default(),
            custom_transition: false,
            follow: mosh_core::FollowAction::None,
            follow_after_bars: 1,
            react_to_events: false,
            video: None,
            transform: ClipTransform { x: 0.1, y: -0.1, scale: 1.0, rotation: 5.0 },
            transform_react: mosh_core::TransformReact::default(),
        };
        let beat0 = AnalysisFrame { beat_index: 0, beat_phase: 0.0, ..AnalysisFrame::default() };
        assert_eq!(resolve_clip_transform(&clip, &beat0), clip.transform);

        // Unipolar punches outward on beat and decays toward base near beat end.
        clip.transform_react = mosh_core::TransformReact {
            source: AudioModSource::Beat,
            mode: TransformMotionMode::Unipolar,
            move_x: 1.0,
            rotation: 1.0,
            ..Default::default()
        };
        let hit = resolve_clip_transform(&clip, &beat0);
        assert!((hit.x - 0.35).abs() < 1e-4, "got x={}", hit.x);
        assert!((hit.rotation - 50.0).abs() < 1e-3, "got rot={}", hit.rotation);
        let tail = resolve_clip_transform(
            &clip,
            &AnalysisFrame { beat_index: 0, beat_phase: 0.99, ..AnalysisFrame::default() },
        );
        assert!((tail.x - clip.transform.x).abs() < (hit.x - clip.transform.x).abs());

        // Bipolar alternates sides between even and odd beats, and centers on silence for Low band.
        clip.transform_react.mode = TransformMotionMode::Bipolar;
        let beat1 = AnalysisFrame { beat_index: 1, beat_phase: 0.0, ..AnalysisFrame::default() };
        let b0 = resolve_clip_transform(&clip, &beat0);
        let b1 = resolve_clip_transform(&clip, &beat1);
        assert!(b0.x > clip.transform.x);
        assert!(b1.x < clip.transform.x);

        clip.transform_react.source = AudioModSource::Low;
        let silent = resolve_clip_transform(&clip, &beat1);
        assert!((silent.x - clip.transform.x).abs() < 1e-5);

        // Wiggle is deterministic for a beat, varies smoothly with smooth=1, and respects variability=0.
        clip.transform_react = mosh_core::TransformReact {
            source: AudioModSource::Beat,
            mode: TransformMotionMode::Wiggle,
            move_x: 1.0,
            move_y: 1.0,
            scale: 0.5,
            rotation: 1.0,
            variability: 0.0,
            smooth: 0.0,
        };
        let w0_a = resolve_clip_transform(&clip, &beat0);
        let w0_b = resolve_clip_transform(&clip, &beat0);
        assert_eq!(w0_a, w0_b);
        assert!(((w0_a.x - clip.transform.x).abs() - 0.25).abs() < 1e-4);

        clip.transform_react.variability = 1.0;
        clip.transform_react.smooth = 1.0;
        let end_b0 = resolve_clip_transform(
            &clip,
            &AnalysisFrame { beat_index: 0, beat_phase: 0.9999, ..AnalysisFrame::default() },
        );
        let start_b1 = resolve_clip_transform(
            &clip,
            &AnalysisFrame { beat_index: 1, beat_phase: 0.0, ..AnalysisFrame::default() },
        );
        assert!((end_b0.x - start_b1.x).abs() < 1e-3, "glide continuous across beats");
    }
}
