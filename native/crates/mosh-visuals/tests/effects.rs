//! Task 2.3 gate, effects half: all 14 non-Mosh FX are identity at amount 0, move pixels at
//! amount 1, refuse to draw when empty, preserve alpha across FX/Mosh/Transitions, compose cleanly,
//! and react to audio/time inputs.

mod common;

use common::*;
use mosh_core::{ActiveTransition, AnalysisFrame, EffectKind, EffectSlot, TransitionKind};
use mosh_render::{FlashLimiter, FrameRecorder, LayerTarget};
use mosh_visuals::effects::EffectChain;
use mosh_visuals::mosh::MoshPass;
use mosh_visuals::transitions::TransitionPass;

/// Small on purpose: the lane's tests run beside other lanes' on one machine.
const W: u32 = 128;
const H: u32 = 72;

/// Every non-Mosh effect owned by the effects pass.
const ALL: [EffectKind; 14] = [
    EffectKind::Fold,
    EffectKind::Mirror,
    EffectKind::Streak,
    EffectKind::Crush,
    EffectKind::Zoom,
    EffectKind::Spin,
    EffectKind::Echo,
    EffectKind::Negative,
    EffectKind::RgbSplit,
    EffectKind::Bloom,
    EffectKind::HueGrade,
    EffectKind::Strobe,
    EffectKind::Vhs,
    EffectKind::Ripple,
];

fn slot(kind: EffectKind, amount: f32, param: f32) -> EffectSlot {
    EffectSlot {
        kind,
        amount,
        param,
    }
}

/// The picture after one effects draw with explicit audio/time context: record, submit, read back.
fn apply_with(
    chain: &mut EffectChain,
    gpu: &mosh_render::Gpu,
    source: &LayerTarget,
    dest: &LayerTarget,
    slots: &[EffectSlot],
    frame: &AnalysisFrame,
    t: f32,
) -> (bool, Vec<u8>) {
    let mut recorder = FrameRecorder::new(gpu);
    let applied = chain
        .apply(&mut recorder, source, dest, slots, frame, t)
        .expect("effects draw");
    gpu.wait_frame(recorder.submit());
    (applied, gpu.read_back(dest))
}

/// The picture after one effects draw at default frame and time 0.0.
fn apply_once(
    chain: &mut EffectChain,
    gpu: &mosh_render::Gpu,
    source: &LayerTarget,
    dest: &LayerTarget,
    slots: &[EffectSlot],
) -> (bool, Vec<u8>) {
    apply_with(
        chain,
        gpu,
        source,
        dest,
        slots,
        &AnalysisFrame::default(),
        0.0,
    )
}

fn pixel(pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * W + x) * 4) as usize;
    [pixels[at], pixels[at + 1], pixels[at + 2], pixels[at + 3]]
}

#[test]
fn each_effect_at_zero_is_identity() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let source = LayerTarget::new(&gpu, W, H);
    let dest = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern_pipeline(&gpu), &source);

    // The reference chain has one effect at full amount. Every other effect, added at amount 0,
    // has to leave it byte for byte alone: "zero is the identity" is checked in a chain that is
    // actually drawing, not in the early return.
    let reference_slots = [slot(EffectKind::Fold, 1.0, 0.3)];
    let (_, reference) = apply_once(&mut chain, &gpu, &source, &dest, &reference_slots);
    println!("reference (fold at 1.0): luma {:.1}", mean_luma(&reference));

    for kind in ALL {
        let slots = [slot(kind, 0.0, 0.7), reference_slots[0]];
        let (applied, out) = apply_once(&mut chain, &gpu, &source, &dest, &slots);
        assert!(applied, "{kind:?} at 0 beside fold at 1.0 still draws");
        let differing = differing_pixels(&reference, &out, 1);
        println!(
            "{kind:?} at amount 0: {differing} of {} pixels differ",
            W * H
        );
        assert_eq!(
            differing, 0,
            "{kind:?} at amount 0 moved {differing} pixels of the reference chain"
        );
    }
    assert_no_validation(&gpu);
}

