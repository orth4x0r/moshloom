//! The test card: a still picture that shows whether the output is the right display, at the right
//! size, uncropped and in focus, before the show and without playing any of it.
//!
//! A white line runs along the outermost pixels (a missing side means the projector crops), the
//! grid is square and the circle round (an oval means the wrong aspect), the bars are the primary
//! colours in the usual order, the steps go from black to white, and the text is the resolution
//! the stage really has.
//!
//! It is drawn once on the CPU for each output size and stays on the GPU as one layer.

use mosh_render::{FrameRecorder, Gpu, LayerTarget, RenderError};
use mosh_visuals::overlay::OverlayLayer;

const WHITE: [u8; 3] = [255, 255, 255];
const BACKGROUND: [u8; 3] = [24, 24, 26];
const GRID: [u8; 3] = [74, 74, 80];
const BLACK: [u8; 3] = [0, 0, 0];

/// White, yellow, cyan, green, magenta, red, blue.
const BARS: [[u8; 3]; 7] = [
    WHITE,
    [255, 255, 0],
    [0, 255, 255],
    [0, 255, 0],
    [255, 0, 255],
    [255, 0, 0],
    [0, 0, 255],
];
const GREYS: usize = 11;

/// The card on the GPU, for the output size it was last drawn at.
pub(super) struct TestCard {
    overlay: OverlayLayer,
    target: LayerTarget,
    size: (u32, u32),
}

impl TestCard {
    pub(super) fn new(
        gpu: &Gpu,
        recorder: &mut FrameRecorder<'_>,
        size: (u32, u32),
    ) -> Result<TestCard, RenderError> {
        let (width, height) = (size.0.max(1), size.1.max(1));
        let mut overlay = OverlayLayer::new(gpu)?;
        let target = LayerTarget::new_single(gpu, width, height);
        let mut bgra = picture(width, height);
        to_linear(&mut bgra);
        overlay.set_frame(gpu, 0, width, height, &bgra)?;
        overlay.draw(recorder, 0, &target)?;
        Ok(TestCard {
            overlay,
            target,
            size,
        })
    }

    /// Whether the card was drawn for an output of `size`.
    pub(super) fn fits(&self, size: (u32, u32)) -> bool {
        self.size == size && self.overlay.is_active(0)
    }

    pub(super) fn target(&self) -> &LayerTarget {
        &self.target
    }
}

/// The compositor takes light and the output encodes it as sRGB, but an overlay's bytes are used as
/// they are: undo the encoding first, so the card comes out in the colours it was drawn with.
fn to_linear(bgra: &mut [u8]) {
    let table: [u8; 256] = std::array::from_fn(|value| {
        let encoded = value as f32 / 255.0;
        let light = if encoded <= 0.04045 {
            encoded / 12.92
        } else {
            ((encoded + 0.055) / 1.055).powf(2.4)
        };
        (light * 255.0).round() as u8
    });
    for [b, g, r, _] in bgra.as_chunks_mut().0 {
        for channel in [b, g, r] {
            *channel = table[usize::from(*channel)];
        }
    }
}

struct Canvas {
    width: i32,
    height: i32,
    bgra: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32, color: [u8; 3]) -> Canvas {
        let [r, g, b] = color;
        Canvas {
            width: width as i32,
            height: height as i32,
            bgra: [b, g, r, 255].repeat(width as usize * height as usize),
        }
    }

    /// Fill `x0..x1` by `y0..y1`, clipped to the picture.
    fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 3]) {
        let (x0, x1) = (x0.max(0), x1.min(self.width));
        if x0 >= x1 {
            return;
        }
        let [r, g, b] = color;
        for y in y0.max(0)..y1.min(self.height) {
            let row = (y * self.width) as usize;
            let span = (row + x0 as usize) * 4..(row + x1 as usize) * 4;
            self.bgra[span].as_chunks_mut().0.fill([b, g, r, 255]);
        }
    }

    /// A one-colour ring around the centre of the picture.
    fn ring(&mut self, radius: f32, thickness: f32, color: [u8; 3]) {
        let (cx, cy) = (self.width as f32 / 2.0, self.height as f32 / 2.0);
        let outer = radius + thickness / 2.0;
        let inner = (radius - thickness / 2.0).max(0.0);
        for y in 0..self.height {
            let dy = y as f32 + 0.5 - cy;
            let Some(far) = half_chord(outer, dy) else {
                continue;
            };
            let near = half_chord(inner, dy).unwrap_or(0.0);
            for (from, to) in [(cx - far, cx - near), (cx + near, cx + far)] {
                self.rect(from.round() as i32, y, to.round() as i32, y + 1, color);
            }
        }
    }

    /// `text` centred on `(cx, cy)`, each dot of the 5x7 letters `dot` pixels wide.
    fn text(&mut self, cx: i32, cy: i32, dot: i32, text: &str, color: [u8; 3]) {
        let mut x = cx - text_width(text, dot) / 2;
        let top = cy - 7 * dot / 2;
        for ch in text.chars() {
            for (row, bits) in glyph(ch).into_iter().enumerate() {
                for column in 0..5 {
                    if bits >> (4 - column) & 1 == 1 {
                        let (left, y) = (x + column * dot, top + row as i32 * dot);
                        self.rect(left, y, left + dot, y + dot, color);
                    }
                }
            }
            x += 6 * dot;
        }
    }
}

