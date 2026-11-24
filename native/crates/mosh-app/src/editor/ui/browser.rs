//! The browser on the left: everything a show is built from, and the show's file.
//!
//! * **Visualizers**, grouped as `mosh_visuals::catalog` groups them (the web scenes, the layer
//!   visualizers, the style packs), so a scene another worker adds appears here with no change.
//!   Each group is a heading with its count that folds on a click: with eight groups and some
//!   forty scenes the list is three screens long, and a pack that is not in tonight's show can
//!   be put away. A filter opens every group that has a match.
//!   Drag one onto a session slot or an arrangement lane to make a clip; double-click to use it
//!   for the selected clip.
//! * **Presets**: saved looks. Drag one to make a clip of it; double-click to put it on the
//!   selected clip.
//! * **Show**: the project file (new, open, save, the recent list) and the Live-set import.

use egui::{Align2, Pos2, Rect, Sense, StrokeKind, Vec2};
use mosh_core::EffectKind;

use crate::editor::model::{ClipSource, Command, EditorModel, catalog, new_clip};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, clipped_text};
use crate::editor::ui::{BrowserTab, DragPayload, EditorUi, thumb_params};

pub const WIDTH: f32 = 212.0;
const ROW: f32 = 24.0;
/// Thumbnail slots of browser rows live far above any clip id.
const SLOT_BASE: u64 = 1 << 40;

const FX_CATALOG: [(EffectKind, &str, &str); 9] = [
    (EffectKind::Mosh, "Mosh", "P-frame datamosh + bloom"),
    (EffectKind::Echo, "Echo", "Temporal feedback trail"),
    (EffectKind::Mirror, "Mirror", "Kaleidoscopic symmetry"),
    (EffectKind::Fold, "Fold", "Recursive UV folding"),
    (EffectKind::Streak, "Streak", "Directional pixel smear"),
    (EffectKind::Crush, "Crush", "Bit-depth & posterize"),
    (EffectKind::Zoom, "Zoom", "Radial tunnel feedback"),
    (EffectKind::Spin, "Spin", "Angular vortex rotation"),
    (EffectKind::Negative, "Negative", "Chromatic invert & flash"),
];

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    ui.spacing_mut().item_spacing.y = 4.0;
    let tabs = [
        BrowserTab::Visuals,
        BrowserTab::Fx,
        BrowserTab::Presets,
        BrowserTab::Show,
    ];
    let (tab_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    if let Some(index) = widgets::segmented(
        ui,
        tab_rect,
        "browser_tabs",
        &["Visuals", "FX", "Presets", "Show"],
        tabs.iter().position(|t| *t == state.browser_tab),
        &[
            "Visualizers and shader packs (drag to slot or lane)",
            "Post-processing FX devices (click to add to selected clip)",
            "Saved clip look presets",
            "Project file, recent shows, and Ableton Live (.als) import",
        ],
    ) {
        state.browser_tab = tabs[index];
    }

    if state.browser_tab != BrowserTab::Show {
        let hint_text = match state.browser_tab {
            BrowserTab::Visuals => "filter visualizers & packs",
            BrowserTab::Fx => "filter FX devices",
            BrowserTab::Presets => "filter presets",
            BrowserTab::Show => "",
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let clear_w = if state.filter.is_empty() { 0.0 } else { 22.0 };
            let edit_w = (ui.available_width() - clear_w).max(60.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.filter)
                    .hint_text(hint_text)
                    .desired_width(edit_w),
            );
            if !state.filter.is_empty()
                && ui
                    .add_sized(Vec2::new(19.0, 20.0), egui::Button::new("×"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Clear search filter")
                    .clicked()
            {
                state.filter.clear();
            }
        });
    }
    ui.spacing_mut().item_spacing.y = 2.0;
    let filter = state.filter.trim().to_lowercase();
    let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);

    egui::ScrollArea::vertical()
        .id_salt("browser_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| match state.browser_tab {
            BrowserTab::Visuals => draw_visuals(ui, state, model, &filter, &matches, out),
            BrowserTab::Fx => draw_fx(ui, model, &matches, out),
            BrowserTab::Presets => draw_presets(ui, state, model, &matches, out),
            BrowserTab::Show => show_file(ui, state, model, out),
        });
}

