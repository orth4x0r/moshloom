//! Hardware-accelerated H.264 `.mp4` recording via Windows Media Foundation `IMFSinkWriter`.
//!
//! Runs encoding on a dedicated background worker thread fed by a bounded channel of RGBA frames
//! so recording never blocks the 60 fps stage render thread (frames are dropped cleanly if the
//! encoder momentarily lags rather than stalling the live show).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::thread::JoinHandle;
use std::time::Instant;

use crate::VideoError;

/// Maximum buffered RGBA frames waiting for the background H.264 encoder.
const QUEUE_CAPACITY: usize = 6;

/// Live recording statistics shared lock-free with the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordStats {
    pub frames_written: u64,
    pub frames_dropped: u64,
    pub width: u32,
    pub height: u32,
}

/// Non-blocking H.264 `.mp4` recorder backed by a background Media Foundation worker thread.
pub struct VideoRecorder {
    path: PathBuf,
    width: u32,
    height: u32,
    fps: u32,
    started: Instant,
    last_pts_100ns: i64,
    has_pushed: bool,
    tx: Option<SyncSender<(Vec<u8>, i64)>>,
    thread: Option<JoinHandle<Result<(), VideoError>>>,
    written: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
}

impl VideoRecorder {
    /// Start recording `width` x `height` RGBA frames at `fps` to an H.264 `.mp4` at `path`.
    /// Dimensions are rounded down to even numbers as required by H.264 4:2:0 encoders.
    pub fn start(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Self, VideoError> {
        let width = (width & !1).max(16);
        let height = (height & !1).max(16);
        let fps = fps.clamp(1, 120);
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| VideoError::Backend(format!("create output dir: {e}")))?;
        }

        let (tx, rx) = sync_channel::<(Vec<u8>, i64)>(QUEUE_CAPACITY);
        let (init_tx, init_rx) = sync_channel::<Result<(), VideoError>>(1);
        let written = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let failed = Arc::new(AtomicBool::new(false));

        let w_written = Arc::clone(&written);
        let w_failed = Arc::clone(&failed);
        let w_path = path.clone();

        let thread = std::thread::Builder::new()
            .name("mosh-video-rec".into())
            .spawn(move || {
                #[cfg(windows)]
                {
                    let mut sink = match win_sink::WinSink::open(&w_path, width, height, fps) {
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
                    while let Ok((rgba, pts_100ns)) = rx.recv() {
                        if let Err(err) = sink.write_rgba(&rgba, pts_100ns) {
                            w_failed.store(true, Ordering::Relaxed);
                            let _ = sink.finalize();
                            return Err(err);
                        }
                        frame_index += 1;
                        w_written.store(frame_index, Ordering::Relaxed);
                    }
                    sink.finalize()
                }
                #[cfg(not(windows))]
                {
                    let _ = (rx, w_written, w_path, width, height, fps);
                    let err = VideoError::Unsupported("MP4 recording requires Windows Media Foundation".into());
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
                started: Instant::now(),
                last_pts_100ns: 0,
                has_pushed: false,
                tx: Some(tx),
                thread: Some(thread),
                written,
                dropped,
                failed,
            }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(VideoError::Backend("recorder thread exited during init".into()))
            }
        }
    }

    /// Submit one tightly packed RGBA8 frame (`src_w` x `src_h`). Never blocks the caller.
    ///
    /// Frames are timestamped with real wall-clock elapsed time (100 ns units, strictly monotonic)
    /// so playback speed stays 1:1 even if the render loop runs at a different rate or drops frames.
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
            // Crop 1px on odd edges cleanly to match H.264 even dimensions.
            let mut out = Vec::with_capacity((self.width * self.height * 4) as usize);
            let dst_stride = (self.width * 4) as usize;
            let src_stride = (src_w * 4) as usize;
            for y in 0..self.height as usize {
                let row = y * src_stride;
                out.extend_from_slice(&rgba[row..row + dst_stride]);
            }
            out
        };
        let elapsed_100ns = (self.started.elapsed().as_nanos() / 100)
            .min(i64::MAX as u128) as i64;
        let pts_100ns = if !self.has_pushed {
            self.has_pushed = true;
            0
        } else {
            elapsed_100ns.max(self.last_pts_100ns.saturating_add(1))
        };
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) =
            tx.try_send((frame, pts_100ns))
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            self.last_pts_100ns = pts_100ns;
        }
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