fn half_chord(radius: f32, dy: f32) -> Option<f32> {
    let square = radius * radius - dy * dy;
    (square > 0.0).then(|| square.sqrt())
}

fn text_width(text: &str, dot: i32) -> i32 {
    (text.chars().count() as i32 * 6 - 1).max(0) * dot
}

/// The card as BGRA rows, `width * height * 4` bytes.
fn picture(width: u32, height: u32) -> Vec<u8> {
    let mut canvas = Canvas::new(width, height, BACKGROUND);
    let (w, h) = (canvas.width, canvas.height);
    let short = w.min(h);
    let line = (short / 540).max(1);

    // Square cells counted from the centre, so the cross in the middle is the picture's centre.
    let cell = (short / 10).max(4);
    let mut offset = 0;
    while offset <= w.max(h) / 2 {
        for at in [w / 2 - offset, w / 2 + offset] {
            canvas.rect(at - line / 2, 0, at - line / 2 + line, h, GRID);
        }
        for at in [h / 2 - offset, h / 2 + offset] {
            canvas.rect(0, at - line / 2, w, at - line / 2 + line, GRID);
        }
        offset += cell;
    }
    canvas.ring(short as f32 * 0.45, (line * 2) as f32, WHITE);

    // Colour bars above the text, grey steps below it.
    let (left, right) = (w / 2 - 3 * short / 10, w / 2 + 3 * short / 10);
    let span = right - left;
    let bar = |index: usize, count: usize| {
        let edge = |i: usize| left + span * i as i32 / count as i32;
        (edge(index), edge(index + 1))
    };
    for (index, color) in BARS.into_iter().enumerate() {
        let (x0, x1) = bar(index, BARS.len());
        canvas.rect(x0, h / 2 - 3 * short / 10, x1, h / 2 - short / 10, color);
    }
    for index in 0..GREYS {
        let (x0, x1) = bar(index, GREYS);
        let level = (255 * index / (GREYS - 1)) as u8;
        canvas.rect(x0, h / 2 + short / 10, x1, h / 2 + short / 5, [level; 3]);
    }

    let size = format!("{width}X{height}");
    let dot = (span / text_width(&size, 1).max(1)).clamp(1, (short / 90).max(1));
    canvas.rect(left, h / 2 - short / 10, right, h / 2 + short / 10, BLACK);
    canvas.text(w / 2, h / 2 - short / 40, dot, &size, WHITE);
    canvas.text(w / 2, h / 2 + short / 16, (dot / 2).max(1), "ILANAVISUAL", WHITE);

    // The outermost pixels, last: nothing may cover them.
    let edge = line * 2;
    canvas.rect(0, 0, w, edge, WHITE);
    canvas.rect(0, h - edge, w, h, WHITE);
    canvas.rect(0, 0, edge, h, WHITE);
    canvas.rect(w - edge, 0, w, h, WHITE);
    canvas.bgra
}

