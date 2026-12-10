//! Task 2.3 gate, transitions half: a crossfade midpoint is the average, a cut is instant, and
//! strobe's full-frame flashes go through the shared 400 ms `FlashLimiter` — counted both from
//! the limiter and from the luminance of the pictures that were actually written.

mod common;

use std::time::{Duration, Instant};

use common::*;
use mosh_core::{ActiveTransition, AnalysisFrame, TransitionKind};
use mosh_render::{FlashLimiter, FrameRecorder, LayerTarget};
use mosh_visuals::transitions::TransitionPass;

const W: u32 = 128;
const H: u32 = 72;

fn transition(kind: TransitionKind, progress: f32) -> ActiveTransition {
    ActiveTransition {
        kind,
        progress,
        from: Some(1),
    }
}

/// Reads every pixel of `pixels` back as `expected` within `tolerance`.
fn assert_flat(pixels: &[u8], expected: [i32; 3], tolerance: i32, what: &str) {
    for (index, pixel) in pixels.chunks(4).enumerate() {
        for channel in 0..3 {
            let difference = i32::from(pixel[channel]) - expected[channel];
            assert!(
                difference.abs() <= tolerance,
                "{what}: pixel {index} channel {channel} is {} (expected {} +-{tolerance})",
                pixel[channel],
                expected[channel]
            );
        }
    }
}

#[test]
fn crossfade_midpoint_is_average() {
    let gpu = gpu();
    let mut transitions = TransitionPass::new(&gpu).expect("transitions");
    let solid = solid_pipeline(&gpu);
    let from = LayerTarget::new(&gpu, W, H);
    let src = LayerTarget::new(&gpu, W, H);
    let dst = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &from, [0.2, 0.2, 0.2, 1.0]);
    draw_solid(&gpu, &solid, &src, [0.8, 0.8, 0.8, 1.0]);

    {
        let mut recorder = FrameRecorder::new(&gpu);
        transitions
            .begin(&mut recorder, 0, &from)
            .expect("save the from picture");
        gpu.wait_frame(recorder.submit());
    }

    let frame = AnalysisFrame::default();
    let mut flash = FlashLimiter::new();
    let mut recorder = FrameRecorder::new(&gpu);
    let applied = transitions
        .apply(
            &mut recorder,
            0,
            &src,
            &dst,
            &transition(TransitionKind::Crossfade, 0.5),
            &frame,
            &mut flash,
        )
        .expect("crossfade");
    gpu.wait_frame(recorder.submit());
    assert!(applied, "a crossfade at progress 0.5 draws");

    let out = gpu.read_back(&dst);
    // smoothstep(0.5) is 0.5, so the midpoint is (0.2 + 0.8) / 2 = 0.5 -> 128 of 255.
    assert_flat(&out, [128, 128, 128], 2, "crossfade midpoint");
    println!(
        "crossfade 0.2 -> 0.8 at 0.5: mean luma {:.2}",
        mean_luma(&out)
    );
    assert!(
        flash.last_allowed().is_none(),
        "a crossfade is not a flash and must not touch the limiter"
    );
    assert_no_validation(&gpu);
}

#[test]
fn cut_is_instant() {
    let gpu = gpu();
    let mut transitions = TransitionPass::new(&gpu).expect("transitions");
    let solid = solid_pipeline(&gpu);
    let from = LayerTarget::new(&gpu, W, H);
    let src = LayerTarget::new(&gpu, W, H);
    let dst = LayerTarget::new(&gpu, W, H);
    draw_solid(&gpu, &solid, &from, [1.0, 0.0, 0.0, 1.0]);
    draw_solid(&gpu, &solid, &src, [0.0, 0.0, 1.0, 1.0]);

    {
        let mut recorder = FrameRecorder::new(&gpu);
        transitions
            .begin(&mut recorder, 0, &from)
            .expect("save the from picture");
        gpu.wait_frame(recorder.submit());
    }

    let frame = AnalysisFrame::default();
    let mut flash = FlashLimiter::new();
    // A cut shows the *new* picture on its first frame, however early its progress is.
    for progress in [0.0f32, 0.01, 0.99] {
        let mut recorder = FrameRecorder::new(&gpu);
        let applied = transitions
            .apply(
                &mut recorder,
                0,
                &src,
                &dst,
                &transition(TransitionKind::Cut, progress),
                &frame,
                &mut flash,
            )
            .expect("cut");
        gpu.wait_frame(recorder.submit());
        assert!(applied, "a cut draws at progress {progress}");
        let out = gpu.read_back(&dst);
        assert_flat(&out, [0, 0, 255], 1, &format!("cut at progress {progress}"));
    }
    println!("cut: the new picture from progress 0.0 on");
    assert_no_validation(&gpu);
}

