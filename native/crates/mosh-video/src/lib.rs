//! mosh-video: overlay video decoding (Task 1.11 of the native port plan, plus the HAP/alpha
//! follow-up of Task 2.8).
//!
//! One clip per [`VideoSource`]. Two decoders behind one interface:
//!
//! * **HAP** (QuickTime `.mov` with a `Hap1`/`Hap5`/`HapY`/`HapA`/`HapM` track): the VJ standard
//!   for overlay video, and the one that keeps transparency. A frame is BCn (DXT/BC) blocks, so
//!   it is parsed, Snappy-decompressed and handed over as a GPU upload with no CPU pixel decode;
//!   `Hap5` carries straight alpha and `HapM` (HAP Q Alpha) a separate BC4 alpha plane, which is
//!   what lets an overlay be a cut-out graphic. See [`hap`], and `mosh-render`'s block-compressed
//!   texture upload for the GPU half.
//! * **Media Foundation** for everything else: H.264/HEVC with hardware transforms, handing back
//!   BGRA frames.
//!
//! [`VideoSource::open`] picks the HAP path for a HAP file and Media Foundation otherwise, so a
//! caller that just asks for frames at a time keeps working. Lookup is by time and the clip loops,
//! so a visual can run for a whole set off one file:
//!
//! ```no_run
//! # use mosh_video::VideoSource;
//! let mut source = VideoSource::open("fixtures/clip.mp4")?;
//! let info = source.info();
//! let frame = source.frame_at(info.duration_s + 0.5).expect("a frame, wrapped to the start");
//! if let Some(hap) = frame.hap() {
//!     // Hand `hap.data` to a compressed texture; no CPU decode happened.
//!     let _ = hap.format;
//! } else {
//!     assert_eq!(frame.bgra.len(), (frame.w * frame.h * 4) as usize);
//! }
//! # Ok::<(), mosh_video::VideoError>(())
//! ```
//!
//! A show plays clips through a [`VideoPlayer`], which runs a source on its own thread and hands
//! the render loop whatever is due; [`VideoSource`] itself decodes on the calling thread.
//!
//! Memory: one frame buffer per source, reused for every frame. A Media Foundation source keeps
//! one BGRA frame (8.3 MB at 1080p); a HAP source keeps the compressed sample plus one BCn plane
//! (0.25-0.5 MB at 1080p, so four HAP overlays cost less than one BGRA frame of CPU memory).
//! [`VideoSource::memory_bytes`] reports what a source holds. The decoders themselves hold their
//! own reference frames inside Media Foundation, which is the part the budget test has to measure.
//!
//! Windows only, like the rest of the native app: every Media Foundation call lives in `win.rs`.
//! The HAP path ([`hap`] + the demuxer behind it) is plain Rust with no Windows dependency, so it
//! is unit-tested on every machine.

use std::fmt;
use std::path::{Path, PathBuf};

pub mod camera;
pub mod hap;
mod image_win;
mod mov;
mod player;
pub mod record;
mod win;

pub use player::VideoPlayer;
pub use record::{RecordConfig, RecordStats, VideoRecorder};

/// A decoded frame. Exactly one of the two payloads holds the picture:
///
/// * [`VideoFrame::bgra`] for Media Foundation decodes (BGRA, top row first, `w * h * 4` bytes);
/// * [`VideoFrame::hap`] for HAP, which is never decoded to RGBA: it is the BCn block payload a
///   compressed texture uploads straight to the GPU.
///
/// The same allocations are handed back for every frame from one [`VideoSource`]: compare
/// `bgra.as_ptr()` (or `hap.data.as_ptr()`) if you need to know whether the content changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoFrame {
    /// Display width: the picture's size, not the 4x4-padded texture size.
    pub w: u32,
    /// Display height.
    pub h: u32,
    /// Media Foundation's RGB32 output: BGRA, top row first. Empty for a HAP frame.
    pub bgra: Vec<u8>,
    /// Presentation time of this frame on the clip's own timeline, in seconds from its start.
    pub pts_s: f64,
    /// The BCn payload of a HAP frame. `None` for Media Foundation frames.
    pub hap: Option<hap::HapFrame>,
}

