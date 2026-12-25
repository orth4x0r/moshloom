//! The Session view: the clip grid. Columns are layers, rows are scenes.
//!
//! ```text
//! | 1 Visual   x | 2 Visual   x | + |  SCENES        |   the layers: pinned
//! |--------------|--------------|---|----------------|
//! | >  .  .  .   | >  .  .  .   |   | > 1  intro     |   click the left edge: launch
//! |    picture   |    picture   |   |                |   click the picture: select and edit
//! |    tunnel    |    fluid     |   | > 2  verse     |
//! |--------------|--------------|---|----------------|
//! | Normal  100% | Add      80% |   |  stop all      |   the mixer: pinned
//! | M  S  A/B  o | M  S  A/B  o |   |  + scene       |
//! ```
//!
//! A slot is the picture of its clip, as large as the window allows: the rows share the height
//! there is. What a slot is doing is said in one colour: a playing slot has a lit launch edge and
//! an accent frame, a queued one blinks until its bar line, a stopping one blinks red. The same
//! states light the APC mini's pads (`crate::leds`).

use egui::{Align2, Pos2, Rect, Sense, Stroke, StrokeKind, UiBuilder, Vec2};
use mosh_core::{BlendMode, ControlEvent, LaunchQuantize, Layer, LayerKind};

use crate::editor::ui::widgets::Tip;
use crate::editor::model::{Command, EditorModel, MAX_LAYERS, bar_len_at};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, clipped_text};
use crate::editor::ui::{
    DetailTab, DragPayload, EditorUi, UiAction, clip_slot, midi_learn_overlay, thumb_params,
};
use crate::monitor::CrossfaderBus;

/// A row of the grid is at least this tall, and never taller than [`MAX_CELL`]: between the two
/// the scenes share the height of the window.
const MIN_CELL: f32 = 56.0;
const MAX_CELL: f32 = 104.0;
/// The pinned layer header: number, kind, delete.
const HEAD_H: f32 = 36.0;
/// One row of the mixer under the grid, and the gap between two.
const MIXER_ROW: f32 = 24.0;
const MIXER_GAP: f32 = 4.0;
const ADD: f32 = 30.0;
const LAUNCH: f32 = 30.0;
/// A launch button is the left end of its card: rounded there, square where the card goes on.
const LAUNCH_CORNERS: egui::CornerRadius = egui::CornerRadius {
    nw: theme::RADIUS as u8,
    sw: theme::RADIUS as u8,
    ne: 0,
    se: 0,
};
/// A column is never narrower than this: below it a clip's name is a few letters and the
/// header's pickers cannot say what they are. Only with more layers than fit at this width do
/// the layer columns scroll sideways.
pub const MIN_COLUMN: f32 = 104.0;
const MAX_COLUMN: f32 = 240.0;
/// A column at least this wide has its header on two rows; a narrower one stacks it on three.
pub const TWO_ROW_COLUMN: f32 = 150.0;
/// A view at least this wide always has the wide scene column.
const WIDE_VIEW: f32 = 680.0;
/// The scene column with room for a scene's name, and with the launch button and a short name.
const WIDE_SCENES: f32 = 148.0;
const NARROW_SCENES: f32 = 104.0;

/// The scene column's width beside `layers` layers in a view `width` wide: room for a scene's
/// name, unless that would push the layer columns under [`TWO_ROW_COLUMN`].
pub fn scene_width(width: f32, layers: usize, can_add: bool) -> f32 {
    let left = layers_width(width, WIDE_SCENES, can_add);
    if width >= WIDE_VIEW || left / layers.max(1) as f32 >= TWO_ROW_COLUMN {
        WIDE_SCENES
    } else {
        NARROW_SCENES
    }
}

/// What a view `width` wide has for its layer columns beside a scene column `scenes` wide.
fn layers_width(width: f32, scenes: f32, can_add: bool) -> f32 {
    width - scenes - if can_add { ADD } else { 0.0 } - 8.0
}

/// The width of a session column for `layers` layers in a view `width` wide: the layers share
/// what the scene column leaves, so that all of them are in view whenever each can have
/// [`MIN_COLUMN`].
pub fn column_width(width: f32, layers: usize, can_add: bool) -> f32 {
    let scenes = scene_width(width, layers, can_add);
    (layers_width(width, scenes, can_add) / layers.max(1) as f32)
        .clamp(MIN_COLUMN, MAX_COLUMN)
}

/// The height of a row of clips when `scenes` of them have `height` to share.
pub fn cell_height(height: f32, scenes: usize) -> f32 {
    (height / scenes.max(1) as f32).floor().clamp(MIN_CELL, MAX_CELL)
}

/// The height of the mixer under columns `column` wide: a narrow one gives the blend picker and
/// the opacity a row each.
fn mixer_height(column: f32) -> f32 {
    let rows = if column >= TWO_ROW_COLUMN { 2.0 } else { 3.0 };
    MIXER_ROW * rows + MIXER_GAP * (rows + 1.0)
}

/// The height of a layer header in a Timeline lane `column` wide.
pub fn header_height(column: f32) -> f32 {
    if column >= TWO_ROW_COLUMN { 66.0 } else { 96.0 }
}

/// Blend modes: the name, and the short one a narrow header shows.
const BLENDS: [(BlendMode, &str, &str); 6] = [
    (BlendMode::Normal, "Normal", "Normal"),
    (BlendMode::Replace, "Replace", "Repl"),
    (BlendMode::Add, "Add", "Add"),
    (BlendMode::Screen, "Screen", "Screen"),
    (BlendMode::Multiply, "Multiply", "Mult"),
    (BlendMode::LumaKey, "Luma key", "Luma"),
];

/// Where a layer header's six controls go.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderRects {
    /// The layer's number.
    pub badge: Rect,
    /// The kind picker.
    pub kind: Rect,
    /// The stop button.
    pub stop: Rect,
    /// The delete layer (`×`) button.
    pub remove: Rect,
    /// The blend picker.
    pub blend: Rect,
    /// The opacity bar.
    pub opacity: Rect,
}

impl HeaderRects {
    pub fn all(&self) -> [Rect; 6] {
        [
            self.badge,
            self.kind,
            self.stop,
            self.remove,
            self.blend,
            self.opacity,
        ]
    }
}

