//! `AppCore`: one video frame of the live show, minus the pixels.
//!
//! The window shell (`shell.rs`) owns the render thread; this module owns everything that decides
//! *what* is drawn, so all of it is testable with fake inputs and no window:
//!
//! ```text
//! audio source  -> InputMux -> Analyzer (one push per block) -> AnalysisFrame
//! control input -> Controls -> ControlEvent                    \
//! song markers  -> Analyzer::song_start                         > Show::update -> RenderPlan
//! ```
//!
//! Inputs (`Review Focus` items 1 and 4):
//!
//! - The plugin writer is optional and may appear or disappear at any moment, including mid-set.
//!   With no writer the app runs on the WASAPI loopback fallback; a writer that has been quiet for
//!   [`PLUGIN_GRACE`] hands over to the loopback, and the first fresh heartbeat hands back.
//! - Crossing a song marker restarts the intensity history and puts `SONG_START` on that frame's
//!   events, so a quiet intro is judged against itself and not the previous song's drop.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use mosh_analysis::{AnalysisConfig, Analyzer};
use mosh_capture::{CaptureKind, Loopback};
use mosh_core::{
    ArrClip, AudioBlock, AudioModSource, BlendMode, Clip, ClipId, ClipParams, ControlEvent,
    EffectKind, EffectSlot, EventFlags, FollowAction, LaunchQuantize, Layer, MidiBinding,
    MidiEvent, ParamMod, ParamRange, Project, RenderPlan, SceneRow, SessionGrid, ShowMode,
    ShowRole, SongMarker, TransformMotionMode, TransformReact, Transition, TransitionKind,
    TransportSource,
};
use mosh_ipc::IpcReader;
use mosh_show::Show;

use crate::background::{Background, drop_later};
use crate::house::HouseClock;
use crate::monitor::{MonitorInfo, StagePlacement};

/// How long the plugin writer may be silent before the loopback takes over.
///
/// The plugin stops writing when Live is closed, when the plugin is removed, or when Live's audio
/// engine is stopped; all three mean "no more transport", and two seconds is long enough not to
/// flap on a stalled audio callback and short enough that a set does not sit on stale audio.
pub const PLUGIN_GRACE: Duration = Duration::from_secs(2);

/// Below this short-term loudness nothing is playing (the show rests at the same number).
const QUIET_DB: f32 = -50.0;

/// What the loudness meter reads with nothing in it.
const SILENT_DB: f32 = -70.0;

/// With no audio block for this long the analysis is repeating itself.
const STARVED_AFTER: Duration = Duration::from_millis(300);

/// How often a missing plugin writer is looked for again (1 s for snappy Live plug-and-play).
pub const PLUGIN_REOPEN_INTERVAL: Duration = Duration::from_secs(1);

/// How often a missing controller is looked for again.
pub const REOPEN_INTERVAL: Duration = Duration::from_secs(5);

/// How long the Ableton Tap plugin must stream stably before dropping redundant WASAPI loopback.
const LOOPBACK_DROP_AFTER: Duration = Duration::from_secs(2);

/// A writer that has been dead this long is let go, so the plugin can be removed and loaded again
/// mid-set (a fresh writer may publish a fresh region and the old mapping would never see it).
pub const PLUGIN_REOPEN_AFTER: Duration = Duration::from_secs(30);

/// Which input the app is analysing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SourceKind {
    /// Built-in Song Player (`.mp3` / `.wav` file playing directly inside ilanaVisual).
    Song,
    /// The tap plugin's shared memory, with Ableton's transport.
    Plugin,
    /// WASAPI loopback of the render endpoint, with no transport.
    Loopback,
    /// No audio at all (neither a writer nor a capture device): the show keeps drawing.
    #[default]
    Silent,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Song => "song",
            SourceKind::Plugin => "plugin",
            SourceKind::Loopback => "loopback",
            SourceKind::Silent => "silent",
        }
    }
}

/// One audio input.
///
/// `poll` must never block: the render thread calls it once per frame, and the writer / capture
/// thread owns the other side of the ring.
pub trait AudioSource: Send {
    /// Append the blocks that arrived since the last poll. Returns whether this source is alive:
    /// a fresh plugin heartbeat, or a capture thread that is still running.
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool;
    /// A short name for the control window.
    fn label(&self) -> &'static str;
}

/// One control input: the Moshloom Control plugin's MIDI ring, or an APC mini / MIDI controller.
pub trait ControlSource: Send {
    /// Append the events that arrived since the last poll. Never blocks.
    fn poll(&mut self, out: &mut Vec<ControlEvent>);
    /// Poll while optionally capturing one raw MIDI message for MIDI Learn.
    fn poll_learn(
        &mut self,
        out: &mut Vec<ControlEvent>,
        arm_target: &mut Option<ControlEvent>,
    ) -> Option<MidiBinding> {
        let _ = arm_target;
        self.poll(out);
        None
    }
    /// Replace the source's learned MIDI bindings (if this source supports MIDI Learn).
    fn set_midi_learn(&mut self, _bindings: &[MidiBinding]) {}
    fn label(&self) -> &'static str;
    /// True only for a genuine pad controller (e.g. Akai APC mini) that supports grid LEDs.
    fn is_pad_controller(&self) -> bool {
        self.label() == "apc"
    }
    /// Light a pad at `(x, y)`, `y` from the top row. Only a pad controller does anything here.
    fn set_pad(&mut self, _x: u8, _y: u8, _colour: mosh_midi::PadColor) {}
    /// Friendly OS port name if this is a hardware MIDI controller.
    fn port_name(&self) -> Option<&str> {
        None
    }
    /// Latest incoming MIDI Clock (`0xF8`) sync snapshot, if active on this source.
    fn midi_clock(&self, _now: Instant) -> Option<mosh_midi::MidiClockSnapshot> {
        None
    }
}

/// The tap plugin's audio ring, with Ableton's transport.
pub struct PluginInput {
    reader: IpcReader,
    midi: Vec<MidiEvent>,
}

impl PluginInput {
    /// Attach to the master tap. Fails while no plugin instance is running, which is the normal
    /// state before Live starts (Review Focus item 1).
    pub fn open() -> Option<PluginInput> {
        PluginInput::open_role(mosh_core::ShowRole::Master)
    }

    /// Attach to a Tap instance set to `role` (a drum or bass stem). Fails while none is running.
    pub fn open_role(role: mosh_core::ShowRole) -> Option<PluginInput> {
        IpcReader::open(role)
            .ok()
            .map(|reader| PluginInput {
                reader,
                midi: Vec::new(),
            })
    }

    pub fn sample_rate(&self) -> u32 {
        self.reader.sample_rate()
    }
}

impl AudioSource for PluginInput {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        // The master tap carries no control MIDI; the Control instance has its own ring.
        self.midi.clear();
        let stats = self.reader.poll(out, &mut self.midi);
        stats.writer_alive
    }

    fn label(&self) -> &'static str {
        "plugin"
    }
}

/// Runtime configuration for WASAPI capture (Loopback or Mic/Line-In) + input gain.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioCaptureConfig {
    pub kind: CaptureKind,
    pub device: Option<String>,
    pub allow_plugin: bool,
    pub gain: f32,
}

impl Default for AudioCaptureConfig {
    fn default() -> Self {
        Self {
            kind: CaptureKind::Loopback,
            device: None,
            allow_plugin: true,
            gain: 1.0,
        }
    }
}

/// WASAPI loopback or line-in/mic capture: the fallback or explicit audio input.
pub struct LoopbackInput {
    capture: Loopback,
}

impl LoopbackInput {
    pub fn open() -> Option<LoopbackInput> {
        Self::open_with(CaptureKind::Loopback, None)
    }

    pub fn open_with(kind: CaptureKind, device: Option<&str>) -> Option<LoopbackInput> {
        Loopback::start_with_kind(kind, device)
            .ok()
            .map(|capture| LoopbackInput { capture })
    }
}

impl AudioSource for LoopbackInput {
    fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
        self.capture.poll(out);
        self.capture.is_running()
    }

    fn label(&self) -> &'static str {
        "loopback"
    }
}

/// The Moshloom Control plugin's MIDI ring: notes and CCs the Live set sends.
pub struct ControlPlugin {
    reader: IpcReader,
    blocks: Vec<AudioBlock>,
    midi: Vec<MidiEvent>,
}

impl ControlPlugin {
    pub fn open() -> Option<ControlPlugin> {
        IpcReader::open(mosh_core::ShowRole::Control)
            .ok()
            .map(|reader| ControlPlugin {
                reader,
                blocks: Vec::new(),
                midi: Vec::new(),
            })
    }
}

impl ControlSource for ControlPlugin {
    fn poll(&mut self, out: &mut Vec<ControlEvent>) {
        self.blocks.clear();
        self.midi.clear();
        // The Control instance writes no audio; the blocks are drained so its ring cannot fill.
        self.reader.poll(&mut self.blocks, &mut self.midi);
        for event in &self.midi {
            if let Some(control) = mosh_midi::decode_control_note(event) {
                out.push(control);
            }
        }
    }

    fn label(&self) -> &'static str {
        "control"
    }
}

/// An APC mini (or any connected MIDI controller for MIDI Learn).
pub struct ApcInput {
    controller: mosh_midi::Controller,
}

impl ApcInput {
    /// An APC mini and nothing else.
    pub fn open_apc() -> Option<ApcInput> {
        mosh_midi::Controller::open_apc_mini()
            .ok()
            .map(|controller| ApcInput { controller })
    }

    /// An APC mini, or else the first port there is.
    pub fn open() -> Option<ApcInput> {
        mosh_midi::Controller::open_any()
            .ok()
            .map(|controller| ApcInput { controller })
    }

    pub fn open_port(port_name: &str) -> Option<ApcInput> {
        mosh_midi::Controller::open_port(port_name)
            .ok()
            .map(|controller| ApcInput { controller })
    }

    /// Light a pad, if a controller with an output port is attached.
    pub fn set_pad(&mut self, x: u8, y: u8, colour: mosh_midi::PadColor) {
        self.controller.set_pad(x, y, colour);
    }
}

impl ControlSource for ApcInput {
    fn poll(&mut self, out: &mut Vec<ControlEvent>) {
        out.extend(self.controller.poll());
    }

    fn poll_learn(
        &mut self,
        out: &mut Vec<ControlEvent>,
        arm_target: &mut Option<ControlEvent>,
    ) -> Option<MidiBinding> {
        let (events, learned) = self.controller.poll_with_learn(arm_target);
        out.extend(events);
        learned
    }

    fn set_midi_learn(&mut self, bindings: &[MidiBinding]) {
        self.controller
            .set_midi_learn(mosh_midi::MidiLearn::from_core(bindings));
    }

    fn label(&self) -> &'static str {
        "apc"
    }

    fn is_pad_controller(&self) -> bool {
        self.controller.is_apc()
    }

    fn set_pad(&mut self, x: u8, y: u8, colour: mosh_midi::PadColor) {
        self.controller.set_pad(x, y, colour);
    }

    fn port_name(&self) -> Option<&str> {
        let name = self.controller.port_name();
        (!name.is_empty()).then_some(name)
    }

    fn midi_clock(&self, now: Instant) -> Option<mosh_midi::MidiClockSnapshot> {
        self.controller.midi_clock(now)
    }
}

