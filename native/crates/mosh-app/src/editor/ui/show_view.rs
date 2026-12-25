//! The show view: what the window shows while the performer plays.
//!
//! Nobody operates the visuals during the set, so this is not a place to edit. It answers one
//! question from two metres away, "is everything all right?", with a card each for Autopilot, the
//! sound and the projector ([`crate::editor::readiness`]), and beside them the stage itself. A
//! card that is not green carries the one button that puts it right.
//!
//! ```text
//! | o Everything is running                      128.0 BPM   bar 17.3   00:42:10 |
//! |------------------------------------------------------------------------------|
//! |                                          |  AUTOPILOT   On                   |
//! |                                          |-----------------------------------|
//! |              the stage                   |  AUDIO       Ableton Live         |
//! |                                          |-----------------------------------|
//! |                                          |  PROJECTOR   Off    [Open]        |
//! | Now  drop · Tunnel + Fluid               |                                   |
//! | [1 intro] [2 verse] [3 build] [4 drop]   |                                   |
//! |------------------------------------------------------------------------------|
//! | Lock   Back to editing            message               Blackout   Freeze    |
//! ```
//!
//! `Start show` ([`start`]) opens it: one button for everything there used to be a menu each for.
//! It also locks the controls, and the cards' buttons are the only ones here the lock lets
//! through, because all they can do is get the show going again.

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::ShowMode;

use super::widgets::{self, Tip, clipped_text};
use super::{EditorUi, UiAction, lock, monitor, topbar};
use crate::core::SourceKind;
use crate::editor::model::{Command, EditorModel, NoteSeverity, bar_len_at};
use crate::editor::readiness::{self, Check, Fix, Inputs, Level};
use crate::editor::theme;
use crate::preview::fit;

/// Live may play this long without a sound before the audio card says so: longer than any break
/// inside a song.
const QUIET_AFTER: f64 = 10.0;
const HEADER: f32 = 56.0;
/// A row of scene buttons, with the gap under it.
const SCENE_ROW: f32 = 40.0;
/// From this width the cards stand in a column beside the stage; under it, in a row over it.
const SIDE_BY_SIDE: f32 = 900.0;

/// The three answers for the show as it is now.
pub(super) fn checks(state: &EditorUi, model: &EditorModel, now: f64) -> [Check; 3] {
    let project = model.project();
    readiness::checks(&Inputs {
        mode: project.mode,
        has_clips: !project.clips.is_empty(),
        status: model.status(),
        stage: &state.stage,
        master: &state.master,
        tap: &state.tap_status,
        line_in: state.settings.audio_mode == crate::settings::AudioCaptureMode::LineIn,
        quiet: state.quiet_since.is_some_and(|since| now - since >= QUIET_AFTER),
    })
}

/// Keep track of how long Live has been playing without a sound.
pub(super) fn listen(state: &mut EditorUi, model: &EditorModel, now: f64) {
    let status = model.status();
    let quiet = status.source.0 == SourceKind::Plugin
        && status.transport
        && status.mod_levels[3] == 0
        && status.mel.iter().all(|band| *band == 0);
    state.quiet_since = quiet.then(|| state.quiet_since.unwrap_or(now));
}

/// `Start show`: Autopilot on, the stage lit and on the projector, the controls locked, and this
/// view open. Whatever could not be put right by itself is what the cards then say.
pub(super) fn start(
    ctx: &egui::Context,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    state.preview_on = None;
    state.perform_mode = true;
    if state.show_started_at.is_some() {
        // Back from a look at the editors: nothing on the stage changes for that.
        lock::lock(ctx, state, model, out);
        return;
    }
    state.show_started_at = Some(ctx.input(|input| input.time));
    if model.project().mode == ShowMode::Session {
        apply(Fix::TurnOnAutopilot, state, model, out);
    }
    if model.status().locked {
        apply(Fix::ResumeAutopilot, state, model, out);
    }
    let on_projector = state.stage.output_mode.monitor_index().is_some_and(|index| {
        state.stage.displays.iter().any(|display| display.index == index && !display.primary)
    });
    if !on_projector {
        state.actions.push(UiAction::OpenProjector);
    }
    state.master.blackout = false;
    state.master.hold = false;
    state.master.test_card = false;
    state.master.monitor_source = crate::monitor::MonitorSource::Program;
    if state.master.opacity <= 0.05 {
        state.master.opacity = 1.0;
    }
    state.actions.push(UiAction::SetMasterMix(state.master));
    state.show_quickstart = false;
    lock::lock(ctx, state, model, out);
}

