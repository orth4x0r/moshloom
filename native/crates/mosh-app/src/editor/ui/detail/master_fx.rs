//! The master's device chain, on the Master tab: effects on the whole picture, as on Live's
//! Master track. The devices stand side by side and run from left to right.
//!
//! ```text
//! MASTER EFFECTS          +---------------------+ +---------------------+
//! [Mosh][Echo][Mirror]    | o Datamosh   < >  x | | o Echo Trails < > x |
//! [Fold][Streak]...       | Mix      ====|= 45% | | Mix      ===    30% |
//!                         | Bloom    |       0% | | Trail    ====   50% |
//! click or drag to add    | REACTS TO           | | REACTS TO           |
//!                         | [Off][Beat][Low]... | | [Off][Beat][Low]... |
//!                         | Reaction   ==| +50% | | Reaction      | 0%  |
//!                         +---------------------+ +---------------------+
//! ```

use egui::{Align2, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::{AudioModSource, ControlEvent, EffectKind, MasterEffect};

use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::detail::motion::{SOURCES, bipolar_bar};
use crate::editor::ui::detail::{
    ROW, Sections, fx_chip, heading, status_mod_signal, value_bar,
};
use crate::editor::ui::widgets::{self, Tip, clipped_text};
use crate::editor::ui::{DragPayload, EditorUi, midi_learn_overlay};

const PICKER: f32 = 212.0;
const CARD: f32 = 196.0;
const CARD_GAP: f32 = 6.0;
const CARD_H: f32 = 164.0;
/// How far a source picked for the first time moves the Mix.
const FIRST_DEPTH: f32 = 0.5;

pub(super) fn draw(
    ui: &mut egui::Ui,
    sections: Sections,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let chain = &model.project().master_effects;
    sections.section(ui, PICKER, |ui, width| picker(ui, chain, width, out));

    // One more place than there are devices only while the chain is empty.
    let places = chain.len().max(1) as f32;
    let width = places * (CARD + CARD_GAP) + 8.0;
    sections.section(ui, width, |ui, _| {
        let area = Rect::from_min_size(
            ui.cursor().min,
            Vec2::new(places * (CARD + CARD_GAP) - CARD_GAP, CARD_H),
        );
        if chain.is_empty() {
            ui.painter().rect_filled(area, theme::RADIUS, theme::SLOT);
            ui.painter().text(
                area.center(),
                Align2::CENTER_CENTER,
                "Drop an effect here",
                theme::small(),
                theme::FAINT,
            );
        }
        for (index, device) in chain.iter().enumerate() {
            let left = area.left() + index as f32 * (CARD + CARD_GAP);
            let rect = Rect::from_min_size(
                Pos2::new(left, area.top()),
                Vec2::new(CARD, area.height()),
            );
            card(ui, rect, state, model, index, *device, out);
        }
        drop_target(ui, area, chain, out);
        ui.allocate_rect(area, Sense::hover());
    });
}

/// One switch per effect: lit while it is in the chain.
fn picker(ui: &mut egui::Ui, chain: &[MasterEffect], width: f32, out: &mut Vec<Command>) {
    heading(ui, "MASTER EFFECTS");
    let gap = 3.0;
    let columns = 4;
    let cell = Vec2::new((width + gap) / columns as f32 - gap, 20.0);
    let rows = widgets::ALL_EFFECTS.len().div_ceil(columns) as f32;
    let (grid, _) =
        ui.allocate_exact_size(Vec2::new(width, rows * (cell.y + gap) - gap), Sense::hover());
    for (index, &kind) in widgets::ALL_EFFECTS.iter().enumerate() {
        let at = Vec2::new((index % columns) as f32, (index / columns) as f32);
        let rect = Rect::from_min_size(grid.min + at * (cell + Vec2::splat(gap)), cell);
        let slot = chain.iter().position(|device| device.kind == kind);
        if fx_chip(ui, rect, kind, slot.is_some()).clicked() {
            out.push(match slot {
                Some(index) => Command::RemoveMasterEffect(index),
                None => Command::AddMasterEffect { kind, at: None },
            });
        }
    }
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(
            "On the whole picture, over every layer. Click one, or drag it from the browser. \
             They run from left to right.",
        )
        .font(theme::small())
        .color(theme::FAINT),
    );
}

