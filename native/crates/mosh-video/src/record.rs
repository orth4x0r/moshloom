//! Hardware-accelerated H.264 + AAC `.mp4` recording via Windows Media Foundation `IMFSinkWriter`.
//!
//! Runs encoding on a dedicated background worker thread fed by a bounded channel of video/audio
//! packets so recording never blocks the 60 fps stage render thread (video frames are dropped
//! cleanly if the encoder momentarily lags rather than stalling the live show).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::Instant;

use crate::VideoError;

/// Maximum buffered packets waiting for the background H.264/AAC encoder.
const QUEUE_CAPACITY: usize = 64;

/// Wall-clock jitter tolerance (40 ms in 100 ns units) within which consecutive audio chunks keep
/// contiguous timestamps (`last_audio_end_100ns`) instead of introducing AAC gaps.
const AUDIO_JITTER_TOLERANCE_100NS: i64 = 400_000;

/// Configuration for [`VideoRecorder::start_with_config`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Optional explicit H.264 average bitrate in bits/sec (`None` auto-scales by pixel count).
    pub bitrate_bps: Option<u32>,
    /// When `Some(rate)`, adds a stereo AAC audio stream (48_000 or 44_100 Hz) to the MP4.
    pub audio_sample_rate: Option<u32>,
}

impl RecordConfig {
    pub fn video_only(width: u32, height: u32, fps: u32) -> Self {
        Self {
            width,
            height,
            fps,
            bitrate_bps: None,
            audio_sample_rate: None,
        }
    }

    pub fn with_audio(width: u32, height: u32, fps: u32, sample_rate: u32) -> Self {
        // Windows Media Foundation AAC encoder supports 44_100 and 48_000 Hz reliably.
        let aac_rate = if sample_rate == 44_100 { 44_100 } else { 48_000 };
        Self {
            width,
            height,
            fps,
            bitrate_bps: None,
            audio_sample_rate: Some(aac_rate),
        }
    }
}

/// Live recording statistics shared lock-free with the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordStats {
    pub frames_written: u64,
    pub frames_dropped: u64,
    pub audio_samples_written: u64,
    pub width: u32,
    pub height: u32,
}

enum RecordPacket {
    Video { rgba: Vec<u8>, pts_100ns: i64 },
    Audio { pcm_i16: Vec<i16>, pts_100ns: i64, duration_100ns: i64 },
}

/// Non-blocking H.264 (+ optional AAC) `.mp4` recorder backed by a Media Foundation worker thread.
pub struct VideoRecorder {
    path: PathBuf,
    width: u32,
    height: u32,
    fps: u32,
    audio_sample_rate: Option<u32>,
    started: Instant,
    last_pts_100ns: i64,
    has_pushed_video: bool,
    last_audio_end_100ns: Option<i64>,
    tx: Option<SyncSender<RecordPacket>>,
    thread: Option<JoinHandle<Result<(), VideoError>>>,
    written: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    audio_written: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
}

impl VideoRecorder {
    /// Start recording `width` x `height` RGBA frames at `fps` to a video-only H.264 `.mp4`.
    pub fn start(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Self, VideoError> {
        Self::start_with_config(path, RecordConfig::video_only(width, height, fps))
    }

    /// Start recording with explicit video resolution, bitrate, and optional AAC audio stream.
    pub fn start_with_config(
        path: impl AsRef<Path>,
        config: RecordConfig,
    ) -> Result<Self, VideoError> {
        let width = (config.width & !1).max(16);
        let height = (config.height & !1).max(16);
        let fps = config.fps.clamp(1, 120);
        let audio_sample_rate = config
            .audio_sample_rate
            .map(|sr| if sr == 44_100 { 44_100 } else { 48_000 });
        let bitrate_bps = config.bitrate_bps;

        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| VideoError::Backend(format!("create output dir: {e}")))?;
        }

