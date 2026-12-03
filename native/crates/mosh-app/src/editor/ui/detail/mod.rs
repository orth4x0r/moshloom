//! The bottom inspector: context-tabbed across `Clip`, `Layer`, and `Master`.
//!
//! ```text
//! [ Clip | Layer 1 | Master ]                               level [1][2][3][4]  beat pulse ====
//! +-------------------+-----------------------------+--------------------+--------------------+
//! | CLIP              | PARAMETERS (range brackets) | DEVICE CHAIN (FX)  | TRANSITION / FOLLOW|
//! | picture, name     | speed    [==|===]  lo  hi   | + chips            | kind, beats        |
//! | visualizer, seed  | density  [====|=]  lo  hi   | [Mosh        x]    | follow, after,     |
//! | source, preset    | ...                         |  Amount / Bloom    | react to events    |
//! +-------------------+-----------------------------+--------------------+--------------------+
//! ```
//!
//! A parameter is a position inside a range `(lo, hi)` that depends on the intensity level:
//! the level tabs in the header choose which level's ranges and pulse depth are shown, and
//! follow the live level until one is clicked.

mod layer;
mod master;

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::{
    AudioModSource, BlendMode, Clip, ControlEvent, EffectKind, FollowAction, LayerKind,
    TransitionKind,
};

use crate::editor::model::{
    Command, EditorModel, MediaKind, catalog, catalog_entry, param_labels,
};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, caption, clipped_text};
use crate::editor::ui::{
    DetailTab, EditorUi, UiAction, clip_slot, midi_learn_overlay, thumb_params,
};


pub const HEIGHT: f32 = 268.0;
const CLIP_COLUMN: f32 = 204.0;
const EFFECT_COLUMN: f32 = 236.0;
const LAST_COLUMN: f32 = 204.0;
/// The parameters column never gets narrower than this; the panel scrolls sideways instead.
const PARAMS_MIN: f32 = 372.0;
/// The gap between columns.
const GAP: f32 = 12.0;
/// Height of the top context strip (`Clip | Layer | Master` + intensity level controls).
const STRIP_H: f32 = 22.0;

/// Which half of a clip the detail panel shows beside the clip column when the panel is too
/// narrow for all of it at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DetailPage {
    /// The eight parameters and their ranges.
    #[default]
    Parameters,
    /// Effects, transition and follow action.
    Effects,
}

/// How the detail panel divides a given width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DetailPlan {
    /// The panel is too narrow for its four columns: the clip column gets a switch, and the
    /// rest shows one page at a time. Nothing is cut off and nothing needs a sideways scroll.
    pub paged: bool,
    pub clip: f32,
    pub params: f32,
    pub effects: f32,
    pub last: f32,
}

impl DetailPlan {
    /// The width the columns that are shown together add up to, gaps included.
    pub fn used(&self, page: DetailPage) -> f32 {
        if !self.paged {
            return self.clip + self.params + self.effects + self.last + GAP * 3.0;
        }
        match page {
            DetailPage::Parameters => self.clip + GAP + self.params,
            DetailPage::Effects => self.clip + GAP + self.effects + GAP + self.last,
        }
    }
}

/// Divide `width` between the detail panel's columns.
///
/// Wide enough for all four (1052 points): clip, parameters (which take the spare room),
/// effects, transition. Narrower (the control window beside the stage on a laptop is 605): the
/// clip column and one page, with every column a little slimmer.
pub fn detail_plan(width: f32) -> DetailPlan {
    let all = CLIP_COLUMN + PARAMS_MIN + EFFECT_COLUMN + LAST_COLUMN + GAP * 3.0;
    if width >= all {
        return DetailPlan {
            paged: false,
            clip: CLIP_COLUMN,
            params: PARAMS_MIN + (width - all),
            effects: EFFECT_COLUMN,
            last: LAST_COLUMN,
        };
    }
    let clip = 180.0;
    let right = (width - clip - GAP).max(PARAMS_MIN);
    let last = 190.0;
    DetailPlan {
        paged: true,
        clip,
        params: right,
        effects: (right - GAP - last).max(176.0),
        last,
    }
}

pub(super) const TRANSITIONS: [(TransitionKind, &str); 5] = [
    (TransitionKind::Cut, "Cut"),
    (TransitionKind::Crossfade, "Fade"),
    (TransitionKind::Datamosh, "Mosh"),
    (TransitionKind::Melt, "Melt"),
    (TransitionKind::Strobe, "Strobe"),
];

const FOLLOWS: [(FollowAction, &str, &str); 4] = [
    (FollowAction::None, "Stay", "keep playing until something else is launched"),
    (FollowAction::Next, "Next", "go to the next clip in this layer's column"),
    (FollowAction::Random, "Random", "go to a random clip in this layer's column"),
    (
        FollowAction::RandomProcedural,
        "New look",
        "stay on this clip and draw a new look inside its ranges",
    ),
];

pub(super) const LAYER_KINDS: [(LayerKind, &str); 4] = [
    (LayerKind::Visualizer, "Visualizer"),
    (LayerKind::Overlay, "Video"),
    (LayerKind::Adjustment, "Adjustment"),
    (LayerKind::Mask, "Mask"),
];

pub(super) const LAYER_BLENDS: [(BlendMode, &str); 5] = [
    (BlendMode::Normal, "Normal"),
    (BlendMode::Add, "Add"),
    (BlendMode::Screen, "Screen"),
    (BlendMode::Multiply, "Multiply"),
    (BlendMode::LumaKey, "Luma key"),
];

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let layer_count = model.project().session.layers.len().max(1);
    if state.selected_layer >= layer_count {
        state.selected_layer = layer_count - 1;
    }

    // Top context strip: [Clip | Layer N | Master] on the left, level/pulse controls on the right.
    let clip = model.selected_clip();
    context_strip(ui, state, model, clip, out);
    ui.add_space(4.0);

    match state.detail_tab {
        DetailTab::Clip => draw_clip_tab(ui, state, model, clip, out),
        DetailTab::Layer => layer::draw(ui, state, model, out),
        DetailTab::Master => master::draw(ui, state, model, out),
    }
}

