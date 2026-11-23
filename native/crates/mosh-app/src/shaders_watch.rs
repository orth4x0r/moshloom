//! Hot-reloading watcher for custom `.wgsl` shader files (`custom:<name>`).
//!
//! Uses lightweight `std::fs::metadata` mtime polling every 250 ms — zero extra OS watcher
//! threads or crate dependencies, never blocks the render loop.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// One watched custom WGSL shader file.
#[derive(Clone, Debug)]
struct WatchedShader {
    path: PathBuf,
    modified: Option<SystemTime>,
    source: String,
}

/// Tracks custom `.wgsl` files and yields `(name, source)` whenever a file changes on disk.
pub struct ShaderWatcher {
    entries: BTreeMap<String, WatchedShader>,
    last_poll: Option<Instant>,
}

impl Default for ShaderWatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderWatcher {
    pub fn new() -> Self {
        ShaderWatcher {
            entries: BTreeMap::new(),
            last_poll: None,
        }
    }

    /// Register a `.wgsl` file path, deriving its `custom:<stem>` name and reading its source now.
    pub fn register(&mut self, path: impl AsRef<Path>) -> Result<(String, String), String> {
        let path = path.as_ref().to_path_buf();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(sanitize_name)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("invalid shader filename: {}", path.display()))?;
        let source = std::fs::read_to_string(&path)
            .map_err(|e| format!("could not read {}: {e}", path.display()))?;
        let modified = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        self.entries.insert(
            stem.clone(),
            WatchedShader {
                path,
                modified,
                source: source.clone(),
            },
        );
        Ok((stem, source))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All currently registered custom shaders `(name, last_source)` for re-compilation after
    /// GPU/Visuals rebuilds or resizes.
    pub fn cached_sources(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|(name, entry)| (name.clone(), entry.source.clone()))
            .collect()
    }

    /// Names of all currently watched custom shaders (`<stem>`, without the `custom:` prefix).
    pub fn names(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    /// Poll all watched files (at most once per 250 ms) and return any whose mtime advanced.
    pub fn poll(&mut self, now: Instant) -> Vec<(String, String)> {
        if self
            .last_poll
            .is_some_and(|at| now.saturating_duration_since(at) < POLL_INTERVAL)
        {
            return Vec::new();
        }
        self.last_poll = Some(now);
        let mut changed = Vec::new();
        for (name, entry) in &mut self.entries {
            let mtime = std::fs::metadata(&entry.path)
                .and_then(|m| m.modified())
                .ok();
            if mtime.is_some() && mtime != entry.modified
                && let Ok(source) = std::fs::read_to_string(&entry.path)
            {
                entry.modified = mtime;
                entry.source = source.clone();
                changed.push((name.clone(), source));
            }
        }
        changed
    }
}

pub fn sanitize_name(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_and_detects_shader_file_updates() {
        let dir = std::env::temp_dir().join("ilana_shader_watch_test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("Plasma Wave.wgsl");
        std::fs::write(&path, "// v1").expect("write v1");

        let mut watcher = ShaderWatcher::new();
        let (name, src) = watcher.register(&path).expect("register");
        assert_eq!(name, "plasma-wave");
        assert_eq!(src, "// v1");
        assert_eq!(watcher.names(), vec!["plasma-wave".to_string()]);

        // Wait a tick and force a distinct mtime by modifying contents after clearing recorded mtime.
        std::fs::write(&path, "// v2").expect("write v2");
        watcher.entries.get_mut("plasma-wave").unwrap().modified = None;
        let t0 = Instant::now();
        let updates = watcher.poll(t0);
        assert_eq!(updates, vec![("plasma-wave".to_string(), "// v2".to_string())]);
        // Subsequent poll inside 250ms returns nothing.
        assert!(watcher.poll(t0 + Duration::from_millis(50)).is_empty());

        let _ = std::fs::remove_file(&path);
    }
}
