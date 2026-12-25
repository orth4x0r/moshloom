//! Session grid behaviour: quantized launches, scenes, follow actions, lock and autopilot.

mod common;

use common::*;
use mosh_core::{ControlEvent, EventFlags, FollowAction, LaunchQuantize, ParamRange, ShowMode};

fn bar() -> EventFlags {
    EventFlags::BAR
}

#[test]
fn launch_waits_for_next_bar() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1), clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));

    // Nothing is playing in Session mode until something is launched.
    let plan = show.update(&frame(0.0, 2, EventFlags::empty()), &[]);
    assert_eq!(ids(&plan), vec![None]);

    // A launch mid-bar is queued, not applied.
    let plan = show.update(
        &frame(5.5, 2, EventFlags::empty()),
        &[ControlEvent::LaunchClip { layer: 0, scene: 1 }],
    );
    assert_eq!(ids(&plan), vec![None], "launch applied before the bar line");

    for ppq in [6.0, 6.5, 7.0, 7.5] {
        let plan = show.update(&frame(ppq, 2, EventFlags::empty()), &[]);
        assert_eq!(ids(&plan), vec![None], "launch applied at ppq {ppq}");
    }

    // The bar line at ppq 8 is the first boundary at or after 5.5.
    let plan = show.update(&frame(8.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(2)], "launch did not land on the bar line");
}

#[test]
fn launch_fires_immediately_when_no_transport_is_running() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1), clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));

    // When TransportSource::None (e.g. silent / no Ableton / no tempo lock yet), a mid-bar click
    // must fire right away rather than getting stuck on "queued" forever.
    let mut f = frame(5.5, 2, EventFlags::empty());
    f.source = mosh_core::TransportSource::None;
    let plan = show.update(&f, &[ControlEvent::LaunchClip { layer: 0, scene: 1 }]);
    assert_eq!(
        ids(&plan),
        vec![Some(2)],
        "clip launch must not stall on queued when no beat transport is active"
    );
}

#[test]
fn launch_on_the_bar_line_applies_immediately() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1)],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    let plan =
        show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    assert_eq!(ids(&plan), vec![Some(1)]);
}

#[test]
fn scene_launch_sets_all_layers() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        (1..=6).map(clip).collect(),
        grid(
            &[&[Some(1), Some(2), Some(3)], &[Some(4), Some(5), Some(6)]],
            LaunchQuantize::Bar,
        ),
    ));

    let plan = show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchScene(1)]);
    assert_eq!(ids(&plan), vec![Some(4), Some(5), Some(6)]);

    // An out-of-range scene is ignored, and leaves the layers alone.
    let plan = show.update(&frame(4.0, 2, bar()), &[ControlEvent::LaunchScene(2)]);
    assert_eq!(ids(&plan), vec![Some(4), Some(5), Some(6)]);

    // An empty cell in a scene leaves that layer playing what it already plays.
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        (1..=3).map(clip).collect(),
        grid(&[&[Some(1), Some(2)], &[Some(3), None]], LaunchQuantize::Bar),
    ));
    let plan = show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchScene(0)]);
    assert_eq!(ids(&plan), vec![Some(1), Some(2)]);
    let plan = show.update(&frame(4.0, 2, bar()), &[ControlEvent::LaunchScene(1)]);
    assert_eq!(ids(&plan), vec![Some(3), Some(2)], "an empty cell must not stop a layer");
}

#[test]
fn follow_random_never_repeats_same_clip_twice() {
    let clips = vec![
        following(1, FollowAction::Random),
        following(2, FollowAction::Random),
        following(3, FollowAction::Random),
    ];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        clips,
        grid(&[&[Some(1)], &[Some(2)], &[Some(3)]], LaunchQuantize::Bar),
    ));

    let plan =
        show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let mut last = ids(&plan)[0];
    assert_eq!(last, Some(1));

    for b in 1..=24u32 {
        let plan = show.update(&frame(b as f64 * 4.0, 2, bar()), &[]);
        let now = ids(&plan)[0];
        assert!(now.is_some(), "bar {b}: the follow action stopped the column");
        assert_ne!(now, last, "bar {b}: clip {last:?} was repeated by the follow action");
        last = now;
    }
}