impl VideoFrame {
    /// The HAP payload, when this frame came from a HAP file.
    pub fn hap(&self) -> Option<&hap::HapFrame> {
        self.hap.as_ref()
    }

    /// The size the frame's HAP texture is padded to: whole 4x4 blocks, so a 160x90 clip is
    /// 160x92 and a 1920x1080 clip needs no padding at all. `None` for a Media Foundation frame,
    /// whose rows are tightly packed.
    pub fn hap_texture_size(&self) -> Option<(u32, u32)> {
        self.hap
            .as_ref()
            .map(|_| (self.w.div_ceil(4) * 4, self.h.div_ceil(4) * 4))
    }
}

/// What a clip is, as the renderer needs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoInfo {
    pub w: u32,
    pub h: u32,
    /// Nominal frame rate. Variable-frame-rate clips report their nominal rate; it is only used to
    /// decide which frame covers a timestamp, never to step the show.
    pub fps: f64,
    pub duration_s: f64,
}

/// Why a clip could not be opened or decoded. Never a panic: a missing or unreadable overlay is an
/// error the app shows and carries on from (hands-free rule).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoError {
    /// The path does not exist or is not a file.
    NotFound(PathBuf),
    /// The file exists but is not something v1 decodes: no video stream, no duration, a codec
    /// that cannot be converted to RGB32, or a HAP track whose tables or frames do not add up.
    Unsupported(String),
    /// A decode failed after the file was opened.
    Decode(String),
    /// A Media Foundation call failed. Carries the call, the message and the HRESULT.
    Backend(String),
}

impl fmt::Display for VideoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "video not found: {}", path.display()),
            Self::Unsupported(reason) => write!(f, "unsupported video: {reason}"),
            Self::Decode(reason) => write!(f, "decode failed: {reason}"),
            Self::Backend(reason) => write!(f, "Media Foundation failed: {reason}"),
        }
    }
}

impl std::error::Error for VideoError {}

/// Moving forward more than this many seconds seeks instead of decoding every frame in between.
/// A show relocates the playhead when Live jumps, so the seek path is the common one.
const SEEK_FORWARD_S: f64 = 0.75;

/// Most frames decoded in one call when a clip has to be read from its very start (see
/// [`next_move`]). One second at 24 fps, 100-200 ms of decoding; anything further is caught
/// up over several calls.
const REWIND_FRAMES: usize = 24;

/// Tolerance for comparing a requested time with a frame's presentation time.
const EPSILON_S: f64 = 1e-9;

/// Which decoder opened the file. HAP is plain Rust; Media Foundation/WIC live in `win.rs` / `image_win.rs`.
enum Decoder {
    MediaFoundation(win::WinReader),
    Hap(Box<hap::HapReader>),
    Image,
    #[cfg(test)]
    Fake(seek_tests::FakeReader),
}

/// A decoded picture still in the decoder's own memory (or on disk, for HAP).
enum Sample {
    MediaFoundation(win::Sample),
    Hap(usize),
    #[cfg(test)]
    Fake,
}

impl Decoder {
    fn seek(&mut self, t_s: f64) -> Result<(), VideoError> {
        match self {
            Self::MediaFoundation(reader) => reader.seek(t_s),
            Self::Hap(reader) => {
                reader.seek(t_s);
                Ok(())
            }
            Self::Image => Ok(()),
            #[cfg(test)]
            Self::Fake(reader) => {
                reader.seek(t_s);
                Ok(())
            }
        }
    }