/// Lay a layer header's controls out in `rect`. A column of [`TWO_ROW_COLUMN`] or more gets
/// two rows, a narrower one three, so that four layers fit beside the browser on a laptop:
///
/// ```text
/// | 1 | Visualizer  v | [] | × |        | 1 | Visual     v |     number, kind
/// | Normal        v | 100%     |        | Luma key       v |     blend
///                                       | 100%   | [] | × |     opacity, stop, delete
/// ```
///
/// The number, stop, delete and (on two rows) opacity controls have fixed widths; the pickers
/// take what is left of their row, so nothing is ever pushed out of the column.
pub fn header_layout(rect: Rect) -> HeaderRects {
    const ROW: f32 = 26.0;
    const GAP: f32 = 3.0;
    const V_GAP: f32 = 4.0;
    const BADGE: f32 = 20.0;
    const OPACITY: f32 = 50.0;
    let inner = rect.shrink2(Vec2::new(4.0, 5.0));
    let row = |index: f32, left: f32, right: f32| {
        Rect::from_min_max(
            Pos2::new(left, inner.top() + (ROW + V_GAP) * index),
            Pos2::new(right.max(left), inner.top() + (ROW + V_GAP) * index + ROW),
        )
    };
    let badge = row(0.0, inner.left(), inner.left() + BADGE);
    if rect.width() < TWO_ROW_COLUMN - 2.0 {
        let btn = 20.0;
        let remove = row(2.0, inner.right() - btn, inner.right());
        let stop = row(2.0, remove.left() - GAP - btn, remove.left() - GAP);
        return HeaderRects {
            badge,
            kind: row(0.0, badge.right() + GAP, inner.right()),
            stop,
            remove,
            blend: row(1.0, inner.left(), inner.right()),
            opacity: row(2.0, inner.left(), stop.left() - GAP),
        };
    }
    let btn = 22.0;
    let remove = row(0.0, inner.right() - btn, inner.right());
    let stop = row(0.0, remove.left() - GAP - btn, remove.left() - GAP);
    let kind = row(0.0, badge.right() + GAP, stop.left() - GAP);
    let opacity = row(1.0, inner.right() - OPACITY, inner.right());
    let blend = row(1.0, inner.left(), opacity.left() - GAP);
    HeaderRects {
        badge,
        kind,
        stop,
        remove,
        blend,
        opacity,
    }
}

/// A Session column's controls: number, kind and delete in its header at the top, blend, opacity
/// and stop in its mixer strip at the bottom (which also gets the mute, solo and A/B buttons, see
/// [`mix_buttons`]).
pub fn column_layout(head: Rect, mixer: Rect) -> HeaderRects {
    let inner = head.shrink2(Vec2::new(4.0, 5.0));
    let badge = inner.with_max_x(inner.left() + 22.0);
    let strip = mixer.shrink2(Vec2::new(4.0, MIXER_GAP));
    let row = |index: f32| {
        Rect::from_min_size(
            strip.min + Vec2::new(0.0, (MIXER_ROW + MIXER_GAP) * index),
            Vec2::new(strip.width(), MIXER_ROW),
        )
    };
    let (blend, mut opacity, last) = if head.width() >= TWO_ROW_COLUMN - 2.0 {
        let half = ((strip.width() - 3.0) * 0.5).floor();
        (
            row(0.0).with_max_x(strip.left() + half),
            row(0.0).with_min_x(strip.left() + half + 3.0),
            row(1.0),
        )
    } else {
        (row(0.0), row(1.0), row(2.0))
    };
    // Under this a header has no room for "Visual" and a delete button both: delete then sits at
    // the end of the opacity's row.
    let mut kind = inner.with_min_x(badge.right() + 3.0);
    let remove = if head.width() >= 130.0 {
        let remove = inner.with_min_x(inner.right() - 22.0);
        kind.max.x = remove.left() - 1.0;
        remove
    } else {
        let remove = opacity.with_min_x(opacity.right() - 20.0);
        opacity.max.x = remove.left() - 3.0;
        remove
    };
    HeaderRects {
        badge,
        kind,
        stop: mix_buttons(last)[3],
        remove,
        blend,
        opacity,
    }
}

/// Mute, solo, A/B and stop: four equal buttons across a mixer row.
fn mix_buttons(row: Rect) -> [Rect; 4] {
    const GAP: f32 = 3.0;
    let width = (row.width() - GAP * 3.0) / 4.0;
    std::array::from_fn(|i| {
        Rect::from_min_size(
            row.min + Vec2::new((width + GAP) * i as f32, 0.0),
            Vec2::new(width, row.height()),
        )
    })
}

/// What a layer header actually drew, for the layout tests: the column and the rectangle each
/// control ended up in (a picker reports its own, which is where a too-long label would show).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeaderDrawn {
    pub layer: usize,
    pub column: Rect,
    pub planned: HeaderRects,
    pub kind: Rect,
    pub blend: Rect,
}

/// The text width "queued · 16b" needs, in the small face.
const QUEUED_LABEL: f32 = 76.0;

/// A layer kind's short name, for a header too narrow for the long one.
fn kind_short(kind: LayerKind) -> &'static str {
    match kind {
        LayerKind::Visualizer => "Visual",
        LayerKind::Overlay => "Video",
        LayerKind::Adjustment => "Adjust",
        LayerKind::Mask => "Mask",
    }
}

/// The opacity control: a thin bar that fills with the value and carries the percentage. Drag
/// sideways to change it (a pixel is a percent), double-click for 100%.
///
/// When `gated` is true (Autopilot on Layer 2+ at Energy Level 1), renders a subtle amber/dim
/// `"gated"` badge inside the opacity area with an explanatory tooltip.
fn opacity_bar(
    ui: &mut egui::Ui,
    rect: Rect,
    layer: usize,
    opacity: f32,
    gated: bool,
) -> Option<f32> {
    let tip = if gated {
        "Gated by Autopilot energy (Level 1) — Layer 2+ swells on builds, drops, and Level 2+"
            .to_string()
    } else {
        format!(
            "opacity {:.0}%\ndrag left or right, double-click for 100%",
            opacity * 100.0
        )
    };
    let response = ui
        .interact(rect, ui.scope_id().with(("opacity", layer)), Sense::click_and_drag())
        .tip(tip);
    let painter = ui.painter();
    let hot = response.hovered() || response.dragged();
    widgets::fader_body(
        painter,
        rect,
        opacity,
        hot,
        if gated { theme::AMBER } else { theme::DIM },
    );
    if gated {
        painter.rect_stroke(
            rect,
            theme::RADIUS,
            Stroke::new(1.0, theme::alpha(theme::AMBER, 0.55)),
            StrokeKind::Inside,
        );
        if rect.width() >= 86.0 {
            let pill_w = 38.0;
            let pill = Rect::from_min_max(
                Pos2::new(rect.right() - pill_w - 2.0, rect.top() + 4.0),
                Pos2::new(rect.right() - 2.0, rect.bottom() - 4.0),
            );
            let pct_rect = Rect::from_min_max(rect.min, Pos2::new(pill.left() - 2.0, rect.bottom()));
            painter.text(
                pct_rect.center(),
                Align2::CENTER_CENTER,
                format!("{:.0}%", opacity * 100.0),
                theme::small(),
                theme::DIM,
            );
            painter.rect_filled(pill, 3.0, theme::alpha(theme::AMBER_DIM, 0.85));
            painter.text(
                pill.center(),
                Align2::CENTER_CENTER,
                "gated",
                egui::FontId::proportional(10.0),
                theme::AMBER,
            );
        } else {
            let top_center = Pos2::new(rect.center().x, rect.top() + 6.5);
            painter.text(
                top_center,
                Align2::CENTER_CENTER,
                format!("{:.0}%", opacity * 100.0),
                egui::FontId::proportional(10.0),
                theme::DIM,
            );
            let pill = Rect::from_min_max(
                Pos2::new(rect.left() + 3.0, rect.top() + 13.0),
                Pos2::new(rect.right() - 3.0, rect.bottom() - 2.0),
            );
            painter.rect_filled(pill, 2.5, theme::alpha(theme::AMBER_DIM, 0.85));
            painter.text(
                pill.center(),
                Align2::CENTER_CENTER,
                "gated",
                egui::FontId::proportional(9.5),
                theme::AMBER,
            );
        }
    } else {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            format!("{:.0}%", opacity * 100.0),
            theme::small(),
            theme::TEXT,
        );
    }
    if response.double_clicked() {
        return Some(1.0);
    }
    let delta = response.drag_delta().x;
    (response.dragged() && delta != 0.0).then(|| (opacity + delta / 100.0).clamp(0.0, 1.0))
}