/// Melt holds the old picture at progress 0 (sagging) and is the new picture by the end; a
/// finished transition draws nothing, and neither does one whose `begin` never ran.
///
/// Datamosh is deliberately *not* here: it is not a blend, `TransitionPass::apply` draws nothing
/// for it (the carried feedback buffer is the datamosh, and `tests/mosh.rs` covers it through
/// `Visuals::draw_layer`).
#[test]
fn melt_blends_and_finishes_and_datamosh_leaves_the_layer_alone() {
    let gpu = gpu();
    let mut transitions = TransitionPass::new(&gpu).expect("transitions");
    let solid = solid_pipeline(&gpu);
    let pattern = pattern_pipeline(&gpu);
    let from = LayerTarget::new(&gpu, W, H);
    let src = LayerTarget::new(&gpu, W, H);
    let dst = LayerTarget::new(&gpu, W, H);
    draw_pattern(&gpu, &pattern, &from);
    draw_solid(&gpu, &solid, &src, [0.1, 0.1, 0.1, 1.0]);
    let from_luma = mean_luma(&gpu.read_back(&from));
    let to_luma = mean_luma(&gpu.read_back(&src));

    {
        let mut recorder = FrameRecorder::new(&gpu);
        transitions
            .begin(&mut recorder, 0, &from)
            .expect("save the from picture");
        gpu.wait_frame(recorder.submit());
    }

    let frame = AnalysisFrame::default();
    let mut flash = FlashLimiter::new();
    {
        let kind = TransitionKind::Melt;
        let mut draw = |progress: f32| -> (bool, Vec<u8>) {
            let mut recorder = FrameRecorder::new(&gpu);
            let applied = transitions
                .apply(
                    &mut recorder,
                    0,
                    &src,
                    &dst,
                    &transition(kind, progress),
                    &frame,
                    &mut flash,
                )
                .unwrap_or_else(|error| panic!("{kind:?} at {progress}: {error}"));
            gpu.wait_frame(recorder.submit());
            (applied, gpu.read_back(&dst))
        };

        let (applied, start) = draw(0.0);
        assert!(applied, "{kind:?}: progress 0.0 draws the old picture");
        let (applied, nearly_done) = draw(0.9);
        assert!(applied, "{kind:?}: progress 0.9 draws");
        let start_luma = mean_luma(&start);
        let end_luma = mean_luma(&nearly_done);
        println!(
            "{kind:?}: progress 0.0 luma {start_luma:.1} (old {from_luma:.1}, \
             {} of {} pixels moved), progress 0.9 luma {end_luma:.1} (new {to_luma:.1})",
            differing_pixels(&start, &gpu.read_back(&from), 2),
            W * H
        );
        assert!(
            (start_luma - from_luma).abs() < 12.0,
            "{kind:?} at 0.0 is not the old picture ({start_luma:.1} vs {from_luma:.1})"
        );
        assert!(
            (end_luma - to_luma).abs() < (start_luma - to_luma).abs(),
            "{kind:?} at 0.9 is not closer to the new picture ({end_luma:.1} vs {to_luma:.1})"
        );

        // A finished transition leaves the layer to show `src` itself.
        let before = gpu.read_back(&dst);
        let mut recorder = FrameRecorder::new(&gpu);
        let applied = transitions
            .apply(
                &mut recorder,
                0,
                &src,
                &dst,
                &transition(kind, 1.0),
                &frame,
                &mut flash,
            )
            .expect("finished transition");
        gpu.wait_frame(recorder.submit());
        assert!(!applied, "{kind:?} at progress 1.0 must draw nothing");
        assert_eq!(
            differing_pixels(&before, &gpu.read_back(&dst), 0),
            0,
            "{kind:?} at progress 1.0 wrote to the destination"
        );
    }

    // Datamosh draws no pass at all, at any progress: the mosh feedback buffer carried across the
    // cut is the transition (`Visuals::draw_layer` + `MoshPass::carry_over`).
    let before = gpu.read_back(&dst);
    for progress in [0.0f32, 0.5, 0.99] {
        let mut recorder = FrameRecorder::new(&gpu);
        let applied = transitions
            .apply(
                &mut recorder,
                0,
                &src,
                &dst,
                &transition(TransitionKind::Datamosh, progress),
                &frame,
                &mut flash,
            )
            .expect("datamosh");
        gpu.wait_frame(recorder.submit());
        assert!(
            !applied,
            "datamosh at progress {progress} drew a pass: the mosh pass owns it"
        );
        assert_eq!(
            differing_pixels(&before, &gpu.read_back(&dst), 0),
            0,
            "datamosh at progress {progress} wrote to the destination"
        );
    }
    println!("datamosh: no blend pass at 0.0, 0.5 or 0.99 (the mosh carry-over is the effect)");
    // No saved picture (a layer whose clip never changed): there is nothing to blend from.
    let mut recorder = FrameRecorder::new(&gpu);
    let applied = transitions
        .apply(
            &mut recorder,
            5,
            &src,
            &dst,
            &transition(TransitionKind::Crossfade, 0.5),
            &frame,
            &mut flash,
        )
        .expect("a transition with no from picture");
    gpu.wait_frame(recorder.submit());
    assert!(!applied, "a transition without begin must not draw");
    assert_no_validation(&gpu);
}