#[test]
fn follow_next_walks_the_column() {
    let clips = vec![
        following(1, FollowAction::Next),
        following(2, FollowAction::Next),
        following(3, FollowAction::Next),
    ];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        clips,
        grid(&[&[Some(1)], &[Some(2)], &[Some(3)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let plan = show.update(&frame(4.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(2)]);
    let plan = show.update(&frame(8.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(3)]);
    let plan = show.update(&frame(12.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(1)], "next wraps around the column");
}

#[test]
fn procedural_is_reproducible_from_seed() {
    fn run(seed: u64) -> (u64, [f32; 8]) {
        let clips = vec![
            following(1, FollowAction::RandomProcedural),
            following(2, FollowAction::RandomProcedural),
        ];
        let mut show = mosh_show::Show::with_seed(
            project(
                ShowMode::Session,
                clips,
                grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
            ),
            seed,
        );
        show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
        // The follow fires on the next bar line and draws a fresh look.
        let plan = show.update(&frame(4.0, 2, bar()), &[]);
        let layer = &plan.layers[0];
        assert_eq!(layer.clip, Some(2));
        (layer.seed, layer.params.p)
    }

    let (seed_a, params_a) = run(7);
    let (seed_b, params_b) = run(7);
    assert_eq!(seed_a, seed_b, "the same seed must draw the same clip seed");
    assert_eq!(params_a, params_b, "the same seed must draw the same parameters");

    let (_, params_c) = run(8);
    assert_ne!(params_a, params_c, "a different seed must draw a different look");

    // The seed recorded in LayerState reproduces the look, so it can be saved as a preset.
    assert_eq!(params_a, mosh_show::procedural::positions(&clip(2), 2, seed_a));
}

#[test]
fn build_holds_follow_until_drop() {
    let clips = vec![following(1, FollowAction::Next), clip(2)];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        clips,
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);

    // Bar 1: a build starts, which holds the follow action back.
    let plan = show.update(&frame(4.0, 2, bar() | EventFlags::BUILD_START), &[]);
    assert_eq!(ids(&plan), vec![Some(1)]);

    // Bar 2 would be the follow's due bar; the build holds it.
    let plan = show.update(&frame(8.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(1)], "the follow action ran during a build");

    // Bar 3: the drop releases it onto the downbeat.
    let plan = show.update(&frame(12.0, 2, bar() | EventFlags::DROP), &[]);
    assert_eq!(ids(&plan), vec![Some(2)], "the drop did not release the held follow action");
}

#[test]
fn build_releases_after_eight_bars_without_drop() {
    let clips = vec![following(1, FollowAction::Next), clip(2)];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        clips,
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    show.update(&frame(4.0, 2, bar() | EventFlags::BUILD_START), &[]);

    // Bars 2..=8 of the build are held; the ninth boundary releases it.
    for b in 2..=8u32 {
        let plan = show.update(&frame(b as f64 * 4.0, 2, bar()), &[]);
        assert_eq!(ids(&plan), vec![Some(1)], "bar {b} of the build released the follow action");
    }
    let plan = show.update(&frame(36.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(2)], "an 8-bar build never released the follow action");
}

#[test]
fn lock_blocks_automation_not_manual() {
    let clips = vec![following(1, FollowAction::Next), following(2, FollowAction::Next)];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        clips,
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);

    show.update(&frame(4.0, 2, bar()), &[ControlEvent::Lock(true)]);
    for ppq in [8.0, 12.0, 16.0] {
        let plan = show.update(&frame(ppq, 2, bar()), &[]);
        assert_eq!(ids(&plan), vec![Some(1)], "lock let automation change the clip at {ppq}");
    }

    // A manual parameter move still wins under lock.
    let plan = show.update(
        &frame(20.0, 2, bar()),
        &[ControlEvent::SetParam { layer: 0, index: 3, value: 0.25 }],
    );
    assert_eq!(ids(&plan), vec![Some(1)]);
    assert_eq!(plan.layers[0].params.p[3], 0.25);

    // A manual launch still wins under lock, on the bar line.
    let plan =
        show.update(&frame(24.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 1 }]);
    assert_eq!(ids(&plan), vec![Some(2)], "lock blocked a manual launch");
    assert_eq!(plan.layers[0].params.p[3], 0.5, "a new clip kept the old manual parameter");

    // Unlocking lets automation run again: the follow action that was due fires.
    let plan = show.update(&frame(28.0, 2, bar()), &[ControlEvent::Lock(false)]);
    assert_eq!(ids(&plan), vec![Some(1)], "unlock did not resume the follow action");
}

#[test]
fn autopilot_launches_on_drop_without_input() {
    let clips = vec![clip(1), clip(2)];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Autopilot,
        clips,
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    assert_eq!(show.mode(), ShowMode::Autopilot);

    // Hands-free: autopilot starts the show without any ControlEvent.
    let plan = show.update(&frame(0.0, 2, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(1)]);

    // A mid-bar drop waits for the next beat rather than slipping nearly a full bar.
    let plan = show.update(&frame(6.5, 2, EventFlags::DROP), &[]);
    assert_eq!(ids(&plan), vec![Some(1)], "a mid-bar drop launched immediately");
    let plan = show.update(&frame(6.9, 2, EventFlags::empty()), &[]);
    assert_eq!(ids(&plan), vec![Some(1)], "a mid-bar drop launched before the next beat");
    let plan = show.update(&frame(7.0, 2, EventFlags::empty()), &[]);
    assert_eq!(ids(&plan), vec![Some(2)], "the mid-bar drop did not launch on the next beat");

    // A level up advances the scene too, at the next downbeat, once the drop's scene has had its
    // four bars.
    for bar_line in 2..6 {
        show.update(&frame(f64::from(bar_line) * 4.0, 2, bar()), &[]);
    }
    let plan = show.update(&frame(25.0, 3, EventFlags::LEVEL_UP), &[]);
    assert_eq!(ids(&plan), vec![Some(2)], "a mid-bar level up launched immediately");
    let plan = show.update(&frame(28.0, 3, bar()), &[]);
    assert_eq!(ids(&plan), vec![Some(1)]);
}

