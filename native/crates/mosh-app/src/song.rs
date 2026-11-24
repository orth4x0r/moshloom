//! Built-in audio song player & Up-Next queue (`.mp3` / `.wav`).
//!
//! Decodes audio files via [`mosh_analysis::offline::read_audio`] on a background thread,
//! streams stereo PCM to the Windows default audio device via `winmm.dll` (`waveOut*`), and
//! pushes lockstep 256-frame [`mosh_core::AudioBlock`] chunks into `AppCore`'s [`crate::core::InputMux`]
//! so visuals react in exact sync with what the user hears.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use mosh_core::AudioBlock;

use crate::core::AudioSource;

/// Analysis block cadence (matches `mosh_analysis::offline::BLOCK_FRAMES`).
const ANALYSIS_BLOCK: usize = 256;
/// Audio output buffer size in stereo frames (~23 ms at 44.1 kHz).
const OUT_CHUNK: usize = 1024;
/// Maximum queued analysis blocks between playback thread and render thread.
const BLOCK_QUEUE: usize = 64;

/// Snapshot of the built-in song player & queue sent to the UI.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SongState {
    /// Currently loaded song display name (empty when no song is loaded).
    pub current: Option<String>,
    /// True while a song is actively playing.
    pub playing: bool,
    /// True while a song file is decoding on a background thread.
    pub loading: bool,
    /// Current playback position in seconds.
    pub position_s: f64,
    /// Total duration of the current song in seconds.
    pub duration_s: f64,
    /// BPM locked from a sibling Ableton `.asd` warp analysis file, if present.
    pub asd_bpm: Option<f32>,
    /// Number of Ableton `.asd` warp markers active for the current track.
    pub asd_markers: usize,
    /// Display names of upcoming songs in the Up-Next queue.
    pub queue: Vec<String>,
}

/// Decoded stereo audio track held in memory (`frames[i] = [L, R]`).
#[derive(Clone)]
pub struct DecodedTrack {
    pub name: String,
    pub path: PathBuf,
    pub sample_rate: u32,
    pub frames: Arc<Vec<[f32; 2]>>,
    /// Optional Ableton `.asd` warp grid found beside this audio file.
    pub asd: Option<mosh_als::AsdInfo>,
}

impl DecodedTrack {
    pub fn duration_s(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames.len() as f64 / f64::from(self.sample_rate)
        }
    }

    /// Decode an `.mp3` or `.wav` file into interleaved stereo `f32` frames, automatically
    /// loading a sibling Ableton `.asd` warp-analysis sidecar if one exists beside the file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref().to_path_buf();
        let name = display_name(&path);
        let (samples, sample_rate, channels) =
            mosh_analysis::offline::read_audio(&path).map_err(|e| e.to_string())?;
        let ch = usize::from(channels.max(1));
        let count = samples.len() / ch;
        let mut frames = Vec::with_capacity(count);
        for i in 0..count {
            let base = i * ch;
            let l = samples[base];
            let r = if ch >= 2 { samples[base + 1] } else { l };
            frames.push([l, r]);
        }
        let asd = mosh_als::find_companion_asd(&path)
            .and_then(|p| mosh_als::read_asd(&p).ok())
            .filter(|info| info.bpm.is_some() || !info.warp_markers.is_empty());
        Ok(DecodedTrack {
            name,
            path,
            sample_rate: sample_rate.max(8_000),
            frames: Arc::new(frames),
            asd,
        })
    }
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
}

