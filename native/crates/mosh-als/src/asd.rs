//! Ableton Live Sample Analysis (`.asd`) parser and warp-grid transport helper.
//!
//! Ableton writes a `<file>.<ext>.asd` sidecar beside analyzed audio files (e.g. `Song.wav.asd`
//! or `Song.mp3.asd`) storing warp markers that map physical audio seconds to musical beats.
//!
//! Supported formats:
//! * **Binary Live 8–12 `.asd`:** scans `"WarpMarker"` records across common Live header paddings
//!   and scores monotonic `(seconds, beats)` IEEE-754 `<dd` pairs with musical segment BPMs
//!   (`20..=300`), plus a fallback scan for contiguous warp-marker tables after `"SampleWarp"`.
//! * **XML / gzipped-XML `.asd`:** reads `<WarpMarker SecTime="..." BeatTime="..." />` and
//!   `<Tempo><Manual Value="..." />`.
//! * **Live 12 SQLite / markerless `.asd`:** degrades gracefully — still resolves the companion
//!   `.wav` / `.mp3` audio file so opening or dropping the `.asd` plays the track immediately.

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use mosh_core::Transport;
use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};

/// One Ableton warp marker mapping audio time (`seconds`) to musical grid position (`beats`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WarpMarker {
    pub seconds: f64,
    pub beats: f64,
}

/// Information extracted from an Ableton Live `.asd` file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AsdInfo {
    /// Warp markers sorted by `seconds`.
    pub warp_markers: Vec<WarpMarker>,
    /// Representative tempo in BPM (`20..=300`), derived from warp markers or embedded tempo.
    pub bpm: Option<f32>,
    /// Companion playable `.wav` / `.mp3` audio file found beside this `.asd`, if any.
    pub companion_audio: Option<PathBuf>,
}

impl AsdInfo {
    /// Interpolate an Ableton-style [`Transport`] at audio playback position `time_s`.
    ///
    /// Returns `None` when the `.asd` carried neither usable warp markers nor a valid BPM.
    pub fn transport_at(&self, time_s: f64, sample_pos: u64, playing: bool) -> Option<Transport> {
        let (ppq, bpm) = if self.warp_markers.len() >= 2 {
            // Find the segment bracketing `time_s` (extrapolating smoothly past either end).
            let idx = match self
                .warp_markers
                .binary_search_by(|m| m.seconds.total_cmp(&time_s))
            {
                Ok(i) => i.min(self.warp_markers.len() - 2),
                Err(0) => 0,
                Err(i) => (i - 1).min(self.warp_markers.len() - 2),
            };
            let m0 = self.warp_markers[idx];
            let m1 = self.warp_markers[idx + 1];
            let ds = m1.seconds - m0.seconds;
            let db = m1.beats - m0.beats;
            if ds <= 1e-6 || db <= 0.0 {
                let fallback_bpm = f64::from(self.bpm?);
                let ppq = m0.beats + (time_s - m0.seconds) * (fallback_bpm / 60.0);
                (ppq, fallback_bpm)
            } else {
                let bps = db / ds;
                let seg_bpm = (bps * 60.0).clamp(20.0, 300.0);
                let ppq = m0.beats + (time_s - m0.seconds) * bps;
                (ppq, seg_bpm)
            }
        } else {
            let bpm = self.bpm?;
            let anchor = self.warp_markers.first().copied().unwrap_or(WarpMarker {
                seconds: 0.0,
                beats: 0.0,
            });
            let bpm64 = f64::from(bpm);
            let ppq = anchor.beats + (time_s - anchor.seconds) * (bpm64 / 60.0);
            (ppq, bpm64)
        };

        let ppq = ppq.max(0.0);
        let bar_start_ppq = (ppq / 4.0).floor() * 4.0;
        Some(Transport {
            tempo_bpm: bpm,
            ppq,
            bar_start_ppq,
            sig_num: 4,
            sig_den: 4,
            playing,
            sample_pos: sample_pos.min(i64::MAX as u64) as i64,
        })
    }
}

/// Why an `.asd` file could not be read.
#[derive(Debug)]
pub enum AsdError {
    Io(std::io::Error),
    Empty,
}

impl fmt::Display for AsdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsdError::Io(e) => write!(f, "cannot read .asd file: {e}"),
            AsdError::Empty => write!(f, "empty .asd file"),
        }
    }
}

impl std::error::Error for AsdError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AsdError::Io(e) => Some(e),
            AsdError::Empty => None,
        }
    }
}