#[test]
fn autopilot_respects_lock() {
    let clips = vec![clip(1), clip(2)];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Autopilot,
        clips,
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, bar()), &[ControlEvent::Lock(true)]);
    let plan = show.update(&frame(4.0, 3, bar() | EventFlags::DROP), &[]);
    assert_eq!(ids(&plan), vec![None], "autopilot launched while locked");
}

#[test]
fn select_song_launches_its_scene_in_session_mode() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1), clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    let plan = show.update(&frame(0.0, 2, bar()), &[ControlEvent::SelectSong(1)]);
    assert_eq!(ids(&plan), vec![Some(2)]);
    assert_eq!(show.song(), Some(1));
}

#[test]
fn stop_layer_clears_the_layer() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1)],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let plan = show.update(&frame(4.0, 2, bar()), &[ControlEvent::StopLayer(0)]);
    assert_eq!(ids(&plan), vec![None]);
    assert_eq!(plan.layers[0].visualizer, None);
}

#[test]
fn bias_picks_the_level_when_the_analysis_has_none() {
    // Level 1 pins p0 to 0, level 4 pins it to 1; only the bias can move it here.
    let mut c = clip(1);
    c.ranges[0][0] = ParamRange { lo: 0.0, hi: 0.0 };
    c.ranges[3][0] = ParamRange { lo: 1.0, hi: 1.0 };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 0, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let plan = show.update(&frame(4.0, 0, bar()), &[ControlEvent::IntensityBias(1.0)]);
    assert_eq!(plan.layers[0].params.p[0], 1.0, "a full bias did not reach level 4");
}

#[test]
fn update_project_applies_clip_edits_live_without_retriggering() {
    use mosh_core::{AudioModSource, BlendMode, EffectKind, EffectSlot, ParamMod};

    let mut proj = project(
        ShowMode::Session,
        vec![clip(1), clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    );
    let mut show = mosh_show::Show::new(proj.clone());

    // Launch clip 1 on bar 0.
    let plan = show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    assert_eq!(plan.layers[0].clip, Some(1));
    assert_eq!(plan.layers[0].visualizer.as_deref(), Some("tunnel"));
    assert_eq!(plan.layers[0].params.palette, 0);
    assert!(plan.layers[0].effects.is_empty());

    // Freeze p0 via a MIDI-style SetParam first to verify clip edits also clear stale manual_p.
    let frozen = show.update(
        &frame(0.5, 2, EventFlags::empty()),
        &[ControlEvent::SetParam { layer: 0, index: 0, value: 0.11 }],
    );
    assert!((frozen.layers[0].params.p[0] - 0.11).abs() < 1e-6);

    // Edit EVERY clip & layer property mid-bar, without launching/retriggering anything.
    proj.clips[0].params.p[0] = 0.8;
    proj.clips[0].params.palette = 5;
    proj.clips[0].params.seed = 4242;
    proj.clips[0].visualizer = "loom".into();
    proj.clips[0].ranges[1][0] = ParamRange { lo: 0.25, hi: 0.75 }; // level 2: 0.25 + 0.5*0.8 = 0.65
    proj.clips[0].param_mods[1] = ParamMod { source: AudioModSource::Low, amount: 0.4 };
    proj.clips[0].effects.push(EffectSlot { kind: EffectKind::Mirror, amount: 0.7, param: 0.3 });
    proj.session.layers[0].blend = BlendMode::Add;
    proj.session.layers[0].opacity = 0.6;
    show.update_project(proj);

    // Next mid-bar frame: clip 1 is STILL playing (no retrigger, no cut), and ALL edits are live!
    let mut mid = frame(1.0, 2, EventFlags::empty());
    mid.bands[0] = 0.5;
    let plan = show.update(&mid, &[]);
    let layer = &plan.layers[0];
    assert_eq!(layer.clip, Some(1));
    assert_eq!(layer.visualizer.as_deref(), Some("loom"));
    assert_eq!(layer.params.palette, 5);
    assert_eq!(layer.params.seed, 4242);
    assert_eq!(layer.seed, 4242);
    assert!((layer.params.p[0] - 0.65).abs() < 1e-5, "p0 = {}", layer.params.p[0]);
    // p1 base 0.5 + low(0.5) * 0.4 = 0.70 inside 0..1 range
    assert!((layer.params.p[1] - 0.70).abs() < 1e-5, "p1 = {}", layer.params.p[1]);
    assert_eq!(layer.effects.len(), 1);
    assert_eq!(layer.effects[0].kind, EffectKind::Mirror);
    assert_eq!(layer.blend, BlendMode::Add);
    assert!((layer.opacity - 0.6).abs() < 1e-6);
}

#[test]
fn paused_transport_launches_and_stops_immediately() {
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1), clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    let mut paused = frame(5.5, 2, EventFlags::empty());
    paused.playing = false;

    let plan = show.update(&paused, &[ControlEvent::LaunchClip { layer: 0, scene: 1 }]);
    assert_eq!(ids(&plan), vec![Some(2)], "paused transport must launch immediately");

    let stopped = show.update(&paused, &[ControlEvent::StopLayer(0)]);
    assert_eq!(ids(&stopped), vec![None], "paused transport must stop immediately");
}

