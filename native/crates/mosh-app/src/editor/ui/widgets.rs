//! Small painted controls shared by every panel, so a toggle looks the same wherever it is.
//!
//! The bundled fonts have no play triangle, stop square or dice, so those are drawn as shapes.

use egui::{Id, Align2, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use mosh_core::LayerKind;

use crate::editor::theme;

/// The body of a custom-painted button: `rest` until the pointer is on it, lighter under the
/// pointer, lightest while it is held down, so every press is answered on the frame it lands.
pub fn button_fill(response: &Response, rest: Color32) -> Color32 {
    if response.is_pointer_button_down_on() {
        theme::SELECTED
    } else if response.hovered() {
        theme::HOVER
    } else {
        rest
    }
}

/// Where the frame's tip and the Info View's own rectangle are kept between widgets.
const TIP: &str = "info_view_tip";
const INFO_VIEW: &str = "info_view_open";

/// What a widget is for, said when the pointer rests on it.
///
/// With the Info View open the words go there, as in Live, and nothing covers what is being
/// worked on; without it they are an ordinary tooltip.
pub trait Tip {
    fn tip(self, text: impl Into<String>) -> Self;
}

impl Tip for Response {
    fn tip(self, text: impl Into<String>) -> Response {
        let text = text.into();
        let shown = self
            .ctx
            .data(|data| data.get_temp::<bool>(Id::unique(INFO_VIEW)))
            .unwrap_or(false);
        if !shown {
            return self.on_hover_text(text);
        }
        if self.hovered() {
            self.ctx.data_mut(|data| data.insert_temp(Id::unique(TIP), text));
        }
        self
    }
}

/// Say at the start of a frame whether the Info View is there to take the tips.
pub fn begin_tips(ctx: &egui::Context, info_view: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(Id::unique(INFO_VIEW), info_view);
        data.remove::<String>(Id::unique(TIP));
    });
}

/// The tip of what the pointer is on, once everything has been drawn.
pub fn current_tip(ctx: &egui::Context) -> Option<String> {
    ctx.data(|data| data.get_temp::<String>(Id::unique(TIP)))
}

/// A clear section heading over a control group (WCAG AA readable). Returns where it was drawn.
pub fn caption(painter: &egui::Painter, pos: Pos2, text: &str) -> Rect {
    painter.text(
        pos,
        Align2::LEFT_TOP,
        text,
        theme::tiny(),
        theme::FAINT,
    )
}

/// All 15 effect kinds in display order (9 core effects + 6 audio/time-reactive FX).
pub const ALL_EFFECTS: &[mosh_core::EffectKind] = &[
    mosh_core::EffectKind::Mosh,
    mosh_core::EffectKind::Echo,
    mosh_core::EffectKind::Mirror,
    mosh_core::EffectKind::Fold,
    mosh_core::EffectKind::Streak,
    mosh_core::EffectKind::Crush,
    mosh_core::EffectKind::Zoom,
    mosh_core::EffectKind::Spin,
    mosh_core::EffectKind::Negative,
    mosh_core::EffectKind::RgbSplit,
    mosh_core::EffectKind::Bloom,
    mosh_core::EffectKind::HueGrade,
    mosh_core::EffectKind::Strobe,
    mosh_core::EffectKind::Vhs,
    mosh_core::EffectKind::Ripple,
];

/// Concise chip label for an effect device (pure ASCII for bundled editor fonts).
pub fn fx_short_label(kind: mosh_core::EffectKind) -> &'static str {
    match kind {
        mosh_core::EffectKind::Mosh => "Mosh",
        mosh_core::EffectKind::Echo => "Echo",
        mosh_core::EffectKind::Mirror => "Mirror",
        mosh_core::EffectKind::Fold => "Fold",
        mosh_core::EffectKind::Streak => "Streak",
        mosh_core::EffectKind::Crush => "Crush",
        mosh_core::EffectKind::Zoom => "Zoom",
        mosh_core::EffectKind::Spin => "Spin",
        mosh_core::EffectKind::Negative => "Negative",
        mosh_core::EffectKind::RgbSplit => "RGB",
        mosh_core::EffectKind::Bloom => "Bloom",
        mosh_core::EffectKind::HueGrade => "Hue",
        mosh_core::EffectKind::Strobe => "Strobe",
        mosh_core::EffectKind::Vhs => "VHS",
        mosh_core::EffectKind::Ripple => "Ripple",
    }
}

