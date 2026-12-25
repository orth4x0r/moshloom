//! The style packs and the visualizer catalog: ids are unique, every body compiles on the style
//! prelude, and the catalog lists everything a clip may draw.

use std::collections::HashSet;

use mosh_shaders::{VISUALIZERS, compile_wgsl};
use mosh_visuals::catalog::catalog;
use mosh_visuals::styles::{self, prelude};

const LAYER_IDS: [&str; 5] = ["fluid", "overlay", "camera", "text", "particles"];

#[test]
fn the_style_prelude_exposes_the_clip_parameters() {
    let body = "@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {\n    return vec4f(lut(P(0) + U.T), P(7));\n}\n";
    compile_wgsl(&format!("{}\n{body}", prelude())).expect("a body using P(i) and lut compiles");
}

#[test]
fn style_ids_are_unique_and_do_not_clash() {
    let mut seen: HashSet<&str> = VISUALIZERS.iter().map(|v| v.id).collect();
    seen.extend(LAYER_IDS);
    for scene in styles::all() {
        assert!(
            seen.insert(scene.id),
            "style scene id {:?} is already taken",
            scene.id
        );
        assert!(
            !scene.name.is_empty() && !scene.pack.is_empty(),
            "{} needs a name and a pack",
            scene.id
        );
    }
}

#[test]
fn every_style_body_compiles() {
    let prelude = prelude();
    for scene in styles::all() {
        compile_wgsl(&format!("{prelude}\n{}", scene.body))
            .unwrap_or_else(|error| panic!("style scene {} does not compile: {error}", scene.id));
    }
}

#[test]
fn the_catalog_lists_every_visualizer_once() {
    let entries = catalog();
    let ids: Vec<&str> = entries.iter().map(|e| e.id).collect();
    let unique: HashSet<&str> = ids.iter().copied().collect();
    assert_eq!(
        ids.len(),
        unique.len(),
        "duplicate ids in the catalog: {ids:?}"
    );
    for info in VISUALIZERS {
        assert!(
            unique.contains(info.id),
            "{} missing from the catalog",
            info.id
        );
    }
    for id in LAYER_IDS {
        assert!(unique.contains(id), "{id} missing from the catalog");
    }
    assert_eq!(entries.len(), VISUALIZERS.len() + 4 + styles::all().count());
}

/// A new clip's palette is 0 ("the scene's default"); style scenes have no engine.c default and
/// used to index past the 16-entry table (a panic in `Scenes::draw`).
#[test]
fn style_scenes_draw_with_the_default_palette() {
    use mosh_core::{AnalysisFrame, ClipParams};
    use mosh_render::{FrameRecorder, Gpu, GpuPreference, LayerTarget};
    use mosh_visuals::scenes::Scenes;
    let Some(scene) = styles::all().next() else { return };
    let gpu = Gpu::new(GpuPreference::Integrated).expect("a Vulkan device");
    let mut scenes = Scenes::new(&gpu).expect("scenes");
    let dst = LayerTarget::new(&gpu, 64, 36);
    let params = ClipParams { palette: 0, ..ClipParams::default() };
    let mut rec = FrameRecorder::new(&gpu);
    scenes
        .draw(&mut rec, &dst, scene.id, &AnalysisFrame::default(), &params, 0.5)
        .expect("draw");
    gpu.wait_frame(rec.submit());
}

/// The level, the bands and the kick move every control all night. A scene that multiplies its clock
/// by one of them looks right in the first minute, and an hour later is thrown across the picture on
/// every beat. The same small move must change the picture about as much late as early.
#[test]
fn an_hour_in_the_music_does_not_throw_the_picture() {
    use mosh_core::{AnalysisFrame, ClipParams};
    use mosh_render::{FrameRecorder, Gpu, GpuPreference, LayerTarget};
    use mosh_visuals::scenes::Scenes;

    #[derive(Clone, Copy, Debug)]
    enum Nudge {
        Control(usize),
        Bass,
        Mid,
        Beat,
    }
    const NUDGES: [Nudge; 9] = [
        Nudge::Control(1),
        Nudge::Control(3),
        Nudge::Control(4),
        Nudge::Control(5),
        Nudge::Control(6),
        Nudge::Control(7),
        Nudge::Bass,
        Nudge::Mid,
        Nudge::Beat,
    ];

    let gpu = Gpu::new(GpuPreference::Integrated).expect("a Vulkan device");
    let mut scenes = Scenes::new(&gpu).expect("scenes");
    let dst = LayerTarget::new(&gpu, 160, 90);
    let mut shot = |id: &str, clock: f32, ppq: f64, nudge: Option<Nudge>| -> Vec<u8> {
        let mut params = ClipParams {
            p: [0.65, 0.55, 0.12, 0.45, 0.60, 0.65, 0.60, 0.35],
            palette: 3,
            seed: 7,
        };
        let mut frame = AnalysisFrame {
            ppq,
            beat_phase: 0.4,
            playing: true,
            tempo_bpm: 120.0,
            bands: [0.5, 0.4, 0.33],
            mel: [0.4; 24],
            ..AnalysisFrame::default()
        };
        match nudge {
            Some(Nudge::Control(index)) => params.p[index] += 0.03,
            Some(Nudge::Bass) => frame.bands[0] += 0.03,
            Some(Nudge::Mid) => frame.bands[1] += 0.03,
            Some(Nudge::Beat) => frame.beat_phase -= 0.01,
            None => {}
        }
        let mut rec = FrameRecorder::new(&gpu);
        scenes
            .draw_clocked(&mut rec, &dst, id, &frame, &params, clock, clock)
            .unwrap_or_else(|error| panic!("draw {id}: {error}"));
        gpu.wait_frame(rec.submit());
        gpu.read_back(&dst)
    };

    let mut thrown = Vec::new();
    for scene in styles::all() {
        // The most a nudge changes a pixel channel on average, over several moments: a scene is not
        // equally busy at all of them.
        let mut worst = |start: f32, ppq: f64| -> [f32; NUDGES.len()] {
            let mut out = [0.0f32; NUDGES.len()];
            for moment in 0..4 {
                let clock = start + moment as f32 * 1.7;
                let before = shot(scene.id, clock, ppq, None);
                for (slot, nudge) in out.iter_mut().zip(NUDGES) {
                    let after = shot(scene.id, clock, ppq, Some(nudge));
                    let sum: u64 =
                        before.iter().zip(&after).map(|(a, b)| u64::from(a.abs_diff(*b))).sum();
                    *slot = slot.max(sum as f32 / before.len() as f32);
                }
            }
            out
        };
        let early = worst(3.0, 8.0);
        let late = worst(3_600.0, 7_200.0);
        for ((early, late), nudge) in early.iter().zip(late).zip(NUDGES) {
            if late > early * 2.0 + 1.0 {
                thrown.push(format!("{} {nudge:?}: {early:.1} early, {late:.1} late", scene.id));
            }
        }
    }
    assert!(thrown.is_empty(), "thrown by the music an hour in:\n{}", thrown.join("\n"));
}
