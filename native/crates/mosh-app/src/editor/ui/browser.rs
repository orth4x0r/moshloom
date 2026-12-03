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
use crate::editor::ui::{
    BrowserTab, DragPayload, EditorUi, PendingDestructive, UiAction, request_destructive,
    thumb_params,
};

pub const WIDTH: f32 = 212.0;
const ROW: f32 = 24.0;
/// Thumbnail slots of browser rows live far above any clip id.
const SLOT_BASE: u64 = 1 << 40;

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

    let tab_idx = match state.browser_tab {
        BrowserTab::Visuals => 0,
        BrowserTab::Fx => 1,
        BrowserTab::Songs => 2,
        BrowserTab::Presets => 3,
        BrowserTab::Show => 4,
    };

    if !matches!(state.browser_tab, BrowserTab::Songs | BrowserTab::Show) {
        let hint_text = match state.browser_tab {
            BrowserTab::Visuals => "filter visualizers & packs",
            BrowserTab::Fx => "filter FX devices",
            BrowserTab::Presets => "filter presets",
            BrowserTab::Songs | BrowserTab::Show => "",
        };
        let active_filter = if state.browser_tab == BrowserTab::Visuals {
            &mut state.filter
        } else {
            &mut state.browser_filters[tab_idx]
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            let clear_w = if active_filter.is_empty() { 0.0 } else { 24.0 };
            let edit_w = (ui.available_width() - clear_w).max(60.0);
            let search_resp = ui.add(
                egui::TextEdit::singleline(active_filter)
                    .id_salt(("browser_search", tab_idx))
                    .hint_text(hint_text)
                    .desired_width(edit_w),
            );
            if state.focus_search {
                search_resp.request_focus();
                state.focus_search = false;
            }
            if !active_filter.is_empty()
                && ui
                    .add_sized(Vec2::new(22.0, 24.0), egui::Button::new("×"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Clear search filter")
                    .clicked()
            {
                active_filter.clear();
            }
        });
        if state.browser_tab == BrowserTab::Visuals {
            state.browser_filters[0].clone_from(&state.filter);
        }
    }
    ui.spacing_mut().item_spacing.y = 2.0;
    let filter = if state.browser_tab == BrowserTab::Visuals {
        state.filter.trim().to_lowercase()
    } else {
        state.browser_filters[tab_idx].trim().to_lowercase()
    };

    egui::ScrollArea::vertical()
        .id_salt("browser_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| match state.browser_tab {
            BrowserTab::Visuals => draw_visuals(ui, state, model, &filter, out),
            BrowserTab::Fx => draw_fx(ui, state, model, &filter, out),
            BrowserTab::Songs => draw_songs(ui, state, model, out),
            BrowserTab::Presets => draw_presets(ui, state, model, &filter, out),
            BrowserTab::Show => show_file(ui, state, model, out),
        });
}

fn empty_filter_state(ui: &mut egui::Ui, filter: &mut String) {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 0.0, theme::HOVER);
    }
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        "No matches — Clear",
        theme::small(),
        if resp.hovered() {
            theme::ACCENT
        } else {
            theme::DIM
        },
    );
    if resp.clicked() {
        filter.clear();
    }
}

fn add_visualizer_clip(
    state: &mut EditorUi,
    model: &EditorModel,
    vis_id: String,
    out: &mut Vec<Command>,
) {
    let grid = &model.project().session;
    let layers = grid.layers.len();
    let scenes = grid.scenes.len();
    let is_empty = |l: usize, s: usize| {
        grid.scenes
            .get(s)
            .and_then(|row| row.cells.get(l))
            .copied()
            .flatten()
            .is_none()
    };
    if let Some((l, s)) = state.selected_empty_cell.take()
        && l < layers
        && s < scenes
        && is_empty(l, s)
    {
        out.push(Command::SetCell {
            layer: l,
            scene: s,
            source: ClipSource::Visualizer(vis_id),
        });
        return;
    }
    if layers > 0 && scenes > 0 {
        let active_l = state.selected_layer.min(layers - 1);
        let active_s = model.selected_scene().unwrap_or(0).min(scenes - 1);
        let found = is_empty(active_l, active_s)
            .then_some((active_l, active_s))
            .or_else(|| (0..layers).find(|&l| is_empty(l, active_s)).map(|l| (l, active_s)))
            .or_else(|| (0..scenes).find(|&s| is_empty(active_l, s)).map(|s| (active_l, s)))
            .or_else(|| {
                (0..scenes).find_map(|s| (0..layers).find(|&l| is_empty(l, s)).map(|l| (l, s)))
            });
        if let Some((l, s)) = found {
            out.push(Command::SetCell {
                layer: l,
                scene: s,
                source: ClipSource::Visualizer(vis_id),
            });
            return;
        }
    }
    if layers == 0 {
        out.push(Command::AddLayer);
    }
    let target_layer = if layers == 0 {
        0
    } else {
        state.selected_layer.min(layers - 1)
    };
    out.push(Command::AddScene);
    out.push(Command::SetCell {
        layer: target_layer,
        scene: scenes,
        source: ClipSource::Visualizer(vis_id),
    });
}