/// The letters the card uses, five bits a row from the top.
fn glyph(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        '1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        '2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
        '3' => [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
        '4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        '5' => [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
        '6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        '7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        '9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
        'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        'I' => [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04],
        'X' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(card: &[u8], width: u32, x: u32, y: u32) -> [u8; 3] {
        let at = ((y * width + x) * 4) as usize;
        [card[at + 2], card[at + 1], card[at]]
    }

    #[test]
    fn the_outermost_pixels_are_white_at_every_output_size() {
        for (w, h) in [(1280, 720), (1920, 1080), (1920, 1200), (1024, 768), (3840, 2160), (1080, 1920)] {
            let card = picture(w, h);
            assert_eq!(card.len(), (w * h * 4) as usize);
            assert!((0..w).all(|x| pixel(&card, w, x, 0) == WHITE && pixel(&card, w, x, h - 1) == WHITE));
            assert!((0..h).all(|y| pixel(&card, w, 0, y) == WHITE && pixel(&card, w, w - 1, y) == WHITE));
            assert!(card.as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 255), "opaque");
        }
    }

    #[test]
    fn the_bars_the_greys_and_the_circle_are_where_they_should_be() {
        let (w, h) = (1920u32, 1080u32);
        let card = picture(w, h);
        let (left, span) = (w / 2 - 3 * h / 10, 6 * h / 10);
        for (index, color) in BARS.into_iter().enumerate() {
            let x = left + span * (2 * index as u32 + 1) / 14;
            assert_eq!(pixel(&card, w, x, h / 2 - h / 5), color, "bar {index}");
        }
        assert_eq!(pixel(&card, w, left + 2, h / 2 + 3 * h / 20), BLACK);
        assert_eq!(pixel(&card, w, left + span - 3, h / 2 + 3 * h / 20), WHITE);
        // As far from the centre sideways as upwards: round on a display with the right aspect.
        let radius = h * 45 / 100;
        assert_eq!(pixel(&card, w, w / 2 - radius, h / 2), WHITE);
        assert_eq!(pixel(&card, w, w / 2 + radius - 1, h / 2), WHITE);
        assert_eq!(pixel(&card, w, w / 2, h / 2 - radius), WHITE);
        assert_eq!(pixel(&card, w, w / 2, h / 2 + radius - 1), WHITE);
    }

    #[test]
    fn a_tiny_output_does_not_break_it() {
        for (w, h) in [(1, 1), (16, 16), (64, 3), (3, 64)] {
            assert_eq!(picture(w, h).len(), (w * h * 4) as usize);
        }
    }

    #[test]
    fn every_letter_of_the_card_is_drawn() {
        assert!("0123456789XILANAVISUAL".chars().all(|ch| glyph(ch) != [0; 7]));
    }

    /// Offscreen, on the real device: the card reaches the output the right way up, with its own
    /// colours, in place of the show, frozen or not, and Blackout still wins.
    #[test]
    fn the_output_shows_the_card_until_blackout() {
        use std::time::Instant;

        use mosh_core::{AnalysisFrame, BlendMode, ClipParams, Layer, LayerState, RenderPlan};

        use super::super::scene::{Pictures, Scene, VideoBank, render_frame};
        use crate::monitor::{LayerMix, MasterMix};

        let (w, h) = (640u32, 360u32);
        let mut scene = Scene::new((w, h), &[Layer::default()]).expect("scene");
        let mut videos = VideoBank::default();
        let project = crate::core::default_project();
        let plan = RenderPlan {
            layers: vec![LayerState {
                layer: 0,
                clip: None,
                visualizer: Some("tunnel".to_string()),
                params: ClipParams::default(),
                effects: Vec::new(),
                transition: None,
                blend: BlendMode::Normal,
                opacity: 1.0,
                seed: 0,
            }],
            ..RenderPlan::default()
        };
        let mut shown = |master: MasterMix| {
            let mut last = None;
            for step in 0..5 {
                let outcome = render_frame(
                    &mut scene,
                    &plan,
                    &[None],
                    &AnalysisFrame::default(),
                    step as f32 * 0.1,
                    Instant::now(),
                    &mut videos,
                    &project,
                    Pictures {
                        export: true,
                        export_size: (w, h),
                        ..Pictures::default()
                    },
                    master,
                    LayerMix::default(),
                    None,
                    false,
                )
                .expect("frame");
                last = outcome.preview.or(last);
            }
            let picture = last.expect("a picture came back");
            assert_eq!((picture.width, picture.height), (w, h));
            picture.rgba
        };

        let card = picture(w, h);
        let worst = |rgba: &[u8]| {
            let pairs = rgba.as_chunks::<4>().0.iter().zip(card.as_chunks::<4>().0);
            pairs
                .map(|(got, want)| {
                    let channels = [(0, 2), (1, 1), (2, 0)];
                    channels.map(|(rgb, bgr)| got[rgb].abs_diff(want[bgr])).into_iter().max()
                })
                .max()
                .flatten()
                .unwrap_or(0)
        };
        let on = MasterMix {
            test_card: true,
            ..MasterMix::default()
        };
        let difference = worst(&shown(on));
        println!("test card: worst channel {difference}/255 from the picture");
        // 8 bits of light are coarse in the darks: up to 4 steps of the encoded value.
        assert!(difference <= 4, "the output is {difference}/255 from the card");
        assert!(worst(&shown(MasterMix { hold: true, ..on })) <= 4, "also while frozen");
        assert!(worst(&shown(MasterMix::default())) > 100, "off: the show is back");
        let dark = shown(MasterMix { blackout: true, ..on });
        assert!(dark.as_chunks::<4>().0.iter().all(|p| p[..3] == [0, 0, 0]), "blackout wins");
    }
}