#[test]
fn changing_quantize_to_now_fires_queued_launches_immediately() {
    let mut proj = project(
        ShowMode::Session,
        vec![clip(1), clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Phrase),
    );
    let mut show = mosh_show::Show::new(proj.clone());

    // Queue clip 2 mid-phrase; it waits.
    let plan = show.update(
        &frame(5.5, 2, EventFlags::empty()),
        &[ControlEvent::LaunchClip { layer: 0, scene: 1 }],
    );
    assert_eq!(ids(&plan), vec![None]);

    // Switch quantize to None ("now"): the already-queued launch must fire on the very next frame.
    proj.session.quantize = LaunchQuantize::None;
    show.update_project(proj);
    let plan = show.update(&frame(5.6, 2, EventFlags::empty()), &[]);
    assert_eq!(ids(&plan), vec![Some(2)]);
}

#[test]
fn removing_layer_preserves_surviving_playing_clips() {
    let mut proj = project(
        ShowMode::Session,
        vec![clip(1), clip(2), clip(3)],
        grid(&[&[Some(1), Some(2), Some(3)]], LaunchQuantize::None),
    );
    let mut show = mosh_show::Show::new(proj.clone());
    let plan = show.update(&frame(0.0, 2, bar()), &[ControlEvent::LaunchScene(0)]);
    assert_eq!(ids(&plan), vec![Some(1), Some(2), Some(3)]);

    // Delete middle layer (index 1, holding clip 2): layer 0 keeps clip 1 and new layer 1 keeps clip 3.
    proj.session.layers.remove(1);
    proj.session.scenes[0].cells.remove(1);
    proj.clips.retain(|c| c.id != 2);
    show.update_project(proj);

    let plan = show.update(&frame(0.5, 2, EventFlags::empty()), &[]);
    assert_eq!(ids(&plan), vec![Some(1), Some(3)]);
}

#[test]
fn autopilot_matches_energy_tiers_evolves_on_phrases_and_swells_layer2() {
    use mosh_core::{EffectKind, EffectSlot, TransitionKind};

    let mosh_clip = |id: u32, mosh: f32| {
        // Not a built-in scene, so its energy is read from the clip.
        let mut c = clip(id);
        c.visualizer = "custom:test".to_string();
        c.effects = vec![EffectSlot {
            kind: EffectKind::Mosh,
            amount: mosh,
            param: 0.0,
        }];
        c
    };
    let proj = project(
        ShowMode::Autopilot,
        vec![
            mosh_clip(1, 0.50),
            mosh_clip(2, 0.90),
            mosh_clip(3, 0.40),
            mosh_clip(4, 0.85),
            mosh_clip(11, 0.50),
            mosh_clip(12, 0.90),
            mosh_clip(13, 0.40),
            mosh_clip(14, 0.85),
        ],
        grid(
            &[
                &[Some(1), Some(11)], // scene 0: calm/mid
                &[Some(2), Some(12)], // scene 1: peak
                &[Some(3), Some(13)], // scene 2: calm
                &[Some(4), Some(14)], // scene 3: peak
            ],
            LaunchQuantize::Bar,
        ),
    );
    let mut show = mosh_show::Show::new(proj);

    // Level 1 start: scene 0 launches, Layer 2 accent opacity starts at 0.0 (GPU culled!).
    let p0 = show.update(&frame(0.0, 1, bar()), &[]);
    assert_eq!(p0.layers[0].clip, Some(1));
    assert_eq!(p0.layers[1].opacity, 0.0);

    // DROP to level 4 -> picks peak scene 1 (clip 2), snaps Layer 2 opacity to full immediately.
    let p_drop = show.update(&frame(4.0, 4, EventFlags::BAR | EventFlags::DROP), &[]);
    assert_eq!(p_drop.layers[0].clip, Some(2));
    assert!((p_drop.layers[1].opacity - 1.0).abs() < 1e-4);

    // BREAKDOWN back to level 1 -> picks calm scene 2 (clip 3) with Crossfade transition.
    let p_bd = show.update(
        &frame(8.0, 1, EventFlags::BAR | EventFlags::BREAKDOWN),
        &[],
    );
    assert_eq!(p_bd.layers[0].clip, Some(3));
    assert_eq!(
        p_bd.layers[0].transition.map(|t| t.kind),
        Some(TransitionKind::Crossfade)
    );

    // Sustained 8+ bars in calm tier followed by PHRASE -> evolves without repeating recent scene 2.
    let mut ppq = 12.0;
    for _ in 0..8 {
        show.update(&frame(ppq, 1, bar()), &[]);
        ppq += 4.0;
    }
    let p_phrase = show.update(&frame(ppq, 1, EventFlags::BAR | EventFlags::PHRASE), &[]);
    assert_ne!(p_phrase.layers[0].clip, Some(3));
}

