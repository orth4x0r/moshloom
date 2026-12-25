//! The control window's views, built without a window.
//!
//! `egui` runs headless here: the same `theme::apply` and `ui::draw` the window calls, fed with
//! synthetic input, so layout, hit-testing, shortcuts and cost are all checked on a machine with
//! no display (AGENTS.md: workers open no windows).
//!
//! * both views build at 800x600, 1280x800 and 1920x1080 with the panels open and closed, emit
//!   nothing when untouched and ask for no repaint when nothing moves;
//! * the keyboard and the mouse do what the shortcuts overlay says (Tab, 1-9, a click on a
//!   slot's launch button, a block dragged one bar);
//! * a frame's cost (layout + tessellation) is measured idle and busy for each view;
//! * `screenshots` rasterises the tessellated frames into PNGs under the target directory, which
//!   is how the look was reviewed before any window existed. Run it with
//!   `cargo test -p mosh-app --test ui screenshots -- --nocapture` to see where they went.

use std::collections::HashMap;
use std::io::Write;
use std::time::Instant;

use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};
use mosh_app::core::{SourceKind, SourceName, Status, TempoSource, default_project};
use mosh_app::editor::model::{ClipSource, NoteSeverity, SpanRef};
use mosh_app::editor::ui::{self, EditorUi, UiAction};
use mosh_app::editor::{Command, EditorModel, View, theme};
use mosh_app::preview::Picture;
use mosh_core::{BlendMode, EffectKind, LayerKind, ShowMode, TransitionKind};

const SIZES: [(f32, f32); 3] = [(800.0, 600.0), (1280.0, 800.0), (1920.0, 1080.0)];

/// A show with something of everything: three layers (one of them an adjustment layer, one a
/// mask), a filled grid, an arrangement with song markers, effects, a text clip and a preset.
fn demo_project() -> EditorModel {
    let mut model = EditorModel::new(default_project());
    let apply = |model: &mut EditorModel, command: Command| {
        model.apply(command.clone()).unwrap_or_else(|error| panic!("{command:?}: {error}"));
    };
    apply(&mut model, Command::AddLayer);
    apply(&mut model, Command::AddLayer);
    apply(
        &mut model,
        Command::SetLayerKind {
            layer: 2,
            kind: LayerKind::Adjustment,
        },
    );
    apply(
        &mut model,
        Command::SetLayerKind {
            layer: 3,
            kind: LayerKind::Mask,
        },
    );
    apply(
        &mut model,
        Command::SetLayerBlend {
            layer: 1,
            blend: BlendMode::Screen,
        },
    );
    for (scene, name) in ["intro", "verse", "build", "drop", "break"].iter().enumerate() {
        apply(
            &mut model,
            Command::RenameScene {
                scene,
                name: (*name).to_string(),
            },
        );
    }
    apply(
        &mut model,
        Command::SetCell {
            layer: 2,
            scene: 3,
            source: ClipSource::Visualizer("tunnel".to_string()),
        },
    );
    apply(
        &mut model,
        Command::SetCell {
            layer: 3,
            scene: 0,
            source: ClipSource::Visualizer("text".to_string()),
        },
    );

    // The arrangement: two songs, blocks on three lanes.
    let blocks: [(usize, &str, f64, f64); 9] = [
        (0, "tunnel", 0.0, 32.0),
        (0, "fluid", 32.0, 32.0),
        (0, "kaleido", 64.0, 48.0),
        (0, "swarm", 128.0, 64.0),
        (1, "spectrum", 16.0, 48.0),
        (1, "glyph_rain", 96.0, 32.0),
        (1, "moire", 144.0, 48.0),
        (2, "vortex", 48.0, 16.0),
        (3, "text", 0.0, 16.0),
    ];
    for (lane, visualizer, start, len) in blocks {
        apply(
            &mut model,
            Command::AddSpan {
                lane,
                source: ClipSource::Visualizer(visualizer.to_string()),
                start_ppq: start,
                len_ppq: Some(len),
                snap: true,
            },
        );
    }
    for (name, ppq) in [("Opening", 0.0), ("Second song", 128.0)] {
        apply(
            &mut model,
            Command::AddMarker {
                name: name.to_string(),
                ppq,
            },
        );
    }

    // A clip with a look worth a detail panel. The mosh is already on it: `new_clip` starts a
    // scene clip with the web's `mosh:.6` default, so adding it here would be a duplicate.
    let span = SpanRef { lane: 0, index: 1 };
    apply(&mut model, Command::SelectSpan(span));
    let clip = model.selected().expect("the fluid block");
    for kind in [EffectKind::Mirror, EffectKind::Echo] {
        apply(&mut model, Command::AddEffect { clip, kind });
    }
    apply(
        &mut model,
        Command::SetTransition {
            clip,
            kind: TransitionKind::Datamosh,
            beats: 2.0,
        },
    );
    apply(
        &mut model,
        Command::SetRange {
            clip,
            level: 3,
            index: 0,
            lo: 0.2,
            hi: 0.8,
        },
    );
    apply(
        &mut model,
        Command::SavePreset {
            name: "slow fluid".to_string(),
        },
    );
    apply(&mut model, Command::SelectScene(1));
    assert!(model.handoff().is_some());
    model
}

/// A show in full swing: Live connected, bar 9, level 3, a build lit, clips playing and queued.
fn busy_status(model: &EditorModel, ppq: f64) -> Status {
    let project = model.project();
    let cell = |layer: usize, scene: usize| project.session.scenes[scene].cells[layer];
    let mut status = Status {
        source: SourceName(SourceKind::Plugin),
        tempo_bpm: 128.0,
        bar: (ppq / 4.0) as i64,
        bar_phase: ((ppq / 4.0).fract()) as f32,
        level: 3,
        gpu_ms: 4.8,
        cpu_ms: 0.7,
        ppq,
        transport: true,
        intensity: 0.68,
        lamps: [0.8, 0.0, 0.0],
        mel: [
            224, 240, 208, 192, 168, 152, 184, 176, 144, 128, 160, 148, 112, 96, 120, 104, 88, 72,
            96, 80, 64, 56, 40, 32,
        ],
        song: Some(0),
        pads: true,
        ..Status::default()
    };
    status.playing[0] = cell(0, 1);
    status.scene[0] = Some(1);
    status.playing[1] = cell(1, 1);
    status.scene[1] = Some(1);
    status.queued[0] = Some(2);
    status.queued[1] = Some(2);
    status
}

/// A headless control window.
struct Harness {
    ctx: egui::Context,
    state: EditorUi,
    size: Vec2,
    time: f64,
    modifiers: Modifiers,
    /// Every texture egui has allocated, for the rasteriser.
    textures: HashMap<egui::TextureId, (usize, usize, Vec<egui::Color32>)>,
}

struct DrawnText {
    text: String,
    /// Cut short with an ellipsis.
    elided: bool,
    rect: Rect,
}

struct FrameOut {
    commands: Vec<Command>,
    primitives: Vec<egui::ClippedPrimitive>,
    repaint_after: std::time::Duration,
    texts: Vec<DrawnText>,
    circles: Vec<(Pos2, egui::Color32)>,
    rects: Vec<(Rect, egui::Color32)>,
}

impl FrameOut {
    fn find_text(&self, needle: &str) -> Option<Rect> {
        self.texts
            .iter()
            .find(|item| item.text == needle)
            .map(|item| item.rect)
    }

    fn contains_text(&self, needle: &str) -> bool {
        self.texts.iter().any(|item| item.text.contains(needle))
    }
}

fn collect_shapes(
    shape: &egui::epaint::Shape,
    texts: &mut Vec<DrawnText>,
    circles: &mut Vec<(Pos2, egui::Color32)>,
    rects: &mut Vec<(Rect, egui::Color32)>,
) {
    match shape {
        egui::epaint::Shape::Text(text) => {
            texts.push(DrawnText {
                text: text.galley.text().to_string(),
                elided: text.galley.elided,
                rect: text.visual_bounding_rect(),
            });
        }
        egui::epaint::Shape::Circle(circle) => {
            circles.push((circle.center, circle.fill));
        }
        egui::epaint::Shape::Rect(shape) => {
            rects.push((shape.rect, shape.fill));
        }
        egui::epaint::Shape::Vec(items) => {
            for item in items {
                collect_shapes(item, texts, circles, rects);
            }
        }
        _ => {}
    }
}

impl Harness {
    fn new(size: (f32, f32)) -> Harness {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        Harness {
            ctx,
            state: EditorUi::default(),
            size: Vec2::new(size.0, size.1),
            time: 0.0,
            modifiers: Modifiers::NONE,
            textures: HashMap::new(),
        }
    }

    fn frame(&mut self, model: &EditorModel, events: Vec<Event>, modifiers: Modifiers) -> FrameOut {
        self.time += 1.0 / 30.0;
        // Modifiers travel as an event of their own, before the keys they modify, and only
        // when they change (any event at all makes egui ask for another frame).
        let mut all = Vec::new();
        if modifiers != self.modifiers {
            self.modifiers = modifiers;
            all.push(Event::ModifiersChanged(modifiers));
        }
        all.extend(events);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.time),
            max_texture_side: Some(8192),
            focused: true,
            events: all,
            ..Default::default()
        };
        let mut commands = Vec::new();
        let state = &mut self.state;
        let output = self.ctx.run_ui(input, |root| {
            commands = ui::draw(root, state, model);
        });
        let mut output = output;
        let mut textures_delta = std::mem::take(&mut output.textures_delta);
        for (id, delta) in textures_delta
            .set
            .iter()
            .flat_map(|(id, deltas)| deltas.iter().map(move |delta| (id, delta)))
        {
            let egui::ImageData::Color(image) = &delta.image;
            let [width, height] = image.size;
            match delta.pos {
                None => {
                    self.textures.insert(*id, (width, height, image.pixels.clone()));
                }
                Some([x0, y0]) => {
                    if let Some((full_w, _, pixels)) = self.textures.get_mut(id) {
                        for y in 0..height {
                            for x in 0..width {
                                pixels[(y0 + y) * *full_w + x0 + x] = image.pixels[y * width + x];
                            }
                        }
                    }
                }
            }
        }
        // Applied above: the delta refuses to be dropped unhandled.
        textures_delta.clear();
        let repaint_after = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::MAX, |viewport| viewport.repaint_delay);
        let mut texts = Vec::new();
        let mut circles = Vec::new();
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            collect_shapes(&clipped.shape, &mut texts, &mut circles, &mut rects);
        }
        let primitives = self.ctx.tessellate(output.shapes, output.pixels_per_point);
        FrameOut {
            commands,
            primitives,
            repaint_after,
            texts,
            circles,
            rects,
        }
    }

    fn idle(&mut self, model: &EditorModel) -> FrameOut {
        self.frame(model, Vec::new(), Modifiers::NONE)
    }

    /// Answer the thumbnail requests of the last frames with synthetic pictures, as the render
    /// thread would with real ones.
    fn deliver_thumbs(&mut self) -> usize {
        let requests = self.state.thumbs.take_requests();
        let count = requests.len();
        for request in requests {
            let picture = synthetic_picture(96, 54, request.key);
            self.state.thumbs.deliver(&self.ctx, request.key, Some(picture));
        }
        count
    }

    fn key(&mut self, model: &EditorModel, key: Key, modifiers: Modifiers) -> FrameOut {
        self.frame(
            model,
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        )
    }

    fn pointer(&mut self, model: &EditorModel, pos: Pos2, pressed: Option<bool>) -> FrameOut {
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        self.frame(model, events, Modifiers::NONE)
    }
}

/// A picture that looks like *something*: rings in a colour taken from `key`.
fn synthetic_picture(width: u32, height: u32, key: u64) -> Picture {
    let hue = [(key >> 8) as u8, (key >> 24) as u8, (key >> 40) as u8];
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 / width as f32 - 0.5;
            let dy = (y as f32 / height as f32 - 0.5) * height as f32 / width as f32;
            let ring = ((dx * dx + dy * dy).sqrt() * 40.0 + (key & 7) as f32).sin() * 0.5 + 0.5;
            for channel in hue {
                rgba.push((f32::from(channel) * (0.25 + 0.75 * ring)) as u8);
            }
            rgba.push(255);
        }
    }
    Picture {
        width,
        height,
        rgba,
    }
}

/// Where the grid of the Session or the lanes of the Arrangement start: after the icon rail and
/// the library's drawer.
const LEFT: f32 = theme::RAIL + 212.0;

/// Where the Session drew a slot in the last frame.
fn slot_rect(harness: &Harness, layer: usize, scene: usize) -> Rect {
    harness
        .state
        .slot_probe
        .iter()
        .find(|(l, s, _)| (*l, *s) == (layer, scene))
        .map(|(_, _, rect)| *rect)
        .unwrap_or_else(|| panic!("slot {layer}, {scene} is in view"))
}

/// Press and release at `at`; the commands of the release.
fn click(harness: &mut Harness, model: &EditorModel, at: Pos2) -> Vec<Command> {
    harness.pointer(model, at, None);
    harness.pointer(model, at, Some(true));
    harness.pointer(model, at, Some(false)).commands
}

/// Click the word `text`, wherever this frame drew it.
fn click_text(harness: &mut Harness, model: &EditorModel, text: &str) -> Vec<Command> {
    let out = harness.idle(model);
    let at = out.find_text(text).unwrap_or_else(|| panic!("{text:?} is drawn")).center();
    click(harness, model, at)
}

#[test]
fn both_views_build_at_every_size_with_panels_open_and_closed() {
    let mut model = demo_project();
    for size in SIZES {
        for view in [View::Arrangement, View::Session] {
            for (browser, detail) in [(true, true), (false, false), (true, false), (false, true)] {
                model.apply(Command::SelectView(view)).expect("view");
                model.apply(Command::SetBrowser(browser)).expect("browser");
                model.apply(Command::SetDetail(detail)).expect("detail");
                let what = format!("{size:?} {view:?} browser={browser} detail={detail}");
                let mut harness = Harness::new(size);
                let mut last = None;
                for _ in 0..12 {
                    let out = harness.idle(&model);
                    assert!(
                        out.commands.is_empty(),
                        "{what}: an untouched window emitted {:?}",
                        out.commands
                    );
                    assert!(!out.primitives.is_empty(), "{what}: nothing was drawn");
                    harness.deliver_thumbs();
                    last = Some(out);
                }
                let out = last.expect("frames");
                // Nothing is moving (no transport, nothing queued): the window must go quiet,
                // which is what "costs nothing during a set" rests on.
                assert!(
                    out.repaint_after >= std::time::Duration::from_secs(1),
                    "{what}: an idle window asked for a repaint in {:?}",
                    out.repaint_after
                );
                // Everything is clipped to the window: no panel lays itself out past the edge.
                let screen = Rect::from_min_size(Pos2::ZERO, harness.size).expand(0.5);
                for primitive in &out.primitives {
                    assert!(
                        screen.contains_rect(primitive.clip_rect.intersect(screen)),
                        "{what}: clip {:?}",
                        primitive.clip_rect
                    );
                }
            }
        }
    }

    // The empty state: a new show has no clip, and both views and the detail panel say what to do.
    model.apply(Command::NewProject).expect("new");
    for view in [View::Arrangement, View::Session] {
        model.apply(Command::SelectView(view)).expect("view");
        let mut harness = Harness::new((1280.0, 800.0));
        let out = harness.idle(&model);
        assert!(out.commands.is_empty() && !out.primitives.is_empty());
    }
}