    /// Decodes the next picture without copying it out: its presentation time and what
    /// [`Self::fetch`] needs to do that. Most of the cost of a picture is in the copy.
    fn step(&mut self) -> Result<Option<(f64, Sample)>, VideoError> {
        Ok(match self {
            Self::MediaFoundation(reader) => reader
                .step()?
                .map(|(pts, sample)| (pts, Sample::MediaFoundation(sample))),
            Self::Hap(reader) => reader.step().map(|(index, pts)| (pts, Sample::Hap(index))),
            Self::Image => None,
            #[cfg(test)]
            Self::Fake(reader) => reader.read_frame().map(|pts| (pts, Sample::Fake)),
        })
    }

    /// Fills the frame's payload from a sample of [`Self::step`].
    fn fetch(&mut self, sample: &Sample, frame: &mut VideoFrame) -> Result<(), VideoError> {
        match (self, sample) {
            (Self::MediaFoundation(reader), Sample::MediaFoundation(sample)) => {
                reader.fetch(sample, &mut frame.bgra)?;
                frame.hap = None;
            }
            (Self::Hap(reader), Sample::Hap(index)) => {
                reader.read_sample(*index, frame.hap.get_or_insert_default())?;
                frame.bgra.clear();
            }
            _ => {}
        }
        Ok(())
    }

    /// Fills the frame's payload (`bgra` or `hap`) and returns its presentation time, or `None`
    /// at the end of the clip.
    fn read_frame(&mut self, frame: &mut VideoFrame) -> Result<Option<f64>, VideoError> {
        match self {
            Self::MediaFoundation(reader) => {
                let pts = reader.read_frame(&mut frame.bgra)?;
                if pts.is_some() {
                    frame.hap = None;
                }
                Ok(pts)
            }
            Self::Hap(reader) => {
                let hap_frame = frame.hap.get_or_insert_with(hap::HapFrame::default);
                let pts = reader.read_frame(hap_frame)?;
                if pts.is_some() {
                    frame.bgra.clear();
                }
                Ok(pts)
            }
            Self::Image => Ok(Some(0.0)),
            #[cfg(test)]
            Self::Fake(reader) => Ok(reader.read_frame()),
        }
    }

    fn memory_bytes(&self) -> usize {
        match self {
            Self::MediaFoundation(_) | Self::Image => 0,
            Self::Hap(reader) => reader.memory_bytes(),
            #[cfg(test)]
            Self::Fake(_) => 0,
        }
    }
}

/// The frame in the buffer, and the requested times it answers for.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    pts_s: f64,
    /// Earliest requested time this frame is the answer to. Before `pts_s` when the file skips a
    /// timestamp or a seek landed ahead of its target, so only a request earlier than this has
    /// really moved backwards.
    from_s: f64,
    /// The frame is ahead of what was asked for: a seek landed there, or a reverse holds it.
    landed_ahead: bool,
}

/// What the decoder has to do before the read loop.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Move {
    /// Nothing: the frame still answers, or the next reads reach the time.
    Read,
    /// Seek to the requested time.
    Seek,
    /// Seek to exactly 0 and decode forward.
    Rewind,
    /// Keep the shown frame although it is ahead of the requested time.
    Hold,
}

/// Decides how to get from the shown frame to `t`.
///
/// `first_key_s` is where a seek landed when it had no keyframe to start from: many H.264 files
/// flag their first sync sample 8-10 s in, and Media Foundation goes there for any earlier target.
/// Only a seek to exactly 0 reaches the frames before it.
fn next_move(shown: Option<Shown>, first_key_s: Option<f64>, t: f64, frame_dt: f64) -> Move {
    let unseekable = first_key_s.is_some_and(|key| t + EPSILON_S < key);
    let Some(shown) = shown else {
        return if unseekable { Move::Rewind } else { Move::Seek };
    };
    if t + EPSILON_S < shown.from_s {
        return match (unseekable, rewind_is_cheap(t, frame_dt)) {
            (true, true) => Move::Rewind,
            // Decoding from 0 for every step of a long reverse would stall the show, and a seek
            // would only jump ahead to the first keyframe.
            (true, false) => Move::Hold,
            _ => Move::Seek,
        };
    }
    if shown.landed_ahead && shown.pts_s > t + SEEK_FORWARD_S {
        return Move::Rewind;
    }
    if t > shown.pts_s + SEEK_FORWARD_S && !unseekable {
        return Move::Seek;
    }
    Move::Read
}