/// Accurate one-line description matching the shader implementation for each effect device.
pub fn fx_description(kind: mosh_core::EffectKind) -> &'static str {
    match kind {
        mosh_core::EffectKind::Mosh => "P-frame block motion smear with end-of-bar bloom freeze",
        mosh_core::EffectKind::Echo => "Temporal feedback trail from previous frames",
        mosh_core::EffectKind::Mirror => "Symmetry reflection: horizontal, 4-way quad, or 2x2 tile",
        mosh_core::EffectKind::Fold => "Radial kaleidoscope folding across 2 to 12 wedges",
        mosh_core::EffectKind::Streak => "Bright-pixel band smear across quantized strips",
        mosh_core::EffectKind::Crush => "Pixel mosaic blocks and smooth colour posterization",
        mosh_core::EffectKind::Zoom => "Beat-reactive radial zoom in or out around centre",
        mosh_core::EffectKind::Spin => "Continuous time-animated rotation around centre",
        mosh_core::EffectKind::Negative => {
            "Smooth colour inversion with optional crimson solarize tint"
        }
        mosh_core::EffectKind::RgbSplit => "Onset-boosted chromatic aberration channel separation",
        mosh_core::EffectKind::Bloom => "Thresholded multi-tap soft glow around bright highlights",
        mosh_core::EffectKind::HueGrade => {
            "Full 360-degree hue rotation with vivid saturation and contrast"
        }
        mosh_core::EffectKind::Strobe => "Beat-synced flash-safe shutter gate (max 2.5 Hz)",
        mosh_core::EffectKind::Vhs => {
            "CRT scanlines, bass-reactive tracking jitter, and analog grain"
        }
        mosh_core::EffectKind::Ripple => "Audio-pulsed liquid sine-wave distortion",
    }
}

/// Human-readable secondary parameter label, tooltip, and default value for each effect device.
pub fn fx_param_meta(kind: mosh_core::EffectKind) -> (&'static str, &'static str, f32) {
    match kind {
        mosh_core::EffectKind::Mosh => (
            "Bloom",
            "Freeze and stretch motion vectors at the end of each bar (0 = off)",
            0.0,
        ),
        mosh_core::EffectKind::Echo => (
            "Trail Length",
            "How long echo trails linger before fading out",
            0.5,
        ),
        mosh_core::EffectKind::Mirror => (
            "Mode",
            "Symmetry mode: horizontal (<33%), 4-way quad (33-66%), or 2x2 tile (>66%)",
            0.5,
        ),
        mosh_core::EffectKind::Fold => (
            "Wedges",
            "Number of kaleidoscope wedges (2 to 12)",
            0.5,
        ),
        mosh_core::EffectKind::Streak => (
            "Bands",
            "Number of bright-pixel smear bands across the frame (3 to 16)",
            0.5,
        ),
        mosh_core::EffectKind::Crush => (
            "Block Size",
            "Pixel mosaic block size from fine to chunky",
            0.5,
        ),
        mosh_core::EffectKind::Zoom => (
            "Zoom Dir",
            "Radial zoom direction and beat pulse (<50% in, 50% beat pulse, >50% out)",
            0.5,
        ),
        mosh_core::EffectKind::Spin => (
            "Spin Speed",
            "Rotation direction and speed (<35% CCW, 35% hold, >35% CW)",
            0.5,
        ),
        mosh_core::EffectKind::Negative => (
            "Invert / Tint",
            "Blend from pure colour invert (0%) to crimson solarized negative (100%)",
            0.0,
        ),
        mosh_core::EffectKind::RgbSplit => (
            "Angle / Spread",
            "Split direction angle (0-55%) to radial lens dispersion (55-100%)",
            0.5,
        ),
        mosh_core::EffectKind::Bloom => (
            "Threshold",
            "Luminance threshold above which bright pixels glow",
            0.5,
        ),
        mosh_core::EffectKind::HueGrade => (
            "Hue Shift",
            "Full 0 to 360 degree hue rotation around the colour wheel",
            0.5,
        ),
        mosh_core::EffectKind::Strobe => (
            "Subdivision",
            "Beat subdivision from 1/bar to flash-safe fast gate (capped at 2.5 Hz)",
            0.5,
        ),
        mosh_core::EffectKind::Vhs => (
            "Scanlines",
            "CRT scanline density, tracking wear, and analog noise",
            0.5,
        ),
        mosh_core::EffectKind::Ripple => (
            "Frequency",
            "Liquid ripple wave frequency from wide swell to tight ripples",
            0.5,
        ),
    }
}

