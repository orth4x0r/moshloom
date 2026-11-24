//! The browser on the left: everything a show is built from, and the show's file.
//!
//! * **Visualizers**, grouped as `mosh_visuals::catalog` groups them (the web scenes, the layer
//!   visualizers, the style packs), so a scene another worker adds appears here with no change.
//!   Each group is a heading with its count that folds on a click: with eight groups and some
//!   forty scenes the list is three screens long, and a pack that is not in tonight's show can
//!   be put away. A filter opens every group that has a match.
//!   Drag one onto a session slot or an arrangement lane to make a clip; double-click to use it
//!   for the selected clip.
//! * **Presets**: saved looks. Drag one to make a clip of it; double-click to put it on the
//!   selected clip.
//! * **Show**: the project file (new, open, save, the recent list) and the Live-set import.

use egui::{Align2, Pos2, Rect, Sense, StrokeKind, Vec2};
use mosh_core::EffectKind;

use crate::core::SourceKind;
use crate::editor::model::{ClipSource, Command, EditorModel, View, catalog, new_clip};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, clipped_text};
use crate::editor::ui::{BrowserTab, DragPayload, EditorUi, UiAction, thumb_params};

pub const WIDTH: f32 = 212.0;
const ROW: f32 = 24.0;
/// Thumbnail slots of browser rows live far above any clip id.
const SLOT_BASE: u64 = 1 << 40;

const FX_CATALOG: [(EffectKind, &str, &str); 9] = [
    (EffectKind::Mosh, "Mosh", "P-frame datamosh + bloom"),
    (EffectKind::Echo, "Echo", "Temporal feedback trail"),
    (EffectKind::Mirror, "Mirror", "Kaleidoscopic symmetry"),
    (EffectKind::Fold, "Fold", "Recursive UV folding"),
    (EffectKind::Streak, "Streak", "Directional pixel smear"),
    (EffectKind::Crush, "Crush", "Bit-depth & posterize"),
    (EffectKind::Zoom, "Zoom", "Radial tunnel feedback"),
    (EffectKind::Spin, "Spin", "Angular vortex rotation"),
    (EffectKind::Negative, "Negative", "Chromatic invert & flash"),
];

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    ui.spacing_mut().item_spacing.y = 4.0;
    let tabs = [
        BrowserTab::Visuals,
        BrowserTab::Fx,
        BrowserTab::Songs,
        BrowserTab::Presets,
        BrowserTab::Show,
    ];
    let (tab_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    if let Some(index) = widgets::segmented(
        ui,
        tab_rect,
        "browser_tabs",
        &["Visual", "FX", "Songs", "Preset", "Show"],
        tabs.iter().position(|t| *t == state.browser_tab),
        &[
            "Visualizers and shader packs (drag to slot or lane)",
            "Post-processing FX devices (click to add or drag to slot)",
            "Built-in .mp3 / .wav Song Player & Up-Next Queue",
            "Saved clip look presets",
            "Project file, recent shows, and Ableton Live (.als) import",
        ],
    ) {
        state.browser_tab = tabs[index];
    }

    if !matches!(state.browser_tab, BrowserTab::Songs | BrowserTab::Show) {
        let hint_text = match state.browser_tab {
            BrowserTab::Visuals => "filter visualizers & packs",
            BrowserTab::Fx => "filter FX devices",
            BrowserTab::Presets => "filter presets",
            BrowserTab::Songs | BrowserTab::Show => "",
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let clear_w = if state.filter.is_empty() { 0.0 } else { 22.0 };
            let edit_w = (ui.available_width() - clear_w).max(60.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.filter)
                    .hint_text(hint_text)
                    .desired_width(edit_w),
            );
            if !state.filter.is_empty()
                && ui
                    .add_sized(Vec2::new(19.0, 20.0), egui::Button::new("×"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Clear search filter")
                    .clicked()
            {
                state.filter.clear();
            }
        });
    }
    ui.spacing_mut().item_spacing.y = 2.0;
    let filter = state.filter.trim().to_lowercase();
    let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);

    egui::ScrollArea::vertical()
        .id_salt("browser_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| match state.browser_tab {
            BrowserTab::Visuals => draw_visuals(ui, state, model, &filter, &matches, out),
            BrowserTab::Fx => draw_fx(ui, model, &matches, out),
            BrowserTab::Songs => draw_songs(ui, state, model, out),
            BrowserTab::Presets => draw_presets(ui, state, model, &matches, out),
            BrowserTab::Show => show_file(ui, state, model, out),
        });
}

