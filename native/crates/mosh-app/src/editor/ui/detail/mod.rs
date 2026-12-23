//! The inspector: context-tabbed across `Clip`, `Layer` and `Master`.
//!
//! On a wide window it is a column under the stage ([`draw_side`]): the tabs, then one page at a
//! time ([Look | Effects | Motion] for a clip) that scrolls down, so the picture being edited is
//! right above the controls that change it and the grid keeps the window's full height. On a
//! narrow window it is a panel along the bottom ([`draw`]) with its sections side by side.
//!
//! In the bottom panel //! the Clip tab has two faces, switched in the strip beside the tabs: **Look** (what the clip
//! draws: controls, device chain, how it comes in) and **Motion** (where it sits on the stage and
//! how the beat moves it). A window wide enough for both shows both and has no switch.
//!
//! ```text
//! [ Clip | Layer 1 | Master ] [ Look | Motion ]             level [1][2][3][4]  beat pulse ====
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
mod motion;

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
const CLIP_COLUMN: f32 = 220.0;
const EFFECT_COLUMN: f32 = 256.0;
const LAST_COLUMN: f32 = 220.0;
/// Position and beat motion in two columns beside the Look columns, on the widest windows.
const MOTION_INLINE: f32 = 484.0;
/// The parameters column never gets narrower than this; the panel scrolls sideways instead.
const PARAMS_MIN: f32 = 320.0;
/// A row of controls in this panel.
pub(super) const ROW: f32 = 22.0;
/// The gap between columns.
pub(super) const GAP: f32 = 12.0;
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
    /// Where the clip sits on the stage, and how the beat moves it.
    Motion,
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
    /// Room for the Motion controls beside everything else (the widest windows), or 0: then
    /// Motion is a page of its own.
    pub motion: f32,
}

impl DetailPlan {
    /// The width the columns that are shown together add up to, gaps included.
    pub fn used(&self, page: DetailPage) -> f32 {
        let look = self.clip + self.params + self.effects + self.last + GAP * 3.0;
        if self.motion > 0.0 {
            return look + GAP + self.motion;
        }
        match (self.paged, page) {
            // Look is all four columns; the Motion page takes the same room beside the clip column.
            (false, _) => look,
            (true, DetailPage::Parameters | DetailPage::Motion) => self.clip + GAP + self.params,
            (true, DetailPage::Effects) => self.clip + GAP + self.effects + GAP + self.last,
        }
    }

    /// The width beside the clip column that the Motion page lays its controls out in.
    pub fn motion_page(&self) -> f32 {
        if self.paged {
            self.params
        } else {
            self.params + self.effects + self.last + GAP * 2.0
        }
    }

    /// Look and Motion are both on screen: there is nothing to switch between.
    pub fn motion_inline(&self) -> bool {
        self.motion > 0.0
    }
}