/// Opens a capture endpoint; a function so that a test can stand in for a slow device.
type OpenCapture = fn(CaptureKind, Option<&str>) -> Option<Box<dyn AudioSource>>;

/// The audio inputs, with the built-in song player and loopback/line-in fallback policy.
pub struct InputMux {
    song: Option<Box<dyn AudioSource>>,
    plugin: Option<Box<dyn AudioSource>>,
    loopback: Option<Box<dyn AudioSource>>,
    song_scratch: Vec<AudioBlock>,
    plugin_scratch: Vec<AudioBlock>,
    loopback_scratch: Vec<AudioBlock>,
    active: SourceKind,
    plugin_dead_since: Option<Instant>,
    plugin_live_since: Option<Instant>,
    grace: Duration,
    /// The shell's mux opens its sources itself; a test's mux is handed them.
    auto_open: bool,
    capture_cfg: AudioCaptureConfig,
    open_capture: OpenCapture,
    /// The capture being opened: WASAPI takes its time, and the stage must not wait for it.
    opening: Background<Option<Box<dyn AudioSource>>>,
    plugin_retry_at: Option<Instant>,
    loopback_retry_at: Option<Instant>,
    fallbacks: u32,
    switches: u32,
}

impl InputMux {
    /// A mux over sources the caller owns (tests, and the shell's explicit fallbacks).
    pub fn new(plugin: Option<Box<dyn AudioSource>>, loopback: Option<Box<dyn AudioSource>>) -> Self {
        InputMux {
            song: None,
            plugin,
            loopback,
            song_scratch: Vec::new(),
            plugin_scratch: Vec::new(),
            loopback_scratch: Vec::new(),
            active: SourceKind::Silent,
            plugin_dead_since: None,
            plugin_live_since: None,
            grace: PLUGIN_GRACE,
            auto_open: false,
            capture_cfg: AudioCaptureConfig::default(),
            open_capture: |kind, device| {
                let input = LoopbackInput::open_with(kind, device)?;
                Some(Box::new(input))
            },
            opening: Background::default(),
            plugin_retry_at: None,
            loopback_retry_at: None,
            fallbacks: 0,
            switches: 0,
        }
    }

    /// Reconfigure WASAPI capture mode/device/gain live (reopens capture cleanly).
    pub fn configure_audio(&mut self, cfg: AudioCaptureConfig) {
        let device_changed = self.capture_cfg.kind != cfg.kind
            || self.capture_cfg.device != cfg.device
            || self.capture_cfg.allow_plugin != cfg.allow_plugin;
        self.capture_cfg = cfg;
        if device_changed && self.auto_open {
            self.opening.cancel();
            self.close_loopback();
            self.loopback_retry_at = None;
            if !self.capture_cfg.allow_plugin {
                self.plugin = None;
                self.plugin_dead_since = None;
            }
        }
    }

    /// Let the capture go without waiting for its thread to stop.
    fn close_loopback(&mut self) {
        if let Some(loopback) = self.loopback.take() {
            drop_later(loopback);
        }
        self.loopback_scratch.clear();
    }

    pub fn audio_gain(&self) -> f32 {
        self.capture_cfg.gain.clamp(0.25, 4.0)
    }

    /// Attach the built-in song player's audio source (takes priority while a song is loaded).
    pub fn set_song(&mut self, song: Box<dyn AudioSource>) {
        self.song = Some(song);
    }

    /// The app's mux: attaches to the plugin when it can and opens loopback capture when the
    /// plugin is absent or quiet for [`PLUGIN_GRACE`].
    pub fn open() -> Self {
        let mut mux = InputMux::new(None, None);
        mux.auto_open = true;
        mux
    }

    /// Change the grace period (tests use a short one; the app uses [`PLUGIN_GRACE`]).
    pub fn with_grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    pub fn active(&self) -> SourceKind {
        self.active
    }

    /// Times the active source changed: a writer appearing, dying, or coming back.
    pub fn switches(&self) -> u32 {
        self.switches
    }

    /// Times the app fell back to loopback capture.
    pub fn fallbacks(&self) -> u32 {
        self.fallbacks
    }

    /// Which source the policy wants, given the plugin's liveness at `now`.
    ///
    /// Pure apart from the switch counters: this is the state machine
    /// `switches_to_loopback_and_back` drives directly.
    pub fn decide(&mut self, plugin_alive: bool, now: Instant) -> SourceKind {
        let next = if self.plugin.is_some() && plugin_alive {
            self.plugin_dead_since = None;
            SourceKind::Plugin
        } else if self.plugin.is_some() {
            let since = *self.plugin_dead_since.get_or_insert(now);
            if self.active != SourceKind::Plugin
                || now.saturating_duration_since(since) >= self.grace
            {
                if self.loopback.is_some() {
                    SourceKind::Loopback
                } else {
                    SourceKind::Silent
                }
            } else {
                // Inside the grace period the plugin stays selected: a single late heartbeat is
                // not a reason to switch inputs mid-phrase. A plugin that was already silent when
                // it was found (loaded, but Live's audio engine is off) gets no such credit: it
                // would take the input from a working loopback every time it is looked for.
                SourceKind::Plugin
            }
        } else if self.loopback.is_some() {
            SourceKind::Loopback
        } else {
            SourceKind::Silent
        };

        if next != self.active {
            self.switches += 1;
            if next == SourceKind::Loopback {
                self.fallbacks += 1;
            }
        }
        self.active = next;
        next
    }

    /// Poll every source and append the blocks of the active one to `out`.
    pub fn poll(&mut self, now: Instant, out: &mut Vec<AudioBlock>) -> SourceKind {
        // When the built-in Song Player has an active loaded song, it takes priority cleanly.
        if let Some(song) = self.song.as_mut() {
            self.song_scratch.clear();
            if song.poll(&mut self.song_scratch) {
                if self.active != SourceKind::Song {
                    self.switches += 1;
                    self.active = SourceKind::Song;
                }
                out.append(&mut self.song_scratch);
                return SourceKind::Song;
            }
        }

        if self.plugin.is_none()
            && self.auto_open
            && self.capture_cfg.allow_plugin
            && retry_due_every(&mut self.plugin_retry_at, now, PLUGIN_REOPEN_INTERVAL)
        {
            self.plugin = PluginInput::open().map(|input| Box::new(input) as Box<dyn AudioSource>);
        }

        let plugin_alive = if self.capture_cfg.allow_plugin {
            match self.plugin.as_mut() {
                Some(plugin) => {
                    self.plugin_scratch.clear();
                    plugin.poll(&mut self.plugin_scratch)
                }
                None => false,
            }
        } else {
            false
        };

        let kind = self.decide(plugin_alive, now);

        if kind == SourceKind::Plugin && plugin_alive {
            let since = *self.plugin_live_since.get_or_insert(now);
            if self.auto_open
                && self.loopback.is_some()
                && now.saturating_duration_since(since) >= LOOPBACK_DROP_AFTER
            {
                // Release WASAPI capture once Ableton Tap has streamed cleanly so the OS audio
                // engine is not kept awake redundantly on battery.
                self.close_loopback();
                self.loopback_retry_at = None;
            }
        } else {
            self.plugin_live_since = None;
        }

        // A writer that has been gone for a while is released: if the plugin was removed and
        // loaded again, a fresh reader is the only way back to its transport.
        if self.auto_open
            && !plugin_alive
            && let Some(since) = self.plugin_dead_since
            && now.saturating_duration_since(since) >= PLUGIN_REOPEN_AFTER
        {
            self.plugin = None;
            self.plugin_dead_since = None;
            self.plugin_scratch.clear();
        }

        // The fallback is opened on demand: the app must not touch the output device while the
        // plugin is working. It starts as soon as the plugin goes quiet, not when the grace period
        // is over, so the sound is there when the switch comes.
        if let Some(opened) = self.opening.take() {
            self.loopback = opened;
        }
        if self.loopback.is_none()
            && self.auto_open
            && !(kind == SourceKind::Plugin && plugin_alive)
            && !self.opening.running()
            && retry_due(&mut self.loopback_retry_at, now)
        {
            let open = self.open_capture;
            let (capture, device) = (self.capture_cfg.kind, self.capture_cfg.device.clone());
            self.opening
                .start("mosh-audio-open", move || open(capture, device.as_deref()));
        }
        let loopback_alive = match self.loopback.as_mut() {
            Some(capture) => {
                self.loopback_scratch.clear();
                capture.poll(&mut self.loopback_scratch)
            }
            None => false,
        };
        if kind == SourceKind::Loopback && !loopback_alive {
            // The capture thread died (endpoint removed, device reset): drop the handle so the
            // next fallback opens a fresh one instead of polling a corpse every frame.
            self.close_loopback();
        }

        match kind {
            SourceKind::Song => out.append(&mut self.song_scratch),
            SourceKind::Plugin => out.append(&mut self.plugin_scratch),
            SourceKind::Loopback => {
                // The plugin's stale blocks are not audio that is still playing.
                self.plugin_scratch.clear();
                out.append(&mut self.loopback_scratch)
            }
            SourceKind::Silent => {
                self.plugin_scratch.clear();
                self.loopback_scratch.clear();
            }
        }
        kind
    }
}

/// The stem taps the analysis can use: a Tap instance on the drum bus and one on the bass bus
/// (their `role` parameter set to Drums / Bass). Both are optional and found on their own, like
/// the master tap; a show without them analyses the master alone.
///
/// Stems are read only while the master comes from the plugin: they are the same Live set's
/// audio, and next to a loopback fallback they would be another clock.
pub struct Stems {
    taps: Vec<StemInput>,
    auto_open: bool,
    /// Stem blocks handed to the analyzer, for the status line and the tests.
    fed: u64,
}

struct StemInput {
    role: ShowRole,
    source: Option<Box<dyn AudioSource>>,
    retry_at: Option<Instant>,
    dead_since: Option<Instant>,
    blocks: Vec<AudioBlock>,
}

/// The stem roles the analyzer reads (`Analyzer::push_stem` ignores the others).
const STEM_ROLES: [ShowRole; 2] = [ShowRole::Drums, ShowRole::Bass];

impl Stems {
    /// No stems and no attempt to find any (tests, and a mux over caller-owned sources).
    pub fn none() -> Stems {
        Stems {
            taps: STEM_ROLES
                .iter()
                .map(|&role| StemInput {
                    role,
                    source: None,
                    retry_at: None,
                    dead_since: None,
                    blocks: Vec::new(),
                })
                .collect(),
            auto_open: false,
            fed: 0,
        }
    }

    /// The app's stems: attaches to each stem tap when one appears.
    pub fn open() -> Stems {
        Stems {
            auto_open: true,
            ..Stems::none()
        }
    }

    /// Use `source` for `role` (tests). A role the analyzer does not read is ignored.
    pub fn set_source(&mut self, role: ShowRole, source: Box<dyn AudioSource>) {
        if let Some(tap) = self.taps.iter_mut().find(|tap| tap.role == role) {
            tap.source = Some(source);
        }
    }

    /// Stem blocks handed to the analyzer so far.
    pub fn fed(&self) -> u64 {
        self.fed
    }