/// Do the one thing a card offers.
pub(super) fn apply(fix: Fix, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let mut mix = true;
    match fix {
        Fix::LightsOn => state.master.blackout = false,
        Fix::Unfreeze => state.master.hold = false,
        Fix::MasterUp => state.master.opacity = 1.0,
        Fix::TestCardOff => state.master.test_card = false,
        Fix::TurnOnAutopilot | Fix::ResumeAutopilot | Fix::OpenProjector | Fix::InstallPlugin => {
            mix = false;
        }
    }
    if mix {
        state.actions.push(UiAction::SetMasterMix(state.master));
    }
    match fix {
        Fix::TurnOnAutopilot => {
            out.push(Command::SetMode(ShowMode::Autopilot));
            if model.status().locked {
                out.push(Command::Lock(false));
            }
        }
        Fix::ResumeAutopilot => out.push(Command::Lock(false)),
        Fix::OpenProjector => state.actions.push(UiAction::OpenProjector),
        Fix::InstallPlugin => state.actions.push(UiAction::InstallTapPlugin),
        _ => {}
    }
}

/// A level's colour, for its mark and words, and the fill behind them.
pub(super) fn level_colors(level: Level) -> (Color32, Color32) {
    match level {
        Level::Good => (theme::ACCENT, theme::PANEL),
        Level::Attention => (theme::AMBER, theme::AMBER_DIM),
        Level::Problem => (theme::DANGER, theme::DANGER_DIM),
    }
}

/// A level's mark. The shape says it too, not only the colour: a tick, or an exclamation mark.
pub(super) fn level_mark(painter: &egui::Painter, center: Pos2, radius: f32, level: Level) {
    let (ink, _) = level_colors(level);
    painter.circle_filled(center, radius, ink);
    let stroke = Stroke::new((radius * 0.24).max(1.4), theme::ON_ACCENT);
    let at = |x: f32, y: f32| center + Vec2::new(x, y) * radius;
    if level == Level::Good {
        painter.line_segment([at(-0.45, 0.02), at(-0.12, 0.38)], stroke);
        painter.line_segment([at(-0.12, 0.38), at(0.48, -0.34)], stroke);
    } else {
        painter.line_segment([at(0.0, -0.52), at(0.0, 0.12)], stroke);
        painter.circle_filled(at(0.0, 0.46), stroke.width * 0.62, theme::ON_ACCENT);
    }
}