/// Whether one call can decode everything from the start of the clip up to `t`.
fn rewind_is_cheap(t: f64, frame_dt: f64) -> bool {
    t <= REWIND_FRAMES as f64 * frame_dt
}

/// One decoded clip with a time-based, looping frame cursor.
pub struct VideoSource {
    info: VideoInfo,
    /// The one frame buffer. The decoder refills it in place.
    frame: VideoFrame,
    decoder: Decoder,
    /// The frame currently in `frame`, if any.
    shown: Option<Shown>,
    /// The clip's first usable keyframe, once a seek before it has landed there.
    first_key_s: Option<f64>,
    /// The last failure, kept because [`VideoSource::frame_at`] answers `None` rather than an
    /// error (the render loop must not stop for a bad overlay).
    last_error: Option<VideoError>,
}

impl VideoSource {
    /// Opens a clip and reads its size, frame rate and duration. Does not decode a frame yet
    /// (a HAP clip validates its first frame here, so a broken file fails at open).
    ///
    /// A QuickTime/MP4 file with a HAP track goes down [`hap`]'s path; everything else goes to
    /// Media Foundation. Callers do not choose.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, VideoError> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(VideoError::NotFound(path.to_path_buf()));
        }

        if image_win::is_image_path(path) {
            let (info, bgra) = image_win::load_image_bgra(path)?;
            return Ok(Self {
                info,
                frame: VideoFrame {
                    w: info.w,
                    h: info.h,
                    bgra,
                    pts_s: 0.0,
                    hap: None,
                },
                decoder: Decoder::Image,
                shown: None,
                first_key_s: None,
                last_error: None,
            });
        }

        let (decoder, info) = match hap::HapReader::open_if_hap(path)? {
            Some((reader, info)) => (Decoder::Hap(Box::new(reader)), info),
            None => {
                let (reader, info) = win::WinReader::open(path)?;
                (Decoder::MediaFoundation(reader), info)
            }
        };
        let len = if matches!(decoder, Decoder::Hap(_)) {
            // HAP keeps its payload in `frame.hap`, which grows on the first read.
            0
        } else {
            frame_len(info.w, info.h)
        };
        Ok(Self {
            info,
            frame: VideoFrame {
                w: info.w,
                h: info.h,
                bgra: vec![0; len],
                pts_s: 0.0,
                hap: None,
            },
            decoder,
            shown: None,
            first_key_s: None,
            last_error: None,
        })
    }

    pub fn info(&self) -> VideoInfo {
        self.info
    }

    /// True when this clip is HAP, so the renderer's overlay path must take
    /// [`VideoFrame::hap`] rather than [`VideoFrame::bgra`].
    pub fn is_hap(&self) -> bool {
        matches!(self.decoder, Decoder::Hap(_))
    }

    /// The failure that made the last [`VideoSource::frame_at`] return `None`, if any.
    pub fn last_error(&self) -> Option<&VideoError> {
        self.last_error.as_ref()
    }

    /// CPU memory this source holds, in bytes: the frame buffer(s), the demuxer's sample table
    /// and the compressed sample. The GPU textures an overlay draws into are not included.
    pub fn memory_bytes(&self) -> usize {
        let frame = self.frame.bgra.capacity()
            + self
                .frame
                .hap
                .as_ref()
                .map(|hap| {
                    hap.data.capacity()
                        + hap
                            .alpha
                            .as_ref()
                            .map(|alpha| alpha.data.capacity())
                            .unwrap_or(0)
                })
                .unwrap_or(0);
        frame + self.decoder.memory_bytes() + std::mem::size_of::<Self>()
    }

    /// The frame displayed at `t_s` on a looping timeline: `t_s` is reduced modulo the duration,
    /// so `duration + 0.5` is half a second into the second pass. Backwards jumps seek, small
    /// forwards jumps decode.
    ///
    /// In a clip with no keyframe near its start, a jump into that opening may take a few calls to
    /// reach the exact frame; each returns the nearest one decoded so far.
    ///
    /// `None` only when the clip cannot produce a frame at all; the reason is in
    /// [`VideoSource::last_error`].
    pub fn frame_at(&mut self, t_s: f64) -> Option<&VideoFrame> {
        self.frame_at_ex(t_s, false)
    }

    /// Like [`Self::frame_at`], with optional ping-pong (forward then backward) looping.
    pub fn frame_at_ex(&mut self, t_s: f64, ping_pong: bool) -> Option<&VideoFrame> {
        if matches!(self.decoder, Decoder::Image) {
            self.last_error = None;
            return Some(&self.frame);
        }
        let duration = self.info.duration_s;
        if !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        let frame_dt = self.frame_dt();
        let t = map_loop_time(t_s, duration, ping_pong);

        let was_shown = self.shown;
        let mut step = next_move(was_shown, self.first_key_s, t, frame_dt);
        if step == Move::Hold {
            if let Some(shown) = &mut self.shown {
                shown.from_s = t;
                // Once the reverse ends, a picture far ahead is worth a rewind.
                shown.landed_ahead = true;
            }
        } else if step != Move::Read {
            self.start_from(if step == Move::Seek { t } else { 0.0 })?;
        }

        // Read until the frame in the buffer covers `t`. The clamp at the end of the stream keeps
        // the last frame, so asking for `duration - epsilon` never comes back empty.
        let max_reads = ((duration * self.info.fps).ceil() as usize).saturating_add(8);
        let mut reads = 0usize;
        loop {
            if let Some(shown) = self.shown {
                if t < shown.pts_s + frame_dt - EPSILON_S {
                    break;
                }
                // Before the first keyframe reading is the only way forward: spread it out.
                if reads >= REWIND_FRAMES + 2
                    && self.first_key_s.is_some_and(|key| t + EPSILON_S < key)
                {
                    break;
                }
            }
            match self.decoder.read_frame(&mut self.frame) {
                Ok(Some(pts_s)) => {
                    let from_s = match self.shown {
                        // The previous frame answered up to its own end.
                        Some(prev) => (prev.pts_s + frame_dt).min(pts_s).min(t),
                        None if step == Move::Seek => pts_s.min(t),
                        None => 0.0,
                    };
                    let landed_ahead = self.shown.is_none()
                        && step == Move::Seek
                        && t > EPSILON_S
                        && pts_s > t + self.landing_slack(t);
                    self.shown = Some(Shown {
                        pts_s,
                        from_s,
                        landed_ahead,
                    });
                    if landed_ahead {
                        self.first_key_s = Some(pts_s);
                        // A long reverse holds this frame; anything else goes back for the
                        // frames the seek skipped.
                        let reversing = was_shown.is_some_and(|was| t + EPSILON_S < was.from_s);
                        if !reversing || rewind_is_cheap(t, frame_dt) {
                            step = Move::Rewind;
                            self.start_from(0.0)?;
                        }
                    }
                }
                Ok(None) => {
                    if self.shown.is_some() {
                        break;
                    }
                    // Nothing decoded since the seek: rewind and decode from the top.
                    step = Move::Rewind;
                    self.start_from(0.0)?;
                }
                Err(e) => {
                    self.last_error = Some(e);
                    return None;
                }
            }
            reads += 1;
            if reads > max_reads {
                self.last_error = Some(VideoError::Decode(format!(
                    "frame_at({t_s}) decoded {reads} frames without reaching t={t}"
                )));
                return None;
            }
        }

        self.frame.pts_s = self.shown?.pts_s;
        self.last_error = None;
        Some(&self.frame)
    }

    /// Seeks the decoder and forgets the shown frame. `None` (with `last_error` set) on failure.
    fn start_from(&mut self, t: f64) -> Option<()> {
        self.shown = None;
        self.decoder
            .seek(t)
            .map_err(|e| self.last_error = Some(e))
            .ok()
    }

    /// How far past its target a seek may land and still count as having reached it: a skipped
    /// timestamp where rewinding is cheap, the forward seek threshold elsewhere.
    fn landing_slack(&self, t: f64) -> f64 {
        let frame_dt = self.frame_dt();
        if rewind_is_cheap(t, frame_dt) {
            2.0 * frame_dt + EPSILON_S
        } else {
            SEEK_FORWARD_S
        }
    }

    /// One nominal frame period, floored at 1 ms so a bogus frame rate cannot spin the read loop.
    fn frame_dt(&self) -> f64 {
        if self.info.fps > 0.0 {
            (1.0 / self.info.fps).max(1e-3)
        } else {
            1.0 / 30.0
        }
    }
}