    /// Read every stem tap's new blocks. `master_from_plugin` false drops them (see the type).
    fn poll(&mut self, now: Instant, master_from_plugin: bool) {
        for tap in &mut self.taps {
            tap.blocks.clear();
            if tap.source.is_none()
                && self.auto_open
                && master_from_plugin
                && retry_due(&mut tap.retry_at, now)
            {
                tap.source = PluginInput::open_role(tap.role)
                    .map(|input| Box::new(input) as Box<dyn AudioSource>);
            }
            let Some(source) = tap.source.as_mut() else {
                continue;
            };
            let alive = source.poll(&mut tap.blocks);
            if alive {
                tap.dead_since = None;
            } else {
                tap.blocks.clear();
                let since = *tap.dead_since.get_or_insert(now);
                // A stem tap removed from the set is let go, so a new instance can be found.
                if self.auto_open && now.saturating_duration_since(since) >= PLUGIN_REOPEN_AFTER {
                    tap.source = None;
                    tap.dead_since = None;
                }
            }
            if !master_from_plugin {
                tap.blocks.clear();
            }
        }
    }

    /// Hand the analyzer the stem blocks that go with master block `index` of this frame.
    fn feed(&mut self, analyzer: &mut Analyzer, index: usize) {
        for tap in &self.taps {
            if let Some(block) = tap.blocks.get(index) {
                analyzer.push_stem(tap.role, block);
                self.fed += 1;
            }
        }
    }
}

/// `true` when a deferred open may be tried again after `interval` at `now`.
fn retry_due_every(stamp: &mut Option<Instant>, now: Instant, interval: Duration) -> bool {
    match *stamp {
        Some(at) if now.saturating_duration_since(at) < interval => false,
        _ => {
            *stamp = Some(now);
            true
        }
    }
}

/// `true` when a deferred open may be tried again at `now`, and records the attempt.
fn retry_due(stamp: &mut Option<Instant>, now: Instant) -> bool {
    retry_due_every(stamp, now, REOPEN_INTERVAL)
}

/// Which hardware MIDI port to open.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PortChoice {
    /// The port the performer picked.
    Named(String),
    /// An APC mini, or else whatever is there: this show has a use for it.
    Any,
    /// An APC mini only. A Windows MIDI port has one owner, so any other port the app took would
    /// be missing in Live.
    ApcOnly,
}

fn port_choice(preferred: Option<&str>, has_bindings: bool, learning: bool) -> PortChoice {
    match preferred {
        Some(name) if !name.trim().is_empty() => PortChoice::Named(name.to_string()),
        _ if has_bindings || learning => PortChoice::Any,
        _ => PortChoice::ApcOnly,
    }
}

/// The control inputs: the Control plugin's MIDI ring and an APC mini / generic MIDI controller.
pub struct Controls {
    sources: Vec<Box<dyn ControlSource>>,
    auto_open: bool,
    retry_at: Option<Instant>,
    health_check_at: Option<Instant>,
    /// The controller being looked for, and what it was looked for as. Asking Windows for its MIDI
    /// ports is slow with some drivers, and it is asked again for as long as there is none.
    opening: Background<(PortChoice, Option<ApcInput>)>,
    /// The ports there are now, for the hot-plug check.
    listing: Background<Option<Vec<String>>>,
    preferred_port: Option<String>,
    bindings: Vec<MidiBinding>,
    /// MIDI Learn is waiting for a message.
    learning: bool,
}

impl Controls {
    /// Controls over sources the caller owns (tests).
    pub fn new(sources: Vec<Box<dyn ControlSource>>) -> Self {
        Controls {
            sources,
            auto_open: false,
            retry_at: None,
            health_check_at: None,
            opening: Background::default(),
            listing: Background::default(),
            preferred_port: None,
            bindings: Vec::new(),
            learning: false,
        }
    }

    /// The app's controls: both inputs are looked for now and again every
    /// [`REOPEN_INTERVAL`] if one is missing.
    pub fn open() -> Self {
        let mut controls = Controls::new(Vec::new());
        controls.auto_open = true;
        controls.try_open_controls();
        controls
    }

    /// Switch the preferred MIDI input port live (`None` = Auto, see [`PortChoice`]).
    pub fn set_preferred_port(&mut self, port: Option<String>) {
        if self.preferred_port == port {
            return;
        }
        self.preferred_port = port;
        if self.auto_open {
            self.opening.cancel();
            self.sources.retain(|s| s.label() != "apc");
            self.retry_at = None;
            self.try_open_controls();
        }
    }

    /// Friendly name of the currently connected hardware MIDI port, if any.
    pub fn connected_port(&self) -> Option<String> {
        self.sources
            .iter()
            .find_map(|s| s.port_name().map(str::to_string))
    }

    /// Replace the learned MIDI bindings across every connected MIDI source.
    pub fn set_midi_learn(&mut self, bindings: &[MidiBinding]) {
        self.bindings = bindings.to_vec();
        self.port_need_changed();
        for source in &mut self.sources {
            source.set_midi_learn(&self.bindings);
        }
    }

    fn port_choice(&self) -> PortChoice {
        port_choice(
            self.preferred_port.as_deref(),
            !self.bindings.is_empty(),
            self.learning,
        )
    }

    /// The show got or lost its use for a port that is not an APC mini: give back one it no longer
    /// needs, and look for one it does without waiting for the next retry.
    fn port_need_changed(&mut self) {
        match self.port_choice() {
            PortChoice::ApcOnly if self.auto_open => self
                .sources
                .retain(|s| s.label() != "apc" || s.is_pad_controller()),
            PortChoice::Any if self.missing("apc") => self.retry_at = None,
            _ => {}
        }
    }

    /// Append every control event that arrived since the last call.
    pub fn poll(&mut self, out: &mut Vec<ControlEvent>, now: Instant) {
        let mut none = None;
        let _ = self.poll_learn(out, now, &mut none);
    }

    /// Poll all sources while optionally capturing one raw MIDI message for MIDI Learn.
    pub fn poll_learn(
        &mut self,
        out: &mut Vec<ControlEvent>,
        now: Instant,
        arm_target: &mut Option<ControlEvent>,
    ) -> Option<MidiBinding> {
        if self.learning != arm_target.is_some() {
            self.learning = arm_target.is_some();
            self.port_need_changed();
        }
        if self.auto_open {
            self.take_controller();
            self.check_unplugged(now);
            if retry_due(&mut self.retry_at, now)
                && (self.sources.len() < 2 || self.missing("apc") || self.missing("control"))
            {
                self.try_open_controls();
            }
        }
        let mut learned = None;
        for source in &mut self.sources {
            if let Some(binding) = source.poll_learn(out, arm_target) {
                self.bindings
                    .retain(|b| b.status != binding.status || b.data1 != binding.data1);
                self.bindings.push(binding);
                learned = Some(binding);
            }
        }
        learned
    }

    /// Whether a pad controller (the APC mini) is attached.
    pub fn has_pads(&self) -> bool {
        self.sources.iter().any(|source| source.is_pad_controller())
    }

    /// Snapshot from the first controller actively receiving external MIDI Clock (`0xF8`).
    pub fn midi_clock(&self, now: Instant) -> Option<mosh_midi::MidiClockSnapshot> {
        self.sources.iter().find_map(|s| s.midi_clock(now))
    }

    /// Light a pad on every pad controller.
    pub fn set_pad(&mut self, x: u8, y: u8, colour: mosh_midi::PadColor) {
        for source in &mut self.sources {
            source.set_pad(x, y, colour);
        }
    }

    fn missing(&self, label: &str) -> bool {
        !self.sources.iter().any(|source| source.label() == label)
    }

    fn try_open_controls(&mut self) {
        if self.missing("control")
            && let Some(input) = ControlPlugin::open()
        {
            self.sources.push(Box::new(input));
        }
        if self.missing("apc") {
            let choice = self.port_choice();
            self.opening.start("mosh-midi-open", move || {
                let input = match &choice {
                    PortChoice::Named(name) => ApcInput::open_port(name),
                    PortChoice::Any => ApcInput::open(),
                    PortChoice::ApcOnly => ApcInput::open_apc(),
                };
                (choice, input)
            });
        }
    }

    /// Attach the controller that was looked for, if there is one and it is still the right one.
    fn take_controller(&mut self) {
        let Some((choice, input)) = self.opening.take() else {
            return;
        };
        if choice != self.port_choice() {
            // The show needs another port than when this one was asked for: look again now.
            self.retry_at = None;
            if let Some(input) = input {
                drop_later(input);
            }
            return;
        }
        if let Some(mut input) = input {
            if !self.bindings.is_empty() {
                input.set_midi_learn(&self.bindings);
            }
            self.sources.push(Box::new(input));
        }
    }

    /// USB MIDI hot-plug: let an unplugged controller go, so that it is found again when it is
    /// back.
    fn check_unplugged(&mut self, now: Instant) {
        if let Some(Some(ports)) = self.listing.take() {
            let before = self.sources.len();
            self.sources.retain(|source| {
                source
                    .port_name()
                    .is_none_or(|name| ports.iter().any(|port| port == name))
            });
            if self.sources.len() < before {
                self.retry_at = None;
            }
        }
        let due = self
            .health_check_at
            .is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(2));
        if due && self.connected_port().is_some() {
            self.health_check_at = Some(now);
            self.listing
                .start("mosh-midi-ports", || mosh_midi::port_names().ok());
        }
    }
}

/// Tap-tempo and manual BPM override clock used when Live's Tap plugin is absent or when the
/// performer explicitly overrides tempo from the top bar or MIDI.
#[derive(Clone, Debug, Default)]
pub struct ManualClock {
    bpm: Option<f32>,
    taps: VecDeque<Instant>,
    ppq: f64,
    last_tick: Option<Instant>,
    last_beat: i64,
    last_bar: i64,
    last_phrase: i64,
}

impl ManualClock {
    pub fn bpm(&self) -> Option<f32> {
        self.bpm
    }

    pub fn set_bpm(&mut self, bpm: Option<f32>, now: Instant) {
        self.bpm = bpm.map(|b| b.clamp(40.0, 240.0));
        if self.bpm.is_some() {
            self.last_tick = Some(now);
        } else {
            self.taps.clear();
            self.last_tick = None;
        }
    }

    /// Keep the manual clock's playhead aligned with the active non-manual clock so engaging
    /// tap tempo or manual BPM continues smoothly instead of jumping back to beat 0.
    pub fn seed_ppq(&mut self, ppq: f64) {
        if self.bpm.is_none() && ppq.is_finite() {
            let clamped = ppq.max(0.0);
            let beat = clamped.floor() as i64;
            let bar = beat.div_euclid(4);
            let phrase = bar.div_euclid(8);
            self.ppq = clamped;
            self.last_beat = beat;
            self.last_bar = bar;
            self.last_phrase = phrase;
        }
    }

