//! A whole set with nobody touching the app: synthetic songs with intros, builds, drops and
//! breakdowns go in as audio, and Autopilot has to carry the show, through the gaps between songs,
//! through Live being stopped and started again, and through the plugin dying mid-drop.
//!
//! The clock is simulated (`AppCore::step` takes its `Instant`), so ten minutes of show take
//! seconds. `AUTOPILOT_LOG=1` with `--nocapture` prints one line per scene change and
//! event, which is how the failures these tests pin were found.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use mosh_app::core::{AppCore, AudioSource, Controls, Frame, InputMux, SourceKind, default_project};
use mosh_core::{AudioBlock, EffectKind, EventFlags, Project, Transport};

const RATE: u32 = 48_000;
const BLOCK: usize = 512;
const BPM: f64 = 126.0;

/// What the music is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Part {
    Intro,
    Groove,
    Build,
    Drop,
    Breakdown,
    Outro,
    /// No sound at all.
    Silence,
    /// A sustained chord with no beat.
    Drone,
}

/// One song: 88 bars, just under three minutes at 126 BPM.
const SONG: [(Part, u32); 8] = [
    (Part::Intro, 8),
    (Part::Groove, 16),
    (Part::Build, 8),
    (Part::Drop, 16),
    (Part::Breakdown, 12),
    (Part::Build, 4),
    (Part::Drop, 16),
    (Part::Outro, 8),
];

fn part_at(parts: &[(Part, u32)], bar: f64) -> (Part, f64) {
    let mut start = 0.0;
    for &(part, bars) in parts {
        let end = start + f64::from(bars);
        if bar < end {
            return (part, (bar - start) / f64::from(bars));
        }
        start = end;
    }
    (Part::Silence, 0.0)
}

/// One sample of `part` at `beat` beats into the set, `along` 0..1 through the part.
fn sample(part: Part, along: f64, beat: f64, t: f64, noise: f32) -> f32 {
    use std::f64::consts::TAU;
    let phase = beat.fract();
    let secs = phase * 60.0 / BPM;
    let kick = |gain: f64| {
        let f = 48.0 + 90.0 * (-secs * 38.0).exp();
        gain * (TAU * f * secs).sin() * (-secs * 9.0).exp()
    };
    let bass = |gain: f64| gain * (TAU * 55.0 * t).sin() * (phase * 4.0).min(1.0);
    let hat = |gain: f64| {
        let off = (beat * 2.0).fract() * 30.0 / BPM;
        gain * f64::from(noise) * (-off * 60.0).exp()
    };
    let pad = |gain: f64| {
        gain * ((TAU * 220.0 * t).sin() + (TAU * 277.2 * t).sin() + (TAU * 329.6 * t).sin()) / 3.0
    };
    let out = match part {
        Part::Intro => kick(0.22) + hat(0.04),
        Part::Groove => kick(0.38) + hat(0.10) + bass(0.10),
        Part::Build => {
            // A snare roll that doubles its rate twice, under a riser; the low end is filtered out.
            let rate = if along < 0.5 { 2.0 } else if along < 0.8 { 4.0 } else { 8.0 };
            let off = (beat * rate).fract() * 60.0 / (BPM * rate);
            let n = f64::from(noise);
            (0.12 + 0.12 * along) * n * (-off * 45.0).exp() + 0.05 * along * n + pad(0.06)
        }
        Part::Drop => kick(0.80) + bass(0.32) + hat(0.22) + pad(0.08),
        Part::Breakdown => pad(0.09),
        Part::Outro => kick(0.24 * (1.0 - 0.6 * along)) + hat(0.03),
        Part::Silence => 0.0,
        Part::Drone => pad(0.25),
    };
    out.clamp(-1.0, 1.0) as f32
}

/// What is running on the performer's side, scripted by the tests.
struct Studio {
    /// Seconds of audio produced so far.
    clock: f64,
    samples: u64,
    /// Live's position; it stands still while `playing` is false.
    beat: f64,
    playing: bool,
    /// The Tap plugin is loaded and its heartbeat is fresh.
    plugin: bool,
    /// The PC has a sound card to listen to.
    sound_card: bool,
    parts: Vec<(Part, u32)>,
    /// Sound that does not come from the song (a hardware synth, another program).
    other: Option<Part>,
    seed: u32,
    to_plugin: Vec<AudioBlock>,
    to_loopback: Vec<AudioBlock>,
}

impl Studio {
    fn now_playing(&self) -> (Part, f64) {
        if self.playing {
            part_at(&self.parts, self.beat / 4.0)
        } else {
            (self.other.unwrap_or(Part::Silence), 0.0)
        }
    }