/// The whole window but the strip at the bottom. With the controls locked only the cards answer.
pub(super) fn draw(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let rect = ui.max_rect();
    let now = ui.input(|input| input.time);
    let checks = checks(state, model, now);
    header(ui, rect.with_max_y(rect.top() + HEADER), state, model, &checks, now);

    let body = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + HEADER), rect.max)
        .shrink2(Vec2::new(16.0, 0.0))
        .with_max_y(rect.bottom() - 12.0);
    let gap = 10.0;
    let (cards, stage) = if rect.width() >= SIDE_BY_SIDE {
        let width = (body.width() * 0.3).clamp(320.0, 520.0);
        (
            body.with_min_x(body.right() - width),
            body.with_max_x(body.right() - width - 16.0),
        )
    } else {
        let height = (body.height() * 0.36).clamp(132.0, 190.0);
        (
            body.with_max_y(body.top() + height),
            body.with_min_y(body.top() + height + gap),
        )
    };
    let beside = rect.width() >= SIDE_BY_SIDE;
    for (index, check) in checks.iter().enumerate() {
        let area = if beside {
            let height = (cards.height() - gap * 2.0) / 3.0;
            Rect::from_min_size(
                cards.min + Vec2::new(0.0, (height + gap) * index as f32),
                Vec2::new(cards.width(), height),
            )
        } else {
            let width = (cards.width() - gap * 2.0) / 3.0;
            Rect::from_min_size(
                cards.min + Vec2::new((width + gap) * index as f32, 0.0),
                Vec2::new(width, cards.height()),
            )
        };
        if card(ui, area, check)
            && let Some(fix) = check.fix
        {
            apply(fix, state, model, out);
        }
    }

    // The rest is there to be looked at while locked.
    let locked = state.controls_locked;
    let before = out.len();
    ui.scope(|ui| {
        if locked {
            ui.visuals_mut().disabled_alpha = 1.0;
            ui.disable();
        }
        let now_h = 46.0;
        let picture = stage.with_max_y(stage.bottom() - SCENE_ROW - now_h - 8.0);
        let bottom = picture_of_the_stage(ui, picture, state);
        let line = Rect::from_min_size(
            Pos2::new(stage.left(), bottom + 8.0),
            Vec2::new(stage.width(), now_h),
        );
        now_playing(ui, line, model);
        scenes(ui, stage.with_min_y(line.bottom()), model, out);
    });
    if locked {
        out.truncate(out.len().min(before));
    }
}

/// The answer to everything in one line, and the clocks.
fn header(
    ui: &mut egui::Ui,
    rect: Rect,
    state: &EditorUi,
    model: &EditorModel,
    checks: &[Check],
    now: f64,
) {
    let painter = ui.painter().clone();
    let status = model.status();
    let level = readiness::overall(checks);
    let y = rect.center().y;
    let left = rect.left() + 16.0;
    level_mark(&painter, Pos2::new(left + 11.0, y), 11.0, level);

    let mut right = rect.right() - 16.0;
    let mut clock = |text: String, width: f32, unit: &str| {
        painter.text(
            Pos2::new(right, y - 6.0),
            Align2::RIGHT_CENTER,
            text,
            FontId::proportional(20.0),
            theme::TEXT,
        );
        painter.text(
            Pos2::new(right, y + 13.0),
            Align2::RIGHT_CENTER,
            unit,
            theme::tiny(),
            theme::FAINT,
        );
        right -= width;
    };
    if let Some(at) = state.show_started_at {
        let seconds = (now - at).max(0.0) as u64;
        clock(
            format!("{}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60),
            96.0,
            "SHOW TIME",
        );
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs(1));
    }
    let beats = bar_len_at(&model.project().arrangement.sig_map, status.ppq);
    clock(
        topbar::position_label(status.bar, status.bar_phase, beats),
        84.0,
        "BAR",
    );
    clock(format!("{:.1}", status.tempo_bpm), 84.0, "BPM");

    let wrong = checks.iter().filter(|check| check.level > Level::Good).count();
    let headline = match (wrong, level) {
        (0, _) => "Everything is running".to_string(),
        (_, Level::Attention) if wrong == 1 => "Running, with one thing to check".to_string(),
        (_, Level::Attention) => format!("Running, with {wrong} things to check"),
        (1, _) => "One thing needs you".to_string(),
        _ => format!("{wrong} things need you"),
    };
    clipped_text(
        &painter,
        Rect::from_min_max(Pos2::new(left + 32.0, rect.top()), Pos2::new(right, rect.bottom())),
        Align2::LEFT_CENTER,
        &headline,
        FontId::proportional(24.0),
        theme::TEXT,
    );
}