/// One second of 60 fps frames asking for 16 flashes per second: the limiter allows at most three
/// flash starts, and the read-back shows at most three luminance onsets.
#[test]
fn strobe_respects_flash_limit() {
    let gpu = gpu();
    let mut transitions = TransitionPass::new(&gpu).expect("transitions");
    let solid = solid_pipeline(&gpu);
    let from = LayerTarget::new(&gpu, W, H);
    let src = LayerTarget::new(&gpu, W, H);
    let dst = LayerTarget::new(&gpu, W, H);
    // White on both sides: the only thing that can change the picture is the flash itself.
    draw_solid(&gpu, &solid, &from, [1.0, 1.0, 1.0, 1.0]);
    draw_solid(&gpu, &solid, &src, [1.0, 1.0, 1.0, 1.0]);
    let neutral = mean_luma(&gpu.read_back(&from));

    {
        let mut recorder = FrameRecorder::new(&gpu);
        transitions
            .begin(&mut recorder, 0, &from)
            .expect("save the from picture");
        gpu.wait_frame(recorder.submit());
    }

    let frame = AnalysisFrame::default();
    let mut flash = FlashLimiter::new();
    let frame_budget = Duration::from_micros(16_666);
    let start = Instant::now();
    let mut last_allowed = flash.last_allowed();
    let mut starts = 0usize;
    let mut onsets = 0usize;
    let mut flashing_before = false;
    let mut lo = f32::MAX;
    let mut hi = f32::MIN;

    for index in 0..60 {
        let frame_start = Instant::now();
        {
            let mut recorder = FrameRecorder::new(&gpu);
            let applied = transitions
                .apply(
                    &mut recorder,
                    0,
                    &src,
                    &dst,
                    &transition(TransitionKind::Strobe, 0.25),
                    &frame,
                    &mut flash,
                )
                .expect("strobe");
            assert!(applied, "frame {index}: a strobe at progress 0.25 draws");
            gpu.wait_frame(recorder.submit());
        }
        let luma = mean_luma(&gpu.read_back(&dst));
        // Count flash starts the limiter allowed...
        if flash.last_allowed() != last_allowed {
            starts += 1;
            last_allowed = flash.last_allowed();
        }
        // ... and flash starts the picture shows, as a departure from the neutral luma.
        let flashing = (luma - neutral).abs() > 40.0;
        if flashing && !flashing_before {
            onsets += 1;
        }
        flashing_before = flashing;
        lo = lo.min(luma);
        hi = hi.max(luma);
        if let Some(rest) = frame_budget.checked_sub(frame_start.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    let elapsed = start.elapsed();
    println!(
        "strobe at 16 asks/s: {starts} flash starts from the limiter, {onsets} luminance onsets, \
         luma {} .. {} over {:.3} s ({} frames)",
        lo.round(),
        hi.round(),
        elapsed.as_secs_f32(),
        60
    );
    assert!(starts >= 1, "the first flash is always allowed");
    assert!(
        starts <= 3,
        "{starts} flash starts in {:.3} s: the 400 ms floor allows at most 3",
        elapsed.as_secs_f32()
    );
    assert!(
        onsets <= 3,
        "{onsets} luminance onsets in {:.3} s: at most 3 flash starts reached the picture",
        elapsed.as_secs_f32()
    );
    assert!(
        hi - lo > 40.0,
        "the strobe never changed the picture (luma {} .. {})",
        lo.round(),
        hi.round()
    );
    assert_no_validation(&gpu);
}

fn scene_clip_state(
    clip: u32,
    visualizer: &str,
    mosh: f32,
    transition: Option<ActiveTransition>,
) -> mosh_core::LayerState {
    use mosh_core::{BlendMode, ClipParams, EffectKind, EffectSlot};
    mosh_core::LayerState {
        layer: 0,
        clip: Some(clip),
        visualizer: Some(visualizer.to_string()),
        params: ClipParams {
            p: [1.0, 0.5, 0.2, 0.5, 0.0, 0.0, 0.0, 0.0],
            palette: 1,
            seed: u64::from(clip),
        },
        effects: if mosh > 0.0 {
            vec![EffectSlot {
                kind: EffectKind::Mosh,
                amount: mosh,
                param: 0.0,
            }]
        } else {
            Vec::new()
        },
        transition,
        blend: BlendMode::Normal,
        opacity: 1.0,
        seed: u64::from(clip),
    }
}

fn render_layer_frame(
    gpu: &mosh_render::Gpu,
    visuals: &mut mosh_visuals::Visuals,
    slot: &mut mosh_visuals::LayerSlot,
    state: &mosh_core::LayerState,
    frame: &AnalysisFrame,
    t: f32,
) -> Vec<u8> {
    let mut rec = FrameRecorder::new(gpu);
    visuals
        .draw_layer(&mut rec, slot, state, frame, t)
        .expect("draw layer");
    gpu.wait_frame(rec.submit());
    gpu.read_back(slot.output())
}

#[test]
fn crossfade_keeps_both_outgoing_and_incoming_scenes_animating() {
    use mosh_visuals::{LayerSlot, Visuals};

    let gpu = gpu();
    let mut visuals = Visuals::new(&gpu, W, H).expect("visuals");
    let mut slot_a = LayerSlot::new(&gpu, 0, W, H);
    let mut frame = AnalysisFrame {
        playing: true,
        tempo_bpm: 120.0,
        ..AnalysisFrame::default()
    };

    // Probe A: moving outgoing `"tunnel"` -> static black incoming across Crossfade.
    for (idx, t) in [0.2f32, 0.4].into_iter().enumerate() {
        frame.time_s = idx as f64 / 60.0;
        render_layer_frame(
            &gpu,
            &mut visuals,
            &mut slot_a,
            &scene_clip_state(1, "tunnel", 0.0, None),
            &frame,
            t,
        );
    }

    let xfade_at = |progress: f32| ActiveTransition {
        kind: TransitionKind::Crossfade,
        progress,
        from: Some(1),
    };
    frame.time_s += 1.0 / 60.0;
    let start_t1 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_a,
        &scene_clip_state(2, "not-a-visualizer", 0.0, Some(xfade_at(0.0))),
        &frame,
        1.0,
    );
    frame.time_s += 1.0 / 60.0;
    let start_t2 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_a,
        &scene_clip_state(2, "not-a-visualizer", 0.0, Some(xfade_at(0.0))),
        &frame,
        2.0,
    );
    let start_diff = differing_pixels(&start_t1, &start_t2, 4);
    assert!(
        start_diff > 500,
        "Crossfade progress 0.0 froze outgoing tunnel ({start_diff} differing px)"
    );

    frame.time_s += 1.0 / 60.0;
    let mid_t1 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_a,
        &scene_clip_state(2, "not-a-visualizer", 0.0, Some(xfade_at(0.5))),
        &frame,
        1.0,
    );
    frame.time_s += 1.0 / 60.0;
    let mid_t2 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_a,
        &scene_clip_state(2, "not-a-visualizer", 0.0, Some(xfade_at(0.5))),
        &frame,
        2.0,
    );
    let out_diff = differing_pixels(&mid_t1, &mid_t2, 4);
    assert!(
        out_diff > 500,
        "Crossfade midpoint froze outgoing tunnel ({out_diff} differing px)"
    );

    // Probe B: static black outgoing -> moving incoming `"rotor"` across Crossfade.
    let mut slot_b = LayerSlot::new(&gpu, 0, W, H);
    frame.time_s += 1.0 / 60.0;
    render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_b,
        &scene_clip_state(3, "not-a-visualizer", 0.0, None),
        &frame,
        0.5,
    );
    let xfade_b = ActiveTransition {
        kind: TransitionKind::Crossfade,
        progress: 0.5,
        from: Some(3),
    };
    frame.time_s += 1.0 / 60.0;
    let in_t1 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_b,
        &scene_clip_state(4, "rotor", 0.0, Some(xfade_b)),
        &frame,
        1.0,
    );
    frame.time_s += 1.0 / 60.0;
    let in_t2 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_b,
        &scene_clip_state(4, "rotor", 0.0, Some(xfade_b)),
        &frame,
        2.0,
    );
    let in_diff = differing_pixels(&in_t1, &in_t2, 4);
    assert!(
        in_diff > 500,
        "Crossfade midpoint froze incoming rotor ({in_diff} differing px)"
    );
    assert_no_validation(&gpu);
}