fn draw_visuals(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    filter: &str,
    matches: &impl Fn(&str) -> bool,
    out: &mut Vec<Command>,
) {
    if !state.custom_shaders.is_empty() {
        let matching_custom: Vec<String> = state
            .custom_shaders
            .iter()
            .filter(|name| matches(name) || matches("custom"))
            .cloned()
            .collect();
        if !matching_custom.is_empty() {
            let group = "Custom WGSL";
            let folded = filter.is_empty() && state.folded.iter().any(|n| n == group);
            if group_heading(ui, group, matching_custom.len(), !folded) {
                if folded {
                    state.folded.retain(|n| n != group);
                } else if filter.is_empty() {
                    state.folded.push(group.to_string());
                }
            }
            if !folded {
                for name in &matching_custom {
                    let vis_id = format!("custom:{name}");
                    let used = model
                        .selected_clip()
                        .is_some_and(|clip| clip.visualizer == vis_id);
                    let response = row(ui, &vis_id, name, Some("WGSL"), None, used);
                    if response.drag_started() {
                        response.dnd_set_drag_payload(DragPayload::Source(
                            ClipSource::Visualizer(vis_id.clone()),
                            name.clone(),
                        ));
                    }
                    if response.double_clicked()
                        && let Some(clip) = model.selected()
                    {
                        out.push(Command::SetVisualizer {
                            clip,
                            visualizer: vis_id,
                        });
                    }
                    response.on_hover_text(
                        "custom WGSL shader (hot-reloads automatically on save)\ndrag to a slot or double-click to assign",
                    );
                }
            }
        }
    }

    let mut group = "";
    for (index, entry) in catalog().iter().enumerate() {
        if !matches(entry.name) && !matches(entry.group) {
            continue;
        }
        if entry.group != group {
            group = entry.group;
            let count = catalog()
                .iter()
                .filter(|other| other.group == group)
                .filter(|other| matches(other.name) || matches(other.group))
                .count();
            let folded = filter.is_empty() && state.folded.iter().any(|name| name == group);
            if group_heading(ui, group, count, !folded) {
                if folded {
                    state.folded.retain(|name| name != group);
                } else if filter.is_empty() {
                    state.folded.push(group.to_string());
                }
            }
        }
        if filter.is_empty() && state.folded.iter().any(|name| name == group) {
            continue;
        }
        let sample = new_clip(0, entry.id);
        let texture = state.thumbs.get(
            ui.ctx(),
            SLOT_BASE + index as u64,
            entry.id,
            &thumb_params(&sample),
        );
        let used = model
            .selected_clip()
            .is_some_and(|clip| clip.visualizer == entry.id);
        let response = row(ui, entry.id, entry.name, None, texture, used);
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Source(
                ClipSource::Visualizer(entry.id.to_string()),
                entry.name.to_string(),
            ));
        }
        if response.double_clicked()
            && let Some(clip) = model.selected()
        {
            out.push(Command::SetVisualizer {
                clip,
                visualizer: entry.id.to_string(),
            });
        }
        response.on_hover_text(
            "drag to a slot or a lane to make a clip\ndouble-click: use it for the selected clip",
        );
    }
}

fn draw_fx(
    ui: &mut egui::Ui,
    model: &EditorModel,
    matches: &impl Fn(&str) -> bool,
    out: &mut Vec<Command>,
) {
    let selected = model.selected_clip();
    if selected.is_none() {
        hint(ui, "Drag any FX card onto a Session slot, or select a clip first.");
        ui.add_space(4.0);
    } else {
        hint(ui, "Click to toggle on selected clip · Drag onto any Session slot:");
        ui.add_space(4.0);
    }
    for (kind, name, desc) in FX_CATALOG {
        if !matches(name) && !matches(desc) {
            continue;
        }
        let active_idx = selected.and_then(|clip| clip.effects.iter().position(|s| s.kind == kind));
        let active = active_idx.is_some();
        let (rect, response) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 34.0),
            Sense::click_and_drag(),
        );
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Effect(kind));
        }
        let painter = ui.painter();
        let fill = if active {
            theme::PURPLE_DIM
        } else if response.hovered() {
            theme::HOVER
        } else {
            theme::RAISED
        };
        painter.rect_filled(rect, theme::RADIUS, fill);
        let accent = if kind == EffectKind::Mosh {
            theme::AMBER
        } else {
            theme::PURPLE
        };
        painter.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())),
            theme::RADIUS,
            if active { accent } else { theme::alpha(accent, 0.45) },
        );
        let text_area = Rect::from_min_max(
            Pos2::new(rect.left() + 10.0, rect.top() + 3.0),
            Pos2::new(rect.right() - 26.0, rect.bottom() - 3.0),
        );
        clipped_text(
            painter,
            text_area,
            Align2::LEFT_TOP,
            name,
            theme::strong(),
            theme::TEXT,
        );
        clipped_text(
            painter,
            text_area,
            Align2::LEFT_BOTTOM,
            desc,
            theme::small(),
            theme::DIM,
        );
        painter.text(
            Pos2::new(rect.right() - 12.0, rect.center().y),
            Align2::CENTER_CENTER,
            if active { "ON" } else { "+" },
            theme::small(),
            if active { theme::ACCENT } else { theme::FAINT },
        );
        if response
            .on_hover_text(if active {
                "click to remove this FX from the selected clip"
            } else {
                "click to add this FX to the selected clip"
            })
            .clicked()
            && let Some(clip) = selected
        {
            match active_idx {
                Some(index) => out.push(Command::RemoveEffect {
                    clip: clip.id,
                    index,
                }),
                None => out.push(Command::AddEffect {
                    clip: clip.id,
                    kind,
                }),
            }
        }
    }
}