fn draw_visuals(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    filter: &str,
    out: &mut Vec<Command>,
) {
    let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(filter);
    let mut matched = 0usize;

    if !state.custom_shaders.is_empty() {
        let matching_custom: Vec<String> = state
            .custom_shaders
            .iter()
            .filter(|name| matches(name) || matches("custom"))
            .cloned()
            .collect();
        if !matching_custom.is_empty() {
            matched += matching_custom.len();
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
                    let (response, plus_clicked) =
                        row_with_add(ui, &vis_id, name, Some("WGSL"), None, used);
                    if response.drag_started() {
                        response.dnd_set_drag_payload(DragPayload::Source(
                            ClipSource::Visualizer(vis_id.clone()),
                            name.clone(),
                        ));
                    }
                    if plus_clicked {
                        add_visualizer_clip(state, model, vis_id.clone(), out);
                    } else if response.double_clicked() {
                        if let Some(clip) = model.selected() {
                            out.push(Command::SetVisualizer {
                                clip,
                                visualizer: vis_id,
                            });
                        } else {
                            add_visualizer_clip(state, model, vis_id, out);
                        }
                    }
                    response.on_hover_text(
                        "Custom WGSL shader (hot-reloads automatically on save)\nClick + to add clip · Double-click to apply to selected · Drag to slot or lane",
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
        matched += 1;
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
        let (response, plus_clicked) = row_with_add(ui, entry.id, entry.name, None, texture, used);
        if response.drag_started() {
            response.dnd_set_drag_payload(DragPayload::Source(
                ClipSource::Visualizer(entry.id.to_string()),
                entry.name.to_string(),
            ));
        }
        if plus_clicked {
            add_visualizer_clip(state, model, entry.id.to_string(), out);
        } else if response.double_clicked() {
            if let Some(clip) = model.selected() {
                out.push(Command::SetVisualizer {
                    clip,
                    visualizer: entry.id.to_string(),
                });
            } else {
                add_visualizer_clip(state, model, entry.id.to_string(), out);
            }
        }
        response.on_hover_text(
            "Click + to add clip to Live Deck · Double-click to swap selected clip's visual\nDrag to any slot or timeline lane to place manually",
        );
    }

    if !filter.is_empty() && matched == 0 {
        empty_filter_state(ui, &mut state.filter);
        if state.filter.is_empty() {
            state.browser_filters[0].clear();
        }
    }
}

fn draw_fx(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    filter: &str,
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
    let matches = |text: &str| filter.is_empty() || text.to_lowercase().contains(filter);
    let mut matched = 0usize;
    for &kind in widgets::ALL_EFFECTS {
        let name = widgets::fx_name(kind);
        let desc = widgets::fx_description(kind);
        let short = widgets::fx_short_label(kind);
        if !matches(name) && !matches(desc) && !matches(short) {
            continue;
        }
        matched += 1;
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
    if !filter.is_empty() && matched == 0 {
        empty_filter_state(ui, &mut state.browser_filters[1]);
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
        "+ Add Song (.mp3 / .wav…)",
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
            "Import an Ableton Live 9–12 set (.als) or sample analysis (.asd):\n- .als imports song markers, time signatures, BPM, scenes & audio clips\n- .asd loads companion audio & locks exact Ableton warp-marker beat grid",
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

        let (card, _) = ui.allocate_exact_size(Vec2::new(avail, 144.0), Sense::hover());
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
        // Eject button top-right.
        let eject_w = 42.0;
        let eject_rect = Rect::from_min_size(
            Pos2::new(inner.right() - eject_w, inner.top() - 1.0),
            Vec2::new(eject_w, 18.0),
        );
        let warp_inline = inner.width() >= 165.0;
        let badge_w = 54.0;
        let status_right = if state.song.asd_bpm.is_some() && warp_inline {
            eject_rect.left() - badge_w - 8.0
        } else {
            eject_rect.left() - 4.0
        };
        let status_lbl = if playing { "PLAYING" } else { "PAUSED" };
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                inner.min,
                Pos2::new(status_right.max(inner.left() + 10.0), inner.top() + 16.0),
            ),
            Align2::LEFT_TOP,
            status_lbl,
            theme::small(),
            if playing { theme::ACCENT } else { theme::AMBER },
        );
        let draw_warp = |ui: &mut egui::Ui, badge_rect: Rect, asd_bpm: f32| {
            ui.painter()
                .rect_filled(badge_rect, 3.0, theme::ACCENT_DIM);
            clipped_text(
                ui.painter(),
                badge_rect,
                Align2::CENTER_CENTER,
                &format!("Warp {asd_bpm:.0}"),
                theme::small(),
                theme::ACCENT,
            );
            ui.interact(
                badge_rect,
                ui.scope_id().with("song_asd_badge"),
                Sense::hover(),
            )
            .on_hover_text(format!(
                "Ableton warp grid active: {asd_bpm:.1} BPM ({} warp markers)",
                state.song.asd_markers
            ));
        };
        if let Some(asd_bpm) = state.song.asd_bpm
            && warp_inline
        {
            let badge_rect = Rect::from_min_size(
                Pos2::new(eject_rect.left() - badge_w - 4.0, inner.top() - 1.0),
                Vec2::new(badge_w, 18.0),
            );
            draw_warp(ui, badge_rect, asd_bpm);
        }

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
            theme::small(),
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
            Pos2::new(inner.left(), inner.top() + 18.0),
            Pos2::new(inner.right(), inner.top() + 36.0),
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
            Pos2::new(inner.left(), inner.top() + 38.0),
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
        let time_y = inner.top() + 65.0;
        ui.painter().text(
            Pos2::new(inner.left(), time_y),
            Align2::LEFT_TOP,
            format_mm_ss(pos),
            theme::small(),
            theme::DIM,
        );
        if let Some(asd_bpm) = state.song.asd_bpm
            && !warp_inline
        {
            let badge_rect = Rect::from_center_size(
                Pos2::new(inner.center().x, time_y + 7.5),
                Vec2::new(52.0, 15.0),
            );
            draw_warp(ui, badge_rect, asd_bpm);
        }
        ui.painter().text(
            Pos2::new(inner.right(), time_y),
            Align2::RIGHT_TOP,
            format_mm_ss(dur),
            theme::small(),
            theme::FAINT,
        );

        // Speaker volume bar (attenuates speakers only; visuals stay full-scale).
        let vol_rect = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 83.0),
            Vec2::new(inner.width(), 19.0),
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
            Pos2::new(vol_rect.left() + 6.0, vol_rect.center().y),
            Align2::LEFT_CENTER,
            "Volume",
            theme::small(),
            theme::DIM,
        );
        ui.painter().text(
            Pos2::new(vol_rect.right() - 6.0, vol_rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{}%", (vol * 100.0).round() as u32),
            theme::small(),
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

        let btn_y = inner.bottom() - 24.0;
        let play_w = (inner.width() - 4.0) * 0.56;
        let next_w = (inner.width() - 4.0) - play_w;
        let play_rect = Rect::from_min_size(Pos2::new(inner.left(), btn_y), Vec2::new(play_w, 24.0));
        let next_rect = Rect::from_min_size(
            Pos2::new(play_rect.right() + 4.0, btn_y),
            Vec2::new(next_w, 24.0),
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
            Pos2::new(empty_card.center().x, empty_card.top() + 34.0),
            Align2::CENTER_CENTER,
            "Click '+ Add Song' or drop audio files",
            theme::small(),
            theme::FAINT,
        );
    }

    // Up-Next Queue list.
    ui.add_space(8.0);
    let q_len = state.song.queue.len();
    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 20.0), Sense::hover());
    ui.painter().text(
        Pos2::new(hdr_rect.left(), hdr_rect.center().y),
        Align2::LEFT_CENTER,
        format!("UP NEXT QUEUE ({q_len})"),
        theme::small(),
        theme::DIM,
    );
    if q_len > 0 {
        let clr_rect = Rect::from_min_size(
            Pos2::new(hdr_rect.right() - 42.0, hdr_rect.top() + 1.0),
            Vec2::new(42.0, 18.0),
        );
        let clr_resp = ui
            .interact(clr_rect, ui.scope_id().with("song_clear_q"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Clear all queued songs");
        ui.painter().text(
            clr_rect.center(),
            Align2::CENTER_CENTER,
            "Clear",
            theme::small(),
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
        let (card, _) = ui.allocate_exact_size(Vec2::new(avail, 86.0), Sense::hover());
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
            theme::small(),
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
                theme::small(),
                theme::FAINT,
            );
        }
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(inner.left(), inner.top() + 16.0),
                Pos2::new(inner.right(), inner.top() + 34.0),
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
                Pos2::new(inner.left(), inner.top() + 34.0),
                Pos2::new(inner.right(), inner.top() + 50.0),
            ),
            Align2::LEFT_CENTER,
            &format!("{bpm_str}{} markers · {} sigs", als.markers, als.sigs),
            theme::small(),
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
            let (ahdr, _) = ui.allocate_exact_size(Vec2::new(avail, 20.0), Sense::hover());
            ui.painter().text(
                Pos2::new(ahdr.left(), ahdr.center().y),
                Align2::LEFT_CENTER,
                format!("AUDIO IN SET ({})", als.audio_files.len()),
                theme::small(),
                theme::DIM,
            );
            let qa_rect = Rect::from_min_size(
                Pos2::new(ahdr.right() - 68.0, ahdr.top()),
                Vec2::new(68.0, 20.0),
            );
            let qa_resp = ui
                .interact(qa_rect, ui.scope_id().with("als_queue_all"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("Add all discovered audio clips from this .als set to the Song Queue");
            ui.painter().text(
                qa_rect.center(),
                Align2::CENTER_CENTER,
                "Queue All",
                theme::small(),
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

    // Audio Input Guide card (wrapping text so nothing clips down to 160px).
    ui.add_space(10.0);
    let src = model.status().source.0;
    let is_line_in = state.settings.audio_mode == crate::settings::AudioCaptureMode::LineIn;
    let (src_dot, src_name) = match src {
        SourceKind::Song => (theme::ACCENT, "Active: Built-in Song Player"),
        SourceKind::Plugin => (theme::ACCENT, "Active: Ableton Live Tap"),
        SourceKind::Loopback if is_line_in => (theme::ACCENT, "Active: Line-In / Microphone"),
        SourceKind::Loopback => (theme::WARN, "Active: Windows System Audio"),
        SourceKind::Silent => (theme::FAINT, "Active: Silent (no audio yet)"),
    };
    egui::Frame::new()
        .fill(theme::SLOT)
        .stroke(theme::line())
        .corner_radius(theme::RADIUS)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width((avail - 16.0).max(80.0));
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 14.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 4.0, src_dot);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(src_name)
                            .font(theme::small())
                            .color(theme::TEXT),
                    )
                    .wrap(),
                );
            });
            for line in [
                "1. Song: + Add Song or drop audio",
                "2. PC Audio: Spotify/YouTube auto-sync",
                "3. Live: drop ilanaVisual Tap on Master",
            ] {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(line)
                            .font(theme::small())
                            .color(theme::DIM),
                    )
                    .wrap(),
                );
            }
        });
}

