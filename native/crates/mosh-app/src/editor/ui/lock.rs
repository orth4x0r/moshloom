//! The show lock: the control window keeps drawing the running show and takes no input.
//!
//! Perform mode only hides panels; a stray click there still launches a clip. While the lock is on
//! the strip at the bottom is all that answers: Blackout, Freeze, and an Unlock that has to be
//! held. MIDI hardware is not part of the window and keeps working.
//!
//! The lock is never saved: the app always starts unlocked.

use egui::{Align2, Key, Rect, Sense};

use super::{EditorUi, UiAction, monitor, widgets};
use crate::editor::model::{Command, EditorModel, NoteSeverity};
use crate::editor::theme;

/// How long Unlock has to be held, in seconds.
pub const UNLOCK_HOLD: f64 = 1.0;

/// Lock the controls: whatever was half done in the window (a drag, a field, a dialog, a MIDI
/// control waiting to be learned) is dropped, because nothing could finish it. So is the test card:
/// the lock is for the show.
pub(super) fn lock(
    ctx: &egui::Context,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    state.controls_locked = true;
    state.unlock_held_since = None;

    if model.panels().help {
        out.push(Command::SetHelp(false));
    }
    state.settings_open = false;
    state.record_dir_draft = None;
    state.pending_gpu_choice = None;
    state.quit_confirm_open = false;
    state.confirm_delete_layer = None;
    state.pending_destructive = None;
    state.stop_all_armed_at = None;
    state.hovered_file = None;
    if state.midi_learn_mode {
        state.midi_learn_mode = false;
        state.midi_armed = None;
        state.actions.push(UiAction::ArmMidiLearn(None));
    }

    if state.master.test_card {
        state.master.test_card = false;
        state.actions.push(UiAction::SetMasterMix(state.master));
    }

    state.drag = None;
    state.marker_drag = None;
    state.preview_drag = None;
    state.draft = None;
    state.bpm_drag_value = None;
    state.bpm_edit_open = false;
    ctx.stop_dragging();
    egui::DragAndDrop::clear_payload(ctx);
    egui::Popup::close_all(ctx);
    ctx.memory_mut(|memory| {
        if let Some(id) = memory.focused() {
            memory.surrender_focus(id);
        }
    });
    ctx.request_repaint();
}

/// How a note about something the lock refused begins.
pub const REFUSED: &str = "Controls locked:";

/// Give the controls back, and take down a note that only says they are locked.
pub(super) fn unlock(state: &mut EditorUi, model: &EditorModel) {
    state.controls_locked = false;
    state.unlock_held_since = None;
    if let Some(text) = model.message().filter(|text| text.starts_with(REFUSED)) {
        state.message_seen = Some((text.to_string(), f64::NEG_INFINITY));
    }
}

/// `Ctrl+Shift+L`: a chord nobody presses by accident, so it also unlocks at once.
pub(super) fn chord_pressed(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        input.modifiers.command && input.modifiers.shift && input.key_pressed(Key::L)
    })
}

/// The keyboard while locked: the two emergency toggles.
pub(super) fn shortcuts(ctx: &egui::Context, state: &mut EditorUi) {
    let (blackout, hold) = ctx.input(|input| {
        let emergency = input.modifiers.shift && !input.modifiers.command && !input.modifiers.alt;
        (
            emergency && input.key_pressed(Key::B),
            emergency && input.key_pressed(Key::H),
        )
    });
    if blackout {
        state.master.blackout = !state.master.blackout;
    }
    if hold {
        state.master.hold = !state.master.hold;
    }
    if blackout || hold {
        state.actions.push(UiAction::SetMasterMix(state.master));
    }
}

/// The strip that takes the status bar's place while the controls are locked.
pub(super) fn bar(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel) {
    let rect = ui.max_rect();
    let now = ui.input(|input| input.time);
    let pad = theme::GAP * 2.0;
    let place = |x: f32, width: f32| {
        Rect::from_min_size(
            egui::pos2(x, rect.top() + 3.0),
            egui::vec2(width, rect.height() - 6.0),
        )
    };
    ui.painter().hline(
        rect.x_range(),
        rect.top(),
        egui::Stroke::new(1.0, theme::AMBER),
    );

    let unlock = place(rect.left() + pad, 176.0);
    let response = ui
        .interact(unlock, ui.scope_id().with("unlock_hold"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Hold for a second to unlock the controls (or press Ctrl+Shift+L)");
    if response.is_pointer_button_down_on() {
        let since = *state.unlock_held_since.get_or_insert(now);
        if now - since >= UNLOCK_HOLD {
            self::unlock(state, model);
        }
        ui.ctx().request_repaint();
    } else {
        state.unlock_held_since = None;
    }
    let progress = state
        .unlock_held_since
        .map_or(0.0, |since| ((now - since) / UNLOCK_HOLD).clamp(0.0, 1.0) as f32);
    ui.painter().rect_filled(unlock, theme::RADIUS, theme::AMBER_DIM);
    let mut filled = unlock;
    filled.set_width(unlock.width() * progress);
    ui.painter().rect_filled(filled, theme::RADIUS, theme::alpha(theme::AMBER, 0.45));
    let icon = Rect::from_min_size(unlock.min, egui::vec2(22.0, unlock.height()));
    widgets::lock_icon(ui.painter(), icon, theme::AMBER);
    ui.painter().text(
        egui::pos2(icon.right(), unlock.center().y),
        Align2::LEFT_CENTER,
        "LOCKED · hold to unlock",
        theme::small(),
        theme::AMBER,
    );

    let freeze = place(rect.right() - pad - 72.0, 72.0);
    let blackout = place(freeze.left() - theme::GAP - 72.0, 72.0);
    if monitor::pill_toggle(
        ui,
        blackout,
        "lock_blackout",
        "Blackout",
        state.master.blackout,
        theme::DANGER,
        theme::TEXT,
        "Black out the stage (Shift+B)",
    ) {
        state.master.blackout = !state.master.blackout;
        state.actions.push(UiAction::SetMasterMix(state.master));
    }
    if monitor::pill_toggle(
        ui,
        freeze,
        "lock_freeze",
        "Freeze",
        state.master.hold,
        theme::AMBER,
        theme::ON_ACCENT,
        "Hold the current frame on the stage (Shift+H)",
    ) {
        state.master.hold = !state.master.hold;
        state.actions.push(UiAction::SetMasterMix(state.master));
    }

    // What needs the performer (a lost display, a lost GPU) still reaches them.
    let message = Rect::from_min_max(
        egui::pos2(unlock.right() + pad, rect.top()),
        egui::pos2(blackout.left() - pad, rect.bottom()),
    );
    let (text, ink) = match model.message() {
        Some(text) if model.message_severity() == NoteSeverity::Error => (text, theme::DANGER),
        Some(text) if model.message_severity() == NoteSeverity::Warn => (text, theme::AMBER),
        _ => (
            "The mouse and keyboard are off here; MIDI controllers still work",
            theme::DIM,
        ),
    };
    if message.width() > 60.0 {
        widgets::clipped_text(
            ui.painter(),
            message,
            Align2::LEFT_CENTER,
            text,
            theme::small(),
            ink,
        );
    }
}