#[test]
fn autopilot_build_ramps_tension_and_swells_accent_into_drop() {
    use mosh_core::{EffectKind, EffectSlot, ParamRange};

    let mut c0 = clip(1);
    c0.ranges = [[ParamRange { lo: 0.1, hi: 0.9 }; 8]; 4];
    c0.pulse_depth = [0.2; 4];
    c0.effects = vec![EffectSlot {
        kind: EffectKind::Mosh,
        amount: 0.45,
        param: 0.0,
    }];
    let mut c1 = clip(2);
    c1.effects = vec![EffectSlot {
        kind: EffectKind::Mosh,
        amount: 0.90,
        param: 0.0,
    }];
    let proj = project(
        ShowMode::Autopilot,
        vec![c0, c1, clip(11), clip(12)],
        grid(&[&[Some(1), Some(11)], &[Some(2), Some(12)]], LaunchQuantize::Bar),
    );
    let mut show = mosh_show::Show::new(proj);

    // Calm start at level 1: Layer 2 starts at 0.0 opacity.
    let calm = show.update(&frame(0.0, 1, bar()), &[]);
    assert_eq!(calm.layers[0].clip, Some(1));
    assert_eq!(calm.layers[1].opacity, 0.0);
    let base_p0 = calm.layers[0].params.p[0];

    // BUILD_START ramps tension and swells Layer 2 while pushing Layer 0 parameters upward.
    show.update(&frame(4.0, 1, EventFlags::BAR | EventFlags::BUILD_START), &[]);
    let mut mid_build = show.update(&frame(8.0, 1, bar()), &[]);
    for b in 0..2 {
        mid_build = show.update(&frame(12.0 + f64::from(b) * 4.0, 1, bar()), &[]);
    }
    assert!(
        mid_build.layers[0].params.p[0] > base_p0,
        "build tension should ramp Layer 0 parameter ({} > {})",
        mid_build.layers[0].params.p[0],
        base_p0
    );
    assert!(
        mid_build.layers[1].opacity > 0.2,
        "build should swell Layer 2 accent opacity ({})",
        mid_build.layers[1].opacity
    );

    // DROP releases held build into peak scene 1.
    let drop = show.update(&frame(20.0, 4, EventFlags::BAR | EventFlags::DROP), &[]);
    assert_eq!(drop.layers[0].clip, Some(2));
}

#[test]
fn autopilot_build_leaves_video_and_camera_pictures_alone() {
    for visualizer in ["overlay", "camera"] {
        let mut c0 = clip(1);
        c0.visualizer = visualizer.to_string();
        c0.params.p = [0.0; 8];
        let mut show = mosh_show::Show::new(project(
            ShowMode::Autopilot,
            vec![c0],
            grid(&[&[Some(1)]], LaunchQuantize::Bar),
        ));
        show.update(&frame(0.0, 1, bar()), &[]);
        show.update(&frame(4.0, 1, EventFlags::BAR | EventFlags::BUILD_START), &[]);
        for bars in 2..5 {
            let plan = show.update(&frame(f64::from(bars) * 4.0, 1, bar()), &[]);
            assert_eq!(plan.layers[0].clip, Some(1));
            assert_eq!(plan.layers[0].params.p, [0.0; 8], "{visualizer} at bar {bars}");
        }
    }
}

#[test]
fn autopilot_drop_on_bar_crossing_frame_lands_immediately_without_slipping_a_bar() {
    use mosh_core::{EffectKind, EffectSlot};

    let mosh_clip = |id: u32, mosh: f32| {
        // Not a built-in scene, so its energy is read from the clip.
        let mut c = clip(id);
        c.visualizer = "custom:test".to_string();
        c.effects = vec![EffectSlot { kind: EffectKind::Mosh, amount: mosh, param: 0.0 }];
        c
    };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Autopilot,
        vec![mosh_clip(1, 0.45), mosh_clip(2, 0.90)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));

    let p0 = show.update(&frame(0.0, 1, bar()), &[]);
    assert_eq!(ids(&p0), vec![Some(1)]);

    // Realistic 60 fps frame just past bar 1 (bar_phase = 0.0075): peak scene lands on this frame.
    let p_drop = show.update(&frame(4.03, 4, EventFlags::BAR | EventFlags::DROP), &[]);
    assert_eq!(
        ids(&p_drop),
        vec![Some(2)],
        "BAR | DROP at ppq 4.03 must switch to the peak scene in the same frame's plan"
    );
}

