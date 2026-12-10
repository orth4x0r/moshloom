//! Built-in audio Song Player & Up-Next Queue (`.mp3`, `.wav`, `.flac`, `.ogg`, `.m4a`).
//!
//! Plays loaded songs straight to the default Windows audio output via `winmm::waveOut` (with a
//! real-time volume control) while streaming matching 256-frame `AudioBlock` chunks into the
//! visual analyzer at full scale so muting speakers never kills the visuals.
//!
//! Memory strategy:
//! - Standard songs (compressed size <= 20 MB and duration <= 10 min) decode into compact stereo
//!   `i16` PCM (half the RAM of `f32`, instant scrub + 128-bin waveform preview).
//! - Long tracks / DJ mixes stream directly from disk via Symphonia with constant ~4 MB RAM and
//!   support seeking via `FormatReader::seek`.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mosh_core::AudioBlock;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

use crate::core::AudioSource;

/// Audio file extensions supported by the built-in Song Player.
pub const SUPPORTED_AUDIO_EXTS: &[&str] = &["mp3", "wav", "flac", "ogg", "m4a", "aac"];

/// True if `path` has a supported audio extension.
pub fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|ext| SUPPORTED_AUDIO_EXTS.contains(&ext.as_str()))
}

/// Frames per analysis block pushed into `mosh-analysis` (matches `mosh-capture` / `mosh-tap`).
const ANALYSIS_BLOCK: usize = 256;
/// Frames per `waveOut` playback chunk (~21 ms at 48 kHz: tight latency, smooth buffering).
const OUT_CHUNK: usize = 1024;
/// Maximum queued analysis blocks waiting for the render thread.
const BLOCK_QUEUE: usize = 64;
/// Number of waveform peak bins rendered on the scrub bar.
pub const WAVEFORM_BINS: usize = 96;
/// Tracks longer than this threshold (in seconds) stream from disk instead of buffering in RAM.
const STREAMING_THRESHOLD_S: f64 = 600.0;
/// Files larger than this byte size stream from disk even when header duration metadata is absent.
const STREAMING_THRESHOLD_BYTES: u64 = 24 * 1024 * 1024;

/// Decide whether an audio file should stream from disk instead of decoding fully into RAM.
///
/// Streams whenever `file_bytes` exceeds [`STREAMING_THRESHOLD_BYTES`] (including files with
/// `total_frames == 0`, such as MP3s without a Xing/VBRI frame-count header), or when the known
/// duration exceeds [`STREAMING_THRESHOLD_S`].
pub fn should_stream_file(file_bytes: u64, total_frames: u64, sample_rate: u32) -> bool {
    if file_bytes > STREAMING_THRESHOLD_BYTES {
        return true;
    }
    if total_frames > 0 && sample_rate > 0 {
        let dur_s = total_frames as f64 / f64::from(sample_rate);
        if dur_s > STREAMING_THRESHOLD_S {
            return true;
        }
    }
    false
}

/// Snapshot of the built-in song player & queue mirrored to the control window UI.
#[derive(Clone, Debug, PartialEq)]
pub struct SongState {
    pub current: Option<String>,
    pub playing: bool,
    pub loading: bool,
    pub streaming: bool,
    pub position_s: f64,
    pub duration_s: f64,
    pub volume: f32,
    /// Optional Ableton `.asd` BPM locked from a sibling `.asd` file.
    pub asd_bpm: Option<f32>,
    /// Number of warp markers read from the sibling `.asd` file.
    pub asd_markers: usize,
    /// Downsampled peak amplitude envelope (`0.0..=1.0`) for the waveform scrub bar.
    pub peaks: Vec<f32>,
    pub queue: Vec<String>,
}

impl Default for SongState {
    fn default() -> Self {
        SongState {
            current: None,
            playing: false,
            loading: false,
            streaming: false,
            position_s: 0.0,
            duration_s: 0.0,
            volume: 1.0,
            asd_bpm: None,
            asd_markers: 0,
            peaks: Vec::new(),
            queue: Vec::new(),
        }
    }
}

/// Either compact stereo 16-bit PCM in memory or a streaming disk track for long DJ mixes.
#[derive(Clone)]
pub enum TrackStorage {
    InMemory(Arc<Vec<[i16; 2]>>),
    Streaming { total_frames: usize },
}

/// Loaded audio track metadata + PCM storage (or streaming handle).
#[derive(Clone)]
pub struct DecodedTrack {
    pub name: String,
    pub path: PathBuf,
    pub sample_rate: u32,
    pub storage: TrackStorage,
    pub peaks: Vec<f32>,
    /// Optional Ableton `.asd` warp grid found beside this audio file.
    pub asd: Option<mosh_als::AsdInfo>,
}

impl DecodedTrack {
    pub fn total_frames(&self) -> usize {
        match &self.storage {
            TrackStorage::InMemory(frames) => frames.len(),
            TrackStorage::Streaming { total_frames } => *total_frames,
        }
    }

    pub fn is_streaming(&self) -> bool {
        matches!(self.storage, TrackStorage::Streaming { .. })
    }