        let (tx, rx) = sync_channel::<RecordPacket>(QUEUE_CAPACITY);
        let (init_tx, init_rx) = sync_channel::<Result<(), VideoError>>(1);
        let written = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let audio_written = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));

        let w_written = Arc::clone(&written);
        let w_audio_written = Arc::clone(&audio_written);
        let w_failed = Arc::clone(&failed);
        let w_path = path.clone();

        let thread = std::thread::Builder::new()
            .name("mosh-video-rec".into())
            .spawn(move || {
                #[cfg(windows)]
                {
                    let mut sink = match win_sink::WinSink::open(
                        &w_path,
                        width,
                        height,
                        fps,
                        bitrate_bps,
                        audio_sample_rate,
                    ) {
                        Ok(sink) => {
                            let _ = init_tx.send(Ok(()));
                            sink
                        }
                        Err(err) => {
                            w_failed.store(true, Ordering::Relaxed);
                            let _ = init_tx.send(Err(err.clone()));
                            return Err(err);
                        }
                    };
                    let mut frame_index: u64 = 0;
                    let mut audio_frames: u64 = 0;
                    while let Ok(packet) = rx.recv() {
                        match packet {
                            RecordPacket::Video { rgba, pts_100ns } => {
                                if let Err(err) = sink.write_rgba(&rgba, pts_100ns) {
                                    w_failed.store(true, Ordering::Relaxed);
                                    let _ = sink.finalize();
                                    return Err(err);
                                }
                                frame_index += 1;
                                w_written.store(frame_index, Ordering::Relaxed);
                            }
                            RecordPacket::Audio {
                                pcm_i16,
                                pts_100ns,
                                duration_100ns,
                            } => {
                                let frames = (pcm_i16.len() / 2) as u64;
                                if let Err(err) =
                                    sink.write_pcm(&pcm_i16, pts_100ns, duration_100ns)
                                {
                                    w_failed.store(true, Ordering::Relaxed);
                                    let _ = sink.finalize();
                                    return Err(err);
                                }
                                audio_frames = audio_frames.saturating_add(frames);
                                w_audio_written.store(audio_frames, Ordering::Relaxed);
                            }
                        }
                    }
                    sink.finalize()
                }
                #[cfg(not(windows))]
                {
                    let _ = (
                        rx,
                        w_written,
                        w_audio_written,
                        w_path,
                        width,
                        height,
                        fps,
                        bitrate_bps,
                        audio_sample_rate,
                    );
                    let err = VideoError::Unsupported(
                        "MP4 recording requires Windows Media Foundation".into(),
                    );
                    w_failed.store(true, Ordering::Relaxed);
                    let _ = init_tx.send(Err(err.clone()));
                    Err(err)
                }
            })
            .map_err(|e| VideoError::Backend(format!("spawn recorder thread: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(VideoRecorder {
                path,
                width,
                height,
                fps,
                audio_sample_rate,
                started: Instant::now(),
                last_pts_100ns: 0,
                has_pushed_video: false,
                last_audio_end_100ns: None,
                tx: Some(tx),
                thread: Some(thread),
                written,
                dropped,
                audio_written,
                failed,
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(VideoError::Backend(
                    "recorder thread exited during init".into(),
                ))
            }
        }
    }

    /// Submit one tightly packed RGBA8 frame (`src_w` x `src_h`). Never blocks the caller.
    pub fn push_rgba(&mut self, src_w: u32, src_h: u32, rgba: &[u8]) {
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        if self.failed.load(Ordering::Relaxed) {
            return;
        }
        let expected = (src_w as usize) * (src_h as usize) * 4;
        if rgba.len() < expected || src_w < self.width || src_h < self.height {
            return;
        }
        let frame = if src_w == self.width && src_h == self.height {
            rgba[..expected].to_vec()
        } else {
            let mut out = Vec::with_capacity((self.width * self.height * 4) as usize);
            let dst_stride = (self.width * 4) as usize;
            let src_stride = (src_w * 4) as usize;
            for y in 0..self.height as usize {
                let row = y * src_stride;
                out.extend_from_slice(&rgba[row..row + dst_stride]);
            }
            out
        };
        let elapsed_100ns =
            (self.started.elapsed().as_nanos() / 100).min(i64::MAX as u128) as i64;
        let pts_100ns = if !self.has_pushed_video {
            self.has_pushed_video = true;
            0
        } else {
            elapsed_100ns.max(self.last_pts_100ns.saturating_add(1))
        };
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) = tx.try_send(
            RecordPacket::Video {
                rgba: frame,
                pts_100ns,
            },
        ) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            self.last_pts_100ns = pts_100ns;
        }
    }

    /// Submit interleaved `f32` audio samples (`sample_rate` Hz, `channels` ch) for the AAC track.
    /// Automatically converts mono/multichannel to stereo 16-bit PCM and resamples linearly to the
    /// configured AAC sample rate when needed. No-op when recording was opened video-only.
    pub fn push_audio(&mut self, sample_rate: u32, channels: u16, samples: &[f32]) {
        let Some(target_rate) = self.audio_sample_rate else {
            return;
        };
        let Some(tx) = self.tx.as_ref() else {
            return;
        };
        if self.failed.load(Ordering::Relaxed)
            || sample_rate == 0
            || channels == 0
            || samples.is_empty()
        {
            return;
        }
        let pcm_i16 = convert_to_stereo_i16(samples, sample_rate, channels, target_rate);
        let out_frames = (pcm_i16.len() / 2) as u64;
        if out_frames == 0 {
            return;
        }
        let duration_100ns = ((out_frames as u128 * 10_000_000) / u128::from(target_rate))
            .max(1)
            .min(i64::MAX as u128) as i64;
        let elapsed_100ns =
            (self.started.elapsed().as_nanos() / 100).min(i64::MAX as u128) as i64;
        let (pts_100ns, next_end_100ns) =
            next_audio_pts(elapsed_100ns, duration_100ns, self.last_audio_end_100ns);
        if tx
            .try_send(RecordPacket::Audio {
                pcm_i16,
                pts_100ns,
                duration_100ns,
            })
            .is_ok()
        {
            self.last_audio_end_100ns = Some(next_end_100ns);
        }
    }

    /// True if this recording includes an AAC audio stream.
    pub fn has_audio(&self) -> bool {
        self.audio_sample_rate.is_some()
    }

    /// True if the background Media Foundation encoder encountered an error and stopped writing.
    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    pub fn elapsed_s(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }

    pub fn stats(&self) -> RecordStats {
        RecordStats {
            frames_written: self.written.load(Ordering::Relaxed),
            frames_dropped: self.dropped.load(Ordering::Relaxed),
            audio_samples_written: self.audio_written.load(Ordering::Relaxed),
            width: self.width,
            height: self.height,
        }
    }

    /// Close the input channel, wait for the encoder to finish flushing, and finalize the MP4.
    pub fn finish(mut self) -> Result<RecordStats, VideoError> {
        self.tx.take();
        let result = match self.thread.take() {
            Some(handle) => handle
                .join()
                .map_err(|_| VideoError::Backend("recorder thread panicked".into()))?,
            None => Ok(()),
        };
        result.map(|()| self.stats())
    }
}

