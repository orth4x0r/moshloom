//! Playback off the render thread: a [`VideoPlayer`] decodes one clip on its own thread and hands
//! over whichever picture is due, so a slow seek can hold a picture but never the show.
//!
//! The decode thread works ahead on the *playback* timeline, the ever-growing time the caller asks
//! for. A loop wrap or a ping-pong turn is just the next stretch of it, ready before it is due.
//!
//! H.264 only decodes forwards. A reverse is therefore built in chunks: decode from the keyframe
//! before the chunk, keep the chunk's frames, hand them over backwards, and start on the chunk
//! before it while they play. Where keyframes are so far apart that decoding cannot keep up, the
//! reverse keeps every second frame (or fewer) and stays on time.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::{Decoder, EPSILON_S, SEEK_FORWARD_S, Sample, VideoError, VideoFrame, VideoSource};

/// Memory for one chunk of a reverse; two are alive at a time. 23 frames at 1080p.
const CHUNK_BYTES: usize = 192 << 20;
const CHUNK_FRAMES: std::ops::RangeInclusive<usize> = 8..=240;
/// Memory for the pictures decoded ahead while playing forwards. 8 frames at 1080p.
const AHEAD_BYTES: usize = 72 << 20;
const AHEAD_FRAMES: std::ops::RangeInclusive<usize> = 3..=8;
/// The coarsest a reverse gets: one frame kept out of this many.
const MAX_STRIDE: usize = 6;
/// Pictures' worth of memory an idle H.264 decoder keeps for its references, about.
const DECODER_PICTURES: usize = 6;
/// A clip nobody asked for in this long gives its decoded pictures back.
const IDLE_RELEASE: Duration = Duration::from_secs(2);
/// Pause after a decode error, so a broken file does not spin the thread.
const RETRY: Duration = Duration::from_secs(1);

/// A picture and the playback time it is due at.
struct Due {
    from_s: f64,
    frame: Arc<VideoFrame>,
}

/// What the render thread asked for last.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Want {
    at_s: f64,
    ping_pong: bool,
    /// Counts the switches of `ping_pong`: each one moves every playback time to another place.
    switches: u64,
}

#[derive(Default)]
struct State {
    want: Option<Want>,
    /// Counts requests, so the decode thread can tell a clip that stopped playing.
    asked: u64,
    queue: VecDeque<Due>,
    /// Pictures that were shown; the decode thread reuses their buffers.
    spent: Vec<Arc<VideoFrame>>,
    /// A still image: one picture for good, no decode thread.
    still: bool,
    error: Option<VideoError>,
    failed: bool,
    quit: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One clip playing on its own decode thread. Dropping it stops the thread without waiting.
pub struct VideoPlayer {
    shared: Arc<Shared>,
    current: Option<Arc<VideoFrame>>,
    /// Names `current`: see [`Self::current`].
    picture: u64,
}

/// The last name given to a picture, by any player.
static PICTURES: AtomicU64 = AtomicU64::new(0);

impl VideoPlayer {
    /// Starts opening `path` in the background and returns at once. A file that cannot be opened
    /// shows up in [`Self::take_error`] and [`Self::failed`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, VideoError> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        let path = path.as_ref().to_path_buf();
        std::thread::Builder::new()
            .name("mosh-video-dec".into())
            .spawn(move || decode_thread(&worker, path))
            .map_err(|e| VideoError::Backend(format!("decode thread: {e}")))?;
        Ok(Self {
            shared,
            current: None,
            picture: 0,
        })
    }

