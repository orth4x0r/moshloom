//! Settings modal (Audio input, MIDI controller, MP4 Recording, GPU preference, Spout2 & Ableton
//! Tap VST3 installer) and the Unsaved-Changes Close Guard dialog.

use egui::{Align2, Stroke, StrokeKind, Vec2};

use crate::editor::ui::widgets::Tip;
use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::{
    EditorUi, PendingDestructive, UiAction, draw_modal_backdrop, execute_destructive,
};
use crate::monitor::OutputMode;
use crate::settings::{
    AudioCaptureMode, GpuChoice, PowerProfile, RecordResolution, default_record_dir,
};

/// Modal settings dialog opened via `Ctrl+,`, the Status Bar `Setup` pill, or Output menu.
pub fn draw_settings(ctx: &egui::Context, state: &mut EditorUi) {
    if !state.settings_open {
        state.record_dir_draft = None;
        state.pending_gpu_choice = None;
        return;
    }
    let mut open = state.settings_open;
    let mut changed = false;
    let mut mosh_changed = false;
    let mut reset_record_dir = false;
    let mut close_clicked = false;

    draw_modal_backdrop(ctx, "settings_modal_backdrop");
    let screen = ctx.content_rect();
    let win_w = (screen.width() - 28.0).clamp(260.0, 640.0);
    let win_h = (screen.height() - 40.0).clamp(240.0, 540.0);

    egui::Window::new("Settings — Appearance, Audio, MIDI, Recording & GPU")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(win_w, win_h))
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.0, theme::ACCENT_DIM))
                .corner_radius(6.0)
                .inner_margin(16.0),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height((win_h - 86.0).max(100.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    // -- 0. APPEARANCE & ACCESSIBILITY --
                    section_heading(ui, "APPEARANCE & COMFORT");
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("UI Scale:").color(theme::DIM));
                        for (scale, label) in [
                            (1.0f32, "100%"),
                            (1.15, "115%"),
                            (1.30, "130%"),
                            (1.45, "145%"),
                        ] {
                            let sel = (state.settings.ui_scale - scale).abs() < 0.03;
                            if ui.selectable_label(sel, label).clicked() && !sel {
                                state.settings.ui_scale = scale;
                                changed = true;
                            }
                        }
                        ui.label(
                            egui::RichText::new("(Ctrl++ / Ctrl+- / Ctrl+0)")
                                .font(theme::small())
                                .color(theme::FAINT),
                        );
                    });
                    ui.horizontal(|ui| {
                        let prev_rm = state.settings.reduced_motion;
                        ui.checkbox(
                            &mut state.settings.reduced_motion,
                            "Calm / Reduced Motion (stop blinking queued slots)",
                        );
                        if state.settings.reduced_motion != prev_rm {
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        let prev_mosh = state.settings.mosh_disabled;
                        ui.checkbox(
                            &mut state.settings.mosh_disabled,
                            "Disable Datamosh FX globally across all scenes & transitions",
                        );
                        if state.settings.mosh_disabled != prev_mosh {
                            state.master.mosh_disabled = state.settings.mosh_disabled;
                            mosh_changed = true;
                            changed = true;
                        }
                    });

                    ui.separator();

                    // -- STARTUP --
                    section_heading(ui, "STARTUP");
                    let prev_resume = state.settings.resume_show;
                    ui.checkbox(
                        &mut state.settings.resume_show,
                        "Start ready for the show (last show open, stage on its last display)",
                    );
                    if state.settings.resume_show != prev_resume {
                        changed = true;
                    }
                    let display = match state.settings.stage_display.as_ref() {
                        Some(display) => {
                            let name = display.name.trim_start_matches(['\\', '.']);
                            format!("Last stage display: {name}. If it is not connected, the stage opens when it is.")
                        }
                        None => "No stage display yet: put the stage on a display other than the primary one and it is remembered.".to_string(),
                    };
                    ui.label(egui::RichText::new(display).font(theme::small()).color(theme::FAINT));

                    ui.separator();

                    // -- 1. AUDIO INPUT --
                    section_heading(ui, "AUDIO INPUT");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("Mode:").color(theme::DIM));
                        for mode in [
                            AudioCaptureMode::Auto,
                            AudioCaptureMode::Loopback,
                            AudioCaptureMode::LineIn,
                        ] {
                            let sel = state.settings.audio_mode == mode;
                            if ui.selectable_label(sel, mode.label()).clicked() && !sel {
                                state.settings.audio_mode = mode;
                                state.settings.audio_device = None;
                                changed = true;
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Device:").color(theme::DIM));
                        let devices = match state.settings.audio_mode {
                            AudioCaptureMode::LineIn => &state.input_devices,
                            AudioCaptureMode::Auto | AudioCaptureMode::Loopback => {
                                &state.render_devices
                            }
                        };
                        let current_label = state
                            .settings
                            .audio_device
                            .as_deref()
                            .unwrap_or("System Default");
                        let combo_w = (ui.available_width() - 125.0).clamp(120.0, 320.0);
                        egui::ComboBox::from_id_salt("settings_audio_device")
                            .width(combo_w)
                            .selected_text(current_label)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(
                                        state.settings.audio_device.is_none(),
                                        "System Default",
                                    )
                                    .clicked()
                                {
                                    state.settings.audio_device = None;
                                    changed = true;
                                }
                                for dev in devices {
                                    let sel =
                                        state.settings.audio_device.as_deref() == Some(dev.as_str());
                                    if ui.selectable_label(sel, dev).clicked() {
                                        state.settings.audio_device = Some(dev.clone());
                                        changed = true;
                                    }
                                }
                            });
                        if ui.button("Refresh").clicked() {
                            state.actions.push(UiAction::RefreshDevices);
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Input Gain:").color(theme::DIM));
                        let prev = state.settings.audio_gain;
                        ui.add(
                            egui::Slider::new(&mut state.settings.audio_gain, 0.25..=4.0)
                                .logarithmic(true)
                                .fixed_decimals(2)
                                .suffix("×"),
                        );
                        if (state.settings.audio_gain - prev).abs() > 1e-4 {
                            changed = true;
                        }
                        if ui.small_button("1.0×").clicked() {
                            state.settings.audio_gain = 1.0;
                            changed = true;
                        }
                    });

                    ui.separator();

                    // -- 2. MIDI CONTROLLER & CLOCK SYNC --
                    section_heading(ui, "MIDI CONTROLLER & CLOCK SYNC (HOT-PLUG)");
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Input Port:").color(theme::DIM));
                        let current = state
                            .settings
                            .midi_port
                            .as_deref()
                            .unwrap_or("Auto (APC mini)");
                        let combo_w = (ui.available_width() - 125.0).clamp(120.0, 320.0);
                        egui::ComboBox::from_id_salt("settings_midi_port")
                            .width(combo_w)
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(
                                        state.settings.midi_port.is_none(),
                                        "Auto (APC mini)",
                                    )
                                    .clicked()
                                {
                                    state.settings.midi_port = None;
                                    changed = true;
                                }
                                for port in &state.midi_ports {
                                    let sel =
                                        state.settings.midi_port.as_deref() == Some(port.as_str());
                                    if ui.selectable_label(sel, port).clicked() {
                                        state.settings.midi_port = Some(port.clone());
                                        changed = true;
                                    }
                                }
                            });
                        if ui.button("Refresh").clicked() {
                            state.actions.push(UiAction::RefreshDevices);
                        }
                    });
                    let (midi_txt, midi_col) = match state.connected_midi.as_deref() {
                        Some(name) => (format!("Connected: {name}"), theme::ACCENT),
                        None => (
                            "No MIDI port open. An APC mini connects by itself; choose any other device here, or use MIDI Learn".to_string(),
                            theme::FAINT,
                        ),
                    };
                    ui.label(egui::RichText::new(midi_txt).font(theme::small()).color(midi_col));
                    let (clk_txt, clk_col) = if state.midi_sync {
                        ("MIDI Clock sync LOCKED (receiving 0xF8 transport)", theme::ACCENT)
                    } else {
                        (
                            "For MIDI Clock, choose the port that sends it: Auto never opens a port Ableton Live may be using.",
                            theme::FAINT,
                        )
                    };
                    ui.label(egui::RichText::new(clk_txt).font(theme::small()).color(clk_col));

                    ui.separator();

                    // -- 3. RECORDING & SPOUT2 VIRTUAL OUTPUT --
                    section_heading(ui, "MP4 RECORDING & SPOUT2 VIRTUAL OUTPUT");
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("Resolution:").color(theme::DIM));
                        for res in [
                            RecordResolution::Hd720,
                            RecordResolution::FullHd1080,
                            RecordResolution::Stage,
                        ] {
                            let sel = state.settings.record_resolution == res;
                            if ui.selectable_label(sel, res.label()).clicked() && !sel {
                                state.settings.record_resolution = res;
                                changed = true;
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new("Bitrate:").color(theme::DIM));
                        for mbps in [8u32, 14, 24] {
                            let sel = state.settings.record_bitrate_mbps == mbps;
                            if ui
                                .selectable_label(sel, format!("{mbps} Mbps"))
                                .clicked()
                                && !sel
                            {
                                state.settings.record_bitrate_mbps = mbps;
                                changed = true;
                            }
                        }
                        ui.add_space(12.0);
                        let prev_audio = state.settings.record_audio;
                        ui.checkbox(&mut state.settings.record_audio, "Record Audio (AAC)");
                        if state.settings.record_audio != prev_audio {
                            changed = true;
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Folder:").color(theme::DIM));
                        let default_dir = default_record_dir().display().to_string();
                        let draft = state.record_dir_draft.get_or_insert_with(|| {
                            state
                                .settings
                                .record_dir
                                .clone()
                                .unwrap_or_else(|| default_dir.clone())
                        });
                        let edit_w = (ui.available_width() - 165.0).clamp(100.0, 260.0);
                        let resp = ui.add(
                            egui::TextEdit::singleline(draft)
                                .id_salt("settings_record_dir")
                                .desired_width(edit_w),
                        );
                        if resp.lost_focus() {
                            let committed = draft.trim();
                            let next = if committed.is_empty() || committed == default_dir {
                                None
                            } else {
                                Some(committed.to_string())
                            };
                            if state.settings.record_dir != next {
                                state.settings.record_dir = next;
                                changed = true;
                            }
                            state.record_dir_draft = None;
                        }
                        if ui
                            .button("Reset")
                            .tip("Reset recording folder to Videos\\ilanaVisual")
                            .clicked()
                        {
                            reset_record_dir = true;
                            state.record_dir_draft = None;
                            if state.settings.record_dir.is_some() {
                                state.settings.record_dir = None;
                                changed = true;
                            }
                        }
                        if ui.button("Open Folder").clicked() {
                            state.actions.push(UiAction::OpenRecordFolder);
                        }
                    });
                    let spout_line = if state.virtual_out && state.spout_active {
                        "Virtual Out: Spout2 sender \"ilanaVisual\" LIVE (visible in OBS / TouchDesigner / Resolume)"
                    } else if state.virtual_out {
                        "Virtual Out: SHM Local\\ilanaVisual_Output active"
                    } else {
                        "Virtual Out: Off (enable in Output menu to broadcast Spout2 \"ilanaVisual\" + SHM)"
                    };
                    ui.label(
                        egui::RichText::new(spout_line)
                            .font(theme::small())
                            .color(if state.virtual_out {
                                theme::ACCENT
                            } else {
                                theme::FAINT
                            }),
                    );

                    ui.separator();

                    // -- 4. GPU ADAPTER PREFERENCE --
                    section_heading(ui, "GPU ADAPTER");
                    let output_live = state.stage.output_mode != OutputMode::Off
                        || state.recording
                        || state.virtual_out;
                    let displayed_gpu = state
                        .pending_gpu_choice
                        .unwrap_or(state.settings.gpu_choice);
                    ui.horizontal_wrapped(|ui| {
                        for choice in [GpuChoice::Auto, GpuChoice::Discrete, GpuChoice::Integrated]
                        {
                            let sel = displayed_gpu == choice;
                            if ui.selectable_label(sel, choice.label()).clicked() && !sel {
                                if output_live {
                                    if choice == state.settings.gpu_choice {
                                        state.pending_gpu_choice = None;
                                    } else {
                                        state.pending_gpu_choice = Some(choice);
                                    }
                                } else {
                                    state.pending_gpu_choice = None;
                                    state.settings.gpu_choice = choice;
                                    changed = true;
                                }
                            }
                        }
                    });
                    if let Some(pending) = state.pending_gpu_choice {
                        if !output_live || pending == state.settings.gpu_choice {
                            state.pending_gpu_choice = None;
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new(
                                                "Apply GPU switch (rebuilds stage)",
                                            )
                                            .color(theme::ON_ACCENT),
                                        )
                                        .fill(theme::AMBER),
                                    )
                                    .clicked()
                                {
                                    state.settings.gpu_choice = pending;
                                    state.pending_gpu_choice = None;
                                    changed = true;
                                }
                                if ui.button("Cancel").clicked() {
                                    state.pending_gpu_choice = None;
                                }
                            });
                        }
                    }
                    if !state.gpu_name.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("Active Vulkan GPU: {}", state.gpu_name))
                                .font(theme::small())
                                .color(theme::DIM),
                        );
                    }

                    ui.separator();

                    // -- 5. POWER & BATTERY (iGPU OPTIMIZATION) --
                    section_heading(ui, "POWER & BATTERY (iGPU OPTIMIZATION)");
                    ui.horizontal_wrapped(|ui| {
                        for profile in PowerProfile::ALL {
                            let sel = state.settings.power_profile == profile;
                            if ui.selectable_label(sel, profile.label()).clicked() && !sel {
                                state.settings.power_profile = profile;
                                changed = true;
                            }
                        }
                    });
                    let resolved = state.settings.power_profile.resolve(
                        state.on_battery,
                        crate::settings::is_integrated_gpu_name(&state.gpu_name),
                        state.cli_fps,
                    );
                    let supply = if state.on_battery {
                        match state.battery_percent {
                            Some(pct) => format!("On battery ({pct}%)"),
                            None => "On battery".to_string(),
                        }
                    } else {
                        "On AC power".to_string()
                    };
                    let fps_text = if resolved.stage_fps == 0 {
                        "uncapped".to_string()
                    } else {
                        format!("{} fps", resolved.stage_fps)
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "Active: {} ({fps_text} · {:.2}x scale · {} fps preview) · {supply}",
                            resolved.active_label,
                            resolved.max_layer_scale,
                            resolved.preview_fps,
                        ))
                        .font(theme::small())
                        .color(if state.on_battery {
                            theme::WARN
                        } else {
                            theme::DIM
                        }),
                    );

                    ui.separator();

                    // -- 6. ABLETON LIVE TAP PLUGIN (VST3) --
                    section_heading(ui, "ABLETON LIVE TAP PLUGIN (VST3)");
                    match state.tap_status.installed_path.as_ref() {
                        Some(path) => {
                            ui.label(
                                egui::RichText::new(format!("Installed: {}", path.display()))
                                    .font(theme::small())
                                    .color(theme::ACCENT),
                            );
                        }
                        None => {
                            ui.label(
                                egui::RichText::new(
                                    "Not detected in Common Files\\VST3 yet.",
                                )
                                .font(theme::small())
                                .color(theme::WARN),
                            );
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        let btn_label = if state.tap_status.installed_path.is_some() {
                            "Reinstall / Update VST3 Plugin"
                        } else {
                            "Install Ableton Tap VST3 Plugin"
                        };
                        if ui.button(btn_label).clicked() {
                            state.actions.push(UiAction::InstallTapPlugin);
                        }
                        if state.tap_status.source_dll.is_none() {
                            ui.label(
                                egui::RichText::new("(plugin file not bundled in this build)")
                                    .font(theme::small())
                                    .color(theme::FAINT),
                            );
                        }
                    });
                    ui.label(
                        egui::RichText::new(
                            "In Ableton Live: rescan VST3 plugins, then drop \"ilanaVisual Tap\" on the Master track.",
                        )
                        .font(theme::small())
                        .color(theme::FAINT),
                    );
                });

            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        close_clicked = true;
                    }
                });
            });
        });

    let closing = !open || close_clicked;
    if closing {
        if !reset_record_dir && let Some(draft) = state.record_dir_draft.take() {
            let default_dir = default_record_dir().display().to_string();
            let committed = draft.trim();
            let next = if committed.is_empty() || committed == default_dir {
                None
            } else {
                Some(committed.to_string())
            };
            if state.settings.record_dir != next {
                state.settings.record_dir = next;
                changed = true;
            }
        }
        state.record_dir_draft = None;
        state.pending_gpu_choice = None;
    }

    if mosh_changed {
        state.actions.push(UiAction::SetMasterMix(state.master));
    }
    if changed {
        state
            .actions
            .push(UiAction::UpdateSettings(state.settings.clone()));
    }
    state.settings_open = !closing;
}