#[test]
fn each_effect_changes_pixels_at_full() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let source = LayerTarget::new(&gpu, W, H);
    let dest = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern_pipeline(&gpu), &source);
    let source_pixels = gpu.read_back(&source);

    for kind in ALL {
        let slots = [slot(kind, 1.0, 0.5)];
        // Two frames: the second is the one echo needs, because its history is the first.
        let (_, first) = apply_once(&mut chain, &gpu, &source, &dest, &slots);
        let (_, second) = apply_once(&mut chain, &gpu, &source, &dest, &slots);
        let differing = differing_pixels(&source_pixels, &second, 2);
        println!(
            "{kind:?} at amount 1.0: {differing} of {} pixels differ (mean {:.1}, frame 1 mean {:.1})",
            W * H,
            mean_difference(&source_pixels, &second),
            mean_luma(&first),
        );
        assert!(
            differing * 20 >= (W * H) as usize,
            "{kind:?} at amount 1.0 changed only {differing} of {} pixels",
            W * H
        );
    }
    assert_no_validation(&gpu);
}

#[test]
fn effects_return_false_when_empty() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let source = LayerTarget::new(&gpu, W, H);
    let dest = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern_pipeline(&gpu), &source);

    // Paint the destination so a refused apply is visible if it writes anyway.
    draw_solid(&gpu, &solid_pipeline(&gpu), &dest, [0.25, 0.5, 0.75, 1.0]);
    let painted = gpu.read_back(&dest);

    let frame = AnalysisFrame::default();
    let mut recorder = FrameRecorder::new(&gpu);
    for (what, slots) in [
        ("no slots", Vec::new()),
        ("one zeroed slot", vec![slot(EffectKind::Fold, 0.0, 0.5)]),
        (
            "two zeroed slots",
            vec![
                slot(EffectKind::Fold, 0.0, 0.5),
                slot(EffectKind::Echo, 0.0, 0.0),
            ],
        ),
        // Mosh is the mosh lane's job, not this one's.
        ("a mosh slot alone", vec![slot(EffectKind::Mosh, 1.0, 0.5)]),
    ] {
        let applied = chain
            .apply(&mut recorder, &source, &dest, &slots, &frame, 0.0)
            .expect("empty effects draw");
        assert!(!applied, "{what}: apply must report nothing to do");
    }
    gpu.wait_frame(recorder.submit());
    let after = gpu.read_back(&dest);
    assert_eq!(
        differing_pixels(&painted, &after, 0),
        0,
        "a refused apply wrote to the destination"
    );

    // ... and the same call with a live amount does write, so the check above is not vacuous.
    let (applied, out) = apply_once(
        &mut chain,
        &gpu,
        &source,
        &dest,
        &[slot(EffectKind::Fold, 1.0, 0.5)],
    );
    assert!(applied, "a fold at 1.0 draws");
    assert!(
        differing_pixels(&painted, &out, 1) > 0,
        "the fold wrote nothing"
    );
    println!(
        "empty apply left all {} pixels of the painted destination alone; a live fold changed {}",
        W * H,
        differing_pixels(&painted, &out, 1)
    );
    assert_no_validation(&gpu);
}

