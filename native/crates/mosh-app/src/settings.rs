//! Persisted app settings (Audio input, MIDI controller, GPU preference, MP4 recording, Song
//! volume), crash-recovery autosave path, and Ableton Live Tap VST3 plugin installer.

use std::path::{Path, PathBuf};

use mosh_capture::CaptureKind;
use mosh_render::GpuPreference;

/// How ilanaVisual chooses its audio input source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AudioCaptureMode {
    /// Ableton Tap plugin when running, else WASAPI system loopback on the chosen render device.
    #[default]
    Auto,
    /// Force WASAPI system loopback (speakers/DAW output) on the chosen render device.
    Loopback,
    /// Capture from a microphone, line-in, or audio interface input device.
    LineIn,
}

impl AudioCaptureMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Ableton Tap -> Loopback)",
            Self::Loopback => "System Loopback (Speakers)",
            Self::LineIn => "Line-In / Microphone",
        }
    }

    pub fn capture_kind(self) -> CaptureKind {
        match self {
            Self::Auto | Self::Loopback => CaptureKind::Loopback,
            Self::LineIn => CaptureKind::Input,
        }
    }

    pub fn allow_plugin(self) -> bool {
        matches!(self, Self::Auto)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Loopback => "loopback",
            Self::LineIn => "linein",
        }
    }

    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "loopback" => Self::Loopback,
            "linein" | "input" | "mic" => Self::LineIn,
            _ => Self::Auto,
        }
    }
}

/// GPU adapter selection preference (persisted and overridable via `--gpu`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuChoice {
    /// Prefer integrated GPU first, falling back to discrete (battery-friendly default).
    #[default]
    Auto,
    /// Prefer discrete GPU (RTX / RX) first, falling back to integrated.
    Discrete,
    /// Prefer integrated GPU explicitly.
    Integrated,
}

impl GpuChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto (Integrated -> Discrete)",
            Self::Discrete => "Discrete GPU (RTX / RX)",
            Self::Integrated => "Integrated GPU (Low Power)",
        }
    }

    pub fn primary_preference(self) -> GpuPreference {
        match self {
            Self::Discrete => GpuPreference::Discrete,
            Self::Auto | Self::Integrated => GpuPreference::Integrated,
        }
    }

    pub fn fallback_preference(self) -> GpuPreference {
        match self {
            Self::Discrete => GpuPreference::Integrated,
            Self::Auto | Self::Integrated => GpuPreference::Discrete,
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "discrete" | "dgpu" | "rtx" | "high" => Self::Discrete,
            "integrated" | "igpu" | "low" => Self::Integrated,
            _ => Self::Auto,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Discrete => "discrete",
            Self::Integrated => "integrated",
        }
    }
}

/// Resolution preset for MP4 recording & Spout2 virtual output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecordResolution {
    #[default]
    Hd720,
    FullHd1080,
    Stage,
}

impl RecordResolution {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hd720 => "720p (1280×720)",
            Self::FullHd1080 => "1080p (1920×1080)",
            Self::Stage => "Match Stage (up to 1080p)",
        }
    }

    pub fn dimensions(self, stage_out: (u32, u32)) -> (u32, u32) {
        let (w, h) = match self {
            Self::Hd720 => (1280, 720),
            Self::FullHd1080 => (1920, 1080),
            Self::Stage => {
                if stage_out.0 >= 320 && stage_out.1 >= 180 {
                    (stage_out.0.min(1920), stage_out.1.min(1080))
                } else {
                    (1920, 1080)
                }
            }
        };
        ((w & !1).max(16), (h & !1).max(16))
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Hd720 => "720p",
            Self::FullHd1080 => "1080p",
            Self::Stage => "stage",
        }
    }

    fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "1080p" | "1080" | "fhd" => Self::FullHd1080,
            "stage" | "native" => Self::Stage,
            _ => Self::Hd720,
        }
    }
}