#[test]
fn the_keyboard_does_what_the_overlay_says() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Arrangement)).expect("arrangement");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);

    let out = harness.key(&model, Key::Tab, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::ToggleView]);
    let out = harness.key(&model, Key::Tab, Modifiers::SHIFT);
    assert_eq!(out.commands, vec![Command::SetDetail(false)]);
    let out = harness.key(&model, Key::B, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::SetBrowser(false)]);
    let out = harness.key(&model, Key::Num3, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::LaunchScene(2)]);
    // 0 is a no-op when nothing is playing.
    let out = harness.key(&model, Key::Num0, Modifiers::NONE);
    assert!(out.commands.is_empty(), "0 should no-op when nothing is playing");
    assert_eq!(harness.state.stop_all_armed_at, None);
    // When layers are playing, first 0 press arms confirmation; second 0 press within 2s stops all.
    model.set_status(busy_status(&model, 16.0));
    let out = harness.key(&model, Key::Num0, Modifiers::NONE);
    assert!(
        out.commands.is_empty(),
        "first 0 press while playing must arm confirmation rather than stopping immediately"
    );
    assert!(harness.state.stop_all_armed_at.is_some());
    assert!(
        out.contains_text("Press 0 again within 2s to stop all layers"),
        "arming 0 must show confirmation toast"
    );
    let out = harness.key(&model, Key::Num0, Modifiers::NONE);
    assert_eq!(
        out.commands,
        (0..4).map(Command::StopLayer).collect::<Vec<_>>(),
        "second 0 press within 2s stops every layer"
    );
    assert_eq!(harness.state.stop_all_armed_at, None);
    model.set_status(Status::default());
    let out = harness.key(&model, Key::M, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::SetMode(ShowMode::Arrangement)]);
    let out = harness.key(&model, Key::Z, Modifiers::COMMAND);
    assert_eq!(out.commands, vec![Command::Undo]);
    let out = harness.key(&model, Key::Y, Modifiers::COMMAND);
    assert_eq!(out.commands, vec![Command::Redo]);
    let out = harness.key(&model, Key::D, Modifiers::COMMAND);
    assert_eq!(
        out.commands,
        vec![Command::DuplicateSpan(SpanRef { lane: 0, index: 1 })]
    );
    let out = harness.key(&model, Key::Delete, Modifiers::NONE);
    assert_eq!(
        out.commands,
        vec![Command::RemoveSpan(SpanRef { lane: 0, index: 1 })],
        "Delete removes the selected block in the Arrangement view"
    );
    let out = harness.key(&model, Key::F1, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::SetHelp(true)]);
    // `?` is the Info View, as in Live.
    let out = harness.frame(&model, vec![Event::Text("?".to_string())], Modifiers::SHIFT);
    assert!(out.commands.is_empty() && !harness.state.info_view);

    // F11 is the shell's: it reaches it as an action, not as an edit.
    let out = harness.key(&model, Key::F11, Modifiers::NONE);
    assert!(out.commands.is_empty());
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::ToggleStageFullscreen]
    );

    // With the overlay open the window still builds, and Esc closes it.
    let mut open = demo_project();
    open.apply(Command::SetHelp(true)).expect("help");
    let out = harness.idle(&open);
    assert!(!out.primitives.is_empty());
    let out = harness.key(&open, Key::Escape, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::SetHelp(false)]);
}

#[test]
fn the_help_menu_opens_the_log_folder() {
    let model = demo_project();
    let mut harness = Harness::new((1600.0, 900.0));
    harness.idle(&model);
    // The menu is one button at the left of the top bar, with the show's name; Help is a submenu.
    for label in ["new show", "Help", "Open log folder"] {
        click_text(&mut harness, &model, label);
        harness.idle(&model);
    }
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::OpenLogFolder]
    );
}

#[test]
fn a_click_on_a_slot_selects_it_and_its_triangle_launches_it() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);

    // The left 30 points of a slot launch it; the rest of the picture selects it.
    let slot = |harness: &Harness, layer: usize, scene: usize, dx: f32| {
        slot_rect(harness, layer, scene).left_center() + Vec2::new(dx, 0.0)
    };
    let clip = model.project().session.scenes[2].cells[0].expect("a clip");

    // The name: select, do not launch.
    let at = slot(&harness, 0, 2, 90.0);
    harness.pointer(&model, at, None);
    harness.pointer(&model, at, Some(true));
    let out = harness.pointer(&model, at, Some(false));
    assert_eq!(
        out.commands,
        vec![Command::SelectClip(Some(clip)), Command::SelectScene(2)]
    );

    // The triangle: launch.
    let at = slot(&harness, 0, 2, 14.0);
    harness.pointer(&model, at, None);
    harness.pointer(&model, at, Some(true));
    let out = harness.pointer(&model, at, Some(false));
    assert_eq!(
        out.commands,
        vec![
            Command::SelectClip(Some(clip)),
            Command::SelectScene(2),
            Command::Launch { layer: 0, scene: 2 }
        ]
    );
}

#[test]
fn a_block_dragged_one_bar_is_one_move_on_release() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Arrangement)).expect("arrangement");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.follow = false;
    harness.idle(&model);
    harness.idle(&model);

    // Lane 0's first block is beats 0..32 at 14 px a beat; the timeline starts after the
    // library and the lane headers (178), under the top bar and the ruler rows (44).
    let left = LEFT + 178.0;
    let y = theme::TOP_BAR + 44.0 + harness.state.lane_h * 0.5;
    let grab = Pos2::new(left + 14.0 * 10.0, y);
    let drop = Pos2::new(grab.x + 14.0 * 4.0, y);

    let mut commands = Vec::new();
    commands.extend(harness.pointer(&model, grab, None).commands);
    commands.extend(harness.pointer(&model, grab, Some(true)).commands);
    for step in 1..=4 {
        let pos = grab + (drop - grab) * (step as f32 / 4.0);
        let out = harness.pointer(&model, pos, None);
        assert!(
            !out.commands.iter().any(|command| matches!(command, Command::MoveSpan { .. })),
            "nothing is edited while the button is down"
        );
        commands.extend(out.commands);
    }
    assert!(harness.state.drag.is_some(), "the ghost is being dragged");
    commands.extend(harness.pointer(&model, drop, Some(false)).commands);
    assert!(harness.state.drag.is_none());

    let span = SpanRef { lane: 0, index: 0 };
    assert_eq!(
        commands,
        vec![
            Command::SelectSpan(span),
            Command::MoveSpan {
                span,
                to_lane: 0,
                start_ppq: 4.0,
                snap: true,
            }
        ]
    );
    // And the model takes it: the block now starts on bar 2 and trimmed its neighbour.
    for command in commands {
        model.apply(command).expect("the drag's commands apply");
    }
    let lane = &model.project().arrangement.lanes[0];
    assert_eq!((lane[0].start_ppq, lane[0].end_ppq), (4.0, 36.0));
    assert_eq!(lane[1].start_ppq, 36.0);
}

/// The central gesture of building a show: drag a visualizer out of the browser and drop it
/// on a session slot, or on an arrangement lane.
#[test]
fn a_visualizer_dragged_from_the_browser_becomes_a_clip() {
    // The first tile of the library ("Tunnel"), under the top bar, the filter field and the
    // group's heading.
    let tunnel = Pos2::new(theme::RAIL + 40.0, theme::TOP_BAR + 90.0);
    let drag = |harness: &mut Harness, model: &EditorModel, to: Pos2| -> Vec<Command> {
        let mut commands = Vec::new();
        commands.extend(harness.pointer(model, tunnel, None).commands);
        commands.extend(harness.pointer(model, tunnel, Some(true)).commands);
        for step in 1..=5 {
            let pos = tunnel + (to - tunnel) * (step as f32 / 5.0);
            commands.extend(harness.pointer(model, pos, None).commands);
        }
        commands.extend(harness.pointer(model, to, None).commands);
        commands.extend(harness.pointer(model, to, Some(false)).commands);
        commands
    };

    // Onto the empty slot of layer 3, scene 1.
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);
    let slot = slot_rect(&harness, 2, 0).center();
    let commands = drag(&mut harness, &model, slot);
    assert_eq!(
        commands,
        vec![Command::SetCell {
            layer: 2,
            scene: 0,
            source: ClipSource::Visualizer("tunnel".to_string()),
        }]
    );
    let clips = model.project().clips.len();
    for command in commands {
        model.apply(command).expect("the drop applies");
    }
    assert_eq!(model.project().clips.len(), clips + 1);

    // Onto lane 2 of the arrangement, in bar 8: a four-bar block starting on that bar line.
    model.apply(Command::SelectView(View::Arrangement)).expect("arrangement");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.follow = false;
    harness.idle(&model);
    harness.idle(&model);
    let lane = Pos2::new(
        LEFT + 178.0 + 14.0 * (7.0 * 4.0 + 1.5),
        theme::TOP_BAR + 44.0 + harness.state.lane_h * 1.5,
    );
    let commands = drag(&mut harness, &model, lane);
    assert_eq!(
        commands,
        vec![Command::AddSpan {
            lane: 1,
            source: ClipSource::Visualizer("tunnel".to_string()),
            start_ppq: 28.0,
            len_ppq: None,
            snap: false,
        }]
    );
}

/// Drag Datamosh, the first row of the FX browser, to `to`; the commands of the whole gesture.
fn drag_datamosh(harness: &mut Harness, model: &EditorModel, to: Pos2) -> Vec<Command> {
    harness.state.browser_tab = mosh_app::editor::ui::BrowserTab::Fx;
    harness.idle(model);
    let from = harness
        .idle(model)
        .texts
        .iter()
        .find(|item| item.text == "Datamosh" && item.rect.left() < theme::RAIL + 60.0)
        .expect("the Datamosh row")
        .rect
        .center();
    let mut commands = harness.pointer(model, from, None).commands;
    commands.extend(harness.pointer(model, from, Some(true)).commands);
    for step in 1..=5 {
        let pos = from + (to - from) * (step as f32 / 5.0);
        commands.extend(harness.pointer(model, pos, None).commands);
    }
    commands.extend(harness.pointer(model, to, Some(false)).commands);
    commands
}

/// An effect lands wherever it is dropped: a clip, an empty slot of an Adjustment layer, a layer
/// header (on its bare parts and on its buttons), and the empty part of a lane.
#[test]
fn an_effect_dragged_from_the_browser_lands_on_slots_headers_and_lanes() {
    let kind = EffectKind::Mosh;
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);

    for (layer, scene) in [(0, 0), (2, 0)] {
        let slot = slot_rect(&harness, layer, scene).center();
        assert_eq!(
            drag_datamosh(&mut harness, &model, slot),
            vec![Command::DropEffectOnSlot { layer, scene, kind }]
        );
    }
    model
        .apply(Command::DropEffectOnSlot { layer: 2, scene: 0, kind })
        .expect("the drop applies");
    let id = model.project().session.scenes[0].cells[2].expect("a clip in the empty slot");
    assert_eq!(model.clip(id).expect("clip").effects.len(), 1);

    let header = *harness.state.header_probe.iter().find(|h| h.layer == 2).expect("header");
    for at in [header.planned.badge.center(), header.planned.kind.center(), header.column.min + Vec2::new(2.0, 4.0)] {
        assert_eq!(
            drag_datamosh(&mut harness, &model, at),
            vec![Command::DropEffectOnLayer { layer: 2, kind }],
            "dropped at {at:?}"
        );
    }

    model.apply(Command::SelectView(View::Arrangement)).expect("arrangement");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.follow = false;
    harness.idle(&model);
    // Lane 3, the Adjustment layer, in its empty first bar.
    let lane = Pos2::new(LEFT + 178.0 + 14.0 * 2.0, theme::TOP_BAR + 44.0 + harness.state.lane_h * 2.5);
    let commands = drag_datamosh(&mut harness, &model, lane);
    assert!(
        matches!(commands[..], [Command::DropEffectOnLane { lane: 2, .. }]),
        "{commands:?}"
    );
    let blocks = model.project().arrangement.lanes[2].len();
    model.apply(commands[0].clone()).expect("the drop applies");
    assert_eq!(model.project().arrangement.lanes[2].len(), blocks + 1);

    let header = *harness.state.header_probe.iter().find(|h| h.layer == 2).expect("header");
    assert_eq!(
        drag_datamosh(&mut harness, &model, header.planned.badge.center()),
        vec![Command::DropEffectOnLayer { layer: 2, kind }]
    );
}

/// A layer header's controls stay inside their column and off each other, with any number of
/// layers, in both views, at the sizes the window is actually used at. 833 points wide is the
/// control window on the reference laptop (58% of a 2560 px panel at 175%), where the first
/// windowed run showed the opacity control cut off by the stop button.
#[test]
fn layer_headers_fit_their_columns_from_two_to_eight_layers() {
    use mosh_app::editor::ui::{
        MIN_COLUMN, TWO_ROW_COLUMN, column_layout, column_width, header_height, header_layout,
    };

    // The layout itself: the narrowest column (three rows), just under and at the width where
    // it becomes two rows, and a roomy one.
    for width in [
        MIN_COLUMN - 2.0,
        118.0,
        TWO_ROW_COLUMN - 3.0,
        TWO_ROW_COLUMN - 2.0,
        178.0,
        238.0,
    ] {
        let column = Rect::from_min_size(
            Pos2::new(40.0, 60.0),
            Vec2::new(width, header_height(width) - 2.0),
        );
        let rects = header_layout(column);
        let all = rects.all();
        for (index, rect) in all.iter().enumerate() {
            assert!(column.contains_rect(*rect), "{width}: control {index} {rect:?}");
            assert!(rect.width() >= 20.0 && rect.height() >= 20.0, "{width}: {rect:?}");
            for other in &all[index + 1..] {
                assert!(!rect.intersects(*other), "{width}: {rect:?} overlaps {other:?}");
            }
        }
        // The pickers get what the fixed controls leave, and it is enough for a short label.
        assert!(rects.kind.width() >= 64.0, "{width}: kind {:?}", rects.kind);
        assert!(rects.blend.width() >= 64.0, "{width}: blend {:?}", rects.blend);
        assert!(rects.opacity.width() >= 48.0, "{width}: room for \"100%\"");
        // Three rows below the threshold, two from it on.
        let rows = if rects.stop.top() > rects.blend.top() { 3 } else { 2 };
        assert_eq!(rows, if width < TWO_ROW_COLUMN - 2.0 { 3 } else { 2 }, "{width}");

        // The Session splits the same controls between a header and a mixer strip.
        let head = Rect::from_min_size(Pos2::new(40.0, 60.0), Vec2::new(width, 35.0));
        let mixer = Rect::from_min_size(Pos2::new(40.0, 400.0), Vec2::new(width, 92.0));
        let rects = column_layout(head, mixer);
        let all = rects.all();
        for (index, rect) in all.iter().enumerate() {
            assert!(
                head.contains_rect(*rect) || mixer.contains_rect(*rect),
                "{width}: control {index} {rect:?}"
            );
            assert!(rect.width() >= 18.0 && rect.height() >= 20.0, "{width}: {rect:?}");
            for other in &all[index + 1..] {
                assert!(!rect.intersects(*other), "{width}: {rect:?} overlaps {other:?}");
            }
        }
        assert!(rects.kind.width() >= 64.0, "{width}: kind {:?}", rects.kind);
        assert!(rects.blend.width() >= 64.0, "{width}: blend {:?}", rects.blend);
        assert!(rects.opacity.width() >= 48.0, "{width}: room for \"100%\"");
    }

    for layers in 2..=8usize {
        let mut model = EditorModel::new(default_project());
        while model.project().session.layers.len() < layers {
            model.apply(Command::AddLayer).expect("layer");
        }
        // The widest labels there are: every kind and blend mode appears.
        for layer in 0..layers {
            let kinds = [
                LayerKind::Visualizer,
                LayerKind::Adjustment,
                LayerKind::Overlay,
                LayerKind::Mask,
            ];
            let blends = [
                BlendMode::LumaKey,
                BlendMode::Multiply,
                BlendMode::Normal,
                BlendMode::Screen,
            ];
            model
                .apply(Command::SetLayerKind {
                    layer,
                    kind: kinds[layer % 4],
                })
                .expect("kind");
            model
                .apply(Command::SetLayerBlend {
                    layer,
                    blend: blends[layer % 4],
                })
                .expect("blend");
        }
        for width in [833.0, 1280.0, 1920.0] {
            for view in [View::Session, View::Arrangement] {
                model.apply(Command::SelectView(view)).expect("view");
                let mut harness = Harness::new((width, 827.0));
                harness.idle(&model);
                harness.idle(&model);
                let what = format!("{layers} layers, {width} wide, {view:?}");
                let mut drawn = harness.state.header_probe.clone();
                if view == View::Session && drawn.len() < layers {
                    // Only the columns in view are drawn; the others are a sideways scroll away.
                    let over = Pos2::new(LEFT + 60.0, 300.0);
                    for _ in 0..12 {
                        harness.frame(
                            &model,
                            vec![
                                Event::PointerMoved(over),
                                Event::MouseWheel {
                                    unit: egui::MouseWheelUnit::Point,
                                    delta: Vec2::new(-240.0, 0.0),
                                    phase: egui::TouchPhase::Move,
                                    source: egui::MouseWheelSource::Unknown,
                                    modifiers: Modifiers::NONE,
                                },
                            ],
                            Modifiers::NONE,
                        );
                    }
                    for header in &harness.state.header_probe {
                        if !drawn.iter().any(|seen| seen.layer == header.layer) {
                            drawn.push(*header);
                        }
                    }
                }
                assert_eq!(drawn.len(), layers, "{what}: one header per layer");
                if view == View::Session {
                    let central = width - LEFT - ui::monitor_dock_width(width, true);
                    let column = column_width(central, layers, layers < 8);
                    assert!(column >= MIN_COLUMN, "{what}: column {column}");
                    assert!(
                        (drawn[0].column.width() - (column - 3.0)).abs() < 0.01,
                        "{what}: {:?}",
                        drawn[0].column
                    );
                }
                for header in &drawn {
                    let column = header.column.expand(0.5);
                    // What was planned is in the column...
                    for rect in header.planned.all() {
                        assert!(column.contains_rect(rect), "{what}: {rect:?} in {column:?}");
                    }
                    // ...and what the pickers actually drew stayed in their rectangles: a long
                    // label ("Adjustment", "Luma key") is shortened, not allowed to push the
                    // opacity bar or the stop button out.
                    for (name, actual, planned) in [
                        ("kind", header.kind, header.planned.kind),
                        ("blend", header.blend, header.planned.blend),
                    ] {
                        assert!(
                            planned.expand(1.0).contains_rect(actual),
                            "{what}: layer {} {name} drew {actual:?}, planned {planned:?}",
                            header.layer + 1
                        );
                    }
                    assert!(!header.kind.intersects(header.planned.stop), "{what}");
                    assert!(!header.blend.intersects(header.planned.opacity), "{what}");
                }
            }
        }
    }
}