#[test]
fn melt_keeps_both_outgoing_and_incoming_scenes_animating_with_mosh() {
    use mosh_visuals::{LayerSlot, Visuals};

    let gpu = gpu();
    let mut visuals = Visuals::new(&gpu, W, H).expect("visuals");
    let mut slot_a = LayerSlot::new(&gpu, 0, W, H);
    let mut frame = AnalysisFrame {
        playing: true,
        tempo_bpm: 120.0,
        ..AnalysisFrame::default()
    };

    // Probe A: moving outgoing `"tunnel"` with mosh -> static black incoming during Melt.
    for (idx, t) in [0.2f32, 0.4, 0.6].into_iter().enumerate() {
        frame.time_s = idx as f64 / 60.0;
        render_layer_frame(
            &gpu,
            &mut visuals,
            &mut slot_a,
            &scene_clip_state(1, "tunnel", 0.85, None),
            &frame,
            t,
        );
    }
    let melt_a = ActiveTransition {
        kind: TransitionKind::Melt,
        progress: 0.35,
        from: Some(1),
    };
    frame.time_s += 1.0 / 60.0;
    let out_t1 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_a,
        &scene_clip_state(2, "not-a-visualizer", 0.85, Some(melt_a)),
        &frame,
        1.0,
    );
    frame.time_s += 1.0 / 60.0;
    let out_t2 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_a,
        &scene_clip_state(2, "not-a-visualizer", 0.85, Some(melt_a)),
        &frame,
        2.0,
    );
    let out_diff = differing_pixels(&out_t1, &out_t2, 4);
    assert!(
        out_diff > 500,
        "Melt froze outgoing tunnel ({out_diff} differing px)"
    );

    // Probe B: static black outgoing -> moving incoming `"rotor"` with mosh during Melt.
    let mut slot_b = LayerSlot::new(&gpu, 0, W, H);
    for t in [0.2f32, 0.4] {
        frame.time_s += 1.0 / 60.0;
        render_layer_frame(
            &gpu,
            &mut visuals,
            &mut slot_b,
            &scene_clip_state(3, "not-a-visualizer", 0.85, None),
            &frame,
            t,
        );
    }
    let melt_b = ActiveTransition {
        kind: TransitionKind::Melt,
        progress: 0.65,
        from: Some(3),
    };
    frame.time_s += 1.0 / 60.0;
    let in_t1 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_b,
        &scene_clip_state(4, "rotor", 0.85, Some(melt_b)),
        &frame,
        1.0,
    );
    frame.time_s += 1.0 / 60.0;
    let in_t2 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot_b,
        &scene_clip_state(4, "rotor", 0.85, Some(melt_b)),
        &frame,
        2.0,
    );
    let in_luma = mean_luma(&in_t2);
    let in_diff = differing_pixels(&in_t1, &in_t2, 4);
    assert!(
        in_luma > 10.0,
        "Melt suppressed incoming rotor (mean luma {in_luma:.1})"
    );
    assert!(
        in_diff > 500,
        "Melt froze incoming rotor ({in_diff} differing px)"
    );
    assert_no_validation(&gpu);
}