/// Human-readable display name for an effect device (never raw Rust `Debug` formatting).
pub fn fx_name(kind: mosh_core::EffectKind) -> &'static str {
    match kind {
        mosh_core::EffectKind::Mosh => "Datamosh",
        mosh_core::EffectKind::Echo => "Echo Trails",
        mosh_core::EffectKind::Mirror => "Mirror",
        mosh_core::EffectKind::Fold => "Kaleidoscope",
        mosh_core::EffectKind::Streak => "Streak",
        mosh_core::EffectKind::Crush => "Bit Crush",
        mosh_core::EffectKind::Zoom => "Zoom Pulse",
        mosh_core::EffectKind::Spin => "Spin",
        mosh_core::EffectKind::Negative => "Negative",
        mosh_core::EffectKind::RgbSplit => "RGB Split",
        mosh_core::EffectKind::Bloom => "Bloom",
        mosh_core::EffectKind::HueGrade => "Hue Grade",
        mosh_core::EffectKind::Strobe => "Strobe",
        mosh_core::EffectKind::Vhs => "VHS CRT",
        mosh_core::EffectKind::Ripple => "Ripple",
    }
}

/// One line of text in `rect`. Text that is too long for it ends in an ellipsis instead of
/// running over its neighbour.
pub fn clipped_text(
    painter: &egui::Painter,
    rect: Rect,
    anchor: Align2,
    text: &str,
    font: egui::FontId,
    color: Color32,
) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping {
        max_width: rect.width().max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
    };
    let galley = painter.layout_job(job);
    let pos = anchor.align_size_within_rect(galley.size(), rect).min;
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(pos, galley, color);
}

/// A row of mutually exclusive choices in `rect`. Returns the one that was clicked.
pub fn segmented(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    labels: &[&str],
    selected: Option<usize>,
    tips: &[&str],
) -> Option<usize> {
    let mut clicked = None;
    let width = rect.width() / labels.len().max(1) as f32;
    ui.painter()
        .rect_filled(rect, theme::RADIUS, theme::alpha(theme::RAISED, 0.6));
    // One size of type for the whole row: the one the longest word fits in.
    let longest = labels.iter().map(|label| label.len()).max().unwrap_or(0) as f32;
    let font = if rect.height() >= 24.0 && longest * 7.2 + 10.0 <= width {
        theme::body()
    } else if longest * 6.4 + 8.0 <= width {
        theme::small()
    } else {
        theme::tiny()
    };
    for (index, label) in labels.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(rect.left() + width * index as f32, rect.top()),
            Vec2::new(width, rect.height()),
        );
        let mut response = ui
            .interact(cell, ui.scope_id().with((&id, index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if let Some(tip) = tips.get(index) {
            response = response.tip(*tip);
        }
        let on = selected == Some(index);
        let fill = if on {
            theme::SELECTED
        } else {
            button_fill(&response, Color32::TRANSPARENT)
        };
        ui.painter().rect_filled(cell.shrink(1.5), theme::RADIUS - 1.0, fill);
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            *label,
            font.clone(),
            if on || response.hovered() { theme::TEXT } else { theme::DIM },
        );
        if response.clicked() {
            clicked = Some(index);
        }
    }
    clicked
}