impl PlaybackControl {
    fn new() -> Self {
        PlaybackControl {
            playing: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            frame_pos: AtomicUsize::new(0),
            seek_target: AtomicU64::new(u64::MAX),
        }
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
    fn start(track: DecodedTrack) -> Self {
        let ctl = Arc::new(PlaybackControl::new());
        let (tx, rx) = sync_channel::<AudioBlock>(BLOCK_QUEUE);
        let t_ctl = Arc::clone(&ctl);
        let t_frames = Arc::clone(&track.frames);
        let sample_rate = track.sample_rate;
        let t_asd = track.asd.clone();
        let thread = std::thread::Builder::new()
            .name("mosh-song-audio".into())
            .spawn(move || playback_loop(t_frames, sample_rate, t_asd, t_ctl, tx))
            .ok();
        ActivePlayback {
            track,
            ctl,
            rx,
            thread,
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

    fn seek_s(&self, seconds: f64) {
        let max_frame = self.track.frames.len().saturating_sub(1);
        let target = ((seconds.max(0.0) * f64::from(self.track.sample_rate)) as usize).min(max_frame);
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

/// Manages the currently playing song, background decoding, and the Up-Next song queue.
pub struct SongDeck {
    active: Option<ActivePlayback>,
    queue: VecDeque<PathBuf>,
    loading: usize,
    /// Monotonic generation incremented on eject / explicit play_now so stale decodes are ignored.
    decode_gen: u64,
    load_tx: SyncSender<LoadResult>,
    load_rx: Receiver<LoadResult>,
    /// Incremented whenever the active song changes so `AppCore` can fire `SONG_START`.
    song_changes: u64,
    /// Shared analysis receiver drained by [`SongAudioSource`].
    shared_blocks: Arc<Mutex<VecDeque<AudioBlock>>>,
    /// True while a song is actively loaded (even if paused, unless ejected).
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
            loading: 0,
            decode_gen: 0,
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

    /// Add `path` to the deck: plays immediately if nothing is loaded (or `force_play_now` is true),
    /// otherwise appends to the Up-Next queue.
    pub fn enqueue(&mut self, path: PathBuf, force_play_now: bool) -> String {
        let name = display_name(&path);
        if force_play_now || (self.active.is_none() && self.loading == 0) {
            self.start_decode(path, true);
            format!("loading song: {name}")
        } else {
            self.queue.push_back(path);
            format!("added to Up Next queue (#{}): {name}", self.queue.len())
        }
    }

    /// Jump immediately to queued song `index` (removing it from Up Next).
    pub fn play_queued(&mut self, index: usize) -> Option<String> {
        let path = self.queue.remove(index)?;
        let name = display_name(&path);
        self.start_decode(path, true);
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
            self.start_decode(path, true);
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
            self.start_decode(path, true);
        }
    }

    pub fn seek_s(&mut self, seconds: f64) {
        if let Some(active) = self.active.as_ref() {
            active.seek_s(seconds);
        }
    }

    /// Eject the current song and return audio input to Ableton Live / System Loopback.
    /// Also invalidates any in-flight background decode so it cannot resurrect after Eject.
    pub fn eject(&mut self) {
        self.decode_gen = self.decode_gen.wrapping_add(1);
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
            self.loading = self.loading.saturating_sub(1);
            match res {
                LoadResult::Ready { seq, track, play_now } => {
                    if seq != self.decode_gen {
                        continue;
                    }
                    if play_now || self.active.is_none() {
                        let asd_note = track
                            .asd
                            .as_ref()
                            .and_then(|a| a.bpm)
                            .map(|b| format!(", ASD {b:.1} BPM"))
                            .unwrap_or_default();
                        let msg = format!(
                            "playing song: {} ({:.0}s, {} Hz{asd_note})",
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
                    notes.push(format!("could not load song {name}: {error}"));
                }
            }
        }

        // Forward audio blocks from active playback thread into the shared AudioSource queue.
        if let Some(active) = self.active.as_mut() {
            if let Ok(mut out) = self.shared_blocks.lock() {
                while let Ok(block) = active.rx.try_recv() {
                    if out.len() >= BLOCK_QUEUE {
                        out.pop_front();
                    }
                    out.push_back(block);
                }
            }
            if active.is_finished() {
                if let Some(next_path) = self.queue.pop_front() {
                    let next_name = display_name(&next_path);
                    self.start_decode(next_path, true);
                    notes.push(format!("advancing queue -> {next_name}"));
                } else {
                    // Loop smoothly when no further songs are queued.
                    active.seek_s(0.0);
                    active.set_playing(true);
                }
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
                loading: self.loading > 0,
                position_s: active.position_s(),
                duration_s: active.track.duration_s(),
                asd_bpm: active.track.asd.as_ref().and_then(|a| a.bpm),
                asd_markers: active.track.asd.as_ref().map_or(0, |a| a.warp_markers.len()),
                queue,
            },
            None => SongState {
                current: None,
                playing: false,
                loading: self.loading > 0,
                position_s: 0.0,
                duration_s: 0.0,
                asd_bpm: None,
                asd_markers: 0,
                queue,
            },
        }
    }

    fn activate(&mut self, track: DecodedTrack) {
        self.active = None;
        if let Ok(mut q) = self.shared_blocks.lock() {
            q.clear();
        }
        self.active = Some(ActivePlayback::start(track));
        self.loaded_flag.store(true, Ordering::Release);
        self.song_changes = self.song_changes.wrapping_add(1);
    }

    fn start_decode(&mut self, path: PathBuf, play_now: bool) {
        self.decode_gen = self.decode_gen.wrapping_add(1);
        let seq = self.decode_gen;
        self.loading += 1;
        let tx = self.load_tx.clone();
        let name = display_name(&path);
        let _ = std::thread::Builder::new()
            .name("mosh-song-decode".into())
            .spawn(move || {
                let res = match DecodedTrack::load(&path) {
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

/// Playback worker: streams stereo 16-bit PCM to Windows `waveOut` (when available) while pacing
/// 256-frame `AudioBlock` chunks to the analyzer in exact real time.
fn playback_loop(
    frames: Arc<Vec<[f32; 2]>>,
    sample_rate: u32,
    asd: Option<mosh_als::AsdInfo>,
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
                // Flush queued speaker audio immediately so Pause is instant instead of trailing.
                #[cfg(windows)]
                if let Some(w) = wave.as_mut() {
                    w.reset();
                }
                if let Some(info) = asd.as_ref() {
                    let time_s = cursor as f64 / f64::from(sample_rate);
                    if let Some(transport) = info.transport_at(time_s, cursor as u64, false) {
                        let _ = tx.try_send(AudioBlock {
                            sample_rate,
                            channels: 2,
                            samples: vec![0.0; ANALYSIS_BLOCK * 2],
                            transport: Some(transport),
                        });
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(12));
            next_wall = Instant::now();
            continue;
        }
        was_playing = true;

        if cursor >= total {
            ctl.finished.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_millis(12));
            next_wall = Instant::now();
            continue;
        }

        let end = (cursor + OUT_CHUNK).min(total);
        let slice = &frames[cursor..end];

        // 1. Write stereo 16-bit PCM to speakers via Windows waveOut.
        #[cfg(windows)]
        if let Some(w) = wave.as_mut() {
            w.write_f32_stereo(slice);
        }

        // 2. Push matching 256-frame interleaved stereo AudioBlocks into the analyzer,
        // attaching exact Ableton `.asd` warp-grid transport when available.
        let mut block_offset = 0usize;
        for block_slice in slice.chunks(ANALYSIS_BLOCK) {
            let mut samples = Vec::with_capacity(block_slice.len() * 2);
            for &[l, r] in block_slice {
                samples.push(l);
                samples.push(r);
            }
            let frame_idx = cursor + block_offset;
            let time_s = frame_idx as f64 / f64::from(sample_rate);
            let transport = asd
                .as_ref()
                .and_then(|info| info.transport_at(time_s, frame_idx as u64, true));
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

        cursor = end;
        ctl.frame_pos.store(cursor, Ordering::Relaxed);

        // Pace output smoothly in real time (waveOut's 4-slot ring provides additional backpressure).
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

        pub(super) fn write_f32_stereo(&mut self, frames: &[[f32; 2]]) {
            let idx = self.next_slot;
            self.next_slot = (self.next_slot + 1) % self.slots.len();
            let slot = &mut self.slots[idx];

            if slot.in_flight {
                // Wait briefly until the audio driver finishes consuming this ring buffer slot.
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
            for &[l, r] in frames {
                slot.pcm.push((l.clamp(-1.0, 1.0) * 32767.0).round() as i16);
                slot.pcm.push((r.clamp(-1.0, 1.0) * 32767.0).round() as i16);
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
    fn decodes_wav_and_manages_queue() {
        let dir = std::env::temp_dir().join("ilana_song_test");
        let _ = std::fs::create_dir_all(&dir);
        let p1 = dir.join("Midnight Drive.wav");
        let p2 = dir.join("Solar Pulse.wav");
        write_tiny_wav(&p1, 44_100, 2048);
        write_tiny_wav(&p2, 44_100, 2048);

        let track = DecodedTrack::load(&p1).expect("load wav");
        assert_eq!(track.name, "Midnight Drive");
        assert_eq!(track.sample_rate, 44_100);
        assert_eq!(track.frames.len(), 2048);

        let mut deck = SongDeck::new();
        let _ = deck.enqueue(p1.clone(), true);
        let _ = deck.enqueue(p2.clone(), false);
        assert_eq!(deck.state().queue, vec!["Solar Pulse".to_string()]);
        deck.remove_queued(0);
        assert!(deck.state().queue.is_empty());

        // Ejecting while a decode is in flight increments decode_gen so stale decodes are ignored.
        deck.eject();
        std::thread::sleep(Duration::from_millis(80));
        let _ = deck.poll();
        assert_eq!(deck.state().current, None);

        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }
}