/// The second windowed run: the stress project's four layers in the control window as it opens
/// on the reference laptop (1485x1516 px at 175% is 833 points wide, the browser open). Only
/// three layer columns were in view and the video overlay's needed a sideways scroll. Every
/// layer has to be in view at this width, with the scene column beside them.
#[test]
fn four_layers_are_all_in_view_beside_the_browser_on_the_laptop() {
    use mosh_app::editor::ui::{MIN_COLUMN, column_width, scene_width};

    let view = 833.0 - LEFT;
    for layers in 1..=4usize {
        let scenes = scene_width(view, layers, true);
        let column = column_width(view, layers, true);
        // The columns, the add-layer button and the scene column fit the view: no scroll.
        assert!(
            column * layers as f32 + 30.0 + scenes <= view,
            "{layers} layers: {column} each + {scenes}"
        );
        assert!(column >= MIN_COLUMN);
    }
    assert_eq!(scene_width(view, 2, true), 148.0, "two layers leave room for scene names");
    assert_eq!(scene_width(view, 4, true), 104.0, "the scene column gives way to four");
    assert!((column_width(view, 4, true) - 107.75).abs() < 0.01);
    // A wide view keeps the wide columns and the roomy scene column it had.
    assert_eq!(scene_width(1068.0, 4, true), 148.0);
    assert_eq!(column_width(1068.0, 4, true), 220.5);

    let mut model = EditorModel::new(default_project());
    model.apply(Command::AddLayer).expect("layer 3");
    model.apply(Command::AddLayer).expect("layer 4");
    model
        .apply(Command::SetLayerKind {
            layer: 3,
            kind: LayerKind::Overlay,
        })
        .expect("the video overlay");
    model
        .apply(Command::SetLayerBlend {
            layer: 3,
            blend: BlendMode::LumaKey,
        })
        .expect("luma key");
    model
        .apply(Command::SetCell {
            layer: 3,
            scene: 0,
            source: ClipSource::Visualizer("overlay".to_string()),
        })
        .expect("the overlay clip");
    let mut harness = Harness::new((833.0, 827.0));
    harness.idle(&model);
    harness.idle(&model);
    let drawn = harness.state.header_probe.clone();
    assert_eq!(drawn.len(), 4);
    let scenes_left = 833.0 - scene_width(view, 4, true);
    for header in &drawn {
        let column = header.column;
        assert!(
            column.left() >= LEFT && column.right() <= scenes_left,
            "layer {} is not wholly in view: {column:?} (library to {LEFT}, scenes from {scenes_left})",
            header.layer + 1
        );
        // In its narrow, three-row form every control still has its place and stays in it.
        for rect in header.planned.all() {
            assert!(column.expand(0.5).contains_rect(rect), "{rect:?} in {column:?}");
        }
        assert!(header.planned.kind.expand(1.0).contains_rect(header.kind));
        assert!(header.planned.blend.expand(1.0).contains_rect(header.blend));
    }
    // Launching the fourth layer's slot works where it now is: its launch edge is in view.
    let at = slot_rect(&harness, 3, 0).left_center() + Vec2::new(14.0, 0.0);
    harness.pointer(&model, at, None);
    harness.pointer(&model, at, Some(true));
    let out = harness.pointer(&model, at, Some(false));
    assert!(
        out.commands.contains(&Command::Launch { layer: 3, scene: 0 }),
        "{:?}",
        out.commands
    );
}

/// The detail panel never cuts a column off: wide enough, all four columns side by side;
/// narrower, the clip column and one page, each of which fits.
#[test]
fn the_detail_panel_pages_instead_of_cutting_its_effects_off() {
    use mosh_app::editor::ui::{DetailPage, detail_plan};

    // The panel's inner width in the laptop's control window, library open: 833 - 48 - 212 - 16.
    let laptop = detail_plan(557.0);
    assert!(laptop.paged);
    for page in [DetailPage::Parameters, DetailPage::Effects, DetailPage::Motion] {
        assert!(laptop.used(page) <= 557.0, "{page:?}: {} of 557", laptop.used(page));
    }
    // From the smallest window (800 wide, library open: 524) up, whatever is shown fits.
    for width in (524..=2000).step_by(4) {
        let plan = detail_plan(width as f32);
        for page in [DetailPage::Parameters, DetailPage::Effects, DetailPage::Motion] {
            assert!(
                plan.used(page) <= width as f32 + 0.01,
                "{width}: {page:?} needs {}",
                plan.used(page)
            );
        }
        assert_eq!(plan.paged, width < 1052, "{width}");
    }

    // Every page builds at the laptop's size, the switch is in the strip beside the tabs, and
    // turning the page is widget state: no command, nothing lands on the show.
    let model = demo_project();
    let mut harness = Harness::new((833.0, 827.0));
    harness.idle(&model);
    assert_eq!(harness.state.detail_page, DetailPage::Parameters);
    let before = harness.idle(&model).primitives.len();
    harness.state.detail_page = DetailPage::Effects;
    let out = harness.idle(&model);
    assert!(out.commands.is_empty());
    assert!(!out.primitives.is_empty() && out.primitives.len() != before);
    harness.state.detail_page = DetailPage::Motion;
    let out = harness.idle(&model);
    assert!(out.commands.is_empty());
    assert!(!out.primitives.is_empty());
}

/// Eight groups and some forty scenes: a group folds away on a click on its heading, and a
/// filter shows matches in every group, folded or not.
#[test]
fn browser_groups_fold_away() {
    let model = demo_project();
    let groups: Vec<&str> = {
        let mut names: Vec<&str> = mosh_app::editor::model::catalog()
            .iter()
            .map(|entry| entry.group)
            .collect();
        names.dedup();
        names
    };
    println!("catalog groups: {groups:?}");
    assert!(groups.len() >= 3, "{groups:?}");
    let vertices = |out: &FrameOut| -> usize {
        out.primitives
            .iter()
            .map(|primitive| match &primitive.primitive {
                egui::epaint::Primitive::Mesh(mesh) => mesh.vertices.len(),
                egui::epaint::Primitive::Callback(_) => 0,
            })
            .sum()
    };
    // Tall enough to fit every open browser group without scroll-clipping the bottom packs
    // (otherwise folding a top group pulls clipped rows into view).
    let mut harness = Harness::new((1280.0, 2200.0));
    // The retro looks start folded away; everything else starts open.
    assert_eq!(
        harness.state.folded,
        vec![mosh_visuals::catalog::LEGACY.to_string()]
    );
    assert_eq!(groups.last().copied(), Some(mosh_visuals::catalog::LEGACY));
    harness.idle(&model);
    let open = vertices(&harness.idle(&model));

    // A click on the first group's heading ("Classic", under the top bar and the filter field)
    // folds it: its tiles are gone and the next group moves up.
    let heading = Pos2::new(theme::RAIL + 100.0, theme::TOP_BAR + 48.0);
    harness.pointer(&model, heading, None);
    harness.pointer(&model, heading, Some(true));
    harness.pointer(&model, heading, Some(false));
    assert_eq!(
        harness.state.folded,
        vec![mosh_visuals::catalog::LEGACY.to_string(), groups[0].to_string()]
    );
    harness.idle(&model);
    let folded = vertices(&harness.idle(&model));
    assert!(folded < open, "{folded} vertices folded, {open} open");

    // A filter looks inside folded groups too.
    harness.state.filter = "tunnel".to_string();
    harness.idle(&model);
    let filtered = vertices(&harness.idle(&model));
    harness.state.filter = "no such scene".to_string();
    harness.idle(&model);
    let nothing = vertices(&harness.idle(&model));
    assert!(filtered > nothing, "the folded group's match is shown");
}

/// What one frame of the control window costs on this machine, with no window: layout and
/// tessellation, no GL, no swapchain. "Idle" is a frame in which nothing changed; "busy" is a
/// frame of a running show (the playhead moved, the meters changed, a slot is blinking).
/// Run with `--release -- --nocapture` for the numbers the README quotes.
#[test]
fn a_frame_costs_a_number() {
    let mut model = demo_project();
    let mut worst: f64 = 0.0;
    for size in [(1280.0, 800.0), (1920.0, 1080.0)] {
        for view in [View::Arrangement, View::Session] {
            model.apply(Command::SelectView(view)).expect("view");
            let mut harness = Harness::new(size);
            for _ in 0..8 {
                harness.idle(&model);
                harness.deliver_thumbs();
            }
            let runs = 120;
            let started = Instant::now();
            for _ in 0..runs {
                let out = harness.idle(&model);
                std::hint::black_box(out.primitives.len());
            }
            let idle = started.elapsed().as_secs_f64() * 1_000.0 / f64::from(runs);

            let started = Instant::now();
            for frame in 0..runs {
                let status = busy_status(&model, 32.0 + f64::from(frame) * 0.07);
                model.set_status(status);
                let out = harness.idle(&model);
                std::hint::black_box(out.primitives.len());
            }
            let busy = started.elapsed().as_secs_f64() * 1_000.0 / f64::from(runs);
            model.set_status(Status::default());
            println!(
                "control window frame, {}x{} {view:?}, browser + detail open, headless egui: idle {idle:.3} ms, busy {busy:.3} ms",
                size.0, size.1
            );
            worst = worst.max(idle).max(busy);
        }
    }
    // Ten frames a second of a running show must stay a rounding error next to the stage: the
    // bound is loose because this also runs unoptimised.
    assert!(worst < 12.0, "one frame took {worst:.3} ms");
}

#[test]
fn output_monitor_dock_and_master_shortcuts() {
    use mosh_app::monitor::{MasterMix, OutputMode};

    let model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);

    // Resolume default: startup OutputMode is always Off (internal monitor only).
    assert_eq!(harness.state.stage.output_mode, OutputMode::Off);
    assert_eq!(harness.state.master, MasterMix::default());
    assert!(ui::monitor_dock_width(1280.0, true) > 0.0);
    assert_eq!(ui::monitor_dock_width(833.0, true), 0.0);

    // Shift+B toggles Blackout, Shift+H toggles Hold, Alt+Enter cycles Stage output.
    let out = harness.key(&model, Key::B, Modifiers::SHIFT);
    assert!(out.commands.is_empty());
    assert!(harness.state.master.blackout);
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::SetMasterMix(harness.state.master)]
    );

    let out = harness.key(&model, Key::H, Modifiers::SHIFT);
    assert!(out.commands.is_empty());
    assert!(harness.state.master.hold);
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::SetMasterMix(harness.state.master)]
    );

    let out = harness.key(&model, Key::Enter, Modifiers::ALT);
    assert!(out.commands.is_empty());
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::ToggleStageFullscreen]
    );

    // Idle frame with blackout/hold + Mel spectrum still stays quiet (no unconditional repaint).
    for _ in 0..10 {
        harness.deliver_thumbs();
        harness.idle(&model);
    }
    let out = harness.idle(&model);
    assert!(
        out.repaint_after >= std::time::Duration::from_secs(1),
        "monitor dock must stay quiet when idle, got {:?}",
        out.repaint_after
    );
}

#[test]
fn session_mixer_footer_toggles_bypass_and_solo() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);

    // The mixer strip under layer 1's column: mute, solo, A/B, then the stop button the layout
    // reports, four equal buttons 3 points apart.
    let stop = harness.state.header_probe[0].planned.stop;
    let step = stop.width() + 3.0;
    let button = |index: f32| stop.center() - Vec2::new(step * (3.0 - index), 0.0);
    click(&mut harness, &model, button(0.0));
    assert!(harness.state.layer_mix.bypass[0], "B button toggles layer 1 bypass");
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::SetLayerMix(harness.state.layer_mix)]
    );

    click(&mut harness, &model, button(1.0));
    assert!(harness.state.layer_mix.solo[0], "S button toggles layer 1 solo");
    assert_eq!(
        std::mem::take(&mut harness.state.actions),
        vec![UiAction::SetLayerMix(harness.state.layer_mix)]
    );

    click(&mut harness, &model, button(2.0));
    assert_eq!(
        harness.state.layer_mix.bus[0],
        mosh_app::monitor::CrossfaderBus::A,
        "Bus button cycles layer 1 from Thru to Deck A"
    );
}

#[test]
fn tabbed_browser_fx_and_context_inspector_tabs() {
    use mosh_app::editor::ui::{BrowserTab, DetailTab};

    let model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));

    // Exercise every BrowserTab and DetailTab combination: builds cleanly, stays inside screen,
    // emits no spurious commands, and goes quiet when idle.
    for browser_tab in [
        BrowserTab::Visuals,
        BrowserTab::Fx,
        BrowserTab::Songs,
        BrowserTab::Presets,
        BrowserTab::Show,
    ] {
        for detail_tab in [DetailTab::Clip, DetailTab::Layer, DetailTab::Master] {
            harness.state.browser_tab = browser_tab;
            harness.state.detail_tab = detail_tab;
            for _ in 0..8 {
                harness.deliver_thumbs();
                let out = harness.idle(&model);
                assert!(
                    out.commands.is_empty(),
                    "{browser_tab:?}/{detail_tab:?}: unexpected {:?}",
                    out.commands
                );
                assert!(!out.primitives.is_empty());
            }
            let out = harness.idle(&model);
            assert!(
                out.repaint_after >= std::time::Duration::from_secs(1),
                "{browser_tab:?}/{detail_tab:?}: idle repaint {:?}",
                out.repaint_after
            );
        }
    }

    // On the FX browser tab, clicking the first row ("Mosh", which is already active on the
    // selected clip in demo_project) emits RemoveEffect for that clip.
    harness.state.browser_tab = BrowserTab::Fx;
    harness.state.detail_tab = DetailTab::Clip;
    harness.idle(&model);
    harness.idle(&model);
    // Top bar + inner margin (8) + filter (~26+4) + hint (~26) + first FX row center (~17)
    let fx_row = Pos2::new(theme::RAIL + 100.0, theme::TOP_BAR + 82.0);
    harness.pointer(&model, fx_row, None);
    harness.pointer(&model, fx_row, Some(true));
    let out = harness.pointer(&model, fx_row, Some(false));
    let clip = model.selected().expect("selected clip");
    assert!(
        out.commands
            .iter()
            .any(|cmd| matches!(cmd, Command::RemoveEffect { clip: c, .. } if *c == clip)),
        "clicking Mosh in FX tab should toggle it off, got {:?}",
        out.commands
    );
}

// ---------------------------------------------------------------------------------------------
// Screenshots without a window: rasterise egui's triangles on the CPU and write PNGs.
// ---------------------------------------------------------------------------------------------

struct Canvas {
    width: usize,
    height: usize,
    /// Premultiplied RGBA, 0..1.
    pixels: Vec<[f32; 4]>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Canvas {
        let background = theme::BG;
        Canvas {
            width,
            height,
            pixels: vec![
                [
                    f32::from(background.r()) / 255.0,
                    f32::from(background.g()) / 255.0,
                    f32::from(background.b()) / 255.0,
                    1.0
                ];
                width * height
            ],
        }
    }