    fn run_until(&mut self, seconds: f64) {
        while self.clock < seconds {
            let start = self.beat;
            let mut samples = Vec::with_capacity(BLOCK);
            for _ in 0..BLOCK {
                let t = self.samples as f64 / f64::from(RATE);
                self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = (self.seed >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
                let (part, along) = self.now_playing();
                let beat = if self.playing { self.beat } else { t * BPM / 60.0 };
                samples.push(sample(part, along, beat, t, noise));
                self.samples += 1;
                if self.playing {
                    self.beat += BPM / 60.0 / f64::from(RATE);
                }
            }
            self.clock = self.samples as f64 / f64::from(RATE);
            let block = |transport| AudioBlock {
                transport,
                sample_rate: RATE,
                channels: 1,
                samples: samples.clone(),
            };
            if self.plugin {
                self.to_plugin.push(block(Some(Transport {
                    tempo_bpm: BPM,
                    ppq: start,
                    bar_start_ppq: (start / 4.0).floor() * 4.0,
                    sig_num: 4,
                    sig_den: 4,
                    playing: self.playing,
                    sample_pos: self.samples as i64,
                })));
            }
            if self.sound_card {
                self.to_loopback.push(block(None));
            }
        }
    }
}

struct Tap(Arc<Mutex<Studio>>);
impl AudioSource for Tap {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        let mut studio = self.0.lock().expect("studio");
        out.append(&mut studio.to_plugin);
        studio.plugin
    }
    fn label(&self) -> &'static str {
        "plugin"
    }
}

struct Speakers(Arc<Mutex<Studio>>);
impl AudioSource for Speakers {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        out.append(&mut self.0.lock().expect("studio").to_loopback);
        true
    }
    fn label(&self) -> &'static str {
        "loopback"
    }
}

/// What the audience would have seen in one frame.
#[derive(Clone, Debug)]
struct Shot {
    t: f64,
    part: Part,
    bar: f64,
    source: SourceKind,
    ppq: f64,
    level: u8,
    clip: Option<u32>,
    energy: f32,
    mosh: f32,
    events: EventFlags,
}

/// The app and the studio, on one simulated clock.
struct Set {
    studio: Arc<Mutex<Studio>>,
    core: AppCore,
    start: Instant,
    t: f64,
    shots: Vec<Shot>,
    log: bool,
}

impl Set {
    fn new(project: Project, parts: &[(Part, u32)]) -> Set {
        let studio = Arc::new(Mutex::new(Studio {
            clock: 0.0,
            samples: 0,
            beat: 0.0,
            playing: true,
            plugin: true,
            sound_card: true,
            parts: parts.to_vec(),
            other: None,
            seed: 7,
            to_plugin: Vec::new(),
            to_loopback: Vec::new(),
        }));
        let mux = InputMux::new(
            Some(Box::new(Tap(studio.clone()))),
            Some(Box::new(Speakers(studio.clone()))),
        );
        Set {
            studio,
            core: AppCore::new(project, mux, Controls::new(Vec::new())),
            start: Instant::now(),
            t: 0.0,
            shots: Vec::new(),
            log: std::env::var_os("AUTOPILOT_LOG").is_some(),
        }
    }

    fn studio(&self, change: impl FnOnce(&mut Studio)) {
        change(&mut self.studio.lock().expect("studio"));
    }

    /// Play for `seconds` at 60 frames a second and return the index of the first new shot.
    fn play(&mut self, seconds: f64) -> usize {
        let first = self.shots.len();
        let end = self.t + seconds;
        while self.t < end {
            self.t += 1.0 / 60.0;
            let (part, bar) = {
                let mut studio = self.studio.lock().expect("studio");
                studio.run_until(self.t);
                (studio.now_playing().0, studio.beat / 4.0)
            };
            let frame = self.core.step(self.start + Duration::from_secs_f64(self.t));
            let shot = shot(self.t, part, bar, &frame);
            if self.log {
                self.print(&shot);
            }
            self.shots.push(shot);
        }
        first
    }

    fn bars(&mut self, bars: f64) -> usize {
        self.play(bars * 240.0 / BPM)
    }

    fn print(&self, shot: &Shot) {
        let last = self.shots.last();
        let changed = last.is_none_or(|l| {
            l.clip != shot.clip
                || l.part != shot.part
                || l.source != shot.source
                || l.level != shot.level
        });
        let events = shot.events - (EventFlags::BEAT | EventFlags::BAR);
        if changed || !events.is_empty() {
            println!(
                "{:7.2}s bar {:6.2} {:<9} {:<8} ppq {:8.2} L{} clip {:>3?} energy {:.2} mosh {:.2} {:?}",
                shot.t,
                shot.bar,
                format!("{:?}", shot.part),
                shot.source.label(),
                shot.ppq,
                shot.level,
                shot.clip.unwrap_or(0),
                shot.energy,
                shot.mosh,
                events
            );
        }
    }
}

