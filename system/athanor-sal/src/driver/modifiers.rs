//! The modifiers held with a key, which an application reads in [`super::Application::key`],
//! and the keyboard's modifiers by how each is held, which it reads in
//! [`super::Application::modifiers`].

use smithay_client_toolkit::seat::keyboard::Modifiers;

/// The modifiers held with a key: what tells Ctrl+Enter from Enter, say. New ones may be added:
/// start from [`KeyModifiers::default`], which holds none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct KeyModifiers {
    /// Control.
    pub ctrl: bool,
    /// Shift.
    pub shift: bool,
    /// Alt.
    pub alt: bool,
    /// The logo key, Super.
    pub logo: bool,
    /// Caps Lock is on, as the keyboard's xkb state has it: a lock, not a modifier held with
    /// the key, which a password prompt warns of.
    pub caps_lock: bool,
}

impl KeyModifiers {
    /// No modifiers held.
    pub const fn none() -> Self {
        Self {
            ctrl: false,
            shift: false,
            alt: false,
            logo: false,
            caps_lock: false,
        }
    }
}

impl From<Modifiers> for KeyModifiers {
    fn from(held: Modifiers) -> Self {
        Self {
            ctrl: held.ctrl,
            shift: held.shift,
            alt: held.alt,
            logo: held.logo,
            caps_lock: held.caps_lock,
        }
    }
}

/// The modifiers of a `wl_keyboard.modifiers` event, by how each is held: pressed, latched by
/// sticky keys for the next key, or locked until pressed again (doc_overview.md OV27, item 2).
/// A window switcher stays open while its modifier is pressed or locked, and reads a latched
/// one as already used by the key that opened it. `caps_lock` is read in `locked` only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ModifierState {
    /// The modifiers whose keys are pressed.
    pub depressed: KeyModifiers,
    /// The modifiers sticky keys hold for the next key.
    pub latched: KeyModifiers,
    /// The modifiers held until their key is pressed again: Caps Lock, or sticky keys' second
    /// tap.
    pub locked: KeyModifiers,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_lock_is_reported_and_num_lock_is_not() {
        let held = Modifiers {
            ctrl: true,
            caps_lock: true,
            num_lock: true,
            ..Modifiers::default()
        };
        let want = KeyModifiers {
            ctrl: true,
            caps_lock: true,
            ..KeyModifiers::default()
        };
        assert_eq!(KeyModifiers::from(held), want);
    }

    #[test]
    fn caps_lock_off_is_reported_off() {
        let held = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        assert!(!KeyModifiers::from(held).caps_lock);
    }
}