    fn draw(
        &mut self,
        primitives: &[egui::ClippedPrimitive],
        textures: &HashMap<egui::TextureId, (usize, usize, Vec<egui::Color32>)>,
    ) {
        for clipped in primitives {
            let egui::epaint::Primitive::Mesh(mesh) = &clipped.primitive else {
                continue;
            };
            let Some((tex_w, tex_h, texels)) = textures.get(&mesh.texture_id) else {
                continue;
            };
            let sample = |uv: Pos2| -> [f32; 4] {
                let x = (uv.x * *tex_w as f32 - 0.5).clamp(0.0, *tex_w as f32 - 1.0);
                let y = (uv.y * *tex_h as f32 - 0.5).clamp(0.0, *tex_h as f32 - 1.0);
                let (x0, y0) = (x.floor() as usize, y.floor() as usize);
                let (x1, y1) = ((x0 + 1).min(tex_w - 1), (y0 + 1).min(tex_h - 1));
                let (fx, fy) = (x - x0 as f32, y - y0 as f32);
                let texel = |x: usize, y: usize| {
                    let c = texels[y * tex_w + x];
                    [
                        f32::from(c.r()) / 255.0,
                        f32::from(c.g()) / 255.0,
                        f32::from(c.b()) / 255.0,
                        f32::from(c.a()) / 255.0,
                    ]
                };
                let (a, b, c, d) = (texel(x0, y0), texel(x1, y0), texel(x0, y1), texel(x1, y1));
                std::array::from_fn(|i| {
                    (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy
                })
            };
            let clip = clipped.clip_rect;
            for triangle in mesh.indices.as_chunks::<3>().0 {
                let v: [&egui::epaint::Vertex; 3] =
                    std::array::from_fn(|i| &mesh.vertices[triangle[i] as usize]);
                let area = edge(v[0].pos, v[1].pos, v[2].pos);
                if area.abs() < 1e-6 {
                    continue;
                }
                let min_x = v.iter().map(|v| v.pos.x).fold(f32::MAX, f32::min).max(clip.left()).max(0.0);
                let max_x = v.iter().map(|v| v.pos.x).fold(f32::MIN, f32::max).min(clip.right());
                let min_y = v.iter().map(|v| v.pos.y).fold(f32::MAX, f32::min).max(clip.top()).max(0.0);
                let max_y = v.iter().map(|v| v.pos.y).fold(f32::MIN, f32::max).min(clip.bottom());
                let x_range = (min_x.floor() as usize)..(max_x.ceil().max(0.0) as usize).min(self.width);
                let y_range = (min_y.floor() as usize)..(max_y.ceil().max(0.0) as usize).min(self.height);
                let colors: [[f32; 4]; 3] = std::array::from_fn(|i| {
                    let c = v[i].color;
                    [
                        f32::from(c.r()) / 255.0,
                        f32::from(c.g()) / 255.0,
                        f32::from(c.b()) / 255.0,
                        f32::from(c.a()) / 255.0,
                    ]
                });
                for y in y_range {
                    for x in x_range.clone() {
                        let p = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                        if !clip.contains(p) {
                            continue;
                        }
                        let w0 = edge(v[1].pos, v[2].pos, p) / area;
                        let w1 = edge(v[2].pos, v[0].pos, p) / area;
                        let w2 = edge(v[0].pos, v[1].pos, p) / area;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let uv = Pos2::new(
                            v[0].uv.x * w0 + v[1].uv.x * w1 + v[2].uv.x * w2,
                            v[0].uv.y * w0 + v[1].uv.y * w1 + v[2].uv.y * w2,
                        );
                        let texel = sample(uv);
                        let pixel = &mut self.pixels[y * self.width + x];
                        let src: [f32; 4] = std::array::from_fn(|i| {
                            (colors[0][i] * w0 + colors[1][i] * w1 + colors[2][i] * w2) * texel[i]
                        });
                        for i in 0..4 {
                            pixel[i] = src[i] + pixel[i] * (1.0 - src[3]);
                        }
                    }
                }
            }
        }
    }

    fn png(&self) -> Vec<u8> {
        let mut raw = Vec::with_capacity((self.width * 3 + 1) * self.height);
        for row in self.pixels.chunks_exact(self.width) {
            raw.push(0);
            for pixel in row {
                for channel in &pixel[..3] {
                    raw.push((channel.clamp(0.0, 1.0) * 255.0).round() as u8);
                }
            }
        }
        let mut encoder =
            flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&raw).expect("deflate");
        let data = encoder.finish().expect("deflate");
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut chunk = |kind: &[u8; 4], body: &[u8]| {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            let mut crc = flate2::Crc::new();
            crc.update(kind);
            crc.update(body);
            out.extend_from_slice(kind);
            out.extend_from_slice(body);
            out.extend_from_slice(&crc.sum().to_be_bytes());
        };
        let mut header = Vec::new();
        header.extend_from_slice(&(self.width as u32).to_be_bytes());
        header.extend_from_slice(&(self.height as u32).to_be_bytes());
        header.extend_from_slice(&[8, 2, 0, 0, 0]);
        chunk(b"IHDR", &header);
        chunk(b"IDAT", &data);
        chunk(b"IEND", &[]);
        out
    }
}