fn shot(t: f64, part: Part, bar: f64, frame: &Frame) -> Shot {
    let layer = &frame.plan.layers[0];
    Shot {
        t,
        part,
        bar,
        source: frame.source,
        ppq: frame.analysis.ppq,
        level: frame.analysis.level,
        clip: layer.clip,
        energy: layer
            .visualizer
            .as_deref()
            .and_then(mosh_show::energy::scene_energy)
            .unwrap_or(0.0),
        mosh: layer
            .effects
            .iter()
            .filter(|slot| slot.kind == EffectKind::Mosh)
            .map(|slot| slot.amount)
            .fold(0.0, f32::max),
        events: frame.analysis.events,
    }
}

/// Moments the first layer changed its clip.
fn changes(shots: &[Shot]) -> Vec<f64> {
    shots
        .windows(2)
        .filter(|pair| pair[0].clip != pair[1].clip)
        .map(|pair| pair[1].t)
        .collect()
}

/// The longest stretch with the same clip, in seconds.
fn longest_hold(shots: &[Shot]) -> f64 {
    let (Some(first), Some(last)) = (shots.first(), shots.last()) else {
        return 0.0;
    };
    let mut marks = vec![first.t];
    marks.extend(changes(shots));
    marks.push(last.t);
    marks.windows(2).map(|pair| pair[1] - pair[0]).fold(0.0, f64::max)
}

const PEAK: f32 = 0.70;

#[test]
fn a_song_is_carried_from_the_intro_to_the_outro() {
    let mut set = Set::new(default_project(), &SONG);
    set.bars(88.0);
    let shots = &set.shots;

    assert!(shots[1..].iter().all(|s| s.clip.is_some()), "a frame with no picture");
    let count = changes(shots).len();
    assert!((6..=24).contains(&count), "{count} scene changes in three minutes");
    // Sixteen bars, and up to eight more while a build holds the change back.
    assert!(longest_hold(shots) < 48.0, "{:.0} s on one scene", longest_hold(shots));
    // No flicker: nothing replaces a scene within a bar.
    let times = changes(shots);
    assert!(times.windows(2).all(|w| w[1] - w[0] > 1.8), "{times:?}");

    for start in [32.0, 64.0] {
        let drop = shots.iter().position(|s| s.bar >= start + 1.0).expect("the drop");
        assert!(shots[drop].energy >= PEAK, "bar {start}: a calm scene on the drop");
        assert!(shots[drop].mosh >= 0.85, "bar {start}: mosh {}", shots[drop].mosh);
    }
    let calm = shots.iter().find(|s| s.bar >= 54.0).expect("the breakdown");
    assert!(calm.energy <= 0.56 && calm.mosh < 0.2, "{calm:?}");
}

#[test]
fn the_next_song_from_bar_1_has_its_drops() {
    let mut set = Set::new(default_project(), &SONG);
    set.bars(88.0);
    set.studio(|s| s.playing = false);
    let gap = set.play(20.0);
    set.studio(|s| {
        s.beat = 0.0;
        s.playing = true;
    });
    let second = set.bars(70.0);

    // Between the songs: a calm scene that no longer pulses, never a frozen peak and never black.
    let resting = &set.shots[gap + 8 * 60..second];
    assert!(resting.iter().all(|s| s.clip.is_some() && s.energy <= 0.45), "{:?}", resting[0]);
    assert!(resting.iter().all(|s| s.mosh == 0.0 && s.level == 1));

    let song = &set.shots[second..];
    let drops: Vec<f64> = song
        .iter()
        .filter(|s| s.events.contains(EventFlags::DROP))
        .map(|s| s.bar)
        .collect();
    for start in [32.0, 64.0] {
        assert!(
            drops.iter().any(|&bar| (start..start + 1.0).contains(&bar)),
            "no drop at bar {start}: {drops:?}"
        );
    }
    assert_eq!(
        song.iter().filter(|s| s.events.contains(EventFlags::SONG_START)).count(),
        1,
        "one song, one start"
    );
}