/// The number the plan asks for: GPU ms of the whole lane, all 14 non-Mosh effects at once, at the
/// layer size the reference project uses (`internal_scale` 0.5 of 1920x1080).
#[test]
fn effect_pass_gpu_ms_at_960x540() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let source = LayerTarget::new(&gpu, 960, 540);
    let dest = LayerTarget::new(&gpu, 960, 540);
    draw_pattern(&gpu, &pattern_pipeline(&gpu), &source);
    let slots: Vec<EffectSlot> = ALL.iter().map(|kind| slot(*kind, 1.0, 0.5)).collect();

    let mut best = f32::MAX;
    let mut total = 0.0f32;
    let mut frames = 0;
    for index in 0..5 {
        let frame = AnalysisFrame::default();
        let mut recorder = FrameRecorder::new(&gpu);
        assert!(
            chain
                .apply(&mut recorder, &source, &dest, &slots, &frame, 0.0)
                .expect("effects draw"),
            "the measured draw must not be skipped"
        );
        let timings = gpu.wait_frame(recorder.submit());
        let milliseconds = timings
            .per_pass_ms
            .iter()
            .find(|(name, _)| name == "fx_effects")
            .map(|(_, ms)| *ms)
            .unwrap_or(timings.frame_ms);
        println!(
            "frame {index}: fx_effects {milliseconds:.4} ms (frame {:.4} ms, passes {:?})",
            timings.frame_ms,
            timings
                .per_pass_ms
                .iter()
                .map(|(name, ms)| format!("{name} {ms:.4}"))
                .collect::<Vec<_>>()
        );
        if milliseconds > 0.0 {
            best = best.min(milliseconds);
            total += milliseconds;
            frames += 1;
        }
    }
    println!(
        "fx_effects, 14 effects at 960x540: best {best:.4} ms, mean {:.4} ms over {frames} frame(s)",
        if frames > 0 {
            total / frames as f32
        } else {
            0.0
        }
    );
    assert!(
        frames > 0 && best.is_finite() && best > 0.0,
        "the device reported no GPU timestamp for the effect pass"
    );
    assert_no_validation(&gpu);
}

/// The lane as the app drives it: `Visuals::draw_layer` runs scene -> mosh -> effects -> transition
/// and hands the transition its "from" picture on the frame a clip changes.
#[test]
fn facade_runs_effects_and_a_transition() {
    use mosh_core::{ActiveTransition, BlendMode, ClipParams, LayerState};
    use mosh_visuals::{LayerSlot, Stage, Visuals};

    let gpu = gpu();
    let mut visuals = Visuals::new(&gpu, W, H).expect("visuals");
    let mut layer_slot = LayerSlot::new(&gpu, 0, W, H);
    let frame = AnalysisFrame::default();
    let state = |clip: u32, transition: TransitionKind, progress: f32| LayerState {
        layer: 0,
        clip: Some(clip),
        visualizer: Some("tunnel".to_string()),
        params: ClipParams::default(),
        effects: ALL.iter().map(|kind| slot(*kind, 1.0, 0.5)).collect(),
        transition: Some(ActiveTransition {
            kind: transition,
            progress,
            from: Some(clip.saturating_sub(1)),
        }),
        blend: BlendMode::Normal,
        opacity: 1.0,
        seed: 0,
    };

    // Frame 1: the first clip, no "from" picture yet.
    {
        let mut recorder = FrameRecorder::new(&gpu);
        visuals
            .draw_layer(
                &mut recorder,
                &mut layer_slot,
                &state(1, TransitionKind::Crossfade, 0.25),
                &frame,
                0.0,
            )
            .expect("first frame");
        gpu.wait_frame(recorder.submit());
    }
    let first_stage = layer_slot.output_stage;
    // Frame 2: a clip change, so `begin` saves frame 1's picture and the crossfade blends it.
    {
        let mut recorder = FrameRecorder::new(&gpu);
        visuals
            .draw_layer(
                &mut recorder,
                &mut layer_slot,
                &state(2, TransitionKind::Crossfade, 0.5),
                &frame,
                0.0,
            )
            .expect("second frame");
        gpu.wait_frame(recorder.submit());
    }
    println!(
        "facade: frame 1 ended at {first_stage:?}, frame 2 at {:?} ({} bytes read back)",
        layer_slot.output_stage,
        gpu.read_back(layer_slot.output()).len()
    );
    assert_eq!(
        layer_slot.output_stage,
        Stage::Transition,
        "the transition did not draw"
    );
    assert_no_validation(&gpu);
}

