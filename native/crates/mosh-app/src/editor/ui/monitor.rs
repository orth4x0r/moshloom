//! Top-right attached Output Monitor dock: always-on internal stage preview, master output
//! controls (Program/Clip source, Blackout, Hold, Master Opacity), stage routing card, and
//! live 24-band Mel audio reactivity spectrum.
//!
//! Automatically docks on windows at least [`MIN_WINDOW_WIDTH`] points wide (1280px+ laptops and
//! studio monitors) and collapses cleanly on narrow split-screen windows so the Session grid keeps
//! all four default layers visible without horizontal scroll.

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::{ControlEvent, TransitionKind};

use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, clipped_text};
use crate::editor::ui::{EditorUi, UiAction, midi_learn_overlay};
use crate::monitor::{MonitorSource, OutputMode};
use crate::preview::fit;

/// Width of the docked Output Monitor panel.
pub const WIDTH: f32 = 268.0;
/// Minimum control-window width before the Output Monitor auto-docks on the right.
pub const MIN_WINDOW_WIDTH: f32 = 1020.0;

const TRANSITIONS: [(TransitionKind, &str); 5] = [
    (TransitionKind::Cut, "Cut"),
    (TransitionKind::Crossfade, "Fade"),
    (TransitionKind::Datamosh, "Mosh"),
    (TransitionKind::Melt, "Melt"),
    (TransitionKind::Strobe, "Strobe"),
];

/// Maximum beat duration represented on the Resolume-style transition time fader.
pub const MAX_TRANSITION_BEATS: f32 = 16.0;

