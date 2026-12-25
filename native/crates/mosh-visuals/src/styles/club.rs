//! Depth + Light scenes: what the other packs lack for a set played on a big screen, real 3D space
//! and stage light.
//!
//! * **Depth**: `depth_gates` (light frames crossed on every beat), `depth_monolith` (a city of
//!   columns that is the spectrum), `depth_liquid` (merging chrome drops), `depth_gyroid` (a flight
//!   inside a gyroid).
//! * **Light**: `light_lasers` (fans of beams in haze), `light_rush` (threads of light, the peak),
//!   `light_ink` (slow luminous ink, the quiet end), `light_op` (black and white stripes over lenses).
//!
//! Two rules on top of the other packs'. They take their colours from the clip's palette (`tone` in
//! `club/common.wgsl`), so Palette and Hue both work. And they move on `U.T`, which already carries
//! `P(0)`, or on `U.beat`: never on either multiplied by a value the music moves, because after an
//! hour of set that throws the picture across the scene on every beat. The kick may change a size, a
//! width or a light, not a position in time.

use super::StyleScene;

/// A scene body: the packs' shared paint, this pack's helpers, then the scene's own WGSL.
macro_rules! style_body {
    ($file:literal) => {
        concat!(
            include_str!("paint.wgsl"),
            "\n",
            include_str!("club/common.wgsl"),
            "\n",
            include_str!(concat!("club/", $file))
        )
    };
}

const DEPTH: &str = "Depth";
const LIGHT: &str = "Light";

pub const SCENES: &[StyleScene] = &[
    StyleScene {
        id: "depth_gates",
        name: "Gates",
        pack: DEPTH,
        params: [
            "Speed",
            "Spacing",
            "Hue",
            "Roundness",
            "Twist",
            "Glow",
            "Beams",
            "Grain",
        ],
        body: style_body!("depth_gates.wgsl"),
    },
    StyleScene {
        id: "depth_monolith",
        name: "Monoliths",
        pack: DEPTH,
        params: [
            "Speed",
            "Lens",
            "Hue",
            "Height",
            "Camera height",
            "Edge light",
            "Fog",
            "Grain",
        ],
        body: style_body!("depth_monolith.wgsl"),
    },
    StyleScene {
        id: "depth_liquid",
        name: "Liquid Metal",
        pack: DEPTH,
        params: [
            "Speed",
            "Drop size",
            "Hue",
            "Spread",
            "Merge",
            "Ripple",
            "Colour",
            "Grain",
        ],
        body: style_body!("depth_liquid.wgsl"),
    },
    StyleScene {
        id: "depth_gyroid",
        name: "Gyroid",
        pack: DEPTH,
        params: [
            "Speed",
            "Scale",
            "Hue",
            "Opening",
            "Roll",
            "Light rings",
            "Veins",
            "Grain",
        ],
        body: style_body!("depth_gyroid.wgsl"),
    },
    StyleScene {
        id: "light_lasers",
        name: "Lasers",
        pack: LIGHT,
        params: [
            "Speed",
            "Beams",
            "Hue",
            "Fan width",
            "Haze",
            "Beam width",
            "Floor",
            "Grain",
        ],
        body: style_body!("light_lasers.wgsl"),
    },
    StyleScene {
        id: "light_rush",
        name: "Rush",
        pack: LIGHT,
        params: [
            "Speed",
            "Threads",
            "Hue",
            "Length",
            "Swirl",
            "Core",
            "Split",
            "Grain",
        ],
        body: style_body!("light_rush.wgsl"),
    },
    StyleScene {
        id: "light_ink",
        name: "Ink",
        pack: LIGHT,
        params: [
            "Speed",
            "Scale",
            "Hue",
            "Folding",
            "Contrast",
            "Colour spread",
            "Veil",
            "Grain",
        ],
        body: style_body!("light_ink.wgsl"),
    },
    StyleScene {
        id: "light_op",
        name: "Op",
        pack: LIGHT,
        params: [
            "Speed",
            "Stripes",
            "Hue",
            "Rings",
            "Bulge",
            "Weight",
            "Colour",
            "Grain",
        ],
        body: style_body!("light_op.wgsl"),
    },
];
