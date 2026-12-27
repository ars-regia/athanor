//! Application-level key accelerators (doc_own_stack.md SR11): a key with modifiers, registered
//! per window and scope, shown on menu items and carried in the accessible tree.

use crate::driver::KeyModifiers;
use crate::widget::WidgetId;
use smithay_client_toolkit::seat::keyboard::Keysym;
use std::fmt;

/// Identifier of a registered accelerator in a [`Ui`](crate::Ui). Never reused within a `Ui`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AcceleratorId(pub(crate) u64);

/// Where a registered accelerator is active within a window's [`Ui`](crate::Ui).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AcceleratorScope {
    /// Active anywhere in the window when the focused widget does not take the key.
    Window,
    /// Active when focus is on the given widget or any descendant of it, and that widget does not
    /// take the key.
    Subtree(WidgetId),
}

/// The key of an [`Accelerator`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AcceleratorKey {
    /// A printable character, normalized to lowercase for letters. A press matches by the key's
    /// first-level symbol with Shift apart, so a character reached only with Shift (`+` on a US
    /// keyboard) is registered as its unshifted key with Shift, and a letter of another script's
    /// layout matches its own character, not the Latin one.
    Char(char),
    /// A function key `F1`..`F24`.
    Function(u8),
    /// The Space key.
    Space,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Home key.
    Home,
    /// End key.
    End,
    /// Page Up key.
    PageUp,
    /// Page Down key.
    PageDown,
    /// Tab key.
    Tab,
    /// Return or Enter key.
    Enter,
    /// Backspace key.
    Backspace,
    /// Delete key.
    Delete,
    /// Escape key.
    Escape,
    /// Insert key.
    Insert,
    /// Menu key.
    Menu,
}

impl AcceleratorKey {
    /// Normalizes a character key: `' '` becomes [`AcceleratorKey::Space`], and uppercase letters
    /// with a single-character lowercase form are lowercased.
    pub fn char(c: char) -> Self {
        if c == ' ' {
            return Self::Space;
        }
        let lower = if c.is_uppercase() {
            let mut it = c.to_lowercase();
            match (it.next(), it.next()) {
                (Some(l), None) => l,
                _ => c,
            }
        } else {
            c
        };
        Self::Char(lower)
    }
}

/// A key with modifiers that triggers an application action (doc_own_stack.md SR11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Accelerator {
    /// Modifiers held with the key; [`KeyModifiers::caps_lock`] is ignored when matching.
    pub modifiers: KeyModifiers,
    /// The key itself.
    pub key: AcceleratorKey,
}

impl Accelerator {
    /// Creates an accelerator from `modifiers` and `key`.
    pub const fn new(modifiers: KeyModifiers, key: AcceleratorKey) -> Self {
        Self { modifiers, key }
    }

    /// Creates an accelerator with no modifiers for `key`.
    pub const fn from_key(key: AcceleratorKey) -> Self {
        Self {
            modifiers: KeyModifiers::none(),
            key,
        }
    }

    /// Creates an accelerator with no modifiers for character `c`.
    pub fn char(c: char) -> Self {
        Self::from_key(AcceleratorKey::char(c))
    }

    /// Creates an accelerator with no modifiers for function key `F{n}`.
    pub const fn function(n: u8) -> Self {
        Self::from_key(AcceleratorKey::Function(n))
    }

    /// Creates an accelerator with no modifiers for Space.
    pub const fn space() -> Self {
        Self::from_key(AcceleratorKey::Space)
    }

    /// Creates an accelerator with no modifiers for Up arrow.
    pub const fn up() -> Self {
        Self::from_key(AcceleratorKey::Up)
    }

    /// Creates an accelerator with no modifiers for Down arrow.
    pub const fn down() -> Self {
        Self::from_key(AcceleratorKey::Down)
    }

    /// Creates an accelerator with no modifiers for Left arrow.
    pub const fn left() -> Self {
        Self::from_key(AcceleratorKey::Left)
    }