#[test]
fn autopilot_mid_bar_drop_lands_on_next_beat_not_next_bar() {
    use mosh_core::{EffectKind, EffectSlot};

    let mosh_clip = |id: u32, mosh: f32| {
        // Not a built-in scene, so its energy is read from the clip.
        let mut c = clip(id);
        c.visualizer = "custom:test".to_string();
        c.effects = vec![EffectSlot { kind: EffectKind::Mosh, amount: mosh, param: 0.0 }];
        c
    };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Autopilot,
        vec![mosh_clip(1, 0.45), mosh_clip(2, 0.90)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));

    let p0 = show.update(&frame(0.0, 1, bar()), &[]);
    assert_eq!(ids(&p0), vec![Some(1)]);
    show.update(&frame(4.0, 1, bar()), &[]);

    // Mid-bar DROP at ppq 5.9 (no BAR flag) queues for the next beat (6.0), not bar 2 (8.0).
    let p_mid = show.update(&frame(5.9, 4, EventFlags::DROP), &[]);
    assert_eq!(ids(&p_mid), vec![Some(1)], "mid-bar drop should wait for the beat boundary");
    let p_beat = show.update(&frame(6.0, 4, EventFlags::empty()), &[]);
    assert_eq!(
        ids(&p_beat),
        vec![Some(2)],
        "mid-bar drop at ppq 5.9 must land by ppq 6.0 instead of waiting for ppq 8.0"
    );
}

#[test]
fn timed_follow_fires_on_bar_eight_with_nonzero_bar_phase() {
    let mut c1 = following(1, FollowAction::Next);
    c1.follow_after_bars = 8;
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c1, clip(2)],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));

    // Realistic 60 fps bar-crossing frames with bar_phase = 0.03 (0.12 beats into a 4/4 bar).
    let p0 = show.update(
        &frame(0.12, 2, bar()),
        &[ControlEvent::LaunchClip { layer: 0, scene: 0 }],
    );
    assert_eq!(ids(&p0), vec![Some(1)]);

    for b in 1..=7u32 {
        let p = show.update(&frame(f64::from(b) * 4.0 + 0.12, 2, bar()), &[]);
        assert_eq!(ids(&p), vec![Some(1)], "follow action fired early on bar {b}");
    }

    let p8 = show.update(&frame(8.0 * 4.0 + 0.12, 2, bar()), &[]);
    assert_eq!(
        ids(&p8),
        vec![Some(2)],
        "follow_after_bars = 8 must fire on bar 8 (not slip to bar 9) when bar_phase = 0.03"
    );
}

#[test]
fn autopilot_bar_crossing_events_do_not_slip_a_bar_with_nonzero_bar_phase() {
    use mosh_core::{EffectKind, EffectSlot};

    let mosh_clip = |id: u32, mosh: f32| {
        // Not a built-in scene, so its energy is read from the clip.
        let mut c = clip(id);
        c.visualizer = "custom:test".to_string();
        c.effects = vec![EffectSlot { kind: EffectKind::Mosh, amount: mosh, param: 0.0 }];
        c
    };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Autopilot,
        vec![
            mosh_clip(1, 0.45),
            mosh_clip(2, 0.85),
            mosh_clip(3, 0.40),
            mosh_clip(4, 0.65),
        ],
        grid(
            &[&[Some(1)], &[Some(2)], &[Some(3)], &[Some(4)]],
            LaunchQuantize::Bar,
        ),
    ));

    // Bar 0 (bar_phase = 0.03): starts immediately on bar 0.
    let p0 = show.update(&frame(0.12, 1, bar()), &[]);
    assert_eq!(ids(&p0), vec![Some(1)]);

    // Bar 1 (bar_phase = 0.03): LEVEL_UP switches immediately without slipping to bar 2.
    let p_up = show.update(&frame(4.12, 3, EventFlags::BAR | EventFlags::LEVEL_UP), &[]);
    assert_ne!(ids(&p_up), vec![Some(1)], "LEVEL_UP on bar-crossing frame slipped a bar");
    let after_up = ids(&p_up);

    // Bar 2 (bar_phase = 0.03): BREAKDOWN switches immediately without slipping to bar 3.
    let p_bd = show.update(&frame(8.12, 1, EventFlags::BAR | EventFlags::BREAKDOWN), &[]);
    assert_ne!(ids(&p_bd), after_up, "BREAKDOWN on bar-crossing frame slipped a bar");
    let after_bd = ids(&p_bd);

    // Bars 3..=10 (bar_phase = 0.03): 8 bars later, PHRASE evolves immediately on bar 11.
    for b in 3..=10u32 {
        show.update(&frame(f64::from(b) * 4.0 + 0.12, 1, bar()), &[]);
    }
    let p_phrase = show.update(&frame(11.0 * 4.0 + 0.12, 1, EventFlags::BAR | EventFlags::PHRASE), &[]);
    assert_ne!(
        ids(&p_phrase),
        after_bd,
        "PHRASE evolve on bar-crossing frame slipped a bar"
    );
}