/// Maps an unbounded playback time `t_s` into `[0, duration_s)` with either standard forward
/// looping (`ping_pong = false`) or triangle-wave ping-pong looping (`ping_pong = true`).
pub fn map_loop_time(t_s: f64, duration_s: f64, ping_pong: bool) -> f64 {
    if !t_s.is_finite() || !duration_s.is_finite() || duration_s <= 0.0 {
        return 0.0;
    }
    if !ping_pong {
        let mut t = t_s % duration_s;
        if t < 0.0 {
            t += duration_s;
        }
        return t;
    }
    let period = duration_s * 2.0;
    let mut phase = t_s % period;
    if phase < 0.0 {
        phase += period;
    }
    if phase <= duration_s {
        phase.min(duration_s - 1e-6).max(0.0)
    } else {
        (period - phase).min(duration_s - 1e-6).max(0.0)
    }
}

fn frame_len(w: u32, h: u32) -> usize {
    (w as usize).saturating_mul(h as usize).saturating_mul(4)
}

#[cfg(test)]
mod loop_tests {
    use super::map_loop_time;

    #[test]
    fn ping_pong_folds_back_smoothly() {
        assert!((map_loop_time(0.5, 2.0, true) - 0.5).abs() < 1e-5);
        assert!((map_loop_time(2.5, 2.0, true) - 1.5).abs() < 1e-5);
        assert!((map_loop_time(3.9, 2.0, true) - 0.1).abs() < 1e-5);
        assert!((map_loop_time(4.5, 2.0, true) - 0.5).abs() < 1e-5);
    }
}