/// The body of every fader: a well, how far it is up, and the edge the hand is on. Labels go on
/// top, so a fader is as wide as its row and never needs a column for its name.
pub fn fader_body(painter: &egui::Painter, rect: Rect, value: f32, hot: bool, edge: Color32) {
    painter.rect_filled(rect, theme::RADIUS - 1.0, theme::SLOT);
    let x = rect.left() + rect.width() * value.clamp(0.0, 1.0);
    if x - rect.left() > 0.5 {
        painter.rect_filled(
            Rect::from_min_max(rect.min, Pos2::new(x, rect.bottom())),
            theme::RADIUS - 1.0,
            if hot { theme::SELECTED } else { theme::FADER },
        );
    }
    // At rest the edge is a rail under the text, so it never cuts through a label; the hand gets
    // a full-height line.
    if x - rect.left() > 2.0 {
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(rect.left() + 1.0, rect.bottom() - 2.0), Pos2::new(x, rect.bottom())),
            1.0,
            theme::alpha(edge, 0.6),
        );
    }
    if hot {
        let edge_x = x.clamp(rect.left() + 1.0, rect.right() - 1.0);
        painter.vline(edge_x, rect.y_range(), Stroke::new(2.0, theme::TEXT));
    }
}

/// A fader's name on the left and its value on the right; the name gives way to the value.
pub fn fader_text(painter: &egui::Painter, rect: Rect, label: &str, value: &str) {
    let galley = painter.layout_no_wrap(value.to_string(), theme::small(), theme::TEXT);
    let size = galley.size();
    let inner = rect.shrink2(Vec2::new(7.0, 0.0));
    clipped_text(
        painter,
        Rect::from_min_max(
            inner.min,
            Pos2::new((inner.right() - size.x - 6.0).max(inner.left()), inner.bottom()),
        ),
        Align2::LEFT_CENTER,
        label,
        theme::small(),
        theme::DIM,
    );
    painter.galley(
        Pos2::new(inner.right() - size.x, rect.center().y - size.y * 0.5),
        galley,
        theme::TEXT,
    );
}

/// A pill that is on or off. Takes its width from the label.
pub fn chip(ui: &mut Ui, label: &str, on: bool) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::body(), theme::TEXT);
    let size = Vec2::new(galley.size().x + theme::GAP * 4.0, 22.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if on {
        theme::ACCENT_DIM
    } else {
        button_fill(&response, theme::RAISED)
    };
    ui.painter().rect_filled(rect, 11.0, fill);
    if on {
        ui.painter().rect_stroke(
            rect,
            11.0,
            Stroke::new(1.0, theme::ACCENT),
            StrokeKind::Inside,
        );
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        theme::body(),
        if on { theme::TEXT } else { theme::DIM },
    );
    response
}

/// A flat button in `rect` with a text label; `on` marks it as the one in force.
pub fn flat_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    on: bool,
) -> Response {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if on {
        theme::SELECTED
    } else {
        button_fill(&response, theme::RAISED)
    };
    ui.painter().rect_filled(rect, theme::RADIUS, fill);
    clipped_text(
        ui.painter(),
        rect.shrink2(Vec2::new(3.0, 0.0)),
        Align2::CENTER_CENTER,
        label,
        theme::small(),
        theme::TEXT,
    );
    response
}

/// A button with no body until the pointer is on it, for what is used rarely. `ink` is its colour
/// at rest; a destructive one turns red under the pointer.
pub fn ghost_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    ink: Color32,
    destructive: bool,
) -> Response {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let ink = ghost_body(ui.painter(), rect, &response, ink, destructive);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, theme::small(), ink);
    response
}

/// A [`ghost_button`] with a drawn icon instead of a word.
pub fn ghost_icon(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    ink: Color32,
    destructive: bool,
    paint: fn(&egui::Painter, Rect, Color32),
) -> Response {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let ink = ghost_body(ui.painter(), rect, &response, ink, destructive);
    paint(ui.painter(), rect, ink);
    response
}