    /// The picture due at playback time `t_s`, which must not run backwards. Never decodes and
    /// never waits for a decode: while the decode thread is behind, the last picture stays, and
    /// before the first one there is `None`.
    pub fn frame_at(&mut self, t_s: f64, ping_pong: bool) -> Option<&VideoFrame> {
        let mut state = self.shared.lock();
        let mut switches = state.want.map_or(0, |want| want.switches);
        if state.want.is_some_and(|want| want.ping_pong != ping_pong) && !state.still {
            // The same playback time now means another place in the clip.
            switches += 1;
            let dropped: Vec<_> = state.queue.drain(..).map(|due| due.frame).collect();
            state.spent.extend(dropped);
        }
        state.want = Some(Want {
            at_s: t_s,
            ping_pong,
            switches,
        });
        state.asked = state.asked.wrapping_add(1);
        while state.queue.front().is_some_and(|due| due.from_s <= t_s + EPSILON_S) {
            let due = state.queue.pop_front();
            let shown = std::mem::replace(&mut self.current, due.map(|due| due.frame));
            state.spent.extend(shown);
            self.picture = PICTURES.fetch_add(1, Ordering::Relaxed) + 1;
        }
        drop(state);
        self.shared.wake.notify_one();
        self.current.as_deref()
    }

    /// The picture [`Self::frame_at`] returned last, and a number that no other picture of any
    /// player has: the same number means the same pixels.
    pub fn current(&self) -> Option<(&VideoFrame, u64)> {
        Some((self.current.as_deref()?, self.picture))
    }

    /// Roughly what the clip holds in memory while it is not playing: its last picture, and for a
    /// video what the decoder keeps to go on from there.
    pub fn idle_bytes(&self) -> usize {
        let Some(frame) = self.current.as_ref() else {
            return 0;
        };
        if let Some(hap) = frame.hap.as_ref() {
            return hap.data.len();
        }
        let still = self.shared.lock().still;
        frame.bgra.len() * if still { 1 } else { 1 + DECODER_PICTURES }
    }

    /// An error since the last call, if any.
    pub fn take_error(&self) -> Option<VideoError> {
        self.shared.lock().error.take()
    }

    /// The file could not be opened: there will never be a picture.
    pub fn failed(&self) -> bool {
        self.shared.lock().failed
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.shared.lock().quit = true;
        self.shared.wake.notify_one();
    }
}

fn decode_thread(shared: &Shared, path: PathBuf) {
    // Opened here: a Media Foundation reader stays on the thread that made it.
    let source = match VideoSource::open(&path) {
        Ok(source) => source,
        Err(error) => {
            let mut state = shared.lock();
            state.error = Some(error);
            state.failed = true;
            return;
        }
    };
    if matches!(source.decoder, Decoder::Image) {
        let mut state = shared.lock();
        state.still = true;
        state.queue.push_back(Due {
            from_s: f64::NEG_INFINITY,
            frame: Arc::new(source.frame),
        });
        return;
    }
    let mut producer = Producer::new(source);
    let mut made = Vec::new();
    loop {
        let want = {
            let mut state = shared.lock();
            let mut idle = false;
            loop {
                if state.quit {
                    return;
                }
                producer.recycle(state.spent.drain(..));
                if let Some(want) = state.want
                    && !idle
                    && producer.wants_more(want, &state.queue)
                {
                    break want;
                }
                let asked = state.asked;
                if idle {
                    state = shared.wake.wait(state).unwrap_or_else(PoisonError::into_inner);
                } else {
                    let (next, timeout) = shared
                        .wake
                        .wait_timeout(state, IDLE_RELEASE)
                        .unwrap_or_else(PoisonError::into_inner);
                    state = next;
                    idle = timeout.timed_out();
                }
                if state.asked != asked {
                    idle = false;
                } else if idle {
                    // Freed without the lock: that much memory takes a while to give back.
                    let queue = std::mem::take(&mut state.queue);
                    drop(state);
                    drop(queue);
                    producer.release();
                    state = shared.lock();
                    idle = state.asked == asked;
                }
            }
        };
        let result = producer.produce(want, &mut made, || {
            let state = shared.lock();
            state.quit || state.want.is_some_and(|now| now.switches != want.switches)
        });
        {
            let mut state = shared.lock();
            if state.want.is_some_and(|now| now.switches == want.switches) {
                producer.note_pace(state.want.map_or(0.0, |now| now.at_s));
                state.queue.extend(made.drain(..));
            }
        }
        // Still here when the clip was switched to other times meanwhile; `produce` starts over.
        made.clear();
        if let Err(error) = result {
            producer.retry();
            let mut state = shared.lock();
            state.error = Some(error);
            let _ = shared.wake.wait_timeout_while(state, RETRY, |state| !state.quit);
        }
    }
}