#[test]
fn alpha_preservation_across_all_effects() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let solid = solid_pipeline(&gpu);
    let pattern = pattern_pipeline(&gpu);

    // 1. Transparent source must stay transparent (rgba == 0) across all 14 FX.
    let transparent = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &transparent, [0.0, 0.0, 0.0, 0.0]);
    for kind in ALL {
        let dest = LayerTarget::new(&gpu, W, H);
        draw_solid(&gpu, &solid, &dest, [0.0, 0.0, 0.0, 0.0]);
        let slots = [slot(kind, 1.0, 0.5)];
        let frame = AnalysisFrame {
            bands: [0.8, 0.4, 0.2],
            onset: 0.9,
            beat_phase: 0.0,
            intensity: 0.9,
            playing: true,
            tempo_bpm: 128.0,
            ..AnalysisFrame::default()
        };
        let _ = apply_with(&mut chain, &gpu, &transparent, &dest, &slots, &frame, 0.4);
        let (_, out) = apply_with(&mut chain, &gpu, &transparent, &dest, &slots, &frame, 0.8);
        let non_zero = out.chunks(4).filter(|p| p.iter().any(|&v| v > 1)).count();
        assert_eq!(
            non_zero, 0,
            "{kind:?} leaked non-zero RGB or alpha onto a transparent background ({non_zero} pixels)"
        );
    }

    // 2. Half-transparent premultiplied source must preserve alpha ~128 (+-8), not force 255.
    let half_src = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &half_src, [0.4, 0.2, 0.1, 0.5]);
    for kind in [
        EffectKind::Negative,
        EffectKind::HueGrade,
        EffectKind::Strobe,
        EffectKind::Bloom,
        EffectKind::Vhs,
        EffectKind::Crush,
    ] {
        let dest = LayerTarget::new(&gpu, W, H);
        let (_, out) = apply_once(&mut chain, &gpu, &half_src, &dest, &[slot(kind, 1.0, 0.5)]);
        for (idx, p) in out.chunks(4).enumerate() {
            let err = (i32::from(p[3]) - 128).abs();
            assert!(
                err <= 8,
                "{kind:?} broke half-alpha at pixel {idx}: got alpha {} (expected ~128)",
                p[3]
            );
        }
    }

    // 3. Opaque pattern must remain opaque (alpha == 255) across all 14 FX.
    let opaque_src = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern, &opaque_src);
    for kind in ALL {
        let dest = LayerTarget::new(&gpu, W, H);
        draw_solid(&gpu, &solid, &dest, [0.0, 0.0, 0.0, 1.0]);
        let _ = apply_once(&mut chain, &gpu, &opaque_src, &dest, &[slot(kind, 1.0, 0.5)]);
        let (_, out) = apply_once(&mut chain, &gpu, &opaque_src, &dest, &[slot(kind, 1.0, 0.5)]);
        let bad_alpha = out.chunks(4).filter(|p| p[3] < 252).count();
        assert_eq!(
            bad_alpha, 0,
            "{kind:?} dropped opaque alpha on {bad_alpha} pixels"
        );
    }
    assert_no_validation(&gpu);
}

