//! Intensity-level ranges, the beat pulse and manual parameter moves.

mod common;

use common::*;
use mosh_core::{ControlEvent, EventFlags, LaunchQuantize, ParamRange, ShowMode};

#[test]
fn level_selects_param_range() {
    let mut c = clip(1);
    c.params.p = [0.5; 8];
    // Level 1 squeezes parameter 0 to 0, level 4 opens it to 1, position 0.5 lands midway.
    c.ranges[0][0] = ParamRange { lo: 0.0, hi: 0.2 };
    c.ranges[3][0] = ParamRange { lo: 0.8, hi: 1.0 };
    c.ranges[1][0] = ParamRange { lo: 0.4, hi: 0.6 };

    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 1, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);

    let plan = show.update(&frame(4.0, 1, EventFlags::empty()), &[]);
    assert!((plan.layers[0].params.p[0] - 0.1).abs() < 1e-6, "level 1 range");

    let plan = show.update(&frame(8.0, 2, EventFlags::empty()), &[]);
    assert!((plan.layers[0].params.p[0] - 0.5).abs() < 1e-6, "level 2 range");

    let plan = show.update(&frame(12.0, 4, EventFlags::empty()), &[]);
    assert!((plan.layers[0].params.p[0] - 0.9).abs() < 1e-6, "level 4 range");

    // Parameters the clip does not constrain keep their authored position.
    assert!((plan.layers[0].params.p[1] - 0.5).abs() < 1e-6);
}

#[test]
fn beat_pulse_moves_params_within_the_range() {
    let mut c = clip(1);
    c.params.p = [0.5; 8];
    c.pulse_depth = [0.25; 4];

    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);

    // On the beat the pulse is 1, halfway through it is exp(-2).
    let on_beat = show.update(&frame(4.0, 2, EventFlags::BAR), &[]).layers[0].params.p[0];
    let mid_beat = show.update(&frame(4.5, 2, EventFlags::empty()), &[]).layers[0].params.p[0];
    assert!((on_beat - (0.5 + 0.25)).abs() < 1e-6, "pulse peak was {on_beat}");
    let want = 0.5 + 0.25 * (-2.0f32).exp();
    assert!((mid_beat - want).abs() < 1e-6, "pulse decay was {mid_beat}, want {want}");
    assert!(on_beat > mid_beat, "the pulse must decay through the beat");
}

#[test]
fn params_are_clamped_to_the_range() {
    let mut c = clip(1);
    c.params.p = [0.9; 8];
    c.pulse_depth = [0.5; 4];
    c.ranges[1][0] = ParamRange { lo: 0.0, hi: 0.4 };

    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let plan = show.update(&frame(4.0, 2, EventFlags::empty()), &[]);
    // base 0.9 + 0.5 pulse clamps to 1.0, the top of the level's range.
    assert!((plan.layers[0].params.p[0] - 0.4).abs() < 1e-6);
}

#[test]
fn transition_runs_for_its_beats() {
    let a = clip(1);
    let mut b = clip(2);
    b.transition_in = mosh_core::Transition { kind: mosh_core::TransitionKind::Crossfade, beats: 4.0 };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![a, b],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    // A Cut by default, and nothing to cut from: no transition on the first clip.
    let plan = show.update(&frame(4.0, 2, EventFlags::BAR), &[]);
    assert_eq!(plan.layers[0].transition, None, "an empty layer needs no transition");

    let plan =
        show.update(&frame(8.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 1 }]);
    let t = plan.layers[0].transition.expect("a crossfade was asked for");
    assert_eq!(t.from, Some(1));
    assert_eq!(t.kind, mosh_core::TransitionKind::Crossfade);
    assert_eq!(t.progress, 0.0);

    let plan = show.update(&frame(10.0, 2, EventFlags::empty()), &[]);
    let t = plan.layers[0].transition.expect("the transition ended early");
    assert!((t.progress - 0.5).abs() < 1e-6, "progress was {}", t.progress);

    let plan = show.update(&frame(12.0, 2, EventFlags::BAR), &[]);
    assert_eq!(plan.layers[0].transition, None, "the transition outlived its beats");
}

#[test]
fn flash_is_requested_on_a_drop_downbeat_and_on_a_strobe() {
    // A drop mid-bar is not a flash; a drop on the downbeat is.
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1)],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let plan = show.update(&frame(2.0, 2, EventFlags::DROP), &[]);
    assert!(!plan.flash_requested, "a mid-bar drop flashed");
    let plan = show.update(&frame(4.0, 2, EventFlags::BAR | EventFlags::DROP), &[]);
    assert!(plan.flash_requested, "a drop on the downbeat did not ask for a flash");
    let plan = show.update(&frame(6.0, 2, EventFlags::empty()), &[]);
    assert!(!plan.flash_requested, "the flash request outlived its frame");

    // A strobe transition asks for one as it starts.
    let mut strobe = clip(2);
    strobe.transition_in =
        mosh_core::Transition { kind: mosh_core::TransitionKind::Strobe, beats: 2.0 };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![clip(1), strobe],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::Bar),
    ));
    show.update(&frame(0.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 0 }]);
    let plan = show.update(&frame(4.0, 2, EventFlags::BAR), &[]);
    assert!(!plan.flash_requested, "no strobe yet");
    let plan =
        show.update(&frame(8.0, 2, EventFlags::BAR), &[ControlEvent::LaunchClip { layer: 0, scene: 1 }]);
    assert!(plan.flash_requested, "a strobe transition did not ask for a flash");
}