    /// Record one tap at `now`: averages up to the last 8 intervals (resetting after a 2.5 s gap),
    /// engages or updates manual BPM once `>= 2` taps arrive within the window, and snaps beat
    /// phase to the nearest beat boundary.
    pub fn tap(&mut self, now: Instant) -> f32 {
        if let (Some(prev_bpm), Some(prev_tick)) = (self.bpm, self.last_tick) {
            let dt = now.saturating_duration_since(prev_tick).as_secs_f64();
            if dt <= 2.5 {
                self.ppq += dt * (f64::from(prev_bpm) / 60.0);
            }
        }
        if let Some(&prev) = self.taps.back()
            && now.saturating_duration_since(prev) > Duration::from_millis(2500)
        {
            self.taps.clear();
        }
        self.taps.push_back(now);
        while self.taps.len() > 8 {
            self.taps.pop_front();
        }
        if self.taps.len() >= 2 {
            let first = *self.taps.front().expect("len >= 2");
            let span = now.saturating_duration_since(first).as_secs_f64();
            if span > 0.05 {
                let avg_beat = span / (self.taps.len() - 1) as f64;
                let bpm = (60.0 / avg_beat) as f32;
                self.bpm = Some(bpm.clamp(40.0, 240.0));
            }
        }
        if self.bpm.is_some() {
            // Snap phase to the nearest beat boundary so tapping re-locks the beat pulse
            // without jumping an entire beat forward when a tap lands slightly after the beat.
            self.ppq = self.ppq.round();
            self.last_tick = Some(now);
        }
        self.bpm.unwrap_or(120.0)
    }

    /// Advance the manual beat clock to `now` and overlay tempo/phase/flags onto `analysis`.
    pub fn apply(&mut self, analysis: &mut mosh_core::AnalysisFrame, now: Instant) {
        let Some(bpm) = self.bpm else {
            return;
        };
        let dt = match self.last_tick {
            Some(prev) => now.saturating_duration_since(prev).as_secs_f64().min(0.25),
            None => 0.0,
        };
        self.last_tick = Some(now);
        self.ppq += dt * (f64::from(bpm) / 60.0);
        let beat_index = self.ppq.floor() as i64;
        let bar_index = beat_index.div_euclid(4);
        let phrase_index = bar_index.div_euclid(8);
        let beat_phase = self.ppq.rem_euclid(1.0) as f32;
        let bar_phase = (self.ppq.rem_euclid(4.0) / 4.0) as f32;

        analysis.tempo_bpm = bpm;
        analysis.ppq = self.ppq;
        analysis.beat_index = beat_index;
        analysis.bar_index = bar_index;
        analysis.beat_phase = beat_phase;
        analysis.bar_phase = bar_phase;
        analysis.playing = true;
        analysis.source = TransportSource::Tracked;

        if beat_index > self.last_beat {
            analysis.events |= EventFlags::BEAT;
        }
        if bar_index > self.last_bar {
            analysis.events |= EventFlags::BAR;
        }
        if phrase_index > self.last_phrase {
            analysis.events |= EventFlags::PHRASE;
        }
        self.last_beat = beat_index;
        self.last_bar = bar_index;
        self.last_phrase = phrase_index;
    }
}

/// Which clock currently owns the tempo and beat grid shown in the top bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TempoSource {
    #[default]
    Audio,
    Live,
    SongAsd,
    Midi,
    MidiStopped,
    Manual,
}

/// Everything one video frame produced.
#[derive(Clone, Debug)]
pub struct Frame {
    pub analysis: mosh_core::AnalysisFrame,
    pub plan: RenderPlan,
    pub source: SourceKind,
    pub mode: ShowMode,
    /// The arrangement song the playhead is in, once a marker has been crossed.
    pub song: Option<usize>,
    /// What the session grid is doing, layer by layer (the control window and the pad LEDs).
    pub grid: GridState,
    /// Follow actions and intensity-driven launches are frozen.
    pub locked: bool,
    /// Autopilot shows a calm scene because nothing is playing.
    pub resting: bool,
    /// An APC mini is attached.
    pub pads: bool,
    /// Whether manual / tap-tempo BPM override is currently active.
    pub manual_bpm: bool,
    /// True when transport/BPM is synced to external MIDI Clock (`0xF8`).
    pub midi_sync: bool,
    /// Which clock currently owns tempo and phase.
    pub tempo_source: TempoSource,
    /// True when transport is stopped, audio is silent, and no events/transitions are active.
    pub low_power_idle: bool,
    /// Live performance events from MIDI/controllers for the render thread (crossfader, blackout, etc.).
    pub live_events: Vec<ControlEvent>,
    /// A newly learned MIDI binding captured this frame, if MIDI Learn was armed.
    pub learned_midi: Option<MidiBinding>,
}

/// The show without its pixels: audio in, one plan out.
pub struct AppCore {
    analyzer: Analyzer,
    show: Show,
    inputs: InputMux,
    /// Drum and bass stem taps, when the set has them.
    stems: Stems,
    controls: Controls,
    /// Manual / tap-tempo beat clock override.
    clock: ManualClock,
    /// Bars for Autopilot while there is no beat grid.
    house: HouseClock,
    /// When the last audio block arrived.
    heard_at: Option<Instant>,
    /// Optional standalone Arrangement playhead scrub position (beats), cleared when Live drives transport.
    manual_ppq: Option<f64>,
    manual_ppq_last_tick: Option<Instant>,
    manual_ppq_last_beat: i64,
    manual_ppq_last_bar: i64,
    manual_ppq_last_phrase: i64,
    /// True while the built-in Song Player is paused (prevents stale `playing: true` stalling launches).
    song_paused: bool,
    /// Armed MIDI Learn target (`Some(template)` captures the next incoming MIDI Note/CC).
    midi_learn_arm: Option<ControlEvent>,
    blocks: Vec<AudioBlock>,
    events: Vec<ControlEvent>,
    /// Control events handed in by the control window (a preview launch), not from a device.
    queued: Vec<ControlEvent>,
    /// The project the editor handed over, waiting for the next bar line.
    pending_project: Option<Project>,
    /// The clip each layer drew last frame, so a project swap can put the show back where it was.
    playing: Vec<Option<ClipId>>,
    /// The last analysis frame, for the bar-line rule (the same one the show engine uses).
    last: Option<mosh_core::AnalysisFrame>,
    song: Option<usize>,
    song_starts: u64,
    frames: u64,
    /// The input the analyzer was last fed from; a change starts a fresh analyzer.
    analyzed_source: Option<SourceKind>,
    analyzer_resets: u64,
    /// Launches and stops on their way to a bar line, and the scene each layer plays.
    grid: GridState,
    /// Bar lines a queued launch has waited, so one the show dropped cannot blink forever.
    queued_bars: [u8; GRID_LAYERS],
    /// The pad LEDs as last sent, and when the whole grid was last sent.
    leds: Option<crate::leds::PadGrid>,
    leds_sent_at: Option<Instant>,
    /// Monotonic wall clock origin so `analysis.time_s` keeps advancing during silence/pause.
    wall_start: Option<Instant>,
    /// Tracks rising edge of Ableton Live transport start to clear stale manual BPM overrides.
    last_plugin_playing: bool,
    /// Tracks rising edge & beat/bar/phrase crossings for incoming external MIDI Clock (`0xF8`).
    last_midi_playing: bool,
    midi_last_beat: i64,
    midi_last_bar: i64,
    midi_last_phrase: i64,
    midi_was_active: bool,
}

impl AppCore {
    pub fn new(project: Project, inputs: InputMux, mut controls: Controls) -> Self {
        controls.set_midi_learn(&project.midi_learn);
        AppCore {
            analyzer: Analyzer::new(AnalysisConfig::default()),
            show: Show::new(project),
            stems: if inputs.auto_open {
                Stems::open()
            } else {
                Stems::none()
            },
            inputs,
            controls,
            clock: ManualClock::default(),
            house: HouseClock::default(),
            heard_at: None,
            manual_ppq: None,
            manual_ppq_last_tick: None,
            manual_ppq_last_beat: 0,
            manual_ppq_last_bar: 0,
            manual_ppq_last_phrase: 0,
            song_paused: false,
            midi_learn_arm: None,
            blocks: Vec::new(),
            events: Vec::new(),
            queued: Vec::new(),
            pending_project: None,
            playing: Vec::new(),
            last: None,
            song: None,
            song_starts: 0,
            frames: 0,
            analyzed_source: None,
            analyzer_resets: 0,
            grid: GridState::default(),
            queued_bars: [0; GRID_LAYERS],
            leds: None,
            leds_sent_at: None,
            wall_start: None,
            last_plugin_playing: false,
            last_midi_playing: false,
            midi_last_beat: 0,
            midi_last_bar: 0,
            midi_last_phrase: 0,
            midi_was_active: false,
        }
    }

    /// Tap-tempo beat pulse: updates manual BPM and re-locks beat phase to 0.0.
    pub fn tap_tempo(&mut self, now: Instant) -> f32 {
        self.clock.tap(now)
    }

    /// Set (`Some(bpm)`) or clear (`None`, return to Live/Loopback) manual BPM override.
    pub fn set_manual_bpm(&mut self, bpm: Option<f32>, now: Instant) {
        self.clock.set_bpm(bpm, now);
    }

    /// Current manual BPM override, if active.
    pub fn manual_bpm(&self) -> Option<f32> {
        self.clock.bpm()
    }

    /// Reconfigure WASAPI audio capture mode, device, and input gain live.
    pub fn set_audio_config(&mut self, cfg: AudioCaptureConfig) {
        self.inputs.configure_audio(cfg);
    }

    /// Switch the preferred MIDI input port live (`None` = Auto APC / first port).
    pub fn set_midi_port(&mut self, port: Option<String>) {
        self.controls.set_preferred_port(port);
    }

    /// Friendly name of the currently connected hardware MIDI controller, if any.
    pub fn connected_midi_port(&self) -> Option<String> {
        self.controls.connected_port()
    }

    /// Scrub the standalone Arrangement playhead to `ppq` beats (useful when Ableton Live is not playing).
    pub fn scrub_ppq(&mut self, ppq: f64) {
        let clamped = ppq.max(0.0);
        let beat = clamped.floor() as i64;
        let bar = beat.div_euclid(4);
        let phrase = bar.div_euclid(8);
        self.manual_ppq = Some(clamped);
        self.manual_ppq_last_tick = None;
        self.manual_ppq_last_beat = beat;
        self.manual_ppq_last_bar = bar;
        self.manual_ppq_last_phrase = phrase;
        self.clock.ppq = clamped;
        self.clock.last_beat = beat;
        self.clock.last_bar = bar;
        self.clock.last_phrase = phrase;
        self.note_playhead(clamped);
    }

    /// Raw audio blocks received during the most recent `step()` (forwarded to the MP4 AAC recorder).
    pub fn last_audio_blocks(&self) -> &[AudioBlock] {
        &self.blocks
    }

    /// Arm (or cancel with `None`) MIDI Learn for the next incoming Note/CC message.
    pub fn arm_midi_learn(&mut self, target: Option<ControlEvent>) {
        self.midi_learn_arm = target;
    }

    /// Attach the built-in song player's audio source to `InputMux`.
    pub fn set_song_source(&mut self, song: Box<dyn AudioSource>) {
        self.inputs.set_song(song);
    }

    /// Inform the core whether the built-in song player is currently paused.
    pub fn set_song_paused(&mut self, paused: bool) {
        self.song_paused = paused;
    }

    /// Reset intensity history when advancing to a new song in the built-in Song Player.
    pub fn trigger_song_start(&mut self) {
        self.analyzer.song_start();
        self.song_starts += 1;
    }

    /// Sync learned MIDI bindings from the editor's project immediately.
    pub fn set_midi_learn(&mut self, bindings: &[MidiBinding]) {
        self.controls.set_midi_learn(bindings);
    }

