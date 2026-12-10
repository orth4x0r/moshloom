//! mosh-midi: the Akai APC mini and MIDI learn.
//!
//! See docs/superpowers/plans/2026-11-17-native-port.md, Task 1.10.
//!
//! The decoding is pure and lives in [`apc_mini`] and [`learn`]; the `midir` part here is a
//! thin port layer. A controller is only used while building and rehearsing a show, never
//! during a set, so nothing here is on the audio path.
//!
//! ```no_run
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use mosh_midi::{Controller, PadColor};
//!
//! let mut ctl = Controller::open_apc_mini()?;
//! for event in ctl.poll() {
//!     println!("{event:?}");
//! }
//! ctl.set_pad(0, 0, PadColor::Green);
//! # Ok(())
//! # }
//! ```

pub mod apc_mini;
pub mod clock;
pub mod learn;

pub use apc_mini::{
    ApcModel, PadColor, bipolar, decode_apc_mini, decode_apc_mini_model, decode_control_note,
    normalise, pad_led_bytes,
};
pub use clock::{MidiClock, MidiClockEvent, MidiClockSnapshot, decode_clock};
pub use learn::{LearnBinding, MidiLearn};

use std::fmt;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort, MidiOutput, MidiOutputConnection};
use mosh_core::ControlEvent;

/// Name the app registers with the MIDI backend.
pub const CLIENT_NAME: &str = "moshloom";

/// Messages buffered between the MIDI backend thread and `poll`.
///
/// The backend callback never blocks; 512 slots hold over 7 seconds even at 180 BPM × 24 PPQN so
/// real-time clock ticks are not dropped when the UI/render loop sleeps deeply while idle.
const QUEUE: usize = 512;
type MidiPacket = (Instant, Vec<u8>);

/// What can go wrong while opening a controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MidiError {
    /// No port name contained "APC MINI".
    NoApcMini,
    /// The MIDI backend itself could not be opened.
    Init(String),
    /// The APC mini port exists but could not be connected.
    Connect(String),
}

impl fmt::Display for MidiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MidiError::NoApcMini => f.write_str("no APC mini MIDI port found"),
            MidiError::Init(e) => write!(f, "MIDI backend unavailable: {e}"),
            MidiError::Connect(e) => write!(f, "APC mini port could not be opened: {e}"),
        }
    }
}

impl std::error::Error for MidiError {}

/// An open MIDI controller (APC mini or generic MIDI Learn input), its queue and its learned controls.
pub struct Controller {
    model: ApcModel,
    /// True only when connected to a genuine Akai APC mini; generic MIDI ports only fire learned
    /// bindings so ordinary keyboards/faderboxes never trigger unintended APC clip launches.
    is_apc: bool,
    /// OS port name this controller was opened from (used for UI display and hot-plug checks).
    port_name: String,
    learn: MidiLearn,
    /// Held for its lifetime: dropping the connection closes the port.
    _input: Option<MidiInputConnection<SyncSender<MidiPacket>>>,
    output: Option<MidiOutputConnection>,
    rx: Receiver<MidiPacket>,
    clock: MidiClock,
}

impl Controller {
    /// Opens the first APC mini input and, when it exists, the matching output for pad LEDs.
    ///
    /// The output is optional: without it the pads cannot be lit, but launches still arrive.
    /// A machine with no APC mini gets [`MidiError::NoApcMini`].
    pub fn open_apc_mini() -> Result<Controller, MidiError> {
        let mut midi_in = MidiInput::new(CLIENT_NAME).map_err(|e| MidiError::Init(e.to_string()))?;
        // Keep real-time Clock/Start/Continue/Stop/SPP (`Ignore::Time` would filter 0xF8).
        midi_in.ignore(Ignore::SysexAndActiveSense);

        let ports = midi_in.ports();
        let (port, model, port_name) = find_apc_port(&midi_in, &ports).ok_or(MidiError::NoApcMini)?;

        let (tx, rx) = sync_channel(QUEUE);
        let input = midi_in
            .connect(
                &port,
                CLIENT_NAME,
                move |_timestamp, message, tx: &mut SyncSender<MidiPacket>| {
                    // Never block the MIDI backend thread.
                    if let Err(TrySendError::Full(_)) = tx.try_send((Instant::now(), message.to_vec())) {
                        // Dropped: the app has not polled in a long time.
                    }
                },
                tx,
            )
            .map_err(|e| MidiError::Connect(e.kind().to_string()))?;

        let output = open_output(&port_name, model);

        Ok(Controller {
            model,
            is_apc: true,
            port_name,
            learn: MidiLearn::default(),
            _input: Some(input),
            output,
            rx,
            clock: MidiClock::new(),
        })
    }

