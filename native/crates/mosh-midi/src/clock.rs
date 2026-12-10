//! External MIDI Clock (`0xF8`) + Start/Continue/Stop/SPP (`0xFA`/`0xFB`/`0xFC`/`0xF2`) decoder.
//!
//! When visuals are synced to a CDJ, hardware groovebox, modular rig, or a second machine via
//! MIDI without the Ableton VST3 bridge, incoming 24-PPQN MIDI Clock ticks drive BPM, phase, and
//! beat/bar/phrase boundaries with trimmed-mean jitter rejection and smooth sub-tick interpolation.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Standard MIDI Clock resolution (24 pulses per quarter note / beat).
pub const PULSES_PER_QUARTER: f64 = 24.0;

/// How long after the last clock message the sync state expires back to audio/manual fallback.
pub const CLOCK_TIMEOUT: Duration = Duration::from_millis(1500);

const MAX_INTERVALS: usize = 24;
const MIN_TICK_S: f64 = 1.0 / (300.0 / 60.0 * PULSES_PER_QUARTER);
const MAX_TICK_S: f64 = 1.0 / (20.0 / 60.0 * PULSES_PER_QUARTER);

/// Real-time / system-common MIDI transport message relevant to clock sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiClockEvent {
    Tick,
    Start,
    Continue,
    Stop,
    /// Song Position Pointer in 16th notes (6 MIDI clock ticks per unit).
    SongPosition(u16),
}

/// Live MIDI Clock estimate consumed by `mosh-app` on each video frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiClockSnapshot {
    pub playing: bool,
    pub bpm: f32,
    pub ppq: f64,
}

/// Decode a raw MIDI packet if it is a Clock, Start, Continue, Stop, or Song Position Pointer.
pub fn decode_clock(message: &[u8]) -> Option<MidiClockEvent> {
    let status = *message.first()?;
    match status {
        0xF8 => Some(MidiClockEvent::Tick),
        0xFA => Some(MidiClockEvent::Start),
        0xFB => Some(MidiClockEvent::Continue),
        0xFC => Some(MidiClockEvent::Stop),
        0xF2 if message.len() >= 3 => {
            let lsb = u16::from(message[1] & 0x7F);
            let msb = u16::from(message[2] & 0x7F);
            Some(MidiClockEvent::SongPosition(lsb | (msb << 7)))
        }
        _ => None,
    }
}

/// Stateful 24-PPQN MIDI Clock follower with trimmed-mean BPM estimation and sub-tick interpolation.
#[derive(Clone, Debug, Default)]
pub struct MidiClock {
    playing: bool,
    explicit_stop: bool,
    awaiting_first_tick: bool,
    ticks: u64,
    bpm: Option<f32>,
    last_tick_at: Option<Instant>,
    /// Timestamp of the last playhead-setting event (`Start`, `Continue`, `SongPosition`, or active `Tick`).
    last_step_at: Option<Instant>,
    last_activity_at: Option<Instant>,
    intervals_s: VecDeque<f64>,
}

impl MidiClock {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one decoded MIDI clock or transport message stamped at arrival time `at`.
    pub fn feed(&mut self, event: MidiClockEvent, at: Instant) {
        self.last_activity_at = Some(at);
        match event {
            MidiClockEvent::Start => {
                self.playing = true;
                self.explicit_stop = false;
                self.ticks = 0;
                self.awaiting_first_tick = true;
                self.last_step_at = Some(at);
            }
            MidiClockEvent::Continue => {
                self.playing = true;
                self.explicit_stop = false;
                self.awaiting_first_tick = false;
                self.last_step_at = Some(at);
            }
            MidiClockEvent::Stop => {
                self.playing = false;
                self.explicit_stop = true;
                self.awaiting_first_tick = false;
                self.last_step_at = Some(at);
            }
            MidiClockEvent::SongPosition(spp) => {
                self.ticks = u64::from(spp) * 6;
                self.awaiting_first_tick = false;
                self.last_step_at = Some(at);
            }
            MidiClockEvent::Tick => {
                if let Some(prev) = self.last_tick_at {
                    let dt = at.saturating_duration_since(prev).as_secs_f64();
                    if (MIN_TICK_S..=MAX_TICK_S).contains(&dt) {
                        if self.intervals_s.len() >= MAX_INTERVALS {
                            self.intervals_s.pop_front();
                        }
                        self.intervals_s.push_back(dt);
                        if let Some(avg_dt) = trimmed_mean_dt(&self.intervals_s) {
                            let raw_bpm = (60.0 / (avg_dt * PULSES_PER_QUARTER)) as f32;
                            if raw_bpm.is_finite() {
                                let clamped = raw_bpm.clamp(40.0, 240.0);
                                let next_bpm = match self.bpm {
                                    Some(prev_bpm) => prev_bpm * 0.65 + clamped * 0.35,
                                    None => clamped,
                                };
                                self.bpm = Some(next_bpm.clamp(40.0, 240.0));
                            }
                        }
                    } else if dt > MAX_TICK_S {
                        // Long gap between clock bursts: start a fresh interval window.
                        self.intervals_s.clear();
                    }
                }
                self.last_tick_at = Some(at);
                if !self.playing && !self.explicit_stop {
                    self.playing = true;
                }
                if self.awaiting_first_tick {
                    self.awaiting_first_tick = false;
                    self.last_step_at = Some(at);
                } else if self.playing {
                    self.ticks = self.ticks.saturating_add(1);
                    self.last_step_at = Some(at);
                }
            }
        }
    }