    /// Change the show's mode now. The show drops its queued launches with the mode they were
    /// asked in, so the grid's "queued" marks go with them.
    pub fn set_mode(&mut self, mode: ShowMode) {
        if mode != self.show.mode() {
            self.grid.queued = [None; GRID_LAYERS];
            self.grid.stopping = 0;
        }
        self.show.set_mode(mode);
    }

    /// The stem taps: how many blocks they fed, and a way to hand one in (tests).
    pub fn stems_mut(&mut self) -> &mut Stems {
        &mut self.stems
    }

    /// Times the analyzer was started fresh because the input changed.
    pub fn analyzer_resets(&self) -> u64 {
        self.analyzer_resets
    }

    /// The app's core: real inputs, best effort, no failure is fatal.
    pub fn open(project: Project) -> Self {
        AppCore::new(project, InputMux::open(), Controls::open())
    }

    pub fn show(&self) -> &Show {
        &self.show
    }

    pub fn show_mut(&mut self) -> &mut Show {
        &mut self.show
    }

    /// Song markers crossed since the app started.
    pub fn song_starts(&self) -> u64 {
        self.song_starts
    }

    /// Frames produced since the app started.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// One video frame: poll the inputs, analyse the audio, let the show decide.
    ///
    /// Never blocks and never fails: a missing input, a stalled writer or a silent device yields
    /// a frame at the last tempo, which is what keeps the stage alive mid-set.
    pub fn step(&mut self, now: Instant) -> Frame {
        self.blocks.clear();
        let source = self.inputs.poll(now, &mut self.blocks);
        // A different input is a different stream: the loopback the app listened to before Live
        // pressed play (or the plugin's last song before a fallback) must not become the history
        // the new stream's intensity is judged against, so the analyzer starts over.
        if self.analyzed_source.is_some_and(|previous| previous != source) {
            // The history is the old stream's, but the room is as loud as it was: at a peak the
            // new analyzer starts at the peak, not at level 1. Out of a silence it starts fresh.
            let level = self
                .last
                .filter(|last| last.loudness_db > QUIET_DB)
                .map(|last| (last.level, last.intensity));
            self.analyzer = Analyzer::new(AnalysisConfig::default());
            if let Some((level, intensity)) = level {
                self.analyzer.resume_at(level, intensity);
            }
            self.analyzer_resets += 1;
        }
        self.analyzed_source = Some(source);
        self.stems.poll(now, source == SourceKind::Plugin);

        self.events.clear();
        let learned_midi = self
            .controls
            .poll_learn(&mut self.events, now, &mut self.midi_learn_arm);
        let external_count = self.events.len();
        // The control window's preview launches arrive here, on the same path as a controller's.
        self.events.append(&mut self.queued);

        let mut live_events = Vec::new();
        for (idx, &ev) in self.events.iter().enumerate() {
            match ev {
                ControlEvent::TapTempo => {
                    self.clock.tap(now);
                }
                ControlEvent::SetCrossfader(_)
                | ControlEvent::SetMasterOpacity(_)
                | ControlEvent::ToggleBlackout
                | ControlEvent::ToggleHold
                | ControlEvent::ToggleBypass(_)
                | ControlEvent::ToggleSolo(_)
                | ControlEvent::SetDefaultTransitionBeats(_) => {
                    live_events.push(ev);
                }
                ControlEvent::SetParam { .. }
                | ControlEvent::SetOpacity { .. }
                | ControlEvent::SetMasterEffect { .. }
                    if idx < external_count =>
                {
                    // Mirror external MIDI knob/fader moves back to the UI so sliders visibly move.
                    live_events.push(ev);
                }
                _ => {}
            }
        }

        let gain = self.inputs.audio_gain();
        let apply_gain = (gain - 1.0).abs() > 1e-3 && source != SourceKind::Song;
        let mut saw_transport = false;
        let mut plugin_playing_now = false;
        // Live is stopped but there is sound (a synth, a deck, an instrument played into the set):
        // its transport stands still, so Autopilot gets the beat from the sound instead.
        let track_stopped = source == SourceKind::Plugin
            && self.show.mode() == ShowMode::Autopilot
            && self.last.is_some_and(|last| last.loudness_db > QUIET_DB);
        for index in 0..self.blocks.len() {
            if let Some(transport) = self.blocks[index].transport {
                saw_transport = true;
                if source == SourceKind::Plugin && transport.playing {
                    plugin_playing_now = true;
                    self.manual_ppq = None;
                    self.manual_ppq_last_tick = None;
                    if !self.last_plugin_playing {
                        // Rising edge of Ableton playback: clear stale manual/tap tempo override
                        // so visuals lock immediately to Live's transport clock.
                        self.clock.set_bpm(None, now);
                    }
                }
                if source == SourceKind::Plugin || self.manual_ppq.is_none() {
                    self.note_playhead(transport.ppq);
                }
            }
            // A stem block goes in before the master block it belongs to.
            self.stems.feed(&mut self.analyzer, index);
            if track_stopped && self.blocks[index].transport.is_some_and(|t| !t.playing) {
                self.blocks[index].transport = None;
            }
            if apply_gain {
                let mut scaled = self.blocks[index].clone();
                for s in &mut scaled.samples {
                    *s = (*s * gain).clamp(-1.0, 1.0);
                }
                self.analyzer.push(&scaled);
            } else {
                self.analyzer.push(&self.blocks[index]);
            }
        }
        if source != SourceKind::Plugin {
            self.last_plugin_playing = false;
        } else if saw_transport {
            self.last_plugin_playing = plugin_playing_now;
        }

        let mut analysis = self.analyzer.take_frame();
        // Keep `analysis.time_s` advancing monotonically from wall time even when no audio blocks
        // arrived (silence or paused song), so scene crossfades never stall at 0%.
        let wall_origin = *self.wall_start.get_or_insert(now);
        let wall_s = now.saturating_duration_since(wall_origin).as_secs_f64();
        let prev_time_s = self.last.as_ref().map_or(0.0, |prev| prev.time_s);
        if analysis.time_s <= prev_time_s {
            analysis.time_s = prev_time_s.max(wall_s);
        }
        if !self.blocks.is_empty() {
            self.heard_at = Some(now);
        }
        // The analyzer repeats its last frame when no block arrives. Past a moment that is not
        // what is sounding: a hit must not stay lit, and a source that is gone for good is silence.
        let unheard = now.saturating_duration_since(*self.heard_at.get_or_insert(now));
        let starved = unheard >= STARVED_AFTER;
        if starved {
            analysis.onset = 0.0;
        }
        if unheard >= PLUGIN_GRACE + STARVED_AFTER {
            analysis.loudness_db = SILENT_DB;
            analysis.loudness = 0.0;
            analysis.bands = [0.0; 3];
        }
        if source == SourceKind::Song && self.song_paused {
            analysis.loudness_db = SILENT_DB;
            analysis.playing = false;
            analysis.loudness = 0.0;
            analysis.bands = [0.0; 3];
            analysis.mel = [0.0; 24];
            analysis.onset = 0.0;
            analysis.brightness = 0.0;
            analysis.intensity = 0.0;
        }
        let song_has_asd =
            source == SourceKind::Song && analysis.source == TransportSource::Plugin;
        let midi_can_drive = source != SourceKind::Plugin && !song_has_asd;
        let mut midi_clock_playing = false;
        let mut midi_clock_stopped = false;
        if midi_can_drive && let Some(mc) = self.controls.midi_clock(now) {
            if mc.playing {
                midi_clock_playing = true;
                let midi_started = !self.last_midi_playing;
                if midi_started {
                    self.clock.set_bpm(None, now);
                    self.manual_ppq = None;
                    self.manual_ppq_last_tick = None;
                }
                self.last_midi_playing = true;
                if self.clock.bpm().is_none() {
                    let beat_index = mc.ppq.floor() as i64;
                    let bar_index = beat_index.div_euclid(4);
                    let phrase_index = bar_index.div_euclid(8);
                    analysis.tempo_bpm = mc.bpm;
                    analysis.ppq = mc.ppq;
                    analysis.beat_index = beat_index;
                    analysis.bar_index = bar_index;
                    analysis.beat_phase = mc.ppq.rem_euclid(1.0) as f32;
                    analysis.bar_phase = (mc.ppq.rem_euclid(4.0) / 4.0) as f32;
                    analysis.playing = true;
                    analysis.source = TransportSource::Plugin;
                    analysis
                        .events
                        .remove(EventFlags::BEAT | EventFlags::BAR | EventFlags::PHRASE);
                    if beat_index == 0
                        && (!self.midi_was_active
                            || midi_started
                            || beat_index < self.midi_last_beat)
                    {
                        analysis.events |= EventFlags::BEAT | EventFlags::BAR;
                    } else if self.midi_was_active {
                        if beat_index > self.midi_last_beat {
                            analysis.events |= EventFlags::BEAT;
                        }
                        if bar_index > self.midi_last_bar {
                            analysis.events |= EventFlags::BAR;
                        }
                        if phrase_index > self.midi_last_phrase {
                            analysis.events |= EventFlags::PHRASE;
                        }
                    }
                    self.midi_last_beat = beat_index;
                    self.midi_last_bar = bar_index;
                    self.midi_last_phrase = phrase_index;
                    self.midi_was_active = true;
                    self.note_playhead(mc.ppq);
                }
            } else {
                midi_clock_stopped = true;
                self.last_midi_playing = false;
                self.midi_was_active = false;
            }
        } else {
            self.last_midi_playing = false;
            self.midi_was_active = false;
        }
        let midi_sync = midi_clock_playing && self.clock.bpm().is_none();
        if self.clock.bpm().is_some() {
            self.clock.apply(&mut analysis, now);
            if self.manual_ppq.is_some() {
                self.manual_ppq = Some(analysis.ppq);
                self.manual_ppq_last_tick = Some(now);
                self.manual_ppq_last_beat = analysis.beat_index;
                self.manual_ppq_last_bar = analysis.bar_index;
                self.manual_ppq_last_phrase = analysis.bar_index.div_euclid(8);
                self.note_playhead(analysis.ppq);
            }
        } else if !midi_sync
            && let Some(mut ppq) = self.manual_ppq
            && source != SourceKind::Plugin
        {
            let tempo_bpm = if analysis.tempo_bpm.is_finite() && analysis.tempo_bpm >= 40.0 {
                analysis.tempo_bpm.clamp(40.0, 240.0)
            } else {
                120.0
            };
            let paused = source == SourceKind::Song && self.song_paused;
            let dt = match self.manual_ppq_last_tick {
                Some(prev) if !paused => {
                    now.saturating_duration_since(prev).as_secs_f64().min(0.25)
                }
                _ => 0.0,
            };
            self.manual_ppq_last_tick = Some(now);
            ppq += dt * (f64::from(tempo_bpm) / 60.0);
            self.manual_ppq = Some(ppq);
            self.clock.ppq = ppq;

            let beat_index = ppq.floor() as i64;
            let bar_index = beat_index.div_euclid(4);
            let phrase_index = bar_index.div_euclid(8);
            analysis.tempo_bpm = tempo_bpm;
            analysis.ppq = ppq;
            analysis.beat_index = beat_index;
            analysis.bar_index = bar_index;
            analysis.beat_phase = ppq.rem_euclid(1.0) as f32;
            analysis.bar_phase = (ppq.rem_euclid(4.0) / 4.0) as f32;
            analysis
                .events
                .remove(EventFlags::BEAT | EventFlags::BAR | EventFlags::PHRASE);
            if !paused {
                analysis.playing = true;
                if analysis.source == TransportSource::None {
                    analysis.source = TransportSource::Tracked;
                }
            }
            if beat_index > self.manual_ppq_last_beat {
                analysis.events |= EventFlags::BEAT;
            }
            if bar_index > self.manual_ppq_last_bar {
                analysis.events |= EventFlags::BAR;
            }
            if phrase_index > self.manual_ppq_last_phrase {
                analysis.events |= EventFlags::PHRASE;
            }
            self.manual_ppq_last_beat = beat_index;
            self.manual_ppq_last_bar = bar_index;
            self.manual_ppq_last_phrase = phrase_index;
            self.note_playhead(ppq);
        }
        let paused = source == SourceKind::Song && self.song_paused;
        // Tap tempo, MIDI Clock and a scrubbed playhead count on their own, with or without sound.
        let own_clock = self.clock.bpm().is_some()
            || midi_sync
            || (self.manual_ppq.is_some() && source != SourceKind::Plugin);
        if own_clock || (analysis.playing && !starved) {
            self.house.follow(&analysis, now);
        } else if self.show.mode() == ShowMode::Autopilot && !paused {
            if self.show.resting() {
                self.house.rest(&mut analysis, now);
            } else {
                self.house.carry(&mut analysis, now);
            }
        }
        self.clock.seed_ppq(analysis.ppq);
        // What the performer asked for this frame is "queued" until the show plays it.
        self.grid
            .note_requests(&self.show.project().session, &self.events);
        let bar = crossed_bar(self.last.as_ref(), &analysis);
        // An edited project lands on a bar line, before the show reads the analysis, so the new
        // project's first frame is the one the playhead is on.
        self.apply_pending_project(&analysis);
        let was_resting = self.show.resting();
        let plan = self.show.update(&analysis, &self.events);
        if was_resting && !self.show.resting() {
            // The sound after a silence is a new song, marker or not: its intro is judged against
            // itself and not against the last song's drop.
            self.analyzer.song_start();
        }
        self.playing = plan.layers.iter().map(|layer| layer.clip).collect();
        self.grid
            .settle(&self.show.project().session, &self.playing);
        self.expire_queued(bar);
        self.last = Some(analysis);
        self.frames += 1;
        self.send_leds(now);
        let low_power_idle = !analysis.playing
            && analysis.loudness < 0.02
            && self.events.is_empty()
            && !plan.layers.iter().any(|l| l.transition.is_some());
        let tempo_source = if self.clock.bpm().is_some() {
            TempoSource::Manual
        } else if midi_can_drive && midi_clock_playing {
            TempoSource::Midi
        } else if midi_can_drive && midi_clock_stopped {
            TempoSource::MidiStopped
        } else if source == SourceKind::Plugin {
            TempoSource::Live
        } else if song_has_asd {
            TempoSource::SongAsd
        } else {
            TempoSource::Audio
        };
        Frame {
            analysis,
            plan,
            source,
            mode: self.show.mode(),
            song: self.song,
            grid: self.grid,
            locked: self.show.locked(),
            resting: self.show.resting(),
            pads: self.controls.has_pads(),
            manual_bpm: self.clock.bpm().is_some(),
            midi_sync,
            tempo_source,
            low_power_idle,
            live_events,
            learned_midi,
        }
    }

