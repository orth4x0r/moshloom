//! The house clock: bars for Autopilot when nobody gives it any.
//!
//! Autopilot changes scenes on bar lines and phrases, and those come from Live's transport or from
//! the tempo tracker. With Live stopped, the plugin gone, or music with no beat to track, there are
//! none, and the picture used to stay as it was until somebody touched the app. The house clock
//! keeps counting from the last real position at the last real tempo, and gives way as soon as
//! there is a real grid again.

use std::time::Instant;

use mosh_core::{AnalysisFrame, EventFlags};

/// Quarter notes to a bar and bars to a phrase, as the tempo tracker counts them.
const BAR_BEATS: i64 = 4;
const PHRASE_BARS: i64 = 8;
/// The tempo before there has been one.
const DEFAULT_BPM: f32 = 120.0;
/// How long the last real level is believed. After that the level follows how loud the room is:
/// the analysis decides it from closed bars, and without a grid no bar closes.
const LEVEL_HOLD_S: f32 = 8.0;
/// Loudness (dB) at which the level turns 2 and 3. Never 4: a peak needs a drop, and a drop needs
/// a beat.
const LEVEL_DB: [f32; 2] = [-32.0, -20.0];
/// The longest step one frame may take, so a stalled render thread does not skip a phrase.
const MAX_STEP_S: f64 = 0.25;

/// The clock and what it last heard from a real one.
#[derive(Clone, Debug)]
pub struct HouseClock {
    ppq: f64,
    bpm: f32,
    level: u8,
    last_tick: Option<Instant>,
    /// Seconds since the last real grid; zero while there is one.
    alone_s: f32,
}

impl Default for HouseClock {
    fn default() -> Self {
        HouseClock {
            ppq: 0.0,
            bpm: DEFAULT_BPM,
            level: 1,
            last_tick: None,
            alone_s: 0.0,
        }
    }
}

impl HouseClock {
    /// A real grid drove this frame: remember where it is.
    pub fn follow(&mut self, analysis: &AnalysisFrame, now: Instant) {
        self.ppq = analysis.ppq;
        if (40.0..=240.0).contains(&analysis.tempo_bpm) {
            self.bpm = analysis.tempo_bpm;
        }
        self.level = analysis.level.clamp(1, 4);
        self.last_tick = Some(now);
        self.alone_s = 0.0;
    }

    /// No grid: write this clock's position, beat events and level into the frame. `playing` and
    /// `source` stay as they are, because they say what was heard.
    pub fn carry(&mut self, analysis: &mut AnalysisFrame, now: Instant) {
        let dt = self.last_tick.map_or(0.0, |prev| {
            now.saturating_duration_since(prev).as_secs_f64().min(MAX_STEP_S)
        });
        self.last_tick = Some(now);
        self.alone_s += dt as f32;
        let before = self.ppq.floor() as i64;
        self.ppq += dt * f64::from(self.bpm) / 60.0;

        let beat = self.ppq.floor() as i64;
        let bar = beat.div_euclid(BAR_BEATS);
        let bar_before = before.div_euclid(BAR_BEATS);
        analysis.tempo_bpm = self.bpm;
        analysis.ppq = self.ppq;
        analysis.beat_index = beat;
        analysis.bar_index = bar;
        analysis.beat_phase = self.ppq.rem_euclid(1.0) as f32;
        analysis.bar_phase = (self.ppq.rem_euclid(BAR_BEATS as f64) / BAR_BEATS as f64) as f32;
        analysis
            .events
            .remove(EventFlags::BEAT | EventFlags::BAR | EventFlags::PHRASE);
        if beat > before {
            analysis.events |= EventFlags::BEAT;
        }
        if bar > bar_before {
            analysis.events |= EventFlags::BAR;
            if self.alone_s > LEVEL_HOLD_S {
                let wanted = level_for(analysis.loudness_db);
                self.level = match wanted.cmp(&self.level) {
                    std::cmp::Ordering::Greater => self.level + 1,
                    std::cmp::Ordering::Less => self.level - 1,
                    std::cmp::Ordering::Equal => self.level,
                };
            }
        }
        if bar.div_euclid(PHRASE_BARS) > bar_before.div_euclid(PHRASE_BARS) {
            analysis.events |= EventFlags::PHRASE;
        }
        analysis.level = self.level;
    }

    /// Nothing is playing: keep the position without moving, so the next real frame or the next
    /// sound does not find a clock that ran through the pause.
    pub fn rest(&mut self, analysis: &mut AnalysisFrame, now: Instant) {
        self.last_tick = Some(now);
        self.level = 1;
        analysis.level = 1;
        analysis.ppq = self.ppq;
    }
}

fn level_for(loudness_db: f32) -> u8 {
    1 + LEVEL_DB.iter().filter(|&&db| loudness_db >= db).count() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn real(ppq: f64, level: u8) -> AnalysisFrame {
        AnalysisFrame { ppq, tempo_bpm: 120.0, playing: true, level, ..AnalysisFrame::default() }
    }

    #[test]
    fn it_goes_on_from_the_last_real_position() {
        let start = Instant::now();
        let mut clock = HouseClock::default();
        clock.follow(&real(30.0, 3), start);
        let mut events = EventFlags::empty();
        let mut frame = AnalysisFrame::default();
        for i in 1..=125u64 {
            frame = AnalysisFrame { loudness_db: -12.0, ..AnalysisFrame::default() };
            clock.carry(&mut frame, start + Duration::from_millis(16 * i));
            events |= frame.events;
        }
        // Two seconds at 120 BPM are four beats, over the bar line and the phrase line at 32.
        assert!((frame.ppq - 34.0).abs() < 1e-6, "ppq {}", frame.ppq);
        assert_eq!(frame.bar_index, 8);
        assert_eq!(frame.level, 3, "the level holds through a short gap");
        assert!(events.contains(EventFlags::BEAT | EventFlags::BAR | EventFlags::PHRASE));
    }

    #[test]
    fn after_a_while_the_level_follows_the_loudness_one_step_a_bar() {
        let start = Instant::now();
        let mut clock = HouseClock::default();
        clock.follow(&real(0.0, 4), start);
        let mut levels = vec![4];
        for i in 1..=2_000u64 {
            let mut frame = AnalysisFrame { loudness_db: -40.0, ..AnalysisFrame::default() };
            clock.carry(&mut frame, start + Duration::from_millis(16 * i));
            if levels.last() != Some(&frame.level) {
                levels.push(frame.level);
            }
        }
        assert_eq!(levels, vec![4, 3, 2, 1]);
    }
}