    /// Opens a specific MIDI input port by friendly name (exact match first, then substring).
    /// Automatically enables APC mini pad mapping and LED feedback if the port is an APC mini.
    pub fn open_port(wanted: &str) -> Result<Controller, MidiError> {
        let mut midi_in = MidiInput::new(CLIENT_NAME).map_err(|e| MidiError::Init(e.to_string()))?;
        midi_in.ignore(Ignore::SysexAndActiveSense);
        let ports = midi_in.ports();
        let needle = wanted.to_lowercase();
        let mut chosen: Option<(MidiInputPort, String)> = None;
        for port in ports {
            let Ok(name) = midi_in.port_name(&port) else {
                continue;
            };
            if name == wanted {
                chosen = Some((port, name));
                break;
            }
            if chosen.is_none() && name.to_lowercase().contains(&needle) {
                chosen = Some((port, name));
            }
        }
        let (port, port_name) = chosen.ok_or(MidiError::NoApcMini)?;
        let apc_model = ApcModel::from_port_name(&port_name);
        let (tx, rx) = sync_channel(QUEUE);
        let input = midi_in
            .connect(
                &port,
                CLIENT_NAME,
                move |_timestamp, message, tx: &mut SyncSender<MidiPacket>| {
                    if let Err(TrySendError::Full(_)) = tx.try_send((Instant::now(), message.to_vec())) {}
                },
                tx,
            )
            .map_err(|e| MidiError::Connect(e.kind().to_string()))?;
        let output = apc_model.and_then(|model| open_output(&port_name, model));
        Ok(Controller {
            model: apc_model.unwrap_or(ApcModel::Mk1),
            is_apc: apc_model.is_some(),
            port_name,
            learn: MidiLearn::default(),
            _input: Some(input),
            output,
            rx,
            clock: MidiClock::new(),
        })
    }

    /// Opens the first available MIDI input port (preferring an APC mini when present) so MIDI
    /// Learn works with any connected MIDI controller, not only the APC mini.
    pub fn open_any() -> Result<Controller, MidiError> {
        if let Ok(apc) = Controller::open_apc_mini() {
            return Ok(apc);
        }
        let mut midi_in = MidiInput::new(CLIENT_NAME).map_err(|e| MidiError::Init(e.to_string()))?;
        midi_in.ignore(Ignore::SysexAndActiveSense);
        let ports = midi_in.ports();
        let port = ports.first().ok_or(MidiError::NoApcMini)?;
        let port_name = midi_in.port_name(port).unwrap_or_else(|_| "MIDI".to_string());
        let (tx, rx) = sync_channel(QUEUE);
        let input = midi_in
            .connect(
                port,
                CLIENT_NAME,
                move |_timestamp, message, tx: &mut SyncSender<MidiPacket>| {
                    if let Err(TrySendError::Full(_)) = tx.try_send((Instant::now(), message.to_vec())) {}
                },
                tx,
            )
            .map_err(|e| MidiError::Connect(e.kind().to_string()))?;
        Ok(Controller {
            model: ApcModel::Mk1,
            is_apc: false,
            port_name,
            learn: MidiLearn::default(),
            _input: Some(input),
            output: None,
            rx,
            clock: MidiClock::new(),
        })
    }

    /// Which APC model was found.
    pub fn model(&self) -> ApcModel {
        self.model
    }

    /// True when the open port is an Akai APC mini (supports built-in grid map & pad LEDs).
    pub fn is_apc(&self) -> bool {
        self.is_apc
    }

    /// The OS port name this controller is connected to.
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// Checks whether this controller's MIDI input port is still enumerated by the OS
    /// (used to detect USB unplug/replug without blocking).
    pub fn is_port_present(&self) -> bool {
        if self.port_name.is_empty() {
            return true;
        }
        port_names()
            .map(|names| names.iter().any(|n| n == &self.port_name))
            .unwrap_or(false)
    }

    /// Every control event received since the last call.
    pub fn poll(&mut self) -> Vec<ControlEvent> {
        let mut events = Vec::new();
        while let Ok((at, message)) = self.rx.try_recv() {
            if let Some(clock_ev) = decode_clock(&message) {
                self.clock.feed(clock_ev, at);
                continue;
            }
            if let Some(event) = self.decode(&message) {
                events.push(event);
            }
        }
        events
    }