/// Divide `width` between the detail panel's columns.
///
/// Wide enough for all four (1052 points): clip, parameters (which take the spare room),
/// effects, transition. Narrower (the control window beside the stage on a laptop is 557): the
/// clip column and one page, with every column a little slimmer.
pub fn detail_plan(width: f32) -> DetailPlan {
    let all = CLIP_COLUMN + PARAMS_MIN + EFFECT_COLUMN + LAST_COLUMN + GAP * 3.0;
    if width >= all {
        let motion = if width >= all + GAP + MOTION_INLINE {
            MOTION_INLINE
        } else {
            0.0
        };
        let spare = width - all - if motion > 0.0 { GAP + motion } else { 0.0 };
        return DetailPlan {
            paged: false,
            clip: CLIP_COLUMN,
            params: PARAMS_MIN + spare,
            effects: EFFECT_COLUMN,
            last: LAST_COLUMN,
            motion,
        };
    }
    let clip = 164.0;
    let right = (width - clip - GAP).max(PARAMS_MIN);
    let last = 180.0;
    DetailPlan {
        paged: true,
        clip,
        params: right,
        effects: (right - GAP - last).max(150.0),
        last,
        motion: 0.0,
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

pub(super) const LAYER_BLENDS: [(BlendMode, &str); 6] = [
    (BlendMode::Normal, "Normal"),
    (BlendMode::Replace, "Replace"),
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
    ui.add_space(6.0);

    match state.detail_tab {
        DetailTab::Clip => draw_clip_tab(ui, state, model, clip, out),
        DetailTab::Layer => layer::draw(ui, state, model, false, out),
        DetailTab::Master => master::draw(ui, state, model, false, true, out),
    }
}

/// Draw the inspector as a column of its own, under the stage: every section as wide as the
/// column, one under the other. `full_master` adds the master controls to the Master tab, for when
/// the stage part that normally shows them is closed.
pub fn draw_side(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    full_master: bool,
    out: &mut Vec<Command>,
) {
    let layer_count = model.project().session.layers.len().max(1);
    state.selected_layer = state.selected_layer.min(layer_count - 1);
    let clip = model.selected_clip();
    let width = ui.available_width();

    let (tabs_rect, _) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::hover());
    context_tabs(ui, tabs_rect, state);
    ui.add_space(4.0);

    if state.detail_tab == DetailTab::Clip
        && let Some(clip) = clip
    {
        // The page, and beside it whether the controls show their ranges.
        let (row, _) = ui.allocate_exact_size(Vec2::new(width, STRIP_H), Sense::hover());
        let ranges_w = 68.0;
        let pages_rect = row.with_max_x(row.right() - ranges_w - 6.0);
        page_tabs(ui, pages_rect, state, "Look");
        let ranges = row.with_min_x(row.right() - ranges_w);
        if toggle_button(
            ui,
            ranges,
            "detail_reactive_toggle",
            "Ranges",
            state.show_reactive_ranges,
            theme::PURPLE_DIM,
            theme::TEXT,
            REACTIVE_TIP,
        ) {
            // From another page it goes to where the ranges are, and shows them.
            let here = state.detail_page == DetailPage::Parameters;
            state.show_reactive_ranges = !here || !state.show_reactive_ranges;
            state.detail_page = DetailPage::Parameters;
        }
        ui.add_space(6.0);
        let page = state.detail_page;
        // One id per page: each keeps its own place when the hand comes back to it.
        egui::ScrollArea::vertical()
            .id_salt(("detail_side", page as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(width);
                ui.spacing_mut().item_spacing.y = 4.0;
                let plan = DetailPlan {
                    paged: true,
                    clip: width,
                    params: width,
                    effects: width,
                    last: width,
                    motion: 0.0,
                };
                match page {
                    DetailPage::Parameters => {
                        clip_column(ui, state, clip, plan, out);
                        ui.add_space(8.0);
                        params_column(ui, state, model, clip, true, true, out);
                    }
                    DetailPage::Effects => {
                        effects_column(ui, clip, width, true, out);
                        ui.add_space(8.0);
                        last_column(ui, model, clip, width, out);
                    }
                    DetailPage::Motion => motion::draw_side(ui, model, clip, width, out),
                }
                ui.add_space(8.0);
            });
        return;
    }
    match state.detail_tab {
        DetailTab::Clip => no_clip(ui),
        DetailTab::Layer => layer::draw(ui, state, model, true, out),
        DetailTab::Master => master::draw(ui, state, model, true, full_master, out),
    }
}

/// What the inspector says when there is nothing to inspect.
fn no_clip(ui: &mut egui::Ui) {
    let rect = ui.available_rect_before_wrap();
    let galley = ui.painter().layout(
        "No clip selected.\nClick a slot or a block to edit it here, or drag a visual from the library."
            .to_string(),
        theme::body(),
        theme::DIM,
        (rect.width() - 16.0).max(80.0),
    );
    let pos = Align2::CENTER_CENTER.align_size_within_rect(galley.size(), rect).min;
    ui.painter().galley(pos, galley, theme::DIM);
}

const REACTIVE_TIP: &str = "Show or hide per-intensity [Min..Max] ranges, beat Pulse depth, and per-parameter FFT audio modulation (active even when hidden)";

/// The three things there are to inspect.
fn context_tabs(ui: &mut egui::Ui, rect: Rect, state: &mut EditorUi) {
    let layer_label = format!("Layer {}", state.selected_layer + 1);
    let tabs = [DetailTab::Clip, DetailTab::Layer, DetailTab::Master];
    if let Some(index) = widgets::segmented(
        ui,
        rect,
        "detail_context_tab",
        &["Clip", layer_label.as_str(), "Master"],
        tabs.iter().position(|t| *t == state.detail_tab),
        &[
            "Edit the selected clip, its parameters, device chain, and transition",
            "Edit layer kind, blend mode, opacity, mute, and solo",
            "The whole stage: datamosh switch, default transition, output routing, recording",
        ],
    ) {
        state.detail_tab = tabs[index];
    }
}

/// A clip's three pages. `first` names the first one.
fn page_tabs(ui: &mut egui::Ui, rect: Rect, state: &mut EditorUi, first: &str) {
    let pages = [DetailPage::Parameters, DetailPage::Effects, DetailPage::Motion];
    if let Some(index) = widgets::segmented(
        ui,
        rect,
        "detail_page",
        &[first, "Effects", "Motion"],
        pages.iter().position(|page| *page == state.detail_page),
        &[
            "what the clip draws: its visual, colours, controls and the range each moves in",
            "effect device chain, transition in, and follow action",
            "where the clip sits on the stage, and how the beat moves it",
        ],
    ) {
        state.detail_page = pages[index];
    }
}

/// How the sections of the Layer and Master tabs are placed: side by side in the bottom panel,
/// one under the other in the side column.
#[derive(Clone, Copy)]
pub(super) struct Sections {
    side: bool,
    width: f32,
    height: f32,
}

impl Sections {
    /// Lay the sections `add` draws out for this inspector.
    pub(super) fn show(
        ui: &mut egui::Ui,
        salt: &str,
        side: bool,
        add: impl FnOnce(&mut egui::Ui, Sections),
    ) {
        let (width, height) = (ui.available_width(), ui.available_height());
        let sections = Sections { side, width, height };
        if side {
            egui::ScrollArea::vertical()
                .id_salt((salt, "side"))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_max_width(width);
                    add(ui, sections);
                });
        } else {
            egui::ScrollArea::horizontal()
                .id_salt(salt)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        add(ui, sections);
                    });
                });
        }
    }

    /// One section, `width` wide where they stand side by side. `add` is told the width its
    /// controls have.
    pub(super) fn section(
        self,
        ui: &mut egui::Ui,
        width: f32,
        add: impl FnOnce(&mut egui::Ui, f32),
    ) {
        if self.side {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                add(ui, self.width);
            });
            ui.add_space(12.0);
        } else {
            column(ui, width, self.height, |ui| add(ui, width - 8.0));
        }
    }
}