/// An effect dragged from the browser goes in between the devices it is dropped between.
fn drop_target(ui: &mut egui::Ui, area: Rect, chain: &[MasterEffect], out: &mut Vec<Command>) {
    let response = ui.interact(area, ui.scope_id().with("master_fx_drop"), Sense::hover());
    let place = |pointer: Pos2| {
        let step = CARD + CARD_GAP;
        (((pointer.x - area.left()) / step).round().max(0.0) as usize).min(chain.len())
    };
    let new = |payload: &DragPayload| match payload {
        DragPayload::Effect(kind) if chain.iter().all(|device| device.kind != *kind) => Some(*kind),
        _ => None,
    };
    let Some(pointer) = ui.ctx().pointer_latest_pos() else {
        return;
    };
    if let Some(payload) = response.dnd_hover_payload::<DragPayload>()
        && new(&payload).is_some()
    {
        let edge = Stroke::new(1.5, theme::ACCENT);
        ui.painter().rect_stroke(area, theme::RADIUS, edge, StrokeKind::Inside);
        if !chain.is_empty() {
            let x = area.left() + place(pointer) as f32 * (CARD + CARD_GAP) - CARD_GAP * 0.5;
            let x = x.clamp(area.left() + 1.0, area.right() - 1.0);
            ui.painter().vline(x, area.y_range(), Stroke::new(3.0, theme::ACCENT));
        }
    }
    if let Some(payload) = response.dnd_release_payload::<DragPayload>()
        && let Some(kind) = new(&payload)
    {
        out.push(Command::AddMasterEffect { kind, at: Some(place(pointer)) });
    }
}