/// Effective width reserved by the Output Monitor dock for a window of `window_width`.
pub fn dock_width(window_width: f32, open: bool) -> f32 {
    if open && window_width >= MIN_WINDOW_WIDTH {
        WIDTH
    } else {
        0.0
    }
}

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let outer = ui.max_rect();
    ui.painter().vline(outer.left(), outer.y_range(), theme::line());

    let avail_h = outer.height().max(120.0);
    let avail_w = outer.width().max(100.0);
    let pad = 10.0;
    let inner_w = (avail_w - pad * 2.0).max(80.0);
    // Let the visual preview scale generously when the performer widens the Output Monitor dock
    // or clicks the "Big" preview toggle — up to 62% of dock height (460 px tall / ~818 px wide).
    let wide_preview = state.preview_expanded || avail_w >= 340.0;
    let max_vp_h = if wide_preview {
        (avail_h * 0.62).clamp(140.0, 460.0)
    } else {
        (avail_h * 0.48).clamp(112.0, 320.0)
    };
    let vp_h = (inner_w * 9.0 / 16.0).round().min(max_vp_h);

    // Compute total natural height: when Audio Reactivity is collapsed (default), Stage Output,
    // REC MP4, and OBS Stream fit cleanly inside 1280x800 without scrolling.
    let fixed_h = 6.0 + 26.0 + (vp_h + 5.0) + 30.0 + 24.0 + 25.0 + 26.0 + 59.0 + 58.0 + 18.0;
    let audio_body_h = if state.monitor_audio_open {
        let spare = (avail_h - fixed_h).max(0.0);
        spare.clamp(98.0, 136.0)
    } else {
        0.0
    };
    let total_h = (fixed_h + audio_body_h).max(avail_h);

    egui::ScrollArea::vertical()
        .id_salt("monitor_scroll")
        .auto_shrink([false, false])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(avail_w, total_h), Sense::hover());
            let painter = ui.painter().clone();
            let status = *model.status();
            let mut y = rect.top() + 6.0;
            let inner_left = rect.left() + pad;

            // 1. Header: title, live GPU ms readout, one-click Big/Norm preview toggle, close button.
            let header_h = 22.0;
            let close_rect = Rect::from_min_size(
                Pos2::new(inner_left + inner_w - 22.0, y),
                Vec2::new(22.0, 22.0),
            );
            if widgets::flat_button(ui, close_rect, "close_monitor", "×", false)
                .on_hover_text("Hide Stage Preview dock")
                .clicked()
            {
                out.push(Command::SetMonitor(false));
            }
            let expand_w = 42.0;
            let expand_rect = Rect::from_min_size(
                Pos2::new(close_rect.left() - expand_w - 4.0, y),
                Vec2::new(expand_w, 22.0),
            );
            let expand_resp = ui
                .interact(
                    expand_rect,
                    ui.scope_id().with("expand_monitor_preview"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if state.preview_expanded {
                    "Return Stage Preview to normal width (you can also drag its left border)"
                } else {
                    "Expand visual preview wide (you can also drag the panel's left border)"
                });
            painter.rect_filled(
                expand_rect,
                theme::RADIUS,
                if state.preview_expanded {
                    theme::ACCENT_DIM
                } else if expand_resp.hovered() {
                    theme::HOVER
                } else {
                    theme::RAISED
                },
            );
            if state.preview_expanded {
                painter.rect_stroke(
                    expand_rect,
                    theme::RADIUS,
                    Stroke::new(1.0, theme::ACCENT),
                    StrokeKind::Inside,
                );
            }
            painter.text(
                expand_rect.center(),
                Align2::CENTER_CENTER,
                if state.preview_expanded { "Norm" } else { "Wide" },
                theme::small(),
                if state.preview_expanded {
                    theme::ACCENT
                } else {
                    theme::TEXT
                },
            );
            if expand_resp.clicked() {
                state.preview_expanded = !state.preview_expanded;
            }
            let pause_w = 32.0;
            let pause_rect = Rect::from_min_size(
                Pos2::new(expand_rect.left() - pause_w - 4.0, y),
                Vec2::new(pause_w, 22.0),
            );
            let on_hdr = state.preview_enabled();
            let pause_resp = ui
                .interact(
                    pause_rect,
                    ui.scope_id().with("pause_monitor_preview"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if on_hdr {
                    "Pause live preview readback to save GPU (P)"
                } else {
                    "Resume live preview readback (P)"
                });
            painter.rect_filled(
                pause_rect,
                theme::RADIUS,
                if !on_hdr {
                    theme::AMBER_DIM
                } else if pause_resp.hovered() {
                    theme::HOVER
                } else {
                    theme::RAISED
                },
            );
            painter.text(
                pause_rect.center(),
                Align2::CENTER_CENTER,
                if on_hdr { "||" } else { ">" },
                theme::small(),
                if !on_hdr { theme::AMBER } else { theme::TEXT },
            );
            if pause_resp.clicked() {
                state.preview_on = Some(!on_hdr);
            }
            let perf = format!("{:.1}ms", status.gpu_ms);
            let mut title_right = pause_rect.left() - 4.0;
            if inner_w >= 260.0 {
                let perf_w = 42.0;
                painter.text(
                    Pos2::new(pause_rect.left() - 6.0, y + 11.0),
                    Align2::RIGHT_CENTER,
                    perf,
                    theme::small(),
                    theme::FAINT,
                );
                title_right -= perf_w + 4.0;
            }
            clipped_text(
                &painter,
                Rect::from_min_max(
                    Pos2::new(inner_left, y + 2.0),
                    Pos2::new(title_right.max(inner_left + 40.0), y + 20.0),
                ),
                Align2::LEFT_CENTER,
                "STAGE PREVIEW",
                egui::FontId::proportional(11.5),
                theme::DIM,
            );
            y += header_h + 4.0;

            // 2. 16:9 Live Preview Viewport (grows smoothly when monitor dock is widened or Big).
            let vp = Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, vp_h));
            let on = state.preview_enabled();
            let vp_resp = ui
                .interact(vp, ui.scope_id().with("monitor_viewport"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(if on {
                    "Live internal output monitor\nDouble-click: Big/Normal size · Press P or click || to pause · Drag left border to resize"
                } else {
                    "Preview paused\nClick (or press P) to resume · Double-click: Big/Normal size"
                });
            painter.rect_filled(vp, 4.0, Color32::from_rgb(8, 9, 12));
            match state.preview.as_ref() {
                Some((texture, aspect)) if on => {
                    let (dx, dy, width, height) = fit(*aspect, (vp.width(), vp.height()));
                    let picture = Rect::from_min_size(
                        vp.min + Vec2::new(dx, dy),
                        Vec2::new(width, height),
                    );
                    painter.image(
                        texture.id(),
                        picture,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                _ => {
                    let mid_x = vp.center().x;
                    let mid_y = vp.center().y;
                    painter.vline(
                        mid_x,
                        vp.y_range(),
                        Stroke::new(1.0, Color32::from_rgb(20, 22, 28)),
                    );
                    painter.hline(
                        vp.x_range(),
                        mid_y,
                        Stroke::new(1.0, Color32::from_rgb(20, 22, 28)),
                    );
                    painter.text(
                        vp.center(),
                        Align2::CENTER_CENTER,
                        if on { "OFFSCREEN LIVE" } else { "PREVIEW PAUSED (P)" },
                        theme::small(),
                        theme::FAINT,
                    );
                }
            }
            if state.master.blackout {
                painter.rect_filled(vp, 4.0, theme::alpha(Color32::BLACK, 0.78));
                painter.text(
                    vp.center(),
                    Align2::CENTER_CENTER,
                    "BLACKOUT",
                    theme::strong(),
                    theme::DANGER,
                );
            }

            // Viewport overlay pills: source (top-left) and state (top-right).
            let selected_is_live = model
                .selected()
                .is_some_and(|id| status.playing.contains(&Some(id)));
            let src_text = if state.recording || state.virtual_out {
                "STAGE (REC/OBS)"
            } else {
                match state.master.monitor_source {
                    MonitorSource::Program => "STAGE",
                    MonitorSource::SelectedClip if selected_is_live => "CLIP LIVE",
                    MonitorSource::SelectedClip => "CLIP PREVIEW",
                }
            };
            let src_color = if state.recording
                || state.virtual_out
                || state.master.monitor_source == MonitorSource::Program
            {
                theme::ACCENT
            } else {
                theme::PURPLE
            };

            let (badge_text, badge_color) = if state.master.blackout {
                ("BLACKOUT", theme::DANGER)
            } else if state.master.hold {
                ("FROZEN", theme::AMBER)
            } else if state.stage.output_mode.is_active() {
                ("STAGE LIVE", theme::ACCENT)
            } else {
                ("PREVIEW", theme::DIM)
            };
            let src_text_w = painter
                .layout_no_wrap(src_text.to_string(), theme::small(), src_color)
                .size()
                .x;
            let badge_text_w = painter
                .layout_no_wrap(badge_text.to_string(), theme::small(), badge_color)
                .size()
                .x;
            let max_pills_w = (vp.width() - 16.0).max(40.0);
            let badge_w = (badge_text_w + 12.0).min(max_pills_w * 0.45);
            let src_w = (src_text_w + 12.0).min((max_pills_w - badge_w).max(40.0));
            let src_pill =
                Rect::from_min_size(vp.min + Vec2::new(6.0, 6.0), Vec2::new(src_w, 20.0));
            painter.rect_filled(src_pill, 4.0, theme::alpha(Color32::BLACK, 0.78));
            clipped_text(
                &painter,
                src_pill.shrink2(Vec2::new(4.0, 0.0)),
                Align2::CENTER_CENTER,
                src_text,
                theme::small(),
                src_color,
            );

            let badge_pill = Rect::from_min_size(
                Pos2::new(vp.right() - badge_w - 6.0, vp.top() + 6.0),
                Vec2::new(badge_w, 20.0),
            );
            painter.rect_filled(badge_pill, 4.0, theme::alpha(Color32::BLACK, 0.78));
            clipped_text(
                &painter,
                badge_pill.shrink2(Vec2::new(4.0, 0.0)),
                Align2::CENTER_CENTER,
                badge_text,
                theme::small(),
                badge_color,
            );

            // Bottom viewport pills when recording, streaming OBS, or mosh disabled.
            if state.recording {
                let secs = state.record_elapsed_s as u32;
                let rec_txt = format!("REC {:02}:{:02}", secs / 60, secs % 60);
                let rec_pill = Rect::from_min_size(
                    Pos2::new(vp.left() + 6.0, vp.bottom() - 26.0),
                    Vec2::new(82.0, 20.0),
                );
                painter.rect_filled(rec_pill, 4.0, theme::alpha(theme::DANGER_DIM, 0.92));
                painter.circle_filled(
                    Pos2::new(rec_pill.left() + 9.0, rec_pill.center().y),
                    3.5,
                    theme::DANGER,
                );
                painter.text(
                    Pos2::new(rec_pill.left() + 17.0, rec_pill.center().y),
                    Align2::LEFT_CENTER,
                    rec_txt,
                    theme::small(),
                    theme::TEXT,
                );
            }
            if state.virtual_out {
                let obs_pill = Rect::from_min_size(
                    Pos2::new(vp.right() - 74.0, vp.bottom() - 26.0),
                    Vec2::new(68.0, 20.0),
                );
                painter.rect_filled(obs_pill, 4.0, theme::alpha(Color32::BLACK, 0.80));
                painter.text(
                    obs_pill.center(),
                    Align2::CENTER_CENTER,
                    "OBS LIVE",
                    theme::small(),
                    theme::ACCENT,
                );
            }

            let vp_stroke = if state.master.blackout || state.recording {
                Stroke::new(1.5, theme::DANGER)
            } else if state.master.hold {
                Stroke::new(1.5, theme::AMBER)
            } else if vp_resp.hovered() {
                Stroke::new(1.0, theme::ACCENT_DIM)
            } else {
                theme::line()
            };
            painter.rect_stroke(vp, 4.0, vp_stroke, StrokeKind::Inside);
            if vp_resp.double_clicked() {
                state.preview_expanded = !state.preview_expanded;
            } else if !on && vp_resp.clicked() {
                // Only resume on single-click when paused; never pause on click #1 of a double-click.
                state.preview_on = Some(true);
            }
            state.preview_shown = on;
            y += vp_h + 5.0;

            // 3. Controls row: [Stage | Clip]  [Blackout]  [Freeze]
            let mut master_changed = false;
            let ctrl_h = 26.0;
            let gap = 4.0;
            let bo_w = if inner_w < 220.0 { 58.0 } else { 64.0 };
            let hold_w = if inner_w < 220.0 { 50.0 } else { 56.0 };
            let src_w = (inner_w - bo_w - hold_w - gap * 2.0).max(60.0);

            let src_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(src_w, ctrl_h));
            let sources = [MonitorSource::Program, MonitorSource::SelectedClip];
            if let Some(index) = widgets::segmented(
                ui,
                src_rect,
                "monitor_source",
                &["Stage", "Clip"],
                sources
                    .iter()
                    .position(|s| *s == state.master.monitor_source),
                &[
                    "show the composited stage program output",
                    "preview the currently selected clip's layer",
                ],
            ) {
                state.master.monitor_source = sources[index];
                master_changed = true;
            }

            let bo_rect = Rect::from_min_size(
                Pos2::new(src_rect.right() + gap, y),
                Vec2::new(bo_w, ctrl_h),
            );
            let bo_clicked = pill_toggle(
                ui,
                bo_rect,
                "master_bo",
                "Blackout",
                state.master.blackout,
                theme::DANGER,
                theme::ON_ACCENT,
                "instant master blackout (Shift+B)",
            );
            if !midi_learn_overlay(
                ui,
                bo_rect,
                state,
                model,
                "mon_bo",
                ControlEvent::ToggleBlackout,
                out,
            ) && bo_clicked
            {
                state.master.blackout = !state.master.blackout;
                master_changed = true;
            }

            let hold_rect = Rect::from_min_size(
                Pos2::new(bo_rect.right() + gap, y),
                Vec2::new(hold_w, ctrl_h),
            );
            let hold_clicked = pill_toggle(
                ui,
                hold_rect,
                "master_hold",
                "Freeze",
                state.master.hold,
                theme::AMBER,
                theme::ON_ACCENT,
                "freeze visual output on current frame (Shift+H)",
            );
            if !midi_learn_overlay(
                ui,
                hold_rect,
                state,
                model,
                "mon_hold",
                ControlEvent::ToggleHold,
                out,
            ) && hold_clicked
            {
                state.master.hold = !state.master.hold;
                master_changed = true;
            }
            y += ctrl_h + 4.0;

            // 3b. Global Datamosh FX toggle (instant kill-switch across all layers & transitions).
            let mosh_h = 20.0;
            let mosh_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, mosh_h));
            let mosh_on = !state.master.mosh_disabled;
            let mosh_label = if inner_w < 236.0 {
                if mosh_on {
                    "Datamosh FX: ON"
                } else {
                    "Datamosh FX: OFF"
                }
            } else if mosh_on {
                "Datamosh FX: ON (click to disable)"
            } else {
                "Datamosh FX: OFF (all mosh bypassed)"
            };
            if pill_toggle(
                ui,
                mosh_rect,
                "master_mosh_toggle",
                mosh_label,
                mosh_on,
                theme::AMBER_DIM,
                theme::AMBER,
                "Global Datamosh switch — click to turn Datamosh OFF or ON across every layer, clip, and transition immediately.",
            ) {
                state.master.mosh_disabled = !state.master.mosh_disabled;
                state.settings.mosh_disabled = state.master.mosh_disabled;
                state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
                master_changed = true;
            }
            y += mosh_h + 4.0;

            // 4. Master Brightness / Opacity fader bar.
            let fader_h = 21.0;
            let fader_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, fader_h));
            let next_opacity =
                master_fader(ui, fader_rect, state.master.opacity, state.master.blackout);
            if !midi_learn_overlay(
                ui,
                fader_rect,
                state,
                model,
                "mon_master_op",
                ControlEvent::SetMasterOpacity(1.0),
                out,
            ) && let Some(opacity) = next_opacity
            {
                state.master.opacity = opacity;
                master_changed = true;
            }
            y += fader_h + 4.0;

            // 4b. Resolume A/B Crossfader bar.
            let xfade_h = 21.0;
            let xfade_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, xfade_h));
            let next_xfade =
                crossfader_bar(ui, xfade_rect, "monitor_xfade", state.master.crossfader);
            if !midi_learn_overlay(
                ui,
                xfade_rect,
                state,
                model,
                "mon_xfade",
                ControlEvent::SetCrossfader(0.5),
                out,
            ) && let Some(x) = next_xfade
            {
                state.master.crossfader = x;
                master_changed = true;
            }
            if master_changed {
                state.actions.push(UiAction::SetMasterMix(state.master));
            }
            y += xfade_h + 5.0;

            // 5. Resolume-style Auto Scene Transition (default transition type + beat timing).
            let session = &model.project().session;
            let def = session.default_transition;
            let def_name = TRANSITIONS
                .iter()
                .find(|(k, _)| *k == def.kind)
                .map_or("Cut", |(_, n)| *n);
            let summary = if def.kind == TransitionKind::Cut || def.beats <= 0.0 {
                "Cut".to_string()
            } else {
                format!("{def_name} · {:.2}b", def.beats)
            };
            let sum_w = 78.0;
            clipped_text(
                &painter,
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new((inner_w - sum_w).max(60.0), 13.0)),
                Align2::LEFT_TOP,
                "SCENE TRANSITION",
                egui::FontId::proportional(11.5),
                theme::DIM,
            );
            clipped_text(
                &painter,
                Rect::from_min_size(Pos2::new(inner_left + inner_w - sum_w, y), Vec2::new(sum_w, 13.0)),
                Align2::RIGHT_TOP,
                &summary,
                theme::small(),
                if session.use_default_transition && def.kind != TransitionKind::Cut {
                    theme::ACCENT
                } else {
                    theme::DIM
                },
            );
            y += 13.0;

            let kind_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, 20.0));
            let labels: Vec<&str> = TRANSITIONS.iter().map(|(_, name)| *name).collect();
            if let Some(index) = widgets::segmented(
                ui,
                kind_rect,
                "monitor_default_transition_kind",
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
            y += 23.0;

            let time_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, 19.0));
            let next_beats = transition_time_fader(
                ui,
                time_rect,
                "monitor_default_transition_time",
                def.beats,
                def.kind == TransitionKind::Cut,
            );
            if !midi_learn_overlay(
                ui,
                time_rect,
                state,
                model,
                "mon_tr_time",
                ControlEvent::SetDefaultTransitionBeats(2.0),
                out,
            ) && let Some(beats) = next_beats
            {
                let kind = if beats > 0.0 && def.kind == TransitionKind::Cut {
                    TransitionKind::Crossfade
                } else {
                    def.kind
                };
                out.push(Command::SetDefaultTransition { kind, beats });
            }
            y += 23.0;

            // 6. Stage Routing + Live Capture / Virtual Out card.
            let route_h = 54.0;
            let route_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, route_h));
            painter.rect_filled(route_rect, 4.0, theme::SLOT);
            painter.rect_stroke(route_rect, 4.0, theme::line(), StrokeKind::Inside);

            let mode = state.stage.output_mode;
            let (dot, title, subtitle) = match mode {
                OutputMode::Off => (
                    theme::FAINT,
                    "Stage Output: Off".to_string(),
                    "Internal monitor only".to_string(),
                ),
                OutputMode::Windowed { width, height } => (
                    theme::ACCENT,
                    "Windowed Stage".to_string(),
                    format!("{width}x{height}  (Esc to detach)"),
                ),
                OutputMode::Fullscreen { monitor_index } => {
                    let info = state
                        .stage
                        .displays
                        .iter()
                        .find(|d| d.index == monitor_index);
                    let sub = match info {
                        Some(d) => format!("{}x{} fullscreen", d.width, d.height),
                        None => "Fullscreen stage".to_string(),
                    };
                    (
                        theme::ACCENT,
                        format!("Display {}", monitor_index + 1),
                        sub,
                    )
                }
            };
            painter.circle_filled(
                Pos2::new(route_rect.left() + 11.0, route_rect.top() + 12.0),
                3.5,
                dot,
            );
            let btn_w = if inner_w < 220.0 { 52.0 } else { 58.0 };
            let text_right = route_rect.right() - btn_w - 10.0;
            clipped_text(
                &painter,
                Rect::from_min_max(
                    Pos2::new(route_rect.left() + 20.0, route_rect.top() + 3.0),
                    Pos2::new(text_right, route_rect.top() + 18.0),
                ),
                Align2::LEFT_CENTER,
                &title,
                theme::body(),
                theme::TEXT,
            );
            clipped_text(
                &painter,
                Rect::from_min_max(
                    Pos2::new(route_rect.left() + 20.0, route_rect.top() + 17.0),
                    Pos2::new(text_right, route_rect.top() + 30.0),
                ),
                Align2::LEFT_CENTER,
                &subtitle,
                theme::small(),
                theme::FAINT,
            );

            let btn_rect = Rect::from_min_size(
                Pos2::new(route_rect.right() - btn_w - 6.0, route_rect.top() + 6.0),
                Vec2::new(btn_w, 20.0),
            );
            let (btn_label, btn_action, btn_tip) = if mode.is_active() {
                (
                    "Detach",
                    OutputMode::Off,
                    "close stage window and return to internal monitor only",
                )
            } else if let Some(second) = state.stage.displays.iter().find(|d| !d.primary) {
                (
                    "Stage",
                    OutputMode::Fullscreen {
                        monitor_index: second.index,
                    },
                    "open fullscreen stage on secondary display",
                )
            } else {
                (
                    "Window",
                    OutputMode::Windowed {
                        width: 1280,
                        height: 720,
                    },
                    "open a 1280x720 zero-GUI stage window",
                )
            };
            if widgets::flat_button(
                ui,
                btn_rect,
                "monitor_route_quick",
                btn_label,
                mode.is_active(),
            )
            .on_hover_text(btn_tip)
            .clicked()
            {
                state.actions.push(UiAction::SetOutputMode(btn_action));
            }

            // Capture & Virtual Output bar along the bottom of the routing card.
            let cap_y = route_rect.bottom() - 21.0;
            let cap_w = ((route_rect.width() - 16.0) * 0.5).max(56.0);
            let rec_rect = Rect::from_min_size(
                Pos2::new(route_rect.left() + 6.0, cap_y),
                Vec2::new(cap_w, 18.0),
            );
            let rec_label = if state.recording {
                format!("REC {:.0}s", state.record_elapsed_s)
            } else {
                "REC MP4".to_string()
            };
            if pill_toggle(
                ui,
                rec_rect,
                "monitor_rec_mp4",
                &rec_label,
                state.recording,
                theme::DANGER,
                theme::ON_ACCENT,
                "Record live GPU output to H.264 MP4 in Videos\\ilanaVisual",
            ) {
                state.actions.push(UiAction::ToggleRecording);
            }
            let shm_rect = Rect::from_min_size(
                Pos2::new(rec_rect.right() + 4.0, cap_y),
                Vec2::new(cap_w, 18.0),
            );
            if pill_toggle(
                ui,
                shm_rect,
                "monitor_shm_out",
                if state.virtual_out { "OBS: LIVE" } else { "OBS Stream" },
                state.virtual_out,
                theme::ACCENT,
                theme::ON_ACCENT,
                "Broadcast live video via Spout2 (\"ilanaVisual\") to OBS, Resolume, or TouchDesigner",
            ) {
                state.actions.push(UiAction::ToggleVirtualOut);
            }
            y += route_h + 4.0;

            // 7. Collapsible Audio Reactivity: 24-band Mel spectrum + event lamps.
            let audio_hdr = Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, 18.0));
            let audio_resp = ui
                .interact(
                    audio_hdr,
                    ui.scope_id().with("monitor_audio_toggle"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Click to expand or collapse the 24-band audio spectrum and event lamps");
            if audio_resp.hovered() {
                painter.rect_filled(audio_hdr, 3.0, theme::RAISED);
            }
            let tri_c = Pos2::new(audio_hdr.left() + 6.0, audio_hdr.center().y);
            let tri = if state.monitor_audio_open {
                vec![
                    tri_c + Vec2::new(-3.5, -2.0),
                    tri_c + Vec2::new(3.5, -2.0),
                    tri_c + Vec2::new(0.0, 2.5),
                ]
            } else {
                vec![
                    tri_c + Vec2::new(-2.0, -3.5),
                    tri_c + Vec2::new(2.5, 0.0),
                    tri_c + Vec2::new(-2.0, 3.5),
                ]
            };
            painter.add(egui::Shape::convex_polygon(tri, theme::FAINT, Stroke::NONE));
            clipped_text(
                &painter,
                Rect::from_min_max(
                    Pos2::new(audio_hdr.left() + 14.0, audio_hdr.top()),
                    Pos2::new((audio_hdr.right() - 42.0).max(audio_hdr.left() + 14.0), audio_hdr.bottom()),
                ),
                Align2::LEFT_CENTER,
                "AUDIO REACTIVITY",
                egui::FontId::proportional(11.5),
                if audio_resp.hovered() { theme::TEXT } else { theme::DIM },
            );
            painter.text(
                Pos2::new(audio_hdr.right() - 2.0, audio_hdr.center().y),
                Align2::RIGHT_CENTER,
                format!("LVL {}", status.level.clamp(1, 4)),
                theme::small(),
                theme::ACCENT,
            );
            if audio_resp.clicked() {
                state.monitor_audio_open = !state.monitor_audio_open;
            }
            y += 18.0;

            if state.monitor_audio_open {
                y += 3.0;
                let lamp_h = 20.0;
                let spec_h = (rect.bottom() - y - lamp_h - 8.0).clamp(48.0, 96.0);
                let spec_rect =
                    Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, spec_h));
                painter.rect_filled(spec_rect, 4.0, theme::SLOT);

                let bands = status.mel.len();
                let bar_gap = 2.0;
                let bar_w =
                    ((spec_rect.width() - 8.0 - bar_gap * (bands as f32 - 1.0)) / bands as f32)
                        .max(2.0);
                for (i, &val) in status.mel.iter().enumerate() {
                    let norm = (f32::from(val) / 255.0).clamp(0.0, 1.0);
                    let h = (norm * (spec_rect.height() - 8.0)).max(2.0);
                    let x0 = spec_rect.left() + 4.0 + i as f32 * (bar_w + bar_gap);
                    let bar = Rect::from_min_max(
                        Pos2::new(x0, spec_rect.bottom() - 4.0 - h),
                        Pos2::new(x0 + bar_w, spec_rect.bottom() - 4.0),
                    );
                    let color = if norm > 0.78 {
                        theme::AMBER
                    } else if norm > 0.42 {
                        theme::ACCENT
                    } else {
                        theme::ACCENT_DIM
                    };
                    painter.rect_filled(bar, 1.0, color);
                }
                painter.rect_stroke(spec_rect, 4.0, theme::line(), StrokeKind::Inside);
                y += spec_h + 4.0;

                let lamp_names = ["BUILD", "DROP", "BREAK"];
                let lw = (inner_w - 8.0) / 3.0;
                for (i, name) in lamp_names.iter().enumerate() {
                    let cell = Rect::from_min_size(
                        Pos2::new(inner_left + (lw + 4.0) * i as f32, y),
                        Vec2::new(lw, lamp_h),
                    );
                    let level = status.lamps[i].clamp(0.0, 1.0);
                    painter.rect_filled(cell, theme::RADIUS, theme::RAISED);
                    if level > 0.0 {
                        let tint = if i == 1 { theme::AMBER } else { theme::ACCENT };
                        painter.rect_filled(cell, theme::RADIUS, theme::alpha(tint, level));
                    }
                    clipped_text(
                        &painter,
                        cell.shrink2(Vec2::new(2.0, 0.0)),
                        Align2::CENTER_CENTER,
                        name,
                        theme::small(),
                        if level > 0.5 {
                            theme::ON_ACCENT
                        } else {
                            theme::DIM
                        },
                    );
                }
            }
        });
}