fn edge(a: Pos2, b: Pos2, c: Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

/// Two displays, the stage full screen on the second.
fn stage_on_projector() -> ui::StageInfo {
    let display = |index: u32, width, height| ui::StageDisplay {
        index,
        name: format!("DISPLAY{}", index + 1),
        width,
        height,
        primary: index == 0,
    };
    ui::StageInfo {
        output_mode: mosh_app::monitor::OutputMode::Fullscreen { monitor_index: 1 },
        displays: vec![display(0, 2560, 1600), display(1, 1920, 1080)],
        fullscreen: true,
        ..Default::default()
    }
}

/// Render the control window to PNG files, with a running show and synthetic thumbnails.
#[test]
fn screenshots() {
    let folder = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-shots");
    std::fs::create_dir_all(&folder).expect("shots folder");
    /// One screenshot: file name, window size, view, browser open, detail open, help open.
    type Shot = (&'static str, (f32, f32), View, bool, bool, bool);
    let shots: [Shot; 33] = [
        ("session-833", (833.0, 827.0), View::Session, true, true, false),
        ("session-833-effects", (833.0, 827.0), View::Session, true, true, false),
        ("browser-packs", (1280.0, 1500.0), View::Session, true, true, false),
        ("session-1280", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1280-effects", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1920", (1920.0, 1080.0), View::Session, true, true, false),
        ("session-1474-stage", (1474.0, 872.0), View::Session, true, false, false),
        ("session-1280-reactive", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1280-motion", (1280.0, 800.0), View::Session, true, true, false),
        ("session-833-motion", (833.0, 827.0), View::Session, true, true, false),
        ("session-1474-motion", (1474.0, 872.0), View::Session, true, true, false),
        // A 2560x1600 laptop at 175%, as a first-time user has it: strip, songs, a tunnel clip.
        ("session-1474-first-songs", (1474.0, 872.0), View::Session, true, true, false),
        ("session-1280-fx-low", (1280.0, 560.0), View::Session, true, true, false),
        ("session-1280-songs", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1280-big-preview", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1280-master", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1920-master", (1920.0, 1080.0), View::Session, true, true, false),
        ("session-833-master", (833.0, 827.0), View::Session, true, true, false),
        ("session-1280-layer", (1280.0, 800.0), View::Session, true, true, false),
        ("arrangement-1280", (1280.0, 800.0), View::Arrangement, true, true, false),
        ("arrangement-1920", (1920.0, 1080.0), View::Arrangement, true, true, false),
        ("session-800", (800.0, 600.0), View::Session, false, false, false),
        ("arrangement-800", (800.0, 600.0), View::Arrangement, true, true, false),
        ("help-1280", (1280.0, 800.0), View::Session, true, true, true),
        ("help-800", (800.0, 600.0), View::Session, true, true, true),
        ("settings-1280", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1280-blackout", (1280.0, 800.0), View::Session, true, true, false),
        ("session-1280-locked", (1280.0, 800.0), View::Session, true, true, false),
        ("show-1280", (1280.0, 800.0), View::Session, true, true, false),
        ("show-833-trouble", (833.0, 827.0), View::Session, true, true, false),
        ("show-1474-trouble", (1474.0, 872.0), View::Session, true, true, false),
        ("session-1280-freeze", (1280.0, 800.0), View::Session, true, true, false),
        ("arrangement-1280-scrolled", (1280.0, 800.0), View::Arrangement, true, true, false),
    ];
    // `UI_SHOTS=master` draws only the pictures with that in their name.
    let only = std::env::var("UI_SHOTS").unwrap_or_default();
    for (name, size, view, browser, detail, help) in shots {
        if !name.contains(&only) {
            continue;
        }
        let mut model = demo_project();
        model.apply(Command::SelectView(view)).expect("view");
        model.apply(Command::SetBrowser(browser)).expect("browser");
        model.apply(Command::SetDetail(detail)).expect("detail");
        model.apply(Command::SetHelp(help)).expect("help");
        let mut status = busy_status(&model, 37.5);
        if name.ends_with("-songs") {
            status.source = SourceName(SourceKind::Song);
        }
        model.set_status(status);
        let mut harness = Harness::new(size);
        if name.ends_with("-effects") {
            harness.state.detail_page = mosh_app::editor::ui::DetailPage::Effects;
        }
        if name.ends_with("-motion") {
            harness.state.detail_page = mosh_app::editor::ui::DetailPage::Motion;
            let clip = model.selected().expect("a selected clip");
            model
                .apply(Command::SetClipTransform {
                    clip,
                    transform: mosh_core::ClipTransform {
                        x: 0.18,
                        y: -0.1,
                        scale: 0.7,
                        rotation: 12.0,
                    },
                })
                .expect("a stage position");
            model
                .apply(Command::SetTransformReact {
                    clip,
                    react: mosh_core::TransformReact {
                        mode: mosh_core::TransformMotionMode::Wiggle,
                        move_x: 0.4,
                        scale: -0.25,
                        rotation: 0.6,
                        ..Default::default()
                    },
                })
                .expect("a beat motion");
        }
        harness.state.perform_mode = name.starts_with("show-");
        if name == "show-1280" {
            harness.state.stage = stage_on_projector();
            harness.state.show_started_at = Some(-2530.0);
        }
        if name.ends_with("-1474-trouble") {
            harness.state.stage = stage_on_projector();
            harness.state.stage.output_mode = mosh_app::monitor::OutputMode::Off;
        }
        if name.ends_with("-master") {
            for (at, kind) in [EffectKind::Mosh, EffectKind::Echo].into_iter().enumerate() {
                model.apply(Command::AddMasterEffect { kind, at: None }).expect("a device");
                let mut effect = model.project().master_effects[at];
                effect.on = at == 0;
                effect.react = mosh_core::ParamMod {
                    source: mosh_core::AudioModSource::Low,
                    amount: 0.4,
                };
                model.apply(Command::SetMasterEffect { index: at, effect }).expect("reacts");
            }
            harness.state.detail_tab = mosh_app::editor::ui::DetailTab::Master;
        }
        if name.ends_with("-layer") {
            harness.state.detail_tab = mosh_app::editor::ui::DetailTab::Layer;
        }
        harness.state.show_reactive_ranges = name.ends_with("-reactive");
        if name.contains("-fx-") {
            harness.state.browser_tab = mosh_app::editor::ui::BrowserTab::Fx;
        }
        if name.contains("-first-") {
            harness.state.show_quickstart = true;
            let clip = model.project().session.scenes[0].cells[0];
            model.apply(Command::SelectClip(clip)).expect("the tunnel clip");
            model.apply(Command::SelectScene(0)).expect("its scene");
        }
        harness.state.settings_open = name.starts_with("settings-");
        harness.state.controls_locked = name.ends_with("-locked") || name == "show-1280";
        harness.state.master.blackout = name.ends_with("-blackout");
        if name.ends_with("-freeze") {
            harness.state.master.hold = true;
            harness.state.master.crossfader = 0.8;
        }
        if name.ends_with("-scrolled") {
            harness.state.follow = false;
            harness.state.scroll_beats = 10.0;
        }
        if name.ends_with("-big-preview") {
            harness.state.preview_expanded = true;
        }
        if name.ends_with("-songs") {
            harness.state.browser_tab = mosh_app::editor::ui::BrowserTab::Songs;
            harness.state.song = mosh_app::song::SongState {
                current: Some("Midnight Drive (Club Mix)".to_string()),
                playing: true,
                loading: false,
                position_s: 92.0,
                duration_s: 238.0,
                asd_bpm: Some(128.0),
                asd_markers: 4,
                queue: vec![
                    "Solar Pulse".to_string(),
                    "Velvet Horizon (VIP)".to_string(),
                ],
                ..Default::default()
            };
        }
        harness.state.recent = vec!["C:/shows/spring tour.ron".into(), "C:/shows/demo.ron".into()];
        let preview = synthetic_picture(96, 54, 0x5e_e6_c8_40_90_c0_11);
        let ctx = harness.ctx.clone();
        harness.state.set_preview(&ctx, preview);
        let mut out = harness.idle(&model);
        for _ in 0..14 {
            harness.deliver_thumbs();
            out = harness.idle(&model);
        }
        let mut canvas = Canvas::new(size.0 as usize, size.1 as usize);
        canvas.draw(&out.primitives, &harness.textures);
        let path = folder.join(format!("{name}.png"));
        std::fs::write(&path, canvas.png()).expect("write the screenshot");
        println!("screenshot: {}", path.display());
        // The picture is not a flat rectangle: the views drew, in more than the background.
        let distinct: std::collections::HashSet<[u8; 3]> = canvas
            .pixels
            .iter()
            .step_by(97)
            .map(|pixel| std::array::from_fn(|i| (pixel[i] * 255.0) as u8))
            .collect();
        assert!(distinct.len() > 40, "{name}: only {} colours", distinct.len());
    }
}

#[test]
fn resizable_sections_drag_smoothly_and_settle_idle() {
    let mut model = demo_project();
    let mut status = busy_status(&model, 16.0);
    status.queued = [None; 8];
    model.set_status(status);
    let mut harness = Harness::new((1440.0, 900.0));
    for _ in 0..4 {
        harness.idle(&model);
    }

    let browser0 = harness.state.panel_rects[0].expect("browser rect");
    let monitor0 = harness.state.panel_rects[2].expect("monitor rect");

    // Drag a panel border from `from` to `to` in smooth pointer steps.
    let drag = |h: &mut Harness, m: &EditorModel, from: Pos2, to: Pos2| {
        h.frame(m, vec![Event::PointerMoved(from)], Modifiers::NONE);
        h.frame(
            m,
            vec![Event::PointerButton {
                pos: from,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            let p = Pos2::new(
                from.x + (to.x - from.x) * t,
                from.y + (to.y - from.y) * t,
            );
            h.frame(m, vec![Event::PointerMoved(p)], Modifiers::NONE);
        }
        h.frame(
            m,
            vec![Event::PointerButton {
                pos: to,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
        h.idle(m);
    };

    // 1. Widen browser by +80px.
    drag(
        &mut harness,
        &model,
        Pos2::new(browser0.right() - 2.0, browser0.center().y),
        Pos2::new(browser0.right() + 78.0, browser0.center().y),
    );
    let browser1 = harness.state.panel_rects[0].expect("browser resized");
    assert!(
        browser1.width() > browser0.width() + 40.0,
        "browser did not widen: before={} after={}",
        browser0.width(),
        browser1.width()
    );

    // 2. Grow detail panel taller by dragging its top edge up by 90px.
    let detail0 = harness.state.panel_rects[1].expect("detail rect");
    drag(
        &mut harness,
        &model,
        Pos2::new(detail0.center().x, detail0.top() + 2.0),
        Pos2::new(detail0.center().x, detail0.top() - 88.0),
    );
    let detail1 = harness.state.panel_rects[1].expect("detail resized");
    assert!(
        detail1.height() > detail0.height() + 40.0,
        "detail did not grow taller: before={} after={}",
        detail0.height(),
        detail1.height()
    );

    // 3. Widen output monitor dock by dragging its left edge left by 90px.
    let monitor_before = harness.state.panel_rects[2].expect("monitor before drag");
    drag(
        &mut harness,
        &model,
        Pos2::new(monitor_before.left() + 2.0, monitor_before.center().y),
        Pos2::new(monitor_before.left() - 88.0, monitor_before.center().y),
    );
    let monitor1 = harness.state.panel_rects[2].expect("monitor resized");
    assert!(
        monitor1.width() > monitor0.width() + 40.0,
        "monitor dock did not widen: before={} after={}",
        monitor0.width(),
        monitor1.width()
    );

    // Idle repaint silence must still hold after resizing.
    let mut idle_out = harness.idle(&model);
    for _ in 0..10 {
        harness.deliver_thumbs();
        idle_out = harness.idle(&model);
    }
    assert!(
        idle_out.repaint_after >= std::time::Duration::from_secs(1),
        "repaint storm after resize: {:?}",
        idle_out.repaint_after
    );
}

#[test]
fn default_transition_controls_emit_commands() {
    let mut model = demo_project();
    model.set_status(busy_status(&model, 16.0));
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.detail_tab = mosh_app::editor::ui::DetailTab::Master;
    for _ in 0..4 {
        harness.idle(&model);
    }

    // A kind and a length, each one click in the Master tab's "DEFAULT TRANSITION" section.
    for label in ["Melt", "4b"] {
        let commands = click_text(&mut harness, &model, label);
        assert!(
            commands.iter().any(|c| matches!(c, Command::SetDefaultTransition { .. })),
            "clicking {label:?} did not emit Command::SetDefaultTransition: {commands:?}"
        );
        for command in commands {
            model.apply(command).expect("apply default transition command");
        }
    }
}

#[test]
fn midi_learn_mode_tap_tempo_and_crossfader_ui() {
    let mut model = demo_project();
    let mut status = busy_status(&model, 16.0);
    status.queued = [None; 8];
    model.set_status(status);
    let mut harness = Harness::new((1280.0, 800.0));
    for _ in 0..4 {
        harness.idle(&model);
    }

    // Pressing `T` fires UiAction::TapTempo without touching project state.
    let _tap = harness.frame(
        &model,
        vec![Event::Key {
            key: Key::T,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    let tap_actions = std::mem::take(&mut harness.state.actions);
    assert!(
        tap_actions.contains(&UiAction::TapTempo),
        "expected TapTempo action, got {:?}",
        tap_actions
    );

    // Pressing Ctrl+M toggles MIDI Learn mode on; Escape exits it cleanly.
    let enter = harness.frame(
        &model,
        vec![Event::Key {
            key: Key::M,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }],
        Modifiers::COMMAND,
    );
    assert!(harness.state.midi_learn_mode, "Ctrl+M should enter MIDI Learn mode");
    assert!(enter.commands.is_empty());
    harness.state.actions.clear();

    // Render one frame with MIDI Learn overlays active across Session + Monitor + Detail.
    let midi_frame = harness.idle(&model);
    assert!(
        midi_frame.primitives.len() > 20,
        "MIDI Learn mode must render overlays on top of visible controls"
    );

    // Clicking a MIDI-mapped control while in MIDI Learn mode arms it without toggling Blackout.
    let mon = harness.state.panel_rects[2].expect("monitor rect");
    let before_bo = harness.state.master.blackout;
    // Click across the BO/HOLD row inside the Monitor dock; verify no blackout toggle occurs.
    let bo_probe = Pos2::new(mon.right() - 78.0, mon.top() + 190.0);
    harness.pointer(&model, bo_probe, Some(true));
    harness.pointer(&model, bo_probe, Some(false));
    assert_eq!(
        harness.state.master.blackout, before_bo,
        "MIDI Learn overlay must suppress normal Blackout toggle"
    );

    let _exit = harness.frame(
        &model,
        vec![Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }],
        Modifiers::NONE,
    );
    assert!(!harness.state.midi_learn_mode, "Esc should exit MIDI Learn mode");
    let exit_actions = std::mem::take(&mut harness.state.actions);
    assert!(
        exit_actions.contains(&UiAction::ArmMidiLearn(None)),
        "expected ArmMidiLearn(None), got {:?}",
        exit_actions
    );

    // Expanded preview mode widens the Output Monitor dock substantially and stays idle.
    let norm_w = harness.state.panel_rects[2].expect("monitor rect").width();
    harness.state.preview_expanded = true;
    harness.idle(&model);
    let big_w = harness.state.panel_rects[2].expect("expanded monitor rect").width();
    assert!(
        big_w > norm_w + 150.0,
        "expanded preview should widen monitor dock: norm={norm_w}, big={big_w}"
    );
    harness.state.preview_expanded = false;

    // Idle silence holds after MIDI Learn + Tap Tempo interactions.
    let mut idle_out = harness.idle(&model);
    for _ in 0..8 {
        harness.deliver_thumbs();
        idle_out = harness.idle(&model);
    }
    assert!(
        idle_out.repaint_after >= std::time::Duration::from_secs(1),
        "repaint storm after MIDI/Tap UI: {:?}",
        idle_out.repaint_after
    );
}

#[test]
fn the_delete_layer_button_asks_for_confirmation() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);

    // The `×` button is on a row above the Stop button a hand reaches for during a show.
    let header = harness.state.header_probe[1];
    assert!(header.planned.remove.bottom() < header.planned.stop.top());
    let del_pos = header.planned.remove.center();
    harness.pointer(&model, del_pos, None);
    harness.pointer(&model, del_pos, Some(true));
    let out = harness.pointer(&model, del_pos, Some(false));
    assert!(
        out.commands.is_empty(),
        "clicking delete must ask for confirmation before emitting RemoveLayer"
    );
    assert_eq!(harness.state.confirm_delete_layer, Some(1));

    // Render the confirmation modal, then dismiss with Escape without deleting.
    let modal_frame = harness.idle(&model);
    assert!(!modal_frame.primitives.is_empty());
    let esc = harness.key(&model, Key::Escape, Modifiers::NONE);
    assert!(esc.commands.is_empty());
    assert_eq!(harness.state.confirm_delete_layer, None);
}

#[test]
fn modal_open_blocks_background_shortcuts_and_esc_closes_it() {
    let mut model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);

    // 1. Settings modal blocks Delete, 0, 1-9, and Shift+B; Escape closes it.
    harness.state.settings_open = true;
    harness.idle(&model);
    for (key, mods) in [
        (Key::Delete, Modifiers::NONE),
        (Key::Num0, Modifiers::NONE),
        (Key::Num1, Modifiers::NONE),
        (Key::Num2, Modifiers::NONE),
        (Key::Num3, Modifiers::NONE),
        (Key::B, Modifiers::SHIFT),
    ] {
        let out = harness.key(&model, key, mods);
        assert!(
            out.commands.is_empty(),
            "Settings modal allowed {key:?} ({mods:?}) to emit {:?}",
            out.commands
        );
        assert!(
            !harness.state.master.blackout,
            "Settings modal allowed Shift+B to toggle blackout"
        );
    }
    let esc = harness.key(&model, Key::Escape, Modifiers::NONE);
    assert!(esc.commands.is_empty());
    assert!(!harness.state.settings_open, "Esc must close Settings modal");

    // 2. Help modal blocks Delete, 0, 1-9, and Shift+B; Escape closes it.
    model.apply(Command::SetHelp(true)).expect("help");
    harness.idle(&model);
    for (key, mods) in [
        (Key::Delete, Modifiers::NONE),
        (Key::Num0, Modifiers::NONE),
        (Key::Num1, Modifiers::NONE),
        (Key::Num2, Modifiers::NONE),
        (Key::Num3, Modifiers::NONE),
        (Key::B, Modifiers::SHIFT),
    ] {
        let out = harness.key(&model, key, mods);
        assert!(
            out.commands.is_empty(),
            "Help modal allowed {key:?} ({mods:?}) to emit {:?}",
            out.commands
        );
        assert!(
            !harness.state.master.blackout,
            "Help modal allowed Shift+B to toggle blackout"
        );
    }
    let esc = harness.key(&model, Key::Escape, Modifiers::NONE);
    assert_eq!(esc.commands, vec![Command::SetHelp(false)]);
}

#[test]
fn empty_session_slot_selection_and_ctrl_v_paste() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);

    // Copy the currently selected clip with Ctrl+C.
    let copy_out = harness.key(&model, Key::C, Modifiers::COMMAND);
    assert!(copy_out.commands.is_empty());
    let copied_name = harness
        .state
        .clipboard_clip
        .as_ref()
        .expect("Ctrl+C populates clipboard_clip")
        .name
        .clone();

    let slot_center =
        |harness: &Harness, layer, scene| slot_rect(harness, layer, scene).center();

    // Single-click empty slot (2, 0): selects empty cell, selects layer 2, and selects scene 0.
    let empty_pos = slot_center(&harness, 2, 0);
    harness.pointer(&model, empty_pos, None);
    harness.pointer(&model, empty_pos, Some(true));
    let click_out = harness.pointer(&model, empty_pos, Some(false));
    assert_eq!(harness.state.selected_empty_cell, Some((2, 0)));
    assert_eq!(harness.state.selected_layer, 2);
    assert_eq!(click_out.commands, vec![Command::SelectScene(0)]);
    for cmd in click_out.commands {
        model.apply(cmd).expect("select scene");
    }
    harness.idle(&model);

    // Press Ctrl+V: pastes copied clip into (2, 0) and clears selected_empty_cell.
    let paste_out = harness.key(&model, Key::V, Modifiers::COMMAND);
    assert_eq!(paste_out.commands.len(), 1, "expected one PasteClip command: {:?}", paste_out.commands);
    match &paste_out.commands[0] {
        Command::PasteClip { layer, scene, clip } => {
            assert_eq!((*layer, *scene), (2, 0));
            assert_eq!(clip.name, copied_name);
        }
        other => panic!("expected PasteClip, got {other:?}"),
    }
    assert_eq!(harness.state.selected_empty_cell, None);
    for cmd in paste_out.commands {
        model.apply(cmd).expect("apply paste");
    }
    assert!(
        model.project().session.scenes[0].cells[2].is_some(),
        "empty slot (2, 0) should now contain the pasted clip"
    );

    // Clicking empty slot (2, 1) selects it, and then clicking filled slot (0, 0) clears it.
    let empty2 = slot_center(&harness, 2, 1);
    harness.pointer(&model, empty2, None);
    harness.pointer(&model, empty2, Some(true));
    harness.pointer(&model, empty2, Some(false));
    assert_eq!(harness.state.selected_empty_cell, Some((2, 1)));

    let filled = slot_center(&harness, 0, 0);
    harness.pointer(&model, filled, None);
    harness.pointer(&model, filled, Some(true));
    harness.pointer(&model, filled, Some(false));
    assert_eq!(
        harness.state.selected_empty_cell, None,
        "clicking a filled slot must clear selected_empty_cell"
    );
}

#[test]
fn timeline_right_click_empty_lane_space_captures_ppq_and_shows_add_menu() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Arrangement)).expect("arrangement");
    // Ensure status.ppq differs from where we will right-click (37.5 vs 118.0).
    model.set_status(busy_status(&model, 37.5));
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.follow = false;
    // Lane 0 has kaleido ending at 112.0 and swarm starting at 128.0; 112..128 is empty.
    harness.state.scroll_beats = 100.0;
    harness.idle(&model);
    harness.idle(&model);

    let timeline_left = LEFT + 178.0;
    let lanes_top = theme::TOP_BAR + 44.0;
    let lane0_y = lanes_top + harness.state.lane_h * 0.5;
    let empty_x = timeline_left + 14.0 * (118.0 - 100.0);
    let empty_pos = Pos2::new(empty_x, lane0_y);

    // Secondary-click empty space on lane 0 while SpanRef { lane: 0, index: 1 } is selected.
    let open_context_menu = |harness: &mut Harness, model: &EditorModel| {
        harness.frame(model, vec![Event::PointerMoved(empty_pos)], Modifiers::NONE);
        harness.frame(
            model,
            vec![Event::PointerButton {
                pos: empty_pos,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
        harness.frame(
            model,
            vec![Event::PointerButton {
                pos: empty_pos,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            Modifiers::NONE,
        );
    };
    open_context_menu(&mut harness, &model);
    let ctx_ppq = harness
        .state
        .timeline_ctx_ppq
        .expect("right-clicking timeline must store timeline_ctx_ppq");
    assert!(
        (ctx_ppq - 118.0).abs() < 0.5,
        "expected timeline_ctx_ppq near 118.0, got {ctx_ppq}"
    );
    harness.idle(&model);
    assert!(
        egui::Popup::is_any_open(&harness.ctx),
        "right-clicking timeline lane must open the context menu"
    );

    // Clicking inside the open context menu must insert at bar 30 (116.0), NEVER Duplicate/Delete
    // the unrelated selected span and NEVER insert at status.ppq (37.5).
    let mut added_at: Option<f64> = None;
    for dy in (24..=120).step_by(8) {
        if !egui::Popup::is_any_open(&harness.ctx) {
            open_context_menu(&mut harness, &model);
            harness.idle(&model);
        }
        let probe = Pos2::new(empty_x + 36.0, lane0_y + dy as f32);
        harness.pointer(&model, probe, None);
        harness.pointer(&model, probe, Some(true));
        let out = harness.pointer(&model, probe, Some(false));
        for cmd in &out.commands {
            assert!(
                !matches!(cmd, Command::DuplicateSpan(_) | Command::RemoveSpan(_)),
                "empty-space context menu must not show Duplicate/Delete: {cmd:?}"
            );
            if let Command::AddSpan {
                lane, start_ppq, ..
            } = cmd
            {
                assert_eq!(*lane, 0);
                added_at = Some(*start_ppq);
            }
        }
        if added_at.is_some() {
            break;
        }
    }
    assert_eq!(
        added_at,
        Some(116.0),
        "Add Clip menu should insert snapped to bar 30 (116.0), not status.ppq (37.5)"
    );

    // Clicking a block on lane 1 (spectrum at 16..64) updates selected_layer = 1 for MIDI Learn.
    harness.state.scroll_beats = 0.0;
    harness.state.selected_layer = 0;
    harness.idle(&model);
    let lane1_block = Pos2::new(timeline_left + 14.0 * 24.0, lanes_top + harness.state.lane_h * 1.5);
    harness.pointer(&model, lane1_block, None);
    harness.pointer(&model, lane1_block, Some(true));
    let out = harness.pointer(&model, lane1_block, Some(false));
    assert_eq!(harness.state.selected_layer, 1);
    assert!(
        out.commands
            .contains(&Command::SelectSpan(SpanRef { lane: 1, index: 0 })),
        "expected SelectSpan on lane 1, got {:?}",
        out.commands
    );
}

#[test]
fn all_15_fx_chips_and_inspector_modes_build_cleanly() {
    use mosh_app::editor::ui::{DetailPage, DetailTab, widgets};

    let mut model = demo_project();
    let clip = model.selected().expect("selected clip");
    for &kind in widgets::ALL_EFFECTS {
        if !model
            .clip(clip)
            .expect("clip")
            .effects
            .iter()
            .any(|slot| slot.kind == kind)
        {
            model
                .apply(Command::AddEffect { clip, kind })
                .expect("add effect");
        }
    }
    assert_eq!(
        model.clip(clip).expect("clip").effects.len(),
        15,
        "all 15 FX slots should be present"
    );

    // Add a classic 4-param clip, a camera clip, an overlay clip, and a text clip.
    model
        .apply(Command::SetCell {
            layer: 0,
            scene: 3,
            source: ClipSource::Visualizer("tunnel".to_string()),
        })
        .expect("tunnel");
    let tunnel_id = model.selected().expect("tunnel id");
    model
        .apply(Command::SetCell {
            layer: 1,
            scene: 3,
            source: ClipSource::Visualizer("camera".to_string()),
        })
        .expect("camera");
    let camera_id = model.selected().expect("camera id");
    model
        .apply(Command::SetCell {
            layer: 1,
            scene: 4,
            source: ClipSource::Visualizer("overlay".to_string()),
        })
        .expect("overlay");
    let overlay_id = model.selected().expect("overlay id");

    for size in [(800.0, 600.0), (833.0, 827.0), (1280.0, 800.0)] {
        let mut harness = Harness::new(size);
        harness.state.custom_shaders = vec!["pulse_ring".to_string()];
        let screen = Rect::from_min_size(Pos2::ZERO, harness.size).expand(0.5);

        for target_clip in [clip, tunnel_id, camera_id, overlay_id] {
            model
                .apply(Command::SelectClip(Some(target_clip)))
                .expect("select clip");
            for tab in [DetailTab::Clip, DetailTab::Layer, DetailTab::Master] {
                harness.state.detail_tab = tab;
                for page in [DetailPage::Parameters, DetailPage::Effects, DetailPage::Motion] {
                    harness.state.detail_page = page;
                    for reactive in [false, true] {
                        harness.state.show_reactive_ranges = reactive;
                        let out = harness.idle(&model);
                        assert!(
                            out.commands.is_empty(),
                            "{size:?} {tab:?} {page:?} reactive={reactive}: {:?}",
                            out.commands
                        );
                        assert!(!out.primitives.is_empty());
                        for primitive in &out.primitives {
                            assert!(
                                screen.contains_rect(primitive.clip_rect.intersect(screen)),
                                "{size:?} {tab:?}: clip {:?}",
                                primitive.clip_rect
                            );
                        }
                    }
                }
            }
        }
        harness.state.midi_learn_mode = true;
        for tab in [DetailTab::Clip, DetailTab::Layer, DetailTab::Master] {
            harness.state.detail_tab = tab;
            let out = harness.idle(&model);
            assert!(out.commands.is_empty());
            assert!(!out.primitives.is_empty());
        }
    }
}

#[test]
fn stage_preview_drag_moves_and_resets_clip_transform() {
    let mut model = demo_project();
    let clip_id = model.selected().expect("selected clip");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.idle(&model);

    let mon = harness.state.panel_rects[2].expect("monitor rect");
    let inner_w = mon.width() - 20.0;
    let vp_h = (inner_w * 9.0 / 16.0).round();
    let vp = Rect::from_min_size(
        Pos2::new(mon.left() + 10.0, mon.top() + 32.0),
        Vec2::new(inner_w, vp_h),
    );
    let center = vp.center();

    // Hovering inside preview stays quiet.
    let hover = harness.pointer(&model, center, None);
    assert!(hover.commands.is_empty(), "hovering preview must emit no commands");

    // Drag center right +42px and down +24px -> updates ClipTransform x/y.
    let down = harness.pointer(&model, center, Some(true));
    model.apply_all(down.commands);
    let moved = harness.pointer(&model, Pos2::new(center.x + 42.0, center.y + 24.0), None);
    assert!(
        moved
            .commands
            .iter()
            .any(|c| matches!(c, Command::SetClipTransform { clip, .. } if *clip == clip_id)),
        "dragging in Stage Preview must emit SetClipTransform: {:?}",
        moved.commands
    );
    model.apply_all(moved.commands);
    let up = harness.pointer(&model, Pos2::new(center.x + 42.0, center.y + 24.0), Some(false));
    model.apply_all(up.commands);

    let xf = model.clip(clip_id).expect("clip").transform;
    assert!(xf.x > 0.1 && xf.y > 0.1, "expected positive move, got {xf:?}");

    // Render with the non-identity transform (shows Reset pill), then click Reset pill.
    harness.idle(&model);
    let reset_center = Pos2::new(vp.left() + 26.0, vp.bottom() - 16.0);
    let p_down = harness.pointer(&model, reset_center, Some(true));
    model.apply_all(p_down.commands);
    let p_up = harness.pointer(&model, reset_center, Some(false));
    model.apply_all(p_up.commands);
    assert!(
        model.clip(clip_id).expect("clip").transform.is_identity(),
        "clicking Reset pill must restore identity transform"
    );
}

/// The panels used to grow by themselves: content a few pixels larger than its panel became the
/// panel's next size, every frame, until it hit the ceiling, and that was then saved. Whatever is
/// open in them, a panel is the size it was given until someone drags its border.
#[test]
fn panels_never_resize_themselves() {
    use mosh_app::editor::ui::{BrowserTab, DetailPage, DetailTab, panels_to_remember};

    let mut model = demo_project();
    let fluid = model.selected().expect("a clip with eight parameters");
    let tunnel = model.project().session.scenes[0].cells[0].expect("a four-parameter clip");
    let song = |frame: usize| mosh_app::song::SongState {
        current: Some("balas como lineas v1 mix, a title too long for the card".to_string()),
        playing: true,
        position_s: 13.0 + frame as f64 / 60.0,
        duration_s: 255.0,
        asd_bpm: Some(123.0),
        queue: (0..12).map(|i| format!("Queued song {i} with quite a long name")).collect(),
        ..Default::default()
    };
    let sizes = |h: &Harness| -> [f32; 3] {
        let [browser, detail, monitor] = h.state.panel_rects;
        [
            browser.expect("browser").width(),
            detail.expect("detail").height(),
            monitor.map_or(0.0, |rect| rect.width()),
        ]
    };
    let mut cases = 0;
    for size in [(833.0, 827.0), (1280.0, 800.0), (1474.0, 872.0), (1920.0, 1080.0)] {
        for view in [View::Session, View::Arrangement] {
            model.apply(Command::SelectView(view)).expect("view");
            let mut harness = Harness::new(size);
            harness.idle(&model);
            let start = sizes(&harness);
            let mut check = |harness: &mut Harness, what: &str, frames: usize, model: &mut EditorModel| {
                cases += 1;
                for frame in 0..frames {
                    model.set_status(busy_status(model, 16.0 + frame as f64 * 0.04));
                    harness.state.song = song(frame);
                    harness.idle(model);
                    harness.deliver_thumbs();
                    harness.state.saved_panels = panels_to_remember(&harness.state);
                }
                let now = sizes(harness);
                for i in 0..3 {
                    assert!(
                        (now[i] - start[i]).abs() <= 0.5,
                        "{size:?} {view:?} {what}: panel {i} went from {} to {}",
                        start[i],
                        now[i]
                    );
                }
            };
            for tab in [
                BrowserTab::Songs,
                BrowserTab::Visuals,
                BrowserTab::Fx,
                BrowserTab::Presets,
                BrowserTab::Show,
            ] {
                harness.state.browser_tab = tab;
                check(&mut harness, &format!("{tab:?}"), 40, &mut model);
            }
            harness.state.browser_tab = BrowserTab::Songs;
            for clip in [fluid, tunnel] {
                model.apply(Command::SelectClip(Some(clip))).expect("select");
                for (tab, reactive) in [
                    (DetailTab::Clip, false),
                    (DetailTab::Clip, true),
                    (DetailTab::Layer, false),
                    (DetailTab::Master, false),
                ] {
                    for page in [DetailPage::Parameters, DetailPage::Effects, DetailPage::Motion] {
                        harness.state.detail_tab = tab;
                        harness.state.detail_page = page;
                        harness.state.show_reactive_ranges = reactive;
                        check(
                            &mut harness,
                            &format!("{tab:?} {page:?} reactive={reactive}"),
                            30,
                            &mut model,
                        );
                    }
                }
            }
            harness.state.monitor_audio_open = true;
            check(&mut harness, "audio spectrum open", 40, &mut model);

            // The wide preview and Perform mode are temporary: back out of them and the dock is
            // the width it was, and that is the width which was remembered.
            for _ in 0..10 {
                harness.state.preview_expanded = true;
                harness.idle(&model);
                harness.state.saved_panels = panels_to_remember(&harness.state);
                harness.state.preview_expanded = false;
                harness.state.perform_mode = true;
                harness.idle(&model);
                harness.state.saved_panels = panels_to_remember(&harness.state);
                harness.state.perform_mode = false;
            }
            check(&mut harness, "after Wide and Perform", 10, &mut model);

            // A restart: the remembered sizes open the same panels.
            let saved = harness.state.saved_panels;
            for _ in 0..5 {
                harness = Harness::new(size);
                harness.state.saved_panels = saved.map(ui::restored_panels);
                check(&mut harness, "after a restart", 6, &mut model);
                assert_eq!(harness.state.saved_panels, saved, "{size:?} {view:?}");
            }
        }
    }
    println!("{cases} panel cases, no drift over 0.5 px");

    // However low the window and tall the detail panel, the Session keeps a header, a row of
    // clips and its footer above it: the two never share a pixel.
    model.apply(Command::SelectView(View::Session)).expect("session");
    for height in (470..=1100).step_by(30) {
        for quickstart in [false, true] {
            let mut harness = Harness::new((1280.0, height as f32));
            harness.state.saved_panels = Some([212, 440, 268]);
            harness.state.show_quickstart = quickstart;
            harness.idle(&model);
            harness.idle(&model);
            let strip = if quickstart { theme::QUICKSTART } else { 0.0 };
            let top = theme::TOP_BAR + strip;
            let detail = harness.state.panel_rects[1].expect("detail");
            let left = detail.top() - top;
            assert!(left >= 180.0, "{height}: {left} px left for the Session");
            assert!((detail.bottom() - (height as f32 - theme::ROW)).abs() <= 1.0, "{detail:?}");
        }
    }

    // What the runaway panels left in `windows.txt` is not restored.
    assert_eq!(ui::restored_panels([420, 560, 781]), ui::default_panels());
    assert_eq!(ui::restored_panels([300, 293, 360]), [300, 293, 360]);
}

/// The Motion face of the Clip tab is where Stage Position and Beat Motion are edited: a click on
/// a source chip, a shape, a depth fader and a position fader each land as one command.
#[test]
fn the_motion_page_edits_stage_position_and_beat_motion() {
    use mosh_app::editor::ui::DetailPage;
    use mosh_core::{AudioModSource, TransformMotionMode};

    let mut model = demo_project();
    let clip_id = model.selected().expect("selected clip");
    let mut harness = Harness::new((1280.0, 1100.0));
    harness.state.detail_page = DetailPage::Motion;
    harness.idle(&model);
    harness.idle(&model);

    // Three sections side by side along the bottom: position, drive, depth.
    let inner = harness.state.panel_rects[1].expect("detail rect").shrink(8.0);
    let out = harness.idle(&model);
    let heading = |text: &str| out.find_text(text).unwrap_or_else(|| panic!("{text:?}"));
    let (position, drive, depth) =
        (heading("STAGE POSITION"), heading("BEAT MOTION"), heading("MOTION DEPTH"));
    assert!(position.right() < drive.left() && drive.right() < depth.left());
    let column = |from: Rect, to: f32| {
        Rect::from_min_max(Pos2::new(from.left(), from.bottom() + 4.0), Pos2::new(to, inner.bottom()))
    };
    let sections = [
        column(position, drive.left() - 12.0),
        column(drive, depth.left() - 12.0),
        column(depth, inner.right()),
    ];

    // Click down one section, applying what each click emits.
    let sweep = |model: &mut EditorModel, harness: &mut Harness, section: &Rect, share: f32| {
        let mut y = section.top();
        while y < section.bottom() {
            let p = Pos2::new(section.left() + section.width() * share, y);
            let down = harness.pointer(model, p, Some(true));
            model.apply_all(down.commands);
            let up = harness.pointer(model, p, Some(false));
            model.apply_all(up.commands);
            y += 6.0;
        }
    };

    // Drive section, right-hand side: the "Mid" and "Onset" chips, then "Wiggle".
    sweep(&mut model, &mut harness, &sections[1], 0.85);
    let motion = model.clip(clip_id).expect("clip").transform_react;
    assert_eq!(motion.mode, TransformMotionMode::Wiggle, "{motion:?}");
    assert_eq!(motion.source, AudioModSource::Onset, "{motion:?}");

    // Depth section: every fader clicked three quarters of the way along is a positive depth,
    // and Variability and Smooth follow the hand.
    sweep(&mut model, &mut harness, &sections[2], 0.75);
    let motion = model.clip(clip_id).expect("clip").transform_react;
    for depth in [motion.move_x, motion.move_y, motion.scale, motion.rotation] {
        assert!((depth - 0.5).abs() < 0.08, "{motion:?}");
    }
    assert!((motion.variability - 0.75).abs() < 0.05, "{motion:?}");
    assert!((motion.smooth - 0.75).abs() < 0.05, "{motion:?}");
    assert!(!motion.is_inactive());

    // Position section: a click left of centre on each fader moves the clip up and left, shrinks
    // it and turns it anticlockwise.
    sweep(&mut model, &mut harness, &sections[0], 0.2);
    let xf = model.clip(clip_id).expect("clip").transform;
    assert!(xf.x < -0.1 && xf.y < -0.1 && xf.scale < 0.9 && xf.rotation < -10.0, "{xf:?}");
}

#[test]
fn songs_tab_exposes_asd_warp_button_and_strip() {
    let model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.browser_tab = ui::BrowserTab::Songs;
    harness.idle(&model);
    harness.idle(&model);

    let browser = harness.state.panel_rects[0].expect("browser rect");
    let find_pick_asd = |h: &mut Harness, m: &EditorModel, x: f32, y_range: std::ops::RangeInclusive<i32>| -> bool {
        for y in y_range.step_by(4) {
            let p = Pos2::new(x, browser.top() + y as f32);
            let _ = h.pointer(m, p, None);
            let _ = h.pointer(m, p, Some(true));
            let _ = h.pointer(m, p, Some(false));
            let actions = std::mem::take(&mut h.state.actions);
            if actions.contains(&UiAction::PickAsdFile) {
                return true;
            }
        }
        false
    };

    // 1. Top row `+ .asd warp` button below the `8..30` browser tab strip.
    assert!(
        find_pick_asd(&mut harness, &model, browser.left() + browser.width() * 0.75, 38..=66),
        "expected `+ .asd warp` button to emit PickAsdFile (browser={browser:?}, tab={:?})",
        harness.state.browser_tab
    );

    // 2. Now Playing card without `.asd`: dedicated warp strip prompts `+ .asd`.
    harness.state.song = mosh_app::song::SongState {
        current: Some("Unwarped Track".to_string()),
        playing: true,
        duration_s: 180.0,
        position_s: 12.0,
        asd_bpm: None,
        asd_markers: 0,
        ..Default::default()
    };
    harness.idle(&model);
    assert!(
        find_pick_asd(&mut harness, &model, browser.center().x, 108..=136),
        "expected unwarped `.asd` strip in Now Playing card to emit PickAsdFile"
    );

    // 3. Now Playing card with active `.asd`: warp pill also opens `.asd` picker on click.
    harness.state.song.asd_bpm = Some(128.0);
    harness.state.song.asd_markers = 8;
    harness.idle(&model);
    assert!(
        find_pick_asd(&mut harness, &model, browser.center().x, 108..=136),
        "expected active `.asd` strip in Now Playing card to emit PickAsdFile"
    );
}

#[test]
fn bpm_click_away_unchanged_never_overrides_and_manual_badge_resets_to_auto() {
    let mut model = demo_project();
    let mut status = busy_status(&model, 16.0);
    status.tempo_bpm = 127.6;
    status.tempo_source = TempoSource::Audio;
    status.manual_bpm = false;
    model.set_status(status);

    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    let out = harness.idle(&model);

    // (a) Readout shows one decimal place ("127.6"); clicking BPM then clicking elsewhere
    // unchanged must NOT emit SetManualBpm.
    let bpm_rect = out
        .find_text("127.6")
        .expect("BPM readout should render with one decimal place (127.6)");
    assert!(out.contains_text("AUDIO"), "Audio tempo source pill should render");

    let bpm_pos = bpm_rect.center();
    harness.pointer(&model, bpm_pos, None);
    harness.pointer(&model, bpm_pos, Some(true));
    harness.pointer(&model, bpm_pos, Some(false));
    assert!(harness.state.bpm_edit_open, "clicking BPM should open inline editor");
    assert_eq!(harness.state.bpm_edit_seed, "127.6");

    // Let the inline TextEdit render and hold focus, then click elsewhere unchanged.
    harness.idle(&model);
    let elsewhere = Pos2::new(640.0, 400.0);
    harness.pointer(&model, elsewhere, None);
    harness.pointer(&model, elsewhere, Some(true));
    harness.pointer(&model, elsewhere, Some(false));
    harness.idle(&model);

    assert!(!harness.state.bpm_edit_open, "clicking elsewhere should close BPM editor");
    let actions = std::mem::take(&mut harness.state.actions);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, UiAction::SetManualBpm(_))),
        "clicking BPM and clicking away unchanged must never emit SetManualBpm, got {actions:?}"
    );

    // (b) TempoSource::Manual displays clickable "MANUAL ×" badge; clicking emits SetManualBpm(None).
    status.tempo_source = TempoSource::Manual;
    status.manual_bpm = true;
    model.set_status(status);
    let out = harness.idle(&model);
    let manual_rect = out
        .find_text("MANUAL ×")
        .expect("TempoSource::Manual should render clickable 'MANUAL ×' pill");
    let p = manual_rect.center();
    harness.pointer(&model, p, None);
    harness.pointer(&model, p, Some(true));
    harness.pointer(&model, p, Some(false));
    let actions = std::mem::take(&mut harness.state.actions);
    assert!(
        actions.contains(&UiAction::SetManualBpm(None)),
        "clicking 'MANUAL ×' must emit SetManualBpm(None), got {actions:?}"
    );

    // Fallback when a caller sets manual_bpm: true while leaving tempo_source at default (Audio).
    status.tempo_source = TempoSource::Audio;
    status.manual_bpm = true;
    model.set_status(status);
    let out = harness.idle(&model);
    assert!(
        out.find_text("MANUAL ×").is_some(),
        "manual_bpm: true fallback should still render 'MANUAL ×'"
    );
}

#[test]
fn top_bar_compact_labels_and_1280_song_priority() {
    let laptop = ui::top_bar_plan(1280.0);
    assert!(
        laptop.song > 0.0 && !laptop.frame,
        "at 1280 px song must stay visible while GPU/CPU frame ms yields first: {laptop:?}"
    );

    let model = demo_project();
    let mut harness = Harness::new((833.0, 827.0));
    harness.idle(&model);
    let out = harness.idle(&model);
    assert!(out.find_text("Arr").is_some(), "compact label 'Arr' should render");
    assert!(out.find_text("Sess").is_some(), "compact VIEW label 'Sess' should render");
    assert!(out.find_text("Man").is_some(), "compact mode label 'Man' should render");
    assert!(out.find_text("Auto").is_some(), "compact mode label 'Auto' should render");
    assert!(
        out.find_text("Time").is_none(),
        "ambiguous compact label 'Time' must never appear"
    );
}

#[test]
fn narrow_width_833_keeps_compact_output_monitor_strip_and_blackout() {
    let model = demo_project();
    let mut harness = Harness::new((833.0, 827.0));
    harness.idle(&model);
    let out = harness.idle(&model);

    assert_eq!(ui::monitor_dock_width(833.0, true), 0.0);
    assert!(
        harness.state.preview_shown,
        "at 833 px compact Output Monitor strip must keep state.preview_shown = true"
    );
    let blk_rect = out
        .find_text("BLK")
        .expect("compact Output Monitor strip at 833 px must render a BLK Blackout button");
    assert!(
        out.find_text("HOLD").is_some(),
        "compact Output Monitor strip at 833 px must render a HOLD button"
    );

    let p = blk_rect.center();
    harness.pointer(&model, p, None);
    harness.pointer(&model, p, Some(true));
    harness.pointer(&model, p, Some(false));
    assert!(
        harness.state.master.blackout,
        "clicking BLK in compact monitor strip must toggle blackout"
    );
    let actions = std::mem::take(&mut harness.state.actions);
    assert!(
        actions.contains(&UiAction::SetMasterMix(harness.state.master)),
        "clicking BLK must emit UiAction::SetMasterMix, got {actions:?}"
    );
}

#[test]
fn autopilot_layer_2_at_level_1_renders_gated_badge() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    model.apply(Command::SetMode(ShowMode::Autopilot)).expect("autopilot");
    let mut status = busy_status(&model, 16.0);
    status.level = 1;
    model.set_status(status);

    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    let out = harness.idle(&model);

    let gated_rects: Vec<Rect> = out
        .texts
        .iter()
        .filter(|t| t.text == "gated")
        .map(|t| t.rect)
        .collect();
    assert!(
        !gated_rects.is_empty(),
        "expected 'gated' badge in Autopilot on Layer 2+ at Level 1"
    );
    let layer1_opacity = harness.state.header_probe[0].planned.opacity;
    let layer2_opacity = harness.state.header_probe[1].planned.opacity;
    assert!(
        !gated_rects.iter().any(|r| layer1_opacity.intersects(*r)),
        "Layer 1 must never show 'gated'"
    );
    assert!(
        gated_rects.iter().any(|r| layer2_opacity.intersects(*r)),
        "Layer 2 header opacity control should show 'gated' in Autopilot at Level 1"
    );

    // At Level 2+, Layer 2 is no longer gated.
    status.level = 2;
    model.set_status(status);
    let out_l2 = harness.idle(&model);
    assert!(
        out_l2.find_text("gated").is_none(),
        "'gated' badge must disappear at Level 2+"
    );

    // In Session mode at Level 1, layers are not gated by Autopilot.
    status.level = 1;
    model.set_status(status);
    model.apply(Command::SetMode(ShowMode::Session)).expect("session mode");
    let out_sess = harness.idle(&model);
    assert!(
        out_sess.find_text("gated").is_none(),
        "'gated' badge must not appear outside Autopilot mode"
    );
}

#[test]
fn status_bar_severity_recording_coexistence_midi_warn_and_narrow_setup_power() {
    // (a) "playing song: Piano Solo" via model.note(...) uses NoteSeverity::Info (not warning).
    let mut model = demo_project();
    model.note("playing song: Piano Solo");
    assert_eq!(model.message_severity(), NoteSeverity::Info);

    let mut harness = Harness::new((1280.0, 800.0));
    let out = harness.idle(&model);
    let msg_rect = out
        .find_text("playing song: Piano Solo")
        .expect("Info note should render in status bar");
    let dot = out
        .circles
        .iter()
        .find(|(c, _)| (c.y - msg_rect.center().y).abs() < 6.0 && c.x < msg_rect.left() && msg_rect.left() - c.x < 24.0)
        .expect("status toast dot next to message");
    assert_eq!(
        dot.1,
        theme::ACCENT,
        "'playing song: Piano Solo' must render with Info (ACCENT) severity, not amber warning"
    );

    // (b) NoteSeverity::Error remains visible in status bar while state.recording == true.
    harness.state.recording = true;
    harness.state.record_elapsed_s = 12.0;
    model.note_with(NoteSeverity::Error, "MP4 encoder failed: disk full");
    let out = harness.idle(&model);
    assert!(
        out.contains_text("REC 00:12"),
        "compact RECORDING pill should render in status bar"
    );
    assert!(
        out.find_text("MP4 encoder failed: disk full").is_some(),
        "Error message must stay visible beside RECORDING pill"
    );
    harness.state.recording = false;

    // UX 6: In MIDI Learn mode without a connected MIDI device, clickable "No MIDI device — Setup" pill opens Settings.
    harness.state.midi_learn_mode = true;
    harness.state.connected_midi = None;
    let out = harness.idle(&model);
    let warn_rect = out
        .find_text("No MIDI device — Setup")
        .expect("MIDI Learn mode with no device should render 'No MIDI device — Setup' pill");
    let p = warn_rect.center();
    harness.pointer(&model, p, None);
    harness.pointer(&model, p, Some(true));
    harness.pointer(&model, p, Some(false));
    assert!(
        harness.state.settings_open,
        "clicking 'No MIDI device — Setup' must open Settings"
    );
    assert!(
        std::mem::take(&mut harness.state.actions).contains(&UiAction::RefreshDevices),
        "clicking 'No MIDI device — Setup' must emit RefreshDevices"
    );

    // (c) At 833 px width, the rail's Setup and the Power ("ECO") buttons render and are clickable.
    let mut narrow = Harness::new((833.0, 827.0));
    narrow.idle(&model);
    let out = narrow.idle(&model);
    let set_rect = out
        .find_text("Setup")
        .expect("the rail's Setup button must render at 833 px");
    let pwr_rect = out
        .find_text("ECO")
        .expect("Power ('ECO') button must render at 833 px");

    narrow.pointer(&model, set_rect.center(), None);
    narrow.pointer(&model, set_rect.center(), Some(true));
    narrow.pointer(&model, set_rect.center(), Some(false));
    assert!(narrow.state.settings_open, "clicking Setup at 833 px must open Settings");
    assert!(
        std::mem::take(&mut narrow.state.actions).contains(&UiAction::RefreshDevices),
        "clicking Setup must emit RefreshDevices"
    );

    narrow.state.settings_open = false;
    narrow.idle(&model);
    narrow.pointer(&model, pwr_rect.center(), None);
    narrow.pointer(&model, pwr_rect.center(), Some(true));
    narrow.pointer(&model, pwr_rect.center(), Some(false));
    assert!(narrow.state.settings_open, "clicking Power at 833 px must open Settings");
    assert!(
        std::mem::take(&mut narrow.state.actions).contains(&UiAction::RefreshDevices),
        "clicking Power must emit RefreshDevices"
    );
}

#[test]
fn settings_gpu_switch_guard_and_cli_fps_power_resolution() {
    use mosh_app::monitor::OutputMode;
    use mosh_app::settings::{GpuChoice, PowerProfile};

    let model = demo_project();
    let mut harness = Harness::new((1280.0, 900.0));
    harness.state.settings_open = true;
    harness.state.cli_fps = 30;
    harness.state.settings.power_profile = PowerProfile::Performance;
    harness.state.settings.gpu_choice = GpuChoice::Auto;
    harness.state.stage.output_mode = OutputMode::Windowed {
        width: 1280,
        height: 720,
    };

    harness.idle(&model);
    let modal_center = Pos2::new(640.0, 450.0);
    // Scroll the Settings modal down so GPU ADAPTER and POWER & BATTERY sections are in view.
    for _ in 0..4 {
        harness.frame(
            &model,
            vec![
                Event::PointerMoved(modal_center),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -240.0),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
            Modifiers::NONE,
        );
    }
    let out = harness.idle(&model);

    // B14c: Settings Power section resolves against state.cli_fps (30), not hardcoded 60.
    assert!(
        out.contains_text("30 fps"),
        "Settings Power section must reflect state.cli_fps (30 fps), texts={:?}",
        out.texts.iter().map(|t| t.text.as_str()).collect::<Vec<_>>()
    );

    // UX 7: Clicking a different GPU while output is live stages pending_gpu_choice without immediate teardown.
    let discrete_rect = out
        .find_text(GpuChoice::Discrete.label())
        .expect("Discrete GPU option in Settings modal");
    harness.pointer(&model, discrete_rect.center(), None);
    harness.pointer(&model, discrete_rect.center(), Some(true));
    harness.pointer(&model, discrete_rect.center(), Some(false));
    assert_eq!(harness.state.pending_gpu_choice, Some(GpuChoice::Discrete));
    assert_eq!(harness.state.settings.gpu_choice, GpuChoice::Auto);
    assert!(
        !harness
            .state
            .actions
            .iter()
            .any(|a| matches!(a, UiAction::UpdateSettings(_))),
        "live output must stage GPU change instead of emitting UpdateSettings immediately"
    );

    let out = harness.idle(&model);
    let apply_rect = out
        .find_text("Apply GPU switch (rebuilds stage)")
        .expect("confirm button should render for staged GPU switch");
    harness.pointer(&model, apply_rect.center(), None);
    harness.pointer(&model, apply_rect.center(), Some(true));
    harness.pointer(&model, apply_rect.center(), Some(false));
    assert_eq!(harness.state.pending_gpu_choice, None);
    assert_eq!(harness.state.settings.gpu_choice, GpuChoice::Discrete);
    assert!(
        harness
            .state
            .actions
            .iter()
            .any(|a| matches!(a, UiAction::UpdateSettings(s) if s.gpu_choice == GpuChoice::Discrete)),
        "clicking Apply GPU switch must emit UpdateSettings with Discrete GPU"
    );
}

/// Teal means playing and amber means waiting, for a scene as for the clips in its row: on a dark
/// stage the colour is all there is to tell a launched scene from one that is still to come.
#[test]
fn a_queued_scene_is_amber_and_a_playing_one_is_teal() {
    use mosh_app::editor::theme;
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("view");
    let status = busy_status(&model, 37.5);
    model.set_status(status);
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.settings.reduced_motion = true;
    harness.idle(&model);
    let out = harness.idle(&model);
    // The launch button of a scene is the lit rectangle just left of its name.
    let lit = |name: &str| {
        let label = out.find_text(name).unwrap_or_else(|| panic!("{name} is drawn"));
        let button = Pos2::new(label.left() - 20.0, label.center().y);
        out.rects
            .iter()
            .filter(|(rect, fill)| {
                rect.contains(button) && rect.width() < 40.0 && fill.a() > 0
            })
            .map(|(_, fill)| *fill)
            .next_back()
    };
    assert_eq!(lit("2   verse"), Some(theme::ACCENT), "the playing scene");
    assert_eq!(lit("3   build"), Some(theme::AMBER), "the queued scene");
    assert_eq!(lit("4   drop"), None, "a scene at rest");
}

/// In a window over half of a laptop's screen (835 points) the scenes of a new show say their
/// whole names: they read "scen…" there, next to layer columns with room to spare.
#[test]
fn scene_names_are_whole_in_half_a_laptop_screen() {
    for layers in 2..=4usize {
        let mut model = EditorModel::new(default_project());
        for _ in 2..layers {
            model.apply(Command::AddLayer).expect("a layer");
        }
        model.apply(Command::SelectView(View::Session)).expect("view");
        let mut harness = Harness::new((835.0, 830.0));
        harness.idle(&model);
        let out = harness.idle(&model);
        let names: Vec<_> = out.texts.iter().filter(|item| item.text.contains(" scene ")).collect();
        assert!(names.len() >= 5, "{layers} layers: {} scene names", names.len());
        for name in names {
            assert!(!name.elided, "{layers} layers: {:?} is cut", name.text);
        }
    }
}

/// A long clip whose beginning is scrolled away still says its name, at the edge of the view.
#[test]
fn a_block_scrolled_past_its_start_keeps_its_name_in_view() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Arrangement)).expect("view");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.follow = false;
    harness.idle(&model);
    // "Kaleido" is also a row of the browser: the block's title is the one right of the headers.
    let title = |out: &FrameOut, edge: f32| {
        out.texts
            .iter()
            .filter(|item| item.text == "Tunnel" && item.rect.left() > edge)
            .map(|item| item.rect)
            .next()
    };
    let before = harness.idle(&model);
    let start = title(&before, 380.0).expect("the first block's title").left();
    harness.state.scroll_beats = 12.0;
    harness.idle(&model);
    let after = harness.idle(&model);
    let kept = title(&after, 380.0).expect("the title is still in view").left();
    assert!((kept - start).abs() < 2.0, "title at {kept}, was at {start}");
}

/// The help overlay is one window: nothing in it is wider than its title bar.
#[test]
fn the_help_overlay_keeps_its_rows_inside_the_window() {
    for size in [(800.0, 600.0), (1280.0, 800.0), (1920.0, 1080.0)] {
        let mut model = demo_project();
        model.apply(Command::SetHelp(true)).expect("help");
        let mut harness = Harness::new(size);
        for _ in 0..3 {
            harness.idle(&model);
        }
        let out = harness.idle(&model);
        let width = (size.0 - 64.0_f32).min(860.0) + 34.0;
        let (left, right) = ((size.0 - width) * 0.5, (size.0 + width) * 0.5);
        let mut rows = 0;
        for (keys, what) in ui::SHORTCUTS.iter().flat_map(|(_, rows)| rows.iter()) {
            // Short words ("B", "M") are labels elsewhere in the window too.
            for text in [keys, what].into_iter().filter(|text| text.len() > 10) {
                // Rows below the fold are not drawn.
                for item in out.texts.iter().filter(|item| item.text == **text) {
                    rows += 1;
                    assert!(
                        item.rect.left() >= left && item.rect.right() <= right,
                        "{size:?}: {text:?} at {:?} leaves {left}..{right}",
                        item.rect
                    );
                }
            }
        }
        assert!(rows > 10, "{size:?}: only {rows} texts of the overlay were drawn");
    }
}

/// Hold the mouse button on `at` for `seconds`, then let go.
fn hold(harness: &mut Harness, model: &EditorModel, at: Pos2, seconds: f64) {
    harness.pointer(model, at, Some(true));
    let end = harness.time + seconds;
    while harness.time < end {
        harness.idle(model);
    }
    harness.pointer(model, at, Some(false));
}

const LOCK_CHORD: Modifiers = Modifiers {
    alt: false,
    ctrl: true,
    shift: true,
    mac_cmd: false,
    command: true,
};
const LOCKED: &str = "LOCKED · hold to unlock";

#[test]
fn locked_controls_answer_only_the_lock_strip() {
    let mut model = demo_project();
    model.set_status(busy_status(&model, 33.0));
    for size in SIZES {
        for view in [View::Session, View::Arrangement] {
            if model.view() != view {
                model.apply(Command::SelectView(view)).expect("view");
            }
            let mut harness = Harness::new(size);
            harness.idle(&model);
            harness.key(&model, Key::L, LOCK_CHORD);
            assert!(harness.state.controls_locked);
            harness.state.actions.clear();
            let before = harness.state.settings.clone();
            let master = harness.state.master;

            // Every control in the window, by brute force: a click and a drag every few points.
            let strip_top = size.1 - theme::ROW;
            let mut y = 6.0;
            while y < strip_top - 2.0 {
                let mut x = 6.0;
                while x < size.0 {
                    let at = Pos2::new(x, y);
                    let mut commands = harness.pointer(&model, at, Some(true)).commands;
                    commands.extend(harness.pointer(&model, at + Vec2::new(9.0, 5.0), None).commands);
                    commands
                        .extend(harness.pointer(&model, at + Vec2::new(9.0, 5.0), Some(false)).commands);
                    assert!(commands.is_empty(), "{view:?} {size:?} at {at:?}: {commands:?}");
                    assert!(
                        harness.state.actions.is_empty(),
                        "{view:?} {size:?} at {at:?} asked the shell for something"
                    );
                    x += 61.0;
                }
                y += 23.0;
            }
            for key in [Key::Tab, Key::Num1, Key::Num0, Key::Space, Key::Enter, Key::M, Key::B, Key::F1] {
                assert!(harness.key(&model, key, Modifiers::NONE).commands.is_empty(), "{key:?}");
            }
            for key in [Key::N, Key::O, Key::S, Key::Z, Key::Comma, Key::M] {
                assert!(harness.key(&model, key, Modifiers::COMMAND).commands.is_empty(), "{key:?}");
            }
            assert!(harness.state.actions.is_empty());
            assert_eq!(harness.state.settings, before);
            assert_eq!(harness.state.master, master);
            assert!(!ui_modal_open(&harness.state));

            // The emergency keys and buttons still work.
            harness.key(&model, Key::B, Modifiers::SHIFT);
            assert!(harness.state.master.blackout);
            harness.key(&model, Key::H, Modifiers::SHIFT);
            assert!(harness.state.master.hold);
            let strip = harness.idle(&model);
            let find = |name: &str| {
                strip
                    .texts
                    .iter()
                    .find(|text| text.text == name && text.rect.center().y > strip_top)
                    .unwrap_or_else(|| panic!("{name} is not in the lock strip"))
                    .rect
                    .center()
            };
            click(&mut harness, &model, find("Blackout"));
            click(&mut harness, &model, find("Freeze"));
            assert!(!harness.state.master.blackout && !harness.state.master.hold);
            assert_eq!(harness.state.actions.len(), 4);

            // A click does not unlock; holding does.
            click(&mut harness, &model, find(LOCKED));
            hold(&mut harness, &model, find(LOCKED), 0.5);
            assert!(harness.state.controls_locked, "half a second is not enough");
            hold(&mut harness, &model, find(LOCKED), ui::UNLOCK_HOLD + 0.1);
            assert!(!harness.state.controls_locked);
            assert!(!harness.idle(&model).contains_text(LOCKED));
            assert!(!harness.key(&model, Key::Num1, Modifiers::NONE).commands.is_empty());
        }
    }
}

fn ui_modal_open(state: &EditorUi) -> bool {
    state.settings_open || state.quit_confirm_open || state.pending_destructive.is_some()
}

#[test]
fn locking_drops_what_was_half_done_and_still_shows_warnings() {
    let mut model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);
    harness.state.settings_open = true;
    harness.state.midi_learn_mode = true;
    harness.state.bpm_edit_open = true;
    harness.key(&model, Key::L, LOCK_CHORD);
    assert!(harness.state.controls_locked);
    assert!(!harness.state.settings_open);
    assert!(!harness.state.midi_learn_mode);
    assert!(!harness.state.bpm_edit_open);

    model.show_note(NoteSeverity::Warn, "Display 2 was lost");
    assert!(harness.idle(&model).contains_text("Display 2 was lost"));

    harness.key(&model, Key::L, LOCK_CHORD);
    assert!(!harness.state.controls_locked);
    assert!(harness.idle(&model).contains_text("Display 2 was lost"), "still true once unlocked");

    harness.key(&model, Key::L, LOCK_CHORD);
    model.show_note(NoteSeverity::Warn, format!("{} unlock first", ui::REFUSED));
    assert!(harness.idle(&model).contains_text(ui::REFUSED));
    harness.key(&model, Key::L, LOCK_CHORD);
    assert!(!harness.idle(&model).contains_text(ui::REFUSED), "no longer true once unlocked");
}

#[test]
fn the_test_card_switch_shows_in_the_output_box_and_locking_turns_it_off() {
    let model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    let caption = harness.idle(&model).find_text("OUTPUT").expect("output caption");
    let combo = Pos2::new(caption.left() + 12.0, caption.bottom() + 14.0);
    click(&mut harness, &model, combo);
    harness.idle(&model);
    click_text(&mut harness, &model, "Test Card");
    assert!(harness.state.master.test_card);
    assert!(matches!(
        harness.state.actions.as_slice(),
        [UiAction::SetMasterMix(mix)] if mix.test_card
    ));
    harness.idle(&model);
    assert!(harness.idle(&model).find_text("Test").is_some(), "the output box says so");

    harness.state.actions.clear();
    harness.key(&model, Key::L, LOCK_CHORD);
    assert!(!harness.state.master.test_card);
    assert!(matches!(
        harness.state.actions.as_slice(),
        [UiAction::SetMasterMix(mix)] if !mix.test_card
    ));
}

#[test]
fn a_pc_in_light_mode_gets_the_same_dark_controls() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let light = egui::RawInput {
        system_theme: Some(egui::Theme::Light),
        ..Default::default()
    };
    let mut field = egui::Color32::WHITE;
    let mut output = ctx.run_ui(light, |ui| field = ui.visuals().extreme_bg_color);
    output.textures_delta.clear();
    assert_eq!(field, theme::SLOT);
}

