//! How energetic each scene looks, 0 (still) to 1 (a peak): what Autopilot picks scenes by.
//!
//! A calm moment asks for a scene at the low end and a drop for one at the top, see
//! `target_energy_range` in `engine.rs`. The value belongs to the scene and not to the clip's
//! datamosh: how much a clip is moshed is a look the performer sets, and turning it down must not
//! make a swarm of particles pass for a quiet scene.

/// The most energy a scene may have and still be shown in the silence between songs.
pub const REST_ENERGY: f32 = 0.45;

const SCENES: [(&str, f32); 24] = [
    ("light_ink", 0.25),
    ("kaleido", 0.35),
    ("depth_gyroid", 0.35),
    ("glass-refract", 0.40),
    ("numogram", 0.45),
    ("depth_liquid", 0.45),
    ("aura-mesh", 0.50),
    ("tunnel", 0.55),
    ("moire", 0.60),
    ("light_op", 0.60),
    ("contour-field", 0.65),
    ("depth_monolith", 0.65),
    ("rotor", 0.68),
    ("loom", 0.72),
    ("spectrum", 0.75),
    ("depth_gates", 0.75),
    ("cells", 0.78),
    ("flesh", 0.80),
    ("vortex", 0.82),
    ("silk-ribbon", 0.85),
    ("light_lasers", 0.85),
    ("reaction", 0.90),
    ("swarm", 0.95),
    ("light_rush", 0.95),
];

/// The energy of a built-in scene, or `None` for one this table does not know (a video, a custom
/// shader): the engine then goes by the clip's own settings.
pub fn scene_energy(visualizer: &str) -> Option<f32> {
    SCENES.iter().find(|(id, _)| *id == visualizer).map(|&(_, energy)| energy)
}
