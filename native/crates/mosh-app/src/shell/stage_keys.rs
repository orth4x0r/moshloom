//! The keyboard while the stage window has the focus: the emergency master toggles, `F11`, and
//! an `Esc` that has to be pressed twice so one stray key cannot close the projector mid-show.

use std::time::{Duration, Instant};

use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};

/// How soon the second `Esc` has to follow the first.
const ESC_CONFIRM: Duration = Duration::from_millis(1500);

/// What a key pressed on the stage asks the shell to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StageKeyAction {
    None,
    ToggleBlackout,
    ToggleHold,
    ToggleFullscreen,
    /// First `Esc`: tell the performer that a second one closes the output.
    ConfirmDetach,
    Detach,
}

impl StageKeyAction {
    /// The same key while the controls are locked: the emergency toggles, and nothing that could
    /// close or move the output.
    pub(super) fn while_locked(self) -> StageKeyAction {
        match self {
            StageKeyAction::ToggleBlackout | StageKeyAction::ToggleHold => self,
            _ => StageKeyAction::None,
        }
    }
}

/// Modifiers and the pending `Esc` of the stage window; reset when it closes or loses the focus.
#[derive(Debug, Default)]
pub(super) struct StageKeys {
    modifiers: ModifiersState,
    esc_at: Option<Instant>,
}

impl StageKeys {
    pub(super) fn set_modifiers(&mut self, modifiers: ModifiersState) {
        self.modifiers = modifiers;
    }

    /// Forget everything: a Shift released in another window never reports back to this one.
    pub(super) fn reset(&mut self) {
        *self = StageKeys::default();
    }

    /// Decide what one key press does. `repeat` presses (a held key) do nothing at all.
    pub(super) fn press(
        &mut self,
        key: &Key,
        physical: PhysicalKey,
        repeat: bool,
        now: Instant,
    ) -> StageKeyAction {
        if repeat {
            return StageKeyAction::None;
        }
        // Any press uses up the pending Esc; only a first Esc sets it again.
        let esc_at = self.esc_at.take();
        match key {
            Key::Named(NamedKey::Escape) => {
                if esc_at.is_some_and(|at| now.saturating_duration_since(at) <= ESC_CONFIRM) {
                    StageKeyAction::Detach
                } else {
                    self.esc_at = Some(now);
                    StageKeyAction::ConfirmDetach
                }
            }
            Key::Named(NamedKey::F11) => StageKeyAction::ToggleFullscreen,
            Key::Character(text) if self.modifiers == ModifiersState::SHIFT => {
                match latin_letter(text, physical) {
                    Some('b') => StageKeyAction::ToggleBlackout,
                    Some('h') => StageKeyAction::ToggleHold,
                    _ => StageKeyAction::None,
                }
            }
            _ => StageKeyAction::None,
        }
    }
}

