//! The Motion face of the Clip tab: where the clip sits on the stage, and how the beat moves it.
//!
//! ```text
//! STAGE POSITION        Reset | BEAT MOTION          Reset | MOTION DEPTH
//! [ X        ====|    ] [  0%] | [Off][Beat][Low][Mid]      | [ Move X      |===   ] +40%
//! [ Y            |    ] [  0%] | [High][Loud][Bright][Onset]| [ Move Y      |      ]   0%
//! [ Size         |==  ] [120%] | [Unipolar| Bipolar |Wiggle]| [ Scale     ==|      ] -20%
//! [ Rotation     |    ] [   0] | what the chosen shape does | [ Rotate      |      ]   0%
//!                              | signal ====                | [ Variability ====   ]  50%
//!                              |                            | [ Smooth      ==     ]  35%
//! ```
//!
//! Every value is a fader as wide as its column, drawn from the centre because every one of them
//! goes both ways. Position also has a number beside each fader, for typing an exact value; the
//! Stage Preview's handles edit the same transform.

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use mosh_core::{AudioModSource, Clip, ClipTransform, TransformMotionMode, TransformReact};

use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::detail::{
    GAP, ROW, column, heading, heading_action, status_mod_signal, value_bar,
};
use crate::editor::ui::widgets::{self, clipped_text};

/// Three columns from this width; under it, position and drive share the first of two.
const THREE_COLUMNS: f32 = 624.0;

/// A fader row where the Motion face has the panel to itself.
const ROOMY_ROW: f32 = 24.0;

/// What drives the motion, in the order a hand reaches for them: off, the beat, then the bands.
const SOURCES: [(AudioModSource, &str, &str); 8] = [
    (AudioModSource::None, "Off", "No beat motion: the clip stays where Stage Position puts it"),
    (AudioModSource::Beat, "Beat", "The beat clock: one hit per beat, in time with the tempo"),
    (AudioModSource::Low, "Low", "Bass and kick energy"),
    (AudioModSource::Mid, "Mid", "Mid band energy: snares, vocals, leads"),
    (AudioModSource::High, "High", "High band energy: hats and air"),
    (AudioModSource::Loudness, "Loud", "Overall loudness: swells with the track"),
    (AudioModSource::Brightness, "Bright", "How bright the sound is: opens with filter sweeps"),
    (AudioModSource::Onset, "Onset", "Transients: every sharp attack is a hit"),
];

const MODES: [(TransformMotionMode, &str, &str, &str); 3] = [
    (
        TransformMotionMode::Unipolar,
        "Unipolar",
        "Uni",
        "Kicks one way on every hit, then settles back.",
    ),
    (
        TransformMotionMode::Bipolar,
        "Bipolar",
        "Bi",
        "Swings one way, then the other, hit after hit.",
    ),
    (
        TransformMotionMode::Wiggle,
        "Wiggle",
        "Wiggle",
        "A new direction and size on every beat. Variability sets how far they spread.",
    ),
];

/// The Motion columns, `width` wide in all, laid out in the caller's horizontal row.
pub(super) fn draw(
    ui: &mut egui::Ui,
    model: &EditorModel,
    clip: &Clip,
    width: f32,
    height: f32,
    out: &mut Vec<Command>,
) {
    if width >= THREE_COLUMNS {
        let side = ((width - GAP * 2.0) / 3.0).floor();
        column(ui, side, height, |ui| {
            position_section(ui, clip, side - 4.0, true, out);
        });
        column(ui, side, height, |ui| {
            drive_section(ui, model, clip, side - 4.0, true, out);
        });
        let last = width - side * 2.0 - GAP * 2.0;
        column(ui, last, height, |ui| {
            depth_section(ui, clip, last - 4.0, ROOMY_ROW, out);
        });
    } else {
        let side = ((width - GAP) / 2.0).floor();
        column(ui, side, height, |ui| {
            position_section(ui, clip, side - 4.0, false, out);
            ui.add_space(2.0);
            drive_section(ui, model, clip, side - 4.0, false, out);
        });
        let last = width - side - GAP;
        column(ui, last, height, |ui| {
            depth_section(ui, clip, last - 4.0, ROW, out);
        });
    }
}