#[cfg(test)]
mod seek_tests {
    use super::{Decoder, VideoFrame, VideoInfo, VideoSource};

    pub(super) const FPS: f64 = 24.0;
    pub(super) const DURATION_S: f64 = 20.0;
    /// Frame index of the first flagged keyframe in [`late_key_clip`].
    const FIRST_KEY: usize = 194;

    /// Stands in for Media Foundation: a seek lands on the keyframe at or before the target, or on
    /// the first one when there is none, except that seeking to exactly 0 rewinds to the top.
    pub(super) struct FakeReader {
        pts: Vec<f64>,
        keys: Vec<usize>,
        next: usize,
        seeks: usize,
        reads: usize,
    }

    impl FakeReader {
        pub(super) fn seek(&mut self, t_s: f64) {
            self.seeks += 1;
            let covering = self.keys.iter().rev().find(|&&k| self.pts[k] <= t_s);
            self.next = match covering {
                _ if t_s <= 0.0 => 0,
                Some(&key) => key,
                None => self.keys[0],
            };
        }

        pub(super) fn read_frame(&mut self) -> Option<f64> {
            let pts = self.pts.get(self.next).copied()?;
            self.next += 1;
            self.reads += 1;
            Some(pts)
        }
    }

    /// Leave out every frame before `start_s`: a clip whose picture starts late.
    pub(super) fn drop_before(source: &mut VideoSource, start_s: f64) {
        let Decoder::Fake(reader) = &mut source.decoder else {
            unreachable!("a fake clip");
        };
        reader.pts.retain(|&pts| pts >= start_s);
        reader.keys = vec![0];
    }