    /// Creates an accelerator with no modifiers for Right arrow.
    pub const fn right() -> Self {
        Self::from_key(AcceleratorKey::Right)
    }

    /// Creates an accelerator with no modifiers for Home.
    pub const fn home() -> Self {
        Self::from_key(AcceleratorKey::Home)
    }

    /// Creates an accelerator with no modifiers for End.
    pub const fn end() -> Self {
        Self::from_key(AcceleratorKey::End)
    }

    /// Creates an accelerator with no modifiers for Page Up.
    pub const fn page_up() -> Self {
        Self::from_key(AcceleratorKey::PageUp)
    }

    /// Creates an accelerator with no modifiers for Page Down.
    pub const fn page_down() -> Self {
        Self::from_key(AcceleratorKey::PageDown)
    }

    /// Creates an accelerator with no modifiers for Tab.
    pub const fn tab() -> Self {
        Self::from_key(AcceleratorKey::Tab)
    }

    /// Creates an accelerator with no modifiers for Enter.
    pub const fn enter() -> Self {
        Self::from_key(AcceleratorKey::Enter)
    }

    /// Adds the Ctrl modifier.
    pub const fn ctrl(mut self) -> Self {
        self.modifiers.ctrl = true;
        self
    }

    /// Adds the Shift modifier.
    pub const fn shift(mut self) -> Self {
        self.modifiers.shift = true;
        self
    }

    /// Adds the Alt modifier.
    pub const fn alt(mut self) -> Self {
        self.modifiers.alt = true;
        self
    }

    /// Adds the Super (logo) modifier.
    pub const fn logo(mut self) -> Self {
        self.modifiers.logo = true;
        self
    }

    /// Whether `self` matches `other`, ignoring `caps_lock`.
    pub fn matches(&self, other: &Self) -> bool {
        self.key == other.key
            && self.modifiers.ctrl == other.modifiers.ctrl
            && self.modifiers.shift == other.modifiers.shift
            && self.modifiers.alt == other.modifiers.alt
            && self.modifiers.logo == other.modifiers.logo
    }
}

impl fmt::Display for Accelerator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.modifiers.alt {
            f.write_str("Alt+")?;
        }
        if self.modifiers.shift {
            f.write_str("Shift+")?;
        }
        if self.modifiers.logo {
            f.write_str("Super+")?;
        }
        match self.key {
            AcceleratorKey::Char(c) => {
                if c.is_alphabetic() {
                    for up in c.to_uppercase() {
                        write!(f, "{up}")?;
                    }
                    Ok(())
                } else {
                    write!(f, "{c}")
                }
            }
            AcceleratorKey::Function(n) => write!(f, "F{n}"),
            AcceleratorKey::Space => f.write_str("Space"),
            AcceleratorKey::Up => f.write_str("Up"),
            AcceleratorKey::Down => f.write_str("Down"),
            AcceleratorKey::Left => f.write_str("Left"),
            AcceleratorKey::Right => f.write_str("Right"),
            AcceleratorKey::Home => f.write_str("Home"),
            AcceleratorKey::End => f.write_str("End"),
            AcceleratorKey::PageUp => f.write_str("PageUp"),
            AcceleratorKey::PageDown => f.write_str("PageDown"),
            AcceleratorKey::Tab => f.write_str("Tab"),
            AcceleratorKey::Enter => f.write_str("Enter"),
            AcceleratorKey::Backspace => f.write_str("Backspace"),
            AcceleratorKey::Delete => f.write_str("Delete"),
            AcceleratorKey::Escape => f.write_str("Escape"),
            AcceleratorKey::Insert => f.write_str("Insert"),
            AcceleratorKey::Menu => f.write_str("Menu"),
        }
    }
}