/// Remaining beats and progress (0..1) until the next quantized launch boundary.
fn queue_countdown(model: &EditorModel) -> Option<(f32, f32)> {
    let status = model.status();
    let beats_per_bar =
        bar_len_at(&model.project().arrangement.sig_map, status.ppq).max(1.0) as f32;
    let bar_phase = status.bar_phase.clamp(0.0, 0.999_9);
    let beat_in_bar = bar_phase * beats_per_bar;
    match model.project().session.quantize {
        LaunchQuantize::None => None,
        LaunchQuantize::Beat => {
            let phase = beat_in_bar.fract();
            Some(((1.0 - phase).max(0.0), phase))
        }
        LaunchQuantize::Bar => Some(((beats_per_bar - beat_in_bar).max(0.0), bar_phase)),
        LaunchQuantize::Phrase => {
            let bar_in_phrase = status.bar.rem_euclid(4) as f32;
            let total = beats_per_bar * 4.0;
            let elapsed = bar_in_phrase * beats_per_bar + beat_in_bar;
            Some(((total - elapsed).max(0.0), (elapsed / total).clamp(0.0, 1.0)))
        }
    }
}

/// Blink phase for queued slots: steady `true` in Calm / Reduced Motion mode, else 0.4 s pulse.
fn blink(ui: &egui::Ui, reduced_motion: bool) -> bool {
    if reduced_motion {
        return true;
    }
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(200));
    ui.input(|input| (input.time * 2.5).fract() < 0.5)
}

/// A layer's controls: its number, kind, blend, opacity, stop and delete (`×`) button, in `rect`.
///
/// Shared by the Session columns and the Arrangement lane headers, so a layer is edited the same
/// way in both views. Every control is given its rectangle by [`header_layout`] (a lane) or
/// [`column_layout`] (a column) and stays in it: a picker's label is shortened, then truncated,
/// never allowed to push the control beside it out of the column.
pub(super) fn layer_header(
    ui: &mut egui::Ui,
    rect: Rect,
    index: usize,
    layer: &Layer,
    model: &EditorModel,
    state: &mut EditorUi,
    out: &mut Vec<Command>,
) {
    let rects = header_layout(rect);
    let kind = layer_identity(ui, rect, rects, index, layer, model, state, out);
    let blend = layer_mix(ui, rects, index, layer, model, state, out);
    state.header_probe.push(HeaderDrawn {
        layer: index,
        column: rect,
        planned: rects,
        kind,
        blend,
    });
}