    pub fn duration_s(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.total_frames() as f64 / f64::from(self.sample_rate)
        }
    }

    /// Load an `.mp3`, `.wav`, `.flac`, `.ogg`, or `.m4a` file. Short/medium tracks decode into
    /// compact stereo `i16` PCM with a 96-bin peak waveform; long mixes stream from disk.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_with_asd(path, None)
    }

    /// Load an audio file with an explicit Ableton `.asd` warp grid override, or auto-discover
    /// a sibling `.asd` sidecar when `asd_override` is `None`.
    pub fn load_with_asd(
        path: impl AsRef<Path>,
        asd_override: Option<mosh_als::AsdInfo>,
    ) -> Result<Self, String> {
        let path = path.as_ref().to_path_buf();
        let name = display_name(&path);
        let asd = asd_override
            .or_else(|| {
                mosh_als::find_companion_asd(&path).and_then(|p| mosh_als::read_asd(&p).ok())
            })
            .filter(|info| info.bpm.is_some() || !info.warp_markers.is_empty());

        // Probe metadata first so very long DJ sets stream cleanly without a multi-GB RAM spike.
        if let Ok(meta) = probe_audio_metadata(&path) {
            let file_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if should_stream_file(file_bytes, meta.total_frames as u64, meta.sample_rate) {
                let sample_rate = if meta.sample_rate == 0 {
                    44_100
                } else {
                    meta.sample_rate.max(8_000)
                };
                return Ok(DecodedTrack {
                    name,
                    path,
                    sample_rate,
                    storage: TrackStorage::Streaming {
                        total_frames: meta.total_frames,
                    },
                    peaks: Vec::new(),
                    asd,
                });
            }
        }

        let (samples, sample_rate, channels) =
            mosh_analysis::offline::read_audio(&path).map_err(|e| e.to_string())?;
        let ch = usize::from(channels.max(1));
        let count = samples.len() / ch;
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let base = i * ch;
            let l = samples[base];
            let r = if ch >= 2 { samples[base + 1] } else { l };
            frames.push([
                (l.clamp(-1.0, 1.0) * 32_767.0).round() as i16,
                (r.clamp(-1.0, 1.0) * 32_767.0).round() as i16,
            ]);
        }
        let peaks = compute_peaks_i16(&frames, WAVEFORM_BINS);
        Ok(DecodedTrack {
            name,
            path,
            sample_rate: sample_rate.max(8_000),
            storage: TrackStorage::InMemory(Arc::new(frames)),
            peaks,
            asd,
        })
    }
}

struct AudioMeta {
    sample_rate: u32,
    total_frames: usize,
}

fn probe_audio_metadata(path: &Path) -> Result<AudioMeta, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let track = probed
        .format
        .default_track()
        .ok_or_else(|| "no audio track".to_string())?;
    let sr = track.codec_params.sample_rate.unwrap_or(0);
    let n_frames = track.codec_params.n_frames.unwrap_or(0) as usize;
    Ok(AudioMeta {
        sample_rate: sr,
        total_frames: n_frames,
    })
}

/// Compute `bins` downsampled peak amplitudes (`0.0..=1.0`) from stereo `i16` PCM.
pub fn compute_peaks_i16(frames: &[[i16; 2]], bins: usize) -> Vec<f32> {
    if frames.is_empty() || bins == 0 {
        return Vec::new();
    }
    let mut peaks = vec![0.0f32; bins];
    let n = frames.len();
    for (b, slot) in peaks.iter_mut().enumerate() {
        let start = (b * n) / bins;
        let end = (((b + 1) * n) / bins).max(start + 1).min(n);
        let step = ((end - start) / 64).max(1);
        let mut max_amp = 0i32;
        let mut idx = start;
        while idx < end {
            let [l, r] = frames[idx];
            max_amp = max_amp.max(i32::from(l).abs()).max(i32::from(r).abs());
            idx += step;
        }
        *slot = (max_amp as f32 / 32_767.0).clamp(0.0, 1.0);
    }
    // Normalise mildly so quiet masters still show a clear silhouette.
    let peak_max = peaks.iter().copied().fold(0.0f32, f32::max);
    if peak_max > 0.05 && peak_max < 0.85 {
        let scale = 0.9 / peak_max;
        for p in &mut peaks {
            *p = (*p * scale).min(1.0);
        }
    }
    peaks
}

/// Clean short display title for an audio file path.
pub fn display_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

/// Shared playback cursor & control flags between the render thread and the audio output thread.
struct PlaybackControl {
    playing: AtomicBool,
    stop: AtomicBool,
    finished: AtomicBool,
    frame_pos: AtomicUsize,
    seek_target: AtomicU64, // u64::MAX = no pending seek, else target frame index
    volume_bits: AtomicU32,
    asd: Mutex<Option<mosh_als::AsdInfo>>,
}

impl PlaybackControl {
    fn new(volume: f32, asd: Option<mosh_als::AsdInfo>) -> Self {
        PlaybackControl {
            playing: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            frame_pos: AtomicUsize::new(0),
            seek_target: AtomicU64::new(u64::MAX),
            volume_bits: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            asd: Mutex::new(asd),
        }
    }

    fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed)).clamp(0.0, 1.0)
    }

    fn set_volume(&self, v: f32) {
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
}

/// Active audio output session for one loaded [`DecodedTrack`].
struct ActivePlayback {
    track: DecodedTrack,
    ctl: Arc<PlaybackControl>,
    rx: Receiver<AudioBlock>,
    thread: Option<JoinHandle<()>>,
}

impl ActivePlayback {
    fn start(track: DecodedTrack, volume: f32) -> Self {
        let ctl = Arc::new(PlaybackControl::new(volume, track.asd.clone()));
        let (tx, rx) = sync_channel::<AudioBlock>(BLOCK_QUEUE);
        let t_ctl = Arc::clone(&ctl);
        let sample_rate = track.sample_rate;
        let storage = track.storage.clone();
        let path = track.path.clone();
        let thread = std::thread::Builder::new()
            .name("mosh-song-audio".into())
            .spawn(move || match storage {
                TrackStorage::InMemory(frames) => {
                    playback_loop_memory(frames, sample_rate, t_ctl, tx)
                }
                TrackStorage::Streaming { total_frames } => {
                    playback_loop_streaming(path, sample_rate, total_frames, t_ctl, tx)
                }
            })
            .ok();
        ActivePlayback {
            track,
            ctl,
            rx,
            thread,
        }
    }

    fn set_asd(&mut self, info: mosh_als::AsdInfo) {
        self.track.asd = Some(info.clone());
        if let Ok(mut guard) = self.ctl.asd.lock() {
            *guard = Some(info);
        }
    }

    fn position_s(&self) -> f64 {
        let pos = self.ctl.frame_pos.load(Ordering::Relaxed);
        pos as f64 / f64::from(self.track.sample_rate.max(1))
    }

    fn is_playing(&self) -> bool {
        self.ctl.playing.load(Ordering::Relaxed)
    }

    fn is_finished(&self) -> bool {
        self.ctl.finished.load(Ordering::Relaxed)
    }

    fn set_playing(&self, play: bool) {
        self.ctl.playing.store(play, Ordering::Relaxed);
    }

    fn set_volume(&self, volume: f32) {
        self.ctl.set_volume(volume);
    }