fn format_mm_ss(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

/// Built-in `.mp3` / `.wav` Song Player, Up-Next Queue, and Ableton Live Set (`.als`) importer.
fn draw_songs(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let avail = ui.available_width();
    ui.add_space(2.0);

    // Primary "+ Add Song (.mp3 / .wav)" button.
    let (add_rect, add_resp) =
        ui.allocate_exact_size(Vec2::new(avail, 28.0), Sense::click());
    let add_resp = add_resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(
            "Pick one or more .mp3 / .wav songs (or an .als Live set).\nFirst song plays immediately; extra songs join the Up-Next queue.",
        );
    ui.painter().rect_filled(
        add_rect,
        theme::RADIUS,
        if add_resp.hovered() {
            theme::ACCENT
        } else {
            theme::ACCENT_DIM
        },
    );
    ui.painter().rect_stroke(
        add_rect,
        theme::RADIUS,
        egui::Stroke::new(1.0, theme::ACCENT),
        StrokeKind::Inside,
    );
    ui.painter().text(
        add_rect.center(),
        Align2::CENTER_CENTER,
        "+ Add Song (mp3/wav/flac/ogg/m4a)",
        theme::small(),
        if add_resp.hovered() {
            theme::ON_ACCENT
        } else {
            theme::TEXT
        },
    );
    if add_resp.clicked() {
        state.actions.push(UiAction::PickSongFiles);
    }

    // Secondary "+ Import Ableton (.als / .asd)" button.
    ui.add_space(2.0);
    let (als_rect, als_resp) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::click());
    let als_resp = als_resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(
            "Import an Ableton Live 9–12 set (.als) or sample analysis (.asd):\n• .als imports song markers, time signatures, BPM, scenes & audio clips\n• .asd loads companion audio & locks exact Ableton warp-marker beat grid",
        );
    ui.painter().rect_filled(
        als_rect,
        theme::RADIUS,
        if als_resp.hovered() {
            theme::HOVER
        } else {
            theme::RAISED
        },
    );
    ui.painter().rect_stroke(
        als_rect,
        theme::RADIUS,
        egui::Stroke::new(1.0, theme::AMBER_DIM),
        StrokeKind::Inside,
    );
    ui.painter().text(
        als_rect.center(),
        Align2::CENTER_CENTER,
        "+ Import Ableton (.als / .asd)",
        theme::small(),
        theme::TEXT,
    );
    if als_resp.clicked() {
        state.actions.push(UiAction::PickAlsFile);
    }

    ui.add_space(2.0);
    hint(ui, "or drag & drop mp3/wav/flac/ogg/m4a · als/asd");
    ui.add_space(6.0);

    if state.song.loading {
        let (load_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 22.0), Sense::hover());
        ui.painter()
            .rect_filled(load_rect, theme::RADIUS, theme::AMBER_DIM);
        ui.painter().text(
            load_rect.center(),
            Align2::CENTER_CENTER,
            "Decoding audio file…",
            theme::small(),
            theme::AMBER,
        );
        ui.add_space(4.0);
    }

    // Now Playing card.
    if let Some(title) = state.song.current.clone() {
        let playing = state.song.playing;
        let dur = state.song.duration_s.max(0.0);
        let pos = state.song.position_s.clamp(0.0, dur.max(0.001));
        let frac = if dur > 0.01 {
            (pos / dur).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let (card, _) = ui.allocate_exact_size(Vec2::new(avail, 126.0), Sense::hover());
        ui.painter().rect_filled(card, theme::RADIUS, theme::RAISED);
        ui.painter().rect_stroke(
            card,
            theme::RADIUS,
            egui::Stroke::new(1.0, if playing { theme::ACCENT } else { theme::AMBER }),
            StrokeKind::Inside,
        );
        ui.painter().rect_filled(
            Rect::from_min_size(card.min, Vec2::new(3.0, card.height())),
            theme::RADIUS,
            if playing { theme::ACCENT } else { theme::AMBER },
        );

        let inner = card.shrink2(Vec2::new(9.0, 6.0));
        let status_lbl = if state.song.streaming {
            if playing { "STREAMING" } else { "PAUSED (STRM)" }
        } else if playing {
            "NOW PLAYING"
        } else {
            "PAUSED"
        };
        ui.painter().text(
            Pos2::new(inner.left(), inner.top()),
            Align2::LEFT_TOP,
            status_lbl,
            egui::FontId::proportional(9.0),
            if playing { theme::ACCENT } else { theme::AMBER },
        );
        if let Some(asd_bpm) = state.song.asd_bpm {
            let badge_rect = Rect::from_min_size(
                Pos2::new(inner.right() - 96.0, inner.top() - 2.0),
                Vec2::new(52.0, 15.0),
            );
            ui.painter()
                .rect_filled(badge_rect, 3.0, theme::ACCENT_DIM);
            ui.painter().text(
                badge_rect.center(),
                Align2::CENTER_CENTER,
                format!("ASD {asd_bpm:.0}"),
                egui::FontId::proportional(8.5),
                theme::ACCENT,
            );
            ui.interact(
                badge_rect,
                ui.scope_id().with("song_asd_badge"),
                Sense::hover(),
            )
            .on_hover_text(format!(
                "Ableton .asd warp grid active: {asd_bpm:.1} BPM ({} warp markers)",
                state.song.asd_markers
            ));
        }

        // Eject button top-right.
        let eject_rect = Rect::from_min_size(
            Pos2::new(inner.right() - 40.0, inner.top() - 2.0),
            Vec2::new(40.0, 15.0),
        );
        let eject_resp = ui
            .interact(eject_rect, ui.scope_id().with("song_eject"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Eject song and return audio input to Live / System Loopback");
        ui.painter().rect_filled(
            eject_rect,
            3.0,
            if eject_resp.hovered() {
                theme::DANGER
            } else {
                theme::SLOT
            },
        );
        ui.painter().text(
            eject_rect.center(),
            Align2::CENTER_CENTER,
            "Eject",
            egui::FontId::proportional(9.0),
            if eject_resp.hovered() {
                theme::ON_ACCENT
            } else {
                theme::DIM
            },
        );
        if eject_resp.clicked() {
            state.actions.push(UiAction::SongEject);
        }

        // Track title.
        let title_rect = Rect::from_min_max(
            Pos2::new(inner.left(), inner.top() + 14.0),
            Pos2::new(inner.right(), inner.top() + 31.0),
        );
        clipped_text(
            ui.painter(),
            title_rect,
            Align2::LEFT_CENTER,
            &title,
            theme::strong(),
            theme::TEXT,
        );

        // Interactive waveform + scrub bar.
        let scrub_hit = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 33.0),
            Vec2::new(inner.width(), 24.0),
        );
        let scrub_resp = ui
            .interact(
                scrub_hit,
                ui.scope_id().with("song_scrub"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Click or drag waveform to seek");
        ui.painter().rect_filled(scrub_hit, 3.0, theme::SLOT);
        let active_col = if playing { theme::ACCENT } else { theme::AMBER };
        if !state.song.peaks.is_empty() {
            let n = state.song.peaks.len();
            let step = scrub_hit.width() / n as f32;
            let mid_y = scrub_hit.center().y;
            let max_half = scrub_hit.height() * 0.44;
            for (i, &peak) in state.song.peaks.iter().enumerate() {
                let x = scrub_hit.left() + (i as f32 + 0.5) * step;
                let bin_frac = (i as f32 + 0.5) / n as f32;
                let half = (peak * max_half).max(1.5);
                let col = if bin_frac <= frac {
                    active_col
                } else {
                    theme::alpha(theme::DIM, 0.55)
                };
                ui.painter().vline(
                    x,
                    (mid_y - half)..=(mid_y + half),
                    egui::Stroke::new((step * 0.72).clamp(1.0, 2.5), col),
                );
            }
            let head_x = scrub_hit.left() + scrub_hit.width() * frac;
            ui.painter().vline(
                head_x,
                scrub_hit.y_range(),
                egui::Stroke::new(1.5, theme::TEXT),
            );
        } else {
            let bar_rect = Rect::from_min_size(
                Pos2::new(scrub_hit.left() + 2.0, scrub_hit.center().y - 2.5),
                Vec2::new((scrub_hit.width() - 4.0).max(1.0), 5.0),
            );
            ui.painter().rect_filled(bar_rect, 2.5, theme::RAISED);
            ui.painter().rect_filled(
                Rect::from_min_size(bar_rect.min, Vec2::new(bar_rect.width() * frac, 5.0)),
                2.5,
                active_col,
            );
        }
        if (scrub_resp.clicked() || scrub_resp.dragged())
            && dur > 0.01
            && let Some(ptr) = scrub_resp.interact_pointer_pos()
        {
            let target = ((ptr.x - scrub_hit.left()) / scrub_hit.width().max(1.0)).clamp(0.0, 1.0);
            state.actions.push(UiAction::SongSeek(f64::from(target) * dur));
        }

        // Time readout.
        let time_y = inner.top() + 59.0;
        ui.painter().text(
            Pos2::new(inner.left(), time_y),
            Align2::LEFT_TOP,
            format_mm_ss(pos),
            egui::FontId::proportional(9.5),
            theme::DIM,
        );
        ui.painter().text(
            Pos2::new(inner.right(), time_y),
            Align2::RIGHT_TOP,
            format_mm_ss(dur),
            egui::FontId::proportional(9.5),
            theme::FAINT,
        );

        // Speaker volume bar (attenuates speakers only; visuals stay full-scale).
        let vol_rect = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 74.0),
            Vec2::new(inner.width(), 15.0),
        );
        let vol_resp = ui
            .interact(
                vol_rect,
                ui.scope_id().with("song_volume"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
            .on_hover_text("Speaker output volume (drag; double-click for 100%). Visual analysis stays full-scale.");
        let vol = state.song.volume.clamp(0.0, 1.0);
        ui.painter().rect_filled(vol_rect, 3.0, theme::SLOT);
        ui.painter().rect_filled(
            Rect::from_min_size(vol_rect.min, Vec2::new(vol_rect.width() * vol, vol_rect.height())),
            3.0,
            theme::ACCENT_DIM,
        );
        ui.painter().text(
            Pos2::new(vol_rect.left() + 5.0, vol_rect.center().y),
            Align2::LEFT_CENTER,
            "Vol",
            egui::FontId::proportional(9.0),
            theme::DIM,
        );
        ui.painter().text(
            Pos2::new(vol_rect.right() - 5.0, vol_rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{}%", (vol * 100.0).round() as u32),
            egui::FontId::proportional(9.0),
            theme::TEXT,
        );
        if vol_resp.double_clicked() {
            state.song.volume = 1.0;
            state.settings.song_volume = 1.0;
            state.actions.push(UiAction::SongSetVolume(1.0));
        } else if (vol_resp.clicked() || vol_resp.dragged())
            && let Some(ptr) = vol_resp.interact_pointer_pos()
        {
            let next = ((ptr.x - vol_rect.left()) / vol_rect.width().max(1.0)).clamp(0.0, 1.0);
            state.song.volume = next;
            state.settings.song_volume = next;
            state.actions.push(UiAction::SongSetVolume(next));
        }

        let btn_y = inner.bottom() - 20.0;
        let play_w = (inner.width() - 4.0) * 0.56;
        let next_w = (inner.width() - 4.0) - play_w;
        let play_rect = Rect::from_min_size(Pos2::new(inner.left(), btn_y), Vec2::new(play_w, 20.0));
        let next_rect = Rect::from_min_size(
            Pos2::new(play_rect.right() + 4.0, btn_y),
            Vec2::new(next_w, 20.0),
        );
        if widgets::flat_button(
            ui,
            play_rect,
            "song_play_pause",
            if playing { "Pause" } else { "Play" },
            playing,
        )
        .on_hover_text("Play or pause current song")
        .clicked()
        {
            state.actions.push(UiAction::SongTogglePlay);
        }
        let next_label = if state.song.queue.is_empty() {
            "Restart"
        } else {
            "Next >>"
        };
        if widgets::flat_button(ui, next_rect, "song_next", next_label, false)
            .on_hover_text(if state.song.queue.is_empty() {
                "Restart current song from 0:00"
            } else {
                "Skip to the next song in the Up-Next queue"
            })
            .clicked()
        {
            state.actions.push(UiAction::SongNext);
        }
    } else {
        let (empty_card, _) = ui.allocate_exact_size(Vec2::new(avail, 48.0), Sense::hover());
        ui.painter().rect_filled(empty_card, theme::RADIUS, theme::SLOT);
        ui.painter()
            .rect_stroke(empty_card, theme::RADIUS, theme::line(), StrokeKind::Inside);
        ui.painter().text(
            Pos2::new(empty_card.center().x, empty_card.top() + 16.0),
            Align2::CENTER_CENTER,
            "No song loaded",
            theme::body(),
            theme::DIM,
        );
        ui.painter().text(
            Pos2::new(empty_card.center().x, empty_card.top() + 33.0),
            Align2::CENTER_CENTER,
            "Click '+ Add Song' or drop .mp3/.wav",
            egui::FontId::proportional(10.0),
            theme::FAINT,
        );
    }

    // Up-Next Queue list.
    ui.add_space(8.0);
    let q_len = state.song.queue.len();
    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 18.0), Sense::hover());
    ui.painter().text(
        Pos2::new(hdr_rect.left(), hdr_rect.center().y),
        Align2::LEFT_CENTER,
        format!("UP NEXT QUEUE ({q_len})"),
        egui::FontId::proportional(9.5),
        theme::DIM,
    );
    if q_len > 0 {
        let clr_rect = Rect::from_min_size(
            Pos2::new(hdr_rect.right() - 36.0, hdr_rect.top() + 1.0),
            Vec2::new(36.0, 16.0),
        );
        let clr_resp = ui
            .interact(clr_rect, ui.scope_id().with("song_clear_q"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Clear all queued songs");
        ui.painter().text(
            clr_rect.center(),
            Align2::CENTER_CENTER,
            "Clear",
            egui::FontId::proportional(9.5),
            if clr_resp.hovered() {
                theme::DANGER
            } else {
                theme::FAINT
            },
        );
        if clr_resp.clicked() {
            state.actions.push(UiAction::SongClearQueue);
        }
    }

    if q_len == 0 {
        hint(
            ui,
            "Queue is empty. Add more .mp3/.wav files while a song is playing to line them up.",
        );
    } else {
        let queue_snapshot = state.song.queue.clone();
        for (idx, name) in queue_snapshot.iter().enumerate() {
            let (r, _) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::hover());
            let rm_rect = Rect::from_min_size(
                Pos2::new(r.right() - 20.0, r.top() + 2.0),
                Vec2::new(18.0, 20.0),
            );
            let play_rect = Rect::from_min_max(r.min, Pos2::new(rm_rect.left() - 2.0, r.bottom()));
            let play_resp = ui
                .interact(play_rect, ui.scope_id().with(("song_q_play", idx)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Click to play this song right now");
            let rm_resp = ui
                .interact(rm_rect, ui.scope_id().with(("song_q_rm", idx)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Remove from Up-Next queue");

            ui.painter().rect_filled(
                r,
                theme::RADIUS,
                if play_resp.hovered() {
                    theme::HOVER
                } else {
                    theme::RAISED
                },
            );
            clipped_text(
                ui.painter(),
                play_rect.shrink2(Vec2::new(6.0, 0.0)),
                Align2::LEFT_CENTER,
                &format!("{}.  {}", idx + 1, name),
                theme::body(),
                theme::TEXT,
            );
            ui.painter().text(
                rm_rect.center(),
                Align2::CENTER_CENTER,
                "×",
                theme::strong(),
                if rm_resp.hovered() {
                    theme::DANGER
                } else {
                    theme::FAINT
                },
            );
            if play_resp.clicked() {
                state.actions.push(UiAction::SongPlayQueued(idx));
            }
            if rm_resp.clicked() {
                state.actions.push(UiAction::SongRemoveQueued(idx));
            }
        }
    }

    // Imported Ableton Live Set (.als) summary & quick actions.
    if let Some(als) = state.als_summary.clone() {
        ui.add_space(8.0);
        let (card, _) = ui.allocate_exact_size(Vec2::new(avail, 74.0), Sense::hover());
        ui.painter().rect_filled(card, theme::RADIUS, theme::RAISED);
        ui.painter().rect_stroke(
            card,
            theme::RADIUS,
            egui::Stroke::new(1.0, theme::AMBER_DIM),
            StrokeKind::Inside,
        );
        ui.painter().rect_filled(
            Rect::from_min_size(card.min, Vec2::new(3.0, card.height())),
            theme::RADIUS,
            theme::AMBER,
        );
        let inner = card.shrink2(Vec2::new(9.0, 5.0));
        ui.painter().text(
            inner.min,
            Align2::LEFT_TOP,
            "ABLETON LIVE SET",
            egui::FontId::proportional(9.0),
            theme::AMBER,
        );
        if let Some(creator) = als.creator.as_deref() {
            let short = creator
                .strip_prefix("Ableton ")
                .unwrap_or(creator)
                .split_whitespace()
                .take(2)
                .collect::<Vec<_>>()
                .join(" ");
            ui.painter().text(
                Pos2::new(inner.right(), inner.top()),
                Align2::RIGHT_TOP,
                short,
                egui::FontId::proportional(9.0),
                theme::FAINT,
            );
        }
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(inner.left(), inner.top() + 13.0),
                Pos2::new(inner.right(), inner.top() + 30.0),
            ),
            Align2::LEFT_CENTER,
            &als.name,
            theme::strong(),
            theme::TEXT,
        );
        let bpm_str = als
            .bpm
            .map(|b| format!("{b:.1} BPM · "))
            .unwrap_or_default();
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(inner.left(), inner.top() + 29.0),
                Pos2::new(inner.right(), inner.top() + 43.0),
            ),
            Align2::LEFT_CENTER,
            &format!("{bpm_str}{} markers · {} sigs", als.markers, als.sigs),
            egui::FontId::proportional(10.0),
            theme::DIM,
        );

        let btn_y = inner.bottom() - 19.0;
        let scene_names: Vec<String> = if !als.scenes.is_empty() {
            als.scenes.clone()
        } else {
            model
                .project()
                .arrangement
                .songs
                .iter()
                .map(|m| m.name.clone())
                .filter(|n| !n.trim().is_empty())
                .collect()
        };
        let has_bpm = als.bpm.is_some();
        let has_scenes = !scene_names.is_empty();
        let count = 1 + usize::from(has_bpm) + usize::from(has_scenes);
        let gap = 3.0;
        let btn_w = (inner.width() - gap * (count as f32 - 1.0)) / count as f32;
        let mut bx = inner.left();

        let tl_rect = Rect::from_min_size(Pos2::new(bx, btn_y), Vec2::new(btn_w, 19.0));
        if widgets::flat_button(ui, tl_rect, "als_timeline", "Timeline", false)
            .on_hover_text("Switch to Arrangement view to see imported song markers & time signatures")
            .clicked()
        {
            out.push(Command::SelectView(View::Arrangement));
        }
        bx += btn_w + gap;

        if let Some(bpm) = als.bpm {
            let bpm_rect = Rect::from_min_size(Pos2::new(bx, btn_y), Vec2::new(btn_w, 19.0));
            if widgets::flat_button(ui, bpm_rect, "als_use_bpm", "Use BPM", false)
                .on_hover_text(format!("Set tempo to {bpm:.1} BPM from this Live set"))
                .clicked()
            {
                state.actions.push(UiAction::SetManualBpm(Some(bpm)));
            }
            bx += btn_w + gap;
        }
        if has_scenes {
            let sc_rect = Rect::from_min_size(Pos2::new(bx, btn_y), Vec2::new(btn_w, 19.0));
            if widgets::flat_button(ui, sc_rect, "als_sync_scenes", "Scenes", false)
                .on_hover_text("Sync Live scene / marker names into Session grid rows")
                .clicked()
            {
                out.push(Command::SyncSceneNames(scene_names));
            }
        }

        if !als.audio_files.is_empty() {
            ui.add_space(4.0);
            let (ahdr, _) = ui.allocate_exact_size(Vec2::new(avail, 16.0), Sense::hover());
            ui.painter().text(
                Pos2::new(ahdr.left(), ahdr.center().y),
                Align2::LEFT_CENTER,
                format!("AUDIO IN SET ({})", als.audio_files.len()),
                egui::FontId::proportional(9.0),
                theme::DIM,
            );
            let qa_rect = Rect::from_min_size(
                Pos2::new(ahdr.right() - 56.0, ahdr.top()),
                Vec2::new(56.0, 16.0),
            );
            let qa_resp = ui
                .interact(qa_rect, ui.scope_id().with("als_queue_all"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Add all discovered audio clips from this .als set to the Song Queue");
            ui.painter().text(
                qa_rect.center(),
                Align2::CENTER_CENTER,
                "Queue All",
                egui::FontId::proportional(9.5),
                if qa_resp.hovered() {
                    theme::ACCENT
                } else {
                    theme::DIM
                },
            );
            if qa_resp.clicked() {
                for p in &als.audio_files {
                    state.actions.push(UiAction::EnqueueSongPath {
                        path: p.clone(),
                        play_now: false,
                    });
                }
            }

            for (i, p) in als.audio_files.iter().enumerate() {
                let title = crate::song::display_name(p);
                let (r, resp) =
                    ui.allocate_exact_size(Vec2::new(avail, 22.0), Sense::click());
                let resp = resp
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(format!("Click to play/queue: {}", p.display()));
                ui.painter().rect_filled(
                    r,
                    theme::RADIUS,
                    if resp.hovered() {
                        theme::HOVER
                    } else {
                        theme::SLOT
                    },
                );
                clipped_text(
                    ui.painter(),
                    r.shrink2(Vec2::new(6.0, 0.0)),
                    Align2::LEFT_CENTER,
                    &format!("+  {title}"),
                    theme::small(),
                    theme::TEXT,
                );
                if resp.clicked() {
                    state.actions.push(UiAction::EnqueueSongPath {
                        path: p.clone(),
                        play_now: i == 0 && state.song.current.is_none(),
                    });
                }
            }
        }
    }

    // Audio Input Guide card.
    ui.add_space(10.0);
    let src = model.status().source.0;
    let (src_dot, src_name) = match src {
        SourceKind::Song => (theme::ACCENT, "Active: Built-in Song Player"),
        SourceKind::Plugin => (theme::ACCENT, "Active: Ableton Live Tap"),
        SourceKind::Loopback => (theme::WARN, "Active: Windows System Audio"),
        SourceKind::Silent => (theme::FAINT, "Active: Silent (no audio yet)"),
    };
    let (guide_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 76.0), Sense::hover());
    ui.painter()
        .rect_filled(guide_rect, theme::RADIUS, theme::SLOT);
    ui.painter()
        .rect_stroke(guide_rect, theme::RADIUS, theme::line(), StrokeKind::Inside);
    ui.painter().circle_filled(
        Pos2::new(guide_rect.left() + 10.0, guide_rect.top() + 13.0),
        3.5,
        src_dot,
    );
    clipped_text(
        ui.painter(),
        Rect::from_min_max(
            Pos2::new(guide_rect.left() + 18.0, guide_rect.top() + 5.0),
            Pos2::new(guide_rect.right() - 6.0, guide_rect.top() + 21.0),
        ),
        Align2::LEFT_CENTER,
        src_name,
        theme::small(),
        theme::TEXT,
    );
    for (i, line) in [
        "1. Song: + Add Song or drop .mp3/.wav",
        "2. PC Audio: Spotify/YouTube auto-sync",
        "3. Live: add ilanaVisual Tap on Master",
    ]
    .iter()
    .enumerate()
    {
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(guide_rect.left() + 8.0, guide_rect.top() + 24.0 + i as f32 * 15.0),
                Pos2::new(guide_rect.right() - 6.0, guide_rect.top() + 39.0 + i as f32 * 15.0),
            ),
            Align2::LEFT_CENTER,
            line,
            egui::FontId::proportional(10.0),
            theme::FAINT,
        );
    }
}

fn draw_presets(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    matches: &impl Fn(&str) -> bool,
    out: &mut Vec<Command>,
) {
    let presets = &model.project().presets;
    if presets.is_empty() {
        hint(ui, "Save a clip's look as a preset in the bottom inspector.");
    }
    for (index, preset) in presets.iter().enumerate() {
        if !matches(&preset.name) {
            continue;
        }
        let name = catalog()
            .iter()
            .find(|entry| entry.id == preset.visualizer)
            .map_or(preset.visualizer.as_str(), |entry| entry.name);
        let texture = state.thumbs.get(
            ui.ctx(),
            SLOT_BASE * 2 + index as u64,
            &preset.visualizer,
            &preset.params,
        );
        let response = row(
            ui,
            &preset.visualizer,
            &preset.name,
            Some(name),
            texture,
            false,
        );
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Source(
                ClipSource::Preset(index),
                preset.name.clone(),
            ));
        }
        if response.double_clicked() {
            out.push(Command::ApplyPreset { index });
        }
        response.context_menu(|ui| {
            if ui.button("Use for the selected clip").clicked() {
                out.push(Command::ApplyPreset { index });
                ui.close();
            }
            if ui.button("Delete preset").clicked() {
                out.push(Command::DeletePreset { index });
                ui.close();
            }
        });
    }
}

