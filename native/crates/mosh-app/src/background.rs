//! One slow call at a time, off the render thread.
//!
//! Opening an audio endpoint or asking Windows for its MIDI ports takes from a few to hundreds of
//! milliseconds, and the render thread needs both while the show runs: when Live goes away, and
//! every few seconds to notice a controller. A [`Background`] runs the call on a thread of its own
//! and hands the result over on a later frame.

use std::sync::mpsc::{Receiver, TryRecvError, sync_channel};

/// A call that is running, or whose result has not been taken yet.
#[derive(Debug)]
pub struct Background<T> {
    pending: Option<Receiver<T>>,
}

impl<T> Default for Background<T> {
    fn default() -> Self {
        Background { pending: None }
    }
}

impl<T: Send + 'static> Background<T> {
    /// Run `job`, unless the last one is still running. Returns whether it was started.
    pub fn start(&mut self, name: &str, job: impl FnOnce() -> T + Send + 'static) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let (tx, rx) = sync_channel(1);
        let spawned = std::thread::Builder::new().name(name.to_string()).spawn(move || {
            // Nobody waiting any more: the result is dropped here, on this thread.
            let _ = tx.send(job());
        });
        if spawned.is_ok() {
            self.pending = Some(rx);
        }
        self.pending.is_some()
    }

    /// The result, once. Never waits.
    pub fn take(&mut self) -> Option<T> {
        match self.pending.as_ref()?.try_recv() {
            Ok(result) => {
                self.pending = None;
                Some(result)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                None
            }
        }
    }

    pub fn running(&self) -> bool {
        self.pending.is_some()
    }

    /// Forget the call that is running: its result answers a question nobody has any more.
    pub fn cancel(&mut self) {
        self.pending = None;
    }
}

/// Drop `value` on a thread of its own: closing a device waits for it.
pub fn drop_later<T: Send + 'static>(value: T) {
    let _ = std::thread::Builder::new()
        .name("mosh-close".into())
        .spawn(move || drop(value));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};

    fn wait_for<T: Send + 'static>(background: &mut Background<T>) -> Option<T> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if let Some(result) = background.take() {
                return Some(result);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        None
    }

    #[test]
    fn a_result_is_handed_over_once_and_nobody_waits_for_it() {
        let (go, gate) = channel::<()>();
        let mut background = Background::default();
        assert!(background.start("test", move || {
            let _ = gate.recv();
            7
        }));
        assert_eq!(background.take(), None, "still running");
        assert!(!background.start("test", || 8), "one at a time");
        go.send(()).expect("the job is waiting");
        assert_eq!(wait_for(&mut background), Some(7));
        assert!(!background.running());
        assert_eq!(background.take(), None);
    }

    #[test]
    fn a_cancelled_call_never_answers_and_makes_room_for_the_next() {
        let mut background = Background::default();
        background.start("test", || 1);
        background.cancel();
        assert!(background.start("test", || 2));
        assert_eq!(wait_for(&mut background), Some(2));
    }

    #[test]
    fn a_call_that_panics_is_over() {
        let mut background: Background<u8> = Background::default();
        background.start("test", || panic!("a driver gave up"));
        let started = Instant::now();
        while background.running() && started.elapsed() < Duration::from_secs(5) {
            assert_eq!(background.take(), None);
        }
        assert!(!background.running());
    }
}