/// The Motion page of the side column: the same three sections, one under the other.
pub(super) fn draw_side(
    ui: &mut egui::Ui,
    model: &EditorModel,
    clip: &Clip,
    width: f32,
    out: &mut Vec<Command>,
) {
    position_section(ui, clip, width, true, out);
    ui.add_space(8.0);
    drive_section(ui, model, clip, width, true, out);
    ui.add_space(8.0);
    depth_section(ui, clip, width, ROOMY_ROW, out);
}

/// One line in the clip column that says where the clip sits and whether it moves; a click opens
/// (or leaves) the Motion face. Returns whether it was clicked.
pub(super) fn summary_button(ui: &mut egui::Ui, rect: Rect, clip: &Clip, on: bool) -> bool {
    let response = ui
        .interact(rect, ui.scope_id().with("stage_summary"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(
            "Stage position and beat motion of this clip.\nClick for the Motion controls, or drag the clip in the Stage Preview",
        );
    let fill = if on {
        theme::SELECTED
    } else if response.hovered() {
        theme::HOVER
    } else {
        theme::RAISED
    };
    ui.painter().rect_filled(rect, theme::RADIUS, fill);

    let xf = clip.transform.sanitized();
    let motion = clip.transform_react.sanitized();
    let moving = !motion.is_inactive();
    // Short enough for the clip column: the numbers when it is still, the motion when it moves.
    let place = if xf.is_identity() {
        "Centred".to_string()
    } else if moving {
        "Placed".to_string()
    } else {
        format!(
            "{:+.0} {:+.0} · {:.0}% · {:.0} deg",
            xf.x * 100.0,
            xf.y * 100.0,
            xf.scale * 100.0,
            xf.rotation
        )
    };
    let text = if moving {
        let mode = MODES
            .iter()
            .find(|(mode, ..)| *mode == motion.mode)
            .map_or("Motion", |(_, name, ..)| *name);
        let source = SOURCES
            .iter()
            .find(|(source, ..)| *source == motion.source)
            .map_or("", |(_, name, _)| *name);
        format!("{place} · {mode} on {source}")
    } else if xf.is_identity() {
        format!("{place} · still")
    } else {
        place
    };
    ui.painter().circle_filled(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        3.0,
        if moving { theme::AMBER } else { theme::FAINT },
    );
    let tail = 52.0;
    clipped_text(
        ui.painter(),
        Rect::from_min_max(
            Pos2::new(rect.left() + 19.0, rect.top()),
            Pos2::new(rect.right() - tail, rect.bottom()),
        ),
        Align2::LEFT_CENTER,
        &text,
        theme::small(),
        theme::TEXT,
    );
    ui.painter().text(
        Pos2::new(rect.right() - 7.0, rect.center().y),
        Align2::RIGHT_CENTER,
        if on { "Look >" } else { "Motion >" },
        theme::tiny(),
        if response.hovered() { theme::TEXT } else { theme::DIM },
    );
    response.clicked()
}

/// A fader that goes both ways from its centre: `value` in `-1..=1`. Double-click is the centre,
/// Shift is fine, and the hand snaps to the centre when it is nearly there.
#[allow(clippy::too_many_arguments)]
fn bipolar_bar(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    readout: &str,
    value: f32,
    edge: Color32,
    tip: &str,
) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with(id), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "{tip}\nDrag left/right · Shift+drag for fine control · Double-click to centre"
        ));
    let painter = ui.painter();
    let hot = response.hovered() || response.dragged();
    let value = value.clamp(-1.0, 1.0);
    let mid = rect.center().x;
    let x = mid + rect.width() * 0.5 * value;
    painter.rect_filled(rect, theme::RADIUS - 1.0, theme::SLOT);
    let (from, to) = (mid.min(x), mid.max(x));
    if to - from > 0.5 {
        painter.rect_filled(
            Rect::from_min_max(Pos2::new(from, rect.top()), Pos2::new(to, rect.bottom())),
            0.0,
            if hot { theme::SELECTED } else { theme::FADER },
        );
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(from, rect.bottom() - 2.0),
                Pos2::new(to, rect.bottom()),
            ),
            0.0,
            theme::alpha(edge, 0.7),
        );
    }
    // The centre, where the value is nothing.
    painter.vline(
        mid,
        rect.shrink2(Vec2::new(0.0, 4.0)).y_range(),
        Stroke::new(1.0, theme::alpha(theme::TEXT, 0.22)),
    );
    if hot {
        let edge_x = x.clamp(rect.left() + 1.0, rect.right() - 1.0);
        painter.vline(edge_x, rect.y_range(), Stroke::new(2.0, theme::TEXT));
    }
    widgets::fader_text(painter, rect, label, readout);

    if response.double_clicked() {
        return Some(0.0);
    }
    let half = (rect.width() * 0.5).max(1.0);
    if response.dragged() && ui.input(|i| i.modifiers.shift) {
        let dx = response.drag_delta().x;
        if dx.abs() > 0.05 {
            return Some((value + dx / half * 0.2).clamp(-1.0, 1.0));
        }
        return None;
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let raw = ((pos.x - mid) / half).clamp(-1.0, 1.0);
        return Some(if raw.abs() < 0.035 { 0.0 } else { raw });
    }
    None
}