/// Which layer this is: its number, kind and delete button, on its own coloured strip. Returns
/// where the kind picker was drawn.
#[allow(clippy::too_many_arguments)]
fn layer_identity(
    ui: &mut egui::Ui,
    rect: Rect,
    rects: HeaderRects,
    index: usize,
    layer: &Layer,
    model: &EditorModel,
    state: &mut EditorUi,
    out: &mut Vec<Command>,
) -> Rect {
    let status = model.status();
    let playing = status.playing.get(index).copied().flatten().is_some();
    let can_delete = model.project().session.layers.len() > 1;
    // The header's own click area goes down first, so the controls on it stay on top of it.
    let header = ui.interact(rect, ui.scope_id().with(("layer_menu", index)), Sense::click());
    if header.clicked() {
        state.selected_layer = index;
    }
    ui.painter().rect_filled(rect, 0.0, theme::PANEL);
    widgets::kind_texture(ui.painter(), rect, layer.kind);
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, Vec2::new(rect.width(), 2.0)),
        0.0,
        theme::alpha(theme::kind_color(layer.kind), if playing { 1.0 } else { 0.4 }),
    );

    let badge_resp = ui
        .interact(rects.badge, ui.scope_id().with(("layer_badge", index)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(format!("Click to inspect Layer {}", index + 1));
    if badge_resp.clicked() {
        state.selected_layer = index;
        state.detail_tab = DetailTab::Layer;
    }
    let selected_layer = state.selected_layer == index;
    ui.painter().rect_filled(
        rects.badge,
        theme::RADIUS,
        if playing {
            theme::ACCENT
        } else if badge_resp.hovered() {
            theme::HOVER
        } else if selected_layer {
            theme::SELECTED
        } else {
            theme::RAISED
        },
    );
    ui.painter().text(
        rects.badge.center(),
        Align2::CENTER_CENTER,
        index + 1,
        theme::small(),
        if playing { theme::ON_ACCENT } else { theme::TEXT },
    );

    let kind_label = if rects.kind.width() >= 104.0 {
        widgets::kind_label(layer.kind)
    } else {
        kind_short(layer.kind)
    };
    let kind_rect = picker(
        ui,
        rects.kind,
        ("kind", index),
        kind_label,
        format!(
            "{}: {}",
            widgets::kind_label(layer.kind),
            widgets::kind_tip(layer.kind)
        ),
        &mut |ui| {
            for kind in widgets::LAYER_KINDS {
                if ui
                    .selectable_label(layer.kind == kind, widgets::kind_label(kind))
                    .tip(widgets::kind_tip(kind))
                    .clicked()
                {
                    out.push(Command::SetLayerKind { layer: index, kind });
                }
            }
        },
    );

    // Delete: quiet until the pointer is on it, and it asks first.
    let del_resp = ui
        .interact(
            rects.remove,
            ui.scope_id().with(("layer_delete", index)),
            Sense::click(),
        )
        .on_hover_cursor(if can_delete {
            egui::CursorIcon::PointingHand
        } else {
            egui::CursorIcon::Default
        })
        .tip(if can_delete {
            format!("Delete Layer {}… (asks for confirmation)", index + 1)
        } else {
            "Cannot delete the last remaining layer".to_string()
        });
    let hot = can_delete && del_resp.hovered();
    if hot {
        ui.painter()
            .rect_filled(rects.remove, theme::RADIUS, theme::DANGER_DIM);
    }
    widgets::close_icon(
        ui.painter(),
        rects.remove,
        match (can_delete, hot) {
            (false, _) => theme::SELECTED,
            (true, true) => theme::DANGER,
            (true, false) => theme::FAINT,
        },
    );
    if can_delete && del_resp.clicked() {
        state.confirm_delete_layer = Some(index);
    }

    // An effect dropped anywhere on the header, its buttons included, is for the whole layer. The
    // buttons lie over the header's own click area, so the pointer is tested against the rect.
    if ui.rect_contains_pointer(rect)
        && let Some(payload) = egui::DragAndDrop::payload::<DragPayload>(ui.ctx())
        && let DragPayload::Effect(kind) = payload.as_ref()
    {
        if model.layer_takes_effect(index) {
            ui.painter().rect_stroke(
                rect,
                theme::RADIUS,
                Stroke::new(2.0, theme::PURPLE),
                StrokeKind::Inside,
            );
        }
        if ui.input(|input| input.pointer.any_released()) {
            egui::DragAndDrop::clear_payload(ui.ctx());
            state.selected_layer = index;
            state.selected_empty_cell = None;
            state.detail_tab = DetailTab::Clip;
            out.push(Command::DropEffectOnLayer {
                layer: index,
                kind: *kind,
            });
        }
    }

    header.context_menu(|ui| {
        if ui.button(format!("Inspect Layer {}", index + 1)).clicked() {
            state.selected_layer = index;
            state.detail_tab = DetailTab::Layer;
            ui.close();
        }
        if ui.button("Stop Layer").clicked() {
            out.push(Command::StopLayer(index));
            ui.close();
        }
        ui.separator();
        if ui
            .add_enabled(can_delete, egui::Button::new(format!("Delete Layer {}…", index + 1)))
            .clicked()
        {
            state.confirm_delete_layer = Some(index);
            ui.close();
        }
    });
    kind_rect
}

/// How a layer lands on the ones below, and its stop button. Returns where the blend picker was
/// drawn.
fn layer_mix(
    ui: &mut egui::Ui,
    rects: HeaderRects,
    index: usize,
    layer: &Layer,
    model: &EditorModel,
    state: &mut EditorUi,
    out: &mut Vec<Command>,
) -> Rect {
    let status = model.status();
    let playing = status.playing.get(index).copied().flatten().is_some();
    let (_, blend_name, blend_short) = BLENDS
        .iter()
        .find(|(mode, _, _)| *mode == layer.blend)
        .copied()
        .unwrap_or(BLENDS[0]);
    let blend_tip = match layer.blend {
        BlendMode::Normal => {
            "Normal (Photoshop): opaque pixels cover layers below; respects alpha and opacity"
        }
        BlendMode::Replace => "Replace: just this layer with no blending (hides layers below)",
        BlendMode::Add => "Add: additive glow over layers below",
        BlendMode::Screen => "Screen: soft lightened blend over layers below",
        BlendMode::Multiply => "Multiply: darkens against layers below",
        BlendMode::LumaKey => "Luma key: dark pixels become transparent",
    };
    let blend_rect = picker(
        ui,
        rects.blend,
        ("blend", index),
        if rects.blend.width() >= 96.0 {
            blend_name
        } else {
            blend_short
        },
        format!("blend: {blend_name}\n{blend_tip}"),
        &mut |ui| {
            for (mode, name, _) in BLENDS {
                if ui.selectable_label(layer.blend == mode, name).clicked() {
                    out.push(Command::SetLayerBlend {
                        layer: index,
                        blend: mode,
                    });
                }
            }
        },
    );

    let gated = model.project().mode == mosh_core::ShowMode::Autopilot
        && index > 0
        && status.level <= 1;
    let next_opacity = opacity_bar(ui, rects.opacity, index, layer.opacity, gated);
    if !midi_learn_overlay(
        ui,
        rects.opacity,
        state,
        model,
        ("layer_opacity", index),
        ControlEvent::SetOpacity {
            layer: index,
            value: 0.0,
        },
        out,
    ) && let Some(opacity) = next_opacity
    {
        state.selected_layer = index;
        out.push(Command::SetLayerOpacity {
            layer: index,
            opacity,
        });
    }

    let stopping = status.stopping & (1 << index.min(7)) != 0;
    let ink = if stopping && blink(ui, state.settings.reduced_motion) {
        theme::DANGER
    } else if playing {
        theme::TEXT
    } else {
        theme::FAINT
    };
    if widgets::icon_button(
        ui,
        rects.stop,
        ("layer_stop", index),
        theme::RAISED,
        ink,
        widgets::stop_icon,
    )
    .tip("Stop this layer at the next launch point")
    .clicked()
    {
        state.selected_layer = index;
        out.push(Command::StopLayer(index));
    }
    blend_rect
}

/// A picker in exactly its rectangle: the button is that wide, and its label is cut to fit.
fn picker(
    ui: &mut egui::Ui,
    area: Rect,
    salt: (&'static str, usize),
    label: &str,
    tip: String,
    list: &mut dyn FnMut(&mut egui::Ui),
) -> Rect {
    ui.scope_builder(UiBuilder::new().max_rect(area).id_salt(salt), |ui| {
        ui.spacing_mut().button_padding = Vec2::new(6.0, 3.0);
        ui.spacing_mut().interact_size.y = area.height();
        egui::ComboBox::from_id_salt(salt)
            .width(area.width())
            .truncate()
            .selected_text(label.to_string())
            .show_ui(ui, |ui| list(ui))
            .response
            .tip(tip)
            .rect
    })
    .inner
}

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let project = model.project();
    let grid = &project.session;
    let status = *model.status();
    let area = ui.max_rect();
    let layers = grid.layers.len();
    let can_add = layers < MAX_LAYERS;
    let add = if can_add { ADD } else { 0.0 };
    let column = column_width(area.width(), layers, can_add);
    let columns_width = column * layers as f32 + add;
    let scenes_w = scene_width(area.width(), layers, can_add);
    let narrow = scenes_w < WIDE_SCENES;

    let mixer_h = mixer_height(column);
    let grid_rect = Rect::from_min_max(
        Pos2::new(area.left(), area.top() + HEAD_H),
        Pos2::new(area.right(), (area.bottom() - mixer_h).max(area.top() + HEAD_H)),
    );
    let scroll_h = grid_rect.height();
    let cell_h = cell_height(scroll_h - 4.0, grid.scenes.len());
    let scenes_x = (area.left() + columns_width).min(area.right() - scenes_w);
    let mut horiz_offset = 0.0_f32;

    // The rows scroll up and down as one. The layer columns scroll sideways on their own when
    // there are more of them than fit, so the scene column (the launch buttons) stays in view.
    ui.scope_builder(UiBuilder::new().max_rect(grid_rect).id_salt("session_grid"), |ui| {
        egui::ScrollArea::vertical()
            .id_salt("session_scroll")
            .max_height(scroll_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let slots_bottom = cell_h * grid.scenes.len() as f32;
                // A few points only where there is more to scroll to, or an empty grid's hint.
                let hint = grid.scenes.is_empty() || project.clips.is_empty();
                let height = slots_bottom + if hint { 32.0 } else { 2.0 };
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
                let columns = Rect::from_min_max(
                    rect.min,
                    Pos2::new(scenes_x - 4.0, rect.top() + slots_bottom.max(scroll_h)),
                );
                ui.scope_builder(UiBuilder::new().max_rect(columns).id_salt("columns"), |ui| {
                    let h_out = egui::ScrollArea::horizontal()
                        .id_salt("session_columns")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(columns_width, columns.height()),
                                Sense::hover(),
                            );
                            let column_x = |layer: usize| rect.left() + column * layer as f32;
                            // The slots.
                            for (scene, row) in grid.scenes.iter().enumerate() {
                                let y = rect.top() + 2.0 + cell_h * scene as f32;
                                for layer in 0..layers {
                                    let cell = Rect::from_min_size(
                                        Pos2::new(column_x(layer), y),
                                        Vec2::new(column - 3.0, cell_h - 3.0),
                                    );
                                    if !ui.is_rect_visible(cell) {
                                        continue;
                                    }
                                    let clip = row.cells.get(layer).copied().flatten();
                                    state.slot_probe.push((layer, scene, cell));
                                    slot(ui, state, model, cell, layer, scene, clip, out);
                                }
                            }
                        });
                    horiz_offset = h_out.state.clamped_offset().x;
                });
                // The scene column.
                for (scene, row) in grid.scenes.iter().enumerate() {
                    let y = rect.top() + 2.0 + cell_h * scene as f32;
                    // The scene's launch button.
                    let button = Rect::from_min_size(
                        Pos2::new(scenes_x, y),
                        Vec2::new(scenes_w - 2.0, cell_h - 3.0),
                    );
                    if !ui.is_rect_visible(button) {
                        continue;
                    }
                    let response =
                        ui.interact(button, ui.scope_id().with(("scene", scene)), Sense::click());
                    let on = (0..layers.min(8)).any(|layer| {
                        status.scene[layer] == Some(scene as u16) && status.playing[layer].is_some()
                    });
                    let queued =
                        (0..layers.min(8)).any(|layer| status.queued[layer] == Some(scene as u16));
                    let selected = model.selected_scene() == Some(scene);
                    ui.painter().rect_filled(
                        button,
                        theme::RADIUS,
                        widgets::button_fill(&response, theme::RAISED),
                    );
                    let launch = Rect::from_min_size(button.min, Vec2::new(LAUNCH, button.height()));
                    // The slots' colours: teal is playing, amber is waiting for its launch point.
                    // A scene that is both (some of its clips play already) blinks between them.
                    let (fill, ink) = if queued && blink(ui, state.settings.reduced_motion) {
                        (theme::AMBER, theme::ON_ACCENT)
                    } else if on {
                        (theme::ACCENT, theme::ON_ACCENT)
                    } else if queued {
                        (theme::AMBER_DIM, theme::AMBER)
                    } else {
                        (
                            egui::Color32::TRANSPARENT,
                            if response.hovered() { theme::TEXT } else { theme::DIM },
                        )
                    };
                    ui.painter().rect_filled(launch, LAUNCH_CORNERS, fill);
                    widgets::play_icon(ui.painter(), launch, ink);
                    if selected || queued || on {
                        ui.painter().rect_stroke(
                            button,
                            theme::RADIUS,
                            Stroke::new(
                                1.0,
                                // The state first: launching a scene also selects it.
                                if queued {
                                    theme::AMBER
                                } else if on {
                                    theme::ACCENT
                                } else {
                                    theme::DIM
                                },
                            ),
                            StrokeKind::Inside,
                        );
                    }
                    let label = Rect::from_min_max(
                        Pos2::new(launch.right() + 6.0, button.top()),
                        Pos2::new(button.right() - 6.0, button.bottom()),
                    );
                    clipped_text(
                        ui.painter(),
                        label,
                        Align2::LEFT_CENTER,
                        &if narrow {
                            format!("{} {}", scene + 1, row.name)
                        } else {
                            format!("{}   {}", scene + 1, row.name)
                        },
                        theme::body(),
                        if selected || queued || on {
                            theme::TEXT
                        } else {
                            theme::DIM
                        },
                    );
                    if midi_learn_overlay(
                        ui,
                        button,
                        state,
                        model,
                        ("scene_launch", scene),
                        ControlEvent::LaunchScene(scene),
                        out,
                    ) {
                        // Consumed by MIDI Learn overlay.
                    } else if response.clicked() {
                        out.push(Command::LaunchScene(scene));
                        out.push(Command::SelectScene(scene));
                    }
                    response
                        .tip("Launch every clip in this row (right-click: rename, duplicate, delete)")
                        .context_menu(|ui| {
                            ui.label("Scene Name");
                            if let Some(name) = widgets::text_field(
                                ui,
                                &mut state.draft,
                                widgets::field_key(("scene_name", scene)),
                                &row.name,
                                140.0,
                                "name",
                                1,
                            ) {
                                out.push(Command::RenameScene { scene, name });
                            }
                            ui.separator();
                            if ui.button("Duplicate Scene").clicked() {
                                out.push(Command::DuplicateScene(scene));
                                ui.close();
                            }
                            if ui
                                .add_enabled(
                                    grid.scenes.len() > 1,
                                    egui::Button::new("Delete Scene"),
                                )
                                .clicked()
                            {
                                out.push(Command::RemoveScene(scene));
                                ui.close();
                            }
                        });
                }

                if hint {
                    let y = rect.top() + slots_bottom;
                    ui.painter().text(
                        Pos2::new(rect.left() + 8.0, y + 6.0),
                        Align2::LEFT_TOP,
                        "Drag a visual from the browser onto a slot to make a clip.",
                        theme::body(),
                        theme::DIM,
                    );
                }
            });
    });

    // Pinned above and below the grid: who each layer is, and its mixer strip. Both move
    // sideways with the columns.
    let head_bar = area.with_max_y(grid_rect.top());
    let mixer_bar = area.with_min_y(grid_rect.bottom());
    for bar in [head_bar, mixer_bar] {
        ui.painter().rect_filled(bar, 0.0, theme::PANEL);
    }
    ui.painter()
        .hline(area.x_range(), mixer_bar.top(), theme::line());
    ui.painter()
        .hline(area.x_range(), head_bar.bottom() - 0.5, theme::line());
    ui.painter().text(
        Pos2::new(scenes_x + 8.0, head_bar.center().y),
        Align2::LEFT_CENTER,
        if narrow { "MASTER" } else { "MASTER · SCENES" },
        theme::tiny(),
        theme::FAINT,
    );

    let columns_clip = area.with_max_x((scenes_x - 4.0).max(area.left()));
    let mut mix_changed = false;
    ui.scope_builder(UiBuilder::new().max_rect(columns_clip).id_salt("session_strips"), |ui| {
        ui.set_clip_rect(columns_clip.intersect(ui.clip_rect()));
        let column_x = |layer: usize| area.left() + column * layer as f32 - horiz_offset;
        if can_add {
            let plus = Rect::from_min_size(
                Pos2::new(column_x(layers) + 2.0, head_bar.top() + 6.0),
                Vec2::splat(ADD - 6.0),
            );
            if widgets::icon_button(
                ui,
                plus,
                "add_layer",
                theme::RAISED,
                theme::DIM,
                widgets::plus_icon,
            )
            .tip("add a layer on top")
            .clicked()
            {
                out.push(Command::AddLayer);
            }
        }
        for (layer, info) in grid.layers.iter().enumerate() {
            let across = egui::Rangef::new(column_x(layer), column_x(layer) + column - 3.0);
            let head = Rect::from_x_y_ranges(across, head_bar.y_range()).with_max_y(head_bar.bottom() - 1.0);
            let strip = Rect::from_x_y_ranges(across, mixer_bar.y_range());
            if strip.right() <= columns_clip.left() || strip.left() >= columns_clip.right() {
                continue;
            }
            let rects = column_layout(head, strip);

            // The strip goes down before any control: in a narrow column delete sits on it too.
            let strip_resp = ui.interact(
                strip,
                ui.scope_id().with(("mixer_strip_bg", layer)),
                Sense::click(),
            );
            if strip_resp.clicked() {
                state.selected_layer = layer;
            }
            strip_resp.context_menu(|ui| {
                if ui.button(format!("Inspect Layer {}", layer + 1)).clicked() {
                    state.selected_layer = layer;
                    state.detail_tab = DetailTab::Layer;
                    ui.close();
                }
                if ui.button("Stop Layer").clicked() {
                    out.push(Command::StopLayer(layer));
                    ui.close();
                }
                ui.separator();
                if ui
                    .add_enabled(
                        layers > 1,
                        egui::Button::new(format!("Delete Layer {}…", layer + 1)),
                    )
                    .clicked()
                {
                    state.confirm_delete_layer = Some(layer);
                    ui.close();
                }
            });
            if state.selected_layer == layer {
                ui.painter()
                    .rect_filled(strip.shrink2(Vec2::new(0.0, 1.0)), theme::RADIUS, theme::SLOT);
            }
            let kind = layer_identity(ui, head, rects, layer, info, model, state, out);
            let blend = layer_mix(ui, rects, layer, info, model, state, out);
            state.header_probe.push(HeaderDrawn {
                layer,
                column: head.union(strip),
                planned: rects,
                kind,
                blend,
            });

            let idx = layer.min(7);
            let last = Rect::from_x_y_ranges(rects.blend.left()..=rects.stop.right(), rects.stop.y_range());
            let [b_rect, s_rect, bus_rect, _] = mix_buttons(last);
            let bypassed = state.layer_mix.bypass[idx];
            let b_clicked = mix_pill(
                ui,
                b_rect,
                ("layer_bypass", layer),
                "M",
                bypassed,
                theme::AMBER,
                "Mute / bypass this layer immediately",
            );
            if !midi_learn_overlay(
                ui,
                b_rect,
                state,
                model,
                ("bypass", layer),
                ControlEvent::ToggleBypass(layer),
                out,
            ) && b_clicked
            {
                state.layer_mix.bypass[idx] = !bypassed;
                state.selected_layer = layer;
                mix_changed = true;
            }
            let soloed = state.layer_mix.solo[idx];
            let s_clicked = mix_pill(
                ui,
                s_rect,
                ("layer_solo", layer),
                "S",
                soloed,
                theme::ACCENT,
                "Solo this layer immediately",
            );
            if !midi_learn_overlay(
                ui,
                s_rect,
                state,
                model,
                ("solo", layer),
                ControlEvent::ToggleSolo(layer),
                out,
            ) && s_clicked
            {
                state.layer_mix.solo[idx] = !soloed;
                state.selected_layer = layer;
                mix_changed = true;
            }
            let bus = state.layer_mix.bus_of(idx);
            let bus_color = match bus {
                CrossfaderBus::Thru => theme::RAISED,
                CrossfaderBus::A => theme::ACCENT,
                CrossfaderBus::B => theme::AMBER,
            };
            if mix_pill(
                ui,
                bus_rect,
                ("layer_bus", layer),
                if bus == CrossfaderBus::Thru { "A/B" } else { bus.label() },
                bus != CrossfaderBus::Thru,
                bus_color,
                "Crossfader deck routing (click to cycle: Thru / A / B)",
            ) {
                state.layer_mix.cycle_bus(idx);
                state.selected_layer = layer;
                mix_changed = true;
            }
        }
    });
    if mix_changed {
        state.actions.push(UiAction::SetLayerMix(state.layer_mix));
    }

    // Under the scenes: stop everything, add a row.
    let button = |index: f32| {
        Rect::from_min_size(
            Pos2::new(
                scenes_x,
                mixer_bar.top() + MIXER_GAP + (MIXER_ROW + MIXER_GAP) * index,
            ),
            Vec2::new(scenes_w - 2.0, MIXER_ROW),
        )
    };
    let (stop_all, add_scene) = (button(0.0), button(1.0));
    if widgets::flat_button(
        ui,
        stop_all,
        "stop_all",
        "Stop all",
        false,
    )
    .tip("stop every layer (0)")
    .clicked()
    {
        for layer in 0..layers {
            out.push(Command::StopLayer(layer));
        }
    }
    if widgets::flat_button(
        ui,
        add_scene,
        "add_scene",
        "+ Scene",
        false,
    )
    .tip("add a scene row")
    .clicked()
    {
        out.push(Command::AddScene);
    }
}