    /// Current clock estimate at `now`, or `None` if no active MIDI clock has arrived recently.
    pub fn snapshot(&self, now: Instant) -> Option<MidiClockSnapshot> {
        let last = self.last_activity_at?;
        if now.saturating_duration_since(last) > CLOCK_TIMEOUT {
            return None;
        }
        let bpm = self.bpm?;
        let base_ppq = self.ticks as f64 / PULSES_PER_QUARTER;
        let ppq = if self.playing
            && let Some(last_step) = self.last_step_at
        {
            let frac_beats =
                now.saturating_duration_since(last_step).as_secs_f64() * f64::from(bpm) / 60.0;
            base_ppq + frac_beats.clamp(0.0, 1.0 / PULSES_PER_QUARTER)
        } else {
            base_ppq
        };
        Some(MidiClockSnapshot {
            playing: self.playing,
            bpm,
            ppq,
        })
    }
}

fn trimmed_mean_dt(intervals: &VecDeque<f64>) -> Option<f64> {
    if intervals.is_empty() {
        return None;
    }
    let mut sorted: Vec<f64> = intervals.iter().copied().collect();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let slice = if sorted.len() >= 8 {
        let trim = sorted.len() / 4;
        &sorted[trim..(sorted.len() - trim)]
    } else {
        &sorted[..]
    };
    let sum: f64 = slice.iter().sum();
    let mean = sum / slice.len() as f64;
    (mean > 0.0).then_some(mean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_clock_realtime_and_spp_messages() {
        assert_eq!(decode_clock(&[0xF8]), Some(MidiClockEvent::Tick));
        assert_eq!(decode_clock(&[0xFA]), Some(MidiClockEvent::Start));
        assert_eq!(decode_clock(&[0xFB]), Some(MidiClockEvent::Continue));
        assert_eq!(decode_clock(&[0xFC]), Some(MidiClockEvent::Stop));
        assert_eq!(
            decode_clock(&[0xF2, 0x10, 0x01]),
            Some(MidiClockEvent::SongPosition(128 + 16))
        );
        assert_eq!(decode_clock(&[0xF2, 0x10]), None);
        assert_eq!(decode_clock(&[0x90, 0x3C, 0x64]), None);
    }

    #[test]
    fn estimates_120_bpm_with_jitter_and_interpolates_subtick_ppq() {
        let mut clock = MidiClock::new();
        let t0 = Instant::now();
        // 120 BPM => 0.5 s per beat / 24 = 20_833.33 us per tick.
        let base_us: f64 = 500_000.0 / 24.0;
        clock.feed(MidiClockEvent::Start, t0);
        let mut t = t0;
        // Tick 0 lands on beat 0.0 (`awaiting_first_tick`), so 24 intervals (ticks 0..=24) = 1.0 beat.
        for i in 0..=24u64 {
            let jitter_us = match i % 4 {
                0 => -600.0,
                1 => 400.0,
                2 => 300.0,
                _ => -100.0,
            };
            if i > 0 {
                t += Duration::from_micros((base_us + jitter_us) as u64);
            }
            clock.feed(MidiClockEvent::Tick, t);
        }
        let mid_tick = t + Duration::from_millis(10);
        let snap = clock.snapshot(mid_tick).expect("active clock snapshot");
        assert!(snap.playing);
        assert!((snap.bpm - 120.0).abs() < 1.5, "bpm = {}", snap.bpm);
        assert!(snap.ppq > 1.0 && snap.ppq < 1.05, "ppq = {}", snap.ppq);
    }

    #[test]
    fn ticks_only_stream_without_start_runs_and_advances_ppq() {
        let mut clock = MidiClock::new();
        let t0 = Instant::now();
        let tick_dur = Duration::from_micros(20_833);
        clock.feed(MidiClockEvent::Tick, t0);
        clock.feed(MidiClockEvent::Tick, t0 + tick_dur);
        let snap = clock
            .snapshot(t0 + tick_dur)
            .expect("ticks-only stream should sync without Start");
        assert!(snap.playing);
        assert!(snap.ppq > 0.0, "ppq = {}", snap.ppq);

        clock.feed(MidiClockEvent::Tick, t0 + tick_dur * 2);
        let next = clock.snapshot(t0 + tick_dur * 2).expect("advancing ppq");
        assert!(next.playing);
        assert!(next.ppq > snap.ppq, "ppq did not advance: {} -> {}", snap.ppq, next.ppq);
    }

    #[test]
    fn start_first_tick_lands_at_zero_and_explicit_stop_freezes_clock() {
        let mut clock = MidiClock::new();
        let t0 = Instant::now();
        let tick_dur = Duration::from_micros(20_833);
        // Prime BPM estimate first.
        clock.feed(MidiClockEvent::Tick, t0);
        clock.feed(MidiClockEvent::Tick, t0 + tick_dur);

        // Song Position Pointer = 16 sixteenth notes = 4 beats = 96 ticks.
        clock.feed(MidiClockEvent::SongPosition(16), t0 + tick_dur * 2);
        clock.feed(MidiClockEvent::Continue, t0 + tick_dur * 2);
        let resumed = clock.snapshot(t0 + tick_dur * 2).expect("resumed");
        assert!(resumed.playing);
        assert!((resumed.ppq - 4.0).abs() < 1e-6);

        // Start followed by the first Tick must stay at ticks == 0 (ppq == 0.0, not 1/24).
        clock.feed(MidiClockEvent::Start, t0 + tick_dur * 3);
        clock.feed(MidiClockEvent::Tick, t0 + tick_dur * 3);
        let first_tick = clock.snapshot(t0 + tick_dur * 3).expect("restarted at first tick");
        assert!(first_tick.playing);
        assert!(
            first_tick.ppq.abs() < 1e-9,
            "first tick after Start must land at ppq 0.0, got {}",
            first_tick.ppq
        );

        // Second Tick after Start advances to 1/24 beat.
        clock.feed(MidiClockEvent::Tick, t0 + tick_dur * 4);
        let second_tick = clock.snapshot(t0 + tick_dur * 4).expect("second tick");
        assert!(
            (second_tick.ppq - (1.0 / PULSES_PER_QUARTER)).abs() < 1e-9,
            "second tick ppq = {}",
            second_tick.ppq
        );

        // Explicit Stop freezes playing == false even if ticks keep arriving.
        clock.feed(MidiClockEvent::Stop, t0 + tick_dur * 5);
        clock.feed(MidiClockEvent::Tick, t0 + tick_dur * 6);
        clock.feed(MidiClockEvent::Tick, t0 + tick_dur * 7);
        let stopped = clock.snapshot(t0 + tick_dur * 7).expect("stopped clock");
        assert!(!stopped.playing);
        assert!(
            (stopped.ppq - (1.0 / PULSES_PER_QUARTER)).abs() < 1e-9,
            "ticks after explicit Stop must not advance ppq: {}",
            stopped.ppq
        );
    }

    #[test]
    fn clock_times_out_after_inactivity() {
        let mut clock = MidiClock::new();
        let t0 = Instant::now();
        clock.feed(MidiClockEvent::Start, t0);
        clock.feed(MidiClockEvent::Tick, t0 + Duration::from_millis(20));
        clock.feed(MidiClockEvent::Tick, t0 + Duration::from_millis(40));
        assert!(clock.snapshot(t0 + Duration::from_millis(100)).is_some());
        assert!(
            clock
                .snapshot(t0 + CLOCK_TIMEOUT + Duration::from_millis(200))
                .is_none()
        );
    }
}