/// Confirmation dialog shown when closing the window with unsaved project changes.
pub fn draw_quit_confirm(
    ctx: &egui::Context,
    state: &mut EditorUi,
    model: &EditorModel,
    _out: &mut Vec<Command>,
) {
    if !state.quit_confirm_open {
        return;
    }
    draw_modal_backdrop(ctx, "quit_confirm_backdrop");
    let screen = ctx.content_rect();
    let mut open = true;
    let mut decided = false;

    egui::Window::new("Unsaved Changes")
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(
            (screen.width() - 28.0).clamp(240.0, 360.0),
            (screen.height() - 40.0).clamp(128.0, 148.0),
        ))
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.5, theme::AMBER))
                .corner_radius(6.0)
                .inner_margin(16.0),
        )
        .show(ctx, |ui| {
            let show_name = model.path().unwrap_or("Untitled show");
            ui.label(
                egui::RichText::new(format!(
                    "Save changes to \"{show_name}\" before closing?"
                ))
                .color(theme::TEXT),
            );
            ui.label(
                egui::RichText::new("An automatic crash-recovery snapshot is kept in %APPDATA%\\ilanaVisual.")
                    .font(theme::small())
                    .color(theme::FAINT),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Save & Quit").color(theme::ON_ACCENT),
                        )
                        .fill(theme::ACCENT),
                    )
                    .clicked()
                {
                    decided = true;
                    state.actions.push(UiAction::ConfirmQuitSave);
                }
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Discard & Quit").color(theme::TEXT),
                        )
                        .fill(theme::DANGER_DIM)
                        .stroke(Stroke::new(1.0, theme::DANGER)),
                    )
                    .clicked()
                {
                    decided = true;
                    state.actions.push(UiAction::ConfirmQuitDiscard);
                }
                if ui.button("Cancel").clicked() {
                    decided = true;
                }
            });
        });

    if !open || decided {
        state.quit_confirm_open = false;
    }
}