/// Compact 22px header strip above the inspector body.
fn context_strip(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    clip: Option<&Clip>,
    out: &mut Vec<Command>,
) {
    let width = ui.available_width();
    let (strip_rect, _) = ui.allocate_exact_size(Vec2::new(width, STRIP_H), Sense::hover());

    // Subtle divider along the bottom of the strip.
    ui.painter().hline(
        strip_rect.x_range(),
        strip_rect.bottom() + 2.0,
        theme::line(),
    );

    // Left: context tabs.
    let compact = width < 640.0;
    let layer_label = format!("Layer {}", state.selected_layer + 1);
    let tabs_w = (if compact { 184.0_f32 } else { 216.0 }).min(width);
    let tabs_rect = Rect::from_min_size(strip_rect.min, Vec2::new(tabs_w, STRIP_H));
    let tabs = [DetailTab::Clip, DetailTab::Layer, DetailTab::Master];
    if let Some(index) = widgets::segmented(
        ui,
        tabs_rect,
        "detail_context_tab",
        &["Clip", layer_label.as_str(), "Master"],
        tabs.iter().position(|t| *t == state.detail_tab),
        &[
            "Edit the selected clip, its parameters, device chain, and transition",
            "Edit layer kind, blend mode, opacity, mute, and solo",
            "Master output opacity, blackout, freeze, datamosh switch, and stage display routing",
        ],
    ) {
        state.detail_tab = tabs[index];
    }

    // Middle/Right: Ranges & Modulation visibility toggle + level/pulse controls.
    let gap = if compact { 8.0 } else { 10.0 };
    let reactive_w = if compact { 124.0 } else { 136.0 };
    let spare = width - tabs_w - gap;
    if state.detail_tab == DetailTab::Clip
        && let Some(clip) = clip
        && spare >= reactive_w
    {
        let reactive_rect = Rect::from_min_size(
            Pos2::new(tabs_rect.right() + gap, strip_rect.top()),
            Vec2::new(reactive_w, STRIP_H),
        );
        if toggle_button(
            ui,
            reactive_rect,
            "detail_reactive_toggle",
            if state.show_reactive_ranges {
                "Ranges & Mod: On"
            } else {
                "Ranges & Mod: Off"
            },
            state.show_reactive_ranges,
            theme::PURPLE_DIM,
            theme::TEXT,
            "Show or hide per-intensity [Min..Max] ranges, beat Pulse depth, and per-parameter FFT audio modulation (active even when hidden)",
        ) {
            state.show_reactive_ranges = !state.show_reactive_ranges;
        }

        let right_spare = strip_rect.right() - reactive_rect.right() - gap;
        if state.show_reactive_ranges && right_spare >= 192.0 {
            let live = model.status().level.clamp(1, 4);
            let level = state.level_tab.unwrap_or(live).clamp(1, 4);
            let slot = usize::from(level - 1);

            let tight = right_spare < 252.0;
            let pulse_w = if tight { 94.0 } else { 112.0 };
            let pulse_rect = Rect::from_min_size(
                Pos2::new(strip_rect.right() - pulse_w, strip_rect.top()),
                Vec2::new(pulse_w, STRIP_H),
            );
            if let Some(depth) = value_bar(
                ui,
                pulse_rect,
                "header_pulse",
                "Pulse",
                clip.pulse_depth[slot],
                0.25,
                theme::ACCENT_DIM,
                theme::ACCENT,
                "how hard the beat pushes parameters at this intensity level",
            ) {
                out.push(Command::SetPulseDepth {
                    clip: clip.id,
                    level,
                    depth,
                });
            }

            let level_w = if tight { 88.0 } else { 104.0 };
            let lvl_gap = if tight { 6.0 } else { 10.0 };
            let mode_w = if right_spare >= 330.0 { 66.0 } else { 0.0 };
            let level_right = pulse_rect.left() - lvl_gap - mode_w;
            let level_rect = Rect::from_min_size(
                Pos2::new(level_right - level_w, strip_rect.top()),
                Vec2::new(level_w, STRIP_H),
            );
            if let Some(index) = widgets::segmented(
                ui,
                level_rect,
                "level_tab",
                &["1", "2", "3", "4"],
                Some(slot),
                &[
                    "ranges at intensity level 1 (quiet)",
                    "intensity level 2",
                    "intensity level 3",
                    "intensity level 4 (the drop)",
                ],
            ) {
                let picked = index as u8 + 1;
                state.level_tab = if state.level_tab == Some(picked) {
                    None
                } else {
                    Some(picked)
                };
            }
            // Live level dot under its tab.
            let dot = Pos2::new(
                level_rect.left() + (level_w / 4.0) * (f32::from(live) - 0.5),
                level_rect.bottom() - 1.5,
            );
            ui.painter().circle_filled(dot, 2.0, theme::ACCENT);

            if mode_w > 0.0 {
                let mode_rect = Rect::from_min_size(
                    Pos2::new(level_rect.right() + 6.0, strip_rect.top()),
                    Vec2::new(mode_w - 6.0, STRIP_H),
                );
                clipped_text(
                    ui.painter(),
                    mode_rect,
                    Align2::LEFT_CENTER,
                    if state.level_tab.is_some() {
                        "pinned"
                    } else {
                        "live lvl"
                    },
                    theme::small(),
                    theme::DIM,
                );
            }

            if right_spare >= 400.0 {
                let lbl_rect = Rect::from_min_size(
                    Pos2::new(level_rect.left() - 78.0, strip_rect.top()),
                    Vec2::new(72.0, STRIP_H),
                );
                ui.painter().text(
                    lbl_rect.right_center(),
                    Align2::RIGHT_CENTER,
                    "INTENSITY",
                    theme::small(),
                    theme::DIM,
                );
            } else if level_rect.left() - (reactive_rect.right() + 6.0) >= 28.0 {
                let lbl_rect = Rect::from_min_max(
                    Pos2::new(reactive_rect.right() + 6.0, strip_rect.top()),
                    Pos2::new(level_rect.left() - 6.0, strip_rect.bottom()),
                );
                clipped_text(
                    ui.painter(),
                    lbl_rect,
                    Align2::RIGHT_CENTER,
                    "LVL",
                    theme::small(),
                    theme::DIM,
                );
            }
        }
    } else if state.detail_tab == DetailTab::Clip
        && let Some(clip) = clip
    {
        // Narrow fallback: just show the selected clip's visualizer badge on the right.
        let badge = Rect::from_min_max(
            Pos2::new(tabs_rect.right() + 8.0, strip_rect.top()),
            strip_rect.max,
        );
        clipped_text(
            ui.painter(),
            badge,
            Align2::RIGHT_CENTER,
            &clip.name,
            theme::small(),
            theme::DIM,
        );
    }
}

fn draw_clip_tab(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    clip: Option<&Clip>,
    out: &mut Vec<Command>,
) {
    let Some(clip) = clip else {
        let rect = ui.available_rect_before_wrap();
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            "No clip selected. Click a block or a slot to edit it here, or drag a visualizer from the browser.",
            theme::body(),
            theme::DIM,
        );
        return;
    };

    egui::ScrollArea::horizontal()
        .id_salt("detail_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let strip_w = ui.available_width();
            let compact = strip_w < 640.0;
            let strip_has_ranges = strip_w >= if compact { 516.0 } else { 564.0 };
            let height = ui.available_height();
            let plan = detail_plan(strip_w);
            let page = state.detail_page;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                column(ui, plan.clip, height, |ui| {
                    clip_column(ui, state, clip, plan, out);
                });
                if !plan.paged || page == DetailPage::Parameters {
                    column(ui, plan.params, height, |ui| {
                        params_column(ui, state, model, clip, !strip_has_ranges, out);
                    });
                }
                if !plan.paged || page == DetailPage::Effects {
                    column(ui, plan.effects, height, |ui| {
                        effects_column(ui, clip, plan.effects, out);
                    });
                    column(ui, plan.last, height, |ui| {
                        last_column(ui, model, clip, plan.last, out);
                    });
                }
            });
        });
}

/// One fixed-width column of the panel.
pub(super) fn column(ui: &mut egui::Ui, width: f32, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            ui.set_min_height(height);
            ui.spacing_mut().item_spacing.y = 4.0;
            add(ui);
        },
    );
}

pub(super) fn heading(ui: &mut egui::Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 13.0), Sense::hover());
    caption(ui.painter(), rect.min, text);
}

