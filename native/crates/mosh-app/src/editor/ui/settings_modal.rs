//! Settings modal (Audio input, MIDI controller, MP4 Recording, GPU preference, Spout2 & Ableton
//! Tap VST3 installer) and the Unsaved-Changes Close Guard dialog.

use egui::{Align2, Color32, Stroke, StrokeKind, Vec2};

use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::{EditorUi, UiAction};
use crate::settings::{AudioCaptureMode, GpuChoice, RecordResolution, default_record_dir};

/// Modal settings dialog opened via `Ctrl+,`, the Status Bar `Setup` pill, or Output menu.
pub fn draw_settings(ctx: &egui::Context, state: &mut EditorUi) {
    let mut open = state.settings_open;
    let mut changed = false;
    let mut close_clicked = false;

    egui::Window::new("Settings — Audio, MIDI, Recording & GPU")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(540.0, 480.0))
        .frame(
            egui::Frame::new()
                .fill(theme::PANEL)
                .stroke(Stroke::new(1.0, theme::ACCENT_DIM))
                .corner_radius(6.0)
                .inner_margin(14.0),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;

                    // ── 1. AUDIO INPUT ────────────────────────────────────────────
                    section_heading(ui, "AUDIO INPUT");
                    ui.horizontal(|ui| {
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
                        egui::ComboBox::from_id_salt("settings_audio_device")
                            .width(340.0)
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

                    // ── 2. MIDI CONTROLLER ───────────────────────────────────────
                    section_heading(ui, "MIDI CONTROLLER (HOT-PLUG ENABLED)");
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Input Port:").color(theme::DIM));
                        let current = state
                            .settings
                            .midi_port
                            .as_deref()
                            .unwrap_or("Auto (APC mini / First Port)");
                        egui::ComboBox::from_id_salt("settings_midi_port")
                            .width(320.0)
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(
                                        state.settings.midi_port.is_none(),
                                        "Auto (APC mini / First Port)",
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
                            "No MIDI controller connected (plug in any USB MIDI device to auto-connect)".to_string(),
                            theme::FAINT,
                        ),
                    };
                    ui.label(egui::RichText::new(midi_txt).font(theme::small()).color(midi_col));

                    ui.separator();

                    // ── 3. RECORDING & SPOUT2 VIRTUAL OUTPUT ─────────────────────
                    section_heading(ui, "MP4 RECORDING & SPOUT2 VIRTUAL OUTPUT");
                    ui.horizontal(|ui| {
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
                    ui.horizontal(|ui| {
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
                        let folder = state
                            .settings
                            .record_dir
                            .clone()
                            .unwrap_or_else(|| default_record_dir().display().to_string());
                        let mut edit_dir = folder;
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut edit_dir)
                                .desired_width(310.0),
                        );
                        if resp.changed() {
                            let trimmed = edit_dir.trim();
                            state.settings.record_dir = if trimmed.is_empty() {
                                None
                            } else {
                                Some(trimmed.to_string())
                            };
                            changed = true;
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

                    // ── 4. GPU ADAPTER PREFERENCE ────────────────────────────────
                    section_heading(ui, "GPU ADAPTER");
                    ui.horizontal(|ui| {
                        for choice in [GpuChoice::Auto, GpuChoice::Discrete, GpuChoice::Integrated]
                        {
                            let sel = state.settings.gpu_choice == choice;
                            if ui.selectable_label(sel, choice.label()).clicked() && !sel {
                                state.settings.gpu_choice = choice;
                                changed = true;
                            }
                        }
                    });
                    if !state.gpu_name.is_empty() {
                        ui.label(
                            egui::RichText::new(format!("Active Vulkan GPU: {}", state.gpu_name))
                                .font(theme::small())
                                .color(theme::DIM),
                        );
                    }

                    ui.separator();

                    // ── 5. ABLETON LIVE TAP PLUGIN (VST3) ────────────────────────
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
                    ui.horizontal(|ui| {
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
                                egui::RichText::new("(build mosh-tap first)")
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

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                close_clicked = true;
                            }
                        });
                    });
                });
        });

    if changed {
        state
            .actions
            .push(UiAction::UpdateSettings(state.settings.clone()));
    }
    state.settings_open = open && !close_clicked;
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
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("quit_confirm_backdrop"),
    ));
    painter.rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(0, 0, 0, 165));

    egui::Window::new("Unsaved Changes")
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .fixed_size(Vec2::new(360.0, 128.0))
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
                    state.quit_confirm_open = false;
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
                    state.quit_confirm_open = false;
                    state.actions.push(UiAction::ConfirmQuitDiscard);
                }
                if ui.button("Cancel").clicked() {
                    state.quit_confirm_open = false;
                }
            });
        });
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