/// The body of a ghost button under the pointer; returns the ink its label or icon takes.
fn ghost_body(
    painter: &egui::Painter,
    rect: Rect,
    response: &Response,
    ink: Color32,
    destructive: bool,
) -> Color32 {
    if !response.hovered() {
        return ink;
    }
    let (fill, ink) = if destructive {
        (theme::DANGER_DIM, theme::DANGER)
    } else {
        (button_fill(response, theme::HOVER), theme::TEXT)
    };
    painter.rect_filled(rect, theme::RADIUS, fill);
    ink
}

/// Three lines, "menu", centred in `rect`.
pub fn menu_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    for dy in [-4.5, 0.0, 4.5] {
        painter.rect_filled(
            Rect::from_center_size(rect.center() + Vec2::new(0.0, dy), Vec2::new(14.0, 1.6)),
            0.8,
            color,
        );
    }
}

/// The library's icons, drawn in an 18 point box centred in `rect`.
///
/// A picture: a frame with a wave in it.
pub fn visuals_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let (c, stroke) = (rect.center(), Stroke::new(1.5, color));
    let frame = Rect::from_center_size(c, Vec2::new(18.0, 14.0));
    painter.rect_stroke(frame, 3.0, stroke, StrokeKind::Inside);
    let wave = [(-6.0, 3.0), (-2.5, -1.5), (0.5, 1.5), (3.0, -2.5), (6.0, 2.0)];
    painter.add(Shape::line(
        wave.iter().map(|(x, y)| c + Vec2::new(*x, *y)).collect(),
        stroke,
    ));
}

/// Effects: three sliders.
pub fn effects_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let (c, stroke) = (rect.center(), Stroke::new(1.5, color));
    for (dx, knob) in [(-6.0, 2.5), (0.0, -3.0), (6.0, 1.0)] {
        painter.line_segment([c + Vec2::new(dx, -7.0), c + Vec2::new(dx, 7.0)], stroke);
        painter.circle_filled(c + Vec2::new(dx, knob), 2.8, color);
    }
}

/// Songs: a note.
pub fn songs_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let (c, stroke) = (rect.center(), Stroke::new(1.6, color));
    let (left, right) = (c.x - 3.0, c.x + 6.0);
    painter.line_segment([Pos2::new(left, c.y - 6.0), Pos2::new(left, c.y + 5.0)], stroke);
    painter.line_segment([Pos2::new(right, c.y - 8.0), Pos2::new(right, c.y + 3.0)], stroke);
    painter.line_segment(
        [Pos2::new(left, c.y - 6.0), Pos2::new(right, c.y - 8.0)],
        Stroke::new(3.0, color),
    );
    painter.circle_filled(Pos2::new(left - 2.4, c.y + 5.0), 3.0, color);
    painter.circle_filled(Pos2::new(right - 2.4, c.y + 3.0), 3.0, color);
}

/// Presets: a bookmark.
pub fn presets_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let points = [(-5.0, -7.5), (5.0, -7.5), (5.0, 7.5), (0.0, 3.0), (-5.0, 7.5)];
    painter.add(Shape::closed_line(
        points.iter().map(|(x, y)| c + Vec2::new(*x, *y)).collect(),
        Stroke::new(1.5, color),
    ));
}

/// The show's file: a folder.
pub fn show_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let points = [
        (-8.0, -6.0),
        (-2.5, -6.0),
        (-0.5, -3.5),
        (8.0, -3.5),
        (8.0, 6.5),
        (-8.0, 6.5),
    ];
    painter.add(Shape::closed_line(
        points.iter().map(|(x, y)| c + Vec2::new(*x, *y)).collect(),
        Stroke::new(1.5, color),
    ));
}

/// Setup: a gear.
pub fn setup_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    for tooth in 0..8 {
        let dir = Vec2::angled(tooth as f32 * std::f32::consts::FRAC_PI_4);
        painter.line_segment([c + dir * 5.5, c + dir * 8.0], Stroke::new(2.6, color));
    }
    painter.circle_stroke(c, 5.2, Stroke::new(1.6, color));
    painter.circle_filled(c, 1.8, color);
}