/// One slot of the grid.
#[allow(clippy::too_many_arguments)]
fn slot(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    rect: Rect,
    layer: usize,
    scene: usize,
    clip: Option<mosh_core::ClipId>,
    out: &mut Vec<Command>,
) {
    let status = model.status();
    let kind = model
        .project()
        .session
        .layers
        .get(layer)
        .map_or(LayerKind::Visualizer, |layer| layer.kind);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("slot", layer, scene)),
        Sense::click_and_drag(),
    );
    let clip = clip.and_then(|id| model.clip(id));
    let dropping = response.dnd_hover_payload::<DragPayload>().is_some_and(|p| {
        clip.is_some()
            || !matches!(p.as_ref(), DragPayload::Effect(_))
            || model.takes_effect_clip(layer)
    });
    // A narrow column cuts a long name short: the whole of it is one hover away.
    let response = match clip {
        Some(clip) => response.tip(format!(
            "{}\n{}",
            clip.name,
            crate::editor::model::catalog_entry(&clip.visualizer)
                .map_or(clip.visualizer.as_str(), |entry| entry.name)
        )),
        None => response,
    };

    let Some(clip) = clip else {
        // An empty slot: a quiet well with click selection, `+ Add / Ctrl+V` hint, double-click quick-add, and right-click menu.
        let selected_empty = state.selected_empty_cell == Some((layer, scene));
        let hovered = response.hovered();
        ui.painter().rect_filled(
            rect,
            theme::RADIUS,
            if selected_empty || hovered {
                theme::PANEL
            } else {
                theme::SLOT
            },
        );
        widgets::kind_texture(ui.painter(), rect, kind);
        if dropping {
            ui.painter().rect_stroke(
                rect,
                theme::RADIUS,
                Stroke::new(2.0, theme::ACCENT),
                StrokeKind::Inside,
            );
        } else if selected_empty {
            ui.painter().rect_stroke(
                rect,
                theme::RADIUS,
                Stroke::new(1.5, theme::ACCENT),
                StrokeKind::Inside,
            );
            clipped_text(
                ui.painter(),
                rect.shrink2(Vec2::new(6.0, 0.0)),
                Align2::CENTER_CENTER,
                "+ Add / Ctrl+V",
                theme::small(),
                theme::ACCENT,
            );
        } else if hovered {
            ui.painter().rect_stroke(
                rect,
                theme::RADIUS,
                Stroke::new(1.0, theme::SELECTED),
                StrokeKind::Inside,
            );
            clipped_text(
                ui.painter(),
                rect.shrink2(Vec2::new(6.0, 0.0)),
                Align2::CENTER_CENTER,
                "+ Add / Ctrl+V",
                theme::small(),
                theme::DIM,
            );
        }
        let response = response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .tip(
                "Empty slot — click to select it for the browser's + or Ctrl+V · double-click to add · drag a Visual/FX here · right-click to pick",
            );
        if response.double_clicked() {
            let is_overlay = model
                .project()
                .session
                .layers
                .get(layer)
                .is_some_and(|l| l.kind == LayerKind::Overlay);
            let vis = if is_overlay {
                "overlay".to_string()
            } else {
                model
                    .selected_clip()
                    .map(|c| c.visualizer.clone())
                    .unwrap_or_else(|| "tunnel".to_string())
            };
            state.selected_empty_cell = None;
            state.selected_layer = layer;
            out.push(Command::SetCell {
                layer,
                scene,
                source: crate::editor::model::ClipSource::Visualizer(vis),
            });
        } else if response.clicked() {
            state.selected_empty_cell = Some((layer, scene));
            state.selected_layer = layer;
            out.push(Command::SelectScene(scene));
        }
        response.context_menu(|ui| {
            if let Some(copied) = state.clipboard_clip.clone() {
                if ui
                    .button(format!("Paste '{}'   Ctrl+V", copied.name))
                    .clicked()
                {
                    state.selected_empty_cell = None;
                    state.selected_layer = layer;
                    out.push(Command::PasteClip {
                        layer,
                        scene,
                        clip: Box::new(copied),
                    });
                    ui.close();
                }
                ui.separator();
            }
            ui.label(
                egui::RichText::new("ADD CLIP TO SLOT")
                    .font(theme::small())
                    .color(theme::DIM),
            );
            for (id, label) in [
                ("tunnel", "Tunnel"),
                ("fluid", "Fluid"),
                ("spectrum", "Spectrum"),
                ("kaleido", "Kaleido"),
                ("overlay", "Video / Image Overlay"),
                ("text", "Text"),
                ("camera", "Camera"),
            ] {
                if ui.button(label).clicked() {
                    state.selected_empty_cell = None;
                    state.selected_layer = layer;
                    out.push(Command::SetCell {
                        layer,
                        scene,
                        source: crate::editor::model::ClipSource::Visualizer(id.to_string()),
                    });
                    ui.close();
                }
            }
        });
        drop_on(&response, state, layer, scene, out);
        return;
    };

    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    let column = layer.min(7);
    let here = status.scene[column] == Some(scene as u16);
    let playing = here && status.playing[column] == Some(clip.id);
    let queued = status.queued[column] == Some(scene as u16);
    let stopping = playing && status.stopping & (1 << column) != 0;
    let selected = model.selected() == Some(clip.id) && model.selected_scene() == Some(scene);
    let flash = (queued || stopping) && blink(ui, state.settings.reduced_motion);

    let painter = ui.painter().clone();
    let live = playing || queued;
    let hot = response.hovered() || response.dragged();

    // The clip's picture fills its slot. At rest it is held back a little, so that what plays is
    // the brightest thing in the grid.
    // On an Adjustment layer there is none: only the clip's effects are used.
    let adjusts = kind == LayerKind::Adjustment;
    let texture = if adjusts {
        None
    } else {
        state.thumbs.get(
            ui.ctx(),
            clip_slot(clip.id),
            &clip.visualizer,
            &thumb_params(clip),
        )
    };
    match texture {
        Some(texture) => {
            let tint = if live || hot || selected { 255 } else { 176 };
            widgets::cover_image(
                &painter,
                rect,
                texture,
                16.0 / 9.0,
                theme::RADIUS,
                egui::Color32::from_gray(tint),
            );
        }
        None => {
            // No still picture of this one (a simulation, a camera, words): its own colour.
            let keep = if live || hot || selected { 0.62 } else { 0.42 };
            painter.rect_filled(
                rect,
                theme::RADIUS,
                theme::dimmed(
                    if adjusts { theme::PURPLE } else { theme::clip_color(&clip.visualizer) },
                    keep,
                ),
            );
        }
    }
    widgets::kind_texture(&painter, rect, kind);

    // The launch edge: teal is playing, amber is queued, red is stopping.
    let launch = Rect::from_min_size(rect.min, Vec2::new(LAUNCH, rect.height()));
    let (fill, ink) = if stopping {
        (if flash { theme::DANGER } else { theme::ACCENT }, theme::ON_ACCENT)
    } else if playing {
        (theme::ACCENT, theme::ON_ACCENT)
    } else if queued {
        (
            if flash { theme::AMBER } else { theme::AMBER_DIM },
            if flash { theme::ON_ACCENT } else { theme::AMBER },
        )
    } else {
        (
            theme::alpha(egui::Color32::BLACK, if hot { 0.66 } else { 0.5 }),
            theme::TEXT,
        )
    };
    painter.rect_filled(launch, LAUNCH_CORNERS, fill);
    widgets::play_icon(
        &painter,
        Rect::from_center_size(launch.center(), Vec2::splat(LAUNCH)),
        ink,
    );

    // The name, on a shade that makes it readable over any picture.
    let below = Rect::from_min_max(
        Pos2::new(launch.right(), rect.bottom() - (rect.height() * 0.75).min(56.0)),
        rect.max,
    );
    widgets::shade_up(&painter, below, 0.86);
    let text = Rect::from_min_max(
        Pos2::new(launch.right() + 7.0, rect.bottom() - 37.0),
        Pos2::new(rect.right() - 5.0, rect.bottom() - 6.0),
    );
    clipped_text(
        &painter,
        text,
        Align2::LEFT_TOP,
        &clip.name,
        theme::body(),
        theme::TEXT,
    );
    let countdown = if queued { queue_countdown(model) } else { None };
    let queued_label: String;
    let state_line = if stopping {
        "stopping"
    } else if playing {
        "playing"
    } else if queued {
        let beats = match (model.project().session.quantize, countdown) {
            (LaunchQuantize::Beat, Some(_)) => Some(1),
            (_, Some((rem_beats, _))) => Some(rem_beats.ceil().max(1.0) as u32),
            _ => None,
        };
        // Amber already says "queued": a narrow column keeps the count and drops the word.
        queued_label = match beats {
            Some(beats) if text.width() >= QUEUED_LABEL => format!("queued · {beats}b"),
            Some(beats) => format!("in {beats}b"),
            None => "queued".to_string(),
        };
        queued_label.as_str()
    } else if adjusts {
        "effects"
    } else {
        crate::editor::model::catalog_entry(&clip.visualizer)
            .map_or(clip.visualizer.as_str(), |entry| entry.name)
    };
    clipped_text(
        &painter,
        text,
        Align2::LEFT_BOTTOM,
        state_line,
        theme::small(),
        if stopping {
            theme::DANGER
        } else if playing {
            theme::ACCENT
        } else if queued {
            theme::AMBER
        } else {
            theme::DIM
        },
    );

    if playing || queued || selected || dropping {
        painter.rect_stroke(
            rect,
            theme::RADIUS,
            Stroke::new(
                2.0,
                if dropping {
                    theme::ACCENT
                } else if selected {
                    theme::TEXT
                } else if playing {
                    if state.layer_mix.is_active(column) {
                        theme::ACCENT
                    } else {
                        theme::AMBER
                    }
                } else {
                    theme::AMBER
                },
            ),
            StrokeKind::Inside,
        );
    }

    if playing || queued {
        let bar_w = (rect.width() - LAUNCH - 2.0).max(0.0);
        let phase = if playing {
            status.bar_phase.clamp(0.0, 1.0)
        } else {
            countdown.map_or(0.5, |(_, p)| p.clamp(0.0, 1.0))
        };
        let prog_bg = Rect::from_min_size(
            Pos2::new(launch.right() + 1.0, rect.bottom() - 4.0),
            Vec2::new(bar_w, 3.0),
        );
        painter.rect_filled(prog_bg, 0.0, theme::SLOT);
        painter.rect_filled(
            Rect::from_min_size(prog_bg.min, Vec2::new(bar_w * phase, 3.0)),
            0.0,
            if playing && state.layer_mix.is_active(column) {
                theme::ACCENT
            } else {
                theme::AMBER
            },
        );
    }

    // Click the triangle to launch; click the rest to select; double-click launches too.
    if !midi_learn_overlay(
        ui,
        rect,
        state,
        model,
        ("clip_slot", layer, scene),
        ControlEvent::LaunchClip { layer, scene },
        out,
    ) {
        let on_launch = response
            .interact_pointer_pos()
            .is_some_and(|pos| launch.contains(pos));
        if response.clicked() {
            state.selected_empty_cell = None;
            state.selected_layer = layer;
            out.push(Command::SelectClip(Some(clip.id)));
            out.push(Command::SelectScene(scene));
            if on_launch {
                out.push(Command::Launch { layer, scene });
            }
        }
        if response.double_clicked() && !on_launch {
            out.push(Command::Launch { layer, scene });
        }
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Cell { layer, scene });
        }
        drop_on(&response, state, layer, scene, out);
        response.context_menu(|ui| {
            if ui.button("Launch Clip").clicked() {
                out.push(Command::Launch { layer, scene });
                ui.close();
            }
            ui.separator();
            if ui.button("Copy Clip   Ctrl+C").clicked() {
                state.clipboard_clip = Some(clip.clone());
                ui.close();
            }
            if let Some(copied) = state.clipboard_clip.clone()
                && ui
                    .button(format!("Paste '{}'   Ctrl+V", copied.name))
                    .clicked()
            {
                state.selected_layer = layer;
                out.push(Command::PasteClip {
                    layer,
                    scene,
                    clip: Box::new(copied),
                });
                ui.close();
            }
            ui.separator();
            if ui.button("Clear Slot   Del").clicked() {
                out.push(Command::ClearCell { layer, scene });
                ui.close();
            }
        });
    }
}