/// Size on a both-ways fader: the centre is full size, the left end 5%, the right end 400%.
fn scale_to_fader(scale: f32) -> f32 {
    if scale < 1.0 {
        (scale - 1.0) / 0.95
    } else {
        (scale - 1.0) / 3.0
    }
}

fn fader_to_scale(value: f32) -> f32 {
    if value < 0.0 {
        1.0 + value * 0.95
    } else {
        1.0 + value * 3.0
    }
}

/// Where the clip sits on the stage: the same transform the Stage Preview's handles edit.
fn position_section(
    ui: &mut egui::Ui,
    clip: &Clip,
    width: f32,
    roomy: bool,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let title = heading(ui, "STAGE POSITION");
    if !clip.transform.is_identity()
        && heading_action(
            ui,
            Rect::from_min_size(title.min, Vec2::new(width, title.height())),
            "transform_reset",
            "Reset",
            theme::DIM,
            "Back to the centre, full size, no rotation",
        )
    {
        out.push(Command::SetClipTransform {
            clip: id,
            transform: ClipTransform::IDENTITY,
        });
    }

    let mut xf = clip.transform.sanitized();
    // Label, fader position, the number shown beside it, its unit, range and tip.
    let mut numbers = [xf.x * 100.0, xf.y * 100.0, xf.scale * 100.0, xf.rotation];
    let faders = [xf.x / 2.0, xf.y / 2.0, scale_to_fader(xf.scale), xf.rotation / 180.0];
    let rows = [
        ("X", "%", -200.0..=200.0, "Left / right of centre, in % of the stage width"),
        ("Y", "%", -200.0..=200.0, "Above / below centre, in % of the stage height"),
        ("Size", "%", 5.0..=400.0, "Size: 100% fills the stage"),
        ("Rotation", "", -180.0..=180.0, "Rotation, clockwise, in degrees"),
    ];
    let number_w = 54.0;
    let mut changed = false;
    for (index, (name, unit, range, tip)) in rows.into_iter().enumerate() {
        let row_h = if roomy { ROOMY_ROW } else { ROW };
        let (row, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
        let fader = Rect::from_min_max(
            row.min,
            Pos2::new(row.right() - number_w - 4.0, row.bottom()),
        );
        if let Some(value) = bipolar_bar(
            ui,
            fader,
            ("stage_pos", id, index),
            name,
            "",
            faders[index],
            theme::DIM,
            tip,
        ) {
            numbers[index] = match index {
                0 | 1 => (value * 200.0).round(),
                2 => (fader_to_scale(value) * 100.0).round(),
                _ => (value * 180.0).round(),
            };
            changed = true;
        }
        let field = Rect::from_min_max(Pos2::new(row.right() - number_w, row.top()), row.max);
        let mut field_ui =
            ui.new_child(egui::UiBuilder::new().id_salt(("stage_pos_number", index)).max_rect(field));
        field_ui.spacing_mut().button_padding = Vec2::ZERO;
        field_ui.spacing_mut().interact_size = field.size();
        field_ui.style_mut().drag_value_text_style = egui::TextStyle::Small;
        changed |= field_ui
            .put(
                field,
                egui::DragValue::new(&mut numbers[index])
                    .speed(1.0)
                    .range(range)
                    .fixed_decimals(0)
                    .suffix(unit),
            )
            .on_hover_text(format!("{tip}\nDrag, or double-click to type an exact value"))
            .changed();
    }
    if changed {
        [xf.x, xf.y, xf.scale, xf.rotation] = [
            numbers[0] / 100.0,
            numbers[1] / 100.0,
            numbers[2] / 100.0,
            numbers[3],
        ];
        out.push(Command::SetClipTransform {
            clip: id,
            transform: xf.sanitized(),
        });
    }
    if roomy {
        let (note, _) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::hover());
        wrapped_text(
            ui.painter(),
            note,
            "Or drag the clip in the Stage Preview: its handles move, size and turn it.",
            theme::FAINT,
        );
    }
}