/// Maps an xkb `keysym` to an [`AcceleratorKey`], if it represents a bindable key.
pub(crate) fn key_from_keysym(keysym: Keysym) -> Option<AcceleratorKey> {
    match keysym {
        Keysym::Tab | Keysym::ISO_Left_Tab => Some(AcceleratorKey::Tab),
        Keysym::Return | Keysym::KP_Enter => Some(AcceleratorKey::Enter),
        Keysym::BackSpace => Some(AcceleratorKey::Backspace),
        Keysym::Delete => Some(AcceleratorKey::Delete),
        Keysym::Escape => Some(AcceleratorKey::Escape),
        Keysym::space => Some(AcceleratorKey::Space),
        Keysym::Up => Some(AcceleratorKey::Up),
        Keysym::Down => Some(AcceleratorKey::Down),
        Keysym::Left => Some(AcceleratorKey::Left),
        Keysym::Right => Some(AcceleratorKey::Right),
        Keysym::Home => Some(AcceleratorKey::Home),
        Keysym::End => Some(AcceleratorKey::End),
        Keysym::Page_Up => Some(AcceleratorKey::PageUp),
        Keysym::Page_Down => Some(AcceleratorKey::PageDown),
        Keysym::Insert => Some(AcceleratorKey::Insert),
        Keysym::Menu => Some(AcceleratorKey::Menu),
        _ => {
            let raw = keysym.raw();
            if (Keysym::F1.raw()..=Keysym::F24.raw()).contains(&raw) {
                // F1 to F24 are consecutive keysyms: the offset from F1 is 0 to 23.
                raw.checked_sub(Keysym::F1.raw())
                    .and_then(|offset| u8::try_from(offset).ok())
                    .and_then(|offset| offset.checked_add(1))
                    .map(AcceleratorKey::Function)
            } else {
                keysym
                    .key_char()
                    .filter(|c| !c.is_control())
                    .map(AcceleratorKey::char)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_matches_expected_labels() {
        assert_eq!(Accelerator::char('l').ctrl().to_string(), "Ctrl+L");
        assert_eq!(Accelerator::char('h').ctrl().to_string(), "Ctrl+H");
        assert_eq!(Accelerator::space().ctrl().to_string(), "Ctrl+Space");
        assert_eq!(Accelerator::up().alt().to_string(), "Alt+Up");
        assert_eq!(Accelerator::left().alt().to_string(), "Alt+Left");
        assert_eq!(Accelerator::right().alt().to_string(), "Alt+Right");
        assert_eq!(
            Accelerator::char('n').ctrl().shift().to_string(),
            "Ctrl+Shift+N"
        );
        assert_eq!(Accelerator::function(6).to_string(), "F6");
    }

    #[test]
    fn matching_ignores_caps_lock_and_case() {
        let a = Accelerator::char('L').ctrl();
        let mut b = Accelerator::char('l').ctrl();
        b.modifiers.caps_lock = true;
        assert!(a.matches(&b));
        assert!(!a.matches(&Accelerator::char('l').ctrl().shift()));
    }

    #[test]
    fn keysym_mapping_covers_chooser_and_function_keys() {
        assert_eq!(key_from_keysym(Keysym::l), Some(AcceleratorKey::Char('l')));
        assert_eq!(key_from_keysym(Keysym::N), Some(AcceleratorKey::Char('n')));
        assert_eq!(key_from_keysym(Keysym::space), Some(AcceleratorKey::Space));
        assert_eq!(key_from_keysym(Keysym::Up), Some(AcceleratorKey::Up));
        assert_eq!(key_from_keysym(Keysym::Left), Some(AcceleratorKey::Left));
        assert_eq!(key_from_keysym(Keysym::Right), Some(AcceleratorKey::Right));
        assert_eq!(
            key_from_keysym(Keysym::F6),
            Some(AcceleratorKey::Function(6))
        );
        assert_eq!(
            key_from_keysym(Keysym::F12),
            Some(AcceleratorKey::Function(12))
        );
        assert_eq!(
            key_from_keysym(Keysym::ISO_Left_Tab),
            Some(AcceleratorKey::Tab)
        );
        assert_eq!(key_from_keysym(Keysym::Shift_L), None);
    }
}