/// Resolume-style A/B Crossfader bar (`0.0` = full A, `0.5` = center, `1.0` = full B).
pub fn crossfader_bar(ui: &mut egui::Ui, rect: Rect, salt: &str, value: f32) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(
            "A/B Crossfader — assign layers to A or B in the mixer footer or Layer tab.\nDrag left/right, click A/B ends to snap, double-click to center (50/50).",
        );
    let painter = ui.painter();
    let v = value.clamp(0.0, 1.0);
    painter.rect_filled(
        rect,
        theme::RADIUS,
        if response.hovered() || response.dragged() {
            theme::HOVER
        } else {
            theme::SLOT
        },
    );
    let track_left = rect.left() + 20.0;
    let track_right = rect.right() - 20.0;
    let track_w = (track_right - track_left).max(16.0);
    let mid_x = track_left + track_w * 0.5;
    let thumb_x = track_left + track_w * v;
    // Highlight A side (teal) or B side (amber) relative to center.
    if thumb_x < mid_x {
        let fill = Rect::from_min_max(
            Pos2::new(thumb_x, rect.top() + 2.0),
            Pos2::new(mid_x, rect.bottom() - 2.0),
        );
        painter.rect_filled(fill, 2.0, theme::ACCENT_DIM);
    } else if thumb_x > mid_x {
        let fill = Rect::from_min_max(
            Pos2::new(mid_x, rect.top() + 2.0),
            Pos2::new(thumb_x, rect.bottom() - 2.0),
        );
        painter.rect_filled(fill, 2.0, theme::AMBER_DIM);
    }
    painter.vline(mid_x, (rect.top() + 3.0)..=(rect.bottom() - 3.0), theme::line());
    let thumb = Rect::from_center_size(Pos2::new(thumb_x, rect.center().y), Vec2::new(8.0, rect.height() - 4.0));
    painter.rect_filled(
        thumb,
        2.0,
        if v < 0.45 {
            theme::ACCENT
        } else if v > 0.55 {
            theme::AMBER
        } else {
            theme::TEXT
        },
    );
    painter.rect_stroke(rect, theme::RADIUS, theme::line(), StrokeKind::Inside);
    painter.text(
        Pos2::new(rect.left() + 9.0, rect.center().y),
        Align2::CENTER_CENTER,
        "A",
        theme::small(),
        if v < 0.5 { theme::ACCENT } else { theme::DIM },
    );
    painter.text(
        Pos2::new(rect.right() - 9.0, rect.center().y),
        Align2::CENTER_CENTER,
        "B",
        theme::small(),
        if v > 0.5 { theme::AMBER } else { theme::DIM },
    );
    if response.double_clicked() {
        return Some(0.5);
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let next = if pos.x <= track_left {
            0.0
        } else if pos.x >= track_right {
            1.0
        } else {
            ((pos.x - track_left) / track_w).clamp(0.0, 1.0)
        };
        if (next - v).abs() > 0.002 {
            return Some(next);
        }
    }
    None
}

