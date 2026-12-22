//! mosh-app: see docs/superpowers/plans/2026-11-17-native-port.md, Task 2.6.
//!
//! The app never exits on its own and never shows a dialog: an error is one line on stderr
//! and in the log file, and the show keeps running.

use mosh_app::log;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    log::start(log::folder().as_deref(), &args);
    if let Err(error) = mosh_app::shell::run() {
        log::line(error.to_string());
        log::finish("closed after an error");
        std::process::exit(1);
    }
    log::finish("closed normally");
}