/// What drives the motion and the shape it takes.
fn drive_section(
    ui: &mut egui::Ui,
    model: &EditorModel,
    clip: &Clip,
    width: f32,
    roomy: bool,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let mut motion = clip.transform_react.sanitized();
    let title = heading(ui, "BEAT MOTION");
    if motion != TransformReact::default()
        && heading_action(
            ui,
            Rect::from_min_size(title.min, Vec2::new(width, title.height())),
            "stage_motion_reset",
            "Reset",
            theme::DIM,
            "Clear all beat-reactive stage movement and rotation",
        )
    {
        out.push(Command::SetTransformReact {
            clip: id,
            react: TransformReact::default(),
        });
        return;
    }
    let mut changed = false;

    // The driving signal: eight chips on a fixed 4 x 2 grid.
    let gap = 3.0;
    let cell = Vec2::new((width + gap) / 4.0 - gap, 21.0);
    let (grid, _) = ui.allocate_exact_size(Vec2::new(width, cell.y * 2.0 + gap), Sense::hover());
    for (index, (source, name, tip)) in SOURCES.into_iter().enumerate() {
        let at = Vec2::new((index % 4) as f32, (index / 4) as f32);
        let rect = Rect::from_min_size(grid.min + at * (cell + Vec2::splat(gap)), cell);
        let response = ui
            .interact(rect, ui.scope_id().with(("stage_motion_src", id, index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("Driven by: {}\n{tip}", source.name()));
        let on = motion.source == source;
        let off_chip = source == AudioModSource::None;
        let fill = match (on, response.hovered()) {
            (true, _) if off_chip => theme::SELECTED,
            (true, _) => theme::AMBER_DIM,
            (false, true) => theme::HOVER,
            (false, false) => theme::RAISED,
        };
        ui.painter().rect_filled(rect, theme::RADIUS - 1.0, fill);
        clipped_text(
            ui.painter(),
            rect.shrink2(Vec2::new(2.0, 0.0)),
            Align2::CENTER_CENTER,
            name,
            theme::small(),
            match (on, off_chip) {
                (true, false) => theme::AMBER,
                (true, true) => theme::TEXT,
                (false, _) => theme::DIM,
            },
        );
        if response.clicked() && !on {
            motion.source = source;
            changed = true;
        }
    }

    // The shape of the motion.
    let (mode_rect, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    let labels: Vec<&str> = MODES
        .iter()
        .map(|(_, long, short, _)| if width >= 216.0 { *long } else { *short })
        .collect();
    if let Some(index) = widgets::segmented(
        ui,
        mode_rect,
        ("stage_motion_mode", id),
        &labels,
        MODES.iter().position(|(mode, ..)| *mode == motion.mode),
        &[
            "Unipolar: pushes one way on each beat or audio hit, then returns",
            "Bipolar: alternates direction on odd and even beats",
            "Wiggle: a beat-seeded random direction and size on every beat (the same every run)",
        ],
    ) && MODES[index].0 != motion.mode
    {
        motion.mode = MODES[index].0;
        changed = true;
    }

    if roomy {
        // What it will do, in a sentence, and the signal that drives it, live.
        let no_depth = motion.move_x.abs() < 1e-5
            && motion.move_y.abs() < 1e-5
            && motion.scale.abs() < 1e-5
            && motion.rotation.abs() < 1e-5;
        let about = if motion.source == AudioModSource::None {
            "Motion is off. Pick what drives it: the beat, or a band of the sound."
        } else if no_depth {
            "Nothing moves yet: raise a depth on the right."
        } else {
            MODES
                .iter()
                .find(|(mode, ..)| *mode == motion.mode)
                .map_or("", |(.., about)| *about)
        };
        let (note, _) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::hover());
        wrapped_text(ui.painter(), note, about, theme::DIM);

        if motion.source != AudioModSource::None {
            let (row, _) = ui.allocate_exact_size(Vec2::new(width, 12.0), Sense::hover());
            ui.painter().text(
                row.left_center(),
                Align2::LEFT_CENTER,
                "SIGNAL",
                theme::tiny(),
                theme::FAINT,
            );
            let meter = Rect::from_min_max(
                Pos2::new(row.left() + 48.0, row.center().y - 2.0),
                Pos2::new(row.right(), row.center().y + 2.0),
            );
            ui.painter().rect_filled(meter, 2.0, theme::SLOT);
            let level = status_mod_signal(model.status(), motion.source);
            if level > 0.005 {
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        meter.min,
                        Pos2::new(meter.left() + meter.width() * level, meter.bottom()),
                    ),
                    2.0,
                    theme::AMBER,
                );
            }
        }
    }

    if changed {
        out.push(Command::SetTransformReact {
            clip: id,
            react: motion.sanitized(),
        });
    }
}