    fn seek_s(&self, seconds: f64) {
        let raw_target = (seconds.max(0.0) * f64::from(self.track.sample_rate)) as usize;
        let total = self.track.total_frames();
        let target = if total > 0 {
            raw_target.min(total.saturating_sub(1))
        } else {
            raw_target
        };
        self.ctl.finished.store(false, Ordering::Relaxed);
        self.ctl.seek_target.store(target as u64, Ordering::Release);
    }
}

impl Drop for ActivePlayback {
    fn drop(&mut self) {
        self.ctl.stop.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Result of a background audio file decode.
enum LoadResult {
    Ready { seq: u64, track: DecodedTrack, play_now: bool },
    Failed { seq: u64, name: String, error: String },
}

/// Outcome of loading or attaching an Ableton `.asd` warp file onto [`SongDeck`].
#[derive(Clone, Debug, PartialEq)]
pub enum AsdLoadOutcome {
    /// Warp grid attached live onto the currently loaded song without interrupting playback.
    Attached(String),
    /// Companion audio is decoding (or appended to Up Next) with the `.asd` warp grid attached.
    Loading(String),
    /// No companion audio was found alongside the `.asd`, so only the warp tempo is available.
    BpmOnly { bpm: f32, message: String },
    /// Neither companion audio nor usable tempo/markers were found inside the `.asd`.
    Unusable(String),
}

fn paths_match(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    } else {
        a == b
    }
}

/// Manages the currently playing song, background decoding, volume, and the Up-Next song queue.
pub struct SongDeck {
    active: Option<ActivePlayback>,
    queue: VecDeque<PathBuf>,
    /// Generation id of the latest in-flight decode, cleared once its `LoadResult` is handled.
    pending_gen: Option<u64>,
    decode_gen: u64,
    volume: f32,
    load_tx: SyncSender<LoadResult>,
    load_rx: Receiver<LoadResult>,
    song_changes: u64,
    shared_blocks: Arc<Mutex<VecDeque<AudioBlock>>>,
    loaded_flag: Arc<AtomicBool>,
}

impl Default for SongDeck {
    fn default() -> Self {
        Self::new()
    }
}

impl SongDeck {
    pub fn new() -> Self {
        let (load_tx, load_rx) = sync_channel(16);
        SongDeck {
            active: None,
            queue: VecDeque::new(),
            pending_gen: None,
            decode_gen: 0,
            volume: 1.0,
            load_tx,
            load_rx,
            song_changes: 0,
            shared_blocks: Arc::new(Mutex::new(VecDeque::with_capacity(64))),
            loaded_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Build the [`AudioSource`] handle handed to [`crate::core::InputMux`].
    pub fn audio_source(&self) -> SongAudioSource {
        SongAudioSource {
            blocks: Arc::clone(&self.shared_blocks),
            loaded: Arc::clone(&self.loaded_flag),
        }
    }

    /// Set speaker playback volume (`0.0..=1.0`). Does not attenuate visual analysis.
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
        if let Some(active) = self.active.as_ref() {
            active.set_volume(self.volume);
        }
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Add `path` to the deck: plays immediately if nothing is loaded (or `force_play_now` is true),
    /// otherwise appends to the Up-Next queue.
    pub fn enqueue(&mut self, path: PathBuf, force_play_now: bool) -> String {
        let name = display_name(&path);
        if force_play_now || (self.active.is_none() && self.pending_gen.is_none()) {
            self.start_decode(path, true, None);
            format!("loading song: {name}")
        } else {
            self.queue.push_back(path);
            format!("added to Up Next queue (#{}): {name}", self.queue.len())
        }
    }

    /// Attach an Ableton `.asd` warp grid to the active song, or load/queue its companion audio.
    pub fn load_asd(
        &mut self,
        audio: Option<PathBuf>,
        info: mosh_als::AsdInfo,
        play_now: bool,
    ) -> AsdLoadOutcome {
        let has_grid = info.bpm.is_some() || !info.warp_markers.is_empty();
        if has_grid
            && let Some(active) = self.active.as_mut()
            && audio
                .as_deref()
                .is_none_or(|p| paths_match(p, &active.track.path))
        {
            let title = active.track.name.clone();
            let bpm_note = info
                .bpm
                .map(|b| format!("{b:.1} BPM, "))
                .unwrap_or_default();
            let markers = info.warp_markers.len();
            active.set_asd(info);
            return AsdLoadOutcome::Attached(format!(
                "attached Ableton .asd warp grid ({bpm_note}{markers} markers) to {title}"
            ));
        }

        if let Some(audio) = audio {
            let name = display_name(&audio);
            let grid_note = info
                .bpm
                .map(|b| {
                    format!(
                        " with .asd warp grid ({b:.1} BPM, {} markers)",
                        info.warp_markers.len()
                    )
                })
                .unwrap_or_else(|| " via Ableton .asd companion audio".to_string());
            if play_now || (self.active.is_none() && self.pending_gen.is_none()) {
                self.start_decode(audio, true, has_grid.then_some(info));
                return AsdLoadOutcome::Loading(format!("loading {name}{grid_note}"));
            }
            self.queue.push_back(audio);
            return AsdLoadOutcome::Loading(format!(
                "added to Up Next queue (#{}): {name}",
                self.queue.len()
            ));
        }

        if let Some(bpm) = info.bpm {
            let markers = info.warp_markers.len();
            return AsdLoadOutcome::BpmOnly {
                bpm,
                message: format!(
                    "applied .asd tempo: {bpm:.1} BPM ({markers} warp markers) — load a song or place matching audio beside it for full warp sync"
                ),
            };
        }

        AsdLoadOutcome::Unusable("no companion audio or warp tempo found in .asd".to_string())
    }

    /// Jump immediately to queued song `index` (removing it from Up Next).
    pub fn play_queued(&mut self, index: usize) -> Option<String> {
        let path = self.queue.remove(index)?;
        let name = display_name(&path);
        self.start_decode(path, true, None);
        Some(format!("loading queued song: {name}"))
    }

    /// Remove song `index` from the Up-Next queue.
    pub fn remove_queued(&mut self, index: usize) {
        let _ = self.queue.remove(index);
    }

    /// Skip to the next song in the Up-Next queue (or restart current song if queue is empty).
    pub fn next_song(&mut self) -> Option<String> {
        if let Some(path) = self.queue.pop_front() {
            let name = display_name(&path);
            self.start_decode(path, true, None);
            Some(format!("next song: {name}"))
        } else if let Some(active) = self.active.as_ref() {
            active.seek_s(0.0);
            active.set_playing(true);
            Some(format!("restarted: {}", active.track.name))
        } else {
            None
        }
    }

    pub fn toggle_play(&mut self) {
        if let Some(active) = self.active.as_ref() {
            let next = !active.is_playing();
            active.set_playing(next);
        } else if let Some(path) = self.queue.pop_front() {
            self.start_decode(path, true, None);
        }
    }

    pub fn seek_s(&mut self, seconds: f64) {
        if let Some(active) = self.active.as_ref() {
            active.seek_s(seconds);
        }
    }

    /// Eject the current song and return audio input to Ableton Live / System Loopback.
    pub fn eject(&mut self) {
        self.decode_gen = self.decode_gen.wrapping_add(1);
        self.pending_gen = None;
        self.active = None;
        self.loaded_flag.store(false, Ordering::Release);
        if let Ok(mut q) = self.shared_blocks.lock() {
            q.clear();
        }
    }

    pub fn clear_queue(&mut self) {
        self.queue.clear();
    }

    pub fn song_changes(&self) -> u64 {
        self.song_changes
    }

    /// True when a song is currently loaded in the deck and explicitly paused.
    pub fn is_paused(&self) -> bool {
        self.active.as_ref().is_some_and(|a| !a.is_playing())
    }

    /// Poll finished decodes, drain audio blocks into `SongAudioSource`, and auto-advance when a
    /// song finishes. Returns any status/error notifications for the user.
    pub fn poll(&mut self) -> Vec<String> {
        let mut notes = Vec::new();
        while let Ok(res) = self.load_rx.try_recv() {
            match res {
                LoadResult::Ready { seq, track, play_now } => {
                    if seq != self.decode_gen {
                        continue;
                    }
                    self.pending_gen = None;
                    if play_now || self.active.is_none() {
                        let asd_note = track
                            .asd
                            .as_ref()
                            .and_then(|a| a.bpm)
                            .map(|b| format!(", ASD {b:.1} BPM"))
                            .unwrap_or_default();
                        let mode_note = if track.is_streaming() { ", streaming" } else { "" };
                        let msg = format!(
                            "playing song: {} ({:.0}s, {} Hz{mode_note}{asd_note})",
                            track.name,
                            track.duration_s(),
                            track.sample_rate
                        );
                        self.activate(track);
                        notes.push(msg);
                    }
                }
                LoadResult::Failed { seq, name, error } => {
                    if seq != self.decode_gen {
                        continue;
                    }
                    self.pending_gen = None;
                    notes.push(format!("could not load song {name}: {error}"));
                    if self.active.is_none() {
                        if let Some(next_path) = self.queue.pop_front() {
                            let next_name = display_name(&next_path);
                            self.start_decode(next_path, true, None);
                            notes.push(format!("advancing queue -> {next_name}"));
                        } else {
                            self.loaded_flag.store(false, Ordering::Release);
                        }
                    }
                }
            }
        }

        let mut finished = false;
        if let Some(active) = self.active.as_mut() {
            if let Ok(mut out) = self.shared_blocks.lock() {
                while let Ok(block) = active.rx.try_recv() {
                    if out.len() >= BLOCK_QUEUE {
                        out.pop_front();
                    }
                    out.push_back(block);
                }
            }
            finished = active.is_finished();
        }
        if finished && self.pending_gen.is_none() {
            if let Some(next_path) = self.queue.pop_front() {
                let next_name = display_name(&next_path);
                // Drop finished playback so subsequent 16 ms ticks do not re-enter auto-advance
                // while the next queued track is decoding on a background thread.
                self.active = None;
                self.start_decode(next_path, true, None);
                notes.push(format!("advancing queue -> {next_name}"));
            } else if let Some(active) = self.active.as_ref() {
                active.seek_s(0.0);
                active.set_playing(true);
            }
        }
        notes
    }

    pub fn state(&self) -> SongState {
        let queue = self.queue.iter().map(|p| display_name(p)).collect();
        match self.active.as_ref() {
            Some(active) => SongState {
                current: Some(active.track.name.clone()),
                playing: active.is_playing(),
                loading: self.pending_gen.is_some(),
                streaming: active.track.is_streaming(),
                position_s: active.position_s(),
                duration_s: active.track.duration_s(),
                volume: self.volume,
                asd_bpm: active.track.asd.as_ref().and_then(|a| a.bpm),
                asd_markers: active.track.asd.as_ref().map_or(0, |a| a.warp_markers.len()),
                peaks: active.track.peaks.clone(),
                queue,
            },
            None => SongState {
                current: None,
                playing: false,
                loading: self.pending_gen.is_some(),
                streaming: false,
                position_s: 0.0,
                duration_s: 0.0,
                volume: self.volume,
                asd_bpm: None,
                asd_markers: 0,
                peaks: Vec::new(),
                queue,
            },
        }
    }

    fn activate(&mut self, track: DecodedTrack) {
        self.active = None;
        if let Ok(mut q) = self.shared_blocks.lock() {
            q.clear();
        }
        self.active = Some(ActivePlayback::start(track, self.volume));
        self.loaded_flag.store(true, Ordering::Release);
        self.song_changes = self.song_changes.wrapping_add(1);
    }

    fn start_decode(
        &mut self,
        path: PathBuf,
        play_now: bool,
        asd_override: Option<mosh_als::AsdInfo>,
    ) {
        self.decode_gen = self.decode_gen.wrapping_add(1);
        let seq = self.decode_gen;
        self.pending_gen = Some(seq);
        let tx = self.load_tx.clone();
        let name = display_name(&path);
        let _ = std::thread::Builder::new()
            .name("mosh-song-decode".into())
            .spawn(move || {
                let res = match DecodedTrack::load_with_asd(&path, asd_override) {
                    Ok(track) => LoadResult::Ready { seq, track, play_now },
                    Err(error) => LoadResult::Failed { seq, name, error },
                };
                let _ = tx.send(res);
            });
    }
}

/// [`AudioSource`] bridge that feeds the active song's blocks into `AppCore`'s `InputMux`.
pub struct SongAudioSource {
    blocks: Arc<Mutex<VecDeque<AudioBlock>>>,
    loaded: Arc<AtomicBool>,
}

impl AudioSource for SongAudioSource {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        if !self.loaded.load(Ordering::Acquire) {
            return false;
        }
        if let Ok(mut q) = self.blocks.lock() {
            while let Some(block) = q.pop_front() {
                out.push(block);
            }
        }
        true
    }

    fn label(&self) -> &'static str {
        "song"
    }
}

fn push_analysis_blocks(
    slice: &[[i16; 2]],
    cursor: usize,
    sample_rate: u32,
    asd: Option<&mosh_als::AsdInfo>,
    tx: &SyncSender<AudioBlock>,
) {
    let mut block_offset = 0usize;
    for block_slice in slice.chunks(ANALYSIS_BLOCK) {
        let mut samples = Vec::with_capacity(block_slice.len() * 2);
        for &[l, r] in block_slice {
            samples.push(f32::from(l) / 32_768.0);
            samples.push(f32::from(r) / 32_768.0);
        }
        let frame_idx = cursor + block_offset;
        let time_s = frame_idx as f64 / f64::from(sample_rate);
        let transport = asd.and_then(|info| info.transport_at(time_s, frame_idx as u64, true));
        let block = AudioBlock {
            sample_rate,
            channels: 2,
            samples,
            transport,
        };
        block_offset += block_slice.len();
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) = tx.try_send(block) {
            break;
        }
    }
}