    /// Poll incoming MIDI messages; if `arm_target` is `Some(template)`, the first Note-On
    /// (velocity > 0), CC, or Program Change binds to `template`, updates `self.learn`, clears
    /// `*arm_target`, and returns the new [`mosh_core::MidiBinding`].
    pub fn poll_with_learn(
        &mut self,
        arm_target: &mut Option<ControlEvent>,
    ) -> (Vec<ControlEvent>, Option<mosh_core::MidiBinding>) {
        let mut events = Vec::new();
        let mut learned = None;
        while let Ok((at, message)) = self.rx.try_recv() {
            if let Some(clock_ev) = decode_clock(&message) {
                self.clock.feed(clock_ev, at);
                continue;
            }
            if let Some(template) = *arm_target
                && let Some((status, data1)) = learnable_message(&message)
            {
                self.learn.learn(status, data1, template);
                *arm_target = None;
                learned = Some(mosh_core::MidiBinding {
                    status,
                    data1,
                    event: template,
                });
                continue;
            }
            if let Some(event) = self.decode(&message) {
                events.push(event);
            }
        }
        (events, learned)
    }

    /// Snapshot of external MIDI Clock sync at `now`, if ticks arrived within [`clock::CLOCK_TIMEOUT`].
    pub fn midi_clock(&self, now: Instant) -> Option<MidiClockSnapshot> {
        self.clock.snapshot(now)
    }

    /// Feed a raw MIDI message with an explicit arrival timestamp (clock-sync or control event).
    pub fn feed_raw_at(&mut self, at: Instant, message: &[u8]) -> Option<ControlEvent> {
        if let Some(clock_ev) = decode_clock(message) {
            self.clock.feed(clock_ev, at);
            None
        } else {
            self.decode(message)
        }
    }

    /// Lights the pad at `(x, y)`, with `y` counted from the top row.
    ///
    /// A learned binding fires the pad at the same position as `LaunchClip { layer: x, scene: y }`.
    /// Without an APC mini output port, or for a position off the grid, this does nothing.
    pub fn set_pad(&mut self, x: u8, y: u8, c: PadColor) {
        if !self.is_apc {
            return;
        }
        let Some(bytes) = pad_led_bytes(self.model, x, y, c) else {
            return;
        };
        if let Some(output) = self.output.as_mut() {
            // An unplugged controller is not an error: the LED simply does not change.
            let _ = output.send(&bytes);
        }
    }

    /// The learned controls.
    pub fn midi_learn(&self) -> &MidiLearn {
        &self.learn
    }

    /// Replaces the learned controls, e.g. with the ones loaded from a project.
    pub fn set_midi_learn(&mut self, learn: MidiLearn) {
        self.learn = learn;
    }

    /// The learned controls, for the editor that binds them.
    pub fn midi_learn_mut(&mut self) -> &mut MidiLearn {
        &mut self.learn
    }

    /// A learned binding wins over the built-in APC map; generic ports only fire learned bindings.
    fn decode(&self, message: &[u8]) -> Option<ControlEvent> {
        if let (Some(&status), Some(&data1)) = (message.first(), message.get(1))
            && self
                .learn
                .bindings()
                .iter()
                .any(|b| b.status == status && b.data1 == data1)
        {
            let value = message.get(2).copied().unwrap_or(0);
            return self.learn.map(status, data1, value);
        }
        if self.is_apc {
            decode_apc_mini_model(self.model, message)
        } else {
            None
        }
    }
}

/// Extract `(status, data1)` from a raw MIDI message eligible for MIDI Learn (Note On with
/// velocity > 0, Control Change with value > 0, or Program Change). Note Off, Note On velocity 0,
/// and CC value 0 are ignored so releasing a pad or momentary button never hijacks a fresh learn
/// arm.
pub fn learnable_message(message: &[u8]) -> Option<(u8, u8)> {
    let status = *message.first()?;
    let data1 = *message.get(1)?;
    match status & 0xF0 {
        0x90 | 0xB0 => {
            let value = message.get(2).copied().unwrap_or(0);
            (value > 0).then_some((status, data1))
        }
        0xC0 => Some((status, data1)),
        _ => None,
    }
}

/// The machine's MIDI input port names, for a controller picker.
pub fn port_names() -> Result<Vec<String>, MidiError> {
    let midi_in = MidiInput::new(CLIENT_NAME).map_err(|e| MidiError::Init(e.to_string()))?;
    Ok(midi_in
        .ports()
        .iter()
        .filter_map(|p| midi_in.port_name(p).ok())
        .collect())
}

/// First port whose name names an APC mini.
fn find_apc_port(midi_in: &MidiInput, ports: &[MidiInputPort]) -> Option<(MidiInputPort, ApcModel, String)> {
    for port in ports {
        let Ok(name) = midi_in.port_name(port) else {
            continue;
        };
        if let Some(model) = ApcModel::from_port_name(&name) {
            return Some((port.clone(), model, name));
        }
    }
    None
}