#[test]
fn default_transition_applies_and_respects_custom_overrides() {
    let c1 = clip(1);
    let c2 = clip(2); // custom_transition == false -> inherits show default
    let mut c3 = clip(3);
    c3.transition_in = mosh_core::Transition::default(); // Cut, 0 beats
    c3.custom_transition = true; // explicit hard cut override
    let mut c4 = clip(4);
    c4.transition_in =
        mosh_core::Transition { kind: mosh_core::TransitionKind::Strobe, beats: 2.0 };
    c4.custom_transition = true; // explicit Strobe override

    let mut session = grid(
        &[&[Some(1)], &[Some(2)], &[Some(3)], &[Some(4)]],
        LaunchQuantize::Bar,
    );
    session.default_transition =
        mosh_core::Transition { kind: mosh_core::TransitionKind::Melt, beats: 4.0 };
    session.use_default_transition = true;

    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c1, c2, c3, c4],
        session,
    ));

    // Launch scene 0 (clip 1) from empty: no transition.
    let plan = show.update(
        &frame(0.0, 2, EventFlags::BAR),
        &[ControlEvent::LaunchScene(0)],
    );
    assert_eq!(plan.layers[0].clip, Some(1));
    assert_eq!(plan.layers[0].transition, None);

    // Launch scene 1 (clip 2): inherits default Melt over 4 beats.
    let plan = show.update(
        &frame(4.0, 2, EventFlags::BAR),
        &[ControlEvent::LaunchScene(1)],
    );
    let t = plan.layers[0].transition.expect("default Melt transition should start");
    assert_eq!(t.kind, mosh_core::TransitionKind::Melt);
    assert_eq!(t.from, Some(1));
    assert_eq!(t.progress, 0.0);

    // Halfway through (2 of 4 beats).
    let plan = show.update(&frame(6.0, 2, EventFlags::empty()), &[]);
    let t = plan.layers[0].transition.expect("Melt still running at 2 beats");
    assert!((t.progress - 0.5).abs() < 1e-6, "progress was {}", t.progress);

    // Done after 4 beats.
    let plan = show.update(&frame(8.0, 2, EventFlags::BAR), &[]);
    assert_eq!(plan.layers[0].transition, None);

    // Launch scene 2 (clip 3): custom hard Cut overrides the Melt default.
    let plan = show.update(
        &frame(12.0, 2, EventFlags::BAR),
        &[ControlEvent::LaunchScene(2)],
    );
    assert_eq!(plan.layers[0].clip, Some(3));
    assert_eq!(plan.layers[0].transition, None, "custom Cut must override default Melt");

    // Launch scene 3 (clip 4): custom Strobe over 2 beats overrides default Melt and flashes.
    let plan = show.update(
        &frame(16.0, 2, EventFlags::BAR),
        &[ControlEvent::LaunchScene(3)],
    );
    assert!(plan.flash_requested, "custom Strobe should request flash");
    let t = plan.layers[0].transition.expect("custom Strobe should start");
    assert_eq!(t.kind, mosh_core::TransitionKind::Strobe);
    assert_eq!(t.progress, 0.0);

    // Custom Strobe runs for 2 beats (not default's 4 beats).
    let plan = show.update(&frame(17.0, 2, EventFlags::empty()), &[]);
    let t = plan.layers[0].transition.expect("custom Strobe halfway");
    assert!((t.progress - 0.5).abs() < 1e-6, "progress was {}", t.progress);
    let plan = show.update(&frame(18.0, 2, EventFlags::empty()), &[]);
    assert_eq!(plan.layers[0].transition, None, "custom Strobe should finish at 2 beats");
}

#[test]
fn crossfade_advances_via_wall_time_when_ppq_is_paused() {
    let a = clip(1);
    let mut b = clip(2);
    b.transition_in = mosh_core::Transition {
        kind: mosh_core::TransitionKind::Crossfade,
        beats: 2.0,
    };
    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![a, b],
        grid(&[&[Some(1)], &[Some(2)]], LaunchQuantize::None),
    ));

    let paused_at = |time_s: f64| mosh_core::AnalysisFrame {
        time_s,
        ppq: 0.0,
        tempo_bpm: 120.0,
        playing: false,
        source: mosh_core::TransportSource::None,
        ..mosh_core::AnalysisFrame::default()
    };

    show.update(
        &paused_at(0.0),
        &[ControlEvent::LaunchClip { layer: 0, scene: 0 }],
    );
    let start = show.update(
        &paused_at(0.1),
        &[ControlEvent::LaunchClip { layer: 0, scene: 1 }],
    );
    let t0 = start.layers[0].transition.expect("crossfade should start");
    assert_eq!(t0.kind, mosh_core::TransitionKind::Crossfade);
    assert_eq!(t0.progress, 0.0);

    // At 120 BPM, 2 beats = 1.0 second; after 0.5 s we should be halfway through the fade.
    let mid = show.update(&paused_at(0.6), &[]);
    let t_mid = mid.layers[0].transition.expect("crossfade halfway");
    assert!((t_mid.progress - 0.5).abs() < 1e-4, "progress was {}", t_mid.progress);

    // After another 0.5 s the fade finishes cleanly instead of stalling forever at 0%.
    let end = show.update(&paused_at(1.1), &[]);
    assert_eq!(end.layers[0].transition, None, "crossfade should complete via wall clock");
}

