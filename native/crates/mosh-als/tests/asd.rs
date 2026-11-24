//! Tests for Ableton Live `.asd` analysis sidecar parsing, companion audio lookup, and transport.

use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

use flate2::Compression;
use flate2::write::GzEncoder;
use mosh_als::{WarpMarker, find_companion_asd, find_companion_audio, read_asd};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("mosh-asd-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn parses_binary_warp_markers_and_resolves_companion_audio() {
    let dir = temp_dir("bin");
    let wav = dir.join("Midnight Drive.wav");
    let asd = dir.join("Midnight Drive.wav.asd");
    fs::write(&wav, b"RIFF").expect("write dummy wav");

    // Synthetic Live 9/10/11 binary `.asd`: header + three `WarpMarker\0` + 4-byte tag + `<dd` pairs
    // at exactly 128.0 BPM (beat 0 at 0.25s, beat 4 at 2.125s, beat 8 at 4.0s).
    let mut payload = Vec::new();
    payload.extend_from_slice(b"\x00\x00\x00\x00SampleAnalysis\x00\x01\x00\x00\x00");
    for (sec, beat) in [(0.25_f64, 0.0_f64), (2.125, 4.0), (4.0, 8.0)] {
        payload.extend_from_slice(b"WarpMarker\0");
        payload.extend_from_slice(&4u32.to_le_bytes());
        payload.extend_from_slice(&sec.to_le_bytes());
        payload.extend_from_slice(&beat.to_le_bytes());
    }
    fs::write(&asd, &payload).expect("write binary asd");

    assert_eq!(find_companion_audio(&asd), Some(wav.clone()));
    assert_eq!(find_companion_asd(&wav), Some(asd.clone()));

    let info = read_asd(&asd).expect("read binary asd");
    assert_eq!(info.companion_audio, Some(wav));
    assert_eq!(info.bpm, Some(128.0));
    assert_eq!(
        info.warp_markers,
        vec![
            WarpMarker { seconds: 0.25, beats: 0.0 },
            WarpMarker { seconds: 2.125, beats: 4.0 },
            WarpMarker { seconds: 4.0, beats: 8.0 },
        ]
    );

    // Mid-bar interpolation at 1.1875s should be exactly beat 2.0, bar_start_ppq = 0.0, 128 BPM.
    let tr = info.transport_at(1.1875, 44_100, true).expect("transport");
    assert!((tr.tempo_bpm - 128.0).abs() < 1e-4);
    assert!((tr.ppq - 2.0).abs() < 1e-4);
    assert_eq!(tr.bar_start_ppq, 0.0);
    assert!(tr.playing);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parses_sample_warp_contiguous_table_and_variable_tempo() {
    let dir = temp_dir("table");
    let asd = dir.join("TempoShift.asd");

    // First 4 beats at 120 BPM (0..2s), next 4 beats at 150 BPM (2..3.6s).
    let mut payload = Vec::new();
    payload.extend_from_slice(b"SampleWarp\x00\x00");
    payload.extend_from_slice(&3u32.to_le_bytes());
    for (sec, beat) in [(0.0_f64, 0.0_f64), (2.0, 4.0), (3.6, 8.0)] {
        payload.extend_from_slice(&sec.to_le_bytes());
        payload.extend_from_slice(&beat.to_le_bytes());
    }
    fs::write(&asd, &payload).expect("write table asd");

    let info = read_asd(&asd).expect("read table asd");
    assert_eq!(info.warp_markers.len(), 3);
    assert!(info.bpm.is_some());

    // In first segment (1.0s): 120 BPM, beat 2.0.
    let t1 = info.transport_at(1.0, 0, true).expect("seg 1");
    assert!((t1.tempo_bpm - 120.0).abs() < 1e-4);
    assert!((t1.ppq - 2.0).abs() < 1e-4);

    // In second segment (2.8s): 150 BPM, beat 6.0, bar_start_ppq = 4.0.
    let t2 = info.transport_at(2.8, 0, true).expect("seg 2");
    assert!((t2.tempo_bpm - 150.0).abs() < 1e-4);
    assert!((t2.ppq - 6.0).abs() < 1e-4);
    assert_eq!(t2.bar_start_ppq, 4.0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn parses_gzipped_xml_asd_and_gracefully_handles_sqlite_asd() {
    let dir = temp_dir("xml-sqlite");
    let mp3 = dir.join("ClubTrack.mp3");
    let xml_asd = dir.join("ClubTrack.mp3.asd");
    fs::write(&mp3, b"ID3").expect("write dummy mp3");

    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Ableton>
  <AudioClip>
    <WarpMarkers>
      <WarpMarker Id="0" SecTime="0" BeatTime="0" />
      <WarpMarker Id="1" SecTime="2.0" BeatTime="4" />
    </WarpMarkers>
  </AudioClip>
</Ableton>"#;
    {
        let f = File::create(&xml_asd).expect("create gzip xml asd");
        let mut gz = GzEncoder::new(f, Compression::fast());
        gz.write_all(xml.as_bytes()).expect("write gz");
        gz.finish().expect("finish gz");
    }
    let info = read_asd(&xml_asd).expect("read xml asd");
    assert_eq!(info.bpm, Some(120.0));
    assert_eq!(info.companion_audio, Some(mp3.clone()));

    // SQLite-backed Live 12 `.asd` with no legacy binary markers still resolves companion audio.
    let sqlite_asd = dir.join("ClubTrack.asd");
    fs::write(&sqlite_asd, b"SQLite format 3\0dummy-payload").expect("write sqlite asd");
    let info2 = read_asd(&sqlite_asd).expect("read sqlite asd");
    assert!(info2.warp_markers.is_empty());
    assert_eq!(info2.companion_audio, Some(mp3));

    let _ = fs::remove_dir_all(&dir);
}