#[test]
fn alpha_preservation_in_mosh_and_transitions() {
    let gpu = gpu();
    let solid = solid_pipeline(&gpu);

    // Transitions: transparent Crossfade, Melt, and Strobe flash preserve zero alpha & zero RGB.
    let mut transitions = TransitionPass::new(&gpu).expect("transitions");
    let from = LayerTarget::new(&gpu, W, H);
    let src = LayerTarget::new(&gpu, W, H);
    let dst = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &from, [0.0, 0.0, 0.0, 0.0]);
    draw_solid(&gpu, &solid, &src, [0.0, 0.0, 0.0, 0.0]);
    {
        let mut rec = FrameRecorder::new(&gpu);
        transitions.begin(&mut rec, 0, &from).expect("begin");
        gpu.wait_frame(rec.submit());
    }
    let frame = AnalysisFrame::default();
    let mut flash = FlashLimiter::new();
    for kind in [
        TransitionKind::Crossfade,
        TransitionKind::Melt,
        TransitionKind::Strobe,
    ] {
        let mut rec = FrameRecorder::new(&gpu);
        let applied = transitions
            .apply(
                &mut rec,
                0,
                &src,
                &dst,
                &ActiveTransition {
                    kind,
                    progress: 0.5,
                    from: Some(1),
                },
                &frame,
                &mut flash,
            )
            .expect("transition apply");
        gpu.wait_frame(rec.submit());
        assert!(applied);
        let out = gpu.read_back(&dst);
        let leaked = out.chunks(4).filter(|p| p.iter().any(|&v| v > 1)).count();
        assert_eq!(
            leaked, 0,
            "{kind:?} leaked onto transparent background ({leaked} pixels)"
        );
    }

    // Half-transparent Crossfade midpoint blends alpha cleanly: (0.5 + 0.25) / 2 = 0.375 (~96).
    draw_solid(&gpu, &solid, &from, [0.4, 0.2, 0.1, 0.5]);
    draw_solid(&gpu, &solid, &src, [0.1, 0.3, 0.4, 0.25]);
    {
        let mut rec = FrameRecorder::new(&gpu);
        transitions.begin(&mut rec, 1, &from).expect("begin");
        gpu.wait_frame(rec.submit());
    }
    {
        let mut rec = FrameRecorder::new(&gpu);
        let applied = transitions
            .apply(
                &mut rec,
                1,
                &src,
                &dst,
                &ActiveTransition {
                    kind: TransitionKind::Crossfade,
                    progress: 0.5,
                    from: Some(2),
                },
                &frame,
                &mut flash,
            )
            .expect("crossfade half alpha");
        gpu.wait_frame(rec.submit());
        assert!(applied);
    }
    let mixed = gpu.read_back(&dst);
    let p = pixel(&mixed, W / 2, H / 2);
    assert!(
        (i32::from(p[3]) - 96).abs() <= 4,
        "crossfade midpoint alpha expected ~96, got {p:?}"
    );

    // MoshPass: 4 frames on transparent source stay zero RGB and zero alpha.
    let mut mosh = MoshPass::new(&gpu, W, H).expect("mosh");
    let mosh_src = LayerTarget::new(&gpu, W, H);
    let mosh_dst = LayerTarget::new(&gpu, W, H);
    for step in 0..4u32 {
        draw_solid(&gpu, &solid, &mosh_src, [0.0, 0.0, 0.0, 0.0]);
        let f = AnalysisFrame {
            time_s: f64::from(step) * (1.0 / 60.0),
            ..AnalysisFrame::default()
        };
        let mut rec = FrameRecorder::new(&gpu);
        let applied = mosh
            .apply(&mut rec, 0, &mosh_src, &mosh_dst, 0.8, &f, None)
            .expect("mosh apply");
        assert!(applied);
        gpu.wait_frame(rec.submit());
    }
    let mosh_out = gpu.read_back(&mosh_dst);
    let mosh_leaked = mosh_out
        .chunks(4)
        .filter(|p| p.iter().any(|&v| v > 1))
        .count();
    assert_eq!(
        mosh_leaked, 0,
        "MoshPass leaked onto transparent background ({mosh_leaked} pixels)"
    );
    assert_no_validation(&gpu);
}