#[test]
fn per_parameter_audio_modulation_routes_bands_and_envelopes() {
    use mosh_core::{AudioModSource, ParamMod};

    let mut c = clip(1);
    c.params.p = [0.5; 8];
    // p[0]: positive Low band mod (+0.5)
    c.param_mods[0] = ParamMod {
        source: AudioModSource::Low,
        amount: 0.5,
    };
    // p[1]: negative High band mod (-0.4)
    c.param_mods[1] = ParamMod {
        source: AudioModSource::High,
        amount: -0.4,
    };
    // p[2]: Beat pulse mod (+0.3), constrained to range [0.2, 0.8]
    c.param_mods[2] = ParamMod {
        source: AudioModSource::Beat,
        amount: 0.3,
    };
    c.ranges[1][2] = ParamRange { lo: 0.2, hi: 0.8 };

    let mut show = mosh_show::Show::new(project(
        ShowMode::Session,
        vec![c],
        grid(&[&[Some(1)]], LaunchQuantize::Bar),
    ));
    show.update(
        &frame(0.0, 2, EventFlags::BAR),
        &[ControlEvent::LaunchClip { layer: 0, scene: 0 }],
    );

    // Silence: no modulation offset applied.
    let mut quiet_frame = frame(4.5, 2, EventFlags::empty());
    quiet_frame.bands = [0.0; 3];
    let quiet = show.update(&quiet_frame, &[]);
    assert!((quiet.layers[0].params.p[0] - 0.5).abs() < 1e-6);
    assert!((quiet.layers[0].params.p[1] - 0.5).abs() < 1e-6);

    // Loud low + high bands on a downbeat: p[0] rises, p[1] dips, p[2] rises inside [0.2, 0.8].
    let mut loud_frame = frame(8.0, 2, EventFlags::BAR | EventFlags::BEAT);
    loud_frame.bands = [0.8, 0.0, 0.5];
    let loud = show.update(&loud_frame, &[]);
    assert!(
        (loud.layers[0].params.p[0] - (0.5 + 0.8 * 0.5)).abs() < 1e-5,
        "p0 = {}",
        loud.layers[0].params.p[0]
    );
    assert!(
        (loud.layers[0].params.p[1] - (0.5 - 0.5 * 0.4)).abs() < 1e-5,
        "p1 = {}",
        loud.layers[0].params.p[1]
    );
    // p[2]: base 0.5 + 0.3 * 1.0 = 0.8 -> mapped into [0.2, 0.8] => 0.2 + 0.6 * 0.8 = 0.68
    assert!(
        (loud.layers[0].params.p[2] - 0.68).abs() < 1e-5,
        "p2 = {}",
        loud.layers[0].params.p[2]
    );
}

/// A master device plays its Mix plus what the music adds, whatever the mode; off, it is gone.
#[test]
fn a_master_device_plays_as_set_plus_its_reaction() {
    use mosh_core::{AnalysisFrame, AudioModSource, EffectKind, MasterEffect, ParamMod};
    use mosh_show::mapping::resolve_master_effects;

    let mut mosh = MasterEffect::new(EffectKind::Mosh);
    mosh.amount = 0.9;
    let mut echo = MasterEffect::new(EffectKind::Echo);
    echo.amount = 0.2;
    echo.react = ParamMod { source: AudioModSource::Low, amount: 0.5 };
    let mut fold = MasterEffect::new(EffectKind::Fold);
    fold.on = false;
    let amounts = |chain: &[MasterEffect], low: f32| -> Vec<(EffectKind, f32)> {
        let frame = AnalysisFrame { bands: [low, 0.0, 0.0], ..AnalysisFrame::default() };
        let slots = resolve_master_effects(chain, &frame);
        slots.iter().map(|slot| (slot.kind, (slot.amount * 1000.0).round() / 1000.0)).collect()
    };
    let chain = [mosh, fold, echo];
    assert_eq!(amounts(&chain, 0.0), [(EffectKind::Mosh, 0.9), (EffectKind::Echo, 0.2)]);
    assert_eq!(amounts(&chain, 1.0), [(EffectKind::Mosh, 0.9), (EffectKind::Echo, 0.7)]);
    echo.react.amount = -1.0;
    assert_eq!(amounts(&[echo], 1.0), [(EffectKind::Echo, 0.0)], "never under 0");
}
