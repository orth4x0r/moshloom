//! The log file: what the app said and how it ended, readable after a show.
//!
//! `%APPDATA%\ilanaVisual\logs\ilanaVisual.log` is the current run, `ilanaVisual.1.log` the one
//! before it, up to [`KEPT_RUNS`]. A run's first line is its version, build and options, and its
//! last one says that it closed: a file without a closing line is a run that died.
//!
//! [`line`] never waits. It hands the text to a writer thread through a bounded channel and counts
//! what does not fit, so neither a slow disk nor a console held by a text selection reaches the
//! render thread. The file is written straight through to the system, so what the writer has
//! handled survives the process. Every line goes to stderr as well, and that is all that happens
//! when the folder cannot be written.
//!
//! A panic is written by the panicking thread itself, before the default hook runs. A crash inside
//! a driver is not a panic and leaves nothing here but the missing closing line.

use std::backtrace::Backtrace;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::win::{LocalTime, local_time};

/// Previous runs kept beside the current one.
pub const KEPT_RUNS: usize = 5;
const FILE: &str = "ilanaVisual.log";
/// The part of the current run before [`FILE`] was last full.
const EARLIER: &str = "ilanaVisual.earlier.log";
/// How often a line that keeps repeating is counted in the file.
const REPEAT_REPORT: Duration = Duration::from_secs(5);
/// The longest text of one entry, in bytes; a backtrace is the only thing that comes near it.
const MAX_LINE: usize = 64 * 1024;
/// The longest a panicking thread waits for the lines before it, and again for the file.
const PANIC_WAIT: Duration = Duration::from_millis(100);
/// The longest a closing app waits for its last lines.
const FINISH_WAIT: Duration = Duration::from_secs(2);

/// How much one run may write and queue.
#[derive(Clone, Copy, Debug)]
struct Limits {
    /// Bytes per file. A run has at most two, [`FILE`] and [`EARLIER`].
    file_bytes: u64,
    /// Lines waiting for the writer thread.
    queue: usize,
}

const LIMITS: Limits = Limits {
    file_bytes: 1024 * 1024,
    queue: 1024,
};

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// The log folder (`%APPDATA%\ilanaVisual\logs`).
pub fn folder() -> Option<PathBuf> {
    crate::settings::app_data_dir().map(|dir| dir.join("logs"))
}

/// Start the log in `dir` and record panics from here on. Only the first call counts.
pub fn start(dir: Option<&Path>, args: &[OsString]) {
    let mut first = false;
    LOGGER.get_or_init(|| {
        first = true;
        Logger::new(dir, &header(args), LIMITS)
    });
    if first {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            record_panic(info);
            default(info);
        }));
    }
}

/// Log one message, on stderr alone before [`start`]. Never waits for the disk or the console.
pub fn line(text: impl Into<String>) {
    match LOGGER.get() {
        Some(logger) => logger.line(text.into()),
        None => eprintln!("ilanaVisual: {}", text.into()),
    }
}

/// Write the run's closing line, after everything logged before it.
pub fn finish(text: &str) {
    if let Some(logger) = LOGGER.get() {
        logger.finish(text);
    }
}

fn record_panic(info: &PanicHookInfo) {
    let Some(logger) = LOGGER.get() else {
        return;
    };
    let thread = std::thread::current();
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)");
    let place = info
        .location()
        .map_or_else(|| "an unknown place".to_string(), ToString::to_string);
    logger.panicked(thread.name().unwrap_or("unnamed"), message, &place, || {
        Backtrace::force_capture().to_string()
    });
}

/// A run's first line. A path among the options is reduced to its file name.
fn header(args: &[OsString]) -> String {
    let build = if cfg!(debug_assertions) { "debug" } else { "release" };
    let options: Vec<_> = args
        .iter()
        .map(|arg| Path::new(arg).file_name().unwrap_or_default().to_string_lossy())
        .collect();
    let options = if options.is_empty() {
        "none".to_string()
    } else {
        options.join(" ")
    };
    format!(
        "ilanaVisual {} ({build} build) started, options: {options} (local times)",
        env!("CARGO_PKG_VERSION")
    )
}