/// Picture, name, visualizer, palette, seed, media source, save as preset.
fn clip_column(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    clip: &Clip,
    plan: DetailPlan,
    out: &mut Vec<Command>,
) {
    let column_width = plan.clip;
    let inner_w = (column_width - 8.0).max(120.0);
    let field_w = (column_width - 12.0).max(116.0);
    let is_media = MediaKind::of(&clip.visualizer) != MediaKind::None;
    let id = clip.id;
    heading(ui, "CLIP");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let pic_w = if plan.paged { 74.0 } else { 86.0 };
        let pic_h = if plan.paged { 42.0 } else { 48.0 };
        let (picture, _) = ui.allocate_exact_size(Vec2::new(pic_w, pic_h), Sense::hover());
        ui.painter()
            .rect_filled(picture, 3.0, theme::clip_color(&clip.visualizer));
        if let Some(texture) = state.thumbs.get(
            ui.ctx(),
            clip_slot(id),
            &clip.visualizer,
            &thumb_params(clip),
        ) {
            ui.painter().image(
                texture,
                picture,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            // Simulation / media layers without static thumbnails get a clean semantic badge.
            let label = catalog_entry(&clip.visualizer)
                .map_or(clip.visualizer.as_str(), |e| e.name)
                .to_uppercase();
            ui.painter().rect_filled(
                picture,
                3.0,
                theme::alpha(theme::BG, 0.35),
            );
            clipped_text(
                ui.painter(),
                picture.shrink2(Vec2::new(4.0, 0.0)),
                Align2::CENTER_CENTER,
                &label,
                theme::small(),
                theme::ON_ACCENT,
            );
        }
        ui.painter()
            .rect_stroke(picture, 3.0, theme::line(), StrokeKind::Inside);

        let right_w = (inner_w - pic_w - 6.0).max(60.0);
        ui.allocate_ui_with_layout(
            Vec2::new(right_w, pic_h),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(right_w);
                ui.set_max_width(right_w);
                ui.spacing_mut().item_spacing.y = 3.0;
                if is_media {
                    let kind_caption = match MediaKind::of(&clip.visualizer) {
                        MediaKind::File => "Video File",
                        MediaKind::Camera => "Live Camera",
                        MediaKind::Text => "Display Text",
                        MediaKind::None => "",
                    };
                    let (title_r, _) =
                        ui.allocate_exact_size(Vec2::new(right_w, 16.0), Sense::hover());
                    clipped_text(
                        ui.painter(),
                        title_r,
                        Align2::LEFT_CENTER,
                        kind_caption,
                        theme::small(),
                        theme::TEXT,
                    );
                    let (note_r, _) =
                        ui.allocate_exact_size(Vec2::new(right_w, 16.0), Sense::hover());
                    clipped_text(
                        ui.painter(),
                        note_r,
                        Align2::LEFT_CENTER,
                        "No palette / seed",
                        theme::small(),
                        theme::FAINT,
                    );
                } else {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let mut seed = clip.params.seed;
                        let seed_w = (right_w - 26.0).max(40.0);
                        if ui
                            .add_sized(
                                Vec2::new(seed_w, 20.0),
                                egui::DragValue::new(&mut seed).speed(1.0).prefix("seed "),
                            )
                            .on_hover_text("the seed fixes the look; a preset carries it")
                            .changed()
                        {
                            out.push(Command::SetSeed { clip: id, seed });
                        }
                        let (dice, _) =
                            ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::hover());
                        if widgets::icon_button(
                            ui,
                            dice,
                            "dice",
                            theme::RAISED,
                            theme::TEXT,
                            widgets::dice_icon,
                        )
                        .on_hover_text("Roll a new visual seed")
                        .clicked()
                        {
                            out.push(Command::SetSeed {
                                clip: id,
                                seed: state.roll_seed() % 1_000_000,
                            });
                        }
                    });
                    let pal_idx = usize::from(clip.params.palette).min(7);
                    let pal_name = theme::PALETTE_SWATCHES[pal_idx].3;
                    let (pal_lbl, pal_resp) =
                        ui.allocate_exact_size(Vec2::new(right_w, 18.0), Sense::hover());
                    clipped_text(
                        ui.painter(),
                        pal_lbl,
                        Align2::LEFT_CENTER,
                        pal_name,
                        theme::small(),
                        theme::DIM,
                    );
                    pal_resp.on_hover_text(format!("Palette {}: {pal_name}", pal_idx + 1));
                }
            },
        );
    });

    // Visual 8-palette color swatch strip (hidden for media clips that ignore palettes).
    if !is_media {
        let (pal_row, _) = ui.allocate_exact_size(Vec2::new(inner_w, 18.0), Sense::hover());
        let gap = 3.0;
        let sw_w = ((pal_row.width() - gap * 7.0) / 8.0).max(12.0);
        for (i, &(c0, c1, c2, name)) in theme::PALETTE_SWATCHES.iter().enumerate() {
            let sw = Rect::from_min_size(
                Pos2::new(pal_row.left() + i as f32 * (sw_w + gap), pal_row.top()),
                Vec2::new(sw_w, pal_row.height()),
            );
            let resp = ui
                .interact(sw, ui.scope_id().with(("pal_swatch", id, i)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("Palette {}: {name}", i + 1));
            let third = sw.width() / 3.0;
            ui.painter().rect_filled(
                Rect::from_min_size(sw.min, Vec2::new(third + 0.5, sw.height())),
                2.0,
                c0,
            );
            ui.painter().rect_filled(
                Rect::from_min_size(
                    Pos2::new(sw.left() + third, sw.top()),
                    Vec2::new(third + 0.5, sw.height()),
                ),
                0.0,
                c1,
            );
            ui.painter().rect_filled(
                Rect::from_min_size(
                    Pos2::new(sw.left() + third * 2.0, sw.top()),
                    Vec2::new(third, sw.height()),
                ),
                2.0,
                c2,
            );
            let active = usize::from(clip.params.palette) == i;
            if active || resp.hovered() {
                ui.painter().rect_stroke(
                    sw,
                    2.0,
                    Stroke::new(
                        if active { 2.0 } else { 1.0 },
                        if active { theme::TEXT } else { theme::ACCENT },
                    ),
                    StrokeKind::Inside,
                );
            }
            if resp.clicked() {
                out.push(Command::SetPalette {
                    clip: id,
                    palette: i as u16,
                });
            }
        }
    }

    if let Some(name) = widgets::text_field(
        ui,
        &mut state.draft,
        widgets::field_key(("clip_name", id)),
        &clip.name,
        field_w,
        "clip name",
        1,
    ) {
        out.push(Command::RenameClip { clip: id, name });
    }

    let current = catalog_entry(&clip.visualizer)
        .map(|entry| entry.name)
        .or_else(|| clip.visualizer.strip_prefix("custom:"))
        .unwrap_or(clip.visualizer.as_str());
    egui::ComboBox::from_id_salt("visualizer")
        .width(field_w)
        .height(320.0)
        .truncate()
        .selected_text(current)
        .show_ui(ui, |ui| {
            if !state.custom_shaders.is_empty() {
                ui.add(egui::Label::new(
                    egui::RichText::new("Custom WGSL")
                        .font(theme::small())
                        .color(theme::FAINT),
                ));
                for shader_name in &state.custom_shaders {
                    let vis_id = format!("custom:{shader_name}");
                    if ui
                        .selectable_label(clip.visualizer == vis_id, shader_name)
                        .clicked()
                    {
                        out.push(Command::SetVisualizer {
                            clip: id,
                            visualizer: vis_id,
                        });
                    }
                }
            }
            let mut group = "";
            for entry in catalog() {
                if entry.group != group {
                    group = entry.group;
                    ui.add(egui::Label::new(
                        egui::RichText::new(group).font(theme::small()).color(theme::FAINT),
                    ));
                }
                if ui
                    .selectable_label(clip.visualizer == entry.id, entry.name)
                    .clicked()
                {
                    out.push(Command::SetVisualizer {
                        clip: id,
                        visualizer: entry.id.to_string(),
                    });
                }
            }
        });

    media_source(ui, state, clip, field_w, out);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let save_w = 48.0;
        ui.add(
            egui::TextEdit::singleline(&mut state.preset_name)
                .hint_text("preset name")
                .desired_width((field_w - save_w - 6.0).max(60.0)),
        );
        if ui
            .add_sized(Vec2::new(save_w, 22.0), egui::Button::new("Save"))
            .on_hover_text("keep this look (visualizer, parameters, seed) in the browser")
            .clicked()
        {
            out.push(Command::SavePreset {
                name: state.preset_name.clone(),
            });
            state.preset_name.clear();
        }
    });

    // Too narrow for everything at once: this switch says which half is beside this column.
    if plan.paged {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(inner_w, 22.0), Sense::hover());
        let pages = [DetailPage::Parameters, DetailPage::Effects];
        if let Some(index) = widgets::segmented(
            ui,
            rect,
            "detail_page",
            &["Parameters", "Device Chain"],
            pages.iter().position(|page| *page == state.detail_page),
            &[
                "the parameters and the range each moves in",
                "effect device chain, transition in, and follow action",
            ],
        ) {
            state.detail_page = pages[index];
        }
    }
}