#[test]
fn strobe_keeps_outgoing_scene_animating() {
    use mosh_visuals::{LayerSlot, Visuals};

    let gpu = gpu();
    let mut visuals = Visuals::new(&gpu, W, H).expect("visuals");
    let mut slot = LayerSlot::new(&gpu, 0, W, H);
    let mut frame = AnalysisFrame {
        playing: true,
        tempo_bpm: 120.0,
        ..AnalysisFrame::default()
    };

    for (idx, t) in [0.2f32, 0.4].into_iter().enumerate() {
        frame.time_s = idx as f64 / 60.0;
        render_layer_frame(
            &gpu,
            &mut visuals,
            &mut slot,
            &scene_clip_state(1, "tunnel", 0.0, None),
            &frame,
            t,
        );
    }

    let strobe = ActiveTransition {
        kind: TransitionKind::Strobe,
        progress: 0.25,
        from: Some(1),
    };
    // Spend the initial 2-frame strobe flash quickly inside the 400 ms limiter cooldown so both
    // comparison reads run with flash == 0.0 and isolate live outgoing animation.
    for t in [0.50f32, 0.52, 0.54] {
        frame.time_s += 1.0 / 60.0;
        render_layer_frame(
            &gpu,
            &mut visuals,
            &mut slot,
            &scene_clip_state(2, "not-a-visualizer", 0.0, Some(strobe)),
            &frame,
            t,
        );
    }
    frame.time_s += 1.0 / 60.0;
    let out_t1 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot,
        &scene_clip_state(2, "not-a-visualizer", 0.0, Some(strobe)),
        &frame,
        1.0,
    );
    frame.time_s += 1.0 / 60.0;
    let out_t2 = render_layer_frame(
        &gpu,
        &mut visuals,
        &mut slot,
        &scene_clip_state(2, "not-a-visualizer", 0.0, Some(strobe)),
        &frame,
        2.0,
    );
    let diff = differing_pixels(&out_t1, &out_t2, 4);
    assert!(
        diff > 500,
        "Strobe froze outgoing tunnel ({diff} differing px)"
    );
    assert_no_validation(&gpu);
}