/// Playable companion audio extensions supported alongside Ableton `.asd` warp-grid sidecars.
const PLAYABLE_AUDIO_EXTS: &[&str] = &["wav", "mp3", "flac", "ogg", "m4a", "aac"];

/// Find the playable companion audio file (`.wav`, `.mp3`, `.flac`, `.ogg`, `.m4a`, `.aac`) for
/// an `.asd` path.
///
/// Handles both Ableton's standard `<name>.<ext>.asd` naming and `<name>.asd`.
pub fn find_companion_audio(asd_path: &Path) -> Option<PathBuf> {
    let file_name = asd_path.file_name()?.to_str()?;
    let dir = asd_path.parent().unwrap_or_else(|| Path::new(""));
    let stripped = strip_suffix_ignore_ascii_case(file_name, ".asd")?;

    // 1. Standard Ableton naming: `Track.wav.asd` -> `Track.wav`, etc.
    let direct = dir.join(stripped);
    if is_playable_audio(&direct) && direct.is_file() {
        return Some(direct);
    }

    // 2. Fallback: `Track.asd` -> check supported audio extensions in the same folder.
    for ext in PLAYABLE_AUDIO_EXTS {
        for candidate_ext in [*ext, &ext.to_ascii_uppercase()] {
            let candidate = dir.join(format!("{stripped}.{candidate_ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Find a sibling Ableton `.asd` analysis sidecar for an audio file (`Track.wav` -> `Track.wav.asd`).
pub fn find_companion_asd(audio_path: &Path) -> Option<PathBuf> {
    let file_name = audio_path.file_name()?.to_str()?;
    let dir = audio_path.parent().unwrap_or_else(|| Path::new(""));

    // Standard Ableton naming: `<file>.<ext>.asd`.
    for suffix in [".asd", ".ASD"] {
        let candidate = dir.join(format!("{file_name}{suffix}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Alternate naming: `<stem>.asd`.
    if let Some(stem) = audio_path.file_stem().and_then(|s| s.to_str()) {
        let candidate = dir.join(format!("{stem}.asd"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Read an Ableton Live `.asd` file and resolve its warp markers, BPM, and companion audio file.
pub fn read_asd<P: AsRef<Path>>(path: P) -> Result<AsdInfo, AsdError> {
    let path = path.as_ref();
    let raw = fs::read(path).map_err(AsdError::Io)?;
    if raw.is_empty() {
        return Err(AsdError::Empty);
    }

    let companion_audio = find_companion_audio(path);
    let mut info = AsdInfo {
        warp_markers: Vec::new(),
        bpm: None,
        companion_audio,
    };

    // 1. Gzipped XML or plain XML (some Live clip/analysis formats).
    if raw.starts_with(b"\x1f\x8b") {
        if let Ok(xml_bytes) = decompress_gzip(&raw) {
            parse_xml_asd(&xml_bytes, &mut info);
        }
    } else if raw.starts_with(b"<?xml") || raw.starts_with(b"<Ableton") {
        parse_xml_asd(&raw, &mut info);
    } else {
        // 2. Binary Ableton `.asd` container (Live 8–12 `SampleAnalysis` / `SampleWarp`).
        let markers = parse_binary_warp_markers(&raw);
        if !markers.is_empty() {
            info.warp_markers = markers;
        }
    }

    normalize_markers(&mut info.warp_markers);
    if info.bpm.is_none() {
        info.bpm = derive_bpm(&info.warp_markers);
    }
    Ok(info)
}

fn decompress_gzip(raw: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut gz = GzDecoder::new(raw);
    let mut out = Vec::new();
    gz.read_to_end(&mut out)?;
    Ok(out)
}

fn parse_xml_asd(xml_bytes: &[u8], info: &mut AsdInfo) {
    let mut xml = Reader::from_reader(xml_bytes);
    xml.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut in_tempo = false;
    loop {
        match xml.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                if e.name().as_ref() == "Tempo" {
                    in_tempo = true;
                }
                read_xml_attrs(&e, in_tempo, info);
            }
            Ok(Event::Empty(e)) => read_xml_attrs(&e, in_tempo, info),
            Ok(Event::End(e)) => {
                if e.name().as_ref() == "Tempo" {
                    in_tempo = false;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
        buf.clear();
    }
}

fn read_xml_attrs(e: &BytesStart<'_>, in_tempo: bool, info: &mut AsdInfo) {
    match e.name().as_ref() {
        "WarpMarker" => {
            if let (Some(sec), Some(beat)) = (xml_attr_f64(e, "SecTime"), xml_attr_f64(e, "BeatTime"))
                && sec.is_finite()
                && beat.is_finite()
            {
                info.warp_markers.push(WarpMarker {
                    seconds: sec,
                    beats: beat,
                });
            }
        }
        "Manual" if in_tempo && info.bpm.is_none() => {
            if let Some(bpm) = xml_attr_f64(e, "Value")
                && bpm.is_finite()
                && (20.0..=300.0).contains(&bpm)
            {
                info.bpm = Some(bpm as f32);
            }
        }
        _ => {}
    }
}

fn xml_attr_f64(e: &BytesStart<'_>, key: &str) -> Option<f64> {
    let attr = e.try_get_attribute(key).ok()??;
    let val = attr.normalized_value(XmlVersion::Implicit1_0).ok()?;
    val.trim().parse::<f64>().ok()
}

/// Scan a binary Ableton `.asd` payload for `"WarpMarker"` records or contiguous `"SampleWarp"` tables.
fn parse_binary_warp_markers(data: &[u8]) -> Vec<WarpMarker> {
    const TAG: &[u8] = b"WarpMarker";
    let positions = find_all_subslices(data, TAG);
    if !positions.is_empty() {
        // Different Live versions place a small header (0, 4, 8, or 12 bytes) between
        // `"WarpMarker"` (plus optional NUL byte) and the `<dd` `(seconds, beats)` pair.
        // Score every candidate padding across all occurrences and pick the consistent winner.
        let mut best: Vec<WarpMarker> = Vec::new();
        let mut best_score: usize = 0;

        for pad in [0usize, 1, 2, 4, 5, 8, 9, 12, 13, 16, 17] {
            let mut candidate = Vec::with_capacity(positions.len());
            for &pos in &positions {
                let start = pos + TAG.len() + pad;
                if start + 16 > data.len() {
                    continue;
                }
                let seconds = read_f64_le(&data[start..start + 8]);
                let beats = read_f64_le(&data[start + 8..start + 16]);
                if is_plausible_marker(seconds, beats) {
                    candidate.push(WarpMarker { seconds, beats });
                }
            }
            let score = score_markers(&candidate);
            if score > best_score {
                best_score = score;
                best = candidate;
            }
        }
        if best_score > 0 {
            return best;
        }
    }

    // Fallback: scan after `"SampleWarp"` for a contiguous `<dd` array preceded by a u32 count.
    if let Some(sw_pos) = find_all_subslices(data, b"SampleWarp").into_iter().next() {
        let search_end = (sw_pos + 256).min(data.len().saturating_sub(20));
        let mut best: Vec<WarpMarker> = Vec::new();
        let mut best_score = 0usize;
        for off in (sw_pos + 10)..search_end {
            let count = u32::from_le_bytes([
                data[off],
                data[off + 1],
                data[off + 2],
                data[off + 3],
            ]) as usize;
            if !(2..=512).contains(&count) {
                continue;
            }
            let table_start = off + 4;
            let table_end = table_start.saturating_add(count * 16);
            if table_end > data.len() {
                continue;
            }
            let mut candidate = Vec::with_capacity(count);
            let mut valid = true;
            for i in 0..count {
                let s = table_start + i * 16;
                let seconds = read_f64_le(&data[s..s + 8]);
                let beats = read_f64_le(&data[s + 8..s + 16]);
                if !is_plausible_marker(seconds, beats) {
                    valid = false;
                    break;
                }
                candidate.push(WarpMarker { seconds, beats });
            }
            if valid {
                let score = score_markers(&candidate);
                if score > best_score {
                    best_score = score;
                    best = candidate;
                }
            }
        }
        if best_score > 0 {
            return best;
        }
    }

    Vec::new()
}

fn is_plausible_marker(seconds: f64, beats: f64) -> bool {
    seconds.is_finite()
        && beats.is_finite()
        && (-10.0..=86_400.0).contains(&seconds)
        && (-64.0..=200_000.0).contains(&beats)
        // Reject denormals / tiny garbage floats like 1e-310 that never represent real beats/secs.
        && (seconds == 0.0 || seconds.abs() >= 1e-6)
        && (beats == 0.0 || beats.abs() >= 1e-6)
}

/// Count how many adjacent marker pairs yield a sane musical tempo (`20..=300` BPM).
fn score_markers(markers: &[WarpMarker]) -> usize {
    if markers.len() < 2 {
        return 0;
    }
    let mut sorted = markers.to_vec();
    normalize_markers(&mut sorted);
    if sorted.len() < 2 {
        return 0;
    }
    let mut good_pairs = 0usize;
    for pair in sorted.windows(2) {
        let ds = pair[1].seconds - pair[0].seconds;
        let db = pair[1].beats - pair[0].beats;
        if ds > 1e-4 && db > 1e-4 {
            let bpm = 60.0 * db / ds;
            if (20.0..=300.0).contains(&bpm) {
                good_pairs += 1;
            }
        }
    }
    // Require the majority of pairs to be musically consistent so noise can never win.
    if good_pairs * 2 >= sorted.len() - 1 && good_pairs > 0 {
        good_pairs * 2 + sorted.len()
    } else {
        0
    }
}

fn normalize_markers(markers: &mut Vec<WarpMarker>) {
    markers.retain(|m| is_plausible_marker(m.seconds, m.beats));
    markers.sort_by(|a, b| a.seconds.partial_cmp(&b.seconds).unwrap_or(Ordering::Equal));
    let mut deduped: Vec<WarpMarker> = Vec::with_capacity(markers.len());
    for m in markers.drain(..) {
        if let Some(last) = deduped.last_mut()
            && (last.seconds - m.seconds).abs() < 1e-6
        {
            *last = m;
            continue;
        }
        deduped.push(m);
    }
    *markers = deduped;
}

/// Derive representative BPM from sorted warp markers (median of valid segment BPMs).
fn derive_bpm(markers: &[WarpMarker]) -> Option<f32> {
    if markers.len() < 2 {
        return None;
    }
    let mut bpms: Vec<f64> = markers
        .windows(2)
        .filter_map(|pair| {
            let ds = pair[1].seconds - pair[0].seconds;
            let db = pair[1].beats - pair[0].beats;
            if ds <= 1e-4 || db <= 1e-4 {
                return None;
            }
            let bpm = 60.0 * db / ds;
            (20.0..=300.0).contains(&bpm).then_some(bpm)
        })
        .collect();
    if bpms.is_empty() {
        return None;
    }
    bpms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let mid = bpms[bpms.len() / 2];
    Some((mid * 100.0).round() as f32 / 100.0)
}

fn read_f64_le(bytes: &[u8]) -> f64 {
    f64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

fn find_all_subslices(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= haystack.len() {
        if &haystack[i..i + needle.len()] == needle {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// Returns `true` if `path` has a playable audio extension supported alongside `.asd` files.
pub fn is_playable_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| PLAYABLE_AUDIO_EXTS.iter().any(|allowed| ext.eq_ignore_ascii_case(allowed)))
}

fn strip_suffix_ignore_ascii_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

/// Quick helper for callers checking whether a file has the `.asd` extension.
pub fn is_asd_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("asd"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_playable_audio_accepts_extended_formats_case_insensitively() {
        for ext in ["wav", "mp3", "flac", "ogg", "m4a", "aac", "FLAC", "M4A", "Ogg"] {
            assert!(
                is_playable_audio(Path::new(&format!("track.{ext}"))),
                "expected .{ext} to be playable"
            );
        }
        for bad in ["asd", "txt", "mp4", "als"] {
            assert!(
                !is_playable_audio(Path::new(&format!("track.{bad}"))),
                "did not expect .{bad} to be playable"
            );
        }
    }

    #[test]
    fn find_companion_audio_finds_flac_ogg_m4a_and_aac() {
        let dir = std::env::temp_dir().join("mosh_als_ext_companion_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        for (i, ext) in ["flac", "ogg", "m4a", "aac"].iter().enumerate() {
            // Standard `<name>.<ext>.asd` -> `<name>.<ext>`.
            let direct_audio = dir.join(format!("direct_{i}.{ext}"));
            let direct_asd = dir.join(format!("direct_{i}.{ext}.asd"));
            std::fs::write(&direct_audio, b"").expect("write direct audio");
            std::fs::write(&direct_asd, b"").expect("write direct asd");
            assert_eq!(find_companion_audio(&direct_asd).as_ref(), Some(&direct_audio));

            // Fallback `<name>.asd` -> `<name>.<ext>`.
            let fallback_audio = dir.join(format!("fallback_{i}.{ext}"));
            let fallback_asd = dir.join(format!("fallback_{i}.asd"));
            std::fs::write(&fallback_audio, b"").expect("write fallback audio");
            std::fs::write(&fallback_asd, b"").expect("write fallback asd");
            assert_eq!(find_companion_audio(&fallback_asd).as_ref(), Some(&fallback_audio));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