/// The shortcut letter of a key, lower case. Like egui in the control window: what the layout
/// types, or the key's position on layouts without Latin letters.
fn latin_letter(text: &str, physical: PhysicalKey) -> Option<char> {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii() => Some(c.to_ascii_lowercase()),
        _ => match physical {
            PhysicalKey::Code(KeyCode::KeyB) => Some('b'),
            PhysicalKey::Code(KeyCode::KeyH) => Some('h'),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: ModifiersState = ModifiersState::SHIFT;

    fn keys(modifiers: ModifiersState) -> StageKeys {
        let mut keys = StageKeys::default();
        keys.set_modifiers(modifiers);
        keys
    }

    fn letter(keys: &mut StageKeys, text: &str, code: KeyCode) -> StageKeyAction {
        let key = Key::Character(text.into());
        keys.press(&key, PhysicalKey::Code(code), false, Instant::now())
    }

    fn esc(keys: &mut StageKeys, repeat: bool, now: Instant) -> StageKeyAction {
        let key = Key::Named(NamedKey::Escape);
        keys.press(&key, PhysicalKey::Code(KeyCode::Escape), repeat, now)
    }

    #[test]
    fn shift_b_and_shift_h_toggle_the_master_in_either_case() {
        for text in ["B", "b"] {
            let action = letter(&mut keys(SHIFT), text, KeyCode::KeyB);
            assert_eq!(action, StageKeyAction::ToggleBlackout, "{text}");
        }
        for text in ["H", "h"] {
            let action = letter(&mut keys(SHIFT), text, KeyCode::KeyH);
            assert_eq!(action, StageKeyAction::ToggleHold, "{text}");
        }
    }

    #[test]
    fn the_letter_wins_over_its_position_unless_the_layout_has_no_latin_letters() {
        // Dvorak: B sits on the N key, and the B key types X.
        let action = letter(&mut keys(SHIFT), "B", KeyCode::KeyN);
        assert_eq!(action, StageKeyAction::ToggleBlackout);
        let action = letter(&mut keys(SHIFT), "X", KeyCode::KeyB);
        assert_eq!(action, StageKeyAction::None);
        // Russian: the B key types И, the H key types Р.
        let action = letter(&mut keys(SHIFT), "И", KeyCode::KeyB);
        assert_eq!(action, StageKeyAction::ToggleBlackout);
        let action = letter(&mut keys(SHIFT), "р", KeyCode::KeyH);
        assert_eq!(action, StageKeyAction::ToggleHold);
    }

    #[test]
    fn the_toggles_need_shift_and_nothing_else() {
        for modifiers in [
            ModifiersState::empty(),
            SHIFT | ModifiersState::CONTROL,
            SHIFT | ModifiersState::ALT,
            SHIFT | ModifiersState::CONTROL | ModifiersState::ALT,
            SHIFT | ModifiersState::SUPER,
        ] {
            for (text, code) in [("B", KeyCode::KeyB), ("H", KeyCode::KeyH)] {
                let action = letter(&mut keys(modifiers), text, code);
                assert_eq!(action, StageKeyAction::None, "{modifiers:?}+{text}");
            }
        }
    }

    #[test]
    fn a_held_toggle_fires_once() {
        let mut keys = keys(SHIFT);
        assert_eq!(
            letter(&mut keys, "B", KeyCode::KeyB),
            StageKeyAction::ToggleBlackout
        );
        let key = Key::Character("B".into());
        let held = keys.press(&key, PhysicalKey::Code(KeyCode::KeyB), true, Instant::now());
        assert_eq!(held, StageKeyAction::None);
    }

    #[test]
    fn f11_toggles_fullscreen_at_once() {
        let action = StageKeys::default().press(
            &Key::Named(NamedKey::F11),
            PhysicalKey::Code(KeyCode::F11),
            false,
            Instant::now(),
        );
        assert_eq!(action, StageKeyAction::ToggleFullscreen);
    }

    #[test]
    fn esc_closes_the_output_only_on_the_second_press() {
        let mut keys = StageKeys::default();
        let t0 = Instant::now();
        assert_eq!(esc(&mut keys, false, t0), StageKeyAction::ConfirmDetach);
        assert_eq!(
            esc(&mut keys, false, t0 + ESC_CONFIRM),
            StageKeyAction::Detach
        );
        // The pair is spent: the next Esc starts over.
        assert_eq!(
            esc(&mut keys, false, t0 + ESC_CONFIRM),
            StageKeyAction::ConfirmDetach
        );
    }

    #[test]
    fn a_slow_second_esc_is_a_first_one_again() {
        let mut keys = StageKeys::default();
        let t0 = Instant::now();
        let late = t0 + ESC_CONFIRM + Duration::from_millis(1);
        assert_eq!(esc(&mut keys, false, t0), StageKeyAction::ConfirmDetach);
        assert_eq!(esc(&mut keys, false, late), StageKeyAction::ConfirmDetach);
        assert_eq!(
            esc(&mut keys, false, late + Duration::from_millis(300)),
            StageKeyAction::Detach
        );
    }

    #[test]
    fn another_key_between_two_escs_starts_over() {
        let t0 = Instant::now();
        let soon = t0 + Duration::from_millis(300);
        for (text, code) in [("B", KeyCode::KeyB), ("x", KeyCode::KeyX)] {
            let mut keys = keys(SHIFT);
            assert_eq!(esc(&mut keys, false, t0), StageKeyAction::ConfirmDetach);
            letter(&mut keys, text, code);
            assert_eq!(esc(&mut keys, false, soon), StageKeyAction::ConfirmDetach);
        }
    }

    #[test]
    fn holding_esc_is_one_press() {
        let mut keys = StageKeys::default();
        let t0 = Instant::now();
        assert_eq!(esc(&mut keys, false, t0), StageKeyAction::ConfirmDetach);
        for tick in 1..20 {
            let now = t0 + Duration::from_millis(tick * 33);
            assert_eq!(esc(&mut keys, true, now), StageKeyAction::None);
        }
        assert_eq!(
            esc(&mut keys, false, t0 + Duration::from_millis(900)),
            StageKeyAction::Detach
        );
    }

    #[test]
    fn a_reset_forgets_shift_and_the_first_esc() {
        let mut keys = keys(SHIFT);
        let t0 = Instant::now();
        assert_eq!(esc(&mut keys, false, t0), StageKeyAction::ConfirmDetach);
        keys.reset();
        assert_eq!(
            letter(&mut keys, "B", KeyCode::KeyB),
            StageKeyAction::None
        );
        assert_eq!(esc(&mut keys, false, t0), StageKeyAction::ConfirmDetach);
    }
}
