//! Project files: RON, with the schema version checked on load.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use mosh_core::{Project, PROJECT_SCHEMA};

/// Everything loading or saving a project can fail with.
#[derive(Debug)]
pub enum ShowError {
    Io(std::io::Error),
    Ron(ron::Error),
    /// The file was written by a schema this build does not understand.
    Schema { found: u32, expected: u32 },
}

impl std::fmt::Display for ShowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShowError::Io(e) => write!(f, "project file: {e}"),
            ShowError::Ron(e) => write!(f, "project file is not valid RON: {e}"),
            ShowError::Schema { found, expected } => {
                write!(f, "project schema {found}, this build reads schema {expected}")
            }
        }
    }
}

impl std::error::Error for ShowError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ShowError::Io(e) => Some(e),
            ShowError::Ron(e) => Some(e),
            ShowError::Schema { .. } => None,
        }
    }
}

impl From<std::io::Error> for ShowError {
    fn from(e: std::io::Error) -> Self {
        ShowError::Io(e)
    }
}

impl From<ron::Error> for ShowError {
    fn from(e: ron::Error) -> Self {
        ShowError::Ron(e)
    }
}

impl From<ron::error::SpannedError> for ShowError {
    fn from(e: ron::error::SpannedError) -> Self {
        ShowError::Ron(e.into())
    }
}

/// Read a project from `path`, refusing a schema this build does not understand.
///
/// A project file that fails to parse is an error, never a default: a half-read show is worse
/// than none on stage.
pub fn load(path: impl AsRef<Path>) -> Result<Project, ShowError> {
    let text = fs::read_to_string(path)?;
    let project: Project = ron::from_str(&text)?;
    if project.schema != PROJECT_SCHEMA {
        return Err(ShowError::Schema { found: project.schema, expected: PROJECT_SCHEMA });
    }
    Ok(project)
}

/// Write `project` to `path` as pretty RON, so a diff of two looks is readable.
///
/// The file is replaced whole or not at all, see [`write_atomic`].
pub fn save(project: &Project, path: impl AsRef<Path>) -> Result<(), ShowError> {
    let text = ron::ser::to_string_pretty(project, ron::ser::PrettyConfig::default())?;
    write_atomic(path, text)?;
    Ok(())
}

/// Replace the file at `path` with `contents`, whole or not at all.
///
/// The bytes go to a temporary file in the same folder, reach the disk, and only then take the
/// name, so a crash or a power cut leaves either the old file or the new one. On an error the old
/// file is untouched and the temporary is removed.
///
/// Like `fs::write`, this refuses a read-only file and writes through a symlink instead of
/// replacing the link. Unlike it, the folder must be writable too, and a program that holds the
/// file open without sharing deletion makes the save fail.
pub fn write_atomic(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> io::Result<()> {
    let path = link_target(path.as_ref())?;
    // A rename could replace a read-only file; the person who set the flag meant it.
    if fs::metadata(&path).is_ok_and(|meta| meta.permissions().readonly()) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the file is read-only"));
    }
    let (mut file, temp) = create_temp(&path)?;
    let written = file.write_all(contents.as_ref()).and_then(|()| file.sync_all());
    // Windows cannot rename or remove the file while this handle is open.
    drop(file);
    let result = written.and_then(|()| rename_patiently(&temp, &path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Rename, giving a virus scanner or a sync client a moment to let go of either file.
fn rename_patiently(from: &Path, to: &Path) -> io::Result<()> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(error)
                if tries < 5
                    && (error.kind() == io::ErrorKind::PermissionDenied
                        || error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)) =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// The file a write to `path` lands in: the far end when `path` is a symlink, else `path` itself.
fn link_target(path: &Path) -> io::Result<PathBuf> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
        return Ok(path.to_path_buf());
    }
    match fs::canonicalize(path) {
        // The link points at a file that is not there yet: the write creates it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let target = fs::read_link(path)?;
            Ok(path.parent().map_or_else(|| target.clone(), |dir| dir.join(&target)))
        }
        resolved => resolved,
    }
}

/// A new, empty file next to `path`. `create_new` never opens a file that exists, so a name taken
/// by another save, by a leftover from a crash or by the user is skipped.
fn create_temp(path: &Path) -> io::Result<(File, PathBuf)> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    loop {
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".ilanaVisual-{}-{number}.tmp", std::process::id()));
        match File::create_new(&temp) {
            Ok(file) => return Ok((file, temp)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}