impl Drop for VideoRecorder {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(windows)]
mod win_sink {
    use std::path::Path;
    use std::sync::OnceLock;

    use windows::Win32::Media::MediaFoundation::{
        IMFAttributes, IMFSinkWriter, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
        MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
        MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_DISABLE_THROTTLING, MF_VERSION,
        MFCreateAttributes, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample,
        MFCreateSinkWriterFromURL, MFMediaType_Video, MFSTARTUP_FULL, MFStartup,
        MFVideoFormat_H264, MFVideoFormat_RGB32, MFVideoInterlace_Progressive,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
    use windows::core::HSTRING;

    use crate::VideoError;

    fn pack_u64(hi: u32, lo: u32) -> u64 {
        (u64::from(hi) << 32) | u64::from(lo)
    }

    fn ensure_mf() -> Result<(), VideoError> {
        static INIT: OnceLock<Result<(), String>> = OnceLock::new();
        // Ensure COM is initialized on this worker thread too.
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
        stream_index: u32,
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

            // Output stream: H.264 MP4 (~12 Mbps at 720p, scaled with pixel count).
            let out_type = unsafe { MFCreateMediaType() }
                .map_err(|e| VideoError::Backend(format!("MFCreateMediaType(out): {e}")))?;
            let bitrate = ((u64::from(width) * u64::from(height) * u64::from(fps)) / 6)
                .clamp(4_000_000, 28_000_000) as u32;
            unsafe {
                out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .and_then(|()| out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264))
                    .and_then(|()| out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate))
                    .and_then(|()| {
                        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    })
                    .and_then(|()| out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height)))
                    .and_then(|()| out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1)))
                    .and_then(|()| out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1)))
            }
            .map_err(|e| VideoError::Backend(format!("configure H.264 output type: {e}")))?;

            let stream_index = unsafe { writer.AddStream(&out_type) }
                .map_err(|e| VideoError::Backend(format!("AddStream(H.264): {e}")))?;

            // Input stream: RGB32 (BGRA in memory, bottom-up on Windows Media Foundation).
            let in_type = unsafe { MFCreateMediaType() }
                .map_err(|e| VideoError::Backend(format!("MFCreateMediaType(in): {e}")))?;
            unsafe {
                in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .and_then(|()| in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32))
                    .and_then(|()| {
                        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                    })
                    .and_then(|()| in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height)))
                    .and_then(|()| in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1)))
                    .and_then(|()| in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack_u64(1, 1)))
            }
            .map_err(|e| VideoError::Backend(format!("configure RGB32 input type: {e}")))?;

            unsafe { writer.SetInputMediaType(stream_index, &in_type, None) }
                .map_err(|e| VideoError::Backend(format!("SetInputMediaType(RGB32): {e}")))?;

            unsafe { writer.BeginWriting() }
                .map_err(|e| VideoError::Backend(format!("BeginWriting: {e}")))?;

            let frame_duration_100ns = 10_000_000i64 / i64::from(fps);
            Ok(WinSink {
                writer,
                stream_index,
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
            // Convert top-down RGBA8 -> bottom-up BGRA (RGB32) for Media Foundation's H.264 MFT.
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
            .map_err(|e| VideoError::Backend(format!("configure sample: {e}")))?;

            unsafe { self.writer.WriteSample(self.stream_index, &sample) }
                .map_err(|e| VideoError::Backend(format!("WriteSample: {e}")))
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
}