fn draw_visuals(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    filter: &str,
    matches: &impl Fn(&str) -> bool,
    out: &mut Vec<Command>,
) {
    if !state.custom_shaders.is_empty() {
        let matching_custom: Vec<String> = state
            .custom_shaders
            .iter()
            .filter(|name| matches(name) || matches("custom"))
            .cloned()
            .collect();
        if !matching_custom.is_empty() {
            let group = "Custom WGSL";
            let folded = filter.is_empty() && state.folded.iter().any(|n| n == group);
            if group_heading(ui, group, matching_custom.len(), !folded) {
                if folded {
                    state.folded.retain(|n| n != group);
                } else if filter.is_empty() {
                    state.folded.push(group.to_string());
                }
            }
            if !folded {
                for name in &matching_custom {
                    let vis_id = format!("custom:{name}");
                    let used = model
                        .selected_clip()
                        .is_some_and(|clip| clip.visualizer == vis_id);
                    let response = row(ui, &vis_id, name, Some("WGSL"), None, used);
                    if response.drag_started() {
                        response.dnd_set_drag_payload(DragPayload::Source(
                            ClipSource::Visualizer(vis_id.clone()),
                            name.clone(),
                        ));
                    }
                    if response.double_clicked()
                        && let Some(clip) = model.selected()
                    {
                        out.push(Command::SetVisualizer {
                            clip,
                            visualizer: vis_id,
                        });
                    }
                    response.on_hover_text(
                        "custom WGSL shader (hot-reloads automatically on save)\ndrag to a slot or double-click to assign",
                    );
                }
            }
        }
    }

    let mut group = "";
    for (index, entry) in catalog().iter().enumerate() {
        if !matches(entry.name) && !matches(entry.group) {
            continue;
        }
        if entry.group != group {
            group = entry.group;
            let count = catalog()
                .iter()
                .filter(|other| other.group == group)
                .filter(|other| matches(other.name) || matches(other.group))
                .count();
            let folded = filter.is_empty() && state.folded.iter().any(|name| name == group);
            if group_heading(ui, group, count, !folded) {
                if folded {
                    state.folded.retain(|name| name != group);
                } else if filter.is_empty() {
                    state.folded.push(group.to_string());
                }
            }
        }
        if filter.is_empty() && state.folded.iter().any(|name| name == group) {
            continue;
        }
        let sample = new_clip(0, entry.id);
        let texture = state.thumbs.get(
            ui.ctx(),
            SLOT_BASE + index as u64,
            entry.id,
            &thumb_params(&sample),
        );
        let used = model
            .selected_clip()
            .is_some_and(|clip| clip.visualizer == entry.id);
        let response = row(ui, entry.id, entry.name, None, texture, used);
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Source(
                ClipSource::Visualizer(entry.id.to_string()),
                entry.name.to_string(),
            ));
        }
        if response.double_clicked()
            && let Some(clip) = model.selected()
        {
            out.push(Command::SetVisualizer {
                clip,
                visualizer: entry.id.to_string(),
            });
        }
        response.on_hover_text(
            "drag to a slot or a lane to make a clip\ndouble-click: use it for the selected clip",
        );
    }
}

fn draw_fx(
    ui: &mut egui::Ui,
    model: &EditorModel,
    matches: &impl Fn(&str) -> bool,
    out: &mut Vec<Command>,
) {
    let selected = model.selected_clip();
    if selected.is_none() {
        hint(ui, "Drag any FX card onto a Session slot, or select a clip first.");
        ui.add_space(4.0);
    } else {
        hint(ui, "Click to toggle on selected clip · Drag onto any Session slot:");
        ui.add_space(4.0);
    }
    for (kind, name, desc) in FX_CATALOG {
        if !matches(name) && !matches(desc) {
            continue;
        }
        let active_idx = selected.and_then(|clip| clip.effects.iter().position(|s| s.kind == kind));
        let active = active_idx.is_some();
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 34.0),
            Sense::click_and_drag(),
        );
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Effect(kind));
        }
        let painter = ui.painter();
        let fill = if active {
            theme::PURPLE_DIM
        } else if response.hovered() {
            theme::HOVER
        } else {
            theme::RAISED
        };
        painter.rect_filled(rect, theme::RADIUS, fill);
        let accent = if kind == EffectKind::Mosh {
            theme::AMBER
        } else {
            theme::PURPLE
        };
        painter.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())),
            theme::RADIUS,
            if active { accent } else { theme::alpha(accent, 0.45) },
        );
        let text_area = Rect::from_min_max(
            Pos2::new(rect.left() + 10.0, rect.top() + 3.0),
            Pos2::new(rect.right() - 26.0, rect.bottom() - 3.0),
        );
        clipped_text(
            painter,
            text_area,
            Align2::LEFT_TOP,
            name,
            theme::strong(),
            theme::TEXT,
        );
        clipped_text(
            painter,
            text_area,
            Align2::LEFT_BOTTOM,
            desc,
            theme::small(),
            theme::DIM,
        );
        painter.text(
            Pos2::new(rect.right() - 12.0, rect.center().y),
            Align2::CENTER_CENTER,
            if active { "ON" } else { "+" },
            theme::small(),
            if active { theme::ACCENT } else { theme::FAINT },
        );
        if response
            .on_hover_text(if active {
                "click to remove this FX from the selected clip"
            } else {
                "click to add this FX to the selected clip"
            })
            .clicked()
            && let Some(clip) = selected
        {
            match active_idx {
                Some(index) => out.push(Command::RemoveEffect {
                    clip: clip.id,
                    index,
                }),
                None => out.push(Command::AddEffect {
                    clip: clip.id,
                    kind,
                }),
            }
        }
    }
}