/// The clip's media source, for the visualizers that have one: a video file, a camera, words.
fn media_source(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    clip: &Clip,
    width: f32,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let kind = MediaKind::of(&clip.visualizer);
    let stored = clip.video.as_deref().unwrap_or("");
    let value = stored.strip_prefix(kind.prefix()).unwrap_or(stored);
    match kind {
        MediaKind::None => {}
        MediaKind::File => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let browse_w = 50.0;
                if let Some(path) = widgets::text_field(
                    ui,
                    &mut state.draft,
                    widgets::field_key(("video", id)),
                    value,
                    (width - browse_w - 3.0).max(60.0),
                    "path to a video file",
                    1,
                ) {
                    out.push(Command::SetVideo {
                        clip: id,
                        path: Some(path),
                    });
                }
                if ui
                    .add_sized(Vec2::new(browse_w, 20.0), egui::Button::new("Browse"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Pick a video file (.mp4 / .mov / .mkv / .webm)")
                    .clicked()
                {
                    state.actions.push(UiAction::PickVideoFile(id));
                }
            });
        }
        MediaKind::Camera => {
            let devices = camera_devices();
            let shown = if value.is_empty() { "default camera" } else { value };
            egui::ComboBox::from_id_salt("camera")
                .width(width)
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    if ui.selectable_label(value.is_empty(), "default camera").clicked() {
                        out.push(Command::SetVideo {
                            clip: id,
                            path: Some("camera:".to_string()),
                        });
                    }
                    for device in devices {
                        if ui.selectable_label(value == device, device.as_str()).clicked() {
                            out.push(Command::SetVideo {
                                clip: id,
                                path: Some(format!("camera:{device}")),
                            });
                        }
                    }
                })
                .response
                .on_hover_text("which camera this clip shows");
        }
        MediaKind::Text => {
            if let Some(words) = widgets::text_field(
                ui,
                &mut state.draft,
                widgets::field_key(("words", id)),
                value,
                width,
                "the words (one line per line)",
                2,
            ) {
                out.push(Command::SetVideo {
                    clip: id,
                    path: Some(format!("text:{words}")),
                });
            }
        }
    }
}

/// The cameras Windows reports, asked once: enumerating devices is not a per-frame job.
fn camera_devices() -> &'static [String] {
    static DEVICES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    DEVICES.get_or_init(mosh_visuals::camera::CameraLayer::devices)
}

/// True when `labels` match the 16 Classic / web scenes whose `p4..p7` slots are unused
/// legacy post-FX placeholders (the real post chain lives in Device Chain).
fn is_classic_four_param(labels: &[&str; 8]) -> bool {
    labels[4..] == ["mosh", "glitch", "bloom", "rgb split"]
}

/// Neutral reset value for parameter `index` on `visualizer` (matches `model::new_clip`).
fn param_default(visualizer: &str, index: usize) -> f32 {
    if matches!(visualizer, "overlay" | "camera") {
        0.0
    } else if index < 4 {
        0.5
    } else {
        0.0
    }
}

/// Human-readable value readout for parameter `index` on `visualizer`.
fn format_param_value(visualizer: &str, index: usize, value: f32) -> String {
    let v = value.clamp(0.0, 1.0);
    if visualizer == "camera" {
        return match index {
            0 => format!("{:.1}x", 1.0 + 3.0 * v),
            1 | 2 => {
                if v.abs() < 0.01 {
                    "center".to_string()
                } else {
                    format!("{:+.0}%", v * 100.0)
                }
            }
            3 => if v >= 0.5 { "On" } else { "Off" }.to_string(),
            4 => {
                if v.abs() < 0.01 {
                    "neutral".to_string()
                } else {
                    format!("{:+.1} EV", v * 2.0)
                }
            }
            5 => format!("{:.1}x", 1.0 + v),
            6 => {
                if v.abs() < 0.01 {
                    "neutral".to_string()
                } else {
                    format!("{:+.0}%", v * 100.0)
                }
            }
            7 => {
                if v <= 0.005 {
                    "Off".to_string()
                } else {
                    format!("{} lv", (2.0 + 62.0 * v).round() as u32)
                }
            }
            _ => format!("{}%", (v * 100.0).round() as u32),
        };
    }
    format!("{}%", (v * 100.0).round() as u32)
}

