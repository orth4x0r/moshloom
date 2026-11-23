//! Input from controllers and the Moshloom Control plugin, already decoded.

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
