//! Context tab 2 of the bottom inspector, in the order a layer is set up and then played:
//! which layer and what kind (with its internal resolution scale, `0.35×` to `1.0×`), how it
//! lands on the layers below (blend mode by its full name, with what it does, and opacity), the
//! performance switches (Mute/Solo, Crossfader Bus, Stop), and what it is playing.

use egui::{Align2, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::ControlEvent;

use crate::editor::model::{Command, EditorModel, MAX_LAYERS};
use crate::editor::theme;
use crate::editor::ui::detail::{
    LAYER_BLENDS, LAYER_KINDS, column, heading, toggle_button, value_bar,
};
use crate::editor::ui::widgets;
use crate::editor::ui::{DetailTab, EditorUi, UiAction, midi_learn_overlay};
use crate::monitor::CrossfaderBus;

const LAYER_SCALES: [(f32, &str); 4] = [
    (0.35, "0.35×"),
    (0.5, "0.5×"),
    (0.75, "0.75×"),
    (1.0, "1.0×"),
];

/// The four columns: together with their gaps they fit the panel of a 1280-wide window (1052).
const COL_LAYER: f32 = 256.0;
const COL_BLEND: f32 = 264.0;
const COL_MIX: f32 = 240.0;
const COL_STATUS: f32 = 228.0;

/// What each of [`LAYER_BLENDS`] does, in the same order: the hover text of its button and the
/// line under the grid for the one in force.
const BLEND_ABOUT: [&str; 6] = [
    "Normal: covers the layers below. Respects image alpha and opacity, like a layer in Photoshop.",
    "Replace: just this layer, with no blending. Everything below it is hidden.",
    "Add: adds its light to what is below. Black is transparent, brights glow.",
    "Screen: a softer Add. Brightens what is below without burning out.",
    "Multiply: darkens what is below. White is transparent, black stays black.",
    "Luma key: cuts the black out. Dark pixels become transparent, bright ones cover.",
];

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let project = model.project();
    let layers = &project.session.layers;
    if layers.is_empty() {
        return;
    }
    let idx = state.selected_layer.min(layers.len() - 1);
    let layer = &layers[idx];
    let status = model.status();

    egui::ScrollArea::horizontal()
        .id_salt("detail_layer_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;

                // Column 1: Layer switcher + Kind + Blend
                column(ui, COL_LAYER, height, |ui| {
                    heading(ui, "SELECT LAYER");
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                        for (i, l) in layers.iter().enumerate() {
                            let selected = i == idx;
                            let accent = theme::kind_color(l.kind);
                            let (r, resp) =
                                ui.allocate_exact_size(Vec2::new(40.0, 22.0), Sense::click());
                            ui.painter().rect_filled(
                                r,
                                theme::RADIUS,
                                if selected {
                                    theme::RAISED
                                } else if resp.hovered() {
                                    theme::HOVER
                                } else {
                                    theme::SLOT
                                },
                            );
                            if selected {
                                ui.painter().rect_stroke(
                                    r,
                                    theme::RADIUS,
                                    Stroke::new(1.0, theme::FAINT),
                                    StrokeKind::Inside,
                                );
                            }
                            ui.painter().circle_filled(
                                Pos2::new(r.left() + 8.0, r.center().y),
                                3.0,
                                accent,
                            );
                            ui.painter().text(
                                Pos2::new(r.left() + 16.0, r.center().y),
                                Align2::LEFT_CENTER,
                                format!("L{}", i + 1),
                                theme::small(),
                                if selected { theme::TEXT } else { theme::DIM },
                            );
                            if resp.clicked() {
                                state.selected_layer = i;
                            }
                        }
                        if layers.len() < MAX_LAYERS {
                            let (r, resp) =
                                ui.allocate_exact_size(Vec2::new(26.0, 22.0), Sense::click());
                            ui.painter().rect_filled(
                                r,
                                theme::RADIUS,
                                if resp.hovered() {
                                    theme::HOVER
                                } else {
                                    theme::RAISED
                                },
                            );
                            ui.painter().text(
                                r.center(),
                                Align2::CENTER_CENTER,
                                "+",
                                theme::body(),
                                theme::TEXT,
                            );
                            if resp.on_hover_text("add a new compositing layer").clicked() {
                                out.push(Command::AddLayer);
                            }
                        }
                    });

                    ui.add_space(4.0);
                    heading(ui, "LAYER KIND");
                    let (kind_rect, _) =
                        ui.allocate_exact_size(Vec2::new(COL_LAYER - 8.0, 24.0), Sense::hover());
                    if let Some(i) = widgets::segmented(
                        ui,
                        kind_rect,
                        "layer_tab_kind",
                        &["Visual", "Video", "Adjust", "Mask"],
                        LAYER_KINDS.iter().position(|(k, _)| *k == layer.kind),
                        &[
                            "Procedural shader visualizer",
                            "Video, camera, or text overlay",
                            "Post-processing adjustment layer",
                            "Luminance mask for the layer directly above",
                        ],
                    ) {
                        out.push(Command::SetLayerKind {
                            layer: idx,
                            kind: LAYER_KINDS[i].0,
                        });
                    }

                    ui.add_space(4.0);
                    heading(ui, "RENDER RESOLUTION");
                    let (scale_rect, _) =
                        ui.allocate_exact_size(Vec2::new(COL_LAYER - 8.0, 22.0), Sense::hover());
                    let scale_labels: Vec<&str> = LAYER_SCALES.iter().map(|(_, l)| *l).collect();
                    let active_scale = LAYER_SCALES
                        .iter()
                        .enumerate()
                        .min_by(|a, b| {
                            (a.1.0 - layer.internal_scale)
                                .abs()
                                .total_cmp(&(b.1.0 - layer.internal_scale).abs())
                        })
                        .map(|(i, _)| i);
                    if let Some(i) = widgets::segmented(
                        ui,
                        scale_rect,
                        ("layer_tab_scale", idx),
                        &scale_labels,
                        active_scale,
                        &[
                            "0.35× internal scale — fastest GPU performance for heavy shaders",
                            "0.5× internal scale — balanced default",
                            "0.75× internal scale — sharper detail",
                            "1.0× full stage resolution — crispest for Text & Video overlays",
                        ],
                    ) {
                        out.push(Command::SetLayerScale {
                            layer: idx,
                            scale: LAYER_SCALES[i].0,
                        });
                    }
                });

                // Column 2: how this layer lands on the ones below: blend mode and opacity.
                column(ui, COL_BLEND, height, |ui| {
                    let inner = COL_BLEND - 8.0;
                    heading(ui, "BLEND MODE");
                    let gap = 4.0;
                    let cell = Vec2::new((inner + gap) / 3.0 - gap, 26.0);
                    let (grid, _) = ui
                        .allocate_exact_size(Vec2::new(inner, cell.y * 2.0 + gap), Sense::hover());
                    for (i, (blend, name)) in LAYER_BLENDS.into_iter().enumerate() {
                        let at = Vec2::new((i % 3) as f32, (i / 3) as f32);
                        let rect =
                            Rect::from_min_size(grid.min + at * (cell + Vec2::splat(gap)), cell);
                        let on = layer.blend == blend;
                        if widgets::flat_button(ui, rect, ("layer_tab_blend", idx, i), name, on)
                            .on_hover_text(BLEND_ABOUT[i])
                            .clicked()
                            && !on
                        {
                            out.push(Command::SetLayerBlend { layer: idx, blend });
                        }
                    }
                    // What the mode in force does, in a sentence.
                    let about = LAYER_BLENDS
                        .iter()
                        .position(|(blend, _)| *blend == layer.blend)
                        .map_or("", |i| BLEND_ABOUT[i]);
                    let (note, _) = ui.allocate_exact_size(Vec2::new(inner, 30.0), Sense::hover());
                    let mut job = egui::text::LayoutJob::simple(
                        about.to_string(),
                        theme::tiny(),
                        theme::DIM,
                        inner,
                    );
                    job.wrap.max_rows = 2;
                    job.wrap.overflow_character = Some('\u{2026}');
                    let galley = ui.painter().layout_job(job);
                    ui.painter()
                        .with_clip_rect(note.intersect(ui.clip_rect()))
                        .galley(note.min, galley, theme::DIM);

                    heading(ui, "OPACITY");
                    let (op_rect, _) =
                        ui.allocate_exact_size(Vec2::new(inner, 24.0), Sense::hover());
                    let accent = theme::kind_color(layer.kind);
                    let next_opacity = value_bar(
                        ui,
                        op_rect,
                        ("layer_tab_op", idx),
                        "Opacity",
                        layer.opacity,
                        1.0,
                        accent,
                        "Layer compositing opacity",
                    );
                    if !midi_learn_overlay(
                        ui,
                        op_rect,
                        state,
                        model,
                        ("detail_layer_opacity", idx),
                        ControlEvent::SetOpacity {
                            layer: idx,
                            value: 0.0,
                        },
                        out,
                    ) && let Some(opacity) = next_opacity
                    {
                        out.push(Command::SetLayerOpacity {
                            layer: idx,
                            opacity,
                        });
                    }

                });

                // Column 3: the performance switches: Mute / Solo, Crossfader Bus, Stop.
                column(ui, COL_MIX, height, |ui| {
                    let half = (COL_MIX - 8.0 - 6.0) * 0.5;
                    heading(ui, "PERFORMANCE");
                    let bypassed = state.layer_mix.is_bypassed(idx);
                    let soloed = state.layer_mix.is_soloed(idx);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (b_rect, _) =
                            ui.allocate_exact_size(Vec2::new(half, 24.0), Sense::hover());
                        let mute_clicked = toggle_button(
                            ui,
                            b_rect,
                            ("layer_tab_bypass", idx),
                            if bypassed { "Muted (ON)" } else { "Mute" },
                            bypassed,
                            theme::AMBER,
                            theme::ON_ACCENT,
                            "Mute this layer immediately in the compositor without stopping playback",
                        );
                        if !midi_learn_overlay(
                            ui,
                            b_rect,
                            state,
                            model,
                            ("detail_layer_bypass", idx),
                            ControlEvent::ToggleBypass(idx),
                            out,
                        ) && mute_clicked
                        {
                            state.layer_mix.toggle_bypass(idx);
                            state.actions.push(UiAction::SetLayerMix(state.layer_mix));
                        }
                        let (s_rect, _) =
                            ui.allocate_exact_size(Vec2::new(half, 24.0), Sense::hover());
                        let solo_clicked = toggle_button(
                            ui,
                            s_rect,
                            ("layer_tab_solo", idx),
                            if soloed { "Soloed (ON)" } else { "Solo" },
                            soloed,
                            theme::ACCENT,
                            theme::ON_ACCENT,
                            "Isolate this layer on the stage output",
                        );
                        if !midi_learn_overlay(
                            ui,
                            s_rect,
                            state,
                            model,
                            ("detail_layer_solo", idx),
                            ControlEvent::ToggleSolo(idx),
                            out,
                        ) && solo_clicked
                        {
                            state.layer_mix.toggle_solo(idx);
                            state.actions.push(UiAction::SetLayerMix(state.layer_mix));
                        }
                    });

                    ui.add_space(4.0);
                    heading(ui, "CROSSFADER BUS");
                    let (bus_rect, _) =
                        ui.allocate_exact_size(Vec2::new(COL_MIX - 8.0, 22.0), Sense::hover());
                    let buses = [CrossfaderBus::Thru, CrossfaderBus::A, CrossfaderBus::B];
                    if let Some(i) = widgets::segmented(
                        ui,
                        bus_rect,
                        ("layer_tab_bus", idx),
                        &["Thru (All)", "Bus A", "Bus B"],
                        buses.iter().position(|b| *b == state.layer_mix.bus_of(idx)),
                        &[
                            "unaffected by the A/B crossfader",
                            "assigned to deck A (full at left)",
                            "assigned to deck B (full at right)",
                        ],
                    ) {
                        state.layer_mix.set_bus(idx, buses[i]);
                        state.actions.push(UiAction::SetLayerMix(state.layer_mix));
                    }

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (stop_rect, _) =
                            ui.allocate_exact_size(Vec2::new(half, 24.0), Sense::hover());
                        if widgets::flat_button(
                            ui,
                            stop_rect,
                            ("layer_tab_stop", idx),
                            "Stop Layer",
                            false,
                        )
                        .on_hover_text("stop clip playback on this layer at launch quantize")
                        .clicked()
                        {
                            out.push(Command::StopLayer(idx));
                        }
                        if layers.len() > 1 {
                            let (rm_rect, _) =
                                ui.allocate_exact_size(Vec2::new(half, 24.0), Sense::hover());
                            if toggle_button(
                                ui,
                                rm_rect,
                                ("layer_tab_remove", idx),
                                "Delete Layer…",
                                true,
                                theme::RAISED,
                                theme::DANGER,
                                "Delete this layer from the project (asks for confirmation)",
                            ) {
                                state.confirm_delete_layer = Some(idx);
                            }
                        }
                    });
                });

                // Column 4: Live Layer Status
                column(ui, COL_STATUS, height, |ui| {
                    heading(ui, "LIVE LAYER STATUS");
                    let playing = status.playing.get(idx).copied().flatten();
                    let queued_scene = status.queued.get(idx).copied().flatten();
                    let playing_name = playing
                        .and_then(|id| model.clip(id))
                        .map_or("— (stopped)", |c| c.name.as_str());
                    let queued_name = queued_scene
                        .and_then(|scene| project.session.scenes.get(usize::from(scene)))
                        .and_then(|row| row.cells.get(idx).copied().flatten())
                        .and_then(|id| model.clip(id))
                        .map_or("—", |c| c.name.as_str());

                    let (card, _) = ui.allocate_exact_size(Vec2::new(COL_STATUS - 8.0, 74.0), Sense::hover());
                    ui.painter().rect_filled(card, 4.0, theme::SLOT);
                    let row_rect = |top: f32, bottom: f32| {
                        Rect::from_min_max(
                            Pos2::new(card.left() + 10.0, card.top() + top),
                            Pos2::new(card.right() - 10.0, card.top() + bottom),
                        )
                    };
                    widgets::clipped_text(
                        ui.painter(),
                        row_rect(6.0, 26.0),
                        Align2::LEFT_CENTER,
                        &format!("Playing: {playing_name}"),
                        theme::body(),
                        theme::TEXT,
                    );
                    widgets::clipped_text(
                        ui.painter(),
                        row_rect(28.0, 46.0),
                        Align2::LEFT_CENTER,
                        &format!("Queued:  {queued_name}"),
                        theme::small(),
                        theme::DIM,
                    );
                    let mix_note = if state.layer_mix.is_bypassed(idx) {
                        "Muted"
                    } else if state.layer_mix.has_solo() && !state.layer_mix.is_soloed(idx) {
                        "Dimmed (another layer is soloed)"
                    } else if state.layer_mix.is_soloed(idx) {
                        "Solo active"
                    } else {
                        "Active in program mix"
                    };
                    widgets::clipped_text(
                        ui.painter(),
                        row_rect(48.0, 68.0),
                        Align2::LEFT_CENTER,
                        mix_note,
                        theme::small(),
                        if playing.is_some() { theme::ACCENT } else { theme::FAINT },
                    );

                    if let Some(clip_id) = playing {
                        ui.add_space(4.0);
                        let (btn, _) =
                            ui.allocate_exact_size(Vec2::new(150.0, 24.0), Sense::hover());
                        if widgets::flat_button(
                            ui,
                            btn,
                            "inspect_playing_clip",
                            "Inspect Playing Clip",
                            false,
                        )
                        .clicked()
                        {
                            out.push(Command::SelectClip(Some(clip_id)));
                            state.detail_tab = DetailTab::Clip;
                        }
                    }
                });
            });
        });
}
