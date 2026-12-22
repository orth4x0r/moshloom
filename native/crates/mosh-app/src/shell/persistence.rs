//! Persistence helpers for recent projects, window/panel layouts, and MP4 recording paths.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::monitor::{SavedLayout, format_layouts, parse_layouts};
/// Output file path for live MP4 recordings (custom folder or `%USERPROFILE%\Videos\ilanaVisual`).
pub(super) fn recording_output_path(custom_dir: Option<&str>) -> PathBuf {
    let base = custom_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(crate::settings::default_record_dir);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    base.join(format!("ilanaVisual-{ts}.mp4"))
}

/// Where the recent-projects list is kept: `%APPDATA%\ilanaVisual\recent.txt`, one path a line.
fn recent_file() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join("ilanaVisual").join("recent.txt"))
}

pub(super) fn read_recent() -> Vec<String> {
    let Some(path) = recent_file() else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut recent = Vec::new();
    for line in text.lines().rev() {
        crate::editor::ui::push_recent(&mut recent, line);
    }
    recent
}

/// Where the windows' remembered places are kept: `%APPDATA%\ilanaVisual\windows.txt`.
fn layouts_file() -> Option<std::path::PathBuf> {
    recent_file().map(|path| path.with_file_name("windows.txt"))
}

pub(super) fn read_layouts() -> Vec<(String, SavedLayout)> {
    layouts_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse_layouts(&text))
        .unwrap_or_default()
}

pub(super) fn write_layouts(layouts: &[(String, SavedLayout)]) {
    let Some(path) = layouts_file() else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = mosh_show::io::write_atomic(path, format_layouts(layouts));
}

pub(super) fn write_recent(recent: &[String]) {
    let Some(path) = recent_file() else {
        return;
    };
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = mosh_show::io::write_atomic(path, recent.join("\n"));
}