/// Named range-bracket parameter tracks, with per-parameter audio modulation and lo/hi editors.
fn params_column(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    clip: &Clip,
    inline_level_controls: bool,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let status = *model.status();
    let live = status.level.clamp(1, 4);
    let level = state.level_tab.unwrap_or(live).clamp(1, 4);
    let slot = usize::from(level - 1);
    let width = ui.available_width();
    let active_layer = state.selected_layer;

    let reactive = state.show_reactive_ranges;
    heading(
        ui,
        if reactive {
            "VISUAL CONTROLS · RANGES & MOD   drag · Shift=fine · dbl-click=reset"
        } else {
            "VISUAL CONTROLS   drag slider · Shift=fine · double-click=reset"
        },
    );
    if reactive && inline_level_controls {
        let row_w = (width - 8.0).max(160.0);
        let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(row_w, 20.0), Sense::hover());
        let lvl_w = 88.0;
        let lvl_rect = Rect::from_min_size(bar_rect.min, Vec2::new(lvl_w, 20.0));
        if let Some(index) = widgets::segmented(
            ui,
            lvl_rect,
            "inline_level_tab",
            &["1", "2", "3", "4"],
            Some(slot),
            &[
                "ranges at intensity level 1 (quiet)",
                "intensity level 2",
                "intensity level 3",
                "intensity level 4 (the drop)",
            ],
        ) {
            let picked = index as u8 + 1;
            state.level_tab = if state.level_tab == Some(picked) {
                None
            } else {
                Some(picked)
            };
        }
        let pulse_rect = Rect::from_min_max(
            Pos2::new(lvl_rect.right() + 6.0, bar_rect.top()),
            bar_rect.max,
        );
        if let Some(depth) = value_bar(
            ui,
            pulse_rect,
            "inline_pulse",
            "Pulse",
            clip.pulse_depth[slot],
            0.25,
            theme::ACCENT_DIM,
            theme::ACCENT,
            "how hard the beat pushes parameters at this intensity level",
        ) {
            out.push(Command::SetPulseDepth {
                clip: id,
                level,
                depth,
            });
        }
    }
    ui.spacing_mut().item_spacing.y = if reactive { 3.0 } else { 4.0 };

    let labels = param_labels(&clip.visualizer);
    let param_count: usize = if is_classic_four_param(&labels) { 4 } else { 8 };
    let two = width >= 540.0;
    let row_width = if two { (width - 14.0) * 0.5 } else { width - 10.0 };
    let row_h = if reactive { 20.0 } else { 23.0 };

    let mut row = |ui: &mut egui::Ui, index: usize| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let name_w = 88.0;
            let (name, _) = ui.allocate_exact_size(Vec2::new(name_w, row_h), Sense::hover());
            clipped_text(
                ui.painter(),
                name,
                Align2::LEFT_CENTER,
                labels[index],
                theme::small(),
                theme::TEXT,
            );

            let pm = clip.param_mods[index];
            let live_mod = if pm.source == AudioModSource::None {
                None
            } else {
                let sig = status_mod_signal(&status, pm.source);
                Some((clip.params.p[index] + pm.amount * sig).clamp(0.0, 1.0))
            };

            let range = clip.ranges[slot][index];
            let val_w = if clip.visualizer == "camera" { 48.0 } else { 38.0 };
            let extra_w = if reactive {
                38.0 + 2.0 * 42.0 + 18.0
            } else {
                val_w + 6.0
            };
            let track_w = (row_width - name_w - extra_w).max(56.0);
            let (track_rect, _) = ui.allocate_exact_size(Vec2::new(track_w, row_h), Sense::hover());
            let def_val = param_default(&clip.visualizer, index);
            let dragged_param = param_track(
                ui,
                track_rect,
                ("param_track", id, index),
                &clip.visualizer,
                index,
                clip.params.p[index],
                def_val,
                if reactive { range.lo } else { 0.0 },
                if reactive { range.hi } else { 1.0 },
                live_mod,
            );
            if !midi_learn_overlay(
                ui,
                track_rect,
                state,
                model,
                ("param_midi", id, index),
                ControlEvent::SetParam {
                    layer: active_layer,
                    index,
                    value: 0.5,
                },
                out,
            ) && let Some(value) = dragged_param
            {
                out.push(Command::SetClipParam {
                    clip: id,
                    index,
                    value,
                });
            }

            if !reactive {
                let (val_rect, _) = ui.allocate_exact_size(Vec2::new(val_w, row_h), Sense::hover());
                let formatted = format_param_value(&clip.visualizer, index, clip.params.p[index]);
                clipped_text(
                    ui.painter(),
                    val_rect,
                    Align2::RIGHT_CENTER,
                    &formatted,
                    theme::small(),
                    theme::DIM,
                );
                return;
            }

            // Per-parameter audio modulation routing button (`~` or `LOW`/`MID`/`HI`/`RMS`/`BRT`/`ONS`/`BEAT`).
            let mod_w = 38.0;
            let (mod_rect, mod_resp) =
                ui.allocate_exact_size(Vec2::new(mod_w, row_h), Sense::click());
            let mod_resp = mod_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            let mod_on = pm.source != AudioModSource::None;
            ui.painter().rect_filled(
                mod_rect,
                3.0,
                if mod_on {
                    theme::AMBER_DIM
                } else if mod_resp.hovered() {
                    theme::HOVER
                } else {
                    theme::RAISED
                },
            );
            if mod_on {
                ui.painter().rect_stroke(
                    mod_rect,
                    3.0,
                    Stroke::new(1.0, theme::AMBER),
                    StrokeKind::Inside,
                );
            }
            ui.painter().text(
                mod_rect.center(),
                Align2::CENTER_CENTER,
                pm.source.short_label(),
                theme::small(),
                if mod_on { theme::AMBER } else { theme::DIM },
            );
            let popup_id = ui.make_persistent_id(("param_mod_popup", id, index));
            if mod_resp.secondary_clicked() && mod_on {
                out.push(Command::SetParamMod {
                    clip: id,
                    index,
                    source: AudioModSource::None,
                    amount: 0.0,
                });
            }
            mod_resp.clone().on_hover_text(if mod_on {
                format!(
                    "Audio mod: {} ({:+.0}%)\nClick to edit source/depth, right-click to clear",
                    pm.source.name(),
                    pm.amount * 100.0
                )
            } else {
                "Route an audio band or envelope (Low/Mid/High/RMS/Onset/Beat) to this parameter"
                    .to_string()
            });
            egui::Popup::menu(&mod_resp)
                .id(popup_id)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_min_width(172.0);
                    ui.label(
                        egui::RichText::new(format!("AUDIO MOD · {}", labels[index].to_uppercase()))
                            .font(theme::small())
                            .color(theme::AMBER),
                    );
                    ui.separator();
                    for src in AudioModSource::ALL {
                        if ui.selectable_label(pm.source == src, src.name()).clicked() {
                            let amt = if src == AudioModSource::None {
                                0.0
                            } else if pm.amount.abs() < 0.05 {
                                0.5
                            } else {
                                pm.amount
                            };
                            out.push(Command::SetParamMod {
                                clip: id,
                                index,
                                source: src,
                                amount: amt,
                            });
                        }
                    }
                    if pm.source != AudioModSource::None {
                        ui.separator();
                        let mut amt = pm.amount;
                        if ui
                            .add(
                                egui::Slider::new(&mut amt, -1.0..=1.0)
                                    .text("Depth")
                                    .fixed_decimals(2),
                            )
                            .changed()
                        {
                            out.push(Command::SetParamMod {
                                clip: id,
                                index,
                                source: pm.source,
                                amount: amt,
                            });
                        }
                    }
                });

            let (mut lo, mut hi) = (range.lo, range.hi);
            let a = ui
                .add_sized(
                    Vec2::new(38.0, 16.0),
                    egui::DragValue::new(&mut lo)
                        .speed(0.005)
                        .range(0.0..=1.0)
                        .fixed_decimals(2),
                )
                .on_hover_text("lowest value at this intensity level");
            let b = ui
                .add_sized(
                    Vec2::new(38.0, 16.0),
                    egui::DragValue::new(&mut hi)
                        .speed(0.005)
                        .range(0.0..=1.0)
                        .fixed_decimals(2),
                )
                .on_hover_text("highest value at this intensity level");
            if a.changed() || b.changed() {
                out.push(Command::SetRange {
                    clip: id,
                    level,
                    index,
                    lo,
                    hi,
                });
            }
        });
    };

    if two {
        let half = param_count.div_ceil(2);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.vertical(|ui| {
                ui.set_width(row_width);
                for index in 0..half {
                    row(ui, index);
                }
            });
            ui.vertical(|ui| {
                ui.set_width(row_width);
                for index in half..param_count {
                    row(ui, index);
                }
            });
        });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("params_scroll")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for index in 0..param_count {
                    row(ui, index);
                }
            });
    }
    if param_count == 4 {
        ui.label(
            egui::RichText::new("Post FX (Datamosh, Bloom, RGB Split) live in Device Chain")
                .font(theme::small())
                .color(theme::FAINT),
        );
    }
}