/// Convert a Symphonia track timestamp (`SeekedTo::actual_ts`) into a PCM frame cursor.
fn ts_to_frame(actual_ts: u64, time_base: Option<TimeBase>, sample_rate: u32) -> usize {
    match time_base {
        Some(tb) => {
            let t = tb.calc_time(actual_ts);
            let secs = t.seconds as f64 + t.frac;
            (secs * f64::from(sample_rate.max(1))).round().max(0.0) as usize
        }
        None => actual_ts as usize,
    }
}

/// Emit one silent analysis block while paused so analyzer loudness and FFT bands decay to zero
/// instead of freezing at the last active level.
fn push_paused_silence(
    cursor: usize,
    sample_rate: u32,
    ctl: &PlaybackControl,
    tx: &SyncSender<AudioBlock>,
) {
    let transport = ctl.asd.lock().ok().and_then(|guard| {
        guard.as_ref().and_then(|info| {
            let time_s = cursor as f64 / f64::from(sample_rate.max(1));
            info.transport_at(time_s, cursor as u64, false)
        })
    });
    let _ = tx.try_send(AudioBlock {
        sample_rate,
        channels: 2,
        samples: vec![0.0; ANALYSIS_BLOCK * 2],
        transport,
    });
}

/// Playback worker for compact in-memory stereo `i16` tracks.
fn playback_loop_memory(
    frames: Arc<Vec<[i16; 2]>>,
    sample_rate: u32,
    ctl: Arc<PlaybackControl>,
    tx: SyncSender<AudioBlock>,
) {
    if frames.is_empty() {
        ctl.finished.store(true, Ordering::Release);
        return;
    }

    #[cfg(windows)]
    let mut wave = win_wave::WaveOut::open(sample_rate).ok();

    let total = frames.len();
    let mut cursor: usize = 0;
    let mut was_playing = true;
    let mut next_wall = Instant::now();
    let chunk_dur = Duration::from_secs_f64(OUT_CHUNK as f64 / f64::from(sample_rate));

    while !ctl.stop.load(Ordering::Acquire) {
        let seek = ctl.seek_target.swap(u64::MAX, Ordering::AcqRel);
        if seek != u64::MAX {
            cursor = (seek as usize).min(total.saturating_sub(1));
            ctl.frame_pos.store(cursor, Ordering::Relaxed);
            #[cfg(windows)]
            if let Some(w) = wave.as_mut() {
                w.reset();
            }
            next_wall = Instant::now();
        }

        if !ctl.playing.load(Ordering::Relaxed) {
            if was_playing {
                was_playing = false;
                #[cfg(windows)]
                if let Some(w) = wave.as_mut() {
                    w.reset();
                }
            }
            push_paused_silence(cursor, sample_rate, &ctl, &tx);
            std::thread::sleep(Duration::from_millis(50));
            next_wall = Instant::now();
            continue;
        }
        was_playing = true;

        if cursor >= total {
            ctl.finished.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_millis(50));
            next_wall = Instant::now();
            continue;
        }

        let end = (cursor + OUT_CHUNK).min(total);
        let slice = &frames[cursor..end];
        let vol = ctl.volume();

        #[cfg(windows)]
        if let Some(w) = wave.as_mut() {
            w.write_i16_stereo(slice, vol);
        }

        {
            let guard = ctl.asd.lock().ok();
            let asd_ref = guard.as_ref().and_then(|g| g.as_ref());
            push_analysis_blocks(slice, cursor, sample_rate, asd_ref, &tx);
        }

        cursor = end;
        ctl.frame_pos.store(cursor, Ordering::Relaxed);

        next_wall += chunk_dur;
        let now = Instant::now();
        if next_wall > now {
            std::thread::sleep((next_wall - now).min(Duration::from_millis(25)));
        } else if now.saturating_duration_since(next_wall) > Duration::from_millis(120) {
            next_wall = now;
        }
    }
}