/// User preferences persisted in `%APPDATA%\ilanaVisual\settings.txt`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppSettings {
    pub audio_mode: AudioCaptureMode,
    pub audio_device: Option<String>,
    /// Linear input gain (`0.25..=4.0`, default `1.0`) applied before analysis.
    pub audio_gain: f32,
    /// Explicit MIDI input port name, or `None` for Auto: an APC mini, and any other port only
    /// while the show has learned controls or one is being learned.
    pub midi_port: Option<String>,
    pub gpu_choice: GpuChoice,
    pub record_resolution: RecordResolution,
    /// Target H.264 bitrate in Mbps (`4..=40`, default `14`).
    pub record_bitrate_mbps: u32,
    /// Include stereo AAC audio track in recorded MP4 files (default `true`).
    pub record_audio: bool,
    /// Optional custom recording folder (`None` -> `Videos\ilanaVisual`).
    pub record_dir: Option<String>,
    /// Song Player speaker output volume (`0.0..=1.0`, default `1.0`).
    pub song_volume: f32,
    /// Global UI zoom scale (`1.0..=1.5`, default `1.0`).
    pub ui_scale: f32,
    /// Calm / Reduced Motion mode: disables blinking queued pads & rapid spectrum jitter.
    pub reduced_motion: bool,
    /// Global Datamosh FX disable preference (`false` = enabled, `true` = disabled across all clips).
    pub mosh_disabled: bool,
    /// Power / iGPU optimization profile (`Auto` adapts automatically to battery & integrated GPUs).
    pub power_profile: PowerProfile,
    /// Start with the last show and the stage on `stage_display`, ready for the venue (default
    /// `false`: a default show and no stage).
    pub resume_show: bool,
    /// The last display other than the primary one that the stage was put on.
    pub stage_display: Option<RememberedDisplay>,
}

/// A display remembered between runs, by what the OS calls it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RememberedDisplay {
    pub name: String,
    pub device_path: Option<String>,
}

/// Power / thermal budget mode for running alongside Ableton Live on laptops and iGPUs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PowerProfile {
    #[default]
    Auto,
    Battery,
    Balanced,
    Performance,
}

impl PowerProfile {
    pub const ALL: [PowerProfile; 4] = [
        PowerProfile::Auto,
        PowerProfile::Battery,
        PowerProfile::Balanced,
        PowerProfile::Performance,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Battery => "Battery",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Battery => "battery",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "battery" | "eco" | "low" => Self::Battery,
            "balanced" | "igpu" => Self::Balanced,
            "performance" | "perf" | "high" => Self::Performance,
            _ => Self::Auto,
        }
    }

    /// Resolve concrete frame-rate, scale, and cadence limits from live power & GPU state.
    pub fn resolve(self, on_battery: bool, integrated_gpu: bool, cli_fps: u32) -> PowerBudget {
        let tier = match self {
            Self::Auto => {
                if on_battery {
                    Self::Battery
                } else if integrated_gpu {
                    Self::Balanced
                } else {
                    Self::Performance
                }
            }
            explicit => explicit,
        };
        let mut budget = match tier {
            Self::Battery => PowerBudget {
                active_label: "Battery",
                stage_fps: 30,
                preview_fps: 15,
                max_layer_scale: 0.40,
                ui_max_hz: 30,
                status_interval_ms: 250,
                adaptive_scaling: true,
            },
            Self::Balanced | Self::Auto => PowerBudget {
                active_label: "Balanced",
                stage_fps: 45,
                preview_fps: 24,
                max_layer_scale: 0.50,
                ui_max_hz: 45,
                status_interval_ms: 150,
                adaptive_scaling: true,
            },
            Self::Performance => PowerBudget {
                active_label: "Performance",
                stage_fps: 60,
                preview_fps: 30,
                max_layer_scale: 1.00,
                ui_max_hz: 60,
                status_interval_ms: 100,
                adaptive_scaling: false,
            },
        };
        if cli_fps == 0 {
            if tier == Self::Performance {
                budget.stage_fps = 0;
            }
        } else if cli_fps < budget.stage_fps {
            budget.stage_fps = cli_fps;
        }
        budget
    }
}

/// Active hardware-aware power limits enforced by the render thread and control window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerBudget {
    pub active_label: &'static str,
    pub stage_fps: u32,
    pub preview_fps: u32,
    pub max_layer_scale: f32,
    pub ui_max_hz: u32,
    pub status_interval_ms: u64,
    pub adaptive_scaling: bool,
}

impl Default for PowerBudget {
    fn default() -> Self {
        PowerProfile::Auto.resolve(false, false, mosh_render::DEFAULT_MAX_FPS)
    }
}

