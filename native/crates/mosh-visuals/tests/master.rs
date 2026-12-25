//! The master chain, offscreen: the order is what is seen, and what its devices remember is only
//! ever their own last frame.

mod common;

use common::*;
use mosh_core::{AnalysisFrame, EffectKind, EffectSlot};
use mosh_render::{FrameRecorder, Gpu, LayerTarget};
use mosh_visuals::master::MasterChain;

const W: u32 = 96;
const H: u32 = 64;

fn device(kind: EffectKind, amount: f32, param: f32) -> EffectSlot {
    EffectSlot { kind, amount, param }
}

fn at(time_s: f64) -> AnalysisFrame {
    AnalysisFrame { time_s, ..AnalysisFrame::default() }
}

/// One frame of the chain over `source`, read back; the source itself when nothing drew.
fn run(
    gpu: &Gpu,
    chain: &mut MasterChain,
    source: &LayerTarget,
    devices: &[EffectSlot],
    time_s: f64,
) -> Vec<u8> {
    let mut rec = FrameRecorder::new(gpu);
    let drew = chain
        .apply(&mut rec, source, devices, &at(time_s), time_s as f32, None)
        .expect("chain");
    gpu.wait_frame(rec.submit());
    assert_eq!(drew, chain.output().is_some());
    gpu.read_back(chain.output().unwrap_or(source))
}

fn pattern(gpu: &Gpu) -> LayerTarget {
    let target = LayerTarget::new(gpu, W, H);
    draw_pattern(gpu, &pattern_pipeline(gpu), &target);
    target
}

#[test]
fn nothing_on_the_master_draws_nothing() {
    let gpu = gpu();
    let source = pattern(&gpu);
    let mut chain = MasterChain::new();
    let plain = gpu.read_back(&source);
    assert_eq!(run(&gpu, &mut chain, &source, &[], 0.0), plain);
    let silent = [device(EffectKind::Negative, 0.0, 0.5), device(EffectKind::Mosh, 0.0, 0.0)];
    assert_eq!(run(&gpu, &mut chain, &source, &silent, 0.1), plain);
    assert!(chain.output().is_none());
    assert_no_validation(&gpu);
}

#[test]
fn devices_run_in_the_order_of_the_chain() {
    let gpu = gpu();
    let source = pattern(&gpu);
    let crush = device(EffectKind::Crush, 1.0, 0.8);
    let fold = device(EffectKind::Fold, 1.0, 0.4);
    let one = run(&gpu, &mut MasterChain::new(), &source, &[crush, fold], 0.0);
    let other = run(&gpu, &mut MasterChain::new(), &source, &[fold, crush], 0.0);
    let differing = differing_pixels(&one, &other, 8);
    assert!(differing > (W * H / 20) as usize, "only {differing} pixels differ");

    // Two devices are the second over the first.
    let first = LayerTarget::new(&gpu, W, H);
    let mut effects = mosh_visuals::effects::EffectChain::new(&gpu).expect("effects");
    let second = LayerTarget::new(&gpu, W, H);
    let mut rec = FrameRecorder::new(&gpu);
    effects.apply(&mut rec, &source, &first, &[crush], &at(0.0), 0.0).expect("crush");
    effects.apply(&mut rec, &first, &second, &[fold], &at(0.0), 0.0).expect("fold");
    gpu.wait_frame(rec.submit());
    assert_eq!(differing_pixels(&one, &gpu.read_back(&second), 1), 0);
    assert_no_validation(&gpu);
}

/// The mosh reads its input's last picture from the input's back image, so what it gives must not
/// depend on the devices before it sharing a target.
#[test]
fn a_mosh_after_other_devices_is_the_mosh_of_their_picture() {
    let gpu = gpu();
    let solid = solid_pipeline(&gpu);
    let shapes = pattern_pipeline(&gpu);
    let source = LayerTarget::new(&gpu, W, H);
    let warp = [device(EffectKind::Crush, 1.0, 0.3), device(EffectKind::Fold, 1.0, 0.4)];
    let mosh = device(EffectKind::Mosh, 0.8, 0.0);

    let mut whole = MasterChain::new();
    let mut before = MasterChain::new();
    let mut after = MasterChain::new();
    let input = LayerTarget::new(&gpu, W, H);
    let mut copy = mosh_visuals::effects::EffectChain::new(&gpu).expect("effects");
    let mut moshed = 0;
    for frame in 0..8 {
        // A picture that jumps between two looks: a lot for the mosh to carry.
        if frame % 3 == 0 {
            draw_solid(&gpu, &solid, &source, [0.9, 0.2, 0.1, 1.0]);
        } else {
            draw_pattern(&gpu, &shapes, &source);
        }
        let time = f64::from(frame) / 60.0;
        let got = run(&gpu, &mut whole, &source, &[warp[0], warp[1], mosh], time);

        // The same in two steps, with a target between them that is written once a frame.
        let mut rec = FrameRecorder::new(&gpu);
        before.apply(&mut rec, &source, &warp[..1], &at(time), time as f32, None).expect("one");
        let crushed = before.output().expect("crushed");
        copy.apply(&mut rec, crushed, &input, &warp[1..], &at(time), time as f32).expect("two");
        gpu.wait_frame(rec.submit());
        let expected = run(&gpu, &mut after, &input, &[mosh], time);
        assert_eq!(differing_pixels(&got, &expected, 1), 0, "frame {frame}");
        moshed += differing_pixels(&got, &gpu.read_back(&input), 8);
    }
    assert!(moshed > 0, "the mosh did something");
    assert_no_validation(&gpu);
}

#[test]
fn an_echo_that_comes_back_starts_without_its_old_trail() {
    let gpu = gpu();
    let solid = solid_pipeline(&gpu);
    let source = LayerTarget::new(&gpu, W, H);
    let echo = [device(EffectKind::Echo, 1.0, 1.0)];
    let mut chain = MasterChain::new();

    draw_solid(&gpu, &solid, &source, [1.0, 1.0, 1.0, 1.0]);
    run(&gpu, &mut chain, &source, &echo, 0.0);
    draw_solid(&gpu, &solid, &source, [0.0, 0.0, 0.0, 1.0]);
    let trail = mean_luma(&run(&gpu, &mut chain, &source, &echo, 0.02));
    assert!(trail > 20.0, "the white leaves a trail: {trail}");

    // Off for a frame, silent for a frame, or not run at all (a blackout).
    for pause in 0..3 {
        draw_solid(&gpu, &solid, &source, [1.0, 1.0, 1.0, 1.0]);
        run(&gpu, &mut chain, &source, &echo, 0.04);
        draw_solid(&gpu, &solid, &source, [0.0, 0.0, 0.0, 1.0]);
        match pause {
            0 => drop(run(&gpu, &mut chain, &source, &[], 0.06)),
            1 => drop(run(&gpu, &mut chain, &source, &[device(EffectKind::Echo, 0.0, 1.0)], 0.06)),
            _ => chain.reset(),
        }
        let trail = mean_luma(&run(&gpu, &mut chain, &source, &echo, 0.08));
        assert!(trail < 1.0, "pause {pause}: an old trail of {trail}");
    }
    assert_no_validation(&gpu);
}