/// One press between opening the app and playing: Autopilot on, the projector opened, whatever
/// darkened the stage undone, the show view open and the controls locked.
#[test]
fn start_show_does_everything_in_one_press() {
    let mut model = demo_project();
    model.apply(Command::SetMode(ShowMode::Session)).expect("manual");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.stage = stage_on_projector();
    harness.state.stage.output_mode = mosh_app::monitor::OutputMode::Off;
    harness.state.master.blackout = true;
    harness.state.master.test_card = true;
    harness.state.master.opacity = 0.0;
    harness.idle(&model);

    let commands = click_text(&mut harness, &model, "Start show");
    assert_eq!(commands, vec![Command::SetMode(ShowMode::Autopilot)]);
    let actions = std::mem::take(&mut harness.state.actions);
    assert!(actions.contains(&UiAction::OpenProjector), "{actions:?}");
    let master = harness.state.master;
    assert!(actions.contains(&UiAction::SetMasterMix(master)), "{actions:?}");
    assert!(!master.blackout && !master.test_card && !master.hold && master.opacity == 1.0);
    assert!(harness.state.perform_mode && harness.state.controls_locked);

    // A look at the editors and back changes nothing on the stage.
    let started = harness.state.show_started_at;
    harness.state.controls_locked = false;
    harness.idle(&model);
    click_text(&mut harness, &model, "Back to editing");
    assert!(!harness.state.perform_mode);
    harness.state.master.blackout = true;
    harness.idle(&model);
    let commands = click_text(&mut harness, &model, "Show view");
    assert!(commands.is_empty() && harness.state.actions.is_empty());
    assert!(harness.state.perform_mode && harness.state.controls_locked);
    assert_eq!(harness.state.show_started_at, started);
}