    /// A launch the show never played (a scene that was removed, a mode change inside the show)
    /// stops blinking after [`QUEUE_PATIENCE_BARS`] bar lines.
    fn expire_queued(&mut self, bar: bool) {
        for layer in 0..GRID_LAYERS {
            let waiting =
                self.grid.queued[layer].is_some() || self.grid.stopping & (1 << layer) != 0;
            if !waiting {
                self.queued_bars[layer] = 0;
                continue;
            }
            if bar {
                self.queued_bars[layer] = self.queued_bars[layer].saturating_add(1);
            }
            if self.queued_bars[layer] > QUEUE_PATIENCE_BARS {
                self.grid.queued[layer] = None;
                self.grid.stopping &= !(1 << layer);
                self.queued_bars[layer] = 0;
            }
        }
    }

    /// Mirror the session grid on the APC mini's pads: only the pads that changed, and the whole
    /// grid every [`LED_REFRESH`] so a controller plugged in mid-rehearsal lights up.
    fn send_leds(&mut self, now: Instant) {
        if !self.controls.has_pads() {
            self.leds = None;
            return;
        }
        let next = crate::leds::pad_grid(&self.show.project().session, &self.grid);
        let refresh = self
            .leds_sent_at
            .is_none_or(|at| now.saturating_duration_since(at) >= LED_REFRESH);
        let changes = match (&self.leds, refresh) {
            (Some(previous), false) => crate::leds::pad_changes(previous, &next),
            _ => {
                self.leds_sent_at = Some(now);
                crate::leds::pad_changes(&crate::leds::unknown_grid(), &next)
            }
        };
        for (x, y, colour) in changes {
            self.controls.set_pad(x, y, colour);
        }
        self.leds = Some(next);
    }

    /// Apply an edited project to the running show immediately in place, without restarting the
    /// show or retriggering currently playing clips.
    ///
    /// Clears any older bar-queued project so a stale edit cannot overwrite a newer live one.
    pub fn update_project(&mut self, project: Project) {
        self.pending_project = None;
        self.controls.set_midi_learn(&project.midi_learn);
        self.show.update_project(project);
    }

    /// Give the show an edited project. It is swapped in on the next bar line, never mid-phrase.
    ///
    /// A newer project replaces one that has not been applied yet: only the last edit matters,
    /// and the performer may well drag a slider across a whole bar.
    pub fn queue_project(&mut self, project: Project) {
        self.controls.set_midi_learn(&project.midi_learn);
        self.pending_project = Some(project);
    }

    /// Is an edited project waiting for the next bar line?
    pub fn pending_project(&self) -> bool {
        self.pending_project.is_some()
    }

    /// A control event from the control window, for the next frame.
    pub fn queue_control(&mut self, event: ControlEvent) {
        self.queued.push(event);
    }

    /// Swap in the queued project in place if this frame is a bar line.
    fn apply_pending_project(&mut self, f: &mosh_core::AnalysisFrame) {
        let can_swap =
            f.source == TransportSource::None || crossed_bar(self.last.as_ref(), f);
        if self.pending_project.is_none() || !can_swap {
            return;
        }
        let Some(project) = self.pending_project.take() else {
            return;
        };
        self.show.update_project(project);
    }

    /// A transport block moved the playhead: crossing into another song restarts the intensity
    /// history and flags `SONG_START` on this frame.
    fn note_playhead(&mut self, ppq: f64) {
        let index = mosh_show::arrangement::song_at(&self.show.project().arrangement.songs, ppq);
        if index == self.song {
            return;
        }
        self.song = index;
        if index.is_some() {
            self.analyzer.song_start();
            self.song_starts += 1;
        }
    }
}

/// The layers the grid state tracks: the compositor's stack, and the APC mini's pad columns.
pub const GRID_LAYERS: usize = 8;

/// Bar lines a queued launch may wait before its mark is dropped (a phrase is four bars).
pub const QUEUE_PATIENCE_BARS: u8 = 8;

/// How often the whole pad grid is sent again.
pub const LED_REFRESH: Duration = Duration::from_secs(2);

/// What the session grid is doing, per layer: for the control window's cells and the pad LEDs.
///
/// `mosh-show` keeps its queue to itself, so this is rebuilt from what goes in (the launch and
/// stop events of a frame) and what comes out (the clip each layer draws): a launch is *queued*
/// from the frame it is asked for until the layer draws that slot's clip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GridState {
    /// The clip each layer draws.
    pub playing: [Option<ClipId>; GRID_LAYERS],
    /// The scene row each layer's clip was launched from, when the grid has it.
    pub scene: [Option<u16>; GRID_LAYERS],
    /// The scene row waiting for its bar line on each layer.
    pub queued: [Option<u16>; GRID_LAYERS],
    /// Bit per layer: a stop is waiting for its bar line.
    pub stopping: u8,
}

impl GridState {
    /// Record this frame's launch and stop requests.
    pub fn note_requests(&mut self, grid: &SessionGrid, events: &[ControlEvent]) {
        let cell = |layer: usize, scene: usize| {
            grid.scenes
                .get(scene)
                .and_then(|row| row.cells.get(layer).copied().flatten())
        };
        for event in events {
            match *event {
                ControlEvent::LaunchClip { layer, scene }
                    if layer < GRID_LAYERS && cell(layer, scene).is_some() =>
                {
                    self.queued[layer] = Some(scene as u16);
                    self.stopping &= !(1 << layer);
                }
                ControlEvent::LaunchScene(scene) => {
                    for layer in 0..GRID_LAYERS {
                        if cell(layer, scene).is_some() {
                            self.queued[layer] = Some(scene as u16);
                            self.stopping &= !(1 << layer);
                        }
                    }
                }
                ControlEvent::StopLayer(layer) if layer < GRID_LAYERS => {
                    self.queued[layer] = None;
                    if self.playing[layer].is_some() {
                        self.stopping |= 1 << layer;
                    }
                }
                _ => {}
            }
        }
    }

    /// Fold in what each layer drew this frame: a queued slot whose clip is now on its layer is
    /// playing, a stopped layer that is empty has stopped.
    pub fn settle(&mut self, grid: &SessionGrid, playing: &[Option<ClipId>]) {
        let cell = |layer: usize, scene: u16| {
            grid.scenes
                .get(usize::from(scene))
                .and_then(|row| row.cells.get(layer).copied().flatten())
        };
        for layer in 0..GRID_LAYERS {
            let now = playing.get(layer).copied().flatten();
            self.playing[layer] = now;
            if let Some(scene) = self.queued[layer]
                && now.is_some()
                && cell(layer, scene) == now
            {
                self.scene[layer] = Some(scene);
                self.queued[layer] = None;
            }
            if now.is_none() {
                self.stopping &= !(1 << layer);
                self.scene[layer] = None;
                continue;
            }
            // A clip the show launched by itself (a follow action, Autopilot, the arrangement):
            // the row it came from is the first one that holds it on this layer, if any does.
            if self.scene[layer].is_none_or(|scene| cell(layer, scene) != now) {
                self.scene[layer] = grid
                    .scenes
                    .iter()
                    .position(|row| row.cells.get(layer).copied().flatten() == now)
                    .map(|scene| scene as u16);
            }
        }
    }
}

/// The three event lamps (BUILD, DROP, BREAKDOWN): an event lights its lamp, which then fades,
/// so a flag that lasts one frame is visible in a window that paints ten times a second.
#[derive(Clone, Copy, Debug, Default)]
pub struct Lamps {
    lit_at: [Option<Instant>; 3],
}

impl Lamps {
    /// How long a lamp takes to fade out.
    pub const FADE: Duration = Duration::from_millis(1_500);