/// A list that scrolls by itself in the bottom panel. In the side column the whole page scrolls,
/// so there it is simply as long as it is.
pub(super) fn own_scroll(
    ui: &mut egui::Ui,
    salt: &str,
    side: bool,
    add: impl FnOnce(&mut egui::Ui),
) {
    if side {
        add(ui);
        return;
    }
    egui::ScrollArea::vertical()
        .id_salt(salt)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .auto_shrink([false, false])
        .show(ui, add);
}

/// Compact 22px header strip above the bottom inspector's body.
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
    let tabs_w = strip_layout(width).tabs_w;
    let tabs_rect = Rect::from_min_size(strip_rect.min, Vec2::new(tabs_w, STRIP_H));
    context_tabs(ui, tabs_rect, state);

    // Beside the tabs: which face of the clip (Look / Motion), then the Ranges & Mod switch and
    // the level and pulse controls that go with it.
    let strip = strip_layout(width);
    let gap = strip.gap;
    let mut left = tabs_rect.right() + gap;
    if state.detail_tab == DetailTab::Clip && clip.is_some() && strip.pages_w > 0.0 {
        let pages_rect = Rect::from_min_size(
            Pos2::new(left, strip_rect.top()),
            Vec2::new(strip.pages_w, STRIP_H),
        );
        left = pages_rect.right() + gap;
        if strip.plan.paged {
            page_tabs(ui, pages_rect, state, "Controls");
        } else {
            let on_motion = state.detail_page == DetailPage::Motion;
            if let Some(index) = widgets::segmented(
                ui,
                pages_rect,
                "detail_page",
                &["Look", "Motion"],
                Some(usize::from(on_motion)),
                &[
                    "what the clip draws: controls, effect device chain, transition and follow action",
                    "where the clip sits on the stage, and how the beat moves it",
                ],
            ) {
                state.detail_page = if index == 1 {
                    DetailPage::Motion
                } else {
                    DetailPage::Parameters
                };
            }
        }
    }
    let on_motion_page =
        state.detail_page == DetailPage::Motion && !strip.plan.motion_inline();
    let reactive_w = strip.reactive_w;
    if state.detail_tab == DetailTab::Clip
        && let Some(clip) = clip
        && strip.reactive_w > 0.0
        && !on_motion_page
    {
        let reactive_rect = Rect::from_min_size(
            Pos2::new(left, strip_rect.top()),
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
            REACTIVE_TIP,
        ) {
            state.show_reactive_ranges = !state.show_reactive_ranges;
        }

        let right_spare = strip.right_spare;
        if state.show_reactive_ranges && strip.levels_fit() {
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
                theme::DIM,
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
        // No controls on the right: name the clip the panel is about instead.
        let badge = Rect::from_min_max(
            Pos2::new((left + 4.0).min(strip_rect.right()), strip_rect.top()),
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

/// How the context strip divides its width, so the strip and the columns under it agree on
/// whether the level and pulse controls are up there or in the controls column.
struct StripLayout {
    plan: DetailPlan,
    gap: f32,
    tabs_w: f32,
    /// The Look / Motion switch, or 0 when both are on screen.
    pages_w: f32,
    /// The Ranges & Mod switch, or 0 when there is no room for it.
    reactive_w: f32,
    /// What is left to the right of the Ranges & Mod switch.
    right_spare: f32,
}

impl StripLayout {
    fn levels_fit(&self) -> bool {
        self.reactive_w > 0.0 && self.right_spare >= 192.0
    }
}

fn strip_layout(width: f32) -> StripLayout {
    let plan = detail_plan(width);
    let compact = width < 640.0;
    let gap = if compact { 8.0 } else { 10.0 };
    let tabs_w = (if compact { 184.0_f32 } else { 216.0 }).min(width);
    let mut spare = width - tabs_w - gap;
    let pages_want = match (plan.motion_inline(), plan.paged, compact) {
        (true, _, _) => 0.0,
        (false, false, _) => 128.0,
        (false, true, false) => 204.0,
        (false, true, true) => 186.0,
    };
    let pages_w = if spare >= pages_want { pages_want } else { 0.0 };
    if pages_w > 0.0 {
        spare -= pages_w + gap;
    }
    let reactive_want = if compact { 124.0 } else { 136.0 };
    let reactive_w = if spare >= reactive_want { reactive_want } else { 0.0 };
    StripLayout {
        plan,
        gap,
        tabs_w,
        pages_w,
        reactive_w,
        right_spare: spare - reactive_w - gap,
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
        no_clip(ui);
        return;
    };

    egui::ScrollArea::horizontal()
        .id_salt("detail_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let strip_w = ui.available_width();
            let strip_has_ranges = strip_layout(strip_w).levels_fit();
            let height = ui.available_height();
            let plan = detail_plan(strip_w);
            let page = state.detail_page;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                column(ui, plan.clip, height, |ui| {
                    clip_column(ui, state, clip, plan, out);
                });
                if page == DetailPage::Motion && !plan.motion_inline() {
                    motion::draw(ui, model, clip, plan.motion_page(), height, out);
                    return;
                }
                if !plan.paged || page == DetailPage::Parameters {
                    column_area(ui, plan.params, height, |ui| {
                        params_column(ui, state, model, clip, !strip_has_ranges, false, out);
                    });
                }
                if !plan.paged || page == DetailPage::Effects {
                    column_area(ui, plan.effects, height, |ui| {
                        effects_column(ui, clip, plan.effects, false, out);
                    });
                    column(ui, plan.last, height, |ui| {
                        last_column(ui, model, clip, plan.last, out);
                    });
                }
                if plan.motion_inline() {
                    motion::draw(ui, model, clip, plan.motion, height, out);
                }
            });
        });
}