/// Confirmation dialog shown before replacing a modified show with New Show / Open Show.
pub fn draw_destructive_confirm(
    ctx: &egui::Context,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let Some(pending) = state.pending_destructive.clone() else {
        return;
    };
    draw_modal_backdrop(ctx, "destructive_confirm_backdrop");
    let screen = ctx.content_rect();
    let mut open = true;

    let action_desc = match &pending {
        PendingDestructive::NewShow => "start a new empty show".to_string(),
        PendingDestructive::OpenShow => "open another show".to_string(),
        PendingDestructive::OpenRecent(path) => {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            format!("open \"{name}\"")
        }
    };
    let show_name = model.path().unwrap_or("Untitled show");

    egui::Window::new("Unsaved Changes")
        .id(egui::Id::unique("destructive_confirm_window"))
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(
            (screen.width() - 28.0).clamp(240.0, 390.0),
            (screen.height() - 40.0).clamp(140.0, 164.0),
        ))
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.5, theme::AMBER))
                .corner_radius(6.0)
                .inner_margin(16.0),
        )
        .show(ctx, |ui| {
            ui.label(
                egui::RichText::new(format!(
                    "Discard unsaved changes to \"{show_name}\" and {action_desc}?"
                ))
                .color(theme::TEXT),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Your current edits will be lost unless you save first (Ctrl+S).")
                    .font(theme::small())
                    .color(theme::DIM),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Discard & Continue").color(theme::TEXT),
                        )
                        .fill(theme::DANGER_DIM)
                        .stroke(Stroke::new(1.0, theme::DANGER)),
                    )
                    .clicked()
                {
                    state.pending_destructive = None;
                    execute_destructive(state, pending, out);
                }
                if ui.button("Cancel").clicked() {
                    state.pending_destructive = None;
                }
            });
        });

    if !open {
        state.pending_destructive = None;
    }
}