/// Computes `(pts_100ns, next_end_100ns)` anchored to wall-clock `elapsed_100ns` while staying
/// strictly monotonic and keeping normal jitter inside `AUDIO_JITTER_TOLERANCE_100NS` contiguous.
fn next_audio_pts(
    elapsed_100ns: i64,
    duration_100ns: i64,
    last_end_100ns: Option<i64>,
) -> (i64, i64) {
    let elapsed = elapsed_100ns.max(0);
    let pts_100ns = match last_end_100ns {
        None => elapsed,
        Some(prev_end) => {
            if elapsed > prev_end.saturating_add(AUDIO_JITTER_TOLERANCE_100NS) {
                elapsed
            } else {
                prev_end
            }
        }
    };
    let next_end_100ns = pts_100ns.saturating_add(duration_100ns.max(1));
    (pts_100ns, next_end_100ns)
}

impl Drop for VideoRecorder {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

/// Convert interleaved `f32` samples at `src_rate`/`channels` into stereo `i16` PCM at `dst_rate`.
pub(crate) fn convert_to_stereo_i16(
    samples: &[f32],
    src_rate: u32,
    channels: u16,
    dst_rate: u32,
) -> Vec<i16> {
    let ch = usize::from(channels.max(1));
    let src_frames = samples.len() / ch;
    if src_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let to_i16 = |s: f32| -> i16 { (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16 };
    if src_rate == dst_rate {
        let mut out = Vec::with_capacity(src_frames * 2);
        for i in 0..src_frames {
            let base = i * ch;
            let l = samples[base];
            let r = if ch >= 2 { samples[base + 1] } else { l };
            out.push(to_i16(l));
            out.push(to_i16(r));
        }
        return out;
    }
    let dst_frames =
        ((src_frames as u64 * u64::from(dst_rate)) / u64::from(src_rate)).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);
    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        let b0 = idx0 * ch;
        let b1 = idx1 * ch;
        let l0 = samples[b0];
        let r0 = if ch >= 2 { samples[b0 + 1] } else { l0 };
        let l1 = samples[b1];
        let r1 = if ch >= 2 { samples[b1 + 1] } else { l1 };
        out.push(to_i16(l0 + (l1 - l0) * frac));
        out.push(to_i16(r0 + (r1 - r0) * frac));
    }
    out
}