/// Resolume-style horizontal transition duration slider (`0.0..=16.0` beats, quarter-beat steps).
pub fn transition_time_fader(
    ui: &mut egui::Ui,
    rect: Rect,
    salt: &str,
    beats: f32,
    is_cut: bool,
) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(
            "Default transition time in beats (0..16 beats, 0.25-beat steps)\ndrag left/right, double-click to reset to 2.0 beats",
        );
    let painter = ui.painter();
    let norm = (beats / MAX_TRANSITION_BEATS).clamp(0.0, 1.0);
    painter.rect_filled(
        rect,
        theme::RADIUS,
        if response.hovered() || response.dragged() {
            theme::HOVER
        } else {
            theme::SLOT
        },
    );
    let fill_w = (rect.width() * norm).round();
    if fill_w > 0.5 && !is_cut {
        let fill = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
        painter.rect_filled(fill, theme::RADIUS, theme::PURPLE_DIM);
        painter.vline(fill.right(), rect.y_range(), Stroke::new(1.5, theme::PURPLE));
    }
    painter.rect_stroke(
        rect,
        theme::RADIUS,
        if response.hovered() || response.dragged() {
            Stroke::new(1.0, theme::PURPLE)
        } else {
            theme::line()
        },
        StrokeKind::Inside,
    );
    painter.text(
        Pos2::new(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        "Duration",
        theme::small(),
        theme::DIM,
    );
    let readout = if is_cut || beats <= 0.0 {
        "Instant".to_string()
    } else {
        format!("{beats:.2} beats")
    };
    painter.text(
        Pos2::new(rect.right() - 7.0, rect.center().y),
        Align2::RIGHT_CENTER,
        readout,
        theme::small(),
        if is_cut { theme::FAINT } else { theme::TEXT },
    );
    if response.double_clicked() {
        return Some(2.0);
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let raw =
            ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) * MAX_TRANSITION_BEATS;
        let snapped = (raw * 4.0).round() / 4.0;
        if (snapped - beats).abs() > 0.01 {
            return Some(snapped);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn pill_toggle(
    ui: &mut egui::Ui,
    rect: Rect,
    salt: &str,
    label: &str,
    active: bool,
    active_bg: Color32,
    active_fg: Color32,
    tip: &str,
) -> bool {
    let response = ui
        .interact(rect, ui.scope_id().with(salt), Sense::click())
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
    let font = if rect.height() <= 22.0 || rect.width() < 90.0 {
        theme::small()
    } else {
        theme::body()
    };
    clipped_text(
        ui.painter(),
        rect.shrink2(Vec2::new(4.0, 0.0)),
        Align2::CENTER_CENTER,
        label,
        font,
        if active { active_fg } else { theme::TEXT },
    );
    response.clicked()
}

fn master_fader(ui: &mut egui::Ui, rect: Rect, opacity: f32, blackout: bool) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with("master_opacity"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .on_hover_text(format!(
            "Master Opacity {:.0}%\ndrag left/right, double-click to reset to 100%",
            opacity * 100.0
        ));
    let painter = ui.painter();
    painter.rect_filled(
        rect,
        theme::RADIUS,
        if response.hovered() || response.dragged() {
            theme::HOVER
        } else {
            theme::SLOT
        },
    );
    let fill = Rect::from_min_max(
        rect.min,
        Pos2::new(
            rect.left() + rect.width() * opacity.clamp(0.0, 1.0),
            rect.bottom(),
        ),
    );
    painter.rect_filled(
        fill,
        theme::RADIUS,
        if blackout {
            theme::DANGER_DIM
        } else {
            theme::ACCENT_DIM
        },
    );
    painter.rect_stroke(rect, theme::RADIUS, theme::line(), StrokeKind::Inside);
    painter.text(
        Pos2::new(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        "MASTER",
        theme::small(),
        theme::DIM,
    );
    painter.text(
        Pos2::new(rect.right() - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", opacity * 100.0),
        theme::strong(),
        theme::TEXT,
    );
    if response.double_clicked() {
        return Some(1.0);
    }
    if (response.dragged() || response.clicked())
        && let Some(pos) = response.interact_pointer_pos()
    {
        let v = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        if (v - opacity).abs() > 0.002 {
            return Some(v);
        }
    }
    None
}
