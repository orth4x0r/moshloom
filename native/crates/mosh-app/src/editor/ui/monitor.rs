//! The stage, at the top of the right column: always-on internal stage preview, master output
//! controls (Program/Clip source, Blackout, Hold, Master Opacity), stage routing card, and
//! live 24-band Mel audio reactivity spectrum.
//!
//! Automatically docks on windows at least [`MIN_WINDOW_WIDTH`] points wide (1280px+ laptops and
//! studio monitors) and collapses cleanly on narrow split-screen windows so the Session grid keeps
//! all four default layers visible without horizontal scroll.

use egui::{Align2, Color32, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use mosh_core::{ClipId, ClipTransform, ControlEvent, LayerKind, TransitionKind};

use crate::editor::ui::widgets::Tip;
use crate::editor::model::{Command, EditorModel};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, clipped_text};
use crate::editor::ui::{
    EditorUi, PreviewDragMode, PreviewTransformDrag, UiAction, midi_learn_overlay,
};
use crate::monitor::{MonitorSource, OutputMode};
use crate::preview::fit;

/// Width of the docked Output Monitor panel.
pub const WIDTH: f32 = 332.0;
/// Minimum control-window width before the Output Monitor auto-docks on the right.
pub const MIN_WINDOW_WIDTH: f32 = 1020.0;
/// Height of the compact Output Monitor strip shown when the right dock hides on narrow widths.
pub const COMPACT_STRIP_HEIGHT: f32 = 40.0;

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