fn mix_pill(
    ui: &mut egui::Ui,
    rect: Rect,
    salt: (&'static str, usize),
    label: &str,
    active: bool,
    active_bg: egui::Color32,
    tip: &str,
) -> bool {
    let response = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(tip);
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
        if label.len() > 1 { theme::tiny() } else { theme::small() },
        if active { theme::ON_ACCENT } else { theme::DIM },
    );
    response.clicked()
}

/// Something dragged was released on this slot.
fn drop_on(
    response: &egui::Response,
    state: &mut EditorUi,
    layer: usize,
    scene: usize,
    out: &mut Vec<Command>,
) {
    let Some(payload) = response.dnd_release_payload::<DragPayload>() else {
        return;
    };
    match payload.as_ref() {
        DragPayload::Source(source, _) => {
            state.selected_empty_cell = None;
            out.push(Command::SetCell {
                layer,
                scene,
                source: source.clone(),
            });
        }
        DragPayload::Cell {
            layer: from_layer,
            scene: from_scene,
        } => {
            if (*from_layer, *from_scene) != (layer, scene) {
                state.selected_empty_cell = None;
                out.push(Command::SwapCells {
                    from: (*from_layer, *from_scene),
                    to: (layer, scene),
                });
            }
        }
        DragPayload::Effect(kind) => {
            state.selected_empty_cell = None;
            state.selected_layer = layer;
            state.detail_tab = DetailTab::Clip;
            out.push(Command::DropEffectOnSlot {
                layer,
                scene,
                kind: *kind,
            });
        }
    }
}