/// A group's heading inside the visualizer list: its name, how many it holds, and a marker
/// that says whether it is folded. Returns whether it was clicked.
fn group_heading(ui: &mut egui::Ui, name: &str, count: usize, open: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(rect, theme::RADIUS, theme::RAISED);
    }
    let c = Pos2::new(rect.left() + 7.0, rect.center().y + 1.0);
    let points = if open {
        vec![c + Vec2::new(-3.5, -2.0), c + Vec2::new(3.5, -2.0), c + Vec2::new(0.0, 2.5)]
    } else {
        vec![c + Vec2::new(-2.0, -3.5), c + Vec2::new(2.5, 0.0), c + Vec2::new(-2.0, 3.5)]
    };
    painter.add(egui::Shape::convex_polygon(
        points,
        theme::FAINT,
        egui::Stroke::NONE,
    ));
    let text = Rect::from_min_max(
        Pos2::new(rect.left() + 16.0, rect.top()),
        Pos2::new(rect.right() - 4.0, rect.bottom()),
    );
    clipped_text(
        painter,
        text,
        Align2::LEFT_CENTER,
        name,
        theme::small(),
        if response.hovered() { theme::TEXT } else { theme::DIM },
    );
    clipped_text(
        painter,
        text,
        Align2::RIGHT_CENTER,
        &count.to_string(),
        theme::small(),
        theme::FAINT,
    );
    response
        .on_hover_text(if open {
            "click to fold this group away"
        } else {
            "click to show this group"
        })
        .clicked()
}