/// Heuristic detection of integrated GPUs or software adapters from the Vulkan adapter name.
pub fn is_integrated_gpu_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    let discrete_hints = [
        "nvidia",
        "geforce",
        "rtx",
        "gtx",
        "quadro",
        "titan",
        "radeon rx",
        "radeon pro",
        "rx 5",
        "rx 6",
        "rx 7",
        "rx 8",
        "rx 9",
        "arc a",
        "arc b",
    ];
    if discrete_hints.iter().any(|h| lower.contains(h)) {
        return false;
    }
    let igpu_hints = [
        "intel",
        "uhd",
        "iris",
        "arc(tm)",
        "arc graphics",
        "radeon(tm)",
        "radeon graphics",
        "vega",
        "780m",
        "680m",
        "880m",
        "890m",
        "610m",
        "660m",
        "qualcomm",
        "adreno",
        "apple",
        "llvmpipe",
        "swiftshader",
        "integrated",
    ];
    igpu_hints.iter().any(|h| lower.contains(h))
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            audio_mode: AudioCaptureMode::Auto,
            audio_device: None,
            audio_gain: 1.0,
            midi_port: None,
            gpu_choice: GpuChoice::Auto,
            record_resolution: RecordResolution::Hd720,
            record_bitrate_mbps: 14,
            record_audio: true,
            record_dir: None,
            song_volume: 1.0,
            ui_scale: 1.0,
            reduced_motion: false,
            mosh_disabled: false,
            power_profile: PowerProfile::Auto,
            resume_show: false,
            stage_display: None,
        }
    }
}

impl AppSettings {
    pub fn format_text(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("audio_mode={}\n", self.audio_mode.as_str()));
        if let Some(dev) = self.audio_device.as_deref()
            && !dev.trim().is_empty()
        {
            out.push_str(&format!("audio_device={}\n", dev.replace('\n', " ")));
        }
        out.push_str(&format!("audio_gain={:.3}\n", self.audio_gain.clamp(0.25, 4.0)));
        if let Some(port) = self.midi_port.as_deref()
            && !port.trim().is_empty()
        {
            out.push_str(&format!("midi_port={}\n", port.replace('\n', " ")));
        }
        out.push_str(&format!("gpu_choice={}\n", self.gpu_choice.as_str()));
        out.push_str(&format!(
            "record_resolution={}\n",
            self.record_resolution.as_str()
        ));
        out.push_str(&format!(
            "record_bitrate_mbps={}\n",
            self.record_bitrate_mbps.clamp(4, 40)
        ));
        out.push_str(&format!("record_audio={}\n", self.record_audio));
        if let Some(dir) = self.record_dir.as_deref()
            && !dir.trim().is_empty()
        {
            out.push_str(&format!("record_dir={}\n", dir.replace('\n', " ")));
        }
        out.push_str(&format!(
            "song_volume={:.3}\n",
            self.song_volume.clamp(0.0, 1.0)
        ));
        out.push_str(&format!(
            "ui_scale={:.2}\n",
            self.ui_scale.clamp(1.0, 1.5)
        ));
        out.push_str(&format!("reduced_motion={}\n", self.reduced_motion));
        out.push_str(&format!("mosh_disabled={}\n", self.mosh_disabled));
        out.push_str(&format!("power_profile={}\n", self.power_profile.as_str()));
        out.push_str(&format!("resume_show={}\n", self.resume_show));
        if let Some(display) = self.stage_display.as_ref() {
            out.push_str(&format!("stage_display={}\n", display.name.replace('\n', " ")));
            if let Some(path) = display.device_path.as_deref() {
                out.push_str(&format!("stage_display_path={}\n", path.replace('\n', " ")));
            }
        }
        out
    }

    pub fn parse_text(text: &str) -> Self {
        let mut s = Self::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "audio_mode" => s.audio_mode = AudioCaptureMode::parse(v),
                "audio_device" if !v.is_empty() => s.audio_device = Some(v.to_string()),
                "audio_gain" => {
                    if let Ok(g) = v.parse::<f32>()
                        && g.is_finite()
                    {
                        s.audio_gain = g.clamp(0.25, 4.0);
                    }
                }
                "midi_port" if !v.is_empty() => s.midi_port = Some(v.to_string()),
                "gpu_choice" => s.gpu_choice = GpuChoice::parse(v),
                "record_resolution" => s.record_resolution = RecordResolution::parse(v),
                "record_bitrate_mbps" => {
                    if let Ok(mbps) = v.parse::<u32>() {
                        s.record_bitrate_mbps = mbps.clamp(4, 40);
                    }
                }
                "record_audio" => s.record_audio = v != "false" && v != "0",
                "record_dir" if !v.is_empty() => s.record_dir = Some(v.to_string()),
                "song_volume" => {
                    if let Ok(vol) = v.parse::<f32>()
                        && vol.is_finite()
                    {
                        s.song_volume = vol.clamp(0.0, 1.0);
                    }
                }
                "ui_scale" => {
                    if let Ok(scale) = v.parse::<f32>()
                        && scale.is_finite()
                    {
                        s.ui_scale = scale.clamp(1.0, 1.5);
                    }
                }
                "reduced_motion" => s.reduced_motion = v == "true" || v == "1",
                "mosh_disabled" => s.mosh_disabled = v == "true" || v == "1",
                "resume_show" => s.resume_show = v == "true" || v == "1",
                "stage_display" if !v.is_empty() => {
                    s.stage_display = Some(RememberedDisplay {
                        name: v.to_string(),
                        device_path: None,
                    });
                }
                "stage_display_path" if !v.is_empty() => {
                    if let Some(display) = s.stage_display.as_mut() {
                        display.device_path = Some(v.to_string());
                    }
                }
                "power_profile" => s.power_profile = PowerProfile::parse(v),
                _ => {}
            }
        }
        s
    }

    pub fn load() -> Self {
        settings_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| Self::parse_text(&t))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = settings_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = mosh_show::io::write_atomic(path, self.format_text());
    }
}

