//! The library on the left: everything a show is built from, and the show's file.
//!
//! A rail of icons ([`draw_rail`]) is always there; the one that is lit has its drawer open beside
//! it, and pressing it again closes the drawer (`B` does the same), which gives the grid its room.
//!
//! * **Visualizers**, grouped as `mosh_visuals::catalog` groups them (the web scenes, the layer
//!   visualizers, the style packs), so a scene another worker adds appears here with no change.
//!   Each group is a heading with its count that folds on a click: with eight groups and some
//!   forty scenes the list is three screens long, and a pack that is not in tonight's show can
//!   be put away. A filter opens every group that has a match.
//!   Every visual is a tile with its own picture. Drag one onto a session slot or an arrangement lane to make a clip; double-click to use it
//!   for the selected clip.
//! * **Songs**: built-in Song Player, Up-Next queue, and Ableton `.asd` warp-grid sync.
//! * **Presets**: saved looks. Drag one to make a clip of it; double-click to put it on the
//!   selected clip.
//! * **Show**: the project file (new, open, save, the recent list) and panel layout.

use egui::{Align2, Pos2, Rect, Sense, StrokeKind, Vec2};
use mosh_core::EffectKind;

use crate::core::SourceKind;
use crate::editor::model::{ClipSource, Command, EditorModel, catalog, new_clip};
use crate::editor::theme;
use crate::editor::ui::widgets::{self, clipped_text};
use crate::editor::ui::{
    BrowserTab, DragPayload, EditorUi, PendingDestructive, UiAction, request_destructive,
    thumb_params,
};

pub const WIDTH: f32 = 212.0;
const ROW: f32 = 24.0;
/// One icon of the rail, with its word.
const RAIL_ITEM: f32 = 50.0;
/// The gap between two tiles.
const TILE_GAP: f32 = 6.0;
/// A tile is never narrower than this: a wider drawer gets more of them in a row.
const TILE_MIN: f32 = 90.0;
/// Thumbnail slots of browser rows live far above any clip id.
const SLOT_BASE: u64 = 1 << 40;

/// The rail's entries: the tab, its word, its icon, what it holds.
type RailEntry = (BrowserTab, &'static str, fn(&egui::Painter, Rect, egui::Color32), &'static str);

const RAIL: [RailEntry; 5] = [
    (
        BrowserTab::Visuals,
        "Visuals",
        widgets::visuals_icon,
        "Visuals and shader packs: drag one to a slot or a lane",
    ),
    (
        BrowserTab::Fx,
        "FX",
        widgets::effects_icon,
        "Effects: click to add to the selected clip, or drag to a slot",
    ),
    (
        BrowserTab::Songs,
        "Songs",
        widgets::songs_icon,
        "Song player, Up-Next queue, and Ableton .asd warp grids",
    ),
    (
        BrowserTab::Presets,
        "Presets",
        widgets::presets_icon,
        "Looks you saved from a clip",
    ),
    (
        BrowserTab::Show,
        "Show",
        widgets::show_icon,
        "The show's file, recent shows, and panel layout",
    ),
];