#[cfg(windows)]
mod win_sink {
    use std::path::Path;
    use std::sync::OnceLock;

    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFSinkWriter, MF_MT_AUDIO_AVG_BYTES_PER_SECOND,
        MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS,
        MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING, MF_VERSION,
        MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFMediaType_Audio,
        MFMediaType_Video, MFSTARTUP_FULL, MFStartup, MFVideoFormat_H264, MFVideoFormat_RGB32,
        MFVideoInterlace_Progressive,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::HSTRING;

    use crate::VideoError;

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        (u64::from(hi) << 32) | u64::from(lo)
    }

    fn ensure_mf() -> Result<(), VideoError> {
        static INIT: OnceLock<Result<(), String>> = OnceLock::new();
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        INIT.get_or_init(|| {
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
                .map_err(|e| format!("MFStartup: {e}"))
        })
        .clone()
        .map_err(VideoError::Backend)
    }

    pub(super) struct WinSink {
        writer: IMFSinkWriter,
        video_stream: u32,
        audio_stream: Option<u32>,
        width: u32,
        height: u32,
        frame_duration_100ns: i64,
        bgra_scratch: Vec<u8>,
    }

    impl WinSink {
        pub(super) fn open(
            path: &Path,
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: Option<u32>,
            audio_sample_rate: Option<u32>,
        ) -> Result<Self, VideoError> {
            ensure_mf()?;
            let url = HSTRING::from(path.as_os_str());
            let mut raw_attrs: Option<IMFAttributes> = None;
            unsafe { MFCreateAttributes(&mut raw_attrs, 3) }
                .map_err(|e| VideoError::Backend(format!("MFCreateAttributes: {e}")))?;
            let attrs = raw_attrs
                .ok_or_else(|| VideoError::Backend("MFCreateAttributes returned null".into()))?;
            let _ = unsafe { attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1) };
            let _ = unsafe { attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1) };

            let writer = unsafe { MFCreateSinkWriterFromURL(&url, None, &attrs) }
                .map_err(|e| VideoError::Backend(format!("MFCreateSinkWriterFromURL: {e}")))?;

            // Output video stream: H.264 MP4.
            let out_type = unsafe { MFCreateMediaType() }
                .map_err(|e| VideoError::Backend(format!("MFCreateMediaType(out): {e}")))?;
            let bitrate = bitrate_bps
                .unwrap_or_else(|| {
                    ((u64::from(width) * u64::from(height) * u64::from(fps)) / 6)
                        .clamp(4_000_000, 28_000_000) as u32
                })
                .clamp(2_000_000, 50_000_000);
            unsafe {
                out_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .and_then(|()| out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264))
                    .and_then(|()| out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate))
                    .and_then(|()| {
                        out_type.SetUINT32(
                            &MF_MT_INTERLACE_MODE,
                            MFVideoInterlace_Progressive.0 as u32,
                        )
                    })
                    .and_then(|()| out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height)))
                    .and_then(|()| out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1)))
                    .and_then(|()| out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1)))
            }
            .map_err(|e| VideoError::Backend(format!("configure H.264 output type: {e}")))?;

            let video_stream = unsafe { writer.AddStream(&out_type) }
                .map_err(|e| VideoError::Backend(format!("AddStream(H.264): {e}")))?;

            // Input video stream: RGB32 (BGRA in memory, bottom-up on Windows Media Foundation).
            let in_type = unsafe { MFCreateMediaType() }
                .map_err(|e| VideoError::Backend(format!("MFCreateMediaType(in): {e}")))?;
            unsafe {
                in_type
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .and_then(|()| in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32))
                    .and_then(|()| {
                        in_type.SetUINT32(
                            &MF_MT_INTERLACE_MODE,
                            MFVideoInterlace_Progressive.0 as u32,
                        )
                    })
                    .and_then(|()| in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height)))
                    .and_then(|()| in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1)))
                    .and_then(|()| in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1)))
            }
            .map_err(|e| VideoError::Backend(format!("configure RGB32 input type: {e}")))?;

            unsafe { writer.SetInputMediaType(video_stream, &in_type, None) }
                .map_err(|e| VideoError::Backend(format!("SetInputMediaType(RGB32): {e}")))?;

            // Optional AAC audio stream (stereo, 192 kbps AAC from 16-bit PCM input).
            let audio_stream = if let Some(sr) = audio_sample_rate {
                let aac_out = unsafe { MFCreateMediaType() }
                    .map_err(|e| VideoError::Backend(format!("MFCreateMediaType(aac): {e}")))?;
                unsafe {
                    aac_out
                        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                        .and_then(|()| aac_out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC))
                        .and_then(|()| aac_out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16))
                        .and_then(|()| aac_out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sr))
                        .and_then(|()| aac_out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2))
                        .and_then(|()| aac_out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 24_000))
                }
                .map_err(|e| VideoError::Backend(format!("configure AAC output type: {e}")))?;
                let idx = unsafe { writer.AddStream(&aac_out) }
                    .map_err(|e| VideoError::Backend(format!("AddStream(AAC): {e}")))?;

                let pcm_in = unsafe { MFCreateMediaType() }
                    .map_err(|e| VideoError::Backend(format!("MFCreateMediaType(pcm): {e}")))?;
                let block_align = 4u32; // 2 ch * 2 bytes
                let avg_bytes = sr.saturating_mul(block_align);
                unsafe {
                    pcm_in
                        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
                        .and_then(|()| pcm_in.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM))
                        .and_then(|()| pcm_in.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16))
                        .and_then(|()| pcm_in.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, sr))
                        .and_then(|()| pcm_in.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2))
                        .and_then(|()| pcm_in.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align))
                        .and_then(|()| {
                            pcm_in.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, avg_bytes)
                        })
                }
                .map_err(|e| VideoError::Backend(format!("configure PCM input type: {e}")))?;
                unsafe { writer.SetInputMediaType(idx, &pcm_in, None) }
                    .map_err(|e| VideoError::Backend(format!("SetInputMediaType(PCM): {e}")))?;
                Some(idx)
            } else {
                None
            };

            unsafe { writer.BeginWriting() }
                .map_err(|e| VideoError::Backend(format!("BeginWriting: {e}")))?;

            let frame_duration_100ns = 10_000_000i64 / i64::from(fps);
            Ok(WinSink {
                writer,
                video_stream,
                audio_stream,
                width,
                height,
                frame_duration_100ns,
                bgra_scratch: vec![0u8; (width * height * 4) as usize],
            })
        }

        pub(super) fn write_rgba(&mut self, rgba: &[u8], pts_100ns: i64) -> Result<(), VideoError> {
            let w = self.width as usize;
            let h = self.height as usize;
            let stride = w * 4;
            let total = stride * h;
            if rgba.len() < total {
                return Ok(());
            }
            for y in 0..h {
                let src_row = &rgba[y * stride..(y + 1) * stride];
                let dst_y = h - 1 - y;
                let dst_row = &mut self.bgra_scratch[dst_y * stride..(dst_y + 1) * stride];
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    dst_px[0] = src_px[2];
                    dst_px[1] = src_px[1];
                    dst_px[2] = src_px[0];
                    dst_px[3] = 255;
                }
            }

            let buffer = unsafe { MFCreateMemoryBuffer(total as u32) }
                .map_err(|e| VideoError::Backend(format!("MFCreateMemoryBuffer: {e}")))?;
            unsafe {
                let mut ptr = std::ptr::null_mut();
                buffer
                    .Lock(&mut ptr, None, None)
                    .map_err(|e| VideoError::Backend(format!("buffer Lock: {e}")))?;
                std::ptr::copy_nonoverlapping(self.bgra_scratch.as_ptr(), ptr, total);
                let _ = buffer.Unlock();
                buffer
                    .SetCurrentLength(total as u32)
                    .map_err(|e| VideoError::Backend(format!("SetCurrentLength: {e}")))?;
            }

            let sample = unsafe { MFCreateSample() }
                .map_err(|e| VideoError::Backend(format!("MFCreateSample: {e}")))?;
            unsafe {
                sample
                    .AddBuffer(&buffer)
                    .and_then(|()| sample.SetSampleTime(pts_100ns))
                    .and_then(|()| sample.SetSampleDuration(self.frame_duration_100ns))
            }
            .map_err(|e| VideoError::Backend(format!("configure video sample: {e}")))?;

            unsafe { self.writer.WriteSample(self.video_stream, &sample) }
                .map_err(|e| VideoError::Backend(format!("WriteSample(video): {e}")))
        }

        pub(super) fn write_pcm(
            &mut self,
            pcm_i16: &[i16],
            pts_100ns: i64,
            duration_100ns: i64,
        ) -> Result<(), VideoError> {
            let Some(audio_stream) = self.audio_stream else {
                return Ok(());
            };
            let byte_len = std::mem::size_of_val(pcm_i16);
            if byte_len == 0 {
                return Ok(());
            }
            let buffer = unsafe { MFCreateMemoryBuffer(byte_len as u32) }
                .map_err(|e| VideoError::Backend(format!("MFCreateMemoryBuffer(audio): {e}")))?;
            unsafe {
                let mut ptr = std::ptr::null_mut();
                buffer
                    .Lock(&mut ptr, None, None)
                    .map_err(|e| VideoError::Backend(format!("audio buffer Lock: {e}")))?;
                std::ptr::copy_nonoverlapping(pcm_i16.as_ptr() as *const u8, ptr, byte_len);
                let _ = buffer.Unlock();
                buffer
                    .SetCurrentLength(byte_len as u32)
                    .map_err(|e| VideoError::Backend(format!("audio SetCurrentLength: {e}")))?;
            }

            let sample = unsafe { MFCreateSample() }
                .map_err(|e| VideoError::Backend(format!("MFCreateSample(audio): {e}")))?;
            unsafe {
                sample
                    .AddBuffer(&buffer)
                    .and_then(|()| sample.SetSampleTime(pts_100ns))
                    .and_then(|()| sample.SetSampleDuration(duration_100ns))
            }
            .map_err(|e| VideoError::Backend(format!("configure audio sample: {e}")))?;

            unsafe { self.writer.WriteSample(audio_stream, &sample) }
                .map_err(|e| VideoError::Backend(format!("WriteSample(audio): {e}")))
        }

        pub(super) fn finalize(&mut self) -> Result<(), VideoError> {
            unsafe { self.writer.Finalize() }
                .map_err(|e| VideoError::Backend(format!("Finalize: {e}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_mono_and_resamples_to_stereo_i16() {
        let mono = vec![0.5f32; 441];
        let stereo = convert_to_stereo_i16(&mono, 44_100, 1, 48_000);
        assert_eq!(stereo.len(), 480 * 2);
        assert!((i32::from(stereo[0]) - 16_384).abs() <= 2);
        assert_eq!(stereo[0], stereo[1]);
    }

    #[test]
    #[cfg(windows)]
    fn records_a_short_mp4_via_media_foundation() {
        let dir = std::env::temp_dir().join("ilana_video_rec_test");
        let path = dir.join("smoke.mp4");
        let _ = std::fs::remove_file(&path);
        let mut rec = VideoRecorder::start(&path, 160, 90, 30).expect("open H.264 recorder");
        let mut frame = vec![0u8; 160 * 90 * 4];
        for i in 0..8u8 {
            for px in frame.as_chunks_mut::<4>().0 {
                px[0] = i.wrapping_mul(30);
                px[1] = 180;
                px[2] = 220u8.saturating_sub(i.wrapping_mul(20));
                px[3] = 255;
            }
            rec.push_rgba(160, 90, &frame);
        }
        let stats = rec.finish().expect("finalize MP4");
        assert!(stats.frames_written >= 1, "wrote {} frames", stats.frames_written);
        let meta = std::fs::metadata(&path).expect("output mp4 exists");
        assert!(meta.len() > 256, "mp4 too small: {} bytes", meta.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    #[cfg(windows)]
    fn records_mp4_with_h264_and_aac_audio() {
        let dir = std::env::temp_dir().join("ilana_video_rec_test");
        let path = dir.join("smoke_av.mp4");
        let _ = std::fs::remove_file(&path);
        let cfg = RecordConfig::with_audio(160, 90, 30, 48_000);
        let mut rec = VideoRecorder::start_with_config(&path, cfg).expect("open H.264+AAC recorder");
        assert!(rec.has_audio());
        let frame = vec![128u8; 160 * 90 * 4];
        let mut tone = vec![0.0f32; 1600 * 2];
        for i in 0..1600 {
            let v = ((i as f32 * 440.0 * std::f32::consts::TAU) / 48_000.0).sin() * 0.25;
            tone[i * 2] = v;
            tone[i * 2 + 1] = v;
        }
        for _ in 0..6 {
            rec.push_rgba(160, 90, &frame);
            rec.push_audio(48_000, 2, &tone);
        }
        let stats = rec.finish().expect("finalize AV MP4");
        assert!(stats.frames_written >= 1);
        assert!(stats.audio_samples_written >= 1600);
        let meta = std::fs::metadata(&path).expect("output av mp4 exists");
        assert!(meta.len() > 512, "av mp4 too small: {} bytes", meta.len());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn audio_pts_aligns_to_wall_clock_and_clamps_monotonically() {
        let dur = 100_000i64; // 10 ms

        // First audio chunk starts at wall-clock elapsed time even after a slow start.
        let (p0, end0) = super::next_audio_pts(2_500_000, dur, None);
        assert_eq!(p0, 2_500_000);
        assert_eq!(end0, 2_600_000);

        // Within 40 ms jitter window, chunks remain strictly contiguous.
        let (p1, end1) = super::next_audio_pts(2_750_000, dur, Some(end0));
        assert_eq!(p1, end0);
        assert_eq!(end1, 2_700_000);

        // Early callback never moves PTS backwards.
        let (p2, end2) = super::next_audio_pts(2_650_000, dur, Some(end1));
        assert_eq!(p2, end1);
        assert_eq!(end2, 2_800_000);

        // Real stream gap (> 40 ms ahead of last_end) resyncs to wall clock.
        let (p3, end3) = super::next_audio_pts(5_000_000, dur, Some(end2));
        assert_eq!(p3, 5_000_000);
        assert_eq!(end3, 5_100_000);
    }
}