    /// `skipped` is the frame index whose timestamp the file leaves out.
    pub(super) fn clip(keys_at: &[usize], skipped: Option<usize>) -> VideoSource {
        let frames = (DURATION_S * FPS) as usize;
        let kept: Vec<usize> = (0..frames).filter(|i| Some(*i) != skipped).collect();
        let keys = (0..kept.len())
            .filter(|&i| keys_at.contains(&kept[i]))
            .collect();
        VideoSource {
            info: VideoInfo {
                w: 1,
                h: 1,
                fps: FPS,
                duration_s: DURATION_S,
            },
            frame: VideoFrame::default(),
            decoder: Decoder::Fake(FakeReader {
                pts: kept.iter().map(|&i| i as f64 / FPS).collect(),
                keys,
                next: 0,
                seeks: 0,
                reads: 0,
            }),
            shown: None,
            first_key_s: None,
            last_error: None,
        }
    }

    /// The shape of many real H.264 files: pts 0.0 then 0.0833, first flagged keyframe near 8 s.
    pub(super) fn late_key_clip() -> VideoSource {
        clip(&[FIRST_KEY, 300, 400], Some(1))
    }

    fn pts(src: &mut VideoSource, t: f64, ping_pong: bool) -> f64 {
        src.frame_at_ex(t, ping_pong).expect("a frame").pts_s
    }

    /// Seeks and reads since the last call.
    pub(super) fn work(src: &mut VideoSource) -> (usize, usize) {
        let Decoder::Fake(reader) = &mut src.decoder else {
            unreachable!()
        };
        (
            std::mem::take(&mut reader.seeks),
            std::mem::take(&mut reader.reads),
        )
    }

    #[test]
    fn skipped_timestamp_plays_through_without_seeking() {
        for rate in [24.0, 45.0, 60.0] {
            let mut src = late_key_clip();
            pts(&mut src, 0.0, false);
            work(&mut src);
            for step in 1..(12.0 * rate) as usize {
                let t = step as f64 / rate;
                let shown = pts(&mut src, t, false);
                assert!((shown - t).abs() < 0.09, "{rate} Hz: pts {shown} at t={t}");
            }
            assert_eq!(work(&mut src).0, 0, "{rate} Hz: playing forward seeked");
        }
    }

    #[test]
    fn loop_wrap_shows_the_opening_frames() {
        for rate in [24.0, 45.0, 60.0] {
            let mut src = late_key_clip();
            pts(&mut src, 19.0, false);
            work(&mut src);
            for step in 0..(11.0 * rate) as usize {
                // Off the frame grid, so the wrap does not land on exactly 0.
                let t = 19.007 + step as f64 / rate;
                let shown = pts(&mut src, t, false);
                let mapped = t % DURATION_S;
                assert!(
                    (shown - mapped).abs() < 0.09,
                    "{rate} Hz: pts {shown} at {mapped}"
                );
            }
            let (seeks, _) = work(&mut src);
            assert!(seeks <= 2, "{rate} Hz: {seeks} seeks for one wrap");
        }
    }

    #[test]
    fn seek_landing_ahead_catches_up_in_bounded_steps() {
        // Opened on 5 s, jumped there from the start, and scrubbed back there from the end.
        for before in [None, Some(0.0), Some(15.0)] {
            let mut src = late_key_clip();
            if let Some(t) = before {
                pts(&mut src, t, false);
            }
            work(&mut src);
            let mut seeks = 0;
            for step in 0..60 {
                let t = 5.0 + step as f64 / 60.0;
                let shown = pts(&mut src, t, false);
                let (s, reads) = work(&mut src);
                seeks += s;
                assert!(reads <= 30, "{reads} frames decoded in one call");
                if step >= 8 {
                    assert!(
                        (shown - t).abs() < 0.05,
                        "from {before:?}: pts {shown} at {t}"
                    );
                }
            }
            assert!(seeks <= 2, "from {before:?}: {seeks} seeks");
        }
    }