/// One decoded frame and the clip time it covers.
struct Piece {
    pts_s: f64,
    end_s: f64,
    frame: Arc<VideoFrame>,
}

/// Turns playback time into decoded pictures, in the order they are due.
struct Producer {
    source: VideoSource,
    /// Playback time the next picture is due at; `None` starts from whatever is asked for.
    cursor_s: Option<f64>,
    ping_pong: bool,
    switches: u64,
    /// The picture decoded last, not copied out yet. Its successor's time says where it ends.
    pending: Option<(f64, Sample)>,
    /// Clip time up to which a forward pass has handed frames over.
    forward_to: Option<f64>,
    /// The end of a forward pass, kept so that a ping-pong turns around without decoding.
    tail: VecDeque<Piece>,
    pool: Vec<VideoFrame>,
    chunk: usize,
    ahead: usize,
    /// A reverse keeps one frame out of this many.
    stride: usize,
    /// Playback time covered by the reverse chunk just made.
    made_chunk: Option<(f64, f64)>,
}

impl Producer {
    fn new(source: VideoSource) -> Self {
        let info = source.info;
        let pixels = (info.w as usize * info.h as usize).max(1);
        // A HAP frame is at most one byte per pixel, plus half for a separate alpha plane.
        let bytes = if source.is_hap() { pixels * 3 / 2 } else { pixels * 4 };
        let fit = |budget: usize, range: std::ops::RangeInclusive<usize>| {
            (budget / bytes).clamp(*range.start(), *range.end())
        };
        Self {
            source,
            cursor_s: None,
            ping_pong: false,
            switches: 0,
            pending: None,
            forward_to: None,
            tail: VecDeque::new(),
            pool: Vec::new(),
            chunk: fit(CHUNK_BYTES, CHUNK_FRAMES),
            ahead: fit(AHEAD_BYTES, AHEAD_FRAMES),
            stride: 1,
            made_chunk: None,
        }
    }

    fn duration(&self) -> f64 {
        self.source.info.duration_s
    }

    /// The pass over the clip that playback time `at_s` is in, and how far into it.
    fn pass(&self, at_s: f64) -> (f64, f64) {
        let duration = self.duration();
        let pass = (at_s / duration).floor();
        let into = at_s - pass * duration;
        // Rounding can leave a sliver of a pass that no frame covers.
        if duration - into <= 1e-6 {
            (pass + 1.0, 0.0)
        } else {
            (pass, into.max(0.0))
        }
    }

    fn reversed(&self, pass: f64, ping_pong: bool) -> bool {
        ping_pong && pass.rem_euclid(2.0) >= 1.0
    }

    /// Whether to decode now, given what is still queued.
    fn wants_more(&self, want: Want, queue: &VecDeque<Due>) -> bool {
        let next = self.cursor_s.unwrap_or(want.at_s).max(want.at_s);
        let limit = if self.reversed(self.pass(next).0, want.ping_pong) {
            self.chunk + 1
        } else {
            self.ahead
        };
        queue.len() < limit
    }

    /// Append the next stretch of pictures to `made`. `stop` abandons a long decode.
    fn produce(
        &mut self,
        want: Want,
        made: &mut Vec<Due>,
        stop: impl Fn() -> bool,
    ) -> Result<(), VideoError> {
        if (self.ping_pong, self.switches) != (want.ping_pong, want.switches) {
            (self.ping_pong, self.switches) = (want.ping_pong, want.switches);
            self.restart();
        }
        // Pictures already overdue are skipped, not decoded.
        let from_s = self.cursor_s.unwrap_or(want.at_s).max(want.at_s);
        let (pass, into) = self.pass(from_s);
        if self.reversed(pass, want.ping_pong) {
            self.reverse(from_s, pass, into, made, stop)
        } else {
            self.forward(from_s, pass, into, made, stop)
        }
    }