/// Opening the stage a second time would take it off the projector it is on.
#[test]
fn start_show_leaves_a_stage_that_is_on_the_projector_alone() {
    let model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.stage = stage_on_projector();
    harness.idle(&model);
    click_text(&mut harness, &model, "Start show");
    assert!(!harness.state.actions.contains(&UiAction::OpenProjector));
}

/// The show view says in words what is wrong, and its button works with the controls locked.
/// Nothing else in it does.
#[test]
fn the_show_view_puts_things_right_through_the_lock() {
    let mut model = demo_project();
    model.set_status(Status {
        source: SourceName(SourceKind::Plugin),
        transport: true,
        mod_levels: [80; 7],
        ..busy_status(&model, 16.0)
    });
    for size in [(1280.0, 800.0), (833.0, 827.0), (800.0, 600.0), (1920.0, 1080.0)] {
        let mut harness = Harness::new(size);
        harness.state.perform_mode = true;
        harness.state.controls_locked = true;
        harness.state.stage = stage_on_projector();
        harness.idle(&model);
        let out = harness.idle(&model);
        assert!(out.contains_text("Everything is running"), "{size:?}");
        assert!(harness.state.preview_shown, "{size:?}: the stage is in view");

        // Locked: a scene does not launch, and no shortcut edits the show.
        let scene = out.texts.iter().find(|text| text.text.starts_with("1  ")).expect("scenes");
        let at = scene.rect.center();
        assert!(click(&mut harness, &model, at).is_empty(), "{size:?}");
        assert!(harness.key(&model, Key::Num2, Modifiers::NONE).commands.is_empty());
        assert!(harness.key(&model, Key::Delete, Modifiers::NONE).commands.is_empty());

        harness.state.master.blackout = true;
        let out = harness.idle(&model);
        assert!(out.contains_text("One thing needs you"), "{size:?}");
        assert!(!out.contains_text("Everything is running"));
        click_text(&mut harness, &model, "End blackout");
        assert!(!harness.state.master.blackout, "{size:?}");
        assert_eq!(
            std::mem::take(&mut harness.state.actions),
            vec![UiAction::SetMasterMix(harness.state.master)]
        );

        harness.state.stage.output_mode = mosh_app::monitor::OutputMode::Off;
        harness.idle(&model);
        click_text(&mut harness, &model, "Open projector");
        assert_eq!(
            std::mem::take(&mut harness.state.actions),
            vec![UiAction::OpenProjector],
            "{size:?}"
        );

        // Unlocked, the scenes are there for a hand that wants one, and editing keys are not.
        harness.state.controls_locked = false;
        harness.idle(&model);
        assert_eq!(click(&mut harness, &model, at), vec![Command::LaunchScene(0)], "{size:?}");
        assert!(harness.key(&model, Key::Delete, Modifiers::NONE).commands.is_empty());
        assert!(harness.key(&model, Key::Z, Modifiers::COMMAND).commands.is_empty());
        harness.key(&model, Key::Tab, Modifiers::NONE);
        assert!(!harness.state.perform_mode, "Tab goes back to the editors");
    }
}