/// `text` up to [`MAX_LINE`] bytes.
fn clipped(text: &str) -> &str {
    &text[..text.floor_char_boundary(MAX_LINE)]
}

/// One line on its way to the writer thread, with the time it was logged.
struct Message {
    at: LocalTime,
    text: String,
}

/// The writer thread's channel and what the logging threads share with it.
struct Logger {
    tx: SyncSender<Message>,
    shared: Arc<Shared>,
}

struct Shared {
    sink: Mutex<Sink>,
    /// Lines handed over and not written yet.
    pending: AtomicUsize,
    /// Lines that found the channel full since the last one written.
    dropped: AtomicUsize,
}

impl Shared {
    fn sink(&self) -> MutexGuard<'_, Sink> {
        self.sink.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The sink if it comes free within `wait`: a panicking thread may be the one holding it.
    fn sink_within(&self, wait: Duration) -> Option<MutexGuard<'_, Sink>> {
        let start = Instant::now();
        loop {
            match self.sink.try_lock() {
                Ok(sink) => return Some(sink),
                Err(std::sync::TryLockError::Poisoned(sink)) => return Some(sink.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) if start.elapsed() >= wait => return None,
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
}

impl Logger {
    fn new(dir: Option<&Path>, header: &str, limits: Limits) -> Logger {
        let (tx, rx) = sync_channel(limits.queue);
        let file = dir.and_then(|dir| match LogFile::open(dir, header, limits.file_bytes) {
            Ok(file) => Some(file),
            Err(error) => {
                echo(&format!("no log file in {}: {error}", dir.display()));
                None
            }
        });
        let shared = Arc::new(Shared {
            sink: Mutex::new(Sink::new(file, Instant::now())),
            pending: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
        });
        let writer = Arc::clone(&shared);
        // Without the thread the channel is closed, and `line` writes to stderr itself.
        let _ = std::thread::Builder::new()
            .name("log".to_string())
            .spawn(move || write_lines(&rx, &writer));
        Logger { tx, shared }
    }

    fn line(&self, text: String) {
        self.shared.pending.fetch_add(1, Ordering::AcqRel);
        let message = Message {
            at: local_time(),
            text,
        };
        if let Err(error) = self.tx.try_send(message) {
            self.shared.pending.fetch_sub(1, Ordering::AcqRel);
            match error {
                TrySendError::Full(_) => {
                    self.shared.dropped.fetch_add(1, Ordering::AcqRel);
                }
                TrySendError::Disconnected(message) => echo(&message.text),
            }
        }
    }

    /// Wait until every line handed over is written; `false` when `wait` was not enough.
    fn drain(&self, wait: Duration) -> bool {
        let start = Instant::now();
        while self.shared.pending.load(Ordering::Acquire) > 0 {
            if start.elapsed() >= wait {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    /// Write the closing line and close the file.
    fn finish(&self, text: &str) {
        self.drain(FINISH_WAIT);
        if let Some(mut sink) = self.shared.sink_within(FINISH_WAIT) {
            sink.count_repeats(local_time(), Instant::now());
            sink.write(local_time(), text);
            sink.file = None;
        }
    }

    /// Record a panic from the panicking thread. The backtrace is taken once per place: the
    /// render thread retries, and the same failure twice a second would push out the first one.
    fn panicked(
        &self,
        thread: &str,
        message: &str,
        place: &str,
        backtrace: impl FnOnce() -> String,
    ) {
        self.drain(PANIC_WAIT);
        let text = format!("panic in thread '{thread}' at {place}: {message}");
        let first = match self.shared.sink_within(PANIC_WAIT) {
            Some(mut sink) => {
                sink.line(&text, local_time(), Instant::now());
                sink.panics.insert(place.to_string())
            }
            None => return,
        };
        if first {
            let backtrace = backtrace();
            if let Some(mut sink) = self.shared.sink_within(PANIC_WAIT) {
                sink.write(local_time(), &format!("backtrace of the panic at {place}:\n{backtrace}"));
            }
        }
    }
}

/// The writer thread: the file first, then stderr, which a console can hold up for as long as
/// text is selected in it.
fn write_lines(rx: &Receiver<Message>, shared: &Shared) {
    loop {
        let repeating = shared.sink().repeats > 0;
        let message = if repeating {
            match rx.recv_timeout(REPEAT_REPORT) {
                Ok(message) => Some(message),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match rx.recv() {
                Ok(message) => Some(message),
                Err(_) => return,
            }
        };
        let now = Instant::now();
        let lines = {
            let mut sink = shared.sink();
            let mut lines = Vec::new();
            let dropped = shared.dropped.swap(0, Ordering::AcqRel);
            if dropped > 0 {
                let text = format!("({dropped} lines dropped: the log could not keep up)");
                sink.write(local_time(), &text);
                lines.push(text);
            }
            match &message {
                Some(message) => lines.extend(sink.line(&message.text, message.at, now)),
                None => lines.extend(sink.count_repeats(local_time(), now)),
            }
            lines
        };
        for line in &lines {
            echo(line);
        }
        if message.is_some() {
            shared.pending.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// One line on stderr. Unlike `eprintln!` it does not panic when stderr is gone.
fn echo(text: &str) {
    let _ = writeln!(io::stderr(), "ilanaVisual: {text}");
}

/// The file and the line it is on.
struct Sink {
    file: Option<LogFile>,
    last: Option<String>,
    /// Times `last` came again since it was written or counted.
    repeats: usize,
    /// When `last` was written or counted.
    reported: Instant,
    /// Places whose panics already have a backtrace in this run.
    panics: HashSet<String>,
}

impl Sink {
    fn new(file: Option<LogFile>, now: Instant) -> Sink {
        Sink {
            file,
            last: None,
            repeats: 0,
            reported: now,
            panics: HashSet::new(),
        }
    }

    /// Write one line, or only count it while it repeats the one before. Returns what was
    /// written, for stderr.
    fn line(&mut self, text: &str, at: LocalTime, now: Instant) -> Vec<String> {
        let due = now.saturating_duration_since(self.reported) >= REPEAT_REPORT;
        if self.last.as_deref() == Some(text) && !(due && self.repeats == 0) {
            self.repeats += 1;
            return if due {
                self.count_repeats(at, now).into_iter().collect()
            } else {
                Vec::new()
            };
        }
        let mut lines: Vec<String> = self.count_repeats(at, now).into_iter().collect();
        self.write(at, text);
        self.last = Some(text.to_string());
        self.reported = now;
        lines.push(text.to_string());
        lines
    }

    /// Write how often the last line came again, if it did.
    fn count_repeats(&mut self, at: LocalTime, now: Instant) -> Option<String> {
        let text = match std::mem::take(&mut self.repeats) {
            0 => return None,
            1 => "(repeated once more)".to_string(),
            n => format!("(repeated {n} more times)"),
        };
        self.reported = now;
        self.write(at, &text);
        Some(text)
    }

    fn write(&mut self, at: LocalTime, text: &str) {
        if let Some(file) = self.file.as_mut() {
            // A full disk may have room again later, so a failure does not close the file.
            let _ = file.write(&format!("{at} {}\n", clipped(text)));
        }
    }
}

/// The current run's file, kept under its cap.
struct LogFile {
    dir: PathBuf,
    /// The run's first line, repeated when the file starts over.
    header: String,
    file: File,
    len: u64,
    cap: u64,
}

impl LogFile {
    fn open(dir: &Path, header: &str, cap: u64) -> io::Result<LogFile> {
        fs::create_dir_all(dir)?;
        rotate(dir);
        // Appending: a file that could not be moved away still holds the run before.
        let file = File::options()
            .create(true)
            .append(true)
            .open(dir.join(FILE))?;
        let len = file.metadata()?.len();
        let mut log = LogFile {
            dir: dir.to_path_buf(),
            header: format!("{} {header}\n", local_time()),
            file,
            len,
            cap,
        };
        let header = log.header.clone();
        log.write(&header)?;
        Ok(log)
    }

    fn write(&mut self, text: &str) -> io::Result<()> {
        if self.len > 0 && self.len + text.len() as u64 > self.cap {
            self.start_over()?;
        }
        self.file.write_all(text.as_bytes())?;
        self.len += text.len() as u64;
        Ok(())
    }

    /// Set the full file aside as [`EARLIER`], in place of the one before it, and begin a new one.
    fn start_over(&mut self) -> io::Result<()> {
        let path = self.dir.join(FILE);
        let _ = fs::rename(&path, self.dir.join(EARLIER));
        // Emptied here if it could not be moved: the cap holds either way.
        self.file = File::create(path)?;
        self.len = 0;
        self.file.write_all(self.header.as_bytes())?;
        self.len = self.header.len() as u64;
        Ok(())
    }
}

/// Make every run one older, dropping the oldest.
fn rotate(dir: &Path) {
    let names = |age: usize| match age {
        0 => [FILE.to_string(), EARLIER.to_string()],
        _ => [
            format!("ilanaVisual.{age}.log"),
            format!("ilanaVisual.{age}.earlier.log"),
        ],
    };
    for age in (0..KEPT_RUNS).rev() {
        for (from, to) in names(age).iter().zip(&names(age + 1)) {
            let (from, to) = (dir.join(from), dir.join(to));
            let _ = if from.exists() {
                fs::rename(from, to)
            } else {
                fs::remove_file(to)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        file_bytes: 2000,
        queue: 1024,
    };

    /// An empty folder of this test's own, never the app's.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ilana_log_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn read(dir: &Path, name: &str) -> String {
        fs::read_to_string(dir.join(name)).unwrap_or_default()
    }

    fn written(logger: &Logger) {
        assert!(logger.drain(Duration::from_secs(10)), "the writer never caught up");
    }

    #[test]
    fn a_run_starts_with_its_header_and_ends_with_its_closing_line() {
        let dir = folder("run");
        let logger = Logger::new(Some(&dir), "app 1.0", LIMITS);
        logger.line("hello".to_string());
        logger.finish("closed normally");
        let text = read(&dir, FILE);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(lines[0].ends_with(" app 1.0"), "{text}");
        assert!(lines[1].ends_with(" hello"), "{text}");
        assert!(lines[2].ends_with(" closed normally"), "{text}");
        // `2026-12-22 17:03:11.123 `
        assert_eq!(lines[1].find(" hello"), Some(23), "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_start_keeps_the_last_runs_and_drops_the_oldest() {
        let dir = folder("rotation");
        for run in 0..KEPT_RUNS + 3 {
            Logger::new(Some(&dir), &format!("run {run}"), LIMITS).finish("closed");
        }
        assert!(read(&dir, FILE).contains(&format!("run {}\n", KEPT_RUNS + 2)));
        for age in 1..=KEPT_RUNS {
            let text = read(&dir, &format!("ilanaVisual.{age}.log"));
            assert!(text.contains(&format!("run {}\n", KEPT_RUNS + 2 - age)), "{age}: {text}");
        }
        assert_eq!(fs::read_dir(&dir).expect("folder").count(), KEPT_RUNS + 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_run_stays_under_its_cap_and_keeps_its_newest_lines() {
        let dir = folder("cap");
        let logger = Logger::new(Some(&dir), "app 1.0", LIMITS);
        for n in 0..100 {
            logger.line(format!("error number {n}"));
        }
        logger.finish("closed normally");
        for name in [FILE, EARLIER] {
            let size = fs::metadata(dir.join(name)).expect(name).len();
            assert!(size > 0 && size <= LIMITS.file_bytes, "{name}: {size} bytes");
        }
        let text = read(&dir, FILE);
        assert!(text.contains("app 1.0"), "{text}");
        assert!(text.contains("error number 99\n"), "{text}");
        assert!(text.ends_with("closed normally\n"), "{text}");

        // The next start moves both files of the run.
        Logger::new(Some(&dir), "app 1.0", LIMITS).finish("closed");
        assert!(read(&dir, "ilanaVisual.1.log").contains("error number 99\n"));
        assert!(!read(&dir, "ilanaVisual.1.earlier.log").is_empty());
        assert!(!dir.join(EARLIER).exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn repeated_lines_become_one_line_and_a_count() {
        let dir = folder("repeats");
        let logger = Logger::new(Some(&dir), "app 1.0", LIMITS);
        for _ in 0..100 {
            logger.line("device lost".to_string());
        }
        logger.line("device back".to_string());
        logger.finish("closed");
        let text = read(&dir, FILE);
        assert_eq!(text.matches("device lost").count(), 1, "{text}");
        let count = text.find("(repeated 99 more times)").expect("count");
        assert!(count < text.find("device back").expect("next line"), "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_line_that_keeps_repeating_is_counted_while_it_does() {
        let (start, at) = (Instant::now(), LocalTime::default());
        let mut sink = Sink::new(None, start);
        assert_eq!(sink.line("lost", at, start), ["lost"]);
        assert!(sink.line("lost", at, start + REPEAT_REPORT / 2).is_empty());
        assert_eq!(sink.line("lost", at, start + REPEAT_REPORT), ["(repeated 2 more times)"]);
        // The first one after a pause is a new event, with its own time.
        assert_eq!(sink.line("lost", at, start + REPEAT_REPORT * 3), ["lost"]);
    }

    #[test]
    fn a_full_channel_drops_lines_and_says_how_many() {
        let dir = folder("full");
        let limits = Limits {
            file_bytes: 1 << 20,
            queue: 8,
        };
        let logger = Logger::new(Some(&dir), "app 1.0", limits);
        let sent = 100;
        {
            // The disk is stuck: every call below still has to return.
            let _stuck = logger.shared.sink.lock().expect("sink");
            for n in 0..sent {
                logger.line(format!("line {n}."));
            }
        }
        written(&logger);
        logger.finish("closed");
        let text = read(&dir, FILE);
        let kept = text.matches(" line ").count();
        assert!((8..=9).contains(&kept), "{kept} kept: {text}");
        assert!(text.contains(&format!("({} lines dropped", sent - kept)), "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_folder_that_cannot_be_made_leaves_a_logger_without_a_file() {
        // A file stands where the folder should be.
        let blocker = folder("blocked");
        fs::write(&blocker, "in the way").expect("blocker");
        for dir in [Some(blocker.join("logs")), Some(blocker.clone()), None] {
            let logger = Logger::new(dir.as_deref(), "app 1.0", LIMITS);
            logger.line("still running".to_string());
            written(&logger);
            logger.finish("closed");
        }
        assert_eq!(fs::read_to_string(&blocker).expect("blocker"), "in the way");
        let _ = fs::remove_file(blocker);
    }

    #[test]
    fn a_panic_gets_one_backtrace_per_place() {
        let dir = folder("panic");
        let logger = Logger::new(Some(&dir), "app 1.0", LIMITS);
        logger.line("before".to_string());
        for _ in 0..2 {
            logger.panicked("render", "index out of range", "src/a.rs:1:2", || "frames".into());
        }
        logger.panicked("render", "index out of range", "src/b.rs:3:4", || "others".into());
        // On disk when the call returns: the process may be gone right after it.
        let text = read(&dir, FILE);
        let place = "panic in thread 'render' at src/a.rs:1:2: index out of range";
        assert!(text.find("before") < text.find(place), "{text}");
        assert_eq!(text.matches("frames").count(), 1, "{text}");
        assert_eq!(text.matches("others").count(), 1, "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_panic_does_not_wait_for_a_stuck_file() {
        let logger = Logger::new(None, "app 1.0", LIMITS);
        let _stuck = logger.shared.sink.lock().expect("sink");
        let start = Instant::now();
        logger.panicked("render", "lost", "src/a.rs:1:2", String::new);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_header_names_the_options_without_their_folders() {
        let args = [r"C:\Users\someone\shows\live.ron", "--fps", "30"].map(OsString::from);
        let header = header(&args);
        assert!(header.contains(env!("CARGO_PKG_VERSION")), "{header}");
        assert!(header.contains("live.ron --fps 30"), "{header}");
        assert!(!header.contains("someone"), "{header}");
    }

    #[test]
    fn a_long_line_is_cut_between_characters() {
        let text = "é".repeat(MAX_LINE);
        let cut = clipped(&text);
        assert!(cut.len() <= MAX_LINE && cut.chars().all(|c| c == 'é'));
        assert_eq!(clipped("short"), "short");
    }
}