    /// Light the lamps of this frame's events. A drop ends the build it resolves.
    pub fn note(&mut self, events: EventFlags, now: Instant) {
        if events.contains(EventFlags::BUILD_START) {
            self.lit_at[0] = Some(now);
        }
        if events.contains(EventFlags::DROP) {
            self.lit_at[1] = Some(now);
            self.lit_at[0] = None;
        }
        if events.contains(EventFlags::BREAKDOWN) {
            self.lit_at[2] = Some(now);
        }
    }

    /// Each lamp's brightness, 1 when just lit down to 0, in steps of a tenth so an idle window
    /// is not repainted for a change nobody can see.
    pub fn levels(&self, now: Instant) -> [f32; 3] {
        self.lit_at.map(|at| match at {
            Some(at) => {
                let age = now.saturating_duration_since(at).as_secs_f32();
                let level = (1.0 - age / Self::FADE.as_secs_f32()).clamp(0.0, 1.0);
                (level * 10.0).ceil() / 10.0
            }
            None => 0.0,
        })
    }
}

/// A bar line, by the same rule the show engine uses: the analysis' `BAR` flag, or the bar counter
/// or phase moving, and never twice for a position that did not move forward.
fn crossed_bar(prev: Option<&mosh_core::AnalysisFrame>, f: &mosh_core::AnalysisFrame) -> bool {
    /// Frame phases are `f32`, so a boundary derived from one carries about 1e-7 of a beat.
    const EPS: f64 = 1e-4;
    let Some(prev) = prev else {
        return f.events.contains(EventFlags::BAR);
    };
    if f.ppq <= prev.ppq + EPS {
        return false;
    }
    f.events.contains(EventFlags::BAR) || f.bar_index != prev.bar_index || f.bar_phase < prev.bar_phase
}

/// The project the app runs with when it is started without one: an empty show in Autopilot over
/// a 24-scene grid, so pressing play on nothing still draws something. Twelve web scenes and twelve
/// style scenes; the retro web scenes (`catalog::LEGACY`) are left out.
///
/// Every scene clip carries a light datamosh, and the drops a heavy one. The
/// amounts are in `SCENE_MOSH` and about four clips in five enter on a Datamosh (`default_transition`).
pub fn default_project() -> Project {
    // What each row plays on the bottom layer and, added over it, on the top one; and its palette.
    // The Depth and Light scenes are paired by hand with a mostly black picture: anything fuller
    // added over real perspective hides it.
    const ROWS: [(&str, &str, u16); 24] = [
        ("tunnel", "moire", 0),
        ("loom", "spectrum", 3),
        ("depth_liquid", "light_ink", 5),
        ("numogram", "cells", 5),
        ("flesh", "aura-mesh", 1),
        ("depth_gates", "light_rush", 6),
        ("rotor", "vortex", 6),
        ("moire", "kaleido", 2),
        ("light_op", "depth_liquid", 1),
        ("spectrum", "reaction", 4),
        ("cells", "contour-field", 7),
        ("light_lasers", "depth_gates", 3),
        ("aura-mesh", "glass-refract", 1),
        ("vortex", "silk-ribbon", 4),
        ("depth_gyroid", "light_ink", 3),
        ("kaleido", "swarm", 6),
        ("reaction", "tunnel", 2),
        ("light_rush", "light_lasers", 4),
        ("contour-field", "loom", 5),
        ("glass-refract", "numogram", 0),
        ("depth_monolith", "light_lasers", 4),
        ("silk-ribbon", "flesh", 7),
        ("swarm", "rotor", 3),
        ("light_ink", "depth_liquid", 2),
    ];

    let layers = vec![
        Layer::default(),
        Layer {
            kind: mosh_core::LayerKind::Visualizer,
            blend: BlendMode::Add,
            opacity: 0.6,
            internal_scale: 0.5,
        },
    ];

    let mut default_mods = [ParamMod::default(); 8];
    default_mods[1] = ParamMod {
        source: AudioModSource::Low,
        amount: 0.28,
    };
    default_mods[2] = ParamMod {
        source: AudioModSource::Mid,
        amount: 0.22,
    };
    // Not p3: it picks one of three variants in the classic scenes, and a hit would flip it.
    default_mods[4] = ParamMod {
        source: AudioModSource::Brightness,
        amount: 0.20,
    };

    let mut clips = Vec::with_capacity(ROWS.len() * layers.len());
    let mut scenes = Vec::with_capacity(ROWS.len());
    for (row, &(bottom, top, base_pal)) in ROWS.iter().enumerate() {
        let mut cells = Vec::with_capacity(layers.len());
        for layer in 0..layers.len() {
            let id = (row * layers.len() + layer) as u32 + 1;
            let visualizer = if layer == 0 { bottom } else { top };
            let palette = if layer == 0 {
                base_pal
            } else {
                (base_pal + 2) % 8
            };
            let pulse_depth = if layer == 0 {
                [0.12, 0.24, 0.38, 0.52]
            } else {
                [0.18, 0.32, 0.46, 0.62]
            };
            let transform_react = if layer == 1 {
                TransformReact {
                    source: AudioModSource::Beat,
                    mode: TransformMotionMode::Wiggle,
                    move_x: 0.08,
                    move_y: 0.08,
                    scale: 0.12,
                    rotation: 0.06,
                    variability: 0.45,
                    smooth: 0.65,
                }
            } else {
                TransformReact::default()
            };
            clips.push(Clip {
                id,
                name: format!("{visualizer} {row}"),
                visualizer: visualizer.to_string(),
                params: ClipParams {
                    palette,
                    ..ClipParams::default()
                },
                ranges: default_clip_ranges(row, layer, visualizer),
                pulse_depth,
                param_mods: default_mods,
                effects: vec![EffectSlot {
                    kind: EffectKind::Mosh,
                    amount: default_mosh(visualizer).0,
                    param: 0.0,
                }],
                transition_in: default_transition(row, visualizer),
                custom_transition: false,
                follow: FollowAction::None,
                follow_after_bars: 8,
                react_to_events: true,
                video: None,
                transform: mosh_core::ClipTransform::default(),
                transform_react,
            });
            cells.push(Some(id));
        }
        scenes.push(SceneRow {
            name: format!("scene {}", row + 1),
            cells,
        });
    }

    Project {
        mode: ShowMode::Autopilot,
        clips,
        session: SessionGrid {
            layers,
            scenes,
            quantize: LaunchQuantize::Bar,
            default_transition: Transition {
                kind: TransitionKind::Datamosh,
                beats: 2.0,
            },
            use_default_transition: true,
        },
        ..Project::default()
    }
}

/// The default show's datamosh per scene: `(amount, transition beats)`.
///
/// Light on purpose: from about 0.5 up the smear outlives the scene under it, and a grid of heavy
/// ones looks like one scene. A soft, symmetric look takes the least (`kaleido` 0.15, where more
/// would smear the symmetry away) and a dense, moving one the most (`swarm` 0.40). Autopilot
/// plays the heavy mosh itself, on the drops (`mosh-show`), so a low number here does not make a
/// drop light. The beats are the length of the clip's Datamosh entry; `mosh-visuals` keeps the
/// carried buffer running for the whole of it.
///
/// How energetic a scene is, which is what Autopilot picks by, is in `mosh_show::energy`.
const SCENE_MOSH: &[(&str, f32, f32)] = &[
    ("tunnel", 0.25, 2.0),
    ("loom", 0.30, 3.0),
    ("numogram", 0.20, 2.0),
    ("flesh", 0.35, 3.0),
    ("rotor", 0.30, 3.0),
    ("moire", 0.25, 2.0),
    ("spectrum", 0.30, 3.0),
    ("cells", 0.35, 3.0),
    ("aura-mesh", 0.20, 2.0),
    ("vortex", 0.35, 4.0),
    ("kaleido", 0.15, 1.0),
    ("reaction", 0.40, 4.0),
    ("contour-field", 0.30, 3.0),
    ("glass-refract", 0.15, 1.0),
    ("silk-ribbon", 0.35, 4.0),
    ("swarm", 0.40, 4.0),
    ("light_ink", 0.20, 4.0),
    ("depth_gyroid", 0.15, 2.0),
    ("depth_liquid", 0.15, 2.0),
    ("light_op", 0.15, 1.0),
    ("depth_monolith", 0.15, 2.0),
    ("depth_gates", 0.20, 2.0),
    ("light_lasers", 0.20, 1.0),
    ("light_rush", 0.30, 2.0),
];

/// The mosh the default show puts on `visualizer`, as `(amount, transition beats)`.
///
/// The fluid is a layer visualizer rather than one of the grid's scenes: it stirs the mosh with
/// its own velocity instead of being smeared by it, so it keeps a moderate amount if a show puts
/// it in the default grid. Anything the table does not name gets the same moderate amount.
fn default_mosh(visualizer: &str) -> (f32, f32) {
    if visualizer == "fluid" {
        return (0.25, 2.0);
    }
    SCENE_MOSH
        .iter()
        .find(|(id, ..)| *id == visualizer)
        .map(|&(_, amount, beats)| (amount, beats))
        .unwrap_or((0.25, 2.0))
}

/// How a default clip enters: a Datamosh on four grid rows in five, a Cut on the fifth
/// (rows 4, 9, 14 and 19), which is the web app's `R()<.2?0:2` without the
/// random draw.
fn default_transition(row: usize, visualizer: &str) -> Transition {
    if row % 5 == 4 {
        Transition::default()
    } else {
        Transition {
            kind: TransitionKind::Datamosh,
            beats: default_mosh(visualizer).1,
        }
    }
}

/// Four escalating `[lo..hi]` intensity brackets so Level 1 stays restrained and Level 4 hits peak.
///
/// `p3` of a classic scene is a choice of three variants, not an amount: it gets one value, so the
/// beat pulse, which moves every parameter inside its range, cannot flip the picture on each hit.
fn default_clip_ranges(row: usize, layer: usize, visualizer: &str) -> [[ParamRange; 8]; 4] {
    let classic = mosh_shaders::VISUALIZERS.iter().any(|info| info.id == visualizer);
    let variant = ((row % 3) as f32 + 0.5) / 3.0;
    const TIERS: [(f32, f32); 4] = [
        (0.14, 0.46),
        (0.24, 0.64),
        (0.34, 0.80),
        (0.44, 0.92),
    ];
    let mut out = [[ParamRange::default(); 8]; 4];
    for (tier_idx, &(base_lo, base_hi)) in TIERS.iter().enumerate() {
        for (param_idx, slot) in out[tier_idx].iter_mut().enumerate() {
            let spread = ((row + param_idx) % 3) as f32 * 0.02;
            let lo = (base_lo + spread).clamp(0.05, 0.80);
            let hi = (base_hi + (layer as f32) * 0.05 + spread).clamp(lo + 0.15, 0.98);
            *slot = if classic && param_idx == 3 {
                ParamRange { lo: variant, hi: variant }
            } else {
                ParamRange { lo, hi }
            };
        }
    }
    out
}

/// A clip with nothing set but its visualizer, for tests and defaults.
pub fn simple_clip(id: u32, visualizer: &str) -> Clip {
    Clip {
        id,
        name: format!("clip {id}"),
        visualizer: visualizer.to_string(),
        params: ClipParams::default(),
        ranges: [[ParamRange::default(); 8]; 4],
        pulse_depth: [0.0; 4],
        param_mods: [mosh_core::ParamMod::default(); 8],
        effects: Vec::new(),
        transition_in: Transition::default(),
        custom_transition: false,
        follow: FollowAction::None,
        follow_after_bars: 4,
        react_to_events: false,
        video: None,
        transform: mosh_core::ClipTransform::default(),
        transform_react: mosh_core::TransformReact::default(),
    }
}