#[test]
fn the_plugin_dying_in_a_drop_does_not_show() {
    let mut set = Set::new(default_project(), &SONG);
    set.bars(35.0);
    let level = set.shots.last().expect("shots").level;
    set.studio(|s| s.plugin = false);
    let gone = set.bars(12.0);
    set.studio(|s| s.plugin = true);
    let back = set.bars(20.0);

    let shots = &set.shots;
    assert_eq!(shots[back - 1].source, SourceKind::Loopback);
    assert_eq!(shots[back].source, SourceKind::Plugin);
    // The beat never stops: at 126 BPM no half second goes by without one ...
    for window in shots[gone..].windows(60) {
        assert!(
            window.iter().any(|s| s.events.contains(EventFlags::BEAT)),
            "a second without a beat at {:.2} s",
            window[0].t
        );
    }
    // ... and the picture stays where the music is.
    assert!(shots[gone..back].iter().all(|s| s.level + 1 >= level), "fell from level {level}");
    // Back on Live's own bars, with the next breakdown and drop where they belong.
    let last = shots.last().expect("shots");
    assert!((last.ppq / 4.0 - last.bar).abs() < 0.05, "ppq {} at bar {}", last.ppq, last.bar);
    assert!(shots[back..].iter().any(|s| s.events.contains(EventFlags::DROP) && s.bar >= 64.0));
}

#[test]
fn live_crashing_ends_in_a_calm_picture_and_comes_back() {
    let mut set = Set::new(default_project(), &SONG);
    set.bars(35.0);
    // Live is gone and so is its sound; with an ASIO card the loopback never had any.
    set.studio(|s| {
        s.plugin = false;
        s.playing = false;
        s.sound_card = false;
    });
    let crash = set.play(60.0);
    let calm = &set.shots[crash + 10 * 60..];
    assert!(calm.iter().all(|s| s.clip.is_some() && s.energy <= 0.45 && s.mosh == 0.0));
    assert!(longest_hold(calm) < 50.0, "the calm picture is stuck too");

    set.studio(|s| {
        s.plugin = true;
        s.playing = true;
        s.beat = 0.0;
    });
    let restarted = set.bars(34.0);
    let drop = set.shots[restarted..].iter().find(|s| s.events.contains(EventFlags::DROP) && s.bar >= 32.0);
    assert!(drop.is_some(), "no drop after Live came back");
}

#[test]
fn sound_without_a_beat_still_moves_the_show() {
    let mut set = Set::new(default_project(), &SONG);
    set.studio(|s| {
        s.playing = false;
        s.other = Some(Part::Drone);
    });
    set.play(70.0);
    assert!(changes(&set.shots).len() >= 3, "{:?}", changes(&set.shots));
    assert!(longest_hold(&set.shots) < 35.0);
}

/// Live is stopped but a deck or a synth plays through it: the beat comes from the sound.
#[test]
fn a_beat_with_live_stopped_is_followed() {
    let mut set = Set::new(default_project(), &SONG);
    set.studio(|s| {
        s.playing = false;
        s.other = Some(Part::Groove);
    });
    set.play(20.0);
    let locked = &set.shots[12 * 60..];
    let beats = locked.iter().filter(|s| s.events.contains(EventFlags::BEAT)).count();
    // Eight seconds at 126 BPM are 16.8 beats.
    assert!((16..=18).contains(&beats), "{beats} beats in 8 s");
    assert!(set.core.step(set.start + Duration::from_secs_f64(set.t + 0.016)).analysis.playing);
}

/// Two hours without a hand on it. Run with `--ignored`; it takes some minutes.
#[test]
#[ignore = "two hours of simulated audio"]
fn a_two_hour_set() {
    let mut set = Set::new(default_project(), &SONG);
    let mut song = 0;
    while set.t < 2.0 * 3600.0 {
        song += 1;
        set.studio(|s| {
            s.beat = 0.0;
            s.playing = true;
        });
        let start = set.bars(88.0);
        let shots = &set.shots[start..];
        let drops = |from: f64| {
            shots.iter().any(|s| {
                s.events.contains(EventFlags::DROP) && (from..from + 1.0).contains(&s.bar)
            })
        };
        assert!(drops(32.0) && drops(64.0), "song {song}: a drop was missed");
        assert!(longest_hold(shots) < 48.0, "song {song}: {:.0} s", longest_hold(shots));
        // Two songs in three run into the next one; the third is followed by a pause.
        if song % 3 == 0 {
            set.studio(|s| s.playing = false);
            set.play(15.0);
        }
    }
    assert!(song > 35, "{song} songs");

    // Every scene had its turn on the lowest layer.
    let project = default_project();
    for clip in project.session.scenes.iter().filter_map(|row| row.cells[0]) {
        let on = set.shots.iter().filter(|s| s.clip == Some(clip)).count();
        let share = 100.0 * on as f64 / set.shots.len() as f64;
        println!("clip {clip}: {share:.1}%");
        assert!(share > 0.5, "clip {clip} was on {share:.1}% of the set");
    }
}
