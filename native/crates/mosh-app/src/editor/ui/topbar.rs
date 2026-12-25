//! The one bar at the top: where the show is and what it is doing, readable from a step back.
//!
//! In Live's order: the menu, tempo, launch quantize and position; then what drives the stage,
//! what it hears (source and song) and what it makes of it (energy, builds and drops); and at the
//! right end the view, the output and `Start show`.
//!
//! What fits is decided by [`top_bar_plan`], a pure function of the width: a narrow window drops
//! the frame times, the song, the help button and the long labels, and never overlaps.

use egui::{Align2, Pos2, Rect, Vec2};
use mosh_core::{LaunchQuantize, ShowMode};

use crate::editor::ui::widgets::Tip;
use crate::budget::{CPU_MS_PER_FRAME, GPU_MS_PER_FRAME};
use crate::core::{SourceKind, TempoSource};
use crate::editor::model::{Command, EditorModel, View, bar_len_at};
use crate::editor::readiness;
use crate::editor::theme;
use crate::editor::ui::widgets::{self, caption, clipped_text};
use crate::editor::ui::{EditorUi, QUANTIZES, UiAction, quantize_label, show_view};
use crate::monitor::OutputMode;
use crate::preview::fit;

const MENU: f32 = 118.0;
const MENU_COMPACT: f32 = 32.0;
const POSITION: f32 = 56.0;
const FRAME: f32 = 62.0;
const PREVIEW: f32 = 86.0;
const QUANTIZE: f32 = 70.0;
const HELP: f32 = 26.0;

/// What the top bar shows at a given width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopBarPlan {
    /// The `?` button (`F1` and the Help menu open the same list).
    pub help: bool,
    /// Short labels on every switch, and launch quantize left to the status bar.
    pub compact: bool,
    /// The program's and the show's name beside the menu button (the window's title has both).
    pub name: bool,
    /// The song name's width; 0 hides it.
    pub song: f32,
    pub frame: bool,
    pub preview: bool,
    /// The width everything shown adds up to, gaps included.
    pub used: f32,
}

impl TopBarPlan {
    /// The menu button, with the program's and the show's name where there is room.
    fn menu(self) -> f32 {
        if self.name { MENU } else { MENU_COMPACT }
    }

    fn view(self) -> f32 {
        2.0 * if self.compact { 38.0 } else { 62.0 }
    }

    fn mode(self) -> f32 {
        3.0 * if self.compact { 33.0 } else { 60.0 }
    }

    fn lamps(self) -> f32 {
        3.0 * if self.compact { 26.0 } else { 36.0 }
    }

    fn source(self) -> f32 {
        if self.compact { 74.0 } else { 94.0 }
    }

    /// Tempo readout (`{:.1}`) plus `÷2`, `×2`, `Tap`, and source pill above.
    fn tempo(self) -> f32 {
        if self.compact { 110.0 } else { 126.0 }
    }

    fn intensity(self) -> f32 {
        if self.compact { 62.0 } else { 84.0 }
    }

    fn stage(self) -> f32 {
        if self.compact { 70.0 } else { 84.0 }
    }

    /// The `Start show` button.
    fn start(self) -> f32 {
        if self.compact { 50.0 } else { 100.0 }
    }

    /// The gap between groups.
    fn pad(self) -> f32 {
        if self.compact { 6.0 } else { 11.0 }
    }
}

/// Decide what fits in `width`: the essentials always, then full labels, the song, the names, the
/// help button, the preview and the frame times as room allows.
pub fn top_bar_plan(width: f32) -> TopBarPlan {
    let total = |plan: TopBarPlan| {
        let mut items = vec![
            plan.menu(),
            plan.tempo(),
            POSITION,
            plan.mode(),
            plan.source(),
            plan.intensity(),
            plan.lamps(),
            plan.view(),
            plan.stage(),
            plan.start(),
        ];
        if !plan.compact {
            items.push(QUANTIZE);
        }
        if plan.help {
            items.push(HELP);
        }
        if plan.song > 0.0 {
            items.push(plan.song);
        }
        if plan.frame {
            items.push(FRAME);
        }
        if plan.preview {
            items.push(PREVIEW);
        }
        items.iter().sum::<f32>() + plan.pad() * (items.len() as f32 + 1.0)
    };
    let mut plan = TopBarPlan {
        help: false,
        compact: true,
        name: false,
        song: 0.0,
        frame: false,
        preview: false,
        used: 0.0,
    };
    // Each step is kept only if the bar still fits with it.
    let steps: [fn(&mut TopBarPlan); 6] = [
        |plan| plan.compact = false,
        |plan| plan.song = 72.0,
        |plan| plan.name = true,
        |plan| plan.help = true,
        |plan| plan.preview = true,
        |plan| plan.frame = true,
    ];
    for step in steps {
        let mut next = plan;
        step(&mut next);
        if total(next) <= width {
            plan = next;
        }
    }
    // Whatever is left over goes to the song name, which is the one thing that can be long.
    if plan.song > 0.0 {
        plan.song = (plan.song + (width - total(plan))).clamp(72.0, 220.0);
    }
    plan.used = total(plan);
    plan
}