fn status_mod_signal(status: &crate::core::Status, source: AudioModSource) -> f32 {
    let raw = match source {
        AudioModSource::None => 0,
        AudioModSource::Low => status.mod_levels[0],
        AudioModSource::Mid => status.mod_levels[1],
        AudioModSource::High => status.mod_levels[2],
        AudioModSource::Loudness => status.mod_levels[3],
        AudioModSource::Brightness => status.mod_levels[4],
        AudioModSource::Onset => status.mod_levels[5],
        AudioModSource::Beat => status.mod_levels[6],
    };
    (f32::from(raw) / 248.0).clamp(0.0, 1.0)
}

/// Custom Ableton-inspired parameter track with integrated `[lo..hi]` range bracket and optional
/// live audio-modulation position needle.
#[allow(clippy::too_many_arguments)]
fn param_track(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    visualizer: &str,
    index: usize,
    value: f32,
    default_value: f32,
    lo: f32,
    hi: f32,
    live_mod: Option<f32>,
) -> Option<f32> {
    let lo_c = lo.min(hi).clamp(0.0, 1.0);
    let hi_c = lo.max(hi).clamp(0.0, 1.0);
    let span = hi_c - lo_c;
    let map_in_range = |pos: f32| (lo_c + span * pos.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let eff_val = map_in_range(value);

    let readout = if visualizer == "camera" {
        format_param_value(visualizer, index, eff_val)
    } else {
        format!("{eff_val:.2}")
    };
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "Output: {readout}  (pos {:.0}% inside {:.2}..{:.2})\nDrag left/right · Shift+drag for fine control · Double-click to reset ({:.0}%)",
            value * 100.0,
            lo_c,
            hi_c,
            default_value * 100.0
        ));
    let painter = ui.painter();
    let track = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + 2.0),
        Pos2::new(rect.right(), rect.bottom() - 2.0),
    );
    painter.rect_filled(track, 3.0, theme::SLOT);

    let inner_left = track.left() + 2.0;
    let inner_w = (track.width() - 4.0).max(1.0);
    let to_x = |t: f32| inner_left + inner_w * t.clamp(0.0, 1.0);

    // Highlighted intensity range bracket band.
    let band = Rect::from_min_max(
        Pos2::new(to_x(lo_c), track.top() + 1.0),
        Pos2::new(to_x(hi_c).max(to_x(lo_c) + 2.0), track.bottom() - 1.0),
    );
    painter.rect_filled(band, 2.0, theme::alpha(theme::ACCENT, 0.22));
    painter.vline(band.left(), band.y_range(), Stroke::new(1.5, theme::ACCENT_DIM));
    painter.vline(band.right(), band.y_range(), Stroke::new(1.5, theme::ACCENT_DIM));

    // Live audio modulation excursion bar + amber marker (mapped inside [lo..hi]).
    let val_x = to_x(eff_val);
    if let Some(mod_pos) = live_mod {
        let mod_x = to_x(map_in_range(mod_pos));
        let excursion = Rect::from_min_max(
            Pos2::new(val_x.min(mod_x), track.top() + 2.0),
            Pos2::new(val_x.max(mod_x).max(val_x.min(mod_x) + 1.5), track.bottom() - 2.0),
        );
        painter.rect_filled(excursion, 1.5, theme::alpha(theme::AMBER, 0.55));
        painter.vline(mod_x, track.y_range(), Stroke::new(1.5, theme::AMBER));
    }

    // Current base value needle + crisp thumb handle inside [lo..hi].
    painter.vline(
        val_x,
        (track.top() - 1.0)..=(track.bottom() + 1.0),
        Stroke::new(2.0, theme::TEXT),
    );
    painter.circle_filled(
        Pos2::new(val_x, track.center().y),
        4.5,
        if response.hovered() || response.dragged() {
            theme::ACCENT
        } else {
            theme::TEXT
        },
    );

    // Subtle live numeric readout on hover/drag showing the resolved output value.
    if response.hovered() || response.dragged() {
        let align_right = eff_val < 0.68;
        painter.text(
            Pos2::new(
                if align_right {
                    track.right() - 4.0
                } else {
                    track.left() + 4.0
                },
                track.center().y,
            ),
            if align_right {
                Align2::RIGHT_CENTER
            } else {
                Align2::LEFT_CENTER
            },
            readout,
            theme::small(),
            theme::TEXT,
        );
    }

    let border = if response.hovered() || response.dragged() {
        Stroke::new(1.0, theme::ACCENT)
    } else {
        theme::line()
    };
    painter.rect_stroke(track, 3.0, border, StrokeKind::Inside);

    if response.double_clicked() {
        return Some(default_value);
    }
    if response.dragged() && ui.input(|i| i.modifiers.shift) {
        let dx = response.drag_delta().x;
        if dx.abs() > 0.05 {
            return Some((value + (dx / inner_w) * 0.2).clamp(0.0, 1.0));
        }
        return None;
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let raw = ((pos.x - inner_left) / inner_w).clamp(0.0, 1.0);
        let mapped = if span > 1e-4 {
            ((raw - lo_c) / span).clamp(0.0, 1.0)
        } else {
            raw
        };
        return Some(mapped);
    }
    None
}