/// An arrangement with one lane and one clip per span, for tests.
pub fn arrangement_project(spans: &[(u32, f64, f64)], songs: &[(&str, f64)]) -> Project {
    Project {
        mode: ShowMode::Arrangement,
        clips: spans.iter().map(|(id, _, _)| simple_clip(*id, "tunnel")).collect(),
        arrangement: mosh_core::Arrangement {
            songs: songs
                .iter()
                .map(|(name, start_ppq)| SongMarker {
                    name: (*name).to_string(),
                    start_ppq: *start_ppq,
                })
                .collect(),
            lanes: vec![
                spans
                    .iter()
                    .map(|(id, start_ppq, end_ppq)| ArrClip {
                        clip: *id,
                        start_ppq: *start_ppq,
                        end_ppq: *end_ppq,
                    })
                    .collect(),
            ],
            sig_map: Vec::new(),
        },
        session: SessionGrid {
            layers: vec![Layer::default()],
            scenes: Vec::new(),
            quantize: LaunchQuantize::Bar,
            ..SessionGrid::default()
        },
        ..Project::default()
    }
}

/// What the control window's title says, given one frame's state.
///
/// Pure, so the title's content (and the "redraw only on change" rule) is testable without a
/// window. `None` means the title is unchanged and must not be set again.
pub fn title_for(previous: Option<&str>, status: &Status) -> Option<String> {
    let next = format!(
        "ilanaVisual · {} · {} · {:.1} BPM · bar {} ({:.0}%) · L{} · GPU {:.2} ms · CPU {:.2} ms",
        status.mode,
        status.source,
        status.tempo_bpm,
        status.bar + 1,
        status.bar_phase * 100.0,
        status.level,
        status.gpu_ms,
        status.cpu_ms,
    );
    if previous == Some(next.as_str()) {
        None
    } else {
        Some(next)
    }
}

/// The numbers the control window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Status {
    pub mode: ModeName,
    pub source: SourceName,
    pub tempo_bpm: f32,
    pub bar: i64,
    pub bar_phase: f32,
    pub level: u8,
    pub gpu_ms: f32,
    pub cpu_ms: f32,
    /// The playhead in beats: Live's when the plugin is the source, the tracker's otherwise.
    pub ppq: f64,
    /// Live's transport is running.
    pub transport: bool,
    /// Continuous intensity, 0..1.
    pub intensity: f32,
    /// BUILD, DROP, BREAKDOWN lamps, 0..1 each (see [`Lamps`]).
    pub lamps: [f32; 3],
    /// The song marker the playhead is in.
    pub song: Option<u16>,
    /// The clip each layer draws.
    pub playing: [Option<ClipId>; GRID_LAYERS],
    /// The scene row each layer's clip came from.
    pub scene: [Option<u16>; GRID_LAYERS],
    /// The scene row queued on each layer.
    pub queued: [Option<u16>; GRID_LAYERS],
    /// Bit per layer: a stop is queued.
    pub stopping: u8,
    /// Automation is frozen (`ControlEvent::Lock`).
    pub locked: bool,
    /// Autopilot shows a calm scene because nothing is playing.
    pub resting: bool,
    /// An APC mini is attached.
    pub pads: bool,
    /// Manual / tap-tempo BPM override is currently active.
    pub manual_bpm: bool,
    /// True when transport/BPM is synced to external MIDI Clock (`0xF8`).
    pub midi_sync: bool,
    /// Which clock currently owns tempo and phase.
    pub tempo_source: TempoSource,
    /// 24-band Mel spectrum quantized to 32 steps (0..=248), so silent/idle frames compare equal.
    pub mel: [u8; 24],
    /// Quantized live modulation signals `[low, mid, high, loudness, brightness, onset, beat]` (0..=248).
    pub mod_levels: [u8; 7],
}

impl Status {
    /// The status line of one frame. The frame times are rounded to a tenth of a millisecond and
    /// the playhead to a sixteenth of a beat, so two frames that would paint the same window
    /// compare equal and the control window is left alone.
    pub fn from_frame(frame: &Frame, gpu_ms: f32, cpu_ms: f32, lamps: [f32; 3]) -> Status {
        let round = |value: f32, steps: f32| (value * steps).round() / steps;
        let q = |v: f32| ((v.clamp(0.0, 1.0) * 31.0).round() as u8) * 8;
        let mel = frame.analysis.mel.map(q);
        let beat = mosh_show::mapping::beat_pulse(frame.analysis.beat_phase);
        let mod_levels = [
            q(frame.analysis.bands[0]),
            q(frame.analysis.bands[1]),
            q(frame.analysis.bands[2]),
            q(frame.analysis.loudness),
            q(frame.analysis.brightness),
            q(frame.analysis.onset),
            q(beat),
        ];
        Status {
            mode: frame.mode.into(),
            source: SourceName(frame.source),
            tempo_bpm: round(frame.analysis.tempo_bpm, 10.0),
            bar: frame.analysis.bar_index,
            bar_phase: round(frame.analysis.bar_phase, 16.0),
            level: frame.analysis.level,
            gpu_ms: round(gpu_ms, 10.0),
            cpu_ms: round(cpu_ms, 10.0),
            ppq: (frame.analysis.ppq * 16.0).round() / 16.0,
            transport: frame.analysis.playing,
            intensity: round(frame.analysis.intensity, 50.0),
            lamps,
            song: frame.song.map(|song| song as u16),
            playing: frame.grid.playing,
            scene: frame.grid.scene,
            queued: frame.grid.queued,
            stopping: frame.grid.stopping,
            locked: frame.locked,
            resting: frame.resting,
            pads: frame.pads,
            manual_bpm: frame.manual_bpm,
            midi_sync: frame.midi_sync,
            tempo_source: frame.tempo_source,
            mel,
            mod_levels,
        }
    }
}

/// The control window's title: the app, the show's file and whether it has unsaved edits.
pub fn window_title(path: Option<&str>, modified: bool) -> String {
    let name = path
        .map(|path| path.rsplit(['/', '\\']).next().unwrap_or(path))
        .filter(|name| !name.is_empty())
        .unwrap_or("untitled show");
    format!("ilanaVisual - {name}{}", if modified { " *" } else { "" })
}

/// `ShowMode` as the title spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModeName {
    #[default]
    Arrangement,
    Session,
    Autopilot,
}

impl From<ShowMode> for ModeName {
    fn from(mode: ShowMode) -> Self {
        match mode {
            ShowMode::Arrangement => ModeName::Arrangement,
            ShowMode::Session => ModeName::Session,
            ShowMode::Autopilot => ModeName::Autopilot,
        }
    }
}

impl std::fmt::Display for ModeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ModeName::Arrangement => "arrangement",
            ModeName::Session => "session",
            ModeName::Autopilot => "autopilot",
        })
    }
}

/// `SourceKind` as the title spells it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceName(pub SourceKind);

impl std::fmt::Display for SourceName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.label())
    }
}

/// The stage placement of a monitor list, as the shell reports it in the startup log.
pub fn stage_placement_label(placement: StagePlacement, monitors: &[MonitorInfo]) -> String {
    let name_of = |index: u32, fallback: &str| {
        monitors
            .iter()
            .find(|monitor| monitor.index == index)
            .map(|monitor| monitor.name.clone())
            .unwrap_or_else(|| fallback.to_string())
    };
    match placement {
        StagePlacement::Fullscreen(index) => {
            format!("stage on {} (fullscreen)", name_of(index, "monitor"))
        }
        StagePlacement::Laptop(index) => {
            format!("stage on {} (borderless)", name_of(index, "laptop screen"))
        }
        StagePlacement::Hidden => "stage hidden (no monitor)".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyboard on some port, like `ApcInput` with a controller that is not an APC mini.
    struct Keyboard;

    impl ControlSource for Keyboard {
        fn poll(&mut self, _out: &mut Vec<ControlEvent>) {}

        fn label(&self) -> &'static str {
            "apc"
        }

        fn is_pad_controller(&self) -> bool {
            false
        }
    }

    #[test]
    fn auto_takes_only_an_apc_mini_until_the_show_needs_another_port() {
        assert_eq!(port_choice(None, false, false), PortChoice::ApcOnly);
        assert_eq!(port_choice(Some("  "), false, false), PortChoice::ApcOnly);
        assert_eq!(port_choice(None, true, false), PortChoice::Any);
        assert_eq!(port_choice(None, false, true), PortChoice::Any);
        assert_eq!(port_choice(Some("loopMIDI"), false, false), PortChoice::Named("loopMIDI".to_string()));
    }

    struct Tone;

    impl AudioSource for Tone {
        fn poll(&mut self, out: &mut Vec<AudioBlock>) -> bool {
            out.push(AudioBlock {
                transport: None,
                sample_rate: 48_000,
                channels: 1,
                samples: vec![0.5; 256],
            });
            true
        }

        fn label(&self) -> &'static str {
            "tone"
        }
    }

    /// Live goes away and Windows takes 300 ms to open the output: the frames go on meanwhile.
    #[test]
    fn a_slow_capture_device_does_not_hold_a_frame() {
        let mut mux = InputMux::new(None, None);
        mux.auto_open = true;
        mux.capture_cfg.allow_plugin = false;
        mux.open_capture = |_, _| {
            std::thread::sleep(Duration::from_millis(300));
            Some(Box::new(Tone))
        };
        let started = Instant::now();
        let (mut slowest, mut out) = (Duration::ZERO, Vec::new());
        while mux.active() != SourceKind::Loopback {
            assert!(started.elapsed() < Duration::from_secs(5), "never opened");
            let frame = Instant::now();
            mux.poll(frame, &mut out);
            slowest = slowest.max(frame.elapsed());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!out.is_empty() || mux.poll(Instant::now(), &mut out) == SourceKind::Loopback);
        assert!(slowest < Duration::from_millis(100), "a frame waited {slowest:?}");
    }

    #[test]
    fn a_controller_found_for_another_need_is_not_kept() {
        let mut controls = Controls::new(Vec::new());
        controls.auto_open = true;
        controls.retry_at = Some(Instant::now());
        controls.opening.start("test", || (PortChoice::Any, None));
        while controls.opening.running() {
            controls.take_controller();
        }
        assert_eq!(controls.retry_at, None, "looks again at once");
    }

    #[test]
    fn a_port_opened_to_learn_is_given_back_when_nothing_was_learned() {
        let now = Instant::now();
        let mut controls = Controls::new(vec![Box::new(Keyboard)]);
        controls.auto_open = true;
        // No looking for real ports in this test.
        controls.retry_at = Some(now);
        controls.health_check_at = Some(now);
        let mut out = Vec::new();

        let mut armed = Some(ControlEvent::ToggleBlackout);
        controls.poll_learn(&mut out, now, &mut armed);
        assert!(!controls.missing("apc"), "kept while learning");

        controls.poll_learn(&mut out, now, &mut None);
        assert!(controls.missing("apc"), "nothing learned: Live may have it");
    }
}
