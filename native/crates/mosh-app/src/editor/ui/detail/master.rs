//! Context tab 3 of the inspector, the whole stage: Master Output Mix (when the stage part of the
//! right column does not show it already), the datamosh switch, Default Transition,
//! Resolume Stage Routing, MP4 Recording, Spout2 Virtual Output, and Settings shortcut.

use egui::{Align2, Pos2, Rect, Sense, Vec2};
use mosh_core::{ControlEvent, TransitionKind};

use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::detail::{
    Sections, TRANSITIONS, heading, own_scroll, toggle_button, value_bar};
use crate::editor::ui::widgets;
use crate::editor::ui::{EditorUi, UiAction, midi_learn_overlay};
use crate::monitor::{MonitorSource, OutputMode};

pub fn draw(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    side: bool,
    mix: bool,
    out: &mut Vec<Command>,
) {
    let status = model.status();
    let project = model.project();

    Sections::show(ui, "detail_master_scroll", side, |ui, sections| {

                // Column 1: Master Mix controls
                sections.section(ui, 268.0, |ui, width| {
                    heading(ui, if mix { "MASTER OUTPUT MIX" } else { "DATAMOSH" });
                    let mut changed = false;
                    if mix {
                    let (op_rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
                    let next_opacity = value_bar(
                        ui,
                        op_rect,
                        "master_tab_opacity",
                        "Master Opacity",
                        state.master.opacity,
                        1.0,
                        if state.master.blackout { theme::DANGER } else { theme::DIM },
                        "Master output dimmer applied after compositing",
                    );
                    if !midi_learn_overlay(
                        ui,
                        op_rect,
                        state,
                        model,
                        "detail_master_opacity",
                        ControlEvent::SetMasterOpacity(1.0),
                        out,
                    ) && let Some(opacity) = next_opacity
                    {
                        state.master.opacity = opacity;
                        changed = true;
                    }

                    ui.add_space(2.0);
                    let (xf_rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, 21.0), Sense::hover());
                    let next_xfade = crate::editor::ui::monitor::crossfader_bar(
                        ui,
                        xf_rect,
                        "master_tab_xfade",
                        state.master.crossfader,
                    );
                    if !midi_learn_overlay(
                        ui,
                        xf_rect,
                        state,
                        model,
                        "detail_master_xfade",
                        ControlEvent::SetCrossfader(0.5),
                        out,
                    ) && let Some(x) = next_xfade
                    {
                        state.master.crossfader = x;
                        changed = true;
                    }

                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (bo_rect, _) =
                            ui.allocate_exact_size(Vec2::new((width - 6.0) * 0.5, 23.0), Sense::hover());
                        let bo_clicked = toggle_button(
                            ui,
                            bo_rect,
                            "master_tab_bo",
                            "Blackout (Shift+B)",
                            state.master.blackout,
                            theme::DANGER,
                            theme::ON_ACCENT,
                            "Instant fade to black on stage and monitor (Shift+B)",
                        );
                        if !midi_learn_overlay(
                            ui,
                            bo_rect,
                            state,
                            model,
                            "detail_master_bo",
                            ControlEvent::ToggleBlackout,
                            out,
                        ) && bo_clicked
                        {
                            state.master.blackout = !state.master.blackout;
                            changed = true;
                        }
                        let (h_rect, _) =
                            ui.allocate_exact_size(Vec2::new((width - 6.0) * 0.5, 23.0), Sense::hover());
                        let freeze_clicked = toggle_button(
                            ui,
                            h_rect,
                            "master_tab_hold",
                            "Freeze (Shift+H)",
                            state.master.hold,
                            theme::AMBER,
                            theme::ON_ACCENT,
                            "Freeze current frame on output (Shift+H)",
                        );
                        if !midi_learn_overlay(
                            ui,
                            h_rect,
                            state,
                            model,
                            "detail_master_freeze",
                            ControlEvent::ToggleHold,
                            out,
                        ) && freeze_clicked
                        {
                            state.master.hold = !state.master.hold;
                            changed = true;
                        }
                    });

                    ui.add_space(2.0);
                    }
                    let (mosh_rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, 21.0), Sense::hover());
                    let mosh_on = !state.master.mosh_disabled;
                    let mosh_label = if mosh_on {
                        "Datamosh effects: on"
                    } else {
                        "Datamosh effects: off everywhere"
                    };
                    if toggle_button(
                        ui,
                        mosh_rect,
                        "master_tab_mosh_toggle",
                        mosh_label,
                        !mosh_on,
                        theme::AMBER_DIM,
                        theme::AMBER,
                        "Global Datamosh switch — click to turn Datamosh OFF or ON across every layer, clip, and transition immediately.",
                    ) {
                        state.master.mosh_disabled = !state.master.mosh_disabled;
                        state.settings.mosh_disabled = state.master.mosh_disabled;
                        state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
                        changed = true;
                    }

                    if mix {
                    ui.add_space(2.0);
                    let (src_rect, _) =
                        ui.allocate_exact_size(Vec2::new(width, 22.0), Sense::hover());
                    let sources = [MonitorSource::Program, MonitorSource::SelectedClip];
                    if let Some(i) = widgets::segmented(
                        ui,
                        src_rect,
                        "master_tab_monitor_src",
                        &["Program Output", "Selected Clip"],
                        sources
                            .iter()
                            .position(|s| *s == state.master.monitor_source),
                        &[
                            "show final composited program",
                            "isolate the selected clip's layer in the internal monitor",
                        ],
                    ) {
                        state.master.monitor_source = sources[i];
                        changed = true;
                    }
                    }

                    if changed {
                        state.actions.push(UiAction::SetMasterMix(state.master));
                    }
                });

                // Column 2: Resolume-style Default Transition (scene/clip auto-transition)
                sections.section(ui, 248.0, |ui, width| {
                    heading(ui, "DEFAULT TRANSITION");
                    let def = project.session.default_transition;
                    let tr_w = width;
                    let (kind_rect, _) =
                        ui.allocate_exact_size(Vec2::new(tr_w, 24.0), Sense::hover());
                    let labels: Vec<&str> = TRANSITIONS.iter().map(|(_, name)| *name).collect();
                    if let Some(index) = widgets::segmented(
                        ui,
                        kind_rect,
                        "master_default_transition_kind",
                        &labels,
                        TRANSITIONS.iter().position(|(kind, _)| *kind == def.kind),
                        &[
                            "default transition: instant hard cut between scenes/clips",
                            "default transition: smooth crossfade between scenes/clips",
                            "default transition: datamosh displacement between scenes/clips",
                            "default transition: liquid melt between scenes/clips",
                            "default transition: strobe flash between scenes/clips",
                        ],
                    ) {
                        let kind = TRANSITIONS[index].0;
                        let beats = if kind == TransitionKind::Cut {
                            0.0
                        } else if def.beats <= 0.0 {
                            2.0
                        } else {
                            def.beats
                        };
                        out.push(Command::SetDefaultTransition { kind, beats });
                    }

                    ui.add_space(4.0);
                    let (time_rect, _) =
                        ui.allocate_exact_size(Vec2::new(tr_w, 22.0), Sense::hover());
                    let next_beats = transition_duration_bar(
                        ui,
                        time_rect,
                        "master_default_transition_time",
                        def.beats,
                        def.kind == TransitionKind::Cut,
                    );
                    if !midi_learn_overlay(
                        ui,
                        time_rect,
                        state,
                        model,
                        "detail_master_tr_time",
                        ControlEvent::SetDefaultTransitionBeats(2.0),
                        out,
                    ) && let Some(beats) = next_beats
                    {
                        let kind = if beats > 0.0 && def.kind == TransitionKind::Cut {
                            TransitionKind::Crossfade
                        } else {
                            def.kind
                        };
                        out.push(Command::SetDefaultTransition { kind, beats });
                    }

                    ui.add_space(4.0);
                    let presets: [(f32, &str); 5] = [
                        (0.5, "0.5b"),
                        (1.0, "1b"),
                        (2.0, "2b"),
                        (4.0, "4b"),
                        (8.0, "8b"),
                    ];
                    let (preset_row, _) =
                        ui.allocate_exact_size(Vec2::new(tr_w, 22.0), Sense::hover());
                    let gap = 4.0;
                    let chip_w =
                        (tr_w - gap * (presets.len() as f32 - 1.0)) / presets.len() as f32;
                    for (i, (beats, label)) in presets.iter().enumerate() {
                        let chip = Rect::from_min_size(
                            Pos2::new(
                                preset_row.left() + i as f32 * (chip_w + gap),
                                preset_row.top(),
                            ),
                            Vec2::new(chip_w, 22.0),
                        );
                        let active = def.kind != TransitionKind::Cut
                            && (def.beats - *beats).abs() < 0.05;
                        if widgets::flat_button(
                            ui,
                            chip,
                            ("master_tr_preset", i),
                            label,
                            active,
                        )
                        .on_hover_text(format!("Set default transition duration to {beats} beats"))
                        .clicked()
                        {
                            let kind = if def.kind == TransitionKind::Cut {
                                TransitionKind::Crossfade
                            } else {
                                def.kind
                            };
                            out.push(Command::SetDefaultTransition {
                                kind,
                                beats: *beats,
                            });
                        }
                    }

                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Applies to all scenes & clips unless overridden in the Clip tab.",
                        )
                        .font(theme::small())
                        .color(theme::FAINT),
                    );
                });

                // Column 3: Stage Output Routing (Resolume targets)
                sections.section(ui, 268.0, |ui, width| {
                    heading(ui, "STAGE OUTPUT ROUTING");
                    let mode = state.stage.output_mode;
                    let btn_w = width;

                    let (off_rect, _) =
                        ui.allocate_exact_size(Vec2::new(btn_w, 24.0), Sense::hover());
                    if widgets::flat_button(
                        ui,
                        off_rect,
                        "route_off",
                        "Off  (Internal Monitor Only)",
                        mode == OutputMode::Off,
                    )
                    .clicked()
                    {
                        state.actions.push(UiAction::SetOutputMode(OutputMode::Off));
                    }

                    let win_mode = OutputMode::Windowed {
                        width: 1280,
                        height: 720,
                    };
                    let (win_rect, _) =
                        ui.allocate_exact_size(Vec2::new(btn_w, 24.0), Sense::hover());
                    if widgets::flat_button(
                        ui,
                        win_rect,
                        "route_win",
                        "Windowed Stage  (1280x720)",
                        matches!(mode, OutputMode::Windowed { .. }),
                    )
                    .clicked()
                    {
                        state.actions.push(UiAction::SetOutputMode(win_mode));
                    }

                    own_scroll(ui, "master_displays_scroll", side, |ui| {
                            for display in &state.stage.displays {
                                let target = OutputMode::Fullscreen {
                                    monitor_index: display.index,
                                };
                                let tag = if display.primary { " · Primary" } else { "" };
                                let label = format!(
                                    "Display {} — {}x{}{tag}",
                                    display.index + 1,
                                    display.width,
                                    display.height
                                );
                                let (r, _) = ui.allocate_exact_size(
                                    Vec2::new(btn_w - if side { 0.0 } else { 6.0 }, 24.0),
                                    Sense::hover(),
                                );
                                if widgets::flat_button(
                                    ui,
                                    r,
                                    ("route_disp", display.index),
                                    &label,
                                    mode == target,
                                )
                                .clicked()
                                {
                                    state.actions.push(UiAction::SetOutputMode(target));
                                }
                            }
                        });
                });

                // Column 4: Engine, Capture, Spout2 & Settings
                sections.section(ui, 218.0, |ui, width| {
                    heading(ui, "ENGINE & CAPTURE");
                    let (card, _) = ui.allocate_exact_size(Vec2::new(width, 72.0), Sense::hover());
                    ui.painter().rect_filled(card, 4.0, theme::SLOT);
                    let mode_label = match project.mode {
                        mosh_core::ShowMode::Arrangement => "Timeline",
                        mosh_core::ShowMode::Session => "Manual",
                        mosh_core::ShowMode::Autopilot => "Auto-DJ",
                    };
                    widgets::clipped_text(
                        ui.painter(),
                        Rect::from_min_max(
                            Pos2::new(card.left() + 10.0, card.top() + 5.0),
                            Pos2::new(card.right() - 8.0, card.top() + 24.0),
                        ),
                        Align2::LEFT_CENTER,
                        &format!("Mode: {mode_label}  ·  {:.1} BPM", status.tempo_bpm),
                        theme::body(),
                        theme::TEXT,
                    );
                    widgets::clipped_text(
                        ui.painter(),
                        Rect::from_min_max(
                            Pos2::new(card.left() + 10.0, card.top() + 25.0),
                            Pos2::new(card.right() - 8.0, card.top() + 44.0),
                        ),
                        Align2::LEFT_CENTER,
                        &format!(
                            "Intensity L{}  ·  GPU {:.1} ms",
                            status.level.clamp(1, 4),
                            status.gpu_ms
                        ),
                        theme::small(),
                        theme::DIM,
                    );
                    let gpu_label = if state.gpu_name.is_empty() {
                        format!(
                            "Layers: {}  ·  Clips: {}",
                            project.session.layers.len(),
                            project.clips.len()
                        )
                    } else {
                        state.gpu_name.clone()
                    };
                    widgets::clipped_text(
                        ui.painter(),
                        Rect::from_min_max(
                            Pos2::new(card.left() + 10.0, card.top() + 46.0),
                            Pos2::new(card.right() - 8.0, card.bottom() - 4.0),
                        ),
                        Align2::LEFT_CENTER,
                        &gpu_label,
                        theme::small(),
                        theme::FAINT,
                    );

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (rec_rect, _) =
                            ui.allocate_exact_size(Vec2::new((width - 6.0) * 0.5, 22.0), Sense::hover());
                        let rec_lbl = if state.recording {
                            format!("Stop REC {:.0}s", state.record_elapsed_s)
                        } else {
                            "Record MP4".to_string()
                        };
                        if toggle_button(
                            ui,
                            rec_rect,
                            "master_rec_mp4",
                            &rec_lbl,
                            state.recording,
                            theme::DANGER,
                            theme::ON_ACCENT,
                            "Record H.264 + AAC MP4 output (configure in Settings)",
                        ) {
                            state.actions.push(UiAction::ToggleRecording);
                        }
                        let (shm_rect, _) =
                            ui.allocate_exact_size(Vec2::new((width - 6.0) * 0.5, 22.0), Sense::hover());
                        let out_lbl = if state.virtual_out && state.spout_active {
                            "OBS: LIVE"
                        } else if state.virtual_out {
                            "Stream: ON"
                        } else {
                            "OBS Stream"
                        };
                        if toggle_button(
                            ui,
                            shm_rect,
                            "master_shm_out",
                            out_lbl,
                            state.virtual_out,
                            theme::ACCENT,
                            theme::ON_ACCENT,
                            "Broadcast live frames via Spout2 (\"ilanaVisual\") + SHM to OBS/Resolume",
                        ) {
                            state.actions.push(UiAction::ToggleVirtualOut);
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (midi_rect, _) =
                            ui.allocate_exact_size(Vec2::new((width - 6.0) * 0.5, 22.0), Sense::hover());
                        let count = project.midi_learn.len();
                        let midi_lbl = if state.midi_learn_mode {
                            "MIDI: ON".to_string()
                        } else if count > 0 {
                            format!("MIDI ({count})")
                        } else {
                            "MIDI Learn".to_string()
                        };
                        if toggle_button(
                            ui,
                            midi_rect,
                            "master_midi_toggle",
                            &midi_lbl,
                            state.midi_learn_mode,
                            theme::PURPLE,
                            theme::ON_ACCENT,
                            "Toggle MIDI Learn mode (Ctrl+M)",
                        ) {
                            state.midi_learn_mode = !state.midi_learn_mode;
                            if !state.midi_learn_mode {
                                state.midi_armed = None;
                                state.actions.push(UiAction::ArmMidiLearn(None));
                            }
                        }
                        let (set_rect, _) =
                            ui.allocate_exact_size(Vec2::new((width - 6.0) * 0.5, 22.0), Sense::hover());
                        if widgets::flat_button(
                            ui,
                            set_rect,
                            "master_settings",
                            "Settings…",
                            state.settings_open,
                        )
                        .on_hover_text("Audio, MIDI, Recording, GPU & Ableton Tap Settings (Ctrl+,)")
                        .clicked()
                        {
                            state.settings_open = true;
                            state.actions.push(UiAction::RefreshDevices);
                        }
                    });
                });
    });
}

/// Default transition duration slider (`0..=16` beats, 0.25-beat steps) with a clean bottom
/// progress rail and non-overlapping label/readout.
fn transition_duration_bar(
    ui: &mut egui::Ui,
    rect: Rect,
    salt: &str,
    beats: f32,
    is_cut: bool,
) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(
            "Default transition time in beats (0..16 beats, 0.25-beat steps)\nDrag left/right · Double-click to reset to 2.0 beats",
        );
    let norm = if is_cut { 0.0 } else { beats / crate::editor::ui::monitor::MAX_TRANSITION_BEATS };
    let painter = ui.painter();
    let hot = response.hovered() || response.dragged();
    widgets::fader_body(painter, rect, norm, hot, theme::DIM);
    let readout = if is_cut || beats <= 0.0 {
        "Instant".to_string()
    } else {
        format!("{beats:.2} beats")
    };
    widgets::fader_text(painter, rect, "Duration", &readout);
    if response.double_clicked() {
        return Some(2.0);
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let raw = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0)
            * crate::editor::ui::monitor::MAX_TRANSITION_BEATS;
        let snapped = (raw * 4.0).round() / 4.0;
        if (snapped - beats).abs() > 0.01 {
            return Some(snapped);
        }
    }
    None
}