fn card(
    ui: &mut egui::Ui,
    rect: Rect,
    state: &mut EditorUi,
    model: &EditorModel,
    index: usize,
    device: MasterEffect,
    out: &mut Vec<Command>,
) {
    let kind = device.kind;
    let id = kind as u32;
    let count = model.project().master_effects.len();
    let accent = if kind == EffectKind::Mosh { theme::AMBER } else { theme::PURPLE };
    let lit = if device.on { accent } else { theme::DIM };
    ui.painter().rect_filled(rect, theme::RADIUS, theme::RAISED);
    let mut next = device;

    // Header: the device's switch with its name, its place in the chain, remove.
    let head = Rect::from_min_size(rect.min, Vec2::new(rect.width(), ROW));
    let button = |right: f32| {
        Rect::from_min_size(Pos2::new(right - 20.0, head.top()), Vec2::new(20.0, ROW))
    };
    let remove = button(head.right() - 2.0);
    let later = button(remove.left());
    let earlier = button(later.left());
    let switch = Rect::from_min_max(head.min, Pos2::new(earlier.left() - 2.0, head.bottom()));
    let response = ui
        .interact(switch, ui.scope_id().with(("mfx_on", id)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(if device.on { "Switch this device off" } else { "Switch this device on" });
    let lamp = Pos2::new(head.left() + 11.0, head.center().y);
    if device.on {
        ui.painter().circle_filled(lamp, 4.0, accent);
    } else {
        ui.painter().circle_stroke(lamp, 3.5, Stroke::new(1.0, theme::DIM));
    }
    clipped_text(
        ui.painter(),
        Rect::from_min_max(Pos2::new(head.left() + 21.0, head.top()), switch.max),
        Align2::LEFT_CENTER,
        widgets::fx_name(kind),
        theme::small(),
        if device.on || response.hovered() { theme::TEXT } else { theme::DIM },
    );
    if response.clicked() {
        next.on = !device.on;
    }
    if index > 0 {
        let response = ui
            .interact(earlier, ui.scope_id().with(("mfx_left", id)), Sense::click())
            .tip("Run this device earlier");
        let ink = if response.hovered() { theme::TEXT } else { theme::DIM };
        widgets::left_icon(ui.painter(), earlier, ink);
        if response.clicked() {
            out.push(Command::MoveMasterEffect { from: index, to: index - 1 });
        }
    }
    if index + 1 < count {
        let response = ui
            .interact(later, ui.scope_id().with(("mfx_right", id)), Sense::click())
            .tip("Run this device later");
        let ink = if response.hovered() { theme::TEXT } else { theme::DIM };
        widgets::right_icon(ui.painter(), later, ink);
        if response.clicked() {
            out.push(Command::MoveMasterEffect { from: index, to: index + 1 });
        }
    }
    let response = ui
        .interact(remove, ui.scope_id().with(("mfx_remove", id)), Sense::click())
        .tip("Take this device off the master");
    let ink = if response.hovered() { theme::DANGER } else { theme::DIM };
    widgets::close_icon(ui.painter(), remove, ink);
    if response.clicked() {
        out.push(Command::RemoveMasterEffect(index));
    }

    // Body.
    let body = Rect::from_min_max(
        Pos2::new(rect.left() + 6.0, head.bottom() + 2.0),
        Pos2::new(rect.right() - 6.0, rect.bottom()),
    );
    let mut y = body.top();
    let mut row = |height: f32| {
        let row = Rect::from_min_size(Pos2::new(body.left(), y), Vec2::new(body.width(), height));
        y += height + 3.0;
        row
    };

    let mix = row(ROW);
    let moved = value_bar(
        ui,
        mix,
        ("mfx_mix", id),
        "Mix",
        device.amount,
        0.5,
        lit,
        "How strong the effect is on the whole picture. Autopilot leaves it as you set it",
    );
    let signal = status_mod_signal(model.status(), device.react.source);
    let reacting = device.on && device.react.source != AudioModSource::None;
    if reacting && device.react.amount.abs() >= 0.005 {
        // Where the music has the Mix right now.
        let now = (device.amount + device.react.amount * signal).clamp(0.0, 1.0);
        let x = (mix.left() + mix.width() * now).clamp(mix.left() + 1.0, mix.right() - 1.0);
        ui.painter().vline(x, mix.y_range(), Stroke::new(2.0, theme::ACCENT));
    }
    if !midi_learn_overlay(
        ui,
        mix,
        state,
        model,
        ("mfx_mix_midi", id),
        ControlEvent::SetMasterEffect { kind, value: 0.5 },
        out,
    ) && let Some(amount) = moved
    {
        next.amount = amount;
    }

    let (label, tip, default) = widgets::fx_param_meta(kind);
    if let Some(param) =
        value_bar(ui, row(ROW), ("mfx_param", id), label, device.param, default, lit, tip)
    {
        next.param = param;
    }

    let title = row(12.0);
    widgets::caption(ui.painter(), title.min, "REACTS TO");
    let gap = 3.0;
    let grid = row(19.0 * 2.0 + gap);
    let cell = Vec2::new((grid.width() + gap) / 4.0 - gap, 19.0);
    for (place, (source, name, about)) in SOURCES.into_iter().enumerate() {
        let at = Vec2::new((place % 4) as f32, (place / 4) as f32);
        let chip = Rect::from_min_size(grid.min + at * (cell + Vec2::splat(gap)), cell);
        let off = source == AudioModSource::None;
        let response = ui
            .interact(chip, ui.scope_id().with(("mfx_source", id, place)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .tip(if off { "The music does not move this effect" } else { about });
        let on = device.react.source == source;
        let (fill, ink) = match (on, off) {
            (true, true) => (theme::SELECTED, theme::TEXT),
            (true, false) => (theme::AMBER_DIM, theme::AMBER),
            (false, _) => (widgets::button_fill(&response, theme::SLOT), theme::DIM),
        };
        ui.painter().rect_filled(chip, theme::RADIUS - 1.0, fill);
        clipped_text(
            ui.painter(),
            chip.shrink2(Vec2::new(2.0, 0.0)),
            Align2::CENTER_CENTER,
            name,
            theme::small(),
            ink,
        );
        if response.clicked() && !on {
            next.react.source = source;
            if !off && device.react.amount.abs() < 0.005 {
                next.react.amount = FIRST_DEPTH;
            }
        }
    }

    let depth = device.react.amount;
    if let Some(depth) = bipolar_bar(
        ui,
        row(ROW),
        ("mfx_depth", id),
        "Reaction",
        &if depth.abs() < 0.005 { "0%".to_string() } else { format!("{:+.0}%", depth * 100.0) },
        depth,
        if reacting { theme::AMBER } else { theme::DIM },
        "How far the music moves the Mix. Right of centre adds to it, left takes away",
    ) {
        next.react.amount = (depth * 100.0).round() / 100.0;
    }

    if next != device {
        out.push(Command::SetMasterEffect { index, effect: next });
    }
}