/// Ableton-style Effect Device Chain: quick toggle chips for all 15 FX + framed per-device cards.
fn effects_column(ui: &mut egui::Ui, clip: &Clip, width: f32, out: &mut Vec<Command>) {
    let id = clip.id;
    heading(ui, "DEVICE CHAIN   click to toggle FX");

    // Compact wrapped toggle chips for all 15 effects.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
        for &kind in widgets::ALL_EFFECTS {
            let slot = clip.effects.iter().position(|slot| slot.kind == kind);
            let is_mosh = kind == EffectKind::Mosh;
            if fx_chip(ui, widgets::fx_short_label(kind), slot.is_some(), is_mosh)
                .on_hover_text(format!(
                    "{}: {}",
                    widgets::fx_name(kind),
                    widgets::fx_description(kind)
                ))
                .clicked()
            {
                out.push(match slot {
                    Some(index) => Command::RemoveEffect { clip: id, index },
                    None => Command::AddEffect { clip: id, kind },
                });
            }
        }
    });
    ui.add_space(2.0);

    // Framed Ableton device cards for active effects.
    egui::ScrollArea::vertical()
        .id_salt("effects_scroll")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if clip.effects.is_empty() {
                let empty =
                    Rect::from_min_size(ui.cursor().min, Vec2::new((width - 8.0).max(80.0), 42.0));
                let _ = ui.allocate_rect(empty, Sense::hover());
                ui.painter().rect_filled(empty, 4.0, theme::SLOT);
                ui.painter()
                    .rect_stroke(empty, 4.0, theme::line(), StrokeKind::Inside);
                ui.painter().text(
                    empty.center(),
                    Align2::CENTER_CENTER,
                    "No FX active — click a chip or FX tab",
                    theme::small(),
                    theme::FAINT,
                );
                return;
            }
            let card_w = (width - 12.0).max(120.0);
            for (index, slot) in clip.effects.iter().enumerate() {
                let is_mosh = slot.kind == EffectKind::Mosh;
                let (accent, accent_dim) = if is_mosh {
                    (theme::AMBER, theme::AMBER_DIM)
                } else {
                    (theme::PURPLE, theme::PURPLE_DIM)
                };
                let card_h = 68.0;
                let (card_rect, _) =
                    ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                ui.painter().rect_filled(card_rect, 4.0, theme::SLOT);

                // Device header strip.
                let hdr = Rect::from_min_size(card_rect.min, Vec2::new(card_w, 20.0));
                ui.painter().rect_filled(
                    hdr,
                    egui::CornerRadius {
                        nw: 4,
                        ne: 4,
                        sw: 0,
                        se: 0,
                    },
                    accent_dim,
                );
                // Left color accent bar.
                ui.painter().rect_filled(
                    Rect::from_min_size(hdr.min, Vec2::new(3.0, hdr.height())),
                    0.0,
                    accent,
                );

                // Reorder (`^` / `v`) and Remove (`×`) buttons on header right.
                let fx_len = clip.effects.len();
                let rm_rect = Rect::from_min_size(
                    Pos2::new(hdr.right() - 22.0, hdr.top()),
                    Vec2::new(20.0, 20.0),
                );
                let mut title_right = rm_rect.left() - 4.0;
                if fx_len > 1 {
                    let down_rect = Rect::from_min_size(
                        Pos2::new(rm_rect.left() - 21.0, hdr.top()),
                        Vec2::new(19.0, 20.0),
                    );
                    let up_rect = Rect::from_min_size(
                        Pos2::new(down_rect.left() - 20.0, hdr.top()),
                        Vec2::new(19.0, 20.0),
                    );
                    title_right = up_rect.left() - 4.0;
                    if index > 0 {
                        let up = ui
                            .interact(up_rect, ui.scope_id().with(("fx_up", id, index)), Sense::click())
                            .on_hover_text("Move effect earlier in chain");
                        ui.painter().text(
                            up_rect.center(),
                            Align2::CENTER_CENTER,
                            "^",
                            theme::small(),
                            if up.hovered() { theme::TEXT } else { theme::DIM },
                        );
                        if up.clicked() {
                            out.push(Command::MoveEffect {
                                clip: id,
                                from: index,
                                to: index - 1,
                            });
                        }
                    }
                    if index + 1 < fx_len {
                        let down = ui
                            .interact(
                                down_rect,
                                ui.scope_id().with(("fx_dn", id, index)),
                                Sense::click(),
                            )
                            .on_hover_text("Move effect later in chain");
                        ui.painter().text(
                            down_rect.center(),
                            Align2::CENTER_CENTER,
                            "v",
                            theme::small(),
                            if down.hovered() { theme::TEXT } else { theme::DIM },
                        );
                        if down.clicked() {
                            out.push(Command::MoveEffect {
                                clip: id,
                                from: index,
                                to: index + 1,
                            });
                        }
                    }
                }
                let title_rect = Rect::from_min_max(
                    Pos2::new(hdr.left() + 8.0, hdr.top()),
                    Pos2::new(title_right.max(hdr.left() + 24.0), hdr.bottom()),
                );
                clipped_text(
                    ui.painter(),
                    title_rect,
                    Align2::LEFT_CENTER,
                    widgets::fx_name(slot.kind),
                    theme::small(),
                    theme::TEXT,
                );

                let rm = ui
                    .interact(rm_rect, ui.scope_id().with(("fx_rm", id, index)), Sense::click())
                    .on_hover_text("Remove effect from chain");
                ui.painter().text(
                    rm_rect.center(),
                    Align2::CENTER_CENTER,
                    "×",
                    theme::strong(),
                    if rm.hovered() { theme::DANGER } else { theme::DIM },
                );
                if rm.clicked() {
                    out.push(Command::RemoveEffect { clip: id, index });
                }

                // Body: full-width stacked bars (`Mix` and the device's named parameter) so labels and `%` never collide.
                let pad = 6.0;
                let bar_w = (card_w - pad * 2.0).max(60.0);
                let bar_h = 19.0;
                let amt_rect = Rect::from_min_size(
                    Pos2::new(card_rect.left() + pad, hdr.bottom() + 4.0),
                    Vec2::new(bar_w, bar_h),
                );
                let prm_rect = Rect::from_min_size(
                    Pos2::new(card_rect.left() + pad, amt_rect.bottom() + 3.0),
                    Vec2::new(bar_w, bar_h),
                );

                let mut amount = slot.amount;
                let mut param = slot.param;
                let mut changed = false;

                if let Some(v) = value_bar(
                    ui,
                    amt_rect,
                    ("fx_amt", id, index),
                    "Mix",
                    amount,
                    0.5,
                    accent_dim,
                    accent,
                    "Wet/dry effect strength",
                ) {
                    amount = v;
                    changed = true;
                }
                let (param_label, param_tip, param_default) = widgets::fx_param_meta(slot.kind);
                if let Some(v) = value_bar(
                    ui,
                    prm_rect,
                    ("fx_prm", id, index),
                    param_label,
                    param,
                    param_default,
                    if is_mosh { theme::AMBER_DIM } else { theme::RAISED },
                    if is_mosh { theme::AMBER } else { theme::TEXT },
                    param_tip,
                ) {
                    param = v;
                    changed = true;
                }

                if changed {
                    out.push(Command::SetEffect {
                        clip: id,
                        index,
                        amount,
                        param,
                    });
                }

                ui.painter()
                    .rect_stroke(card_rect, 4.0, theme::line(), StrokeKind::Inside);
                ui.add_space(4.0);
            }
        });
}

/// Compact effect toggle chip with Mosh amber / FX purple color coding.
fn fx_chip(ui: &mut egui::Ui, label: &str, on: bool, is_mosh: bool) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::small(), theme::TEXT);
    let size = Vec2::new(galley.size().x + 9.0, 18.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let (accent, accent_dim) = if is_mosh {
        (theme::AMBER, theme::AMBER_DIM)
    } else {
        (theme::PURPLE, theme::PURPLE_DIM)
    };
    let fill = if on {
        accent_dim
    } else if response.hovered() {
        theme::HOVER
    } else {
        theme::RAISED
    };
    ui.painter().rect_filled(rect, 9.0, fill);
    if on {
        ui.painter().rect_stroke(
            rect,
            9.0,
            Stroke::new(1.0, accent),
            StrokeKind::Inside,
        );
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::small(),
        if on { theme::TEXT } else { theme::DIM },
    );
    response
}

