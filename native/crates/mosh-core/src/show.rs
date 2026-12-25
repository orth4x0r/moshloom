//! The show model: what is shown, saved in the project file.

use crate::analysis::EventFlags;
use serde::{Deserialize, Serialize};

pub type ClipId = u32;
/// "tunnel", "fluid", ..., or "custom:<name>".
pub type VisualizerId = String;

pub const PROJECT_SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ClipParams {
    /// Generic visualizer parameters; meanings per visualizer are listed by mosh-shaders.
    pub p: [f32; 8],
    pub palette: u16,
    pub seed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamRange {
    pub lo: f32,
    pub hi: f32,
}

impl Default for ParamRange {
    fn default() -> Self {
        ParamRange { lo: 0.0, hi: 1.0 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectKind {
    Fold,
    Mirror,
    Streak,
    Crush,
    Zoom,
    Spin,
    Echo,
    Negative,
    Mosh,
    RgbSplit,
    Bloom,
    HueGrade,
    Strobe,
    Vhs,
    Ripple,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectSlot {
    pub kind: EffectKind,
    pub amount: f32,
    pub param: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TransitionKind {
    #[default]
    Cut,
    Crossfade,
    Datamosh,
    Melt,
    Strobe,
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub beats: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LaunchQuantize {
    None,
    Beat,
    #[default]
    Bar,
    Phrase,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FollowAction {
    #[default]
    None,
    Next,
    Random,
    RandomProcedural,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AudioModSource {
    #[default]
    None,
    /// Normalised low / sub-bass band (0..1).
    Low,
    /// Normalised mid band (0..1).
    Mid,
    /// Normalised high band (0..1).
    High,
    /// Normalised loudness / RMS envelope (0..1).
    Loudness,
    /// Normalised spectral centroid / brightness (0..1).
    Brightness,
    /// Transient / onset spike (0..1).
    Onset,
    /// Beat-phase exponential decay pulse (0..1).
    Beat,
}

impl AudioModSource {
    pub const ALL: [AudioModSource; 8] = [
        AudioModSource::None,
        AudioModSource::Low,
        AudioModSource::Mid,
        AudioModSource::High,
        AudioModSource::Loudness,
        AudioModSource::Brightness,
        AudioModSource::Onset,
        AudioModSource::Beat,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            AudioModSource::None => "~",
            AudioModSource::Low => "LOW",
            AudioModSource::Mid => "MID",
            AudioModSource::High => "HI",
            AudioModSource::Loudness => "RMS",
            AudioModSource::Brightness => "BRT",
            AudioModSource::Onset => "ONS",
            AudioModSource::Beat => "BEAT",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AudioModSource::None => "Off",
            AudioModSource::Low => "Low / Bass",
            AudioModSource::Mid => "Mid Band",
            AudioModSource::High => "High Band",
            AudioModSource::Loudness => "Loudness (RMS)",
            AudioModSource::Brightness => "Brightness",
            AudioModSource::Onset => "Onset Spike",
            AudioModSource::Beat => "Beat Envelope",
        }
    }
}

/// Per-parameter audio modulation assignment (source + bipolar depth `-1..=1`).
#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ParamMod {
    #[serde(default)]
    pub source: AudioModSource,
    /// Bipolar modulation depth in `-1.0..=1.0`.
    #[serde(default)]
    pub amount: f32,
}

fn default_true() -> bool {
    true
}

/// One device of the master chain: an effect on the whole picture, after every layer.
///
/// The devices run in list order, and each kind is in the chain at most once. Autopilot leaves
/// them alone: they play as set, plus what `react` adds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MasterEffect {
    pub kind: EffectKind,
    /// Switched off, a device keeps its place and its settings and does nothing.
    #[serde(default = "default_true")]
    pub on: bool,
    pub amount: f32,
    pub param: f32,
    /// What in the music moves `amount`, and how far (`-1..=1`: down or up).
    #[serde(default)]
    pub react: ParamMod,
}

impl MasterEffect {
    /// A device as it is put in the chain. The mosh starts without bloom.
    pub fn new(kind: EffectKind) -> Self {
        Self {
            kind,
            on: true,
            amount: 0.5,
            param: if kind == EffectKind::Mosh { 0.0 } else { 0.5 },
            react: ParamMod::default(),
        }
    }

    /// Every value finite and in its range.
    pub fn sanitized(self) -> Self {
        let unit = |v: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        let depth = self.react.amount;
        Self {
            amount: unit(self.amount),
            param: unit(self.param),
            react: ParamMod {
                source: self.react.source,
                amount: if depth.is_finite() { depth.clamp(-1.0, 1.0) } else { 0.0 },
            },
            ..self
        }
    }
}

fn default_transform_scale() -> f32 {
    1.0
}

/// Stage 2D placement transform per clip (`x`, `y`, `scale`, `rotation`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipTransform {
    /// Horizontal offset as a fraction of stage width (`-2.0..=2.0`, `0.0` = centered).
    #[serde(default)]
    pub x: f32,
    /// Vertical offset as a fraction of stage height (`-2.0..=2.0`, `0.0` = centered).
    #[serde(default)]
    pub y: f32,
    /// Uniform scale (`0.05..=4.0`, `1.0` = full stage).
    #[serde(default = "default_transform_scale")]
    pub scale: f32,
    /// Clockwise rotation in degrees (`-180.0..=180.0`, `0.0` = upright).
    #[serde(default)]
    pub rotation: f32,
}

impl ClipTransform {
    /// Neutral centered full-stage placement.
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        rotation: 0.0,
    };

    /// True when this transform matches the neutral identity placement.
    pub fn is_identity(self) -> bool {
        self.x.abs() < 1e-5
            && self.y.abs() < 1e-5
            && (self.scale - 1.0).abs() < 1e-5
            && self.rotation.abs() < 1e-4
    }

    /// Replace non-finite values with identity defaults, clamp ranges, and wrap `rotation` to `(-180.0, 180.0]`.
    pub fn sanitized(self) -> Self {
        let x = if self.x.is_finite() {
            self.x.clamp(-2.0, 2.0)
        } else {
            0.0
        };
        let y = if self.y.is_finite() {
            self.y.clamp(-2.0, 2.0)
        } else {
            0.0
        };
        let scale = if self.scale.is_finite() {
            self.scale.clamp(0.05, 4.0)
        } else {
            1.0
        };
        let rotation = if self.rotation.is_finite() {
            let mut r = self.rotation.rem_euclid(360.0);
            if r > 180.0 {
                r -= 360.0;
            }
            if r.abs() < 1e-4 { 0.0 } else { r }
        } else {
            0.0
        };
        Self {
            x,
            y,
            scale,
            rotation,
        }
    }
}

impl Default for ClipTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// How beat/audio motion drives stage 2D transform parameters (`x`, `y`, `scale`, `rotation`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TransformMotionMode {
    /// One-way pulse outward on the beat / signal (`0..1`).
    #[default]
    Unipolar,
    /// Alternates direction on even/odd beats (`-1..+1`, returns to center when silent).
    Bipolar,
    /// Deterministic beat-seeded random direction and amplitude per beat (`-1..+1`).
    Wiggle,
}

fn default_transform_react_source() -> AudioModSource {
    AudioModSource::Beat
}

fn default_transform_variability() -> f32 {
    0.5
}

fn default_transform_smooth() -> f32 {
    0.35
}

/// Beat/audio-reactive 2D stage motion added on top of [`ClipTransform`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransformReact {
    /// Driving analysis signal (`Beat` by default, or `Low`/`Mid`/`High`/`Loudness`/`Brightness`/`Onset`/`None`).
    #[serde(default = "default_transform_react_source")]
    pub source: AudioModSource,
    /// Waveform shape (`Unipolar`, `Bipolar`, or `Wiggle`).
    #[serde(default)]
    pub mode: TransformMotionMode,
    /// Horizontal beat motion depth in `-1.0..=1.0` (±25% of stage width at ±1.0).
    #[serde(default)]
    pub move_x: f32,
    /// Vertical beat motion depth in `-1.0..=1.0` (±25% of stage height at ±1.0).
    #[serde(default)]
    pub move_y: f32,
    /// Scale / zoom beat punch depth in `-1.0..=1.0` (±40% scale delta at ±1.0).
    #[serde(default)]
    pub scale: f32,
    /// Rotation beat motion depth in `-1.0..=1.0` (±45 deg at ±1.0).
    #[serde(default)]
    pub rotation: f32,
    /// Random amplitude spread in `0.0..=1.0` (used by `Wiggle` mode).
    #[serde(default = "default_transform_variability")]
    pub variability: f32,
    /// Envelope response in `0.0..=1.0`: `0.0` = snappy beat punch/recoil, `1.0` = smooth beat-to-beat glide/sway.
    #[serde(default = "default_transform_smooth")]
    pub smooth: f32,
}

impl Default for TransformReact {
    fn default() -> Self {
        Self {
            source: AudioModSource::Beat,
            mode: TransformMotionMode::Unipolar,
            move_x: 0.0,
            move_y: 0.0,
            scale: 0.0,
            rotation: 0.0,
            variability: default_transform_variability(),
            smooth: default_transform_smooth(),
        }
    }
}

impl TransformReact {
    /// True when no axis has non-zero motion or the driving source is `Off`.
    pub fn is_inactive(self) -> bool {
        self.source == AudioModSource::None
            || (self.move_x.abs() < 1e-5
                && self.move_y.abs() < 1e-5
                && self.scale.abs() < 1e-5
                && self.rotation.abs() < 1e-5)
    }

    /// Replace non-finite values with safe defaults and clamp normalized bounds.
    pub fn sanitized(self) -> Self {
        let clamp_signed = |v: f32| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        let clamp_unit = |v: f32, fallback: f32| {
            if v.is_finite() { v.clamp(0.0, 1.0) } else { fallback }
        };
        Self {
            source: self.source,
            mode: self.mode,
            move_x: clamp_signed(self.move_x),
            move_y: clamp_signed(self.move_y),
            scale: clamp_signed(self.scale),
            rotation: clamp_signed(self.rotation),
            variability: clamp_unit(self.variability, default_transform_variability()),
            smooth: clamp_unit(self.smooth, default_transform_smooth()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    pub id: ClipId,
    pub name: String,
    pub visualizer: VisualizerId,
    pub params: ClipParams,
    /// Parameter ranges per intensity level (index 0 = level 1).
    pub ranges: [[ParamRange; 8]; 4],
    /// How hard the beat pulse moves parameters, per intensity level.
    pub pulse_depth: [f32; 4],
    /// Optional per-parameter audio modulation (FFT band / envelope routing).
    #[serde(default)]
    pub param_mods: [ParamMod; 8],
    pub effects: Vec<EffectSlot>,
    pub transition_in: Transition,
    /// When `true`, this clip's `transition_in` overrides `SessionGrid::default_transition`.
    #[serde(default)]
    pub custom_transition: bool,
    pub follow: FollowAction,
    pub follow_after_bars: u16,
    /// Fire the follow action on LEVEL_UP / DROP at the next downbeat.
    pub react_to_events: bool,
    /// The clip's media source, by visualizer: `overlay` -> a video file path; `camera` ->
    /// `camera:<device name>` (or `camera:` for the default camera); `text` -> `text:<the words>`
    /// (lines separated by a newline). Unused by other visualizers.
    pub video: Option<String>,
    /// Stage 2D placement (`x`, `y`, `scale`, `rotation`), identity by default.
    #[serde(default)]
    pub transform: ClipTransform,
    /// Beat/audio-reactive 2D stage motion layered on top of `transform`.
    #[serde(default)]
    pub transform_react: TransformReact,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BlendMode {
    #[default]
    Normal,
    Add,
    Screen,
    Multiply,
    LumaKey,
    /// Overwrites lower layers with just this layer's image and opacity (no blending).
    Replace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LayerKind {
    /// Draws its clip's visualizer (a scene, fluid, particles, camera, text, ...).
    #[default]
    Visualizer,
    /// Draws its clip's video file on top.
    Overlay,
    /// Draws nothing of its own: its clip's effects are applied to the composite of every layer
    /// below it (like an effect on a group in Ableton).
    Adjustment,
    /// Draws its clip's picture as a mask: its luminance is the opacity of the layer directly
    /// above it, and it is not shown itself.
    Mask,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub kind: LayerKind,
    pub blend: BlendMode,
    pub opacity: f32,
    /// Internal render scale relative to the output, e.g. 0.5 renders at half size and upscales.
    pub internal_scale: f32,
}

impl Default for Layer {
    fn default() -> Self {
        Layer { kind: LayerKind::Visualizer, blend: BlendMode::Normal, opacity: 1.0, internal_scale: 0.5 }
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SceneRow {
    pub name: String,
    /// One cell per layer.
    pub cells: Vec<Option<ClipId>>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionGrid {
    pub layers: Vec<Layer>,
    pub scenes: Vec<SceneRow>,
    pub quantize: LaunchQuantize,
    /// Show-level Resolume-style default transition used between scenes and clips.
    #[serde(default)]
    pub default_transition: Transition,
    /// When `true`, clips without `custom_transition` inherit `default_transition`.
    #[serde(default)]
    pub use_default_transition: bool,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SongMarker {
    pub name: String,
    pub start_ppq: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct SigChange {
    pub ppq: f64,
    pub num: u16,
    pub den: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ArrClip {
    pub clip: ClipId,
    /// Half-open range [start_ppq, end_ppq).
    pub start_ppq: f64,
    pub end_ppq: f64,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Arrangement {
    pub songs: Vec<SongMarker>,
    /// One lane per layer.
    pub lanes: Vec<Vec<ArrClip>>,
    pub sig_map: Vec<SigChange>,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub visualizer: VisualizerId,
    pub params: ClipParams,
    /// Optional full-look fields saved alongside visualizer & params (backwards compatible).
    #[serde(default)]
    pub effects: Vec<EffectSlot>,
    #[serde(default)]
    pub ranges: Option<[[ParamRange; 8]; 4]>,
    #[serde(default)]
    pub pulse_depth: Option<[f32; 4]>,
    #[serde(default)]
    pub param_mods: [ParamMod; 8],
    #[serde(default)]
    pub video: Option<String>,
    #[serde(default)]
    pub transform: ClipTransform,
    #[serde(default)]
    pub transform_react: TransformReact,
}

/// Crossfader bus assignment persisted in project files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CrossfaderAssign {
    #[default]
    Thru,
    A,
    B,
}

/// Persisted per-layer mixer state (bypass, solo, crossfader A/B bus).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SavedLayerMix {
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub solo: bool,
    #[serde(default)]
    pub bus: CrossfaderAssign,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ShowMode {
    /// Follow Live's playhead through the arrangement.
    #[default]
    Arrangement,
    /// Clip grid, launched by hand.
    Session,
    /// Clip grid, launched by follow actions and intensity events, no hands.
    Autopilot,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema: u32,
    pub mode: ShowMode,
    pub clips: Vec<Clip>,
    pub presets: Vec<Preset>,
    pub session: SessionGrid,
    pub arrangement: Arrangement,
    /// Learned MIDI controller bindings saved with the show.
    #[serde(default)]
    pub midi_learn: Vec<crate::MidiBinding>,
    /// Custom `.wgsl` shader file paths registered in this show (reloaded on open).
    #[serde(default)]
    pub custom_shaders: Vec<String>,
    /// Per-layer mixer overrides (bypass, solo, crossfader A/B bus).
    #[serde(default)]
    pub layer_mix: Vec<SavedLayerMix>,
    /// The master's device chain, in the order it runs. Empty in shows saved before it existed.
    #[serde(default)]
    pub master_effects: Vec<MasterEffect>,
}

impl Default for Project {
    fn default() -> Self {
        Project {
            schema: PROJECT_SCHEMA,
            mode: ShowMode::default(),
            clips: Vec::new(),
            presets: Vec::new(),
            session: SessionGrid::default(),
            arrangement: Arrangement::default(),
            midi_learn: Vec::new(),
            custom_shaders: Vec::new(),
            layer_mix: Vec::new(),
            master_effects: Vec::new(),
        }
    }
}

impl Project {
    /// Resolve any missing video file paths relative to `project_dir` (checking both the raw
    /// relative path and `<project_dir>/<filename>` / `<project_dir>/media/<filename>`).
    /// Leaves `camera:` and `text:` sources untouched. Returns the number of paths updated.
    pub fn resolve_relative_media(&mut self, project_dir: &std::path::Path) -> usize {
        let mut resolved = 0usize;
        for clip in &mut self.clips {
            let Some(src) = clip.video.as_ref() else {
                continue;
            };
            if src.starts_with("camera:") || src.starts_with("text:") || src.is_empty() {
                continue;
            }
            let p = std::path::Path::new(src);
            if p.is_file() {
                continue;
            }
            let mut candidates = Vec::new();
            if p.is_relative() {
                candidates.push(project_dir.join(p));
            }
            if let Some(name) = p.file_name() {
                candidates.push(project_dir.join(name));
                candidates.push(project_dir.join("media").join(name));
                candidates.push(project_dir.join("videos").join(name));
            }
            if let Some(found) = candidates.into_iter().find(|c| c.is_file()) {
                clip.video = Some(found.to_string_lossy().to_string());
                resolved += 1;
            }
        }
        resolved
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ActiveTransition {
    pub kind: TransitionKind,
    /// 0..1
    pub progress: f32,
    pub from: Option<ClipId>,
}

/// What one layer should draw this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerState {
    pub layer: usize,
    pub clip: Option<ClipId>,
    pub visualizer: Option<VisualizerId>,
    /// Resolved for the current level and rhythm.
    pub params: ClipParams,
    pub effects: Vec<EffectSlot>,
    pub transition: Option<ActiveTransition>,
    pub blend: BlendMode,
    pub opacity: f32,
    pub seed: u64,
}

/// The show's output for one frame.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct RenderPlan {
    pub layers: Vec<LayerState>,
    /// A full-frame flash is wanted; mosh-render's FlashLimiter decides whether it happens.
    pub flash_requested: bool,
    /// Events that drove this frame, for the stats overlay.
    pub events: EventFlags,
}