/// `Start show`: the one button between opening the app and playing. Its mark says how the show
/// stands already. Once started, it goes back to the show view.
fn start_button(
    ui: &mut egui::Ui,
    rect: Rect,
    compact: bool,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let now = ui.input(|input| input.time);
    let checks = show_view::checks(state, model, now);
    let started = state.show_started_at.is_some();
    let mut tip = if started {
        "Back to the show view, with the controls locked.".to_string()
    } else {
        "Start show: turns Autopilot on, puts the stage on the projector and locks the controls."
            .to_string()
    };
    for check in &checks {
        tip.push_str(&format!("\n{}: {}", check.name, check.title));
    }
    let response = ui
        .interact(rect, ui.scope_id().with("start_show"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(tip);
    let painter = ui.painter();
    painter.rect_filled(rect, theme::RADIUS, widgets::button_fill(&response, theme::RAISED));
    painter.rect_stroke(
        rect,
        theme::RADIUS,
        egui::Stroke::new(1.0, theme::ACCENT),
        egui::StrokeKind::Inside,
    );
    let mut words = rect.shrink2(Vec2::new(4.0, 0.0));
    if !compact {
        let center = Pos2::new(rect.left() + 14.0, rect.center().y);
        show_view::level_mark(painter, center, 6.5, readiness::overall(&checks));
        words.min.x += 18.0;
    }
    clipped_text(
        painter,
        words,
        Align2::CENTER_CENTER,
        match (compact, started) {
            (true, false) => "Start",
            (true, true) => "Show",
            (false, false) => "Start show",
            (false, true) => "Show view",
        },
        if compact { theme::small() } else { theme::strong() },
        theme::TEXT,
    );
    if response.clicked() {
        show_view::start(ui.ctx(), state, model, out);
    }
}

/// When a launched clip or scene comes in, in Live's words.
fn quantize_menu(ui: &mut egui::Ui, area: Rect, current: LaunchQuantize, out: &mut Vec<Command>) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(area).id_salt("quantize_menu"), |ui| {
        ui.spacing_mut().button_padding = Vec2::new(7.0, 3.0);
        ui.spacing_mut().interact_size.y = area.height();
        egui::ComboBox::from_id_salt("quantize")
            .width(area.width())
            .truncate()
            .selected_text(quantize_label(current))
            .show_ui(ui, |ui| {
                for kind in QUANTIZES {
                    if ui.selectable_label(kind == current, quantize_label(kind)).clicked() {
                        out.push(Command::SetQuantize(kind));
                    }
                }
            })
            .response
            .tip("Launch quantization: a launched clip or scene waits for the next beat, bar or four bars.");
    });
}

