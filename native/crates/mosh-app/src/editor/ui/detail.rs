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

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::{
    AudioModSource, BlendMode, Clip, ControlEvent, EffectKind, FollowAction, LayerKind,
    TransitionKind,
};

use crate::editor::model::{
    Command, EditorModel, MAX_LAYERS, MediaKind, catalog, catalog_entry, param_labels,
};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, caption, clipped_text};
use crate::editor::ui::{
    DetailTab, EditorUi, UiAction, clip_slot, midi_learn_overlay, thumb_params,
};
use crate::monitor::{CrossfaderBus, MonitorSource, OutputMode};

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

/// The nine effects the renderer has a slot for, in `mosh_core::EffectKind` order.
const EFFECTS: [EffectKind; 9] = [
    EffectKind::Fold,
    EffectKind::Mirror,
    EffectKind::Streak,
    EffectKind::Crush,
    EffectKind::Zoom,
    EffectKind::Spin,
    EffectKind::Echo,
    EffectKind::Negative,
    EffectKind::Mosh,
];

const TRANSITIONS: [(TransitionKind, &str); 5] = [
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

const LAYER_KINDS: [(LayerKind, &str); 4] = [
    (LayerKind::Visualizer, "Visualizer"),
    (LayerKind::Overlay, "Video"),
    (LayerKind::Adjustment, "Adjustment"),
    (LayerKind::Mask, "Mask"),
];

const LAYER_BLENDS: [(BlendMode, &str); 5] = [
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
        DetailTab::Layer => draw_layer_tab(ui, state, model, out),
        DetailTab::Master => draw_master_tab(ui, state, model, out),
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
    let layer_label = format!("Layer {}", state.selected_layer + 1);
    let tabs_w = 216.0_f32.min(width);
    let tabs_rect = Rect::from_min_size(strip_rect.min, Vec2::new(tabs_w, STRIP_H));
    let tabs = [DetailTab::Clip, DetailTab::Layer, DetailTab::Master];
    if let Some(index) = widgets::segmented(
        ui,
        tabs_rect,
        "detail_context_tab",
        &["Clip", layer_label.as_str(), "Master"],
        tabs.iter().position(|t| *t == state.detail_tab),
        &[
            "edit the selected clip, its parameters, device chain, and transition",
            "edit layer kind, blend mode, opacity, bypass, and solo",
            "master output opacity, blackout, hold, and stage display routing",
        ],
    ) {
        state.detail_tab = tabs[index];
    }

    // Middle/Right: when on Clip tab with a clip selected and enough horizontal room, show
    // intensity level tabs [1][2][3][4] + live indicator + beat pulse bar right in the header.
    let spare = width - tabs_w - 16.0;
    if state.detail_tab == DetailTab::Clip
        && let Some(clip) = clip
        && spare >= 250.0
    {
        let live = model.status().level.clamp(1, 4);
        let level = state.level_tab.unwrap_or(live).clamp(1, 4);
        let slot = usize::from(level - 1);

        let pulse_w = 112.0;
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

        let level_w = 104.0;
        let mode_w = if spare >= 330.0 { 66.0 } else { 0.0 };
        let level_right = pulse_rect.left() - 10.0 - mode_w;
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
                    "held"
                } else {
                    "live lvl"
                },
                theme::small(),
                theme::FAINT,
            );
        }

        if spare >= 420.0 {
            let lbl_rect = Rect::from_min_size(
                Pos2::new(level_rect.left() - 78.0, strip_rect.top()),
                Vec2::new(72.0, STRIP_H),
            );
            ui.painter().text(
                lbl_rect.right_center(),
                Align2::RIGHT_CENTER,
                "INTENSITY",
                egui::FontId::proportional(9.5),
                theme::FAINT,
            );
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
            let height = ui.available_height();
            let plan = detail_plan(ui.available_width());
            let page = state.detail_page;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                column(ui, plan.clip, height, |ui| {
                    clip_column(ui, state, clip, plan, out);
                });
                if !plan.paged || page == DetailPage::Parameters {
                    column(ui, plan.params, height, |ui| {
                        params_column(ui, state, model, clip, out);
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
fn column(ui: &mut egui::Ui, width: f32, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            ui.set_min_height(height);
            ui.spacing_mut().item_spacing.y = 4.0;
            add(ui);
        },
    );
}

fn heading(ui: &mut egui::Ui, text: &str) {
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
    let id = clip.id;
    heading(ui, "CLIP");
    ui.horizontal(|ui| {
        let (picture, _) = ui.allocate_exact_size(Vec2::new(92.0, 52.0), Sense::hover());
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
        ui.vertical(|ui| {
            // Seed: a number, and a die that rolls a new one.
            let mut seed = clip.params.seed;
            if ui
                .add(egui::DragValue::new(&mut seed).speed(1.0).prefix("seed "))
                .on_hover_text("the seed fixes the look; a preset carries it")
                .changed()
            {
                out.push(Command::SetSeed { clip: id, seed });
            }
            ui.horizontal(|ui| {
                let (dice, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                if widgets::icon_button(
                    ui,
                    dice,
                    "dice",
                    theme::RAISED,
                    theme::TEXT,
                    widgets::dice_icon,
                )
                .on_hover_text("roll a new seed")
                .clicked()
                {
                    out.push(Command::SetSeed {
                        clip: id,
                        seed: state.roll_seed() % 1_000_000,
                    });
                }
                let mut palette = u32::from(clip.params.palette) + 1;
                if ui
                    .add(
                        egui::DragValue::new(&mut palette)
                            .range(1..=8)
                            .speed(0.05)
                            .prefix("pal "),
                    )
                    .on_hover_text("colour palette, 1 to 8")
                    .changed()
                {
                    out.push(Command::SetPalette {
                        clip: id,
                        palette: (palette - 1) as u16,
                    });
                }
            });
        });
    });

    if let Some(name) = widgets::text_field(
        ui,
        &mut state.draft,
        widgets::field_key(("clip_name", id)),
        &clip.name,
        column_width - 12.0,
        "clip name",
        1,
    ) {
        out.push(Command::RenameClip { clip: id, name });
    }

    let current = catalog_entry(&clip.visualizer).map_or(clip.visualizer.as_str(), |entry| entry.name);
    egui::ComboBox::from_id_salt("visualizer")
        .width(column_width - 12.0)
        .height(320.0)
        .selected_text(current)
        .show_ui(ui, |ui| {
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

    media_source(ui, state, clip, column_width - 12.0, out);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP;
        ui.add(
            egui::TextEdit::singleline(&mut state.preset_name)
                .hint_text("preset name")
                .desired_width(column_width - 12.0 - 90.0),
        );
        if ui
            .button("Save")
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
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(column_width - 12.0, 22.0), Sense::hover());
        let pages = [DetailPage::Parameters, DetailPage::Effects];
        if let Some(index) = widgets::segmented(
            ui,
            rect,
            "detail_page",
            &["Parameters", "Device Chain"],
            pages.iter().position(|page| *page == state.detail_page),
            &[
                "the eight parameters and the range each moves in",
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

/// Eight named range-bracket parameter tracks, with per-parameter audio modulation and lo/hi editors.
fn params_column(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    clip: &Clip,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let status = *model.status();
    let live = status.level.clamp(1, 4);
    let level = state.level_tab.unwrap_or(live).clamp(1, 4);
    let slot = usize::from(level - 1);
    let width = ui.available_width();
    let active_layer = state.selected_layer;

    heading(ui, "PARAMETERS   drag · Shift=fine · dbl-click=reset · ~ audio mod");
    ui.spacing_mut().item_spacing.y = 1.5;

    let labels = param_labels(&clip.visualizer);
    let two = width >= 620.0;
    let row_width = if two { (width - 14.0) * 0.5 } else { width - 10.0 };

    let mut row = |ui: &mut egui::Ui, index: usize| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let name_w = 78.0;
            let (name, _) = ui.allocate_exact_size(Vec2::new(name_w, 16.0), Sense::hover());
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

            let mod_w = 34.0;
            let range = clip.ranges[slot][index];
            let track_w = (row_width - name_w - mod_w - 2.0 * 40.0 - 20.0).max(48.0);
            let (track_rect, _) = ui.allocate_exact_size(Vec2::new(track_w, 16.0), Sense::hover());
            let dragged_param = param_track(
                ui,
                track_rect,
                ("param_track", id, index),
                clip.params.p[index],
                range.lo,
                range.hi,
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

            // Per-parameter audio modulation routing button (`~` or `LOW`/`MID`/`HI`/`RMS`/`BRT`/`ONS`/`BEAT`).
            let (mod_rect, mod_resp) =
                ui.allocate_exact_size(Vec2::new(mod_w, 16.0), Sense::click());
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
                egui::FontId::proportional(9.5),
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
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            for half in 0..2 {
                ui.vertical(|ui| {
                    ui.set_width(row_width);
                    for index in 0..4 {
                        row(ui, half * 4 + index);
                    }
                });
            }
        });
    } else {
        egui::ScrollArea::vertical()
            .id_salt("params_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for index in 0..8 {
                    row(ui, index);
                }
            });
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
fn param_track(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: f32,
    lo: f32,
    hi: f32,
    live_mod: Option<f32>,
) -> Option<f32> {
    let lo_c = lo.min(hi).clamp(0.0, 1.0);
    let hi_c = lo.max(hi).clamp(0.0, 1.0);
    let span = hi_c - lo_c;
    let map_in_range = |pos: f32| (lo_c + span * pos.clamp(0.0, 1.0)).clamp(0.0, 1.0);
    let eff_val = map_in_range(value);

    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "Output: {:.2}  (pos {:.0}% inside {:.2}..{:.2})\nDrag left/right · Shift+drag for fine control · Double-click to reset (50%)",
            eff_val,
            value * 100.0,
            lo_c,
            hi_c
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

    // Current base value needle inside [lo..hi].
    painter.vline(
        val_x,
        (track.top() - 1.0)..=(track.bottom() + 1.0),
        Stroke::new(2.0, theme::TEXT),
    );
    painter.circle_filled(
        Pos2::new(val_x, track.center().y),
        3.0,
        if response.hovered() || response.dragged() {
            theme::ACCENT
        } else {
            theme::TEXT
        },
    );

    // Subtle live numeric readout on hover/drag showing the resolved output value.
    if response.hovered() || response.dragged() {
        let readout = format!("{:.2}", eff_val);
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
            egui::FontId::proportional(9.5),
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
        return Some(0.5);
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

/// Ableton-style Effect Device Chain: quick toggle chips + framed per-device parameter cards.
fn effects_column(ui: &mut egui::Ui, clip: &Clip, width: f32, out: &mut Vec<Command>) {
    let id = clip.id;
    heading(ui, "DEVICE CHAIN   click to toggle FX");

    // Compact wrapped toggle chips for all 9 effects.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
        for kind in EFFECTS {
            let slot = clip.effects.iter().position(|slot| slot.kind == kind);
            let is_mosh = kind == EffectKind::Mosh;
            if fx_chip(ui, &format!("{kind:?}"), slot.is_some(), is_mosh).clicked() {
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
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if clip.effects.is_empty() {
                let empty = Rect::from_min_size(ui.cursor().min, Vec2::new((width - 8.0).max(80.0), 42.0));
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
            let card_w = (width - 10.0).max(120.0);
            for (index, slot) in clip.effects.iter().enumerate() {
                let is_mosh = slot.kind == EffectKind::Mosh;
                let (accent, accent_dim) = if is_mosh {
                    (theme::AMBER, theme::AMBER_DIM)
                } else {
                    (theme::PURPLE, theme::PURPLE_DIM)
                };
                let card_h = 54.0;
                let (card_rect, _) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                ui.painter().rect_filled(card_rect, 4.0, theme::SLOT);

                // Device header strip.
                let hdr = Rect::from_min_size(card_rect.min, Vec2::new(card_w, 18.0));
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
                ui.painter().text(
                    Pos2::new(hdr.left() + 8.0, hdr.center().y),
                    Align2::LEFT_CENTER,
                    format!("{:?}", slot.kind),
                    theme::small(),
                    theme::TEXT,
                );

                // Reorder (`^` / `v`) and Remove (`x`) buttons on header right.
                let fx_len = clip.effects.len();
                let rm_rect = Rect::from_min_size(
                    Pos2::new(hdr.right() - 18.0, hdr.top() + 1.0),
                    Vec2::new(16.0, 16.0),
                );
                if fx_len > 1 {
                    let down_rect = Rect::from_min_size(
                        Pos2::new(rm_rect.left() - 17.0, hdr.top() + 1.0),
                        Vec2::new(15.0, 16.0),
                    );
                    let up_rect = Rect::from_min_size(
                        Pos2::new(down_rect.left() - 16.0, hdr.top() + 1.0),
                        Vec2::new(15.0, 16.0),
                    );
                    if index > 0 {
                        let up = ui
                            .interact(up_rect, ui.scope_id().with(("fx_up", id, index)), Sense::click())
                            .on_hover_text("move effect earlier in chain");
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
                            .on_hover_text("move effect later in chain");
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
                let rm = ui
                    .interact(rm_rect, ui.scope_id().with(("fx_rm", id, index)), Sense::click())
                    .on_hover_text("remove effect from chain");
                ui.painter().text(
                    rm_rect.center(),
                    Align2::CENTER_CENTER,
                    "x",
                    theme::small(),
                    if rm.hovered() { theme::DANGER } else { theme::DIM },
                );
                if rm.clicked() {
                    out.push(Command::RemoveEffect { clip: id, index });
                }

                // Body: two side-by-side painted bars (`Amount` and `Bloom`/`Param`).
                let body_y = hdr.bottom() + 6.0;
                let pad = 6.0;
                let bar_gap = 6.0;
                let bar_w = ((card_w - pad * 2.0 - bar_gap) * 0.5).max(40.0);
                let bar_h = 22.0;

                let amt_rect = Rect::from_min_size(Pos2::new(card_rect.left() + pad, body_y), Vec2::new(bar_w, bar_h));
                let prm_rect = Rect::from_min_size(Pos2::new(amt_rect.right() + bar_gap, body_y), Vec2::new(bar_w, bar_h));

                let mut amount = slot.amount;
                let mut param = slot.param;
                let mut changed = false;

                if let Some(v) = value_bar(
                    ui,
                    amt_rect,
                    ("fx_amt", id, index),
                    "Amt",
                    amount,
                    0.5,
                    accent_dim,
                    accent,
                    "wet/dry effect intensity",
                ) {
                    amount = v;
                    changed = true;
                }
                let (param_label, param_tip, param_default) = if is_mosh {
                    (
                        "Bloom",
                        "freeze and stretch motion vectors at the end of each bar (0 = off)",
                        0.0,
                    )
                } else {
                    ("Param", "secondary device parameter", 0.5)
                };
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
    let size = Vec2::new(galley.size().x + 12.0, 19.0);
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
    ui.painter().rect_filled(rect, 9.5, fill);
    if on {
        ui.painter().rect_stroke(
            rect,
            9.5,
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

    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(width - 6.0, 16.0), Sense::hover());
    caption(ui.painter(), Pos2::new(hdr_rect.left(), hdr_rect.top() + 2.0), "TRANSITION IN");
    if following_default {
        let pill = Rect::from_min_size(
            Pos2::new(hdr_rect.right() - 48.0, hdr_rect.top()),
            Vec2::new(48.0, 15.0),
        );
        ui.painter().rect_filled(pill, 3.0, theme::PURPLE_DIM);
        ui.painter().text(
            pill.center(),
            Align2::CENTER_CENTER,
            "Default",
            egui::FontId::proportional(9.5),
            theme::TEXT,
        );
        ui.interact(pill, ui.scope_id().with("clip_tr_default_badge"), Sense::hover())
            .on_hover_text(
                "Inheriting show default transition (set in Output Monitor or Master tab).\nClick any type or drag beats below to override for this clip.",
            );
    } else if session.use_default_transition {
        let reset_rect = Rect::from_min_size(
            Pos2::new(hdr_rect.right() - 48.0, hdr_rect.top()),
            Vec2::new(48.0, 15.0),
        );
        if widgets::flat_button(ui, reset_rect, "clip_tr_reset", "Default", false)
            .on_hover_text("Clear this clip's custom override and follow the show default transition")
            .clicked()
        {
            out.push(Command::UseDefaultTransition { clip: id });
        }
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

    ui.add_space(6.0);
    heading(ui, "FOLLOW ACTION");
    let current = FOLLOWS
        .iter()
        .find(|(action, _, _)| *action == clip.follow)
        .map_or("Stay", |(_, name, _)| *name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::ComboBox::from_id_salt("follow")
            .width(84.0)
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
        .checkbox(&mut react, "also on a drop or level up")
        .on_hover_text("fire the follow action on the next downbeat after a drop or a level up")
        .changed()
    {
        out.push(Command::SetReactToEvents { clip: id, on: react });
    }
}

/// Context tab 2: Layer properties, Blend/Kind, Opacity, and live Bypass/Solo mix controls.
fn draw_layer_tab(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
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
                column(ui, 260.0, height, |ui| {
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
                                    Stroke::new(1.5, accent),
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
                                if resp.hovered() { theme::HOVER } else { theme::RAISED },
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
                    let (kind_rect, _) = ui.allocate_exact_size(Vec2::new(252.0, 24.0), Sense::hover());
                    let kind_labels: Vec<&str> = LAYER_KINDS.iter().map(|(_, n)| *n).collect();
                    if let Some(i) = widgets::segmented(
                        ui,
                        kind_rect,
                        "layer_tab_kind",
                        &kind_labels,
                        LAYER_KINDS.iter().position(|(k, _)| *k == layer.kind),
                        &[
                            "procedural shader visualizer",
                            "video, camera, or text overlay",
                            "post-processing adjustment layer",
                            "luminance mask for layers beneath",
                        ],
                    ) {
                        out.push(Command::SetLayerKind {
                            layer: idx,
                            kind: LAYER_KINDS[i].0,
                        });
                    }

                    ui.add_space(4.0);
                    heading(ui, "BLEND MODE");
                    let (blend_rect, _) =
                        ui.allocate_exact_size(Vec2::new(252.0, 24.0), Sense::hover());
                    let blend_labels: Vec<&str> = LAYER_BLENDS.iter().map(|(_, n)| *n).collect();
                    if let Some(i) = widgets::segmented(
                        ui,
                        blend_rect,
                        "layer_tab_blend",
                        &blend_labels,
                        LAYER_BLENDS.iter().position(|(b, _)| *b == layer.blend),
                        &[
                            "alpha composite",
                            "additive glow",
                            "soft screen blend",
                            "multiply darken",
                            "black becomes transparent",
                        ],
                    ) {
                        out.push(Command::SetLayerBlend {
                            layer: idx,
                            blend: LAYER_BLENDS[i].0,
                        });
                    }
                });

                // Column 2: Layer Opacity + Live Bypass/Solo + Transport
                column(ui, 260.0, height, |ui| {
                    heading(ui, "LEVEL & PERFORMANCE MIX");
                    let (op_rect, _) =
                        ui.allocate_exact_size(Vec2::new(248.0, 24.0), Sense::hover());
                    let accent = theme::kind_color(layer.kind);
                    if let Some(opacity) = value_bar(
                        ui,
                        op_rect,
                        ("layer_tab_op", idx),
                        "Layer Opacity",
                        layer.opacity,
                        1.0,
                        theme::dimmed(accent, 0.35),
                        accent,
                        "layer compositing opacity",
                    ) {
                        out.push(Command::SetLayerOpacity {
                            layer: idx,
                            opacity,
                        });
                    }

                    ui.add_space(6.0);
                    let bypassed = state.layer_mix.is_bypassed(idx);
                    let soloed = state.layer_mix.is_soloed(idx);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (b_rect, _) =
                            ui.allocate_exact_size(Vec2::new(121.0, 26.0), Sense::hover());
                        if toggle_button(
                            ui,
                            b_rect,
                            ("layer_tab_bypass", idx),
                            if bypassed { "Bypassed (ON)" } else { "Bypass" },
                            bypassed,
                            theme::AMBER,
                            theme::ON_ACCENT,
                            "mute this layer immediately in the compositor without stopping playback",
                        ) {
                            state.layer_mix.toggle_bypass(idx);
                            state.actions.push(UiAction::SetLayerMix(state.layer_mix));
                        }
                        let (s_rect, _) =
                            ui.allocate_exact_size(Vec2::new(121.0, 26.0), Sense::hover());
                        if toggle_button(
                            ui,
                            s_rect,
                            ("layer_tab_solo", idx),
                            if soloed { "Soloed (ON)" } else { "Solo" },
                            soloed,
                            theme::ACCENT,
                            theme::ON_ACCENT,
                            "isolate this layer on the stage output",
                        ) {
                            state.layer_mix.toggle_solo(idx);
                            state.actions.push(UiAction::SetLayerMix(state.layer_mix));
                        }
                    });

                    ui.add_space(4.0);
                    heading(ui, "CROSSFADER BUS");
                    let (bus_rect, _) =
                        ui.allocate_exact_size(Vec2::new(248.0, 22.0), Sense::hover());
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
                            ui.allocate_exact_size(Vec2::new(121.0, 24.0), Sense::hover());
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
                                ui.allocate_exact_size(Vec2::new(121.0, 24.0), Sense::hover());
                            if widgets::flat_button(
                                ui,
                                rm_rect,
                                ("layer_tab_remove", idx),
                                "Remove Layer",
                                false,
                            )
                            .on_hover_text("delete this layer from the project")
                            .clicked()
                            {
                                out.push(Command::RemoveLayer(idx));
                            }
                        }
                    });
                });

                // Column 3: Live Layer Status
                column(ui, 240.0, height, |ui| {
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

                    let (card, _) = ui.allocate_exact_size(Vec2::new(230.0, 74.0), Sense::hover());
                    ui.painter().rect_filled(card, 4.0, theme::SLOT);
                    ui.painter()
                        .rect_stroke(card, 4.0, theme::line(), StrokeKind::Inside);
                    ui.painter().text(
                        Pos2::new(card.left() + 10.0, card.top() + 16.0),
                        Align2::LEFT_CENTER,
                        format!("Playing: {playing_name}"),
                        theme::body(),
                        theme::TEXT,
                    );
                    ui.painter().text(
                        Pos2::new(card.left() + 10.0, card.top() + 38.0),
                        Align2::LEFT_CENTER,
                        format!("Queued:  {queued_name}"),
                        theme::small(),
                        theme::DIM,
                    );
                    let mix_note = if state.layer_mix.is_bypassed(idx) {
                        "Muted by Bypass"
                    } else if state.layer_mix.has_solo() && !state.layer_mix.is_soloed(idx) {
                        "Dimmed (another layer is soloed)"
                    } else if state.layer_mix.is_soloed(idx) {
                        "Solo active"
                    } else {
                        "Active in program mix"
                    };
                    ui.painter().text(
                        Pos2::new(card.left() + 10.0, card.top() + 58.0),
                        Align2::LEFT_CENTER,
                        mix_note,
                        theme::small(),
                        theme::ACCENT,
                    );

                    if let Some(clip_id) = playing {
                        ui.add_space(4.0);
                        let (btn, _) =
                            ui.allocate_exact_size(Vec2::new(150.0, 24.0), Sense::hover());
                        if widgets::flat_button(ui, btn, "inspect_playing_clip", "Inspect Playing Clip", false)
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

/// Context tab 3: Master Output Mix + Resolume Stage Routing + Show summary.
fn draw_master_tab(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let status = model.status();
    let project = model.project();

    egui::ScrollArea::horizontal()
        .id_salt("detail_master_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let height = ui.available_height();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;

                // Column 1: Master Mix controls
                column(ui, 268.0, height, |ui| {
                    heading(ui, "MASTER OUTPUT MIX");
                    let mut changed = false;
                    let (op_rect, _) =
                        ui.allocate_exact_size(Vec2::new(258.0, 24.0), Sense::hover());
                    if let Some(opacity) = value_bar(
                        ui,
                        op_rect,
                        "master_tab_opacity",
                        "Master Opacity",
                        state.master.opacity,
                        1.0,
                        if state.master.blackout {
                            theme::DANGER_DIM
                        } else {
                            theme::ACCENT_DIM
                        },
                        if state.master.blackout {
                            theme::DANGER
                        } else {
                            theme::ACCENT
                        },
                        "master output dimmer applied after compositing",
                    ) {
                        state.master.opacity = opacity;
                        changed = true;
                    }

                    ui.add_space(4.0);
                    let (xf_rect, _) =
                        ui.allocate_exact_size(Vec2::new(258.0, 22.0), Sense::hover());
                    if let Some(x) = crate::editor::ui::monitor::crossfader_bar(
                        ui,
                        xf_rect,
                        "master_tab_xfade",
                        state.master.crossfader,
                    ) {
                        state.master.crossfader = x;
                        changed = true;
                    }

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (bo_rect, _) =
                            ui.allocate_exact_size(Vec2::new(126.0, 24.0), Sense::hover());
                        if toggle_button(
                            ui,
                            bo_rect,
                            "master_tab_bo",
                            "Blackout (Shift+B)",
                            state.master.blackout,
                            theme::DANGER,
                            theme::ON_ACCENT,
                            "instant fade to black on stage and monitor",
                        ) {
                            state.master.blackout = !state.master.blackout;
                            changed = true;
                        }
                        let (h_rect, _) =
                            ui.allocate_exact_size(Vec2::new(126.0, 24.0), Sense::hover());
                        if toggle_button(
                            ui,
                            h_rect,
                            "master_tab_hold",
                            "Hold (Shift+H)",
                            state.master.hold,
                            theme::AMBER,
                            theme::ON_ACCENT,
                            "freeze current frame on output",
                        ) {
                            state.master.hold = !state.master.hold;
                            changed = true;
                        }
                    });

                    ui.add_space(4.0);
                    let (src_rect, _) =
                        ui.allocate_exact_size(Vec2::new(258.0, 22.0), Sense::hover());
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

                    if changed {
                        state.actions.push(UiAction::SetMasterMix(state.master));
                    }
                });

                // Column 2: Resolume-style Default Transition (scene/clip auto-transition)
                column(ui, 248.0, height, |ui| {
                    heading(ui, "DEFAULT TRANSITION");
                    let def = project.session.default_transition;
                    let tr_w = 240.0;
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
                    if let Some(beats) = crate::editor::ui::monitor::transition_time_fader(
                        ui,
                        time_rect,
                        "master_default_transition_time",
                        def.beats,
                        def.kind == TransitionKind::Cut,
                    ) {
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
                    let chip_w = (tr_w - gap * (presets.len() as f32 - 1.0)) / presets.len() as f32;
                    for (i, (beats, label)) in presets.iter().enumerate() {
                        let chip = Rect::from_min_size(
                            Pos2::new(preset_row.left() + i as f32 * (chip_w + gap), preset_row.top()),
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
                column(ui, 268.0, height, |ui| {
                    heading(ui, "STAGE OUTPUT ROUTING");
                    let mode = state.stage.output_mode;
                    let btn_w = 260.0;

                    let (off_rect, _) = ui.allocate_exact_size(Vec2::new(btn_w, 24.0), Sense::hover());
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
                    let (win_rect, _) = ui.allocate_exact_size(Vec2::new(btn_w, 24.0), Sense::hover());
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

                    egui::ScrollArea::vertical()
                        .id_salt("master_displays_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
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
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::new(btn_w - 6.0, 24.0), Sense::hover());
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

                // Column 4: Engine & Show Summary
                column(ui, 218.0, height, |ui| {
                    heading(ui, "ENGINE & SHOW");
                    let (card, _) = ui.allocate_exact_size(Vec2::new(210.0, 82.0), Sense::hover());
                    ui.painter().rect_filled(card, 4.0, theme::SLOT);
                    ui.painter()
                        .rect_stroke(card, 4.0, theme::line(), StrokeKind::Inside);
                    ui.painter().text(
                        Pos2::new(card.left() + 10.0, card.top() + 16.0),
                        Align2::LEFT_CENTER,
                        format!("Mode: {:?}  ·  {:.1} BPM", project.mode, status.tempo_bpm),
                        theme::body(),
                        theme::TEXT,
                    );
                    ui.painter().text(
                        Pos2::new(card.left() + 10.0, card.top() + 38.0),
                        Align2::LEFT_CENTER,
                        format!(
                            "Intensity L{}  ·  GPU {:.1} ms",
                            status.level.clamp(1, 4),
                            status.gpu_ms
                        ),
                        theme::small(),
                        theme::DIM,
                    );
                    ui.painter().text(
                        Pos2::new(card.left() + 10.0, card.top() + 60.0),
                        Align2::LEFT_CENTER,
                        format!(
                            "Layers: {}  ·  Clips: {}",
                            project.session.layers.len(),
                            project.clips.len()
                        ),
                        theme::small(),
                        theme::FAINT,
                    );

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let (rec_rect, _) =
                            ui.allocate_exact_size(Vec2::new(100.0, 22.0), Sense::hover());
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
                            "Record H.264 MP4 output to Videos\\ilanaVisual",
                        ) {
                            state.actions.push(UiAction::ToggleRecording);
                        }
                        let (shm_rect, _) =
                            ui.allocate_exact_size(Vec2::new(102.0, 22.0), Sense::hover());
                        if toggle_button(
                            ui,
                            shm_rect,
                            "master_shm_out",
                            if state.virtual_out { "SHM: Live" } else { "SHM Out" },
                            state.virtual_out,
                            theme::ACCENT,
                            theme::ON_ACCENT,
                            "Publish live RGBA frames to Local\\ilanaVisual_Output",
                        ) {
                            state.actions.push(UiAction::ToggleVirtualOut);
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        let (midi_rect, _) =
                            ui.allocate_exact_size(Vec2::new(100.0, 22.0), Sense::hover());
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
                        if count > 0 {
                            let (clr_rect, _) =
                                ui.allocate_exact_size(Vec2::new(102.0, 22.0), Sense::hover());
                            if widgets::flat_button(ui, clr_rect, "master_midi_clear", "Clear MIDI", false)
                                .clicked()
                            {
                                out.push(Command::ClearMidiBindings);
                            }
                        } else {
                            let (lock_rect, _) =
                                ui.allocate_exact_size(Vec2::new(102.0, 22.0), Sense::hover());
                            if widgets::flat_button(
                                ui,
                                lock_rect,
                                "master_lock",
                                if status.locked { "Unlock (L)" } else { "Lock (L)" },
                                status.locked,
                            )
                            .clicked()
                            {
                                out.push(Command::Lock(!status.locked));
                            }
                        }
                    });
                });
            });
        });
}

/// Horizontal studio value bar with label on the left and percentage readout on the right.
#[allow(clippy::too_many_arguments)]
fn value_bar(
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
        painter.rect_filled(filled, 3.0, theme::alpha(fill_color, 0.72));
        // Only draw the leading edge indicator when it won't cut through left/right labels.
        if fill_w < rect.width() - 1.5 {
            painter.vline(
                filled.right(),
                (rect.top() + 2.0)..=(rect.bottom() - 2.0),
                Stroke::new(1.5, theme::alpha(edge_color, 0.85)),
            );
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
    painter.text(
        Pos2::new(rect.left() + 7.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::small(),
        theme::TEXT,
    );
    painter.text(
        Pos2::new(rect.right() - 7.0, rect.center().y),
        Align2::RIGHT_CENTER,
        format!("{}%", (v * 100.0).round() as u32),
        theme::small(),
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
fn toggle_button(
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