#[test]
fn transition_from_state_tracks_outgoing_clip_live_and_clears_on_finish() {
    use mosh_core::{AudioModSource, ParamMod, Transition, TransitionKind};

    let mut c1 = clip(1);
    c1.visualizer = "tunnel".to_string();
    c1.follow = FollowAction::RandomProcedural;
    c1.param_mods[1] = ParamMod {
        source: AudioModSource::Low,
        amount: 0.5,
    };

    let mut c2 = clip(2);
    c2.visualizer = "rotor".to_string();
    c2.custom_transition = true;
    c2.transition_in = Transition {
        kind: TransitionKind::Crossfade,
        beats: 2.0,
    };

    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c1, c2],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));

    let p0 = show.update(
        &frame(0.0, 2, bar()),
        &[ControlEvent::LaunchClip { layer: 0, scene: 0 }],
    );
    assert_eq!(ids(&p0), vec![Some(1)]);
    let clip1_seed = p0.layers[0].seed;
    assert!(show.transition_from_state(0, &frame(0.0, 2, EventFlags::empty())).is_none());

    // Enter clip 2 on bar 1 with Crossfade (2 beats).
    let p_tr = show.update(
        &frame(4.0, 2, bar()),
        &[ControlEvent::LaunchClip { layer: 0, scene: 1 }],
    );
    assert_eq!(ids(&p_tr), vec![Some(2)]);
    assert_eq!(
        p_tr.layers[0].transition.map(|tr| (tr.kind, tr.from)),
        Some((TransitionKind::Crossfade, Some(1)))
    );

    // Mid-transition: outgoing clip keeps its procedural seed and stays audio-reactive.
    let p_mid = show.update(&frame(4.5, 2, EventFlags::empty()), &[]);
    assert!(p_mid.layers[0].transition.is_some());

    let mut f_quiet = frame(4.5, 2, EventFlags::empty());
    f_quiet.bands[0] = 0.05;
    let mut f_loud = frame(4.5, 2, EventFlags::empty());
    f_loud.bands[0] = 0.95;

    let from_quiet = show
        .transition_from_state(0, &f_quiet)
        .expect("active outgoing state when quiet");
    let from_loud = show
        .transition_from_state(0, &f_loud)
        .expect("active outgoing state when loud");

    assert_eq!(from_quiet.clip, Some(1));
    assert_eq!(from_quiet.visualizer.as_deref(), Some("tunnel"));
    assert_eq!(from_quiet.seed, clip1_seed);
    assert!(from_quiet.transition.is_none());
    assert!(
        from_loud.params.p[1] > from_quiet.params.p[1] + 0.1,
        "outgoing clip p[1] did not respond to live audio ({} vs {})",
        from_loud.params.p[1],
        from_quiet.params.p[1]
    );

    // After the 2-beat transition finishes, `transition_from_state` clears to `None`.
    let p_done = show.update(&frame(6.5, 2, EventFlags::empty()), &[]);
    assert!(p_done.layers[0].transition.is_none());
    assert!(show.transition_from_state(0, &f_loud).is_none());
}

fn mosh_of(plan: &mosh_core::RenderPlan) -> f32 {
    plan.layers[0]
        .effects
        .iter()
        .find(|e| e.kind == mosh_core::EffectKind::Mosh)
        .map_or(0.0, |e| e.amount)
}

/// Four scenes, two calm and two for a peak, each with this much datamosh.
fn energy_show(mode: ShowMode, mosh: f32) -> mosh_show::Show {
    let clips = [(1, "tunnel"), (2, "swarm"), (3, "kaleido"), (4, "vortex")]
        .map(|(id, visualizer)| {
            let mut c = clip(id);
            c.visualizer = visualizer.to_string();
            c.pulse_depth = [0.5; 4];
            c.effects = vec![mosh_core::EffectSlot {
                kind: mosh_core::EffectKind::Mosh,
                amount: mosh,
                param: 0.0,
            }];
            c
        })
        .to_vec();
    let rows: [&[Option<u32>]; 4] = [&[Some(1)], &[Some(2)], &[Some(3)], &[Some(4)]];
    mosh_show::Show::new(project(mode, clips, grid(&rows, LaunchQuantize::Bar)))
}

fn silent(ppq: f64, time_s: f64) -> mosh_core::AnalysisFrame {
    mosh_core::AnalysisFrame {
        time_s,
        playing: false,
        loudness_db: -70.0,
        level: 4,
        ..frame(ppq, 4, EventFlags::empty())
    }
}