/// How far each hit pushes the clip on each axis, and the character of the push.
fn depth_section(
    ui: &mut egui::Ui,
    clip: &Clip,
    width: f32,
    row_h: f32,
    out: &mut Vec<Command>,
) {
    let id = clip.id;
    let mut motion = clip.transform_react.sanitized();
    heading(ui, "MOTION DEPTH");
    let live = motion.source != AudioModSource::None;
    let mut changed = false;

    let mut depths = [motion.move_x, motion.move_y, motion.scale, motion.rotation];
    let rows = [
        ("Move X", "Sideways push per hit: up to 25% of the stage width. Left of centre pushes left"),
        ("Move Y", "Vertical push per hit: up to 25% of the stage height. Left of centre pushes up"),
        ("Scale", "Size punch per hit: up to 40%. Left of centre shrinks, right grows"),
        ("Rotate", "Turn per hit: up to 45 degrees. Left of centre is anticlockwise"),
    ];
    for (index, (name, tip)) in rows.into_iter().enumerate() {
        let (row, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
        let depth = depths[index];
        let readout = if depth.abs() < 0.005 {
            "0%".to_string()
        } else {
            format!("{:+.0}%", depth * 100.0)
        };
        if let Some(value) = bipolar_bar(
            ui,
            row,
            ("stage_motion_depth", id, index),
            name,
            &readout,
            depth,
            if live && depth.abs() >= 0.005 { theme::AMBER } else { theme::DIM },
            tip,
        ) {
            depths[index] = (value * 100.0).round() / 100.0;
            changed = true;
        }
    }

    ui.add_space(2.0);
    let wiggle = motion.mode == TransformMotionMode::Wiggle;
    let (row, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
    if let Some(value) = value_bar(
        ui,
        row,
        ("stage_motion_var", id),
        if wiggle { "Variability" } else { "Variability (Wiggle only)" },
        motion.variability,
        0.5,
        if wiggle { theme::AMBER } else { theme::FAINT },
        "How much the size of each Wiggle hit varies: 0% is the same every beat, 100% is anything from nothing to full depth",
    ) {
        motion.variability = value;
        changed = true;
    }
    let (row, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
    if let Some(value) = value_bar(
        ui,
        row,
        ("stage_motion_smooth", id),
        "Smooth",
        motion.smooth,
        0.35,
        theme::DIM,
        "0% is a snappy kick and recoil on the beat; 100% is a smooth glide from beat to beat",
    ) {
        motion.smooth = value;
        changed = true;
    }

    if changed {
        [motion.move_x, motion.move_y, motion.scale, motion.rotation] = depths;
        out.push(Command::SetTransformReact {
            clip: id,
            react: motion.sanitized(),
        });
    }
}

/// A short note wrapped inside `rect`: as many rows as fit, and an ellipsis after that.
fn wrapped_text(painter: &egui::Painter, rect: Rect, text: &str, color: Color32) {
    let mut job = egui::text::LayoutJob::simple(
        text.to_string(),
        theme::tiny(),
        color,
        rect.width().max(0.0),
    );
    job.wrap.max_rows = ((rect.height() / 14.0).floor() as usize).max(1);
    job.wrap.overflow_character = Some('\u{2026}');
    let galley = painter.layout_job(job);
    painter
        .with_clip_rect(rect.intersect(painter.clip_rect()))
        .galley(rect.min, galley, color);
}