fn draw_presets(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    filter: &str,
    out: &mut Vec<Command>,
) {
    if model.selected_clip().is_some() {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let save_w = 46.0;
            let edit_w = (ui.available_width() - save_w - 4.0).max(56.0);
            let resp = ui.add(
                egui::TextEdit::singleline(&mut state.preset_name)
                    .id_salt("browser_preset_name")
                    .hint_text("new preset name")
                    .desired_width(edit_w),
            );
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let save_clicked = ui
                .add_sized(Vec2::new(save_w, 22.0), egui::Button::new("Save"))
                .on_hover_text("Save the selected clip's look as a preset (Enter)")
                .clicked();
            if enter || save_clicked {
                out.push(Command::SavePreset {
                    name: state.preset_name.clone(),
                });
                state.preset_name.clear();
            }
        });
        ui.add_space(4.0);
    }

    let presets = &model.project().presets;
    if presets.is_empty() {
        hint(ui, "Save a clip's look as a preset above or in the bottom inspector.");
    }
    let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(filter);
    let mut matched = 0usize;
    for (index, preset) in presets.iter().enumerate() {
        if !matches(&preset.name) {
            continue;
        }
        matched += 1;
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
    if !presets.is_empty() && !filter.is_empty() && matched == 0 {
        empty_filter_state(ui, &mut state.browser_filters[3]);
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

/// Draggable visualizer row with a 1-click `+` button on the right so users don't have to guess
/// drag-and-drop or double-click to assign a visual to the selected clip.
fn row_with_add(
    ui: &mut egui::Ui,
    visualizer: &str,
    name: &str,
    detail: Option<&str>,
    texture: Option<egui::TextureId>,
    marked: bool,
) -> (egui::Response, bool) {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click_and_drag());
    let add_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 22.0, rect.top() + 2.0),
        Vec2::new(20.0, ROW - 4.0),
    );
    let add_resp = ui
        .interact(add_rect, ui.scope_id().with(("vis_add", visualizer)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Add clip to next empty slot in Live Deck");
    let response = response.on_hover_cursor(egui::CursorIcon::Grab);
    let painter = ui.painter();
    if response.hovered() || response.dragged() || add_resp.hovered() {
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
        Pos2::new(add_rect.left() - 4.0, rect.bottom()),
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
    painter.rect_filled(
        add_rect,
        3.0,
        if add_resp.hovered() {
            theme::ACCENT
        } else {
            theme::RAISED
        },
    );
    painter.text(
        add_rect.center(),
        Align2::CENTER_CENTER,
        "+",
        theme::strong(),
        if add_resp.hovered() {
            theme::ON_ACCENT
        } else {
            theme::DIM
        },
    );
    (response, add_resp.clicked())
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
    ui.add(
        egui::Label::new(
            egui::RichText::new(text).font(theme::small()).color(theme::FAINT),
        )
        .wrap(),
    );
}

fn show_action_btn(
    ui: &mut egui::Ui,
    rect: Rect,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    tip: &str,
) -> bool {
    let resp = ui
        .interact(rect, ui.scope_id().with(id), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    ui.painter().rect_filled(
        rect,
        theme::RADIUS,
        if resp.hovered() {
            theme::HOVER
        } else {
            theme::RAISED
        },
    );
    clipped_text(
        ui.painter(),
        rect.shrink2(Vec2::new(4.0, 0.0)),
        Align2::CENTER_CENTER,
        label,
        theme::small(),
        theme::TEXT,
    );
    resp.clicked()
}

/// New / open / save, the recent list and the Live-set import.
fn show_file(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    let avail = ui.available_width();
    if state.autosave_available {
        let (banner, _) = ui.allocate_exact_size(Vec2::new(avail, 46.0), Sense::hover());
        ui.painter().rect_filled(banner, theme::RADIUS, theme::AMBER_DIM);
        ui.painter().rect_stroke(
            banner,
            theme::RADIUS,
            egui::Stroke::new(1.0, theme::AMBER),
            StrokeKind::Inside,
        );
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(banner.left() + 8.0, banner.top() + 3.0),
                Pos2::new(banner.right() - 8.0, banner.top() + 19.0),
            ),
            Align2::LEFT_CENTER,
            "Autosave snapshot found",
            theme::small(),
            theme::AMBER,
        );
        let half_b = ((avail - 16.0 - 6.0) * 0.5).max(40.0);
        let rec_r = Rect::from_min_size(
            Pos2::new(banner.left() + 8.0, banner.bottom() - 22.0),
            Vec2::new(half_b, 18.0),
        );
        let dis_r = Rect::from_min_size(
            Pos2::new(rec_r.right() + 6.0, banner.bottom() - 22.0),
            Vec2::new(half_b, 18.0),
        );
        if widgets::flat_button(ui, rec_r, "autosave_recover", "Recover", true).clicked() {
            state.actions.push(UiAction::RecoverAutosave);
        }
        if widgets::flat_button(ui, dis_r, "autosave_dismiss", "Dismiss", false).clicked() {
            state.actions.push(UiAction::DismissAutosave);
        }
        ui.add_space(4.0);
    }

    let current = model.path().unwrap_or("Untitled show (not saved yet)");
    hint(
        ui,
        &format!(
            "{current}{}",
            if model.modified() { "  (unsaved changes)" } else { "" }
        ),
    );
    ui.add_space(4.0);
    let gap = 4.0;
    let half = ((avail - gap) * 0.5).max(56.0);
    let (row1, _) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::hover());
    if show_action_btn(
        ui,
        Rect::from_min_size(row1.min, Vec2::new(half, 24.0)),
        "show_open",
        "Open Show…",
        "Open an ilanaVisual show project (.ron) (Ctrl+O)",
    ) {
        request_destructive(state, model, PendingDestructive::OpenShow, out);
    }
    if show_action_btn(
        ui,
        Rect::from_min_size(Pos2::new(row1.left() + half + gap, row1.top()), Vec2::new(half, 24.0)),
        "show_save_as",
        "Save As…",
        "Save this show project (.ron) (Ctrl+Shift+S)",
    ) {
        state.actions.push(UiAction::PickSaveProject);
    }
    ui.add_space(2.0);
    let (row2, _) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::hover());
    if show_action_btn(
        ui,
        row2,
        "show_new",
        "New Show",
        "Start a fresh empty show (Ctrl+N)",
    ) {
        request_destructive(state, model, PendingDestructive::NewShow, out);
    }
    ui.add_space(2.0);
    let (row3, _) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::hover());
    if show_action_btn(
        ui,
        row3,
        "show_import_als",
        "Import Ableton (.als)…",
        "Import song markers, time signatures, BPM & audio clips from Ableton Live 9–12",
    ) {
        state.actions.push(UiAction::PickAlsFile);
    }

    if !state.recent.is_empty() {
        ui.add_space(theme::GAP * 2.0);
        hint(ui, "Recent Shows");
        let mut open = None;
        for path in &state.recent {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.0), Sense::click());
            if response.hovered() {
                ui.painter().rect_filled(rect, theme::RADIUS, theme::HOVER);
            }
            clipped_text(
                ui.painter(),
                rect.shrink2(Vec2::new(6.0, 0.0)),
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
            request_destructive(state, model, PendingDestructive::OpenRecent(path), out);
        }
    }

    ui.add_space(theme::GAP * 3.0);
    let drop_w = ui.available_width();
    let (drop_rect, _) = ui.allocate_exact_size(Vec2::new(drop_w, 50.0), Sense::hover());
    ui.painter().rect_filled(drop_rect, theme::RADIUS, theme::SLOT);
    ui.painter()
        .rect_stroke(drop_rect, theme::RADIUS, theme::line(), StrokeKind::Inside);
    clipped_text(
        ui.painter(),
        Rect::from_min_max(
            Pos2::new(drop_rect.left() + 6.0, drop_rect.top() + 6.0),
            Pos2::new(drop_rect.right() - 6.0, drop_rect.top() + 26.0),
        ),
        Align2::CENTER_CENTER,
        "Drag & drop files anywhere",
        theme::small(),
        theme::TEXT,
    );
    clipped_text(
        ui.painter(),
        Rect::from_min_max(
            Pos2::new(drop_rect.left() + 6.0, drop_rect.top() + 24.0),
            Pos2::new(drop_rect.right() - 6.0, drop_rect.bottom() - 6.0),
        ),
        Align2::CENTER_CENTER,
        "Songs · Ableton · Video · Shaders",
        theme::small(),
        theme::DIM,
    );

    ui.add_space(theme::GAP * 2.0);
    let (reset_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::hover());
    if show_action_btn(
        ui,
        reset_rect,
        "show_reset_panels",
        "Reset panel sizes",
        "Restore Browser, Detail, and Output Monitor to default dimensions",
    ) {
        state.saved_panels = None;
        state.preview_expanded = false;
        state.actions.push(UiAction::ResetPanelLayout);
        // Clear only resizable panel states, preserving scroll offsets and popup state.
        ui.ctx().memory_mut(|m| {
            m.data.remove_by_type::<egui::containers::panel::PanelState>();
        });
    }
}