/// One card. Returns whether its button was clicked.
fn card(ui: &mut egui::Ui, rect: Rect, check: &Check) -> bool {
    let (ink, fill) = level_colors(check.level);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 8.0, fill);
    if check.level > Level::Good {
        painter.rect_stroke(rect, 8.0, Stroke::new(1.5, ink), StrokeKind::Inside);
    }
    let inner = rect.shrink2(Vec2::new(14.0, 10.0));
    level_mark(&painter, Pos2::new(inner.left() + 8.0, inner.top() + 8.0), 8.0, check.level);
    painter.text(
        Pos2::new(inner.left() + 24.0, inner.top() + 8.0),
        Align2::LEFT_CENTER,
        check.name,
        theme::small(),
        if check.level == Level::Good { theme::DIM } else { theme::TEXT },
    );
    // As large as the card allows, the same in all three, and the longest title still whole.
    let size = (inner.width() / 9.0).min(inner.height() / 5.0).clamp(17.0, 38.0);
    let title = Rect::from_min_size(
        Pos2::new(inner.left(), inner.top() + 22.0),
        Vec2::new(inner.width(), size * 1.25 + 4.0),
    );
    clipped_text(
        &painter,
        title,
        Align2::LEFT_CENTER,
        &check.title,
        FontId::proportional(size),
        theme::TEXT,
    );

    let button_h = (inner.height() * 0.22).clamp(30.0, 42.0);
    let button = check.fix.map(|_| {
        Rect::from_min_size(
            Pos2::new(inner.left(), inner.bottom() - button_h),
            Vec2::new(inner.width().min(220.0), button_h),
        )
    });
    let detail = Rect::from_min_max(
        Pos2::new(inner.left(), title.bottom() + 2.0),
        Pos2::new(inner.right(), button.map_or(inner.bottom(), |button| button.top() - 6.0)),
    );
    // On a dim red or amber card the light text keeps its contrast; grey would not.
    let color = if check.level == Level::Good { theme::DIM } else { theme::TEXT };
    let galley = painter.layout(
        check.detail.clone(),
        FontId::proportional((size * 0.5).clamp(14.0, 17.0)),
        color,
        detail.width(),
    );
    painter.with_clip_rect(detail).galley(detail.min, galley, color);

    let (Some(fix), Some(button)) = (check.fix, button) else {
        return false;
    };
    let response = ui
        .interact(button, ui.scope_id().with(("fix", check.name)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    painter.rect_filled(
        button,
        theme::RADIUS,
        if response.hovered() { theme::TEXT } else { ink },
    );
    painter.text(
        button.center(),
        Align2::CENTER_CENTER,
        fix.label(),
        theme::strong(),
        theme::ON_ACCENT,
    );
    response.clicked()
}

/// What the projector shows, as large as `area` allows, at its top. Returns where it ends.
fn picture_of_the_stage(ui: &mut egui::Ui, area: Rect, state: &mut EditorUi) -> f32 {
    let painter = ui.painter().clone();
    let on = state.preview_enabled();
    let aspect = state.preview.as_ref().map_or(16.0 / 9.0, |(_, aspect)| *aspect);
    let (_, _, width, height) = fit(aspect, (area.width().max(1.0), area.height().max(1.0)));
    let picture = Rect::from_min_size(area.min, Vec2::new(width, height));
    painter.rect_filled(picture, 4.0, Color32::from_rgb(8, 9, 12));
    match state.preview.as_ref() {
        Some((texture, _)) if on => {
            painter.image(
                texture.id(),
                picture,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        _ => {
            painter.text(
                picture.center(),
                Align2::CENTER_CENTER,
                if on { "Waiting for the first frame" } else { "Preview paused (P)" },
                theme::body(),
                theme::FAINT,
            );
        }
    }
    if state.master.blackout {
        painter.rect_filled(picture, 4.0, theme::alpha(Color32::BLACK, 0.78));
        painter.text(
            picture.center(),
            Align2::CENTER_CENTER,
            "BLACKOUT",
            FontId::proportional(28.0),
            theme::DANGER,
        );
    }
    state.preview_shown |= on;
    picture.bottom()
}

/// The scene on stage, what is in it, and the one that comes next.
fn now_playing(ui: &mut egui::Ui, rect: Rect, model: &EditorModel) {
    let status = model.status();
    let project = model.project();
    let layers = project.session.layers.len().min(status.playing.len());
    let scene_name = |rows: &[Option<u16>]| {
        rows.iter()
            .take(layers)
            .flatten()
            .next()
            .and_then(|scene| project.session.scenes.get(usize::from(*scene)))
            .map(|scene| scene.name.clone())
    };
    let clips: Vec<&str> = status.playing[..layers]
        .iter()
        .flatten()
        .filter_map(|id| model.clip(*id))
        .map(|clip| clip.name.as_str())
        .collect();
    let painter = ui.painter();
    let next = scene_name(&status.queued);
    let right = if next.is_some() { rect.left() + rect.width() * 0.66 } else { rect.right() };
    let entry = |x: f32, limit: f32, caption: &str, ink, name: &str, more: &str| {
        widgets::caption(painter, Pos2::new(x, rect.top()), caption);
        let line = Rect::from_min_max(
            Pos2::new(x, rect.top() + 14.0),
            Pos2::new(limit, rect.bottom() - 6.0),
        );
        let text = if more.is_empty() { name.to_string() } else { format!("{name}  ·  {more}") };
        clipped_text(painter, line, Align2::LEFT_CENTER, &text, FontId::proportional(17.0), ink);
    };
    if clips.is_empty() {
        entry(rect.left(), right - 10.0, "NOW", theme::DIM, "Nothing on stage", "");
    } else {
        // In the Arrangement a clip has no scene.
        let scene = scene_name(&status.scene);
        let clips = clips.join(" + ");
        match scene.as_deref() {
            Some(scene) => entry(rect.left(), right - 10.0, "NOW", theme::TEXT, scene, &clips),
            None => entry(rect.left(), right - 10.0, "NOW", theme::TEXT, &clips, ""),
        }
    }
    if let Some(next) = next {
        entry(right, rect.right(), "NEXT", theme::AMBER, &next, "");
    }
}

/// The scenes as buttons, for a hand that wants to choose after all: as many rows as there is
/// room for. The rest stay on the keyboard and in the Session.
fn scenes(ui: &mut egui::Ui, rect: Rect, model: &EditorModel, out: &mut Vec<Command>) {
    let status = model.status();
    let scenes = &model.project().session.scenes;
    if scenes.is_empty() {
        return;
    }
    let gap = 6.0;
    let columns = (((rect.width() + gap) / (96.0 + gap)) as usize).clamp(1, 12);
    let rows = ((rect.height() / SCENE_ROW) as usize).max(1);
    let width = (rect.width() + gap) / columns as f32 - gap;
    for (index, scene) in scenes.iter().enumerate().take(columns * rows) {
        let at = Vec2::new((index % columns) as f32, (index / columns) as f32);
        let button = Rect::from_min_size(
            rect.min + at * Vec2::new(width + gap, SCENE_ROW),
            Vec2::new(width, SCENE_ROW - gap),
        );
        let on = status.scene.contains(&Some(index as u16));
        let queued = status.queued.contains(&Some(index as u16));
        let response = ui
            .interact(button, ui.scope_id().with(("show_scene", index)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .tip("Launch this scene now. Autopilot goes on from it.");
        let (fill, ink) = if queued {
            (theme::AMBER_DIM, theme::AMBER)
        } else if on {
            (theme::ACCENT, theme::ON_ACCENT)
        } else {
            (widgets::button_fill(&response, theme::RAISED), theme::TEXT)
        };
        ui.painter().rect_filled(button, theme::RADIUS, fill);
        clipped_text(
            ui.painter(),
            button.shrink2(Vec2::new(8.0, 0.0)),
            Align2::LEFT_CENTER,
            &format!("{}  {}", index + 1, scene.name),
            theme::body(),
            ink,
        );
        if response.clicked() {
            out.push(Command::LaunchScene(index));
        }
    }
}

/// The strip at the bottom while the controls are not locked.
pub(super) fn bar(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let rect = ui.max_rect();
    let pad = theme::GAP * 2.0;
    ui.painter().hline(rect.x_range(), rect.top(), theme::line());
    let place = |x: f32, width: f32| {
        Rect::from_min_size(
            Pos2::new(x, rect.top() + 3.0),
            Vec2::new(width, rect.height() - 6.0),
        )
    };
    let lock_rect = place(rect.left() + pad, 76.0);
    if widgets::flat_button(ui, lock_rect, "show_lock", "Lock", false)
        .tip("Lock the controls while you play (Ctrl+Shift+L)")
        .clicked()
    {
        if state.show_started_at.is_none() {
            state.show_started_at = Some(ui.input(|input| input.time));
        }
        lock::lock(ui.ctx(), state, model, out);
    }
    let back = place(lock_rect.right() + theme::GAP, 116.0);
    if widgets::flat_button(ui, back, "show_back", "Back to editing", false)
        .tip("Leave the show view (Tab). The show goes on and the projector stays as it is.")
        .clicked()
    {
        state.perform_mode = false;
    }
    let freeze = place(rect.right() - pad - 72.0, 72.0);
    let blackout = place(freeze.left() - theme::GAP - 72.0, 72.0);
    monitor::emergency(ui, state, blackout, freeze, "show");

    let message = Rect::from_min_max(
        Pos2::new(back.right() + pad, rect.top()),
        Pos2::new(blackout.left() - pad, rect.bottom()),
    );
    let ink = match model.message_severity() {
        NoteSeverity::Error => theme::DANGER,
        NoteSeverity::Warn => theme::AMBER,
        NoteSeverity::Info => theme::DIM,
    };
    if let Some(text) = model.message()
        && message.width() > 60.0
    {
        clipped_text(ui.painter(), message, Align2::LEFT_CENTER, text, theme::small(), ink);
    }
}

/// The start strip under the top bar of a new show: the same three answers in a line, each with
/// its button, and what they add up to.
pub(super) fn strip(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let rect = ui.max_rect();
    let now = ui.input(|input| input.time);
    let checks = checks(state, model, now);
    let close = Rect::from_min_size(
        Pos2::new(rect.right() - 22.0, rect.center().y - 10.0),
        Vec2::new(22.0, 20.0),
    );
    if widgets::ghost_icon(ui, close, "strip_close", theme::DIM, false, widgets::close_icon)
        .tip("Hide this strip. Help > Show checklist brings it back.")
        .clicked()
    {
        state.show_quickstart = false;
    }
    let width = (close.left() - rect.left() - 12.0) / 3.0;
    for (index, check) in checks.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(rect.left() + width * index as f32, rect.top()),
            Vec2::new(width - 12.0, rect.height()),
        );
        let y = cell.center().y;
        level_mark(ui.painter(), Pos2::new(cell.left() + 7.0, y), 6.5, check.level);
        let mut right = cell.right();
        if let Some(fix) = check.fix {
            let text = ui
                .painter()
                .layout_no_wrap(fix.label().to_string(), theme::small(), theme::TEXT)
                .size()
                .x;
            let button = Rect::from_min_max(
                Pos2::new((right - text - 16.0).max(cell.left() + 60.0), y - 10.0),
                Pos2::new(right, y + 10.0),
            );
            if widgets::flat_button(ui, button, ("strip_fix", index), fix.label(), false)
                .tip(check.detail.clone())
                .clicked()
            {
                apply(fix, state, model, out);
            }
            right = button.left() - 6.0;
        }
        let words = Rect::from_min_max(
            Pos2::new(cell.left() + 20.0, cell.top()),
            Pos2::new(right, cell.bottom()),
        );
        let name = match check.name {
            "AUTOPILOT" => "Autopilot",
            "AUDIO" => "Audio",
            _ => "Projector",
        };
        clipped_text(
            ui.painter(),
            words,
            Align2::LEFT_CENTER,
            &format!("{name}: {}", check.title.to_lowercase().replace("ableton live", "Ableton Live")),
            theme::small(),
            theme::TEXT,
        );
        ui.interact(words, ui.scope_id().with(("strip_check", index)), Sense::hover())
            .tip(check.detail.clone());
    }
}