fn draw_presets(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    matches: &impl Fn(&str) -> bool,
    out: &mut Vec<Command>,
) {
    let presets = &model.project().presets;
    if presets.is_empty() {
        hint(ui, "Save a clip's look as a preset in the bottom inspector.");
    }
    for (index, preset) in presets.iter().enumerate() {
        if !matches(&preset.name) {
            continue;
        }
        let name = catalog()
            .iter()
            .find(|entry| entry.id == preset.visualizer)
            .map_or(preset.visualizer.as_str(), |entry| entry.name);
        let texture = state.thumbs.get(
            ui.ctx(),
            SLOT_BASE * 2 + index as u64,
            &preset.visualizer,
            &preset.params,
        );
        let response = row(
            ui,
            &preset.visualizer,
            &preset.name,
            Some(name),
            texture,
            false,
        );
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Source(
                ClipSource::Preset(index),
                preset.name.clone(),
            ));
        }
        if response.double_clicked() {
            out.push(Command::ApplyPreset { index });
        }
        response.context_menu(|ui| {
            if ui.button("Use for the selected clip").clicked() {
                out.push(Command::ApplyPreset { index });
                ui.close();
            }
            if ui.button("Delete preset").clicked() {
                out.push(Command::DeletePreset { index });
                ui.close();
            }
        });
    }
}

/// A group's heading inside the visualizer list: its name, how many it holds, and a marker
/// that says whether it is folded. Returns whether it was clicked.
fn group_heading(ui: &mut egui::Ui, name: &str, count: usize, open: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, theme::RADIUS, theme::RAISED);
    }
    let c = Pos2::new(rect.left() + 7.0, rect.center().y + 1.0);
    let points = if open {
        vec![c + Vec2::new(-3.5, -2.0), c + Vec2::new(3.5, -2.0), c + Vec2::new(0.0, 2.5)]
    } else {
        vec![c + Vec2::new(-2.0, -3.5), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.0, 3.5)]
    };
    painter.add(egui::Shape::convex_polygon(
        points,
        theme::FAINT,
        egui::Stroke::NONE,
    ));
    let text = Rect::from_min_max(
        Pos2::new(rect.left() + 16.0, rect.top()),
        Pos2::new(rect.right() - 4.0, rect.bottom()),
    );
    clipped_text(
        painter,
        text,
        Align2::LEFT_CENTER,
        name,
        theme::small(),
        if response.hovered() { theme::TEXT } else { theme::DIM },
    );
    clipped_text(
        painter,
        text,
        Align2::RIGHT_CENTER,
        &count.to_string(),
        theme::small(),
        theme::FAINT,
    );
    response
        .on_hover_text(if open {
            "click to fold this group away"
        } else {
            "click to show this group"
        })
        .clicked()
}