/// Low-RAM streaming playback worker for long audio files / DJ mixes (> 10 min or > 24 MB).
fn playback_loop_streaming(
    path: PathBuf,
    sample_rate: u32,
    total_frames: usize,
    ctl: Arc<PlaybackControl>,
    tx: SyncSender<AudioBlock>,
) {
    let Ok(file) = std::fs::File::open(&path) else {
        ctl.finished.store(true, Ordering::Release);
        return;
    };
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let Ok(probed) = symphonia::default::get_probe().format(
        &hint,
        stream,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) else {
        ctl.finished.store(true, Ordering::Release);
        return;
    };
    let mut format = probed.format;
    let Some(track) = format.default_track() else {
        ctl.finished.store(true, Ordering::Release);
        return;
    };
    let track_id = track.id;
    let params = track.codec_params.clone();
    let Ok(mut decoder) = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())
    else {
        ctl.finished.store(true, Ordering::Release);
        return;
    };

    #[cfg(windows)]
    let mut wave = win_wave::WaveOut::open(sample_rate).ok();

    let mut pending: VecDeque<[i16; 2]> = VecDeque::with_capacity(OUT_CHUNK * 4);
    let mut chunk_buf: Vec<[i16; 2]> = Vec::with_capacity(OUT_CHUNK);
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut cursor: usize = 0;
    let mut eof = false;
    let mut was_playing = true;
    let mut next_wall = Instant::now();
    let chunk_dur = Duration::from_secs_f64(OUT_CHUNK as f64 / f64::from(sample_rate.max(1)));

    while !ctl.stop.load(Ordering::Acquire) {
        let seek = ctl.seek_target.swap(u64::MAX, Ordering::AcqRel);
        if seek != u64::MAX {
            let target_frame = if total_frames > 0 {
                (seek as usize).min(total_frames.saturating_sub(1))
            } else {
                seek as usize
            };
            let target_s = target_frame as f64 / f64::from(sample_rate.max(1));
            let time = Time::new(target_s.floor() as u64, target_s.fract());
            if let Ok(seeked) = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time,
                    track_id: Some(track_id),
                },
            ) {
                decoder.reset();
                pending.clear();
                cursor = ts_to_frame(seeked.actual_ts, params.time_base, sample_rate);
                eof = false;
                ctl.frame_pos.store(cursor, Ordering::Relaxed);
                #[cfg(windows)]
                if let Some(w) = wave.as_mut() {
                    w.reset();
                }
                next_wall = Instant::now();
            }
        }

        if !ctl.playing.load(Ordering::Relaxed) {
            if was_playing {
                was_playing = false;
                #[cfg(windows)]
                if let Some(w) = wave.as_mut() {
                    w.reset();
                }
            }
            push_paused_silence(cursor, sample_rate, &ctl, &tx);
            std::thread::sleep(Duration::from_millis(50));
            next_wall = Instant::now();
            continue;
        }
        was_playing = true;

        // Decode packets on demand until we have at least OUT_CHUNK frames ready.
        while pending.len() < OUT_CHUNK && !eof {
            match format.next_packet() {
                Ok(packet) => {
                    if packet.track_id() != track_id {
                        continue;
                    }
                    match decoder.decode(&packet) {
                        Ok(decoded) => {
                            let spec = *decoded.spec();
                            let n_frames = decoded.frames();
                            let ch = spec.channels.count().max(1);
                            if sbuf.as_ref().is_none_or(|b| b.capacity() < n_frames) {
                                sbuf = Some(SampleBuffer::<f32>::new(n_frames as u64, spec));
                            }
                            if let Some(buf) = sbuf.as_mut() {
                                buf.copy_interleaved_ref(decoded);
                                let samples = buf.samples();
                                for i in 0..n_frames {
                                    let base = i * ch;
                                    let l = samples[base];
                                    let r = if ch >= 2 { samples[base + 1] } else { l };
                                    pending.push_back([
                                        (l.clamp(-1.0, 1.0) * 32_767.0).round() as i16,
                                        (r.clamp(-1.0, 1.0) * 32_767.0).round() as i16,
                                    ]);
                                }
                            }
                        }
                        Err(SymphoniaError::DecodeError(_)) => continue,
                        Err(_) => {
                            eof = true;
                            break;
                        }
                    }
                }
                Err(SymphoniaError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                    eof = true;
                    break;
                }
                Err(_) => {
                    eof = true;
                    break;
                }
            }
        }

        if pending.is_empty() {
            ctl.finished.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_millis(50));
            next_wall = Instant::now();
            continue;
        }

        chunk_buf.clear();
        let take = pending.len().min(OUT_CHUNK);
        for _ in 0..take {
            if let Some(frame) = pending.pop_front() {
                chunk_buf.push(frame);
            }
        }

        let vol = ctl.volume();
        #[cfg(windows)]
        if let Some(w) = wave.as_mut() {
            w.write_i16_stereo(&chunk_buf, vol);
        }

        {
            let guard = ctl.asd.lock().ok();
            let asd_ref = guard.as_ref().and_then(|g| g.as_ref());
            push_analysis_blocks(&chunk_buf, cursor, sample_rate, asd_ref, &tx);
        }

        cursor = cursor.saturating_add(chunk_buf.len());
        ctl.frame_pos.store(cursor, Ordering::Relaxed);

        next_wall += chunk_dur;
        let now = Instant::now();
        if next_wall > now {
            std::thread::sleep((next_wall - now).min(Duration::from_millis(25)));
        } else if now.saturating_duration_since(next_wall) > Duration::from_millis(120) {
            next_wall = now;
        }
    }
}