    /// One picture of a forward pass.
    fn forward(
        &mut self,
        from_s: f64,
        pass: f64,
        into: f64,
        made: &mut Vec<Due>,
        stop: impl Fn() -> bool,
    ) -> Result<(), VideoError> {
        let duration = self.duration();
        let follows = self.pending.is_some()
            && self
                .forward_to
                .is_some_and(|at| into + EPSILON_S >= at && self.reads_on(at, into));
        if !follows {
            self.tail.clear();
            self.position(into)?;
        }
        while let Some((pts_s, sample)) = self.pending.take() {
            if stop() {
                break;
            }
            self.pending = self.source.decoder.step()?;
            let end_s = self.pending.as_ref().map_or(duration, |next| next.0).min(duration);
            if end_s <= into + EPSILON_S && self.pending.is_some() {
                // The tail has to be whole to be played backwards.
                self.tail.clear();
                continue;
            }
            let frame = self.fetch(pts_s, &sample)?;
            made.push(Due {
                from_s,
                frame: Arc::clone(&frame),
            });
            if self.ping_pong {
                self.tail.push_back(Piece { pts_s, end_s, frame });
                if self.tail.len() > self.chunk {
                    self.tail.pop_front();
                }
            }
            let ended = self.pending.is_none();
            self.forward_to = (!ended).then_some(end_s);
            self.cursor_s = Some((pass + if ended { 1.0 } else { end_s / duration }) * duration);
            return Ok(());
        }
        self.restart();
        Ok(())
    }

    /// One chunk of a reverse pass, `into` seconds after it turned at the end of the clip.
    fn reverse(
        &mut self,
        from_s: f64,
        pass: f64,
        into: f64,
        made: &mut Vec<Due>,
        stop: impl Fn() -> bool,
    ) -> Result<(), VideoError> {
        let turn_s = (pass + 1.0) * self.duration();
        let top = self.duration() - into;
        let mut pieces = std::mem::take(&mut self.tail);
        if into > EPSILON_S || pieces.back().is_none_or(|last| last.end_s < self.duration()) {
            pieces.clear();
        }
        if pieces.is_empty() {
            self.forward_to = None;
            let span = (self.chunk * self.stride) as f64 * self.source.frame_dt();
            let bottom = (top - span).max(0.0);
            self.position(bottom)?;
            let (mut kept, mut whole) = (0usize, true);
            while let Some((pts_s, sample)) = self.pending.take() {
                if stop() {
                    self.restart();
                    return Ok(());
                }
                self.pending = self.source.decoder.step()?;
                let end_s = self.pending.as_ref().map_or(top, |next| next.0).min(top);
                if end_s <= bottom + EPSILON_S && self.pending.is_some() {
                    continue;
                }
                if kept.is_multiple_of(self.stride) || pieces.is_empty() {
                    let frame = self.fetch(pts_s, &sample)?;
                    pieces.push_back(Piece { pts_s, end_s, frame });
                } else if let Some(last) = pieces.back_mut() {
                    last.end_s = end_s;
                }
                kept += 1;
                if pieces.len() > self.chunk {
                    let first = pieces.pop_front().map(|piece| piece.frame);
                    self.recycle(first);
                    whole = false;
                }
                if end_s >= top - EPSILON_S {
                    break;
                }
            }
            if whole && let Some(first) = pieces.front_mut() {
                // Nothing comes before a clip's first picture, however late it is: it also
                // covers what is before it.
                first.pts_s = first.pts_s.min(bottom);
            }
            self.pending = None;
        }
        let Some(first) = pieces.front() else {
            self.restart();
            return Ok(());
        };
        let next_s = turn_s - first.pts_s.max(0.0);
        for (index, piece) in pieces.into_iter().rev().enumerate() {
            made.push(Due {
                from_s: if index == 0 { from_s } else { turn_s - piece.end_s },
                frame: piece.frame,
            });
        }
        self.made_chunk = Some((from_s, next_s));
        self.cursor_s = Some(next_s.max(from_s + EPSILON_S));
        Ok(())
    }