/// Bar and beat as Live's transport shows them: `17.3` is the third beat of bar 17.
pub fn position_label(bar: i64, bar_phase: f32, beats_per_bar: f64) -> String {
    let beats = beats_per_bar.max(1.0);
    let beat = ((f64::from(bar_phase.clamp(0.0, 0.999_9)) * beats).floor() as i64 + 1).max(1);
    format!("{}.{}", bar + 1, beat)
}

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let rect = ui.max_rect();
    let plan = top_bar_plan(rect.width());
    let status = *model.status();
    let project = model.project();
    let painter = ui.painter().clone();
    painter.hline(rect.x_range(), rect.bottom() - 0.5, theme::line());

    let top = rect.top() + 5.0;
    let control_top = rect.top() + 20.0;
    let control_h = 25.0;
    let pad = plan.pad();
    let mut x = rect.left() + pad;
    // A hairline between "what drives the show", "what it hears" and "what it makes of it".
    let divide = |x: f32| {
        painter.vline(
            (x - pad * 0.5).round() + 0.5,
            (rect.top() + 10.0)..=(rect.bottom() - 10.0),
            egui::Stroke::new(1.0, theme::RAISED),
        );
    };
    // A group: its caption, and the rectangle its control goes in.
    let group = |x: &mut f32, width: f32, title: &str| -> Rect {
        caption(&painter, Pos2::new(*x, top), title);
        let area = Rect::from_min_size(Pos2::new(*x, control_top), Vec2::new(width, control_h));
        *x += width + pad;
        area
    };

    // The menu: everything the bar has no button for, under the show's own name.
    let menu = Rect::from_min_size(
        Pos2::new(x - 4.0, rect.top() + 6.0),
        Vec2::new(plan.menu() + 4.0, rect.height() - 12.0),
    );
    x += plan.menu() + pad;
    let response = ui
        .interact(menu, ui.scope_id().with("app_menu"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
    if open || response.hovered() {
        painter.rect_filled(
            menu,
            theme::RADIUS,
            if open { theme::SELECTED } else { theme::HOVER },
        );
    }
    let modified = model.modified();
    let icon = Rect::from_min_size(menu.min, Vec2::new(28.0, menu.height()));
    widgets::menu_icon(&painter, icon, theme::TEXT);
    let show_name = model
        .path()
        .and_then(|path| path.rsplit(['/', '\\']).next())
        .unwrap_or("new show")
        .to_string();
    if !plan.name {
        if modified {
            painter.circle_filled(icon.right_top() + Vec2::new(-4.0, 9.0), 3.0, theme::AMBER);
        }
    } else {
        let line = |top: f32, bottom: f32| {
            Rect::from_min_max(
                Pos2::new(icon.right() + 2.0, menu.top() + top),
                Pos2::new(menu.right() - 4.0, menu.top() + bottom),
            )
        };
        let logo = state.wordmark(ui.ctx());
        let row = line(3.0, 21.0);
        let size = logo.size_vec2() * (row.width() / logo.size_vec2().x);
        painter.image(
            logo.id(),
            Rect::from_min_size(Pos2::new(row.left(), row.center().y - size.y / 2.0), size),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        let mut name = line(21.0, 36.0);
        if modified {
            painter.circle_filled(Pos2::new(name.left() + 3.0, name.center().y), 2.5, theme::AMBER);
            name.min.x += 10.0;
        }
        clipped_text(
            &painter,
            name,
            Align2::LEFT_CENTER,
            &show_name,
            theme::tiny(),
            if modified { theme::AMBER } else { theme::FAINT },
        );
    }
    egui::Popup::menu(&response).show(|ui| {
        crate::editor::ui::app_menu(ui, state, model, out);
    });
    response.tip(if modified {
        format!("Menu · {show_name} has unsaved changes (Ctrl+S)")
    } else {
        format!("Menu · {show_name}")
    });

    let tempo_source = if status.tempo_source != TempoSource::Audio {
        status.tempo_source
    } else if status.manual_bpm {
        TempoSource::Manual
    } else if status.midi_sync {
        TempoSource::Midi
    } else {
        TempoSource::Audio
    };
    let is_manual = tempo_source == TempoSource::Manual;
    let is_midi = matches!(tempo_source, TempoSource::Midi | TempoSource::MidiStopped);
    let area = group(&mut x, plan.tempo(), "BPM");
    let (pill_label, pill_bg, pill_stroke, pill_fg, pill_tip) = match tempo_source {
        TempoSource::Live => (
            "LIVE",
            theme::ACCENT_DIM,
            theme::ACCENT,
            theme::ACCENT,
            "Tempo locked to Ableton Live via Tap plugin",
        ),
        TempoSource::SongAsd => (
            "ASD",
            theme::ACCENT_DIM,
            theme::ACCENT,
            theme::ACCENT,
            "Tempo locked to Ableton .asd warp grid",
        ),
        TempoSource::Midi => (
            "MIDI",
            theme::PURPLE_DIM,
            theme::PURPLE,
            theme::TEXT,
            "Tempo synced to external MIDI Clock (0xF8)",
        ),
        TempoSource::MidiStopped => (
            "MIDI·STOP",
            theme::AMBER_DIM,
            theme::AMBER,
            theme::AMBER,
            "External MIDI Clock connected (transport stopped)",
        ),
        TempoSource::Audio => (
            "AUDIO",
            theme::RAISED,
            theme::SELECTED,
            theme::DIM,
            "Tempo estimated automatically from audio",
        ),
        TempoSource::Manual => (
            "MANUAL ×",
            theme::AMBER_DIM,
            theme::AMBER,
            theme::AMBER,
            "Manual BPM override active — click to return to Auto sync",
        ),
    };
    let pill_text_w = painter
        .layout_no_wrap(pill_label.to_string(), theme::tiny(), pill_fg)
        .size()
        .x;
    let pill_w = (pill_text_w + 10.0).clamp(38.0, (area.width() - 26.0).max(38.0));
    let pill_rect = Rect::from_min_size(
        Pos2::new(area.right() - pill_w, rect.top() + 2.0),
        Vec2::new(pill_w, 15.0),
    );
    if is_manual {
        let pill_resp = ui
            .interact(
                pill_rect,
                ui.scope_id().with("tempo_source_manual_clear"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .tip(pill_tip);
        let hot = pill_resp.hovered();
        painter.rect_filled(
            pill_rect,
            3.0,
            if hot { theme::AMBER } else { pill_bg },
        );
        painter.rect_stroke(
            pill_rect,
            3.0,
            egui::Stroke::new(1.0, pill_stroke),
            egui::StrokeKind::Inside,
        );
        painter.text(
            pill_rect.center(),
            Align2::CENTER_CENTER,
            pill_label,
            theme::tiny(),
            if hot { theme::ON_ACCENT } else { pill_fg },
        );
        if pill_resp.clicked() {
            state.bpm_edit_open = false;
            state.bpm_drag_value = None;
            state.actions.push(UiAction::SetManualBpm(None));
        }
    } else {
        painter.rect_filled(pill_rect, 3.0, pill_bg);
        painter.rect_stroke(
            pill_rect,
            3.0,
            egui::Stroke::new(1.0, pill_stroke),
            egui::StrokeKind::Inside,
        );
        painter.text(
            pill_rect.center(),
            Align2::CENTER_CENTER,
            pill_label,
            theme::tiny(),
            pill_fg,
        );
        ui.interact(
            pill_rect,
            ui.scope_id().with("tempo_source_badge"),
            egui::Sense::hover(),
        )
        .tip(pill_tip);
    }

    // Number, then one row of three cells: half, double, tap.
    let cell_w = if plan.compact { 20.0 } else { 22.0 };
    let tap_w = if plan.compact { 24.0 } else { 26.0 };
    let cells = Rect::from_min_max(
        Pos2::new(area.right() - cell_w * 2.0 - tap_w, area.center().y - 10.0),
        Pos2::new(area.right(), area.center().y + 10.0),
    );
    painter.rect_filled(cells, theme::RADIUS, theme::RAISED);
    let mut tempo_cell = |left: f32, width: f32, id: &str, label: &str, ink, tip: &str| -> bool {
        let cell = Rect::from_min_size(Pos2::new(left, cells.top()), Vec2::new(width, cells.height()));
        widgets::ghost_button(ui, cell, id, label, ink, false)
            .tip(tip)
            .clicked()
    };
    if tempo_cell(
        cells.left(),
        cell_w,
        "bpm_d2",
        "÷2",
        theme::DIM,
        "Halve tempo (÷2) — fix double-time BPM lock",
    ) {
        state.actions.push(UiAction::NudgeBpmFactor(0.5));
    }
    if tempo_cell(
        cells.left() + cell_w,
        cell_w,
        "bpm_x2",
        "×2",
        theme::DIM,
        "Double tempo (×2) — fix half-time BPM lock",
    ) {
        state.actions.push(UiAction::NudgeBpmFactor(2.0));
    }
    if tempo_cell(
        cells.left() + cell_w * 2.0,
        tap_w,
        "tap_tempo",
        "Tap",
        if is_manual { theme::AMBER } else { theme::TEXT },
        "Tap tempo (T) — sets manual BPM and resyncs beat phase.\nClick MANUAL × or double-click BPM to return to Auto.",
    ) {
        state.actions.push(UiAction::TapTempo);
    }

    let bpm_area = Rect::from_min_max(area.min, Pos2::new(cells.left() - 2.0, area.bottom()));
    let bpm_edit_id = ui.scope_id().with("bpm_inline_edit");
    if state.bpm_edit_open {
        let dbl_click = ui.input(|i| {
            i.pointer.button_double_clicked(egui::PointerButton::Primary)
                && i.pointer.latest_pos().is_some_and(|p| bpm_area.contains(p))
        });
        if dbl_click {
            state.bpm_edit_open = false;
            ui.ctx().memory_mut(|m| m.surrender_focus(bpm_edit_id));
            state.actions.push(UiAction::SetManualBpm(None));
        } else {
            let mut edit_resp = None;
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(bpm_area).id_salt("bpm_edit_scope"),
                |ui| {
                    let r = ui.add_sized(
                        bpm_area.size(),
                        egui::TextEdit::singleline(&mut state.bpm_edit_buf)
                            .id(bpm_edit_id)
                            .font(theme::body())
                            .align(Align2::CENTER_CENTER),
                    );
                    edit_resp = Some(r);
                },
            );
            if let Some(resp) = edit_resp {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    state.bpm_edit_open = false;
                    ui.ctx().memory_mut(|m| m.surrender_focus(bpm_edit_id));
                } else if resp.lost_focus() {
                    if let Ok(val) = state.bpm_edit_buf.trim().parse::<f32>()
                        && val.is_finite()
                    {
                        let clamped = val.clamp(40.0, 240.0);
                        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if enter || state.bpm_edit_buf.trim() != state.bpm_edit_seed.trim() {
                            state.actions.push(UiAction::SetManualBpm(Some(clamped)));
                        }
                    }
                    state.bpm_edit_open = false;
                }
            }
        }
    } else {
        let bpm_resp = ui
            .interact(bpm_area, ui.scope_id().with("bpm_drag"), egui::Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::ResizeVertical)
            .tip(if is_manual {
                "Manual BPM override active.\nDrag up/down to adjust, click to type BPM, click MANUAL × or double-click for Auto."
            } else if is_midi {
                "Synced to external MIDI Clock.\nDrag up/down or click to type manual override, or press T / click Tap."
            } else {
                "Auto tempo.\nDrag up/down or click to type BPM, or press T / click Tap."
            });
        let shown_bpm = state.bpm_drag_value.unwrap_or(status.tempo_bpm);
        let bpm_font = if plan.compact {
            egui::FontId::proportional(17.5)
        } else {
            theme::big()
        };
        painter.text(
            bpm_area.left_center(),
            Align2::LEFT_CENTER,
            format!("{:.1}", shown_bpm),
            bpm_font,
            if is_manual {
                theme::AMBER
            } else if bpm_resp.hovered() || bpm_resp.dragged() || is_midi {
                theme::ACCENT
            } else {
                theme::TEXT
            },
        );
        if bpm_resp.double_clicked() {
            state.bpm_drag_value = None;
            state.actions.push(UiAction::SetManualBpm(None));
        } else if bpm_resp.drag_started() {
            state.bpm_drag_value = Some(if status.tempo_bpm >= 40.0 {
                status.tempo_bpm
            } else {
                120.0
            });
        } else if bpm_resp.dragged() {
            let dy = -bpm_resp.drag_delta().y;
            let base = state.bpm_drag_value.unwrap_or(if status.tempo_bpm >= 40.0 {
                status.tempo_bpm
            } else {
                120.0
            });
            let next = (base + dy * 0.25).clamp(40.0, 240.0);
            state.bpm_drag_value = Some(next);
            if dy.abs() > 0.05 {
                state.actions.push(UiAction::SetManualBpm(Some(next)));
            }
        } else {
            state.bpm_drag_value = None;
            if bpm_resp.clicked() {
                state.bpm_edit_open = true;
                state.bpm_edit_buf = format!("{:.1}", status.tempo_bpm.clamp(40.0, 240.0));
                state.bpm_edit_seed = state.bpm_edit_buf.clone();
                ui.ctx().memory_mut(|m| m.request_focus(bpm_edit_id));
            }
        }
    }

    // Launch quantize, where Live has it. A narrow window has it in the status bar.
    if !plan.compact {
        let area = group(&mut x, QUANTIZE, "LAUNCH");
        quantize_menu(ui, area, project.session.quantize, out);
    }

    // Position, with the bar's progress under it.
    let area = group(&mut x, POSITION, "BAR");
    let beats = bar_len_at(&project.arrangement.sig_map, status.ppq);
    painter.text(
        area.left_center(),
        Align2::LEFT_CENTER,
        position_label(status.bar, status.bar_phase, beats),
        theme::big(),
        if status.transport {
            theme::ACCENT
        } else {
            theme::TEXT
        },
    );
    let track = Rect::from_min_size(
        Pos2::new(area.left(), area.bottom() + 1.0),
        Vec2::new(POSITION - 6.0, 2.0),
    );
    painter.rect_filled(track, 1.0, theme::RAISED);
    painter.rect_filled(
        Rect::from_min_size(
            track.min,
            Vec2::new(track.width() * status.bar_phase.clamp(0.0, 1.0), 2.0),
        ),
        1.0,
        theme::ACCENT,
    );

    divide(x);
    // Show mode: what drives the stage.
    let area = group(&mut x, plan.mode(), "STAGE FOLLOWS");
    let labels: [&str; 3] = if plan.compact {
        ["Arr", "Man", "Auto"]
    } else {
        ["Arrange", "Manual", "Autopilot"]
    };
    let modes = [ShowMode::Arrangement, ShowMode::Session, ShowMode::Autopilot];
    if let Some(index) = widgets::segmented(
        ui,
        area,
        "mode",
        &labels,
        modes.iter().position(|mode| *mode == project.mode),
        &[
            "Arrangement: the visuals follow Live's playhead along the Arrangement (M cycles)",
            "Manual: launch scenes and clips by hand (M cycles)",
            "Autopilot: changes scenes by itself on drops and energy changes (M cycles)",
        ],
    ) {
        out.push(Command::SetMode(modes[index]));
    }

    // Source: built-in Song player, Ableton Live Tap, System Loopback / Line-In, or Silent.
    let area = group(&mut x, plan.source(), "AUDIO");
    // Add a song: a small plus at the end of the source, where the audio comes from.
    let song_btn_rect = Rect::from_min_size(
        Pos2::new(area.right() - 20.0, area.center().y - 10.0),
        Vec2::splat(20.0),
    );
    let song_btn_resp = ui
        .interact(
            song_btn_rect,
            ui.scope_id().with("top_add_song"),
            egui::Sense::click(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(
            "Add / queue songs (.mp3, .wav, .flac, .ogg, .m4a) or Ableton .asd warp files.\nSibling .asd warp markers auto-lock exact BPM & beat grid.",
        );
    painter.rect_filled(
        song_btn_rect,
        theme::RADIUS,
        if song_btn_resp.hovered() { theme::HOVER } else { theme::RAISED },
    );
    widgets::plus_icon(&painter, song_btn_rect, theme::TEXT);
    if song_btn_resp.clicked() {
        state.actions.push(UiAction::PickSongFiles);
    }

    let is_line_in = state.settings.audio_mode == crate::settings::AudioCaptureMode::LineIn;
    let (dot, label) = match status.source.0 {
        SourceKind::Song => (theme::ACCENT, "Song"),
        SourceKind::Plugin => (theme::ACCENT, "Live"),
        SourceKind::Loopback if is_line_in => {
            (theme::ACCENT, if plan.compact { "Mic" } else { "Mic/Line" })
        }
        SourceKind::Loopback => (theme::WARN, if plan.compact { "loop" } else { "loopback" }),
        SourceKind::Silent => (theme::FAINT, "silent"),
    };
    let has_song = state.song.current.is_some();
    let show_audio_play = has_song && plan.song <= 0.0;
    let source_area = Rect::from_min_max(
        area.min,
        Pos2::new(
            song_btn_rect.left() - if show_audio_play { 22.0 } else { 2.0 },
            area.bottom(),
        ),
    );
    painter.circle_filled(Pos2::new(source_area.left() + 4.0, source_area.center().y), 3.5, dot);
    clipped_text(
        &painter,
        Rect::from_min_max(
            Pos2::new(source_area.left() + 12.0, source_area.top()),
            source_area.max,
        ),
        Align2::LEFT_CENTER,
        label,
        if show_audio_play { theme::small() } else { theme::body() },
        theme::TEXT,
    );
    if show_audio_play {
        let play_rect = Rect::from_min_size(
            Pos2::new(song_btn_rect.left() - 21.0, area.center().y - 10.0),
            Vec2::splat(20.0),
        );
        let play_resp = ui
            .interact(
                play_rect,
                ui.scope_id().with("top_audio_song_play"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .tip(if state.song.playing {
                "Pause song (Space)"
            } else {
                "Play song (Space)"
            });
        painter.rect_filled(
            play_rect,
            theme::RADIUS,
            if play_resp.hovered() { theme::HOVER } else { theme::RAISED },
        );
        let ink = if state.song.playing { theme::ACCENT } else { theme::TEXT };
        if state.song.playing {
            widgets::pause_icon(&painter, play_rect, ink);
        } else {
            widgets::play_icon(&painter, play_rect, ink);
        }
        if play_resp.clicked() {
            state.actions.push(UiAction::SongTogglePlay);
        }
    }
    let source_resp = ui
        .interact(source_area, ui.scope_id().with("source"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(match status.source.0 {
            SourceKind::Song => {
                "Built-in Song player: playing audio to speakers & driving visuals in sync (with .asd warp lock when available).\nClick to open the Songs & Queue tab."
            }
            SourceKind::Plugin => {
                "Audio bridge (ilanaVisual Tap on master): audio and transport.\nClick to open the Songs tab or load an .mp3/.wav."
            }
            SourceKind::Loopback if is_line_in => {
                "Line-In / Microphone audio input: listening to your selected capture device.\nClick to open the Songs tab, or click '+' / drop an audio or .asd file."
            }
            SourceKind::Loopback => {
                "System Loopback: listening to your speakers (Spotify, YouTube, DJ app).\nClick to open the Songs tab, or click '+' / drop an audio or .asd file."
            }
            SourceKind::Silent => {
                "No audio detected yet.\nClick '+' or drop an audio / .asd file, use the Tap bridge, or sync via MIDI."
            }
        });
    if source_resp.clicked() {
        state.perform_mode = false;
        state.browser_tab = crate::editor::ui::BrowserTab::Songs;
        if !model.panels().browser {
            out.push(Command::SetBrowser(true));
        }
    }

    if plan.song > 0.0 {
        let has_song = state.song.current.is_some();
        let song_caption = if has_song && state.song.asd_bpm.is_some() {
            "SONG · ASD"
        } else {
            "SONG"
        };
        let area = group(&mut x, plan.song, song_caption);
        let text_area = if has_song {
            let play_r = Rect::from_min_size(area.min, Vec2::new(26.0, area.height()));
            let playing = state.song.playing;
            let play_resp = ui
                .interact(play_r, ui.scope_id().with("top_song_play"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .tip(if playing {
                    "Pause song (Space)"
                } else {
                    "Play song (Space)"
                });
            painter.rect_filled(
                play_r,
                theme::RADIUS,
                if play_resp.hovered() {
                    theme::HOVER
                } else {
                    theme::RAISED
                },
            );
            if playing {
                widgets::pause_icon(&painter, play_r, theme::ACCENT);
            } else {
                widgets::play_icon(&painter, play_r, theme::TEXT);
            }
            if play_resp.clicked() {
                state.actions.push(UiAction::SongTogglePlay);
            }
            Rect::from_min_max(Pos2::new(play_r.right() + 6.0, area.top()), area.max)
        } else {
            area
        };
        let name = state.song.current.as_deref().or_else(|| {
            status
                .song
                .and_then(|song| project.arrangement.songs.get(usize::from(song)))
                .map(|song| song.name.as_str())
        });
        clipped_text(
            &painter,
            text_area,
            Align2::LEFT_CENTER,
            name.unwrap_or("—"),
            theme::body(),
            if name.is_some() { theme::TEXT } else { theme::FAINT },
        );
        if let Some(title) = name {
            let tip = if let Some(bpm) = state.song.asd_bpm {
                format!(
                    "{title}\nAbleton .asd warp grid: {bpm:.1} BPM ({} markers)\nClick to open Songs & .asd Warp tab",
                    state.song.asd_markers
                )
            } else if has_song {
                format!(
                    "{title}\nNo .asd warp grid attached — drop or load a matching .asd file to lock Ableton's beat grid.\nClick to open Songs & .asd Warp tab"
                )
            } else {
                format!("{title}\nClick to open Songs tab")
            };
            let info_resp = ui
                .interact(text_area, ui.scope_id().with("top_song_info"), egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .tip(tip);
            if info_resp.clicked() {
                state.perform_mode = false;
                state.browser_tab = crate::editor::ui::BrowserTab::Songs;
                if !model.panels().browser {
                    out.push(Command::SetBrowser(true));
                }
            }
        }
    }

    // Intensity: the continuous meter, and the level 1-4 it was quantized to.
    divide(x);
    let intensity = plan.intensity();
    let area = group(&mut x, intensity, "ENERGY");
    let meter = Rect::from_min_size(
        Pos2::new(area.left(), area.top() + 2.0),
        Vec2::new(intensity - 4.0, 4.0),
    );
    painter.rect_filled(meter, 2.0, theme::RAISED);
    painter.rect_filled(
        Rect::from_min_size(
            meter.min,
            Vec2::new(meter.width() * status.intensity.clamp(0.0, 1.0), 4.0),
        ),
        2.0,
        theme::ACCENT,
    );
    let pip = (intensity - 4.0 - 3.0 * 3.0) / 4.0;
    for level in 1..=4u8 {
        let cell = Rect::from_min_size(
            Pos2::new(
                area.left() + (pip + 3.0) * f32::from(level - 1),
                area.top() + 9.0,
            ),
            Vec2::new(pip, 14.0),
        );
        let lit = level <= status.level;
        let now = level == status.level;
        painter.rect_filled(
            cell,
            2.0,
            match (now, lit) {
                (true, _) => theme::ACCENT,
                (false, true) => theme::ACCENT_DIM,
                (false, false) => theme::RAISED,
            },
        );
        painter.text(
            cell.center(),
            Align2::CENTER_CENTER,
            level,
            egui::FontId::proportional(11.0),
            if now { theme::ON_ACCENT } else if lit { theme::TEXT } else { theme::FAINT },
        );
    }

    // Event lamps: lit by the event, fading after it.
    let area = group(
        &mut x,
        plan.lamps(),
        if status.locked && plan.compact { "" } else { "EVENTS" },
    );
    if status.locked {
        let lock_w = if plan.compact { area.width() } else { 74.0 };
        let lock_rect = Rect::from_min_size(
            Pos2::new(area.right() - lock_w, rect.top() + 2.0),
            Vec2::new(lock_w, 15.0),
        );
        let lock_resp = ui
            .interact(
                lock_rect,
                ui.scope_id().with("top_unlock_lock"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .tip("Automation locked (L) — click to unlock");
        painter.rect_filled(
            lock_rect,
            3.0,
            if lock_resp.hovered() {
                theme::AMBER
            } else {
                theme::AMBER_DIM
            },
        );
        painter.text(
            lock_rect.center(),
            Align2::CENTER_CENTER,
            "LOCKED (L)",
            egui::FontId::proportional(11.0),
            if lock_resp.hovered() {
                theme::ON_ACCENT
            } else {
                theme::AMBER
            },
        );
        if lock_resp.clicked() {
            out.push(Command::Lock(false));
        }
    }
    let names: [&str; 3] = if plan.compact {
        ["Bld", "Drp", "Brk"]
    } else {
        ["Build", "Drop", "Break"]
    };
    let lamp = area.width() / 3.0;
    for (index, name) in names.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(area.left() + lamp * index as f32, area.top() + 2.0),
            Vec2::new(lamp - 3.0, 21.0),
        );
        let level = status.lamps[index].clamp(0.0, 1.0);
        painter.rect_filled(cell, theme::RADIUS, theme::RAISED);
        if level > 0.0 {
            painter.rect_filled(cell, theme::RADIUS, theme::alpha(theme::ACCENT, level));
        }
        painter.text(
            cell.center(),
            Align2::CENTER_CENTER,
            *name,
            egui::FontId::proportional(11.0),
            if level > 0.5 {
                theme::ON_ACCENT
            } else {
                theme::FAINT
            },
        );
    }

    if plan.frame {
        let area = group(&mut x, FRAME, "FRAME MS");
        let line = |y: f32, name: &str, value: f32, budget: f32| {
            painter.text(
                Pos2::new(area.left(), y),
                Align2::LEFT_TOP,
                name,
                theme::small(),
                theme::FAINT,
            );
            painter.text(
                Pos2::new(area.left() + 30.0, y),
                Align2::LEFT_TOP,
                format!("{value:.1}"),
                theme::small(),
                if value > budget { theme::WARN } else { theme::DIM },
            );
        };
        line(area.top() - 1.0, "GPU", status.gpu_ms, GPU_MS_PER_FRAME);
        line(area.top() + 12.0, "CPU", status.cpu_ms, CPU_MS_PER_FRAME);
        ui.interact(area, ui.scope_id().with("frame"), egui::Sense::hover())
            .tip("the stage's frame: GPU under 6 ms, render thread under 2 ms");
    }

    // The right end: help, the stage button, the preview.
    let mut right = rect.right() - pad;
    if plan.help {
        let help = Rect::from_min_size(
            Pos2::new(right - HELP, control_top),
            Vec2::new(HELP, control_h),
        );
        if widgets::flat_button(ui, help, "help", "?", model.panels().help)
            .tip("Keyboard shortcuts (F1)")
            .clicked()
        {
            out.push(Command::SetHelp(!model.panels().help));
        }
        right = help.left() - pad;
    }

    let start = Rect::from_min_size(
        Pos2::new(right - plan.start(), rect.top() + 9.0),
        Vec2::new(plan.start(), rect.height() - 18.0),
    );
    start_button(ui, start, plan.compact, state, model, out);
    right = start.left() - pad;

    let stage = Rect::from_min_size(
        Pos2::new(right - plan.stage(), control_top),
        Vec2::new(plan.stage(), control_h),
    );
    let output_caption = caption(&painter, Pos2::new(stage.left(), top), "OUTPUT");
    let mode = state.stage.output_mode;
    let test_card = state.master.test_card;
    let short_label = match mode {
        _ if test_card => "Test".to_string(),
        OutputMode::Off => "Off".to_string(),
        OutputMode::Windowed { .. } => "Window".to_string(),
        OutputMode::Fullscreen { monitor_index } => format!("Disp {}", monitor_index + 1),
        OutputMode::Waiting { .. } => "Waiting".to_string(),
    };
    let dot_color = if state.recording {
        theme::DANGER
    } else if test_card || matches!(mode, OutputMode::Waiting { .. }) {
        theme::WARN
    } else if mode.is_active() {
        theme::ACCENT
    } else {
        theme::FAINT
    };
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(stage).id_salt("output_dropdown"),
        |ui| {
            ui.spacing_mut().button_padding = Vec2::new(7.0, 3.0);
            ui.spacing_mut().interact_size.y = control_h;
            if mode.is_active() || test_card {
                ui.visuals_mut().widgets.inactive.weak_bg_fill =
                    if test_card || matches!(mode, OutputMode::Waiting { .. }) {
                        theme::AMBER_DIM
                    } else {
                        theme::ACCENT_DIM
                    };
            }
            egui::ComboBox::from_id_salt("output_mode")
                .width(stage.width())
                .truncate()
                .selected_text(short_label)
                .show_ui(ui, |ui| {
                    ui.label(
                        egui::RichText::new("STAGE OUTPUT ROUTING")
                            .font(theme::small())
                            .color(theme::FAINT),
                    );
                    if ui
                        .selectable_label(
                            mode == OutputMode::Off,
                            "Off (Internal Monitor Only)",
                        )
                        .clicked()
                    {
                        state.actions.push(UiAction::SetOutputMode(OutputMode::Off));
                    }
                    let windowed = OutputMode::Windowed {
                        width: 1280,
                        height: 720,
                    };
                    if ui
                        .selectable_label(
                            matches!(mode, OutputMode::Windowed { .. }),
                            "Windowed Stage (1280x720)",
                        )
                        .clicked()
                    {
                        state.actions.push(UiAction::SetOutputMode(windowed));
                    }
                    if !state.stage.displays.is_empty() {
                        ui.separator();
                        for display in &state.stage.displays {
                            let target = OutputMode::Fullscreen {
                                monitor_index: display.index,
                            };
                            let suffix = if display.primary { " (Primary)" } else { "" };
                            let label = format!(
                                "Display {}  —  {}x{}{}",
                                display.index + 1,
                                display.width,
                                display.height,
                                suffix
                            );
                            if ui.selectable_label(mode == target, label).clicked() {
                                state.actions.push(UiAction::SetOutputMode(target));
                            }
                        }
                    }
                    ui.separator();
                    if ui
                        .selectable_label(test_card, "Test Card")
                        .tip(crate::editor::ui::TEST_CARD_TIP)
                        .clicked()
                    {
                        state.master.test_card = !test_card;
                        state.actions.push(UiAction::SetMasterMix(state.master));
                    }
                    ui.separator();
                    ui.label(
                        egui::RichText::new("CAPTURE & VIRTUAL STREAM")
                            .font(theme::small())
                            .color(theme::FAINT),
                    );
                    let rec_label = if state.recording {
                        format!("Stop Recording MP4 ({:.0}s)", state.record_elapsed_s)
                    } else {
                        let audio_tag = if state.settings.record_audio { "+AAC" } else { "" };
                        format!(
                            "Record MP4 ({}{audio_tag})",
                            state.settings.record_resolution.label()
                        )
                    };
                    if ui.selectable_label(state.recording, rec_label).clicked() {
                        state.actions.push(UiAction::ToggleRecording);
                    }
                    let shm_label = if state.virtual_out && state.spout_active {
                        "OBS / Spout2 Stream: LIVE (ilanaVisual)"
                    } else if state.virtual_out {
                        "OBS / Virtual Stream: ON"
                    } else {
                        "OBS / Spout2 Virtual Stream"
                    };
                    if ui.selectable_label(state.virtual_out, shm_label).clicked() {
                        state.actions.push(UiAction::ToggleVirtualOut);
                    }
                    ui.separator();
                    if ui.button("Settings (Audio, MIDI, GPU, Rec)…  Ctrl+,").clicked() {
                        state.settings_open = true;
                        state.actions.push(UiAction::RefreshDevices);
                    }
                })
                .response
                .tip(match mode {
                    _ if test_card => {
                        "The output shows the test card instead of the show. Choose Test Card again to turn it off."
                    }
                    OutputMode::Off => {
                        "Output is Off (Internal Monitor Only). Choose Windowed or a Display to open a zero-GUI stage (F11 / Alt+Enter)."
                    }
                    OutputMode::Windowed { width, height } => {
                        let _ = (width, height);
                        "Windowed zero-GUI stage active. Press Esc twice on the stage or select Off to detach."
                    }
                    OutputMode::Fullscreen { .. } => {
                        "Fullscreen zero-GUI stage active. Press Esc twice on the stage or select Off to detach."
                    }
                    OutputMode::Waiting { .. } => {
                        "The stage's display was lost. The output returns to it by itself when it is reconnected; select Off to stop waiting."
                    }
                });
        },
    );
    painter.circle_filled(
        Pos2::new(output_caption.right() + 8.0, output_caption.center().y),
        3.0,
        dot_color,
    );
    right = stage.left() - pad;

    // The two views, as in Live: `Tab` goes from one to the other.
    let tabs = Rect::from_min_size(Pos2::new(right - plan.view(), control_top), Vec2::new(plan.view(), control_h));
    caption(&painter, Pos2::new(tabs.left(), top), "VIEW");
    right = tabs.left() - pad;
    let labels: [&str; 2] = if plan.compact { ["Sess", "Arr"] } else { ["Session", "Arrange"] };
    if let Some(index) = widgets::segmented(
        ui,
        tabs,
        "view",
        &labels,
        Some(if model.view() == View::Session { 0 } else { 1 }),
        &[
            "Session: the grid of clips and scenes (Tab)",
            "Arrangement: the show laid out in bars, with song markers (Tab)",
        ],
    ) {
        let view = if index == 1 { View::Arrangement } else { View::Session };
        if model.view() != view {
            out.push(Command::SelectView(view));
        }
    }

    let dock_open =
        crate::editor::ui::monitor_dock_width(rect.width(), model.panels().monitor) > 0.0;
    let compact_monitor_open = !dock_open
        && rect.width() < crate::editor::ui::monitor::MIN_WINDOW_WIDTH
        && model.panels().monitor;
    if plan.preview && !dock_open && !compact_monitor_open {
        let slot = Rect::from_min_size(
            Pos2::new(right - PREVIEW, rect.top() + 4.0),
            Vec2::new(PREVIEW, rect.height() - 9.0),
        );
        let on = state.preview_enabled();
        let response = ui
            .interact(slot, ui.scope_id().with("preview"), egui::Sense::click())
            .tip(if on {
                "what the stage shows (click or P: off)"
            } else {
                "stage preview is off (click or P: on)"
            });
        painter.rect_filled(slot, 3.0, theme::SLOT);
        match state.preview.as_ref() {
            Some((texture, aspect)) if on => {
                let (dx, dy, width, height) = fit(*aspect, (slot.width(), slot.height()));
                let picture = Rect::from_min_size(
                    slot.min + Vec2::new(dx, dy),
                    Vec2::new(width, height),
                );
                painter.image(
                    texture.id(),
                    picture,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            }
            _ => {
                painter.text(
                    slot.center(),
                    Align2::CENTER_CENTER,
                    if on { "stage" } else { "preview (P)" },
                    theme::small(),
                    theme::FAINT,
                );
            }
        }
        painter.rect_stroke(
            slot,
            3.0,
            if response.hovered() {
                egui::Stroke::new(1.0, theme::FAINT)
            } else {
                theme::line()
            },
            egui::StrokeKind::Inside,
        );
        if response.clicked() {
            state.preview_on = Some(!on);
        }
        state.preview_shown |= on;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_bar_fits_every_width_it_is_given() {
        for width in (800..=2560).step_by(20) {
            let plan = top_bar_plan(width as f32);
            assert!(
                plan.used <= width as f32,
                "{width}: {plan:?} needs {} px",
                plan.used
            );
        }
        // 800 wide: the essentials, with short labels.
        let narrow = top_bar_plan(800.0);
        assert!(narrow.compact && !narrow.name && !narrow.help && narrow.song == 0.0 && !narrow.frame);
        // 1280: full labels and the song; the frame times yield first.
        let laptop = top_bar_plan(1280.0);
        assert!(
            !laptop.compact && laptop.song > 0.0 && !laptop.frame,
            "{laptop:?}"
        );
        // 1920: everything, and the song name gets the spare room.
        let wide = top_bar_plan(1920.0);
        assert!(wide.help && wide.preview && wide.frame && wide.song >= 200.0, "{wide:?}");
    }

    #[test]
    fn the_position_reads_like_lives_transport() {
        assert_eq!(position_label(0, 0.0, 4.0), "1.1");
        assert_eq!(position_label(16, 0.5, 4.0), "17.3");
        assert_eq!(position_label(16, 0.99, 4.0), "17.4");
        // The phase can touch 1.0 on the last frame of a bar: still beat 4, not beat 5.
        assert_eq!(position_label(16, 1.0, 4.0), "17.4");
        // 6/8 is three quarter-note beats to the bar.
        assert_eq!(position_label(3, 0.7, 3.0), "4.3");
    }
}