/// `texture` filling `rect`: scaled until nothing is left bare, cropped evenly at the sides that
/// stick out, with the tile's round corners. `aspect` is the picture's width over its height.
pub fn cover_image(
    painter: &egui::Painter,
    rect: Rect,
    texture: egui::TextureId,
    aspect: f32,
    corners: impl Into<egui::CornerRadius>,
    tint: Color32,
) {
    let want = rect.width() / rect.height().max(1.0);
    let (u, v) = if want < aspect {
        ((1.0 - want / aspect) * 0.5, 0.0)
    } else {
        (0.0, (1.0 - aspect / want) * 0.5)
    };
    let uv = Rect::from_min_max(Pos2::new(u, v), Pos2::new(1.0 - u, 1.0 - v));
    painter.add(egui::epaint::RectShape::filled(rect, corners, tint).with_texture(texture, uv));
}

/// A shade from nothing at the top of `rect` to `alpha` of black at its bottom, so that a name
/// can be read on any picture.
pub fn shade_up(painter: &egui::Painter, rect: Rect, alpha: f32) {
    let mut mesh = egui::Mesh::default();
    let dark = theme::alpha(Color32::BLACK, alpha);
    for (pos, color) in [
        (rect.left_top(), Color32::TRANSPARENT),
        (rect.right_top(), Color32::TRANSPARENT),
        (rect.right_bottom(), dark),
        (rect.left_bottom(), dark),
    ] {
        mesh.colored_vertex(pos, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// Two bars, "pause", centred in `rect`.
pub fn pause_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    for dx in [-2.5, 2.5] {
        painter.rect_filled(
            Rect::from_center_size(rect.center() + Vec2::new(dx, 0.0), Vec2::new(2.5, 9.0)),
            0.5,
            color,
        );
    }
}

/// A play triangle centred in `rect`.
pub fn play_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.26;
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(c.x - r * 0.8, c.y - r),
            Pos2::new(c.x + r, c.y),
            Pos2::new(c.x - r * 0.8, c.y + r),
        ],
        color,
        Stroke::NONE,
    ));
}

/// A stop square centred in `rect`.
pub fn stop_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let r = rect.width().min(rect.height()) * 0.2;
    painter.rect_filled(Rect::from_center_size(rect.center(), Vec2::splat(r * 2.0)), 1.0, color);
}

/// A die showing five, centred in `rect`: "roll a new seed".
pub fn dice_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let side = rect.width().min(rect.height()) * 0.62;
    let body = Rect::from_center_size(rect.center(), Vec2::splat(side));
    painter.rect_stroke(body, 3.0, Stroke::new(1.5, color), StrokeKind::Inside);
    let d = side * 0.24;
    for (dx, dy) in [(-d, -d), (d, -d), (0.0, 0.0), (-d, d), (d, d)] {
        painter.circle_filled(body.center() + Vec2::new(dx, dy), side * 0.075, color);
    }
}

/// Half the width of a line icon in `rect`: the same few pixels in a small button and a large one.
fn icon_reach(rect: Rect) -> f32 {
    (rect.width().min(rect.height()) * 0.22).clamp(3.0, 5.0)
}

/// The middle of `rect` on a pixel centre, so an icon's lines stay sharp at every display scale.
fn icon_center(painter: &egui::Painter, rect: Rect) -> Pos2 {
    let c = rect.center();
    Pos2::new(painter.round_to_pixel_center(c.x), painter.round_to_pixel_center(c.y))
}

/// A closed padlock centred in `rect`.
pub fn lock_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let center = rect.center().round();
    let body = Rect::from_center_size(center + Vec2::new(0.0, 2.0), Vec2::new(9.0, 7.0));
    painter.rect_filled(body, 1.0, color);
    let shackle = Rect::from_min_max(
        body.left_top() + Vec2::new(1.5, -4.5),
        body.right_top() + Vec2::new(-1.5, 2.0),
    );
    painter.rect_stroke(shackle, 2.5, Stroke::new(1.3, color), StrokeKind::Inside);
}

