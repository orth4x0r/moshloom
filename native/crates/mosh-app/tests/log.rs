//! The process-wide log, in a test binary of its own: it sets the panic hook.

use std::ffi::OsString;

#[test]
fn a_caught_panic_is_in_the_file_between_the_lines_around_it() {
    let dir = std::env::temp_dir().join(format!("ilana_log_process_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    mosh_app::log::start(Some(&dir), &[OsString::from("--fps"), OsString::from("30")]);
    mosh_app::log::line("before");
    let caught = std::thread::Builder::new()
        .name("stage".to_string())
        .spawn(|| std::panic::catch_unwind(|| panic!("frame {} failed", 7)).is_err())
        .expect("thread")
        .join()
        .expect("the panic stays caught");
    assert!(caught);
    mosh_app::log::line("after");
    mosh_app::log::finish("closed normally");

    let text = std::fs::read_to_string(dir.join("ilanaVisual.log")).expect("log");
    let mut from = 0;
    for part in [
        "options: --fps 30",
        " before\n",
        "panic in thread 'stage' at ",
        "log.rs:",
        ": frame 7 failed\n",
        "backtrace of the panic at ",
        " after\n",
        " closed normally\n",
    ] {
        let at = text[from..].find(part);
        from += at.unwrap_or_else(|| panic!("no {part:?} after byte {from} in:\n{text}"));
    }
    assert_eq!(from + " closed normally\n".len(), text.len());
    let _ = std::fs::remove_dir_all(dir);
}
