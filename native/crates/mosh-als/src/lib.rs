//! `mosh-als`: Ableton Live Sample Analysis (`.asd`) parser and warp-grid transport helper.
//!
//! Reads binary, XML, and gzipped-XML `.asd` sidecar files written beside analyzed audio tracks
//! (`<track>.<ext>.asd` or `<track>.asd`), resolves companion playable audio files, and
//! interpolates beat/tempo [`mosh_core::Transport`] frames from Ableton warp markers.

pub mod asd;
pub use asd::{
    AsdError, AsdInfo, WarpMarker, find_companion_asd, find_companion_audio, is_asd_path,
    is_playable_audio, read_asd,
};