#[test]
fn multi_fx_chaining_and_bug_fixes() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let solid = solid_pipeline(&gpu);
    let pattern = pattern_pipeline(&gpu);
    let source = LayerTarget::new(&gpu, W, H);
    let dest = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern, &source);
    let src_pixels = gpu.read_back(&source);

    // 1. Chaining: Zoom + Mirror must differ significantly from Mirror alone.
    let (_, mirror_only) = apply_once(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Mirror, 1.0, 0.5)]);
    let (_, zoom_mirror) = apply_once(
        &mut chain,
        &gpu,
        &source,
        &dest,
        &[slot(EffectKind::Zoom, 1.0, 0.0), slot(EffectKind::Mirror, 1.0, 0.5)],
    );
    let chain_diff = differing_pixels(&mirror_only, &zoom_mirror, 3);
    assert!(
        chain_diff * 10 >= (W * H) as usize,
        "Zoom + Mirror did not compose over Mirror alone ({chain_diff} pixels differ)"
    );

    // 2. Spin continuous time animation: t = 0.0 vs t = 1.2 must differ significantly.
    let f = AnalysisFrame::default();
    let (_, spin_t0) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Spin, 1.0, 0.8)], &f, 0.0);
    let (_, spin_t1) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Spin, 1.0, 0.8)], &f, 1.2);
    let spin_diff = differing_pixels(&spin_t0, &spin_t1, 3);
    assert!(
        spin_diff * 5 >= (W * H) as usize,
        "Spin did not animate across time t ({spin_diff} pixels differ)"
    );

    // 3. Mirror modes: param 0.1 (horizontal), 0.5 (quad), 0.9 (2x2 tile) are pairwise distinct.
    let (_, m_horiz) = apply_once(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Mirror, 1.0, 0.1)]);
    let (_, m_quad) = apply_once(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Mirror, 1.0, 0.5)]);
    let (_, m_tile) = apply_once(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Mirror, 1.0, 0.9)]);
    assert!(differing_pixels(&m_horiz, &m_quad, 3) > (W * H / 10) as usize);
    assert!(differing_pixels(&m_quad, &m_tile, 3) > (W * H / 10) as usize);
    assert!(differing_pixels(&m_horiz, &m_tile, 3) > (W * H / 10) as usize);

    // 4. Crush near zero: amount 0.02 must stay close to source (no unconditional 24-level cliff).
    let (_, crush_tiny) = apply_once(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Crush, 0.02, 0.5)]);
    let crush_mean = mean_difference(&src_pixels, &crush_tiny);
    assert!(
        crush_mean < 8.0,
        "Crush at amount 0.02 jumped too far from source (mean diff {crush_mean:.2})"
    );

    // 5. Echo left-border fix: Frame 1 white -> Frame 2 black; left pixel (0, H/2) is black while
    //    center (W/2, H/2) retains the decayed echo trail.
    let echo_src = LayerTarget::new(&gpu, W, H);
    let echo_dst = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &echo_src, [1.0, 1.0, 1.0, 1.0]);
    let _ = apply_once(&mut chain, &gpu, &echo_src, &echo_dst, &[slot(EffectKind::Echo, 1.0, 0.5)]);
    draw_solid(&gpu, &solid, &echo_src, [0.0, 0.0, 0.0, 1.0]);
    let (_, echo_out) = apply_once(&mut chain, &gpu, &echo_src, &echo_dst, &[slot(EffectKind::Echo, 1.0, 0.5)]);
    let left = pixel(&echo_out, 0, H / 2);
    let mid = pixel(&echo_out, W / 2, H / 2);
    assert!(
        left[0] <= 2 && left[1] <= 2 && left[2] <= 2,
        "Echo smeared left border via clamp-to-edge: left pixel {left:?}"
    );
    assert!(
        mid[0] >= 180 && mid[1] >= 180 && mid[2] >= 180,
        "Echo lost interior trail: mid pixel {mid:?}"
    );
    assert_no_validation(&gpu);
}