/// The output port that belongs to the input port, if the device exposes one.
fn open_output(port_name: &str, model: ApcModel) -> Option<MidiOutputConnection> {
    let midi_out = MidiOutput::new(CLIENT_NAME).ok()?;
    let ports = midi_out.ports();
    let same_name = ports.iter().find(|p| {
        midi_out.port_name(p).is_ok_and(|name| name == port_name)
    });
    let port = same_name.or_else(|| {
        ports.iter().find(|p| {
            midi_out
                .port_name(p)
                .ok()
                .and_then(|name| ApcModel::from_port_name(&name))
                == Some(model)
        })
    })?;
    // Opening the output only enables LED feedback.
    midi_out.connect(port, CLIENT_NAME).ok()
}

/// How long the app should wait before polling an idle controller again.
///
/// The APC mini sends nothing while untouched, so the app's frame loop can poll at this
/// interval without missing a gesture.
pub const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(4);

#[cfg(test)]
mod tests {
    use super::*;

    fn headless() -> Controller {
        Controller {
            model: ApcModel::Mk1,
            is_apc: true,
            port_name: String::new(),
            learn: MidiLearn::default(),
            _input: None,
            output: None,
            rx: sync_channel(QUEUE).1,
            clock: MidiClock::new(),
        }
    }

    #[test]
    fn clock_messages_never_hijack_midi_learn_and_update_clock() {
        let (tx, rx) = sync_channel(QUEUE);
        let mut controller = Controller {
            rx,
            ..headless()
        };
        let t0 = Instant::now();
        tx.send((t0, vec![0xFA])).unwrap();
        tx.send((t0 + Duration::from_millis(20), vec![0xF8])).unwrap();
        tx.send((t0 + Duration::from_millis(40), vec![0xF8])).unwrap();
        let mut armed = Some(ControlEvent::ToggleBlackout);
        let (events, learned) = controller.poll_with_learn(&mut armed);
        assert!(events.is_empty());
        assert!(learned.is_none(), "0xF8/0xFA must never bind MIDI Learn");
        assert!(armed.is_some(), "MIDI Learn stays armed across clock messages");
        let snap = controller
            .midi_clock(t0 + Duration::from_millis(45))
            .expect("clock synced");
        assert!(snap.playing);
    }

    #[test]
    fn generic_controller_only_fires_learned_bindings() {
        let mut generic = Controller {
            is_apc: false,
            ..headless()
        };
        assert!(!generic.is_apc());
        // Unlearned APC pad note does NOT trigger an accidental clip launch on a generic keyboard.
        assert_eq!(generic.decode(&[0x90, 1, 100]), None);
        generic.midi_learn_mut().learn(0xB0, 10, ControlEvent::SetCrossfader(0.0));
        assert_eq!(generic.decode(&[0xB0, 10, 127]), Some(ControlEvent::SetCrossfader(1.0)));
    }

    #[test]
    fn poll_without_ports_is_empty_and_set_pad_is_harmless() {
        let mut controller = headless();
        assert_eq!(controller.poll(), Vec::new());
        // No output port: lighting a pad is a no-op, not a panic.
        controller.set_pad(0, 0, PadColor::Green);
        controller.set_pad(9, 9, PadColor::Red);
    }

    #[test]
    fn learn_overrides_the_builtin_map() {
        let mut controller = headless();
        controller.midi_learn_mut().learn(0x90, 0, ControlEvent::LaunchScene(3));
        assert_eq!(controller.decode(&[0x90, 0, 100]), Some(ControlEvent::LaunchScene(3)));
        // Everything not learned still uses the APC map.
        assert_eq!(
            controller.decode(&[0x90, 1, 100]),
            Some(ControlEvent::LaunchClip { layer: 1, scene: 7 })
        );
    }

    #[test]
    fn error_messages_name_the_problem() {
        assert_eq!(MidiError::NoApcMini.to_string(), "no APC mini MIDI port found");
        assert!(MidiError::Init("x".into()).to_string().contains('x'));
        assert!(MidiError::Connect("y".into()).to_string().contains('y'));
    }

    #[test]
    fn learnable_message_rejects_cc_zero_and_note_on_vel_zero() {
        assert_eq!(learnable_message(&[0xB0, 20, 0]), None);
        assert_eq!(learnable_message(&[0xB0, 20, 127]), Some((0xB0, 20)));
        assert_eq!(learnable_message(&[0x90, 36, 0]), None);
        assert_eq!(learnable_message(&[0x90, 36, 100]), Some((0x90, 36)));
        assert_eq!(learnable_message(&[0x80, 36, 64]), None);
        assert_eq!(learnable_message(&[0xC0, 5]), Some((0xC0, 5)));
    }
}