/// A cross centred in `rect`: close, remove, clear.
pub fn close_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = icon_center(painter, rect);
    let r = icon_reach(rect) * 0.75;
    let stroke = Stroke::new(1.3, color);
    painter.line_segment([c + Vec2::new(-r, -r), c + Vec2::new(r, r)], stroke);
    painter.line_segment([c + Vec2::new(-r, r), c + Vec2::new(r, -r)], stroke);
}

/// An open arrowhead pointing up, centred in `rect`.
pub fn up_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    chevron(painter, rect, color, -1.0);
}

/// An open arrowhead pointing down, centred in `rect`.
pub fn down_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    chevron(painter, rect, color, 1.0);
}

fn chevron(painter: &egui::Painter, rect: Rect, color: Color32, down: f32) {
    let c = icon_center(painter, rect);
    let r = icon_reach(rect);
    let tip = r * 0.5 * down;
    painter.add(Shape::line(
        vec![c + Vec2::new(-r, -tip), c + Vec2::new(0.0, tip), c + Vec2::new(r, -tip)],
        Stroke::new(1.4, color),
    ));
}

/// An open arrowhead pointing left, centred in `rect`.
pub fn left_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    side_chevron(painter, rect, color, -1.0);
}

/// An open arrowhead pointing right, centred in `rect`.
pub fn right_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    side_chevron(painter, rect, color, 1.0);
}

fn side_chevron(painter: &egui::Painter, rect: Rect, color: Color32, right: f32) {
    let c = icon_center(painter, rect);
    let r = icon_reach(rect);
    let tip = r * 0.5 * right;
    painter.add(Shape::line(
        vec![c + Vec2::new(-tip, -r), c + Vec2::new(tip, 0.0), c + Vec2::new(-tip, r)],
        Stroke::new(1.4, color),
    ));
}

/// A minus centred in `rect`.
pub fn minus_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = icon_center(painter, rect);
    let r = icon_reach(rect);
    painter.line_segment(
        [Pos2::new(c.x - r, c.y), Pos2::new(c.x + r, c.y)],
        Stroke::new(1.5, color),
    );
}

/// A bar and a triangle pointing at it, centred in `rect`: back to the start.
pub fn rewind_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = icon_center(painter, rect);
    let r = icon_reach(rect);
    painter.line_segment(
        [Pos2::new(c.x - r, c.y - r), Pos2::new(c.x - r, c.y + r)],
        Stroke::new(1.5, color),
    );
    painter.add(Shape::convex_polygon(
        vec![
            Pos2::new(c.x - r + 2.0, c.y),
            Pos2::new(c.x + r, c.y - r),
            Pos2::new(c.x + r, c.y + r),
        ],
        color,
        Stroke::NONE,
    ));
}

/// A plus centred in `rect`.
pub fn plus_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = icon_center(painter, rect);
    let r = icon_reach(rect);
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([Pos2::new(c.x - r, c.y), Pos2::new(c.x + r, c.y)], stroke);
    painter.line_segment([Pos2::new(c.x, c.y - r), Pos2::new(c.x, c.y + r)], stroke);
}

/// A square icon button; `paint` draws the icon.
pub fn icon_button(
    ui: &mut Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    fill: Color32,
    ink: Color32,
    paint: fn(&egui::Painter, Rect, Color32),
) -> Response {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if fill == theme::ACCENT {
        fill
    } else {
        button_fill(&response, fill)
    };
    ui.painter().rect_filled(rect, theme::RADIUS, fill);
    paint(ui.painter(), rect, ink);
    response
}

/// The short badge of a layer kind, for headers and lanes.
pub fn kind_label(kind: LayerKind) -> &'static str {
    match kind {
        LayerKind::Visualizer => "Visualizer",
        LayerKind::Overlay => "Video",
        LayerKind::Adjustment => "Adjustment",
        LayerKind::Mask => "Mask",
    }
}