/// Every title and button on the cards is whole, in every state, from the smallest window up.
#[test]
fn the_show_views_cards_are_never_cut_short() {
    use mosh_app::monitor::OutputMode;
    let mut model = demo_project();
    for size in [(800.0, 600.0), (833.0, 827.0), (900.0, 560.0), (1280.0, 800.0)] {
        for (mode, output, source) in [
            (ShowMode::Session, OutputMode::Off, SourceKind::Silent),
            (ShowMode::Autopilot, OutputMode::Waiting { monitor_index: 1 }, SourceKind::Loopback),
            (ShowMode::Arrangement, OutputMode::Fullscreen { monitor_index: 0 }, SourceKind::Loopback),
            (ShowMode::Arrangement, OutputMode::Windowed { width: 1280, height: 720 }, SourceKind::Song),
        ] {
            model.apply(Command::SetMode(mode)).expect("mode");
            model.set_status(Status {
                source: SourceName(source),
                ..busy_status(&model, 16.0)
            });
            let mut harness = Harness::new(size);
            harness.state.perform_mode = true;
            harness.state.stage = stage_on_projector();
            harness.state.stage.output_mode = output;
            harness.state.tap_status.source_dll = Some("mosh_tap.dll".into());
            harness.idle(&model);
            let out = harness.idle(&model);
            let screen = Rect::from_min_size(Pos2::ZERO, harness.size);
            // The scenes' own names may be long; nothing else on the view may be cut.
            for text in out.texts.iter().filter(|text| text.elided) {
                assert!(
                    text.rect.top() > size.1 * 0.6,
                    "{size:?} {mode:?} {output:?}: {:?} is cut short",
                    text.text
                );
            }
            for text in &out.texts {
                assert!(screen.contains_rect(text.rect), "{size:?}: {:?}", text.text);
            }
        }
    }
}

/// As in Live, what the pointer is on is explained in the corner, and no tooltip covers the work.
#[test]
fn the_info_view_explains_what_the_pointer_is_on() {
    let model = demo_project();
    for size in [(1280.0, 800.0), (833.0, 827.0)] {
        let mut harness = Harness::new(size);
        harness.idle(&model);
        let out = harness.idle(&model);
        assert!(out.contains_text("Point at anything"), "{size:?}");
        let corner = harness.state.info_rect.expect("the Info View");
        // The bottom left corner: beside the detail, or under the pictures in a narrow window.
        assert!(corner.left() <= theme::RAIL + 12.0, "{size:?}: {corner:?}");
        assert!(corner.bottom() >= size.1 - theme::ROW - 60.0, "{size:?}: {corner:?}");

        let label = if size.0 > 1000.0 { "Start show" } else { "Start" };
        let at = out.find_text(label).expect("the button").center();
        harness.pointer(&model, at, None);
        for _ in 0..30 {
            harness.idle(&model);
        }
        let out = harness.idle(&model);
        let tips: Vec<_> =
            out.texts.iter().filter(|text| text.text.contains("puts the stage on")).collect();
        assert_eq!(tips.len(), 1, "{size:?}");
        assert!(corner.contains(tips[0].rect.min), "{size:?}: said in the corner");
    }
}

/// The arrow keys walk the grid through clips and empty slots; Ctrl+D copies a clip downwards.
#[test]
fn the_session_is_walked_with_the_arrow_keys() {
    let mut model = demo_project();
    model.apply(Command::SelectView(View::Session)).expect("session");
    let first = model.project().session.scenes[0].cells[0].expect("a clip");
    model.apply(Command::SelectClip(Some(first))).expect("select");
    model.apply(Command::SelectScene(0)).expect("select");
    let mut harness = Harness::new((1280.0, 800.0));
    harness.idle(&model);

    let below = model.project().session.scenes[1].cells[0].expect("a clip");
    let out = harness.key(&model, Key::ArrowDown, Modifiers::NONE);
    assert_eq!(out.commands, vec![Command::SelectClip(Some(below)), Command::SelectScene(1)]);
    // Already at the top: nothing happens.
    assert!(harness.key(&model, Key::ArrowUp, Modifiers::NONE).commands.is_empty());

    // The third layer has nothing in the first scene.
    assert_eq!(model.project().session.scenes[0].cells.get(2).copied().flatten(), None);
    harness.key(&model, Key::ArrowRight, Modifiers::NONE);
    harness.state.selected_empty_cell = Some((2, 0));
    // With an empty slot selected, Delete must not reach the clip that was selected before it.
    assert!(harness.key(&model, Key::Delete, Modifiers::NONE).commands.is_empty());
    harness.state.selected_empty_cell = None;

    let scenes = &model.project().session.scenes;
    let empty = (1..scenes.len()).find(|&s| scenes[s].cells.first().copied().flatten().is_none());
    let out = harness.key(&model, Key::D, Modifiers::COMMAND);
    match empty {
        Some(at) => assert!(
            matches!(out.commands[..], [Command::PasteClip { layer: 0, scene, .. }] if scene == at),
            "{:?}",
            out.commands
        ),
        None => {
            assert!(out.commands.is_empty());
            assert!(out.contains_text("Ctrl+I adds a scene"));
        }
    }
}

/// The Master tab: click an effect to add it, set its Mix, pick what it reacts to, and drop one
/// from the browser between two others.
#[test]
fn the_master_tab_builds_a_chain() {
    use mosh_app::editor::ui::{BrowserTab, DetailTab};
    use mosh_core::AudioModSource;

    let mut model = demo_project();
    let mut harness = Harness::new((1280.0, 800.0));
    harness.state.detail_tab = DetailTab::Master;
    harness.state.browser_tab = BrowserTab::Fx;
    harness.idle(&model);
    for (chip, kind) in [("Mosh", EffectKind::Mosh), ("Echo", EffectKind::Echo)] {
        // The chip of the master, in the detail panel, and not a word of the panels above it.
        let out = harness.idle(&model);
        let at = out
            .texts
            .iter()
            .filter(|drawn| drawn.text == chip && drawn.rect.top() > 500.0)
            .map(|drawn| drawn.rect.center())
            .next()
            .unwrap_or_else(|| panic!("{chip} is drawn"));
        let commands = click(&mut harness, &model, at);
        assert_eq!(commands, vec![Command::AddMasterEffect { kind, at: None }]);
        for command in commands {
            model.apply(command).expect("added");
        }
    }

    let words = |harness: &mut Harness, model: &EditorModel, word: &str| -> Vec<Rect> {
        let out = harness.idle(model);
        let mut found: Vec<Rect> = out
            .texts
            .iter()
            .filter(|drawn| drawn.text == word && drawn.rect.top() > 500.0)
            .map(|drawn| drawn.rect)
            .collect();
        found.sort_by(|a, b| a.left().total_cmp(&b.left()));
        found
    };
    // The kick moves the first device.
    let low = words(&mut harness, &model, "Low");
    assert_eq!(low.len(), 2, "one per device");
    let commands = click(&mut harness, &model, low[0].center());
    let [Command::SetMasterEffect { index: 0, effect }] = commands[..] else {
        panic!("{commands:?}");
    };
    assert_eq!(effect.kind, EffectKind::Mosh);
    assert_eq!(effect.react.source, AudioModSource::Low);
    assert!(effect.react.amount > 0.0, "it does something at once");
    // Its Mix, clicked near the left end.
    let mix = words(&mut harness, &model, "Mix");
    let commands = click(&mut harness, &model, mix[0].center());
    let [Command::SetMasterEffect { index: 0, effect }] = commands[..] else {
        panic!("{commands:?}");
    };
    assert!(effect.amount < 0.3, "{}", effect.amount);

    // From the browser, between the two.
    let out = harness.idle(&model);
    let from = out.find_text("Kaleidoscope").expect("in the browser").center();
    let to = Pos2::new(mix[1].left() - 12.0, mix[1].center().y);
    let mut commands = Vec::new();
    commands.extend(harness.pointer(&model, from, None).commands);
    commands.extend(harness.pointer(&model, from, Some(true)).commands);
    for step in 1..=5 {
        let pos = from + (to - from) * (step as f32 / 5.0);
        commands.extend(harness.pointer(&model, pos, None).commands);
    }
    commands.extend(harness.pointer(&model, to, None).commands);
    commands.extend(harness.pointer(&model, to, Some(false)).commands);
    assert_eq!(commands, vec![Command::AddMasterEffect { kind: EffectKind::Fold, at: Some(1) }]);
}