/// One draggable row: a swatch or thumbnail, a name, an optional second word.
fn row(
    ui: &mut egui::Ui,
    visualizer: &str,
    name: &str,
    detail: Option<&str>,
    texture: Option<egui::TextureId>,
    marked: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::Grab);
    let painter = ui.painter();
    if response.hovered() || response.dragged() {
        painter.rect_filled(rect, theme::RADIUS, theme::HOVER);
    }
    let swatch = Rect::from_min_size(
        Pos2::new(rect.left() + 2.0, rect.top() + 3.0),
        Vec2::new(32.0, ROW - 6.0),
    );
    painter.rect_filled(swatch, 2.0, theme::clip_color(visualizer));
    if let Some(texture) = texture {
        painter.image(
            texture,
            swatch,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
    let text = Rect::from_min_max(
        Pos2::new(swatch.right() + 8.0, rect.top()),
        Pos2::new(rect.right() - 4.0, rect.bottom()),
    );
    clipped_text(
        painter,
        text,
        Align2::LEFT_CENTER,
        name,
        theme::body(),
        if marked { theme::ACCENT } else { theme::TEXT },
    );
    if let Some(detail) = detail {
        clipped_text(
            painter,
            text,
            Align2::RIGHT_CENTER,
            detail,
            theme::small(),
            theme::FAINT,
        );
    }
    response
}

fn hint(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(
        egui::RichText::new(text).font(theme::small()).color(theme::FAINT),
    ));
}