/// How the clip comes in, and what happens after it.
fn last_column(
    ui: &mut egui::Ui,
    model: &EditorModel,
    clip: &Clip,
    width: f32,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let session = &model.project().session;
    let following_default = session.use_default_transition && !clip.custom_transition;
    let effective = if following_default {
        session.default_transition
    } else {
        clip.transition_in
    };

    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(width - 6.0, 18.0), Sense::hover());
    caption(ui.painter(), Pos2::new(hdr_rect.left(), hdr_rect.top() + 3.0), "TRANSITION IN");
    if following_default {
        let pill = Rect::from_min_size(
            Pos2::new(hdr_rect.right() - 80.0, hdr_rect.top()),
            Vec2::new(80.0, 17.0),
        );
        ui.painter().rect_filled(pill, 3.0, theme::SLOT);
        ui.painter()
            .rect_stroke(pill, 3.0, theme::line(), StrokeKind::Inside);
        ui.painter().text(
            pill.center(),
            Align2::CENTER_CENTER,
            "Show Default",
            theme::small(),
            theme::DIM,
        );
        ui.interact(pill, ui.scope_id().with("clip_tr_default_badge"), Sense::hover())
            .on_hover_text(
                "Inheriting show default transition (set in Output Monitor or Master tab).\nClick any type or drag beats below to override for this clip.",
            );
    } else if session.use_default_transition {
        let pill = Rect::from_min_size(
            Pos2::new(hdr_rect.right() - 54.0, hdr_rect.top()),
            Vec2::new(54.0, 17.0),
        );
        ui.painter().rect_filled(pill, 3.0, theme::AMBER_DIM);
        ui.painter().text(
            pill.center(),
            Align2::CENTER_CENTER,
            "Custom",
            theme::small(),
            theme::AMBER,
        );
    }

    let (rect, _) = ui.allocate_exact_size(Vec2::new(width - 6.0, 22.0), Sense::hover());
    let labels: Vec<&str> = TRANSITIONS.iter().map(|(_, name)| *name).collect();
    if let Some(index) = widgets::segmented(
        ui,
        rect,
        "transition",
        &labels,
        TRANSITIONS
            .iter()
            .position(|(kind, _)| *kind == effective.kind),
        &[
            "override this clip: cut straight in",
            "override this clip: crossfade from the clip before",
            "override this clip: datamosh from the clip before",
            "override this clip: melt from the clip before",
            "override this clip: strobe in (flashes are at least 400 ms apart)",
        ],
    ) {
        let kind = TRANSITIONS[index].0;
        let beats = if kind == TransitionKind::Cut {
            0.0
        } else if effective.beats <= 0.0 {
            2.0
        } else {
            effective.beats
        };
        out.push(Command::SetTransition {
            clip: id,
            kind,
            beats,
        });
    }
    let mut beats = effective.beats;
    if ui
        .add(
            egui::DragValue::new(&mut beats)
                .speed(0.25)
                .range(0.0..=64.0)
                .prefix("over ")
                .suffix(" beats"),
        )
        .changed()
    {
        // Auto-switch Cut -> Crossfade when dragging duration > 0 so the edit takes visible effect.
        let kind = if beats > 0.0 && effective.kind == TransitionKind::Cut {
            TransitionKind::Crossfade
        } else {
            effective.kind
        };
        out.push(Command::SetTransition {
            clip: id,
            kind,
            beats,
        });
    }
    if !following_default && session.use_default_transition {
        let (reset_rect, reset_resp) =
            ui.allocate_exact_size(Vec2::new(width - 6.0, 23.0), Sense::click());
        let reset_resp = reset_resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Clear this clip's custom override and follow the show default transition");
        ui.painter().rect_filled(
            reset_rect,
            theme::RADIUS,
            if reset_resp.hovered() {
                theme::HOVER
            } else {
                theme::RAISED
            },
        );
        ui.painter().rect_stroke(
            reset_rect,
            theme::RADIUS,
            Stroke::new(
                1.0,
                if reset_resp.hovered() {
                    theme::ACCENT
                } else {
                    theme::ACCENT_DIM
                },
            ),
            StrokeKind::Inside,
        );
        ui.painter().text(
            reset_rect.center(),
            Align2::CENTER_CENTER,
            "Reset to Default",
            theme::small(),
            theme::TEXT,
        );
        if reset_resp.clicked() {
            out.push(Command::UseDefaultTransition { clip: id });
        }
    }

    ui.add_space(4.0);
    heading(ui, "FOLLOW ACTION");
    let current = FOLLOWS
        .iter()
        .find(|(action, _, _)| *action == clip.follow)
        .map_or("Stay", |(_, name, _)| *name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::ComboBox::from_id_salt("follow")
            .width(76.0)
            .truncate()
            .selected_text(current)
            .show_ui(ui, |ui| {
                for (action, name, about) in FOLLOWS {
                    if ui
                        .selectable_label(clip.follow == action, name)
                        .on_hover_text(about)
                        .clicked()
                    {
                        out.push(Command::SetFollow {
                            clip: id,
                            action,
                            after_bars: clip.follow_after_bars,
                        });
                    }
                }
            });
        let mut bars = u32::from(clip.follow_after_bars);
        if ui
            .add(
                egui::DragValue::new(&mut bars)
                    .speed(0.1)
                    .range(1..=64)
                    .prefix("after ")
                    .suffix(" bars"),
            )
            .changed()
        {
            out.push(Command::SetFollow {
                clip: id,
                action: clip.follow,
                after_bars: bars as u16,
            });
        }
    });
    let mut react = clip.react_to_events;
    if ui
        .checkbox(&mut react, "also on drop / level up")
        .on_hover_text("fire the follow action on the next downbeat after a drop or a level up")
        .changed()
    {
        out.push(Command::SetReactToEvents { clip: id, on: react });
    }
}


/// Horizontal studio value bar with label on the left and percentage readout on the right.
#[allow(clippy::too_many_arguments)]
pub(super) fn value_bar(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    value: f32,
    default_value: f32,
    fill_color: Color32,
    edge_color: Color32,
    tip: &str,
) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "{tip}\nDrag left/right · Double-click to reset ({:.0}%)",
            default_value * 100.0
        ));
    let painter = ui.painter();
    let v = value.clamp(0.0, 1.0);
    painter.rect_filled(rect, 3.0, theme::SLOT);
    let fill_w = (rect.width() * v).round();
    if fill_w > 0.5 {
        let filled = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(filled, 3.0, theme::alpha(fill_color, 0.58));
        // Bottom accent rail shows exact position without slicing through label or % text.
        let rail = Rect::from_min_max(
            Pos2::new(rect.left() + 1.0, rect.bottom() - 2.5),
            Pos2::new((rect.left() + fill_w).min(rect.right() - 1.0), rect.bottom() - 0.5),
        );
        if rail.width() > 0.5 {
            painter.rect_filled(rail, 1.0, edge_color);
        }
    }
    painter.rect_stroke(
        rect,
        3.0,
        if response.hovered() || response.dragged() {
            Stroke::new(1.0, edge_color)
        } else {
            theme::line()
        },
        StrokeKind::Inside,
    );
    let pad_x = 6.0;
    let val_text = format!("{}%", (v * 100.0).round() as u32);
    let val_galley = painter.layout_no_wrap(val_text, theme::small(), theme::TEXT);
    let val_w = val_galley.size().x;
    let label_right = (rect.right() - pad_x - val_w - 6.0).max(rect.left() + pad_x);
    let label_rect = Rect::from_min_max(
        Pos2::new(rect.left() + pad_x, rect.top()),
        Pos2::new(label_right, rect.bottom()),
    );
    clipped_text(
        painter,
        label_rect,
        Align2::LEFT_CENTER,
        label,
        theme::small(),
        theme::TEXT,
    );
    painter.galley(
        Pos2::new(
            rect.right() - pad_x - val_w,
            rect.center().y - val_galley.size().y * 0.5,
        ),
        val_galley,
        theme::TEXT,
    );
    if response.double_clicked() {
        return Some(default_value);
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        return Some(((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0));
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn toggle_button(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    active: bool,
    active_bg: Color32,
    active_fg: Color32,
    tip: &str,
) -> bool {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    let fill = if active {
        active_bg
    } else if response.hovered() {
        theme::HOVER
    } else {
        theme::RAISED
    };
    ui.painter().rect_filled(rect, theme::RADIUS, fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::small(),
        if active { active_fg } else { theme::TEXT },
    );
    response.clicked()
}