/// One fixed-width column of the panel: exactly `width` x `height`, so a control that is too
/// wide is cut off in its own column instead of pushing the next ones out of the panel.
pub(super) fn column_area(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    add: impl FnOnce(&mut egui::Ui),
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let place = (rect.left() - ui.min_rect().left()).round() as i32;
    let mut column = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("column", place))
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    column.shrink_clip_rect(rect.expand2(Vec2::new(3.0, 0.0)));
    column.spacing_mut().item_spacing.y = 4.0;
    add(&mut column);
}

/// A [`column_area`] that scrolls when the panel is too low for it.
pub(super) fn column(ui: &mut egui::Ui, width: f32, height: f32, add: impl FnOnce(&mut egui::Ui)) {
    column_area(ui, width, height, |ui| {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(width);
                add(ui);
            });
    });
}

/// A small text button at the right end of a heading row: "Reset".
pub(super) fn heading_action(
    ui: &mut egui::Ui,
    row: Rect,
    id: &str,
    label: &str,
    ink: Color32,
    tip: &str,
) -> bool {
    let width = label.len() as f32 * 6.2 + 10.0;
    let area = Rect::from_min_size(
        Pos2::new(row.right() - width, row.top() - 2.0),
        Vec2::new(width, row.height() + 3.0),
    );
    widgets::ghost_button(ui, area, id, label, ink, false)
        .on_hover_text(tip)
        .clicked()
}