/// One draggable row: a swatch or thumbnail, a name, an optional second word.
fn row(
    ui: &mut egui::Ui,
    visualizer: &str,
    name: &str,
    detail: Option<&str>,
    texture: Option<egui::TextureId>,
    marked: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::Grab);
    let painter = ui.painter();
    if response.hovered() || response.dragged() {
        painter.rect_filled(rect, theme::RADIUS, theme::HOVER);
    }
    let swatch = Rect::from_min_size(
        Pos2::new(rect.left() + 2.0, rect.top() + 3.0),
        Vec2::new(32.0, ROW - 6.0),
    );
    painter.rect_filled(swatch, 2.0, theme::clip_color(visualizer));
    if let Some(texture) = texture {
        painter.image(
            texture,
            swatch,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
    let text = Rect::from_min_max(
        Pos2::new(swatch.right() + 8.0, rect.top()),
        Pos2::new(rect.right() - 4.0, rect.bottom()),
    );
    clipped_text(
        painter,
        text,
        Align2::LEFT_CENTER,
        name,
        theme::body(),
        if marked { theme::ACCENT } else { theme::TEXT },
    );
    if let Some(detail) = detail {
        clipped_text(
            painter,
            text,
            Align2::RIGHT_CENTER,
            detail,
            theme::small(),
            theme::FAINT,
        );
    }
    response
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(
        egui::RichText::new(text).font(theme::small()).color(theme::FAINT),
    ));
}

/// New / open / save, the recent list and the Live-set import.
fn show_file(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let current = model.path().unwrap_or("not saved yet");
    hint(
        ui,
        &format!(
            "{current}{}",
            if model.modified() { "  (edited)" } else { "" }
        ),
    );
    ui.add(
        egui::TextEdit::singleline(&mut state.project_path)
            .hint_text("path to a show (.ron)")
            .desired_width(f32::INFINITY),
    );
    let path = state.project_path.trim().to_string();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP;
        if ui
            .add_enabled(!path.is_empty(), egui::Button::new("Open"))
            .on_hover_text("open the show at this path")
            .clicked()
        {
            out.push(Command::OpenProject { path: path.clone() });
        }
        if ui
            .add_enabled(!path.is_empty(), egui::Button::new("Save"))
            .on_hover_text("save the show to this path (Ctrl+S saves to its own file)")
            .clicked()
        {
            out.push(Command::SaveProject { path: path.clone() });
        }
        if ui
            .button("New")
            .on_hover_text("an empty show: one layer, one scene")
            .clicked()
        {
            out.push(Command::NewProject);
        }
    });

    if !state.recent.is_empty() {
        ui.add_space(theme::GAP);
        hint(ui, "recent");
        let mut open = None;
        for path in &state.recent {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, theme::RADIUS, theme::HOVER);
            }
            clipped_text(
                ui.painter(),
                rect.shrink2(Vec2::new(4.0, 0.0)),
                Align2::LEFT_CENTER,
                name,
                theme::body(),
                theme::TEXT,
            );
            if response.on_hover_text(path.as_str()).clicked() {
                open = Some(path.clone());
            }
        }
        if let Some(path) = open {
            state.project_path = path.clone();
            out.push(Command::OpenProject { path });
        }
    }

    ui.add_space(theme::GAP * 2.0);
    hint(ui, "song markers and time signatures from a Live set");
    ui.add(
        egui::TextEdit::singleline(&mut state.als_path)
            .hint_text("path to a Live set (.als)")
            .desired_width(f32::INFINITY),
    );
    let als = state.als_path.trim().to_string();
    if ui
        .add_enabled(!als.is_empty(), egui::Button::new("Import markers"))
        .on_hover_text("replaces the song markers and the signature map with the Live set's")
        .clicked()
    {
        out.push(Command::ImportAls { path: als });
    }

    ui.add_space(theme::GAP * 3.0);
    let drop_w = ui.available_width();
    let (drop_rect, _) = ui.allocate_exact_size(Vec2::new(drop_w, 46.0), Sense::hover());
    ui.painter().rect_filled(drop_rect, theme::RADIUS, theme::SLOT);
    ui.painter()
        .rect_stroke(drop_rect, theme::RADIUS, theme::line(), StrokeKind::Inside);
    ui.painter().text(
        Pos2::new(drop_rect.center().x, drop_rect.top() + 15.0),
        Align2::CENTER_CENTER,
        "Drag & drop files anywhere",
        theme::small(),
        theme::TEXT,
    );
    ui.painter().text(
        Pos2::new(drop_rect.center().x, drop_rect.top() + 31.0),
        Align2::CENTER_CENTER,
        ".mp4 / .mov · .wgsl · .als · .ron",
        egui::FontId::proportional(10.0),
        theme::FAINT,
    );

    ui.add_space(theme::GAP * 2.0);
    if ui
        .button("Reset panel sizes")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Restore Browser, Detail, and Output Monitor to default dimensions")
        .clicked()
    {
        state.saved_panels = None;
        state.preview_expanded = false;
        ui.ctx().memory_mut(|m| m.data.clear());
    }
}