#[test]
fn autopilot_rests_on_a_calm_scene_in_silence_and_wakes_with_the_music() {
    let mut show = energy_show(ShowMode::Autopilot, 0.9);
    show.update(&frame(0.0, 4, bar()), &[]);
    show.update(&frame(4.0, 4, EventFlags::BAR | EventFlags::DROP), &[]);

    // Live stops: the playhead stands still, on the beat, and the wall clock goes on.
    let stopped_at = 2.0;
    let mut now = stopped_at;
    let mut scenes = Vec::new();
    // Nothing pulses in the silence: a scene's parameters stand still while it is on.
    let mut held = None;
    while now < stopped_at + 100.0 {
        now += 0.02;
        let plan = show.update(&silent(4.0, now), &[]);
        if now < stopped_at + 2.0 {
            assert!(!show.resting(), "a two-second stop is part of the song");
            continue;
        }
        if now < stopped_at + 3.0 {
            continue;
        }
        assert!(show.resting());
        assert_eq!(mosh_of(&plan), 0.0);
        let p = plan.layers[0].params.p;
        assert!(p[0] <= 1.0 && held.is_none_or(|(c, q)| c != plan.layers[0].clip || q == p), "{p:?}");
        held = Some((plan.layers[0].clip, p));
        let clip = plan.layers[0].clip.expect("a picture, not black");
        if scenes.last() != Some(&clip) {
            assert_eq!(
                plan.layers[0].transition.map(|t| t.kind),
                Some(mosh_core::TransitionKind::Crossfade)
            );
            scenes.push(clip);
        }
    }
    assert!(!scenes.contains(&2) && !scenes.contains(&4), "a peak scene in silence: {scenes:?}");

    // The next song starts from bar 1: a new scene on the next beat, and the drop still works.
    let first = AnalysisFrameAt { ppq: 0.02, time_s: now + 0.02 };
    show.update(&first.level(1, bar()), &[]);
    assert!(!show.resting());
    let mut ppq = 1.0;
    while ppq < 16.0 {
        let at = AnalysisFrameAt { ppq, time_s: now + ppq * 0.5 };
        let on_bar = if ppq.rem_euclid(4.0) == 0.0 { bar() } else { EventFlags::empty() };
        show.update(&at.level(1, on_bar), &[]);
        ppq += 1.0;
    }
    let at = AnalysisFrameAt { ppq: 16.0, time_s: now + 8.0 };
    let drop = show.update(&at.level(4, EventFlags::BAR | EventFlags::DROP), &[]);
    assert!(matches!(drop.layers[0].clip, Some(2) | Some(4)), "{:?}", drop.layers[0].clip);
}

struct AnalysisFrameAt {
    ppq: f64,
    time_s: f64,
}

impl AnalysisFrameAt {
    fn level(&self, level: u8, events: EventFlags) -> mosh_core::AnalysisFrame {
        mosh_core::AnalysisFrame { time_s: self.time_s, ..frame(self.ppq, level, events) }
    }
}

#[test]
fn only_autopilot_rests() {
    let mut show = energy_show(ShowMode::Session, 0.9);
    show.update(&frame(0.0, 1, bar()), &[ControlEvent::LaunchScene(1)]);
    for i in 0..1_000 {
        let plan = show.update(&silent(0.0, f64::from(i) * 0.02), &[]);
        assert_eq!(plan.layers[0].clip, Some(2));
        assert_eq!(mosh_of(&plan), 0.9, "Session plays the amount that was set");
    }
    assert!(!show.resting());
}

#[test]
fn autopilot_keeps_the_heavy_mosh_for_the_drop() {
    for authored in [0.2f32, 0.95] {
        let mut show = energy_show(ShowMode::Autopilot, authored);
        for i in 0..8 {
            let plan = show.update(&frame(f64::from(i) * 4.0, 4, bar()), &[]);
            assert!(mosh_of(&plan) <= 0.35, "bar {i}: {}", mosh_of(&plan));
            assert!(mosh_of(&plan) > 0.0);
        }
        let drop = show.update(&frame(32.0, 4, EventFlags::BAR | EventFlags::DROP), &[]);
        assert!(mosh_of(&drop) >= 0.85, "drop {}", mosh_of(&drop));
        let mut last = mosh_of(&drop);
        for i in 9..16 {
            let now = mosh_of(&show.update(&frame(f64::from(i) * 4.0, 4, bar()), &[]));
            assert!(now <= last + 1e-6, "bar {i}: {now} after {last}");
            last = now;
        }
        assert!(last <= 0.35, "seven bars later: {last}");
    }
    // A clip with the datamosh turned off stays clean, also on a drop.
    let mut show = energy_show(ShowMode::Autopilot, 0.0);
    show.update(&frame(0.0, 4, bar()), &[]);
    let drop = show.update(&frame(4.0, 4, EventFlags::BAR | EventFlags::DROP), &[]);
    assert_eq!(mosh_of(&drop), 0.0);
}

#[test]
fn a_level_step_after_a_drop_keeps_the_drops_scene() {
    let mut show = energy_show(ShowMode::Autopilot, 0.3);
    show.update(&frame(0.0, 2, bar()), &[]);
    let drop = show.update(&frame(4.0, 3, EventFlags::BAR | EventFlags::DROP), &[]);
    let after = show.update(&frame(8.0, 4, EventFlags::BAR | EventFlags::LEVEL_UP), &[]);
    assert_eq!(after.layers[0].clip, drop.layers[0].clip);
}

#[test]
fn one_layer_takes_the_drops_mosh() {
    let mut top = clip(9);
    top.effects = vec![mosh_core::EffectSlot {
        kind: mosh_core::EffectKind::Mosh,
        amount: 0.3,
        param: 0.0,
    }];
    let mut bottom = top.clone();
    bottom.id = 8;
    let rows: [&[Option<u32>]; 1] = [&[Some(8), Some(9)]];
    let mut show = mosh_show::Show::new(project(
        ShowMode::Autopilot,
        vec![bottom, top],
        grid(&rows, LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 4, bar()), &[]);
    let drop = show.update(&frame(4.0, 4, EventFlags::BAR | EventFlags::DROP), &[]);
    assert!(drop.layers[0].effects[0].amount >= 0.85);
    assert!(drop.layers[1].effects[0].amount <= 0.35);
}