/// New / open / save, the recent list and the Live-set import.
fn show_file(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    if state.autosave_available {
        let avail = ui.available_width();
        let (banner, _) = ui.allocate_exact_size(Vec2::new(avail, 46.0), Sense::hover());
        ui.painter().rect_filled(banner, theme::RADIUS, theme::AMBER_DIM);
        ui.painter().rect_stroke(
            banner,
            theme::RADIUS,
            egui::Stroke::new(1.0, theme::AMBER),
            StrokeKind::Inside,
        );
        ui.painter().text(
            Pos2::new(banner.left() + 8.0, banner.top() + 11.0),
            Align2::LEFT_CENTER,
            "Autosave snapshot found",
            theme::small(),
            theme::AMBER,
        );
        let rec_r = Rect::from_min_size(Pos2::new(banner.left() + 8.0, banner.bottom() - 22.0), Vec2::new(92.0, 18.0));
        let dis_r = Rect::from_min_size(Pos2::new(rec_r.right() + 6.0, banner.bottom() - 22.0), Vec2::new(66.0, 18.0));
        if widgets::flat_button(ui, rec_r, "autosave_recover", "Recover", true).clicked() {
            state.actions.push(UiAction::RecoverAutosave);
        }
        if widgets::flat_button(ui, dis_r, "autosave_dismiss", "Dismiss", false).clicked() {
            state.actions.push(UiAction::DismissAutosave);
        }
        ui.add_space(4.0);
    }

    let current = model.path().unwrap_or("not saved yet");
    hint(
        ui,
        &format!(
            "{current}{}",
            if model.modified() { "  (edited)" } else { "" }
        ),
    );
    ui.add(
        egui::TextEdit::singleline(&mut state.project_path)
            .hint_text("path to a show (.ron)")
            .desired_width(f32::INFINITY),
    );
    let path = state.project_path.trim().to_string();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP;
        if ui
            .button("Open…")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Browse for an ilanaVisual show project (.ron)")
            .clicked()
        {
            state.actions.push(UiAction::PickOpenProject);
        }
        if ui
            .button("Save As…")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Choose where to save this show project (.ron)")
            .clicked()
        {
            state.actions.push(UiAction::PickSaveProject);
        }
        if ui
            .button("New")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("an empty show: one layer, one scene")
            .clicked()
        {
            out.push(Command::NewProject);
        }
    });
    if !path.is_empty() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP;
            if ui
                .button("Load path")
                .on_hover_text("open the show at the typed path above")
                .clicked()
            {
                out.push(Command::OpenProject { path: path.clone() });
            }
            if ui
                .button("Save path")
                .on_hover_text("save the show directly to the typed path above")
                .clicked()
            {
                out.push(Command::SaveProject { path: path.clone() });
            }
        });
    }

    if !state.recent.is_empty() {
        ui.add_space(theme::GAP);
        hint(ui, "recent");
        let mut open = None;
        for path in &state.recent {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, theme::RADIUS, theme::HOVER);
            }
            clipped_text(
                ui.painter(),
                rect.shrink2(Vec2::new(4.0, 0.0)),
                Align2::LEFT_CENTER,
                name,
                theme::body(),
                theme::TEXT,
            );
            if response.on_hover_text(path.as_str()).clicked() {
                open = Some(path.clone());
            }
        }
        if let Some(path) = open {
            state.project_path = path.clone();
            out.push(Command::OpenProject { path });
        }
    }

    ui.add_space(theme::GAP * 2.0);
    hint(ui, "Ableton Live set (.als) — Live 9–12");
    ui.add(
        egui::TextEdit::singleline(&mut state.als_path)
            .hint_text("path to a Live set (.als)")
            .desired_width(f32::INFINITY),
    );
    let als = state.als_path.trim().to_string();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP;
        if ui
            .button("Browse .als…")
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Pick an Ableton Live Set (.als) to import markers, time sigs, BPM & audio clips")
            .clicked()
        {
            state.actions.push(UiAction::PickAlsFile);
        }
        if ui
            .add_enabled(!als.is_empty(), egui::Button::new("Import"))
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Import song markers, time signatures, BPM & audio clips from this .als path")
            .clicked()
        {
            state
                .actions
                .push(UiAction::ImportAlsFile(std::path::PathBuf::from(als)));
        }
    });

    ui.add_space(theme::GAP * 3.0);
    let drop_w = ui.available_width();
    let (drop_rect, _) = ui.allocate_exact_size(Vec2::new(drop_w, 46.0), Sense::hover());
    ui.painter().rect_filled(drop_rect, theme::RADIUS, theme::SLOT);
    ui.painter()
        .rect_stroke(drop_rect, theme::RADIUS, theme::line(), StrokeKind::Inside);
    ui.painter().text(
        Pos2::new(drop_rect.center().x, drop_rect.top() + 15.0),
        Align2::CENTER_CENTER,
        "Drag & drop files anywhere",
        theme::small(),
        theme::TEXT,
    );
    ui.painter().text(
        Pos2::new(drop_rect.center().x, drop_rect.top() + 31.0),
        Align2::CENTER_CENTER,
        ".mp3/.wav · .als/.asd · .mp4 · .wgsl",
        egui::FontId::proportional(10.0),
        theme::FAINT,
    );

    ui.add_space(theme::GAP * 2.0);
    if ui
        .button("Reset panel sizes")
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Restore Browser, Detail, and Output Monitor to default dimensions")
        .clicked()
    {
        state.saved_panels = None;
        state.preview_expanded = false;
        state.actions.push(UiAction::ResetPanelLayout);
        // Clear only resizable panel states, preserving scroll offsets and popup state.
        ui.ctx().memory_mut(|m| {
            m.data.remove_by_type::<egui::containers::panel::PanelState>();
        });
    }
}