/// Compact horizontal Output Monitor strip rendered on narrow windows (`< MIN_WINDOW_WIDTH`,
/// e.g. 833 px) so the performer keeps live visual feedback, emergency Blackout/Hold, and
/// Master Opacity even when the right-hand dock collapses.
pub fn draw_compact_strip(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let rect = ui.max_rect();
    let painter = ui.painter().clone();
    painter.hline(rect.x_range(), rect.top(), theme::line());

    let pad = 8.0;
    let gap = 6.0;
    let mut x = rect.left() + pad;
    let cy = rect.center().y;
    let ctrl_h = 24.0;
    let ctrl_top = cy - ctrl_h * 0.5;

    // 1. Mini 16:9 live preview viewport.
    let vp_h = (rect.height() - 8.0).clamp(24.0, 34.0);
    let vp_w = (vp_h * 16.0 / 9.0).round();
    let vp = Rect::from_min_size(Pos2::new(x, cy - vp_h * 0.5), Vec2::new(vp_w, vp_h));
    let on = state.preview_enabled();
    let vp_resp = ui
        .interact(vp, ui.scope_id().with("compact_monitor_preview"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .tip(if on {
            "Live stage preview (click or P to pause)"
        } else {
            "Stage preview paused (click or P to resume)"
        });
    painter.rect_filled(vp, 3.0, Color32::from_rgb(8, 9, 12));
    match state.preview.as_ref() {
        Some((texture, aspect)) if on => {
            let (dx, dy, w, h) = fit(*aspect, (vp.width(), vp.height()));
            let picture = Rect::from_min_size(vp.min + Vec2::new(dx, dy), Vec2::new(w, h));
            painter.image(
                texture.id(),
                picture,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        _ => {
            painter.text(
                vp.center(),
                Align2::CENTER_CENTER,
                if on { "stage" } else { "paused" },
                theme::tiny(),
                theme::FAINT,
            );
        }
    }
    if state.master.blackout {
        painter.rect_filled(vp, 3.0, theme::alpha(Color32::BLACK, 0.78));
        painter.text(vp.center(), Align2::CENTER_CENTER, "BLK", theme::tiny(), theme::DANGER);
    }
    let vp_stroke = if state.master.blackout || state.recording {
        Stroke::new(1.5, theme::DANGER)
    } else if state.master.hold {
        Stroke::new(1.5, theme::AMBER)
    } else if vp_resp.hovered() {
        Stroke::new(1.0, theme::FAINT)
    } else {
        theme::line()
    };
    painter.rect_stroke(vp, 3.0, vp_stroke, StrokeKind::Inside);
    if vp_resp.clicked() {
        state.preview_on = Some(!on);
    }
    state.preview_shown |= on;
    x = vp.right() + gap + 2.0;

    let mut master_changed = false;

    // 2. Program / Selected Clip monitor source switch.
    let src_w = 88.0;
    let src_rect = Rect::from_min_size(Pos2::new(x, ctrl_top), Vec2::new(src_w, ctrl_h));
    let sources = [MonitorSource::Program, MonitorSource::SelectedClip];
    if let Some(index) = widgets::segmented(
        ui,
        src_rect,
        "compact_monitor_source",
        &["Stage", "Clip"],
        sources
            .iter()
            .position(|s| *s == state.master.monitor_source),
        &[
            "Show composited stage program output",
            "Preview currently selected clip",
        ],
    ) {
        state.master.monitor_source = sources[index];
        master_changed = true;
    }
    x = src_rect.right() + gap;

    // 3. Emergency BLK (Blackout) toggle.
    let bo_w = 46.0;
    let bo_rect = Rect::from_min_size(Pos2::new(x, ctrl_top), Vec2::new(bo_w, ctrl_h));
    let bo_clicked = pill_toggle(
        ui,
        bo_rect,
        "compact_master_bo",
        "BLK",
        state.master.blackout,
        theme::DANGER,
        theme::ON_ACCENT,
        "Instant master blackout (Shift+B)",
    );
    if !midi_learn_overlay(
        ui,
        bo_rect,
        state,
        model,
        "compact_mon_bo",
        ControlEvent::ToggleBlackout,
        out,
    ) && bo_clicked
    {
        state.master.blackout = !state.master.blackout;
        master_changed = true;
    }
    x = bo_rect.right() + 4.0;

    // 4. HOLD (Freeze) toggle.
    let hold_w = 50.0;
    let hold_rect = Rect::from_min_size(Pos2::new(x, ctrl_top), Vec2::new(hold_w, ctrl_h));
    let hold_clicked = pill_toggle(
        ui,
        hold_rect,
        "compact_master_hold",
        "HOLD",
        state.master.hold,
        theme::AMBER,
        theme::ON_ACCENT,
        "Freeze visual output on current frame (Shift+H)",
    );
    if !midi_learn_overlay(
        ui,
        hold_rect,
        state,
        model,
        "compact_mon_hold",
        ControlEvent::ToggleHold,
        out,
    ) && hold_clicked
    {
        state.master.hold = !state.master.hold;
        master_changed = true;
    }
    x = hold_rect.right() + gap + 2.0;

    // 5. Compact Master Opacity drag bar.
    let right_limit = rect.right() - pad;
    let op_w = (right_limit - x).clamp(80.0, 168.0);
    if x + 60.0 <= right_limit {
        let op_rect = Rect::from_min_size(Pos2::new(x, ctrl_top), Vec2::new(op_w.min(right_limit - x), ctrl_h));
        let next_opacity =
            master_fader(ui, op_rect, state.master.opacity, state.master.blackout);
        if !midi_learn_overlay(
            ui,
            op_rect,
            state,
            model,
            "compact_mon_master_op",
            ControlEvent::SetMasterOpacity(1.0),
            out,
        ) && let Some(opacity) = next_opacity
        {
            state.master.opacity = opacity;
            master_changed = true;
        }
        x = op_rect.right() + gap + 2.0;
    }

    // 6. Optional compact A/B crossfader + REC/OBS pills when space permits.
    let mut rx = right_limit;
    if rx - x >= 136.0 {
        let obs_w = 64.0;
        let obs_rect = Rect::from_min_size(Pos2::new(rx - obs_w, ctrl_top), Vec2::new(obs_w, ctrl_h));
        if pill_toggle(
            ui,
            obs_rect,
            "compact_shm_out",
            if state.virtual_out { "OBS: ON" } else { "OBS" },
            state.virtual_out,
            theme::ACCENT,
            theme::ON_ACCENT,
            "Broadcast live video via Spout2 (\"ilanaVisual\") to OBS, Resolume, or TouchDesigner",
        ) {
            state.actions.push(UiAction::ToggleVirtualOut);
        }
        rx = obs_rect.left() - 4.0;

        let rec_w = 64.0;
        let rec_rect = Rect::from_min_size(Pos2::new(rx - rec_w, ctrl_top), Vec2::new(rec_w, ctrl_h));
        let rec_label = if state.recording {
            format!("REC {:.0}s", state.record_elapsed_s)
        } else {
            "REC MP4".to_string()
        };
        if pill_toggle(
            ui,
            rec_rect,
            "compact_rec_mp4",
            &rec_label,
            state.recording,
            theme::DANGER,
            theme::ON_ACCENT,
            "Record live GPU output to H.264 MP4 in Videos\\ilanaVisual",
        ) {
            state.actions.push(UiAction::ToggleRecording);
        }
        rx = rec_rect.left() - gap - 2.0;
    }

    if rx - x >= 96.0 {
        let xf_w = (rx - x).min(148.0);
        let xf_rect = Rect::from_min_size(Pos2::new(x, ctrl_top), Vec2::new(xf_w, ctrl_h));
        let next_xfade =
            crossfader_bar(ui, xf_rect, "compact_monitor_xfade", state.master.crossfader);
        if !midi_learn_overlay(
            ui,
            xf_rect,
            state,
            model,
            "compact_mon_xfade",
            ControlEvent::SetCrossfader(0.5),
            out,
        ) && let Some(v) = next_xfade
        {
            state.master.crossfader = v;
            master_changed = true;
        }
    }

    if master_changed {
        state.actions.push(UiAction::SetMasterMix(state.master));
    }
}

/// Everything in the short form but the preview: title, the emergency row, the two faders and the
/// gaps.
const HEAD_FIXED: f32 = 6.0 + 26.0 + 5.0 + 30.0 + 22.0 + 9.0;
/// A column shorter than this (a low window with the detail view open) gets the short form.
const FULL_HEIGHT: f32 = 400.0;

/// The stage: its preview and what acts on the whole picture. Where there is no height for all of
/// it the rest (transition, routing, capture, audio) is on the detail view's Master tab.
pub fn draw(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let outer = ui.max_rect();
    let avail_h = outer.height().max(120.0);
    let head_only = avail_h < FULL_HEIGHT;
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
    let vp_h = if head_only {
        (avail_h - HEAD_FIXED).min((inner_w * 9.0 / 16.0).round()).max(60.0)
    } else {
        (inner_w * 9.0 / 16.0).round().min(max_vp_h)
    };

    // Compute total natural height: when Audio Reactivity is collapsed (default), Stage Output,
    // REC MP4, and OBS Stream fit cleanly inside 1280x800 without scrolling.
    let fixed_h = 6.0 + 26.0 + (vp_h + 5.0) + 30.0 + 24.0 + 25.0 + 26.0 + 62.0 + 58.0 + 18.0;
    let audio_body_h = if state.monitor_audio_open {
        let spare = (avail_h - fixed_h).max(0.0);
        spare.clamp(98.0, 136.0)
    } else {
        0.0
    };
    let total_h = if head_only {
        avail_h
    } else {
        (fixed_h + audio_body_h).max(avail_h)
    };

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
            if widgets::ghost_icon(ui, close_rect, "close_monitor", theme::DIM, false, widgets::close_icon)
                .tip("Hide Stage Preview dock")
                .clicked()
            {
                out.push(Command::SetMonitor(false));
            }
            let expand_w = 42.0;
            let expand_rect = Rect::from_min_size(
                Pos2::new(close_rect.left() - expand_w - 1.0, y),
                Vec2::new(expand_w, 22.0),
            );
            let expand_resp = ui
                .interact(
                    expand_rect,
                    ui.scope_id().with("expand_monitor_preview"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .tip(if state.preview_expanded {
                    "Return Stage Preview to normal width (you can also drag its left border)"
                } else {
                    "Expand visual preview wide (you can also drag the panel's left border)"
                });
            painter.rect_filled(
                expand_rect,
                theme::RADIUS,
                if expand_resp.hovered() {
                    theme::HOVER
                } else if state.preview_expanded {
                    theme::SELECTED
                } else {
                    theme::PANEL
                },
            );
            painter.text(
                expand_rect.center(),
                Align2::CENTER_CENTER,
                if state.preview_expanded { "Norm" } else { "Wide" },
                theme::small(),
                if state.preview_expanded { theme::TEXT } else { theme::DIM },
            );
            if expand_resp.clicked() {
                state.preview_expanded = !state.preview_expanded;
            }
            let pause_w = 24.0;
            let pause_rect = Rect::from_min_size(
                Pos2::new(expand_rect.left() - pause_w - 1.0, y),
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
                .tip(if on_hdr {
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
                    theme::PANEL
                },
            );
            if on_hdr {
                widgets::pause_icon(&painter, pause_rect, theme::DIM);
            } else {
                widgets::play_icon(&painter, pause_rect, theme::AMBER);
            }
            if pause_resp.clicked() {
                state.preview_on = Some(!on_hdr);
            }
            // What the picture is, said here so that nothing has to sit on the picture.
            let (source_title, source_ink) = if state.master.monitor_source
                == MonitorSource::SelectedClip
                && !state.recording
                && !state.virtual_out
            {
                ("SELECTED CLIP", theme::PURPLE)
            } else if matches!(state.stage.output_mode, OutputMode::Waiting { .. }) {
                ("STAGE · WAITING", theme::WARN)
            } else if state.stage.output_mode.is_active() {
                ("STAGE · LIVE", theme::ACCENT)
            } else {
                ("STAGE PREVIEW", theme::FAINT)
            };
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
                source_title,
                theme::tiny(),
                source_ink,
            );
            y += header_h + 4.0;

            // 2. 16:9 Live Preview Viewport (grows smoothly when monitor dock is widened or Big).
            let vp = Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, vp_h));
            let on = state.preview_enabled();
            let aspect = state
                .preview
                .as_ref()
                .map_or(16.0 / 9.0, |(_, aspect)| *aspect);
            let (dx, dy, width, height) = fit(aspect, (vp.width(), vp.height()));
            let picture = Rect::from_min_size(vp.min + Vec2::new(dx, dy), Vec2::new(width, height));

            let vp_resp = ui
                .interact(
                    vp,
                    ui.scope_id().with("monitor_viewport"),
                    Sense::click_and_drag(),
                )
                .tip(if on {
                    "Drag to move clip · Drag corners to resize · Top knob to rotate · Shift snaps · Ctrl+Scroll zooms · Right-click to reset · Double-click toggles Wide"
                } else {
                    "Preview paused\nClick (or press P) to resume · Double-click: Wide/Normal size"
                });
            painter.rect_filled(vp, 4.0, Color32::from_rgb(8, 9, 12));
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
                        if on { "Waiting for the first frame" } else { "Preview paused (P)" },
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

            // Direct 2D stage transform manipulation inside the live preview viewport.
            let target_clip = if on && !state.master.blackout {
                resolve_target_clip(state, model)
            } else {
                state.preview_drag = None;
                None
            };
            let mut active_handle: Option<PreviewDragMode> = None;
            if on && !state.master.blackout {
                let hover_pos = ui.input(|i| i.pointer.hover_pos());
                let shift = ui.input(|i| i.modifiers.shift);
                if let Some((_, tx)) = target_clip {
                    if let Some(pos) = hover_pos
                        && vp.contains(pos)
                    {
                        active_handle = hit_gizmo_handle(picture, tx, pos);
                    }
                    let cursor = if let Some(drag) = state.preview_drag {
                        match drag.mode {
                            PreviewDragMode::Move => egui::CursorIcon::Grabbing,
                            PreviewDragMode::Rotate => egui::CursorIcon::Grabbing,
                            PreviewDragMode::ScaleCorner(0 | 2) => egui::CursorIcon::ResizeNwSe,
                            PreviewDragMode::ScaleCorner(_) => egui::CursorIcon::ResizeNeSw,
                        }
                    } else if vp_resp.hovered() {
                        match active_handle {
                            Some(PreviewDragMode::ScaleCorner(0 | 2)) => {
                                egui::CursorIcon::ResizeNwSe
                            }
                            Some(PreviewDragMode::ScaleCorner(_)) => {
                                egui::CursorIcon::ResizeNeSw
                            }
                            Some(PreviewDragMode::Rotate) => egui::CursorIcon::Grab,
                            Some(PreviewDragMode::Move) => egui::CursorIcon::Grab,
                            None if point_in_quad(picture, tx, hover_pos.unwrap_or(Pos2::ZERO)) => {
                                egui::CursorIcon::Grab
                            }
                            None => egui::CursorIcon::PointingHand,
                        }
                    } else {
                        egui::CursorIcon::Default
                    };
                    if vp_resp.hovered() || state.preview_drag.is_some() {
                        ui.ctx().set_cursor_icon(cursor);
                    }
                } else if vp_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }

                if vp_resp.drag_started_by(egui::PointerButton::Primary)
                    && let Some(interact_pos) = vp_resp.interact_pointer_pos()
                {
                    let start_pos = ui
                        .input(|i| i.pointer.press_origin())
                        .filter(|p| vp.contains(*p))
                        .unwrap_or(interact_pos);
                    let started_on_handle = target_clip.and_then(|(tid, tx)| {
                        hit_gizmo_handle(picture, tx, start_pos).map(|mode| (tid, tx, mode))
                    });
                    if let Some((tid, tx, mode)) = started_on_handle {
                        state.preview_drag =
                            Some(begin_transform_drag(picture, tid, tx, mode, start_pos));
                    } else {
                        let chosen = if state.master.monitor_source == MonitorSource::Program {
                            hit_test_stage_clip(state, model, picture, start_pos)
                                .and_then(|id| {
                                    model.clip(id).map(|c| (id, c.transform.sanitized()))
                                })
                                .or(target_clip)
                        } else {
                            target_clip
                        };
                        if let Some((tid, tx)) = chosen {
                            if model.selected() != Some(tid) {
                                out.push(Command::SelectClip(Some(tid)));
                            }
                            state.preview_drag = Some(begin_transform_drag(
                                picture,
                                tid,
                                tx,
                                PreviewDragMode::Move,
                                start_pos,
                            ));
                        }
                    }
                }

                if vp_resp.dragged_by(egui::PointerButton::Primary)
                    && let Some(drag) = state.preview_drag
                    && let Some(cur_pos) = ui.input(|i| i.pointer.interact_pos())
                    && model.clip(drag.clip).is_some()
                {
                    let next = apply_transform_drag(picture, drag, cur_pos, shift);
                    out.push(Command::SetClipTransform {
                        clip: drag.clip,
                        transform: next,
                    });
                }

                if vp_resp.drag_stopped() || ui.input(|i| i.pointer.primary_released()) {
                    state.preview_drag = None;
                }

                if vp_resp.hovered()
                    && ui.input(|i| i.modifiers.ctrl)
                    && let Some((tid, tx)) = target_clip
                {
                    let scroll_y = ui.input(|i| i.smooth_scroll_delta.y);
                    if scroll_y.abs() > 0.5 {
                        let factor = if scroll_y > 0.0 { 1.08_f32 } else { 1.0 / 1.08_f32 };
                        let mut next = tx;
                        next.scale = (next.scale * factor).clamp(0.05, 4.0);
                        out.push(Command::SetClipTransform {
                            clip: tid,
                            transform: next.sanitized(),
                        });
                    }
                }
            }

            if let Some((_, tx)) = target_clip {
                let is_dragging = state.preview_drag.is_some();
                let show_gizmo =
                    vp_resp.hovered() || is_dragging || !tx.is_identity();
                if show_gizmo {
                    draw_transform_gizmo(
                        &painter.with_clip_rect(vp),
                        picture,
                        tx,
                        state.preview_drag.map(|d| d.mode),
                        active_handle,
                    );
                }
                if is_dragging || (vp_resp.hovered() && !tx.is_identity()) {
                    draw_transform_hud(&painter.with_clip_rect(vp), vp, tx, state.recording, state.virtual_out);
                }
            }

            // A frozen picture looks like a running one: it is the one state said on the picture.
            if state.master.hold && !state.master.blackout {
                let pill = Rect::from_min_size(
                    Pos2::new(vp.right() - 58.0, vp.top() + 6.0),
                    Vec2::new(52.0, 18.0),
                );
                painter.rect_filled(pill, theme::RADIUS, theme::alpha(Color32::BLACK, 0.78));
                painter.text(
                    pill.center(),
                    Align2::CENTER_CENTER,
                    "Frozen",
                    theme::small(),
                    theme::AMBER,
                );
            }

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
            } else {
                Stroke::NONE
            };
            painter.rect_stroke(vp, 4.0, vp_stroke, StrokeKind::Inside);

            if let Some((tid, tx)) = target_clip
                && !tx.is_identity()
                && state.preview_drag.is_none()
            {
                let reset_x = if state.recording { vp.left() + 94.0 } else { vp.left() + 6.0 };
                let reset_rect = Rect::from_min_size(
                    Pos2::new(reset_x, vp.bottom() - 26.0),
                    Vec2::new(46.0, 20.0),
                );
                let reset_resp = ui
                    .interact(
                        reset_rect,
                        ui.scope_id().with("monitor_transform_reset"),
                        Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .tip("Reset clip stage transform to 100% centered");
                painter.rect_filled(
                    reset_rect,
                    4.0,
                    if reset_resp.hovered() {
                        theme::HOVER
                    } else {
                        theme::alpha(Color32::BLACK, 0.80)
                    },
                );
                painter.text(
                    reset_rect.center(),
                    Align2::CENTER_CENTER,
                    "Reset",
                    theme::small(),
                    theme::TEXT,
                );
                if reset_resp.clicked() {
                    out.push(Command::SetClipTransform {
                        clip: tid,
                        transform: ClipTransform::IDENTITY,
                    });
                }
            }

            vp_resp.context_menu(|ui| {
                if let Some((tid, tx)) = target_clip
                    && let Some(clip) = model.clip(tid)
                {
                    ui.label(
                        egui::RichText::new(format!("TRANSFORM: {}", clip.name))
                            .font(theme::small())
                            .color(theme::DIM),
                    );
                    if ui.button("Center (0%, 0%)").clicked() {
                        let mut next = tx;
                        next.x = 0.0;
                        next.y = 0.0;
                        out.push(Command::SetClipTransform {
                            clip: tid,
                            transform: next.sanitized(),
                        });
                        ui.close();
                    }
                    if ui.button("Picture-in-Picture (50%)").clicked() {
                        let mut next = tx;
                        next.scale = 0.5;
                        out.push(Command::SetClipTransform {
                            clip: tid,
                            transform: next.sanitized(),
                        });
                        ui.close();
                    }
                    if ui.button("Reset Transform (100%)").clicked() {
                        out.push(Command::SetClipTransform {
                            clip: tid,
                            transform: ClipTransform::IDENTITY,
                        });
                        ui.close();
                    }
                    ui.separator();
                }
                if ui
                    .button(if state.preview_expanded {
                        "Normal Preview Width"
                    } else {
                        "Wide Preview"
                    })
                    .clicked()
                {
                    state.preview_expanded = !state.preview_expanded;
                    ui.close();
                }
                if ui
                    .button(if on { "Pause Preview (P)" } else { "Resume Preview (P)" })
                    .clicked()
                {
                    state.preview_on = Some(!on);
                    ui.close();
                }
            });

            if vp_resp.double_clicked() {
                let on_handle = vp_resp.interact_pointer_pos().is_some_and(|pos| {
                    target_clip.is_some_and(|(tid, tx)| {
                        if matches!(
                            hit_gizmo_handle(picture, tx, pos),
                            Some(PreviewDragMode::ScaleCorner(_) | PreviewDragMode::Rotate)
                        ) {
                            out.push(Command::SetClipTransform {
                                clip: tid,
                                transform: ClipTransform::IDENTITY,
                            });
                            true
                        } else {
                            false
                        }
                    })
                });
                if !on_handle {
                    state.preview_expanded = !state.preview_expanded;
                }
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
            // In the short form it is on the Master tab.
            let mosh_h = 20.0;
            let mosh_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(inner_w, mosh_h));
            let mosh_on = !state.master.mosh_disabled;
            let mosh_label = if mosh_on {
                "Datamosh effects: on"
            } else {
                "Datamosh effects: off everywhere"
            };
            if !head_only
                && pill_toggle(
                ui,
                mosh_rect,
                "master_mosh_toggle",
                mosh_label,
                !mosh_on,
                theme::AMBER_DIM,
                theme::AMBER,
                "Global Datamosh switch — click to turn Datamosh OFF or ON across every layer, clip, and transition immediately.",
            ) {
                state.master.mosh_disabled = !state.master.mosh_disabled;
                state.settings.mosh_disabled = state.master.mosh_disabled;
                state.actions.push(UiAction::UpdateSettings(state.settings.clone()));
                master_changed = true;
            }
            if !head_only {
                y += mosh_h + 4.0;
            }

            // 4. Master Brightness / Opacity fader bar.
            let fader_h = 21.0;
            // Side by side when room is short, one under the other when the column is all theirs.
            let bar_w = if head_only { (inner_w - 4.0) * 0.5 } else { inner_w };
            let fader_rect =
                Rect::from_min_size(Pos2::new(inner_left, y), Vec2::new(bar_w, fader_h));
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
            if !head_only {
                y += fader_h + 4.0;
            }

            // 4b. Resolume A/B Crossfader bar.
            let xfade_h = 21.0;
            let xfade_rect = Rect::from_min_size(
                Pos2::new(inner_left + inner_w - bar_w, y),
                Vec2::new(bar_w, xfade_h),
            );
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
            if head_only {
                return;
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
                theme::tiny(),
                theme::FAINT,
            );
            clipped_text(
                &painter,
                Rect::from_min_size(Pos2::new(inner_left + inner_w - sum_w, y), Vec2::new(sum_w, 13.0)),
                Align2::RIGHT_TOP,
                &summary,
                theme::tiny(),
                theme::DIM,
            );
            y += 16.0;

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
            painter.rect_filled(route_rect, theme::RADIUS, theme::SLOT);

            let mode = state.stage.output_mode;
            let (dot, title, subtitle) = match mode {
                OutputMode::Off => (
                    theme::FAINT,
                    "Output off".to_string(),
                    String::new(),
                ),
                OutputMode::Windowed { width, height } => (
                    theme::ACCENT,
                    "Windowed Stage".to_string(),
                    format!("{width}x{height}  (Esc twice to detach)"),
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
                OutputMode::Waiting { monitor_index } => (
                    theme::WARN,
                    format!("Display {} lost", monitor_index + 1),
                    "waiting for it".to_string(),
                ),
            };
            painter.circle_filled(
                Pos2::new(route_rect.left() + 11.0, route_rect.top() + if subtitle.is_empty() { 16.0 } else { 12.0 }),
                3.0,
                dot,
            );
            let btn_w = if inner_w < 220.0 { 52.0 } else { 58.0 };
            let text_right = route_rect.right() - btn_w - 10.0;
            clipped_text(
                &painter,
                Rect::from_min_max(
                    Pos2::new(route_rect.left() + 20.0, route_rect.top() + 3.0),
                    Pos2::new(
                        text_right,
                        route_rect.top() + if subtitle.is_empty() { 29.0 } else { 18.0 },
                    ),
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
            .tip(btn_tip)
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
                .tip("Click to expand or collapse the 24-band audio spectrum and event lamps");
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
                theme::tiny(),
                if audio_resp.hovered() { theme::TEXT } else { theme::FAINT },
            );
            painter.text(
                Pos2::new(audio_hdr.right() - 2.0, audio_hdr.center().y),
                Align2::RIGHT_CENTER,
                format!("Level {}", status.level.clamp(1, 4)),
                theme::tiny(),
                theme::DIM,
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
                y += spec_h + 4.0;

                let lamp_names = ["Build", "Drop", "Break"];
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
        .tip(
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
    // The rail the thumb runs on, lit from the centre towards the side that is up: A teal, B amber.
    let rail = |from: f32, to: f32, color: Color32| {
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(from, rect.center().y - 1.5),
                Pos2::new(to, rect.center().y + 1.5),
            ),
            1.5,
            color,
        );
    };
    rail(track_left, track_right, theme::SELECTED);
    if thumb_x < mid_x {
        rail(thumb_x, mid_x, theme::ACCENT);
    } else if thumb_x > mid_x {
        rail(mid_x, thumb_x, theme::AMBER);
    }
    painter.vline(
        mid_x,
        (rect.top() + 5.0)..=(rect.bottom() - 5.0),
        Stroke::new(1.0, theme::FAINT),
    );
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
    painter.text(
        Pos2::new(rect.left() + 9.0, rect.center().y),
        Align2::CENTER_CENTER,
        "A",
        theme::small(),
        if v < 0.45 { theme::TEXT } else { theme::FAINT },
    );
    painter.text(
        Pos2::new(rect.right() - 9.0, rect.center().y),
        Align2::CENTER_CENTER,
        "B",
        theme::small(),
        if v > 0.55 { theme::AMBER } else { theme::FAINT },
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
        .tip(
            "Default transition time in beats (0..16 beats, 0.25-beat steps)\ndrag left/right, double-click to reset to 2.0 beats",
        );
    let painter = ui.painter();
    let norm = if is_cut { 0.0 } else { beats / MAX_TRANSITION_BEATS };
    let hot = response.hovered() || response.dragged();
    widgets::fader_body(painter, rect, norm, hot, theme::DIM);
    let readout = if is_cut || beats <= 0.0 {
        "Instant".to_string()
    } else {
        format!("{beats:.2} beats")
    };
    widgets::fader_text(painter, rect, "Duration", &readout);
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
pub(super) fn pill_toggle(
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
        .tip(tip);
    let fill = if active {
        active_bg
    } else {
        widgets::button_fill(&response, theme::RAISED)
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

/// Blackout and Freeze side by side, for the strips that show nothing else of the master.
pub(super) fn emergency(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    blackout: Rect,
    freeze: Rect,
    salt: &str,
) {
    let black = pill_toggle(
        ui,
        blackout,
        &format!("{salt}_blackout"),
        "Blackout",
        state.master.blackout,
        theme::DANGER,
        theme::ON_ACCENT,
        "Black out the stage (Shift+B)",
    );
    let hold = pill_toggle(
        ui,
        freeze,
        &format!("{salt}_freeze"),
        "Freeze",
        state.master.hold,
        theme::AMBER,
        theme::ON_ACCENT,
        "Hold the current frame on the stage (Shift+H)",
    );
    if black {
        state.master.blackout = !state.master.blackout;
    }
    if hold {
        state.master.hold = !state.master.hold;
    }
    if black || hold {
        state.actions.push(UiAction::SetMasterMix(state.master));
    }
}

fn master_fader(ui: &mut egui::Ui, rect: Rect, opacity: f32, blackout: bool) -> Option<f32> {
    let response = ui
        .interact(rect, ui.scope_id().with("master_opacity"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        .tip(format!(
            "Master Opacity {:.0}%\ndrag left/right, double-click to reset to 100%",
            opacity * 100.0
        ));
    let painter = ui.painter();
    let hot = response.hovered() || response.dragged();
    let edge = if blackout { theme::DANGER } else { theme::TEXT };
    widgets::fader_body(painter, rect, opacity, hot, edge);
    widgets::fader_text(painter, rect, "Master", &format!("{:.0}%", opacity * 100.0));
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

const HANDLE_HIT_RADIUS: f32 = 9.0;
const ROT_HANDLE_OFFSET: f32 = 14.0;

pub(crate) fn local_to_screen(picture: Rect, t: ClipTransform, px: f32, py: f32) -> Pos2 {
    let t = t.sanitized();
    let w = picture.width().max(1.0);
    let h = picture.height().max(1.0);
    let aspect = w / h;
    let ux = (px * t.scale) * aspect;
    let uy = py * t.scale;
    let (s, c) = t.rotation.to_radians().sin_cos();
    let rx = ux * c - uy * s;
    let ry = ux * s + uy * c;
    let sx = rx / aspect + t.x;
    let sy = ry + t.y;
    Pos2::new(picture.center().x + sx * w, picture.center().y + sy * h)
}

pub(crate) fn screen_to_local(picture: Rect, t: ClipTransform, pos: Pos2) -> Vec2 {
    let t = t.sanitized();
    let w = picture.width().max(1.0);
    let h = picture.height().max(1.0);
    let aspect = w / h;
    let dx = (pos.x - picture.center().x) / w - t.x;
    let dy = (pos.y - picture.center().y) / h - t.y;
    let ax = dx * aspect;
    let ay = dy;
    let (s, c) = t.rotation.to_radians().sin_cos();
    let ux = ax * c + ay * s;
    let uy = -ax * s + ay * c;
    let scale = t.scale.max(0.05);
    Vec2::new((ux / aspect) / scale, uy / scale)
}

pub(crate) fn quad_corners(picture: Rect, t: ClipTransform) -> [Pos2; 4] {
    [
        local_to_screen(picture, t, -0.5, -0.5),
        local_to_screen(picture, t, 0.5, -0.5),
        local_to_screen(picture, t, 0.5, 0.5),
        local_to_screen(picture, t, -0.5, 0.5),
    ]
}

pub(crate) fn rot_handle_pos(picture: Rect, t: ClipTransform) -> Pos2 {
    let top_mid = local_to_screen(picture, t, 0.0, -0.5);
    let center = local_to_screen(picture, t, 0.0, 0.0);
    let dir = top_mid - center;
    let len = dir.length();
    let up = if len > 1e-3 {
        dir / len
    } else {
        Vec2::new(0.0, -1.0)
    };
    top_mid + up * ROT_HANDLE_OFFSET
}

pub(crate) fn point_in_quad(picture: Rect, t: ClipTransform, pos: Pos2) -> bool {
    let local = screen_to_local(picture, t, pos);
    local.x.abs() <= 0.5 && local.y.abs() <= 0.5
}

fn hit_gizmo_handle(picture: Rect, t: ClipTransform, pos: Pos2) -> Option<PreviewDragMode> {
    if pos.distance(rot_handle_pos(picture, t)) <= HANDLE_HIT_RADIUS {
        return Some(PreviewDragMode::Rotate);
    }
    let corners = quad_corners(picture, t);
    for (idx, corner) in corners.iter().enumerate() {
        if pos.distance(*corner) <= HANDLE_HIT_RADIUS {
            return Some(PreviewDragMode::ScaleCorner(idx));
        }
    }
    None
}

fn resolve_target_clip(state: &EditorUi, model: &EditorModel) -> Option<(ClipId, ClipTransform)> {
    if let Some(drag) = state.preview_drag
        && let Some(clip) = model.clip(drag.clip)
    {
        return Some((clip.id, clip.transform.sanitized()));
    }
    if let Some(clip) = model.selected_clip() {
        return Some((clip.id, clip.transform.sanitized()));
    }
    let project = model.project();
    let status = model.status();
    let count = project.session.layers.len().min(status.playing.len());
    for idx in (0..count).rev() {
        if !matches!(
            project.session.layers[idx].kind,
            LayerKind::Visualizer | LayerKind::Overlay
        ) {
            continue;
        }
        if let Some(id) = status.playing[idx]
            && let Some(clip) = model.clip(id)
        {
            return Some((clip.id, clip.transform.sanitized()));
        }
    }
    None
}

fn hit_test_stage_clip(
    state: &EditorUi,
    model: &EditorModel,
    picture: Rect,
    pos: Pos2,
) -> Option<ClipId> {
    let project = model.project();
    let status = model.status();
    let count = project.session.layers.len().min(status.playing.len());
    let selected = model.selected();
    let mut top_hit: Option<ClipId> = None;
    let mut selected_hit: Option<ClipId> = None;

    for idx in (0..count).rev() {
        let layer = project.session.layers[idx];
        if !matches!(layer.kind, LayerKind::Visualizer | LayerKind::Overlay) {
            continue;
        }
        let gain = state.layer_mix.effective_gain(idx, state.master.crossfader);
        if (layer.opacity * gain) <= 0.001 {
            continue;
        }
        let Some(id) = status.playing[idx] else {
            continue;
        };
        let Some(clip) = model.clip(id) else {
            continue;
        };
        if !point_in_quad(picture, clip.transform, pos) {
            continue;
        }
        if !clip.transform.is_identity()
            || matches!(clip.visualizer.as_str(), "overlay" | "text")
        {
            return Some(id);
        }
        if top_hit.is_none() {
            top_hit = Some(id);
        }
        if selected == Some(id) {
            selected_hit = Some(id);
        }
    }
    selected_hit.or(top_hit)
}

fn begin_transform_drag(
    picture: Rect,
    clip: ClipId,
    start_transform: ClipTransform,
    mode: PreviewDragMode,
    start_pos: Pos2,
) -> PreviewTransformDrag {
    let center_screen = local_to_screen(picture, start_transform, 0.0, 0.0);
    let start_metric = match mode {
        PreviewDragMode::Move => 1.0,
        PreviewDragMode::ScaleCorner(_) => start_pos.distance(center_screen).max(8.0),
        PreviewDragMode::Rotate => {
            let v = start_pos - center_screen;
            v.y.atan2(v.x).to_degrees()
        }
    };
    PreviewTransformDrag {
        clip,
        mode,
        start_transform,
        start_pos,
        center_screen,
        start_metric,
    }
}

fn snap_axis(val: f32, shift: bool) -> f32 {
    if shift {
        for target in [0.0_f32, -0.25, 0.25, -0.5, 0.5] {
            if (val - target).abs() < 0.03 {
                return target;
            }
        }
    } else if val.abs() < 0.015 {
        return 0.0;
    }
    val
}

fn apply_transform_drag(
    picture: Rect,
    drag: PreviewTransformDrag,
    cur_pos: Pos2,
    shift: bool,
) -> ClipTransform {
    let mut next = drag.start_transform;
    match drag.mode {
        PreviewDragMode::Move => {
            let dx = (cur_pos.x - drag.start_pos.x) / picture.width().max(1.0);
            let dy = (cur_pos.y - drag.start_pos.y) / picture.height().max(1.0);
            next.x = snap_axis(drag.start_transform.x + dx, shift);
            next.y = snap_axis(drag.start_transform.y + dy, shift);
        }
        PreviewDragMode::ScaleCorner(_) => {
            let cur_dist = cur_pos.distance(drag.center_screen).max(4.0);
            let raw = (drag.start_transform.scale * (cur_dist / drag.start_metric)).clamp(0.05, 4.0);
            next.scale = if shift {
                (raw / 0.05).round() * 0.05
            } else if (raw - 1.0).abs() < 0.02 {
                1.0
            } else {
                raw
            };
        }
        PreviewDragMode::Rotate => {
            let v = cur_pos - drag.center_screen;
            if v.length_sq() > 4.0 {
                let cur_angle = v.y.atan2(v.x).to_degrees();
                let mut delta = cur_angle - drag.start_metric;
                if delta > 180.0 {
                    delta -= 360.0;
                } else if delta < -180.0 {
                    delta += 360.0;
                }
                let raw = drag.start_transform.rotation + delta;
                next.rotation = if shift {
                    (raw / 15.0).round() * 15.0
                } else {
                    let wrapped = ClipTransform { rotation: raw, ..next }.sanitized().rotation;
                    if wrapped.abs() < 2.0 { 0.0 } else { wrapped }
                };
            }
        }
    }
    next.sanitized()
}

fn draw_transform_gizmo(
    painter: &egui::Painter,
    picture: Rect,
    t: ClipTransform,
    dragging: Option<PreviewDragMode>,
    hovered: Option<PreviewDragMode>,
) {
    let corners = quad_corners(picture, t);
    let top_mid = Pos2::new(
        (corners[0].x + corners[1].x) * 0.5,
        (corners[0].y + corners[1].y) * 0.5,
    );
    let rot_pos = rot_handle_pos(picture, t);
    let stroke_color = if dragging.is_some() {
        theme::ACCENT
    } else {
        theme::alpha(theme::ACCENT, 0.78)
    };
    let line_stroke = Stroke::new(if dragging.is_some() { 1.5 } else { 1.0 }, stroke_color);

    if dragging == Some(PreviewDragMode::Move) {
        let guide = Stroke::new(1.0, theme::alpha(theme::ACCENT, 0.45));
        if t.x.abs() < 1e-4 {
            painter.vline(picture.center().x, picture.y_range(), guide);
        }
        if t.y.abs() < 1e-4 {
            painter.hline(picture.x_range(), picture.center().y, guide);
        }
    }

    for i in 0..4 {
        painter.line_segment([corners[i], corners[(i + 1) % 4]], line_stroke);
    }
    painter.line_segment([top_mid, rot_pos], line_stroke);

    for (idx, corner) in corners.iter().enumerate() {
        let active = dragging == Some(PreviewDragMode::ScaleCorner(idx))
            || hovered == Some(PreviewDragMode::ScaleCorner(idx));
        let r = if active { 4.0 } else { 3.0 };
        let h_rect = Rect::from_center_size(*corner, Vec2::splat(r * 2.0));
        painter.rect_filled(h_rect, 1.0, if active { theme::ACCENT } else { theme::PANEL });
        painter.rect_stroke(
            h_rect,
            1.0,
            Stroke::new(1.0, theme::ACCENT),
            StrokeKind::Inside,
        );
    }

    let rot_active = dragging == Some(PreviewDragMode::Rotate)
        || hovered == Some(PreviewDragMode::Rotate);
    painter.circle_filled(
        rot_pos,
        if rot_active { 5.0 } else { 4.0 },
        if rot_active { theme::ACCENT } else { theme::PANEL },
    );
    painter.circle_stroke(rot_pos, if rot_active { 5.0 } else { 4.0 }, Stroke::new(1.0, theme::ACCENT));
}

fn draw_transform_hud(
    painter: &egui::Painter,
    vp: Rect,
    t: ClipTransform,
    recording: bool,
    virtual_out: bool,
) {
    let text = format!(
        "X {:+.0}%  Y {:+.0}%  {:.0}%  {:.0} deg",
        t.x * 100.0,
        t.y * 100.0,
        t.scale * 100.0,
        t.rotation,
    );
    let galley_w = painter
        .layout_no_wrap(text.clone(), theme::small(), theme::TEXT)
        .size()
        .x;
    let left_pad = if recording { 94.0 } else { 8.0 };
    let right_pad = if virtual_out { 80.0 } else { 8.0 };
    let max_w = (vp.width() - left_pad - right_pad).max(60.0);
    let pill_w = (galley_w + 14.0).min(max_w);
    let center_x = ((vp.left() + left_pad + vp.right() - right_pad) * 0.5)
        .clamp(vp.left() + left_pad + pill_w * 0.5, vp.right() - right_pad - pill_w * 0.5);
    let pill = Rect::from_center_size(
        Pos2::new(center_x, vp.bottom() - 16.0),
        Vec2::new(pill_w, 20.0),
    );
    painter.rect_filled(pill, 4.0, theme::alpha(Color32::BLACK, 0.82));
    clipped_text(
        painter,
        pill.shrink2(Vec2::new(4.0, 0.0)),
        Align2::CENTER_CENTER,
        &text,
        theme::small(),
        theme::TEXT,
    );
}

#[cfg(test)]
mod tests {
    use super::{local_to_screen, point_in_quad, screen_to_local};
    use egui::{Pos2, Rect, Vec2};
    use mosh_core::ClipTransform;

    #[test]
    fn screen_and_local_transform_roundtrip_across_aspect() {
        let picture = Rect::from_min_size(Pos2::new(100.0, 40.0), Vec2::new(320.0, 180.0));
        let t = ClipTransform {
            x: 0.22,
            y: -0.14,
            scale: 0.55,
            rotation: 37.0,
        };
        for &(lx, ly) in &[(0.0, 0.0), (-0.5, -0.5), (0.5, -0.5), (0.3, 0.4)] {
            let screen = local_to_screen(picture, t, lx, ly);
            let recovered = screen_to_local(picture, t, screen);
            assert!(
                (recovered.x - lx).abs() < 1e-4 && (recovered.y - ly).abs() < 1e-4,
                "expected ({lx}, {ly}), got ({}, {})",
                recovered.x,
                recovered.y
            );
        }
    }

    #[test]
    fn point_in_quad_tracks_moved_scaled_rotated_clip() {
        let picture = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 180.0));
        let t = ClipTransform {
            x: 0.25,
            y: 0.2,
            scale: 0.4,
            rotation: 45.0,
        };
        let inside = local_to_screen(picture, t, 0.1, -0.2);
        let outside = local_to_screen(picture, t, 0.75, 0.0);
        assert!(point_in_quad(picture, t, inside));
        assert!(!point_in_quad(picture, t, outside));
        assert!(!point_in_quad(picture, t, picture.min));
    }
}