/// App data directory (`%APPDATA%\ilanaVisual`).
pub fn app_data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|d| d.join("ilanaVisual"))
}

pub fn settings_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("settings.txt"))
}

/// Crash-recovery autosave path (`%APPDATA%\ilanaVisual\autosave.ron`).
pub fn autosave_path() -> Option<PathBuf> {
    app_data_dir().map(|d| d.join("autosave.ron"))
}

/// Default MP4 recording folder (`%USERPROFILE%\Videos\ilanaVisual`).
pub fn default_record_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|home| home.join("Videos").join("ilanaVisual"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Installation status of the Ableton Live Tap VST3 plugin (`mosh-tap`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TapPluginStatus {
    pub installed_path: Option<PathBuf>,
    pub source_dll: Option<PathBuf>,
}

const VST3_BUNDLE_NAME: &str = "ilanaVisual Tap.vst3";

/// Locate an already-installed `ilanaVisual Tap.vst3` (or `mosh_tap.vst3`) and a local built
/// `mosh_tap.dll` ready for one-click installation.
pub fn tap_plugin_status() -> TapPluginStatus {
    let mut install_candidates: Vec<PathBuf> = Vec::new();
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let common = PathBuf::from(pf).join("Common Files").join("VST3");
        install_candidates.push(common.join(VST3_BUNDLE_NAME));
        install_candidates.push(common.join("mosh_tap.vst3"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let user_vst3 = PathBuf::from(local)
            .join("Programs")
            .join("Common")
            .join("VST3");
        install_candidates.push(user_vst3.join(VST3_BUNDLE_NAME));
        install_candidates.push(user_vst3.join("mosh_tap.vst3"));
    }
    let installed_path = install_candidates.into_iter().find(|p| p.exists());

    let mut source_candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        source_candidates.push(dir.join("mosh_tap.dll"));
        source_candidates.push(dir.join(VST3_BUNDLE_NAME));
        if let Some(parent) = dir.parent() {
            source_candidates.push(parent.join("release").join("mosh_tap.dll"));
            source_candidates.push(parent.join("debug").join("mosh_tap.dll"));
        }
    }
    source_candidates.push(PathBuf::from("native/target/release/mosh_tap.dll"));
    source_candidates.push(PathBuf::from("target/release/mosh_tap.dll"));
    source_candidates.push(PathBuf::from("native/target/debug/mosh_tap.dll"));
    source_candidates.push(PathBuf::from("target/debug/mosh_tap.dll"));

    let source_dll = source_candidates.into_iter().find(|p| p.is_file());
    TapPluginStatus {
        installed_path,
        source_dll,
    }
}

/// Install the built `mosh_tap.dll` as a standard VST3 bundle (`ilanaVisual Tap.vst3`).
/// Tries `C:\Program Files\Common Files\VST3` first; falls back to per-user
/// `%LOCALAPPDATA%\Programs\Common\VST3` when running without administrator privileges.
pub fn install_tap_plugin() -> Result<PathBuf, String> {
    let status = tap_plugin_status();
    let src = status.source_dll.ok_or_else(|| {
        "mosh_tap.dll not found — run `cargo build --release -p mosh-tap` in native/ first"
            .to_string()
    })?;

    let mut roots = Vec::new();
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(pf).join("Common Files").join("VST3"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(
            PathBuf::from(local)
                .join("Programs")
                .join("Common")
                .join("VST3"),
        );
    }

    let mut last_err = String::from("no VST3 folder available");
    for root in roots {
        match install_vst3_bundle(&src, &root) {
            Ok(bundle_root) => return Ok(bundle_root),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

fn install_vst3_bundle(src_dll: &Path, vst3_root: &Path) -> Result<PathBuf, String> {
    let bundle_root = vst3_root.join(VST3_BUNDLE_NAME);
    let bin_dir = bundle_root.join("Contents").join("x86_64-win");
    std::fs::create_dir_all(&bin_dir)
        .map_err(|e| format!("create {}: {e}", bin_dir.display()))?;
    let dest = bin_dir.join(VST3_BUNDLE_NAME);
    std::fs::copy(src_dll, &dest).map_err(|e| format!("copy to {}: {e}", dest.display()))?;
    Ok(bundle_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_and_clamp() {
        let original = AppSettings {
            audio_mode: AudioCaptureMode::LineIn,
            audio_device: Some("Scarlett 2i2 USB".to_string()),
            audio_gain: 1.75,
            midi_port: Some("APC mini mk2".to_string()),
            gpu_choice: GpuChoice::Discrete,
            record_resolution: RecordResolution::FullHd1080,
            record_bitrate_mbps: 24,
            record_audio: false,
            record_dir: Some("D:\\Captures".to_string()),
            song_volume: 0.72,
            ui_scale: 1.30,
            reduced_motion: true,
            mosh_disabled: true,
            power_profile: PowerProfile::Battery,
            resume_show: true,
            stage_display: Some(RememberedDisplay {
                name: "\\\\.\\DISPLAY2".to_string(),
                device_path: Some("\\\\?\\DISPLAY#EPS=1#5&2b".to_string()),
            }),
        };
        let text = original.format_text();
        let parsed = AppSettings::parse_text(&text);
        assert_eq!(parsed.audio_mode, original.audio_mode);
        assert_eq!(parsed.audio_device, original.audio_device);
        assert!((parsed.audio_gain - 1.75).abs() < 0.01);
        assert_eq!(parsed.midi_port, original.midi_port);
        assert_eq!(parsed.gpu_choice, GpuChoice::Discrete);
        assert_eq!(parsed.record_resolution, RecordResolution::FullHd1080);
        assert_eq!(parsed.record_bitrate_mbps, 24);
        assert!(!parsed.record_audio);
        assert_eq!(parsed.record_dir.as_deref(), Some("D:\\Captures"));
        assert!((parsed.song_volume - 0.72).abs() < 0.01);
        assert!((parsed.ui_scale - 1.30).abs() < 0.01);
        assert!(parsed.reduced_motion);
        assert!(parsed.mosh_disabled);
        assert_eq!(parsed.power_profile, PowerProfile::Battery);
        assert!(parsed.resume_show);
        assert_eq!(parsed.stage_display, original.stage_display);
        assert!(!AppSettings::default().resume_show);
    }

    #[test]
    fn power_profile_resolves_battery_and_igpu_budgets() {
        let bat = PowerProfile::Auto.resolve(true, false, 60);
        assert_eq!(bat.active_label, "Battery");
        assert_eq!(bat.stage_fps, 30);
        assert!(bat.adaptive_scaling);

        let igpu = PowerProfile::Auto.resolve(false, true, 60);
        assert_eq!(igpu.active_label, "Balanced");
        assert_eq!(igpu.stage_fps, 45);
        assert!(igpu.adaptive_scaling);

        let ac_dgpu = PowerProfile::Auto.resolve(false, false, 60);
        assert_eq!(ac_dgpu.active_label, "Performance");
        assert_eq!(ac_dgpu.stage_fps, 60);
        assert!(!ac_dgpu.adaptive_scaling);

        assert!(is_integrated_gpu_name("Intel(R) Iris(R) Xe Graphics"));
        assert!(is_integrated_gpu_name("AMD Radeon(TM) 780M Graphics"));
        assert!(!is_integrated_gpu_name("NVIDIA GeForce RTX 4070 Laptop GPU"));
        assert!(!is_integrated_gpu_name("AMD Radeon RX 7700S"));
    }

    #[test]
    fn record_resolution_keeps_even_dimensions() {
        assert_eq!(RecordResolution::Hd720.dimensions((2560, 1440)), (1280, 720));
        assert_eq!(
            RecordResolution::FullHd1080.dimensions((1280, 720)),
            (1920, 1080)
        );
        assert_eq!(
            RecordResolution::Stage.dimensions((1365, 767)),
            (1364, 766)
        );
    }
}