/// What a layer kind does, for the kind picker's hover text.
pub fn kind_tip(kind: LayerKind) -> &'static str {
    match kind {
        LayerKind::Visualizer => "draws its clip's visualizer",
        LayerKind::Overlay => "draws its clip's video on top",
        LayerKind::Adjustment => {
            "draws nothing itself: its clip's effects apply to every layer below"
        }
        LayerKind::Mask => "not shown itself: its brightness masks the layer above",
    }
}

pub const LAYER_KINDS: [LayerKind; 4] = [
    LayerKind::Visualizer,
    LayerKind::Overlay,
    LayerKind::Adjustment,
    LayerKind::Mask,
];

/// Mark `rect` as belonging to an adjustment or a mask layer, so the two read differently from
/// a layer that draws: an adjustment is hatched (it lies *over* what is below), a mask gets a
/// dashed outline (a stencil).
pub fn kind_texture(painter: &egui::Painter, rect: Rect, kind: LayerKind) {
    match kind {
        LayerKind::Visualizer | LayerKind::Overlay => {}
        LayerKind::Adjustment => {
            let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
            let stroke = Stroke::new(1.0, theme::alpha(theme::TEXT, 0.035));
            let step = 8.0;
            let mut x = rect.left() - rect.height();
            while x < rect.right() {
                painter.line_segment(
                    [
                        Pos2::new(x, rect.bottom()),
                        Pos2::new(x + rect.height(), rect.top()),
                    ],
                    stroke,
                );
                x += step;
            }
        }
        LayerKind::Mask => {
            let stroke = Stroke::new(1.0, theme::alpha(theme::TEXT, 0.07));
            let inner = rect.shrink(2.0);
            let dash = 5.0;
            let mut x = inner.left();
            while x < inner.right() {
                let end = (x + dash).min(inner.right());
                painter.line_segment([Pos2::new(x, inner.top()), Pos2::new(end, inner.top())], stroke);
                painter.line_segment(
                    [Pos2::new(x, inner.bottom()), Pos2::new(end, inner.bottom())],
                    stroke,
                );
                x += dash * 2.0;
            }
            let mut y = inner.top();
            while y < inner.bottom() {
                let end = (y + dash).min(inner.bottom());
                painter.line_segment([Pos2::new(inner.left(), y), Pos2::new(inner.left(), end)], stroke);
                painter.line_segment(
                    [Pos2::new(inner.right(), y), Pos2::new(inner.right(), end)],
                    stroke,
                );
                y += dash * 2.0;
            }
        }
    }
}

/// A text field over a value the model owns.
///
/// Typing is not an edit until it is one: while the field has focus it shows its own draft (so a
/// trailing space or an emptied field is not "corrected" by the model mid-word), and every change
/// is returned for the caller to turn into a command.
pub struct TextDraft {
    key: u64,
    text: String,
}

pub fn text_field(
    ui: &mut Ui,
    draft: &mut Option<TextDraft>,
    key: u64,
    current: &str,
    width: f32,
    hint: &str,
    rows: usize,
) -> Option<String> {
    let mut text = match draft {
        Some(draft) if draft.key == key => draft.text.clone(),
        _ => current.to_string(),
    };
    let edit = if rows > 1 {
        egui::TextEdit::multiline(&mut text).desired_rows(rows)
    } else {
        egui::TextEdit::singleline(&mut text)
    };
    let response = ui.add(
        edit.id_salt(("field", key))
            .desired_width(width)
            .hint_text(hint.to_string()),
    );
    let mut changed = None;
    if response.changed() {
        *draft = Some(TextDraft {
            key,
            text: text.clone(),
        });
        changed = Some(text);
    } else if response.gained_focus() {
        *draft = Some(TextDraft { key, text });
    }
    if response.lost_focus()
        && draft.as_ref().is_some_and(|draft| draft.key == key)
    {
        *draft = None;
    }
    changed
}

/// A stable key for a [`text_field`].
pub fn field_key(parts: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}