#[test]
fn audio_and_time_reactivity_of_new_fx() {
    let gpu = gpu();
    let mut chain = EffectChain::new(&gpu).expect("effects");
    let solid = solid_pipeline(&gpu);
    let pattern = pattern_pipeline(&gpu);
    let source = LayerTarget::new(&gpu, W, H);
    let dest = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern, &source);

    // 1. Ripple reacts to low band + t.
    let quiet = AnalysisFrame::default();
    let bass_hit = AnalysisFrame {
        bands: [1.0, 0.2, 0.1],
        onset: 0.5,
        ..AnalysisFrame::default()
    };
    let (_, rip_a) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Ripple, 1.0, 0.5)], &quiet, 0.0);
    let (_, rip_b) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Ripple, 1.0, 0.5)], &bass_hit, 0.5);
    assert!(
        differing_pixels(&rip_a, &rip_b, 3) > (W * H / 10) as usize,
        "Ripple did not react to bass/time"
    );

    // 2. RgbSplit reacts to onset.
    let no_onset = AnalysisFrame::default();
    let with_onset = AnalysisFrame {
        onset: 1.0,
        ..AnalysisFrame::default()
    };
    let (_, rgb_a) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::RgbSplit, 1.0, 0.5)], &no_onset, 0.0);
    let (_, rgb_b) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::RgbSplit, 1.0, 0.5)], &with_onset, 0.0);
    assert!(
        differing_pixels(&rgb_a, &rgb_b, 3) > (W * H / 10) as usize,
        "RgbSplit did not react to onset"
    );

    // 3. Strobe reacts to beat_phase (beat accent vs shutter gate).
    let beat_on = AnalysisFrame {
        playing: true,
        tempo_bpm: 120.0,
        beat_phase: 0.0,
        ..AnalysisFrame::default()
    };
    let beat_gate = AnalysisFrame {
        playing: true,
        tempo_bpm: 120.0,
        beat_phase: 0.7,
        ..AnalysisFrame::default()
    };
    let (_, st_on) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Strobe, 1.0, 0.5)], &beat_on, 0.0);
    let (_, st_gate) = apply_with(&mut chain, &gpu, &source, &dest, &[slot(EffectKind::Strobe, 1.0, 0.5)], &beat_gate, 0.0);
    assert!(
        mean_luma(&st_on) > mean_luma(&st_gate) + 40.0,
        "Strobe beat accent vs shutter gate did not modulate luminance ({:.1} vs {:.1})",
        mean_luma(&st_on),
        mean_luma(&st_gate)
    );

    // 4. Negative: param 0.0 is exact invert, param 1.0 is crimson solarized invert (not un-inverted red).
    let dark_gray = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &dark_gray, [0.2, 0.2, 0.2, 1.0]);
    let (_, neg_pure) = apply_once(&mut chain, &gpu, &dark_gray, &dest, &[slot(EffectKind::Negative, 1.0, 0.0)]);
    let pure_p = pixel(&neg_pure, W / 2, H / 2);
    assert!(
        (i32::from(pure_p[0]) - 204).abs() <= 2
            && (i32::from(pure_p[1]) - 204).abs() <= 2
            && (i32::from(pure_p[2]) - 204).abs() <= 2,
        "Negative at param 0.0 should be exact invert (~204), got {pure_p:?}"
    );
    let (_, neg_crimson) = apply_once(&mut chain, &gpu, &dark_gray, &dest, &[slot(EffectKind::Negative, 1.0, 1.0)]);
    let crim_p = pixel(&neg_crimson, W / 2, H / 2);
    assert!(
        crim_p[0] > 200 && crim_p[0] > crim_p[1] + 100 && crim_p[0] > crim_p[2] + 100,
        "Negative at param 1.0 should be bright crimson-inverted on dark input, got {crim_p:?}"
    );

    let white = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &white, [1.0, 1.0, 1.0, 1.0]);
    let (_, neg_white) = apply_once(&mut chain, &gpu, &white, &dest, &[slot(EffectKind::Negative, 1.0, 1.0)]);
    let white_p = pixel(&neg_white, W / 2, H / 2);
    assert!(
        white_p[0] < 20 && white_p[1] < 20 && white_p[2] < 20,
        "Negative at param 1.0 on white must invert to dark (not un-inverted red multiply), got {white_p:?}"
    );
    assert_no_validation(&gpu);
}