pub(super) fn heading(ui: &mut egui::Ui, text: &str) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 13.0), Sense::hover());
    caption(ui.painter(), rect.min, text);
    rect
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
    let inner_w = column_width - 4.0;
    let field_w = inner_w;
    ui.spacing_mut().interact_size.y = ROW;
    ui.spacing_mut().button_padding = Vec2::new(7.0, 2.0);
    let is_media = MediaKind::of(&clip.visualizer) != MediaKind::None;
    let id = clip.id;
    heading(ui, "CLIP");
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let pic_w = if plan.paged { 72.0 } else { 80.0 };
        let pic_h = if plan.paged { 40.0 } else { 45.0 };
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
                        MediaKind::File => "Video / Image File",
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
                        let seed_w = (right_w - 28.0).max(40.0);
                        if ui
                            .add_sized(
                                Vec2::new(seed_w, ROW),
                                egui::DragValue::new(&mut seed).speed(1.0).prefix("seed "),
                            )
                            .on_hover_text("the seed fixes the look; a preset carries it")
                            .changed()
                        {
                            out.push(Command::SetSeed { clip: id, seed });
                        }
                        let (dice, _) =
                            ui.allocate_exact_size(Vec2::new(24.0, ROW), Sense::hover());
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
                        theme::FAINT,
                    );
                    pal_resp.on_hover_text(format!("Palette {}: {pal_name}", pal_idx + 1));
                }
            },
        );
    });

    // Visual 8-palette color swatch strip (hidden for media clips that ignore palettes).
    if !is_media {
        let (pal_row, _) = ui.allocate_exact_size(Vec2::new(inner_w, 14.0), Sense::hover());
        let gap = 6.0;
        let sw_w = ((pal_row.width() - gap * 7.0) / 8.0).max(12.0);
        for (i, &(c0, c1, c2, name)) in theme::PALETTE_SWATCHES.iter().enumerate() {
            let hit = Rect::from_min_size(
                Pos2::new(pal_row.left() + i as f32 * (sw_w + gap), pal_row.top()),
                Vec2::new(sw_w, pal_row.height()),
            );
            let resp = ui
                .interact(
                    hit.expand2(Vec2::new(gap * 0.5, 0.0)),
                    ui.scope_id().with(("pal_swatch", id, i)),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(format!("Palette {}: {name}", i + 1));
            // One chip per palette: its three colours side by side, rounded only at the ends.
            let sw = hit.shrink2(Vec2::new(0.0, 2.0));
            let third = sw.width() / 3.0;
            let left = egui::CornerRadius { nw: 2, sw: 2, ne: 0, se: 0 };
            let right = egui::CornerRadius { nw: 0, sw: 0, ne: 2, se: 2 };
            for (part, (color, corners)) in
                [(c0, left), (c1, egui::CornerRadius::ZERO), (c2, right)].into_iter().enumerate()
            {
                let x = sw.left() + third * part as f32;
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        Pos2::new(x, sw.top()),
                        Pos2::new((x + third + 0.5).min(sw.right()), sw.bottom()),
                    ),
                    corners,
                    color,
                );
            }
            // The outline goes around the chip, so it never covers the colours it marks.
            let active = usize::from(clip.params.palette) == i;
            let outline = if active {
                theme::TEXT
            } else if resp.hovered() {
                theme::DIM
            } else {
                // Enough to close the chips whose colours are nearly the panel's.
                theme::SELECTED
            };
            ui.painter().rect_stroke(
                sw.expand(1.0),
                3.0,
                Stroke::new(1.0, outline),
                StrokeKind::Outside,
            );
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

    // Where it sits and how it moves, in a line: the controls are one click away on Motion.
    if !plan.motion_inline() {
        let (row, _) = ui.allocate_exact_size(Vec2::new(inner_w, ROW), Sense::hover());
        let on = state.detail_page == DetailPage::Motion;
        if motion::summary_button(ui, row, clip, on) {
            state.detail_page = if on {
                DetailPage::Parameters
            } else {
                DetailPage::Motion
            };
        }
    }

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let save_w = 48.0;
        ui.add(
            egui::TextEdit::singleline(&mut state.preset_name)
                .hint_text("save look as…")
                .desired_width((field_w - save_w - 4.0).max(60.0)),
        );
        if ui
            .add_sized(Vec2::new(save_w, ROW), egui::Button::new("Save"))
            .on_hover_text("keep this look (visualizer, parameters, seed) in the browser")
            .clicked()
        {
            out.push(Command::SavePreset {
                name: state.preset_name.clone(),
            });
            state.preset_name.clear();
        }
    });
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
                    "path to a video or image file",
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
                    .on_hover_text(
                        "Pick a video or image file (.mp4 / .mov / .mkv / .webm / .png / .jpg / .webp)",
                    )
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
    side: bool,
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
    let title = heading(
        ui,
        if reactive { "VISUAL CONTROLS · RANGES & MOD" } else { "VISUAL CONTROLS" },
    );
    if width >= 440.0 {
        clipped_text(
            ui.painter(),
            Rect::from_min_max(Pos2::new(title.left() + 190.0, title.top()), title.max),
            Align2::RIGHT_TOP,
            "Shift: fine · double-click: reset",
            theme::tiny(),
            theme::alpha(theme::FAINT, 0.7),
        );
    }
    if reactive && inline_level_controls {
        let row_w = width.max(160.0);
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
            theme::DIM,
            "how hard the beat pushes parameters at this intensity level",
        ) {
            out.push(Command::SetPulseDepth {
                clip: id,
                level,
                depth,
            });
        }
    }
    ui.spacing_mut().item_spacing.y = 3.0;

    let labels = param_labels(&clip.visualizer);
    let param_count: usize = if is_classic_four_param(&labels) { 4 } else { 8 };
    let two = width >= if param_count == 4 { 720.0 } else { 480.0 };
    let row_width = if two { (width - 10.0) * 0.5 } else { width };
    let row_h = if param_count == 4 && !two { 28.0 } else { ROW };
    ui.spacing_mut().interact_size.y = row_h;

    let mut row = |ui: &mut egui::Ui, index: usize| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().interact_size = Vec2::new(0.0, row_h);
            ui.spacing_mut().button_padding = Vec2::new(2.0, 1.0);
            ui.style_mut().drag_value_text_style = egui::TextStyle::Small;
            let pm = clip.param_mods[index];
            let live_mod = if pm.source == AudioModSource::None {
                None
            } else {
                let sig = status_mod_signal(&status, pm.source);
                Some((clip.params.p[index] + pm.amount * sig).clamp(0.0, 1.0))
            };

            let range = clip.ranges[slot][index];
            let cell_w = 36.0;
            let extra_w = if reactive { (cell_w + 4.0) * 3.0 } else { 0.0 };
            let track_w = (row_width - extra_w).max(56.0);
            let (track_rect, _) = ui.allocate_exact_size(Vec2::new(track_w, row_h), Sense::hover());
            let def_val = param_default(&clip.visualizer, index);
            let dragged_param = param_track(
                ui,
                track_rect,
                ("param_track", id, index),
                labels[index],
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
                return;
            }

            // Per-parameter audio modulation routing button (`~` or `LOW`/`MID`/`HI`/`RMS`/`BRT`/`ONS`/`BEAT`).
            let mod_w = cell_w;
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
                    Vec2::new(cell_w, row_h),
                    egui::DragValue::new(&mut lo)
                        .speed(0.005)
                        .range(0.0..=1.0)
                        .fixed_decimals(2),
                )
                .on_hover_text("lowest value at this intensity level");
            let b = ui
                .add_sized(
                    Vec2::new(cell_w, row_h),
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
            ui.spacing_mut().item_spacing.x = 10.0;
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
        own_scroll(ui, "params_scroll", side, |ui| {
            for index in 0..param_count {
                row(ui, index);
            }
        });
    }
    if param_count == 4 {
        ui.label(
            egui::RichText::new("Datamosh, Bloom and RGB Split are in the device chain")
                .font(theme::tiny())
                .color(theme::FAINT),
        );
    }
}