/// The rail down the window's left edge: the library's drawers, and Setup at the bottom.
pub fn draw_rail(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
    out: &mut Vec<Command>,
) {
    let rect = ui.max_rect();
    let open = model.panels().browser && !state.perform_mode;
    let item = |ui: &mut egui::Ui,
                top: f32,
                label: &str,
                paint: fn(&egui::Painter, Rect, egui::Color32),
                on: bool,
                tip: String| {
        let area = Rect::from_min_size(
            Pos2::new(rect.left() + 3.0, top),
            Vec2::new(rect.width() - 6.0, RAIL_ITEM - 4.0),
        );
        let response = ui
            .interact(area, ui.scope_id().with(("rail", label)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tip);
        let painter = ui.painter();
        let fill = if on {
            theme::SELECTED
        } else {
            widgets::button_fill(&response, egui::Color32::TRANSPARENT)
        };
        painter.rect_filled(area, 6.0, fill);
        let ink = if on || response.hovered() { theme::TEXT } else { theme::FAINT };
        paint(
            painter,
            Rect::from_min_size(area.min, Vec2::new(area.width(), 28.0)),
            ink,
        );
        painter.text(
            Pos2::new(area.center().x, area.bottom() - 9.0),
            Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(10.5),
            ink,
        );
        response.clicked()
    };
    for (index, (tab, label, icon, tip)) in RAIL.into_iter().enumerate() {
        let on = open && state.browser_tab == tab;
        let top = rect.top() + 6.0 + RAIL_ITEM * index as f32;
        let tip = if on { format!("{tip}\nClick to close (B)") } else { tip.to_string() };
        if item(ui, top, label, icon, on, tip) {
            state.browser_tab = tab;
            state.perform_mode = false;
            if on || !model.panels().browser {
                out.push(Command::SetBrowser(!on));
            }
        }
    }
    let bottom = (rect.bottom() - RAIL_ITEM - 2.0).max(rect.top() + 6.0 + RAIL_ITEM * 5.0);
    let tip = "Audio, MIDI, recording, GPU and Ableton Tap (Ctrl+,)".to_string();
    if item(ui, bottom, "Setup", widgets::setup_icon, state.settings_open, tip) {
        state.settings_open = true;
        state.actions.push(UiAction::RefreshDevices);
    }
}

pub fn draw(ui: &mut egui::Ui, state: &mut EditorUi, model: &EditorModel, out: &mut Vec<Command>) {
    ui.spacing_mut().item_spacing.y = 4.0;
    let tab_idx = match state.browser_tab {
        BrowserTab::Visuals => 0,
        BrowserTab::Fx => 1,
        BrowserTab::Songs => 2,
        BrowserTab::Presets => 3,
        BrowserTab::Show => 4,
    };

    if !matches!(state.browser_tab, BrowserTab::Songs | BrowserTab::Show) {
        let hint_text = match state.browser_tab {
            BrowserTab::Visuals => "search visuals",
            BrowserTab::Fx => "search effects",
            BrowserTab::Presets => "search presets",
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
            if !active_filter.is_empty() {
                let (clear, _) = ui.allocate_exact_size(Vec2::new(21.0, 24.0), Sense::hover());
                if widgets::ghost_icon(
                    ui,
                    clear,
                    "clear_filter",
                    theme::DIM,
                    false,
                    widgets::close_icon,
                )
                .on_hover_text("Clear search filter")
                .clicked()
                {
                    active_filter.clear();
                }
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
            BrowserTab::Songs => draw_songs(ui, state, model),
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
                let mut tiles = Tiles::new(ui);
                for name in &matching_custom {
                    let vis_id = format!("custom:{name}");
                    let used = model
                        .selected_clip()
                        .is_some_and(|clip| clip.visualizer == vis_id);
                    let (response, plus_clicked) =
                        tiles.tile(ui, &vis_id, name, None, used);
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
    let mut tiles = Tiles::new(ui);
    for (index, entry) in catalog().iter().enumerate() {
        if !matches(entry.name) && !matches(entry.group) {
            continue;
        }
        matched += 1;
        if entry.group != group {
            group = entry.group;
            tiles = Tiles::new(ui);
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
        let (response, plus_clicked) = tiles.tile(ui, entry.id, entry.name, texture, used);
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
        hint(ui, "Click to switch on the selected clip, or drag onto any slot.");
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
        if active || response.hovered() {
            let fill = if response.hovered() { theme::HOVER } else { theme::RAISED };
            painter.rect_filled(rect, theme::RADIUS, fill);
        }
        let accent = if kind == EffectKind::Mosh { theme::AMBER } else { theme::PURPLE };
        painter.circle_filled(
            Pos2::new(rect.left() + 9.0, rect.top() + 11.0),
            3.0,
            if active { accent } else { theme::SELECTED },
        );
        let text_area = Rect::from_min_max(
            Pos2::new(rect.left() + 19.0, rect.top() + 3.0),
            Pos2::new(rect.right() - 24.0, rect.bottom() - 3.0),
        );
        clipped_text(
            painter,
            text_area,
            Align2::LEFT_TOP,
            name,
            theme::body(),
            if active { theme::TEXT } else { theme::DIM },
        );
        clipped_text(
            painter,
            text_area,
            Align2::LEFT_BOTTOM,
            desc,
            theme::tiny(),
            theme::FAINT,
        );
        let mark = Rect::from_center_size(
            Pos2::new(rect.right() - 12.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let ink = if response.hovered() { theme::TEXT } else { theme::FAINT };
        if active {
            widgets::close_icon(painter, mark, ink);
        } else {
            widgets::plus_icon(painter, mark, ink);
        }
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

/// Built-in `.mp3` / `.wav` / `.flac` Song Player, Up-Next Queue, and Ableton `.asd` warp-grid sync.
fn draw_songs(
    ui: &mut egui::Ui,
    state: &mut EditorUi,
    model: &EditorModel,
) {
    let avail = ui.available_width();
    ui.add_space(2.0);

    // Where songs and warp grids come from: two equal buttons.
    let (row, _) = ui.allocate_exact_size(Vec2::new(avail, 24.0), Sense::hover());
    let half = (avail - 4.0) * 0.5;
    if widgets::flat_button(
        ui,
        Rect::from_min_size(row.min, Vec2::new(half, 24.0)),
        "song_add",
        "+ Add songs",
        false,
    )
    .on_hover_text(
        "Pick songs (.mp3, .wav, .flac, .ogg, .m4a), or drop them anywhere.\nSibling Ableton .asd files auto-lock exact warp markers & BPM.",
    )
    .clicked()
    {
        state.actions.push(UiAction::PickSongFiles);
    }
    if widgets::flat_button(
        ui,
        Rect::from_min_size(Pos2::new(row.right() - half, row.top()), Vec2::new(half, 24.0)),
        "song_load_asd",
        "+ .asd warp",
        false,
    )
    .on_hover_text(
        "Load an Ableton .asd warp-grid file:\n- Auto-loads its companion audio file when present\n- Attaches live onto the playing song without interrupting playback",
    )
    .clicked()
    {
        state.actions.push(UiAction::PickAsdFile);
    }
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

        let (card, _) = ui.allocate_exact_size(Vec2::new(avail, 172.0), Sense::hover());
        ui.painter().rect_filled(card, theme::RADIUS, theme::RAISED);
        let inner = card.shrink2(Vec2::new(10.0, 8.0));
        // Eject button top-right.
        let eject_w = 42.0;
        let eject_rect = Rect::from_min_size(
            Pos2::new(inner.right() - eject_w, inner.top() - 1.0),
            Vec2::new(eject_w, 18.0),
        );
        let status_right = eject_rect.left() - 4.0;
        let status_lbl = if playing { "Playing" } else { "Paused" };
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

        let eject_resp = widgets::ghost_button(ui, eject_rect, "song_eject", "Eject", theme::FAINT, true)
            .on_hover_text("Eject song and return audio input to Tap bridge / System Loopback");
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

        // Dedicated clickable Ableton `.asd` warp-grid strip.
        let warp_rect = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 38.0),
            Vec2::new(inner.width(), 20.0),
        );
        let warp_resp = ui
            .interact(warp_rect, ui.scope_id().with("song_asd_strip"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let warp_resp = if let Some(asd_bpm) = state.song.asd_bpm {
            let markers = state.song.asd_markers;
            let fill = if warp_resp.hovered() {
                theme::alpha(theme::ACCENT, 0.28)
            } else {
                theme::ACCENT_DIM
            };
            ui.painter().rect_filled(warp_rect, theme::RADIUS, fill);
            ui.painter().rect_stroke(
                warp_rect,
                theme::RADIUS,
                egui::Stroke::new(1.0, theme::alpha(theme::ACCENT, 0.45)),
                egui::StrokeKind::Inside,
            );
            let label = if inner.width() >= 175.0 {
                if markers > 0 {
                    format!("ASD Warp · {asd_bpm:.1} BPM · {markers} mk")
                } else {
                    format!("ASD Warp · {asd_bpm:.1} BPM")
                }
            } else {
                format!("ASD · {asd_bpm:.0} BPM")
            };
            clipped_text(
                ui.painter(),
                warp_rect.shrink2(Vec2::new(6.0, 0.0)),
                Align2::LEFT_CENTER,
                &label,
                theme::small(),
                theme::ACCENT,
            );
            warp_resp.on_hover_text(format!(
                "Ableton .asd warp grid locked: {asd_bpm:.1} BPM ({markers} warp markers).\nVisuals follow Ableton's exact beat grid & tempo changes.\nClick to load a different .asd file."
            ))
        } else {
            let fill = if warp_resp.hovered() { theme::HOVER } else { theme::SLOT };
            ui.painter().rect_filled(warp_rect, theme::RADIUS, fill);
            let action_w = 38.0;
            let left_rect = Rect::from_min_max(
                Pos2::new(warp_rect.left() + 6.0, warp_rect.top()),
                Pos2::new(
                    (warp_rect.right() - action_w - 4.0).max(warp_rect.left() + 12.0),
                    warp_rect.bottom(),
                ),
            );
            let right_rect = Rect::from_min_max(
                Pos2::new((warp_rect.right() - action_w).max(warp_rect.left()), warp_rect.top()),
                Pos2::new(warp_rect.right() - 6.0, warp_rect.bottom()),
            );
            clipped_text(
                ui.painter(),
                left_rect,
                Align2::LEFT_CENTER,
                if state.song.asd_markers > 0 {
                    "ASD markers active"
                } else {
                    "No .asd warp"
                },
                theme::tiny(),
                theme::FAINT,
            );
            clipped_text(
                ui.painter(),
                right_rect,
                Align2::RIGHT_CENTER,
                "+ .asd",
                theme::small(),
                if warp_resp.hovered() { theme::ACCENT } else { theme::DIM },
            );
            warp_resp.on_hover_text(
                "Attach an Ableton .asd warp file to lock exact beat & tempo changes.\nTip: placing Song.wav.asd beside Song.wav loads it automatically.",
            )
        };
        if warp_resp.clicked() {
            state.actions.push(UiAction::PickAsdFile);
        }

        // Interactive waveform + scrub bar.
        let scrub_hit = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 62.0),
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
        let time_y = inner.top() + 89.0;
        ui.painter().text(
            Pos2::new(inner.left(), time_y),
            Align2::LEFT_TOP,
            format_mm_ss(pos),
            theme::small(),
            theme::DIM,
        );
        ui.painter().text(
            Pos2::new(inner.right(), time_y),
            Align2::RIGHT_TOP,
            format_mm_ss(dur),
            theme::small(),
            theme::FAINT,
        );

        // Speaker volume bar (attenuates speakers only; visuals stay full-scale).
        let vol_rect = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 107.0),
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
        widgets::fader_body(
            ui.painter(),
            vol_rect,
            vol,
            vol_resp.hovered() || vol_resp.dragged(),
            theme::DIM,
        );
        widgets::fader_text(
            ui.painter(),
            vol_rect,
            "Volume",
            &format!("{}%", (vol * 100.0).round() as u32),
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
            true,
        )
        .on_hover_text("Play or pause current song")
        .clicked()
        {
            state.actions.push(UiAction::SongTogglePlay);
        }
        ui.painter().rect_filled(next_rect, theme::RADIUS, theme::SLOT);
        let next_label = if state.song.queue.is_empty() {
            "Restart"
        } else {
            "Next"
        };
        if widgets::ghost_button(ui, next_rect, "song_next", next_label, theme::DIM, false)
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
        let (empty_card, _) = ui.allocate_exact_size(Vec2::new(avail, 62.0), Sense::hover());
        ui.painter().rect_filled(empty_card, theme::RADIUS, theme::SLOT);
        let empty_text = empty_card.shrink2(Vec2::new(8.0, 0.0));
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(empty_text.left(), empty_card.top() + 6.0),
                Pos2::new(empty_text.right(), empty_card.top() + 24.0),
            ),
            Align2::CENTER_CENTER,
            "No song loaded",
            theme::body(),
            theme::DIM,
        );
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(empty_text.left(), empty_card.top() + 24.0),
                Pos2::new(empty_text.right(), empty_card.top() + 40.0),
            ),
            Align2::CENTER_CENTER,
            "Drop songs or Ableton .asd files",
            theme::small(),
            theme::FAINT,
        );
        clipped_text(
            ui.painter(),
            Rect::from_min_max(
                Pos2::new(empty_text.left(), empty_card.top() + 40.0),
                Pos2::new(empty_text.right(), empty_card.top() + 56.0),
            ),
            Align2::CENTER_CENTER,
            "Sibling .asd auto-locks beat grid",
            theme::tiny(),
            theme::alpha(theme::ACCENT, 0.85),
        );
    }

    // Up-Next Queue list.
    ui.add_space(8.0);
    let q_len = state.song.queue.len();
    let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail, 20.0), Sense::hover());
    ui.painter().text(
        Pos2::new(hdr_rect.left(), hdr_rect.center().y),
        Align2::LEFT_CENTER,
        if q_len == 0 { "UP NEXT".to_string() } else { format!("UP NEXT · {q_len}") },
        theme::tiny(),
        theme::FAINT,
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
            "Songs added while one is playing line up here.",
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
            widgets::close_icon(
                ui.painter(),
                rm_rect,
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

    // Audio Input & Sync Guide card (wrapping text so nothing clips down to 160px).
    ui.add_space(10.0);
    let src = model.status().source.0;
    let is_line_in = state.settings.audio_mode == crate::settings::AudioCaptureMode::LineIn;
    let (src_dot, src_name) = match src {
        SourceKind::Song => (theme::ACCENT, "Listening to: this player"),
        SourceKind::Plugin => (theme::ACCENT, "Listening to: audio bridge (Tap)"),
        SourceKind::Loopback if is_line_in => (theme::ACCENT, "Listening to: line-in / mic"),
        SourceKind::Loopback => (theme::WARN, "Listening to: PC audio"),
        SourceKind::Silent => (theme::FAINT, "No audio yet"),
    };
    let (source, _) = ui.allocate_exact_size(Vec2::new(avail, 18.0), Sense::hover());
    ui.painter()
        .circle_filled(Pos2::new(source.left() + 4.0, source.center().y), 3.0, src_dot);
    clipped_text(
        ui.painter(),
        Rect::from_min_max(Pos2::new(source.left() + 14.0, source.top()), source.max),
        Align2::LEFT_CENTER,
        src_name,
        theme::small(),
        theme::DIM,
    );
    hint(
        ui,
        "Drive visuals three ways: play songs here (auto-locks sibling Ableton .asd warp grids), send audio through the Tap bridge or PC audio, or play on another device and sync via MIDI.",
    );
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

/// Lays tiles out in rows as wide as the drawer.
struct Tiles {
    columns: usize,
    size: Vec2,
    /// The row being filled, and how many tiles are in it.
    row: Rect,
    filled: usize,
}

impl Tiles {
    fn new(ui: &egui::Ui) -> Tiles {
        let width = ui.available_width();
        let columns = (((width + TILE_GAP) / (TILE_MIN + TILE_GAP)).floor() as usize).max(1);
        let tile = ((width + TILE_GAP) / columns as f32 - TILE_GAP).floor();
        Tiles {
            columns,
            size: Vec2::new(tile, (tile * 9.0 / 16.0).round() + 18.0),
            row: Rect::NOTHING,
            filled: columns,
        }
    }

    /// One visual: its picture, its name under it, and a `+` on the picture that puts it in the
    /// next empty slot. Returns the tile's response and whether the `+` was clicked.
    fn tile(
        &mut self,
        ui: &mut egui::Ui,
        visualizer: &str,
        name: &str,
        texture: Option<egui::TextureId>,
        marked: bool,
    ) -> (egui::Response, bool) {
        if self.filled == self.columns {
            let size = Vec2::new(ui.available_width(), self.size.y + 4.0);
            self.row = ui.allocate_exact_size(size, Sense::hover()).0;
            self.filled = 0;
        }
        let rect = Rect::from_min_size(
            self.row.min + Vec2::new((self.size.x + TILE_GAP) * self.filled as f32, 0.0),
            self.size,
        );
        self.filled += 1;

        let response = ui
            .interact(rect, ui.scope_id().with(("vis", visualizer)), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::Grab);
        let picture = rect.with_max_y(rect.bottom() - 18.0);
        let add_rect =
            Rect::from_min_size(picture.right_top() + Vec2::new(-24.0, 2.0), Vec2::splat(22.0));
        let add = ui
            .interact(add_rect, ui.scope_id().with(("vis_add", visualizer)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Add a clip of it in the next empty slot of the Deck");
        if !ui.is_rect_visible(rect) {
            return (response, add.clicked());
        }
        let hot = response.hovered() || response.dragged() || add.hovered();
        let painter = ui.painter();
        match texture {
            Some(texture) => widgets::cover_image(
                painter,
                picture,
                texture,
                16.0 / 9.0,
                theme::RADIUS,
                egui::Color32::WHITE,
            ),
            None => {
                painter.rect_filled(
                    picture,
                    theme::RADIUS,
                    theme::dimmed(theme::clip_color(visualizer), 0.45),
                );
                // It has no still picture (it is made live): say so with the visuals' own icon.
                widgets::visuals_icon(painter, picture, theme::alpha(theme::TEXT, 0.55));
            }
        }
        if hot || marked {
            painter.rect_stroke(
                picture,
                theme::RADIUS,
                egui::Stroke::new(1.5, if marked { theme::TEXT } else { theme::FAINT }),
                StrokeKind::Inside,
            );
        }
        // The plus is there before the pointer is, faintly: it is the quickest way to a clip.
        painter.rect_filled(
            add_rect.shrink(2.0),
            theme::RADIUS,
            if add.hovered() {
                theme::SELECTED
            } else {
                theme::alpha(egui::Color32::BLACK, if hot { 0.72 } else { 0.45 })
            },
        );
        widgets::plus_icon(painter, add_rect, if hot { theme::TEXT } else { theme::DIM });
        clipped_text(
            painter,
            Rect::from_min_max(Pos2::new(rect.left() + 1.0, picture.bottom()), rect.max),
            Align2::LEFT_CENTER,
            name,
            theme::small(),
            if marked || hot { theme::TEXT } else { theme::DIM },
        );
        (response, add.clicked())
    }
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
        if marked { theme::TEXT } else { theme::DIM },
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
        "Songs · .asd Warp · Video · Shaders",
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