    /// After a chunk: was it in time? Late chunks get coarser, early ones finer again.
    fn note_pace(&mut self, now_s: f64) {
        let Some((from_s, until_s)) = self.made_chunk.take() else {
            return;
        };
        if now_s > from_s + self.source.frame_dt() {
            // One chunk late by its own length needs twice the pace, not one step more.
            let behind = (now_s - from_s) / (until_s - from_s).max(EPSILON_S);
            self.stride = (self.stride + behind.ceil() as usize).min(MAX_STRIDE);
        } else if from_s - now_s > (until_s - from_s) * 0.6 {
            self.stride = (self.stride - 1).max(1);
        }
    }

    /// Whether reading on from clip time `at` is the way to reach `to`, rather than a seek.
    fn reads_on(&self, at: f64, to: f64) -> bool {
        to <= at + SEEK_FORWARD_S || self.source.first_key_s.is_some_and(|key| to < key)
    }

    /// Put a frame at or before clip time `t` in `pending`.
    fn position(&mut self, t: f64) -> Result<(), VideoError> {
        // Before the first keyframe only a seek to exactly 0 finds anything (see `next_move`).
        let known = self.source.first_key_s.is_some_and(|key| t + EPSILON_S < key);
        let target = if known { 0.0 } else { t };
        self.source.decoder.seek(target)?;
        self.pending = self.source.decoder.step()?;
        let landed = self.pending.as_ref().map(|frame| frame.0);
        if target > EPSILON_S && landed.is_none_or(|pts| pts > t + self.source.landing_slack(t)) {
            // Never later than known: a seek can overshoot in the middle of a clip too.
            let known_s = self.source.first_key_s.unwrap_or(f64::INFINITY);
            self.source.first_key_s = landed.map(|pts| pts.min(known_s)).or(self.source.first_key_s);
            self.source.decoder.seek(0.0)?;
            self.pending = self.source.decoder.step()?;
        }
        if self.pending.is_none() {
            return Err(VideoError::Decode("the clip has no pictures".into()));
        }
        Ok(())
    }

    /// Copy a picture out of the decoder.
    fn fetch(&mut self, pts_s: f64, sample: &Sample) -> Result<Arc<VideoFrame>, VideoError> {
        let mut frame = self.pool.pop().unwrap_or_default();
        (frame.w, frame.h) = (self.source.info.w, self.source.info.h);
        frame.pts_s = pts_s;
        self.source.decoder.fetch(sample, &mut frame)?;
        Ok(Arc::new(frame))
    }

    /// Take back the buffers nobody shows any more.
    fn recycle(&mut self, frames: impl IntoIterator<Item = Arc<VideoFrame>>) {
        for frame in frames {
            if self.pool.len() < self.chunk
                && let Ok(frame) = Arc::try_unwrap(frame)
            {
                self.pool.push(frame);
            }
        }
    }

    /// After an error: find the place again, behind the pictures already handed over.
    fn retry(&mut self) {
        let cursor_s = self.cursor_s;
        self.restart();
        self.cursor_s = cursor_s;
    }

    /// Start over at whatever is asked for next.
    fn restart(&mut self) {
        self.cursor_s = None;
        self.forward_to = None;
        self.made_chunk = None;
        self.tail.clear();
        self.pending = None;
    }