pub(super) fn status_mod_signal(status: &crate::core::Status, source: AudioModSource) -> f32 {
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
    label: &str,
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

    let readout = format_param_value(visualizer, index, eff_val);
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "{label}: {readout}  (pos {:.0}% inside {:.2}..{:.2})\nDrag left/right · Shift+drag for fine control · Double-click to reset ({:.0}%)",
            value * 100.0,
            lo_c,
            hi_c,
            default_value * 100.0
        ));
    let painter = ui.painter();
    let hot = response.hovered() || response.dragged();
    let inner_left = rect.left();
    let inner_w = rect.width().max(1.0);
    let to_x = |t: f32| inner_left + inner_w * t.clamp(0.0, 1.0);
    widgets::fader_body(painter, rect, eff_val, hot, theme::DIM);

    // The range this intensity level allows, as a rail along the top.
    if span < 0.999 {
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(to_x(lo_c), rect.top()),
                Pos2::new(to_x(hi_c).max(to_x(lo_c) + 2.0), rect.top() + 2.0),
            ),
            0.0,
            theme::PURPLE,
        );
    }
    // Where audio modulation has it right now.
    if let Some(mod_pos) = live_mod {
        let (from, to) = (to_x(eff_val), to_x(map_in_range(mod_pos)));
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(from.min(to), rect.top()),
                Pos2::new(from.max(to).max(from.min(to) + 1.5), rect.bottom()),
            ),
            0.0,
            theme::alpha(theme::AMBER, 0.28),
        );
        painter.vline(to, rect.y_range(), Stroke::new(1.5, theme::AMBER));
    }
    widgets::fader_text(painter, rect, label, &readout);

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
fn effects_column(
    ui: &mut egui::Ui,
    clip: &Clip,
    width: f32,
    side: bool,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    heading(ui, "DEVICE CHAIN");

    // One switch per effect, on a fixed grid so each keeps its place.
    let gap = 3.0;
    let columns = (((width + gap) / (48.0 + gap)).floor() as usize).clamp(3, 5);
    let cell = Vec2::new(((width + gap) / columns as f32) - gap, 20.0);
    let rows = widgets::ALL_EFFECTS.len().div_ceil(columns) as f32;
    let (grid, _) =
        ui.allocate_exact_size(Vec2::new(width, rows * (cell.y + gap) - gap), Sense::hover());
    for (index, &kind) in widgets::ALL_EFFECTS.iter().enumerate() {
        let at = Vec2::new((index % columns) as f32, (index / columns) as f32);
        let rect = Rect::from_min_size(grid.min + at * (cell + Vec2::splat(gap)), cell);
        let slot = clip.effects.iter().position(|slot| slot.kind == kind);
        if fx_chip(ui, rect, kind, slot.is_some()).clicked() {
            out.push(match slot {
                Some(index) => Command::RemoveEffect { clip: id, index },
                None => Command::AddEffect { clip: id, kind },
            });
        }
    }
    ui.add_space(2.0);

    // Framed Ableton device cards for active effects.
    own_scroll(ui, "effects_scroll", side, |ui| {
            if clip.effects.is_empty() {
                let empty =
                    Rect::from_min_size(ui.cursor().min, Vec2::new(width, 42.0));
                let _ = ui.allocate_rect(empty, Sense::hover());
                ui.painter().rect_filled(empty, 4.0, theme::SLOT);
                ui.painter().text(
                    empty.center(),
                    Align2::CENTER_CENTER,
                    "No effects on this clip",
                    theme::small(),
                    theme::FAINT,
                );
                return;
            }
            let card_w = width.max(120.0);
            for (index, slot) in clip.effects.iter().enumerate() {
                let is_mosh = slot.kind == EffectKind::Mosh;
                let accent = if is_mosh { theme::AMBER } else { theme::PURPLE };
                let card_h = 66.0;
                let (card_rect, _) =
                    ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                ui.painter().rect_filled(card_rect, theme::RADIUS, theme::RAISED);

                // Device header strip.
                let hdr = Rect::from_min_size(card_rect.min, Vec2::new(card_w, 20.0));
                // The device's lamp.
                ui.painter()
                    .circle_filled(Pos2::new(hdr.left() + 10.0, hdr.center().y), 3.0, accent);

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
                        widgets::up_icon(
                            ui.painter(),
                            up_rect,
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
                        widgets::down_icon(
                            ui.painter(),
                            down_rect,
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
                    Pos2::new(hdr.left() + 19.0, hdr.top()),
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
                widgets::close_icon(
                    ui.painter(),
                    rm_rect,
                    if rm.hovered() { theme::DANGER } else { theme::DIM },
                );
                if rm.clicked() {
                    out.push(Command::RemoveEffect { clip: id, index });
                }

                // Body: full-width stacked bars (`Mix` and the device's named parameter) so labels and `%` never collide.
                let pad = 5.0;
                let bar_w = (card_w - pad * 2.0).max(60.0);
                let bar_h = 18.0;
                let amt_rect = Rect::from_min_size(
                    Pos2::new(card_rect.left() + pad, hdr.bottom() + 2.0),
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
                    accent,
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


            }
        });
}

/// One effect's switch: lit in its colour (amber: the mosh, violet: the rest) while it is on.
fn fx_chip(ui: &mut egui::Ui, rect: Rect, kind: EffectKind, on: bool) -> egui::Response {
    let response = ui
        .interact(rect, ui.scope_id().with(("fx_chip", kind as u32)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{}: {}",
            widgets::fx_name(kind),
            widgets::fx_description(kind)
        ));
    let (ink, dim) = if kind == EffectKind::Mosh {
        (theme::AMBER, theme::AMBER_DIM)
    } else {
        (theme::TEXT, theme::PURPLE_DIM)
    };
    let fill = if on { dim } else { widgets::button_fill(&response, theme::RAISED) };
    ui.painter().rect_filled(rect, theme::RADIUS - 1.0, fill);
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        widgets::fx_short_label(kind),
        theme::tiny(),
        if on { ink } else { theme::DIM },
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

    ui.spacing_mut().interact_size.y = ROW;
    ui.spacing_mut().button_padding = Vec2::new(7.0, 2.0);
    let title = heading(ui, "TRANSITION IN");
    if following_default {
        ui.painter().text(
            title.right_top(),
            Align2::RIGHT_TOP,
            "show default",
            theme::tiny(),
            theme::FAINT,
        );
        ui.interact(title, ui.scope_id().with("clip_tr_default_badge"), Sense::hover())
            .on_hover_text(
                "Inheriting show default transition (set on the Master tab).\nClick any type or drag beats below to override for this clip.",
            );
    } else if session.use_default_transition
        && heading_action(
            ui,
            title,
            "clip_tr_reset",
            "Use default",
            theme::AMBER,
            "This clip has its own transition. Click to follow the show default again",
        )
    {
        out.push(Command::UseDefaultTransition { clip: id });
    }

    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ROW), Sense::hover());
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
        .add_sized(
            Vec2::new(width, ROW),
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
    ui.add_space(8.0);
    heading(ui, "THEN");
    let current = FOLLOWS
        .iter()
        .find(|(action, _, _)| *action == clip.follow)
        .map_or("Stay", |(_, name, _)| *name);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        egui::ComboBox::from_id_salt("follow")
            .width(width * 0.5 - 2.0)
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
            .add_sized(
                Vec2::new(width * 0.5 - 2.0, ROW),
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
    let hot = response.hovered() || response.dragged();
    widgets::fader_body(painter, rect, value, hot, edge_color);
    let percent = (value.clamp(0.0, 1.0) * 100.0).round() as u32;
    widgets::fader_text(painter, rect, label, &format!("{percent}%"));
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
    } else {
        widgets::button_fill(&response, theme::RAISED)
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