#[cfg(windows)]
mod win_wave {
    use std::ffi::c_void;
    use std::ptr;
    use std::time::Duration;

    const WAVE_MAPPER: u32 = u32::MAX;
    const WAVE_FORMAT_PCM: u16 = 1;
    const WHDR_DONE: u32 = 0x0000_0001;
    const RING_SLOTS: usize = 4;

    #[repr(C)]
    struct WaveFormatEx {
        format_tag: u16,
        channels: u16,
        samples_per_sec: u32,
        avg_bytes_per_sec: u32,
        block_align: u16,
        bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C)]
    struct WaveHdr {
        data: *mut u8,
        buffer_length: u32,
        bytes_recorded: u32,
        user: usize,
        flags: u32,
        loops: u32,
        next: *mut WaveHdr,
        reserved: usize,
    }

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn waveOutOpen(
            phwo: *mut *mut c_void,
            device_id: u32,
            pwfx: *const WaveFormatEx,
            callback: usize,
            instance: usize,
            fdw_open: u32,
        ) -> u32;
        fn waveOutPrepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutWrite(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutUnprepareHeader(hwo: *mut c_void, pwh: *mut WaveHdr, cbwh: u32) -> u32;
        fn waveOutReset(hwo: *mut c_void) -> u32;
        fn waveOutClose(hwo: *mut c_void) -> u32;
    }

    struct Slot {
        hdr: Box<WaveHdr>,
        pcm: Vec<i16>,
        in_flight: bool,
    }

    pub(super) struct WaveOut {
        handle: *mut c_void,
        slots: Vec<Slot>,
        next_slot: usize,
    }

    impl WaveOut {
        pub(super) fn open(sample_rate: u32) -> Result<Self, u32> {
            let channels: u16 = 2;
            let bits: u16 = 16;
            let block_align = channels * (bits / 8);
            let fmt = WaveFormatEx {
                format_tag: WAVE_FORMAT_PCM,
                channels,
                samples_per_sec: sample_rate,
                avg_bytes_per_sec: sample_rate * u32::from(block_align),
                block_align,
                bits_per_sample: bits,
                cb_size: 0,
            };
            let mut handle: *mut c_void = ptr::null_mut();
            let rc = unsafe { waveOutOpen(&mut handle, WAVE_MAPPER, &fmt, 0, 0, 0) };
            if rc != 0 || handle.is_null() {
                return Err(rc);
            }
            let mut slots = Vec::with_capacity(RING_SLOTS);
            for _ in 0..RING_SLOTS {
                slots.push(Slot {
                    hdr: Box::new(WaveHdr {
                        data: ptr::null_mut(),
                        buffer_length: 0,
                        bytes_recorded: 0,
                        user: 0,
                        flags: 0,
                        loops: 0,
                        next: ptr::null_mut(),
                        reserved: 0,
                    }),
                    pcm: Vec::new(),
                    in_flight: false,
                });
            }
            Ok(WaveOut {
                handle,
                slots,
                next_slot: 0,
            })
        }

        pub(super) fn write_i16_stereo(&mut self, frames: &[[i16; 2]], volume: f32) {
            let idx = self.next_slot;
            self.next_slot = (self.next_slot + 1) % self.slots.len();
            let slot = &mut self.slots[idx];

            if slot.in_flight {
                let mut waited = 0u32;
                while (unsafe { ptr::read_volatile(&slot.hdr.flags) } & WHDR_DONE) == 0
                    && waited < 40
                {
                    std::thread::sleep(Duration::from_millis(2));
                    waited += 1;
                }
                unsafe {
                    waveOutUnprepareHeader(
                        self.handle,
                        slot.hdr.as_mut(),
                        std::mem::size_of::<WaveHdr>() as u32,
                    );
                }
                slot.in_flight = false;
            }

            slot.pcm.clear();
            slot.pcm.reserve(frames.len() * 2);
            let vol = volume.clamp(0.0, 1.0);
            if (vol - 1.0).abs() < 1e-4 {
                for &[l, r] in frames {
                    slot.pcm.push(l);
                    slot.pcm.push(r);
                }
            } else {
                for &[l, r] in frames {
                    slot.pcm.push((f32::from(l) * vol).round() as i16);
                    slot.pcm.push((f32::from(r) * vol).round() as i16);
                }
            }

            slot.hdr.data = slot.pcm.as_mut_ptr().cast::<u8>();
            slot.hdr.buffer_length = (slot.pcm.len() * 2) as u32;
            slot.hdr.flags = 0;

            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            let prep = unsafe { waveOutPrepareHeader(self.handle, slot.hdr.as_mut(), hdr_size) };
            if prep == 0 {
                let wr = unsafe { waveOutWrite(self.handle, slot.hdr.as_mut(), hdr_size) };
                slot.in_flight = wr == 0;
            }
        }

        pub(super) fn reset(&mut self) {
            unsafe {
                waveOutReset(self.handle);
            }
            let hdr_size = std::mem::size_of::<WaveHdr>() as u32;
            for slot in &mut self.slots {
                if slot.in_flight {
                    unsafe {
                        waveOutUnprepareHeader(self.handle, slot.hdr.as_mut(), hdr_size);
                    }
                    slot.in_flight = false;
                }
            }
        }
    }

    impl Drop for WaveOut {
        fn drop(&mut self) {
            self.reset();
            unsafe {
                waveOutClose(self.handle);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_tiny_wav(path: &Path, sample_rate: u32, frames: usize) {
        let mut out = Vec::new();
        let data_bytes = (frames * 4) as u32;
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&2u16.to_le_bytes()); // stereo
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..frames {
            let s = ((i as f32 * 0.05).sin() * 12000.0) as i16;
            out.extend_from_slice(&s.to_le_bytes());
            out.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(path, out).expect("write test wav");
    }

    #[test]
    fn decodes_wav_peaks_volume_and_queue() {
        let dir = std::env::temp_dir().join("ilana_song_test");
        let _ = std::fs::create_dir_all(&dir);
        let p1 = dir.join("Midnight Drive.wav");
        let p2 = dir.join("Solar Pulse.wav");
        write_tiny_wav(&p1, 44_100, 2048);
        write_tiny_wav(&p2, 44_100, 2048);

        let track = DecodedTrack::load(&p1).expect("load wav");
        assert_eq!(track.name, "Midnight Drive");
        assert_eq!(track.sample_rate, 44_100);
        assert_eq!(track.total_frames(), 2048);
        assert_eq!(track.peaks.len(), WAVEFORM_BINS);
        assert!(track.peaks.iter().any(|&p| p > 0.2));

        let mut deck = SongDeck::new();
        deck.set_volume(0.65);
        assert!((deck.volume() - 0.65).abs() < 1e-4);

        let _ = deck.enqueue(p1.clone(), true);
        let _ = deck.enqueue(p2.clone(), false);
        assert_eq!(deck.state().queue, vec!["Solar Pulse".to_string()]);
        deck.remove_queued(0);
        assert!(deck.state().queue.is_empty());

        deck.eject();
        std::thread::sleep(Duration::from_millis(80));
        let _ = deck.poll();
        assert_eq!(deck.state().current, None);

        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn recognizes_extended_audio_formats() {
        assert!(is_supported_audio(Path::new("track.mp3")));
        assert!(is_supported_audio(Path::new("track.WAV")));
        assert!(is_supported_audio(Path::new("track.flac")));
        assert!(is_supported_audio(Path::new("track.ogg")));
        assert!(is_supported_audio(Path::new("track.m4a")));
        assert!(is_supported_audio(Path::new("track.aac")));
        assert!(!is_supported_audio(Path::new("video.mp4")));
    }

    #[test]
    fn auto_advance_pops_one_queued_track_at_a_time() {
        let dir = std::env::temp_dir().join(format!(
            "ilana_song_queue_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let p1 = dir.join("Track1.wav");
        let p2 = dir.join("Track2.wav");
        let p3 = dir.join("Track3.wav");
        write_tiny_wav(&p1, 44_100, 512);
        write_tiny_wav(&p2, 44_100, 44_100);
        write_tiny_wav(&p3, 44_100, 44_100);

        let mut deck = SongDeck::new();
        let _ = deck.enqueue(p1.clone(), true);
        let _ = deck.enqueue(p2.clone(), false);
        let _ = deck.enqueue(p3.clone(), false);
        assert_eq!(
            deck.state().queue,
            vec!["Track2".to_string(), "Track3".to_string()]
        );

        let start = Instant::now();
        while deck.state().current.as_deref() != Some("Track1")
            && start.elapsed() < Duration::from_secs(3)
        {
            let _ = deck.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(deck.state().current.as_deref(), Some("Track1"));
        assert_eq!(
            deck.state().queue,
            vec!["Track2".to_string(), "Track3".to_string()]
        );

        // Simulate Track1 reaching EOF and verify 10 consecutive 16ms-style ticks pop only Track2.
        deck.active
            .as_ref()
            .expect("Track1 active")
            .ctl
            .finished
            .store(true, Ordering::Release);
        for _ in 0..10 {
            let _ = deck.poll();
        }
        assert_eq!(deck.queue.len(), 1);
        assert_eq!(deck.state().queue, vec!["Track3".to_string()]);

        let wait_t2 = Instant::now();
        while deck.state().current.as_deref() != Some("Track2")
            && wait_t2.elapsed() < Duration::from_secs(3)
        {
            let _ = deck.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(deck.state().current.as_deref(), Some("Track2"));
        assert_eq!(deck.state().queue, vec!["Track3".to_string()]);

        deck.eject();
        std::thread::sleep(Duration::from_millis(80));
        let _ = deck.poll();
        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
        let _ = std::fs::remove_file(&p3);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn loads_companion_asd_and_hot_attaches_warp_grid() {
        let dir = std::env::temp_dir().join(format!(
            "ilana_song_asd_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        let wav = dir.join("WarpTrack.wav");
        let asd = dir.join("WarpTrack.wav.asd");
        let plain_wav = dir.join("PlainTrack.wav");
        write_tiny_wav(&wav, 44_100, 4_096);
        write_tiny_wav(&plain_wav, 44_100, 44_100);

        let mut payload = Vec::new();
        payload.extend_from_slice(b"\x00\x00\x00\x00SampleAnalysis\x00\x01\x00\x00\x00");
        for (sec, beat) in [(0.25_f64, 0.0_f64), (2.125, 4.0), (4.0, 8.0)] {
            payload.extend_from_slice(b"WarpMarker\0");
            payload.extend_from_slice(&4u32.to_le_bytes());
            payload.extend_from_slice(&sec.to_le_bytes());
            payload.extend_from_slice(&beat.to_le_bytes());
        }
        std::fs::write(&asd, &payload).expect("write binary asd");

        // Auto-discovers companion `.wav.asd` when loading the audio file directly.
        let track = DecodedTrack::load(&wav).expect("load wav with sibling asd");
        let loaded_asd = track.asd.expect("sibling .asd loaded");
        assert!((loaded_asd.bpm.expect("asd bpm") - 128.0).abs() < 0.05);
        assert_eq!(loaded_asd.warp_markers.len(), 3);

        // Hot-attaches an `.asd` warp grid onto a currently loaded song without interrupting it.
        let mut deck = SongDeck::new();
        let _ = deck.enqueue(plain_wav.clone(), true);
        let start = Instant::now();
        while deck.state().current.as_deref() != Some("PlainTrack")
            && start.elapsed() < Duration::from_secs(3)
        {
            let _ = deck.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(deck.state().current.as_deref(), Some("PlainTrack"));
        assert_eq!(deck.state().asd_bpm, None);

        let info = mosh_als::read_asd(&asd).expect("read asd");
        let outcome = deck.load_asd(None, info, false);
        assert!(matches!(outcome, AsdLoadOutcome::Attached(_)));
        let st = deck.state();
        assert!((st.asd_bpm.expect("attached bpm") - 128.0).abs() < 0.05);
        assert_eq!(st.asd_markers, 3);

        deck.eject();
        std::thread::sleep(Duration::from_millis(80));
        let _ = deck.poll();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn should_stream_file_streams_large_files_even_without_frame_count_header() {
        // Large MP3 without Xing/VBRI length header (`total_frames == 0`) must still stream.
        assert!(should_stream_file(STREAMING_THRESHOLD_BYTES + 1, 0, 44_100));
        assert!(should_stream_file(STREAMING_THRESHOLD_BYTES + 1, 0, 0));

        // Small file with unknown duration stays in memory.
        assert!(!should_stream_file(4 * 1024 * 1024, 0, 44_100));
        assert!(!should_stream_file(STREAMING_THRESHOLD_BYTES, 0, 44_100));

        // Short compressed file whose decoded duration exceeds 10 minutes streams.
        let frames_11_min = 44_100u64 * 660;
        assert!(should_stream_file(8 * 1024 * 1024, frames_11_min, 44_100));

        // Normal 4-minute track stays in memory.
        let frames_4_min = 44_100u64 * 240;
        assert!(!should_stream_file(10 * 1024 * 1024, frames_4_min, 44_100));
    }

    #[test]
    fn ts_to_frame_converts_container_timebase_accurately() {
        // 1/44100 timebase matches sample frames 1:1.
        assert_eq!(
            ts_to_frame(88_200, Some(TimeBase::new(1, 44_100)), 44_100),
            88_200
        );
        // Non-sample container timebase (e.g. 1/1000 ms ticks) converts to target sample_rate.
        assert_eq!(
            ts_to_frame(2_500, Some(TimeBase::new(1, 1_000)), 48_000),
            120_000
        );
        // Missing timebase falls back directly to sample timestamp.
        assert_eq!(ts_to_frame(12_345, None, 44_100), 12_345);
    }
}