/// Confirmation dialog shown before deleting a compositing layer.
pub fn draw_delete_layer_confirm(
    ctx: &egui::Context,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let Some(layer_idx) = state.confirm_delete_layer else {
        return;
    };
    let project = model.project();
    let layers = &project.session.layers;
    if layers.len() <= 1 || layer_idx >= layers.len() {
        state.confirm_delete_layer = None;
        return;
    }
    let layer = &layers[layer_idx];
    let kind_name = crate::editor::ui::widgets::kind_label(layer.kind);
    let session_clips = project
        .session
        .scenes
        .iter()
        .filter(|row| row.cells.get(layer_idx).copied().flatten().is_some())
        .count();
    let timeline_blocks = project
        .arrangement
        .lanes
        .get(layer_idx)
        .map_or(0, Vec::len);

    draw_modal_backdrop(ctx, "delete_layer_confirm_backdrop");
    let screen = ctx.content_rect();
    let title = format!("Delete Layer {}?", layer_idx + 1);
    let mut open = true;
    egui::Window::new(title)
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(
            (screen.width() - 28.0).clamp(240.0, 390.0),
            (screen.height() - 40.0).clamp(146.0, 168.0),
        ))
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.5, theme::DANGER))
                .corner_radius(8.0)
                .inner_margin(16.0),
        )
        .show(ctx, |ui| {
            let summary = match (session_clips, timeline_blocks) {
                (0, 0) => format!(
                    "Remove Layer {} ({kind_name})? This layer currently has no clips placed.",
                    layer_idx + 1
                ),
                (s, 0) => format!(
                    "Remove Layer {} ({kind_name}) and its {s} clip{} in the Session?",
                    layer_idx + 1,
                    if s == 1 { "" } else { "s" }
                ),
                (0, t) => format!(
                    "Remove Layer {} ({kind_name}) and its {t} block{} in the Arrangement?",
                    layer_idx + 1,
                    if t == 1 { "" } else { "s" }
                ),
                (s, t) => format!(
                    "Remove Layer {} ({kind_name}) with {s} Session clip{} and {t} Arrangement block{}?",
                    layer_idx + 1,
                    if s == 1 { "" } else { "s" },
                    if t == 1 { "" } else { "s" }
                ),
            };
            ui.label(
                egui::RichText::new(summary)
                    .font(theme::body())
                    .color(theme::TEXT),
            );
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("You can always undo this with Ctrl+Z.")
                    .font(theme::small())
                    .color(theme::DIM),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(format!("Delete Layer {}", layer_idx + 1))
                                .color(theme::TEXT),
                        )
                        .fill(theme::DANGER_DIM)
                        .stroke(Stroke::new(1.0, theme::DANGER)),
                    )
                    .clicked()
                {
                    state.confirm_delete_layer = None;
                    if state.selected_layer >= layers.len().saturating_sub(1) {
                        state.selected_layer = layers.len().saturating_sub(2);
                    }
                    out.push(Command::RemoveLayer(layer_idx));
                }
                if ui.button("Cancel").clicked() {
                    state.confirm_delete_layer = None;
                }
            });
        });

    if !open {
        state.confirm_delete_layer = None;
    }
}

fn section_heading(ui: &mut egui::Ui, title: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), egui::Sense::hover());
    ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        title,
        theme::small(),
        theme::ACCENT,
    );
    ui.painter().rect_stroke(
        rect,
        0.0,
        Stroke::NONE,
        StrokeKind::Inside,
    );
}