    #[test]
    fn ping_pong_reverse_updates_the_picture() {
        // Keyframes throughout: every reverse step shows the frame covering it.
        let mut src = clip(&[0, 100, 200, 300, 400], None);
        for step in 0..(2.0 * DURATION_S * 45.0) as usize {
            let t = step as f64 / 45.0;
            let mapped = super::map_loop_time(t, DURATION_S, true);
            let shown = pts(&mut src, t, true);
            assert!((shown - mapped).abs() < 0.05, "pts {shown} at {mapped}");
        }

        // No keyframe before 8 s: the reverse holds that one, for free, until the opening is
        // cheap to decode, then follows again down to 0 and back up.
        let mut src = late_key_clip();
        pts(&mut src, 2.0 * DURATION_S - 9.0, true);
        work(&mut src);
        let mut held = 0;
        for step in 1..(14.0 * 45.0) as usize {
            let t = 2.0 * DURATION_S - 9.0 + step as f64 / 45.0;
            let mapped = super::map_loop_time(t, DURATION_S, true);
            let shown = pts(&mut src, t, true);
            let (seeks, reads) = work(&mut src);
            let key = FIRST_KEY as f64 / FPS;
            if mapped < key - 0.1 && mapped > 1.0 && t < 2.0 * DURATION_S {
                assert!((shown - key).abs() < 1e-9, "pts {shown} at {mapped}");
                // Until the landing is clearly ahead, each step still seeks.
                if mapped < key - super::SEEK_FORWARD_S {
                    held += seeks + reads;
                }
            } else {
                assert!((shown - mapped).abs() < 0.09, "pts {shown} at {mapped}");
            }
        }
        assert!(held <= 2, "holding cost {held} seeks and reads");
    }

    #[test]
    fn reversing_in_the_opening_holds_the_picture_instead_of_jumping_ahead() {
        let mut src = late_key_clip();
        // Learn where the first keyframe is, then play the opening up to 5 s.
        for t in [0.0, 12.0, 6.0] {
            pts(&mut src, t, false);
        }
        for step in 0..=(5.0 * FPS) as usize {
            pts(&mut src, DURATION_S + step as f64 / FPS, false);
        }
        let held = pts(&mut src, 5.0, false);
        assert!((held - 5.0).abs() < 0.05, "pts {held}");
        work(&mut src);
        for step in 1..90 {
            assert_eq!(pts(&mut src, 5.0 - step as f64 / 45.0, false), held);
        }
        assert_eq!(work(&mut src), (0, 0));
        // Forward again from 3 s: back to the right picture within a few calls.
        for step in 0..20 {
            pts(&mut src, 3.05 + step as f64 / 45.0, false);
        }
        let t = 3.05 + 20.0 / 45.0;
        assert!((pts(&mut src, t, false) - t).abs() < 0.05);
    }

    #[test]
    fn scrubbing_back_inside_the_shown_frame_does_not_seek() {
        let mut src = late_key_clip();
        for (from, back) in [(0.07, 0.05), (10.03, 10.01)] {
            let shown = pts(&mut src, from, false);
            work(&mut src);
            assert_eq!(pts(&mut src, back, false), shown);
            assert_eq!(work(&mut src), (0, 0), "seek or read from {from} to {back}");
        }
    }

    #[test]
    fn a_clip_whose_first_frame_is_late_does_not_seek_on_every_call() {
        let mut src = clip(&[72], None);
        let Decoder::Fake(reader) = &mut src.decoder else {
            unreachable!()
        };
        reader.pts.drain(..72);
        reader.keys = vec![0];
        for step in 0..120 {
            assert_eq!(pts(&mut src, step as f64 / 60.0, false), 3.0);
        }
        assert!(work(&mut src).0 <= 2);
    }
}