    /// Give the memory back; the decoder stays open.
    fn release(&mut self) {
        self.restart();
        self.pool = Vec::new();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::map_loop_time;
    use crate::seek_tests::{DURATION_S, FPS, clip, late_key_clip};

    /// Play `source` for `seconds` with a decode thread that always keeps up, and give the clip
    /// time asked for and the picture shown.
    fn play(source: VideoSource, from: f64, seconds: f64, ping_pong: bool) -> Vec<(f64, f64)> {
        let mut producer = Producer::new(source);
        let mut queue = VecDeque::new();
        let (mut made, mut seen, mut current) = (Vec::new(), Vec::new(), None);
        for step in 0..(seconds * 45.0) as usize {
            let want = Want {
                at_s: from + step as f64 / 45.0,
                ping_pong,
                switches: 0,
            };
            while producer.wants_more(want, &queue) {
                producer.produce(want, &mut made, || false).expect("decode");
                producer.note_pace(want.at_s);
                queue.extend(made.drain(..));
            }
            while queue.front().is_some_and(|due: &Due| due.from_s <= want.at_s + EPSILON_S) {
                current = queue.pop_front().map(|due| due.frame.pts_s);
            }
            assert!(queue.len() <= 2 * producer.chunk + producer.ahead);
            let mapped = map_loop_time(want.at_s, DURATION_S, ping_pong);
            seen.push((mapped, current.expect("a picture")));
        }
        seen
    }

    fn assert_on_time(seen: &[(f64, f64)]) {
        for (mapped, shown) in seen {
            // Two periods where a file skips a timestamp, and one more at a reverse's far edge.
            assert!((shown - mapped).abs() < 2.1 / FPS, "pts {shown} at {mapped}");
        }
    }

    #[test]
    fn loops_and_ping_pongs_show_the_right_picture_throughout() {
        for ping_pong in [false, true] {
            // Regular keyframes, one keyframe in all, and none flagged before 8 s.
            for source in [clip(&[0, 100, 200, 300, 400], None), clip(&[0], None), late_key_clip()] {
                assert_on_time(&play(source, 0.0, 4.5 * DURATION_S, ping_pong));
            }
        }
    }

    #[test]
    fn playback_can_start_anywhere() {
        for from in [3.21, 19.99, 20.0, 26.4, 39.999, 41.7] {
            assert_on_time(&play(late_key_clip(), from, 5.0, true));
        }
    }

    #[test]
    fn a_turn_at_the_end_needs_no_decoding() {
        let mut producer = Producer::new(clip(&[0], None));
        let mut made = Vec::new();
        let at = |at_s| Want {
            at_s,
            ping_pong: true,
            switches: 0,
        };
        while producer.cursor_s.is_none_or(|next| next < DURATION_S - 1e-6) {
            producer.produce(at(10.0), &mut made, || false).expect("decode");
        }
        let reads = crate::seek_tests::work(&mut producer.source).1;
        assert!(reads > 0);
        made.clear();
        producer.produce(at(DURATION_S), &mut made, || false).expect("turn");
        assert_eq!(crate::seek_tests::work(&mut producer.source), (0, 0));
        assert_eq!(made.len(), producer.chunk);
    }

    #[test]
    fn a_reverse_that_is_late_gets_coarser_and_recovers() {
        let mut producer = Producer::new(clip(&[0], None));
        producer.made_chunk = Some((10.0, 12.0));
        producer.note_pace(11.0);
        assert_eq!(producer.stride, 2);
        producer.made_chunk = Some((10.0, 12.0));
        producer.note_pace(9.5);
        assert_eq!(producer.stride, 2, "just in time stays as it is");
        producer.made_chunk = Some((10.0, 12.0));
        producer.note_pace(8.0);
        assert_eq!(producer.stride, 1);

        // Coarser chunks still cover their whole stretch, in order.
        producer.stride = 3;
        producer.chunk = 10;
        let mut made = Vec::new();
        let want = Want {
            at_s: DURATION_S + 5.0,
            ping_pong: true,
            switches: 0,
        };
        producer.produce(want, &mut made, || false).expect("decode");
        assert_eq!(made.len(), 10);
        assert!(made.windows(2).all(|pair| pair[0].from_s < pair[1].from_s));
        for due in &made[1..] {
            let mapped = map_loop_time(due.from_s, DURATION_S, true);
            assert!((mapped - due.frame.pts_s - 3.0 / FPS).abs() < 1e-6);
        }
        let covered = producer.cursor_s.expect("a cursor") - want.at_s;
        assert!((covered - 30.0 / FPS).abs() < 2.0 / FPS, "{covered} s");
    }

    #[test]
    fn a_late_first_picture_covers_the_start_without_spinning() {
        let mut source = clip(&[0], None);
        crate::seek_tests::drop_before(&mut source, 5.0);
        let mut producer = Producer::new(source);
        let mut made = Vec::new();
        let mut calls = 0;
        while producer.cursor_s.is_none_or(|next| next < 2.0 * DURATION_S - 1e-6) {
            let at_s = producer.cursor_s.unwrap_or(2.0 * DURATION_S - 8.0);
            let want = Want {
                at_s,
                ping_pong: true,
                switches: 0,
            };
            producer.produce(want, &mut made, || false).expect("decode");
            calls += 1;
            assert!(calls < 60, "stuck at {at_s}");
        }
        assert_eq!(made.last().map(|due| due.frame.pts_s), Some(5.0));
    }

    #[test]
    fn a_tail_with_skipped_pictures_is_not_played_backwards() {
        let mut producer = Producer::new(clip(&[0], None));
        let mut made = Vec::new();
        let at = |at_s| Want {
            at_s,
            ping_pong: true,
            switches: 0,
        };
        for at_s in [DURATION_S - 1.0, DURATION_S - 0.9, DURATION_S - 0.3] {
            producer.produce(at(at_s), &mut made, || false).expect("decode");
        }
        while producer.cursor_s.is_none_or(|next| next < DURATION_S - 1e-6) {
            producer.produce(at(DURATION_S - 0.3), &mut made, || false).expect("decode");
        }
        made.clear();
        while producer.cursor_s.is_none_or(|next| next < DURATION_S + 1.0) {
            producer.produce(at(DURATION_S), &mut made, || false).expect("decode");
        }
        assert!(made.windows(2).all(|pair| pair[1].from_s - pair[0].from_s < 2.0 / FPS));
    }

    #[test]
    fn switching_ping_pong_twice_starts_over() {
        let mut producer = Producer::new(clip(&[0], None));
        let mut made = Vec::new();
        for switches in [0, 2] {
            made.clear();
            let want = Want {
                at_s: DURATION_S + 5.0,
                ping_pong: true,
                switches,
            };
            producer.produce(want, &mut made, || false).expect("decode");
            assert_eq!(made[0].from_s, want.at_s, "{switches} switches");
        }
    }

    #[test]
    fn a_stopped_decode_starts_over_cleanly() {
        let mut producer = Producer::new(clip(&[0], None));
        let mut made = Vec::new();
        let want = Want {
            at_s: DURATION_S + 5.0,
            ping_pong: true,
            switches: 0,
        };
        producer.produce(want, &mut made, || true).expect("stopped");
        assert!(made.is_empty() && producer.cursor_s.is_none());
        producer.produce(want, &mut made, || false).expect("decode");
        assert!((made[0].frame.pts_s - 15.0).abs() < 2.0 / FPS);
    }

    fn fixture() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/clip.mp4")
    }

    fn wait_for(player: &mut VideoPlayer, t_s: f64, ping_pong: bool) -> Option<VideoFrame> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if let Some(frame) = player.frame_at(t_s, ping_pong) {
                return Some(frame.clone());
            }
            if player.failed() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no picture in 10 s");
    }

    #[test]
    fn a_player_shows_what_the_source_shows() {
        let mut player = VideoPlayer::open(fixture()).expect("a thread");
        let first = wait_for(&mut player, 0.0, false).expect("a picture");
        let mut source = VideoSource::open(fixture()).expect("open");
        assert_eq!(Some(&first), source.frame_at(0.0));
        assert!(player.take_error().is_none());
    }

    #[test]
    fn a_file_that_cannot_be_opened_is_reported_once() {
        let mut player = VideoPlayer::open("no-such-clip.mp4").expect("a thread");
        assert!(wait_for(&mut player, 0.0, false).is_none());
        assert!(matches!(player.take_error(), Some(VideoError::NotFound(_))));
        assert!(player.take_error().is_none() && player.failed());
    }
}
