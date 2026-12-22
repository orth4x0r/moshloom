//! What a running show asks of Windows: a display that stays on and a stage without a cursor.

use crate::monitor::StageWindow;

/// How much of the machine has to stay awake.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Awake {
    /// Nothing is running: the user's own power settings apply.
    #[default]
    Released,
    /// A recording or the virtual output runs without a stage: the display may turn off.
    System,
    /// A stage window is open.
    Display,
}

impl Awake {
    pub(super) fn wanted(stage_open: bool, exporting: bool) -> Awake {
        if stage_open {
            Awake::Display
        } else if exporting {
            Awake::System
        } else {
            Awake::Released
        }
    }
}

/// The last state asked of Windows, so only a change is worth a call.
#[derive(Debug, Default)]
pub(super) struct KeepAwake {
    held: Awake,
    /// A refused request was already logged.
    pub(super) failure_logged: bool,
}

impl KeepAwake {
    /// The state to request now, or `None` when it is already held.
    pub(super) fn change(&mut self, wanted: Awake) -> Option<Awake> {
        (std::mem::replace(&mut self.held, wanted) != wanted).then_some(wanted)
    }
}

/// A fullscreen stage is all picture. A windowed one is moved and resized with the mouse.
pub(super) fn hides_cursor(stage: StageWindow) -> bool {
    matches!(stage, StageWindow::Fullscreen { .. })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor::Area;

    #[test]
    fn a_stage_keeps_the_display_on_and_an_export_only_the_system() {
        assert_eq!(Awake::wanted(false, false), Awake::Released);
        assert_eq!(Awake::wanted(false, true), Awake::System);
        assert_eq!(Awake::wanted(true, false), Awake::Display);
        assert_eq!(Awake::wanted(true, true), Awake::Display);
    }

    #[test]
    fn only_a_change_is_requested() {
        let mut awake = KeepAwake::default();
        assert_eq!(awake.change(Awake::Released), None);
        assert_eq!(awake.change(Awake::Display), Some(Awake::Display));
        assert_eq!(awake.change(Awake::Display), None);
        assert_eq!(awake.change(Awake::System), Some(Awake::System));
        assert_eq!(awake.change(Awake::Released), Some(Awake::Released));
        assert_eq!(awake.change(Awake::Released), None);
    }

    #[test]
    fn only_a_fullscreen_stage_hides_the_cursor() {
        let area = Area { x: 0, y: 0, width: 1280, height: 720 };
        assert!(hides_cursor(StageWindow::Fullscreen { monitor: 1 }));
        assert!(!hides_cursor(StageWindow::Windowed { monitor: 1, area }));
        assert!(!hides_cursor(StageWindow::Hidden));
    }
}
