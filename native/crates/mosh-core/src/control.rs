//! Input from controllers and the Moshloom Control plugin, already decoded.

use crate::show::EffectKind;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ControlEvent {
    LaunchClip { layer: usize, scene: usize },
    LaunchScene(usize),
    StopLayer(usize),
    /// Freeze automation (follow actions, intensity-driven changes); manual launches still work.
    Lock(bool),
    BackToArrangement,
    SetParam { layer: usize, index: usize, value: f32 },
    SetOpacity { layer: usize, value: f32 },
    /// Added to the analysed intensity, -1..1.
    IntensityBias(f32),
    SelectSong(usize),
    /// Resolume-style A/B crossfader position, 0.0 (full A) .. 1.0 (full B).
    SetCrossfader(f32),
    /// Master output dimmer, 0.0 .. 1.0.
    SetMasterOpacity(f32),
    /// Toggle instant master blackout.
    ToggleBlackout,
    /// Toggle master frame hold / freeze.
    ToggleHold,
    /// Toggle layer bypass (mute).
    ToggleBypass(usize),
    /// Toggle layer solo.
    ToggleSolo(usize),
    /// Tap-tempo beat pulse (sets manual BPM & resyncs beat phase).
    TapTempo,
    /// Live default transition duration in beats (0..=16).
    SetDefaultTransitionBeats(f32),
    /// Mix of a device in the master chain, 0.0 .. 1.0. Nothing happens while it is not there.
    SetMasterEffect { kind: EffectKind, value: f32 },
}

impl ControlEvent {
    /// True when `self` and `other` target the same control (ignoring the continuous float payload).
    pub fn same_target(self, other: ControlEvent) -> bool {
        use ControlEvent as E;
        match (self, other) {
            (
                E::LaunchClip { layer: l1, scene: s1 },
                E::LaunchClip { layer: l2, scene: s2 },
            ) => l1 == l2 && s1 == s2,
            (E::LaunchScene(a), E::LaunchScene(b)) => a == b,
            (E::StopLayer(a), E::StopLayer(b)) => a == b,
            (E::Lock(_), E::Lock(_)) => true,
            (E::BackToArrangement, E::BackToArrangement) => true,
            (
                E::SetParam { layer: l1, index: i1, .. },
                E::SetParam { layer: l2, index: i2, .. },
            ) => l1 == l2 && i1 == i2,
            (E::SetOpacity { layer: l1, .. }, E::SetOpacity { layer: l2, .. }) => l1 == l2,
            (E::IntensityBias(_), E::IntensityBias(_)) => true,
            (E::SelectSong(a), E::SelectSong(b)) => a == b,
            (E::SetCrossfader(_), E::SetCrossfader(_)) => true,
            (E::SetMasterOpacity(_), E::SetMasterOpacity(_)) => true,
            (E::ToggleBlackout, E::ToggleBlackout) => true,
            (E::ToggleHold, E::ToggleHold) => true,
            (E::ToggleBypass(a), E::ToggleBypass(b)) => a == b,
            (E::ToggleSolo(a), E::ToggleSolo(b)) => a == b,
            (E::TapTempo, E::TapTempo) => true,
            (E::SetDefaultTransitionBeats(_), E::SetDefaultTransitionBeats(_)) => true,
            (E::SetMasterEffect { kind: a, .. }, E::SetMasterEffect { kind: b, .. }) => a == b,
            _ => false,
        }
    }
}

/// One persisted MIDI learn mapping (`(status, data1)` -> template `ControlEvent`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MidiBinding {
    /// Raw MIDI status byte, channel included (e.g. `0x90` note on ch 1, `0xB0` CC ch 1).
    pub status: u8,
    /// Note or CC number (`0..=127`).
    pub data1: u8,
    /// What this control triggers; continuous templates take the incoming MIDI value.
    pub event: ControlEvent,
}

impl MidiBinding {
    /// Human-readable short badge, e.g. `Ch1 CC7` or `Ch1 N36`.
    pub fn short_label(self) -> String {
        let ch = (self.status & 0x0F) + 1;
        let kind = match self.status & 0xF0 {
            0xB0 => "CC",
            0x80 | 0x90 => "N",
            0xC0 => "PC",
            _ => "M",
        };
        format!("Ch{ch} {kind}{}", self.data1)
    }
}
