//! The overview's keys (doc_overview.md OV8) over the strip and the placed cards: the arrows
//! move between cards by their position, across rows of unequal length, and within the strip
//! by its order; Tab and Shift+Tab move between the strip and the grid; Page Up and Page Down
//! select the previous or next workspace, and Ctrl+1 to Ctrl+9 workspace n; Enter activates
//! the focus; Escape hides the overview; Delete does nothing, so that no single key closes a
//! window by accident.

use crate::model::Axis;
use crate::place::Placed;

/// What has the keyboard's focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// A workspace of the strip, by its index.
    Strip(usize),
    /// A card of the grid, by its index in reading order.
    Grid(usize),
}

/// A key the overview handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Tab.
    Tab,
    /// Shift+Tab.
    BackTab,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// Ctrl with a digit from 1 to 9.
    CtrlDigit(u8),
    /// Enter.
    Enter,
    /// Escape, Super+W or the key that opened the overview.
    Escape,
    /// Delete.
    Delete,
}

/// What a key asks of the overview beyond moving the focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing more.
    None,
    /// Activate the focused window, or switch to the focused workspace, as a double-click on its
    /// miniature does.
    Activate(Focus),
    /// Hide the overview; the focus returns to the window that had it.
    Hide,
}

/// The overview's place before a key.
#[derive(Clone, Copy, Debug)]
pub struct Nav<'a> {
    /// The selected workspace's cards, in reading order.
    pub cards: &'a [Placed],
    /// The number of workspaces in the strip.
    pub workspaces: usize,
    /// The selected workspace, whose cards the grid shows.
    pub selected: usize,
    /// The focus.
    pub focus: Focus,
    /// The strip's direction.
    pub axis: Axis,
    /// Right-to-left text, under which the strip runs from the right.
    pub rtl: bool,
}

/// The overview's place after a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    /// The focus. After a key that selects another workspace from the grid it is that
    /// workspace's first card, which the caller places anew.
    pub focus: Focus,
    /// The selected workspace.
    pub selected: usize,
    /// What else the key asks.
    pub effect: Effect,
}

/// The step `key` takes from `nav`.
pub fn key(nav: &Nav, key: Key) -> Step {
    let stay = Step {
        focus: nav.focus,
        selected: nav.selected,
        effect: Effect::None,
    };
    let select = |workspace: Option<usize>| match workspace.filter(|&w| w < nav.workspaces) {
        Some(selected) => Step {
            focus: match nav.focus {
                Focus::Strip(_) => Focus::Strip(selected),
                Focus::Grid(_) => Focus::Grid(0),
            },
            selected,
            effect: Effect::None,
        },
        None => stay,
    };
    match (key, nav.focus) {
        (Key::Delete, _) => stay,
        (Key::Escape, _) => Step {
            effect: Effect::Hide,
            ..stay
        },
        (Key::Enter, focus) => Step {
            effect: Effect::Activate(focus),
            ..stay
        },
        (Key::Tab | Key::BackTab, Focus::Strip(_)) if !nav.cards.is_empty() => Step {
            focus: Focus::Grid(0),
            ..stay
        },
        (Key::Tab | Key::BackTab, Focus::Grid(_)) => Step {
            focus: Focus::Strip(nav.selected),
            ..stay
        },
        (Key::PageUp, _) => select(nav.selected.checked_sub(1)),
        (Key::PageDown, _) => select(nav.selected.checked_add(1)),
        (Key::CtrlDigit(n), _) => select(usize::from(n).checked_sub(1).filter(|_| n <= 9)),
        (arrow, Focus::Strip(at)) => match strip_move(arrow, nav.axis, nav.rtl) {
            Some(true) => select(at.checked_add(1)),
            Some(false) => select(at.checked_sub(1)),
            None => stay,
        },
        (arrow, Focus::Grid(at)) => match grid_move(nav.cards, at, arrow) {
            Some(to) => Step {
                focus: Focus::Grid(to),
                ..stay
            },
            None => stay,
        },
    }
}

/// Whether `arrow` moves forward (`true`) or back along the strip, or not at all.
fn strip_move(arrow: Key, axis: Axis, rtl: bool) -> Option<bool> {
    match (axis, arrow) {
        (Axis::Horizontal, Key::Right) => Some(!rtl),
        (Axis::Horizontal, Key::Left) => Some(rtl),
        (Axis::Vertical, Key::Down) => Some(true),
        (Axis::Vertical, Key::Up) => Some(false),
        _ => None,
    }
}

/// The card `arrow` reaches from the card at `at`, by position: the nearest one in the same
/// row to the left or the right, or in the row above or below the one whose centre is nearest.
fn grid_move(cards: &[Placed], at: usize, arrow: Key) -> Option<usize> {
    let from = cards.get(at)?;
    let x = from.frame.centre_x();
    let candidates = cards.iter().enumerate().filter(|(_, c)| match arrow {
        Key::Left => c.row == from.row && c.frame.centre_x() < x,
        Key::Right => c.row == from.row && c.frame.centre_x() > x,
        Key::Up => from.row.checked_sub(1) == Some(c.row),
        Key::Down => from.row.checked_add(1) == Some(c.row),
        _ => false,
    });
    candidates
        .min_by(|(_, a), (_, b)| {
            (a.frame.centre_x() - x)
                .abs()
                .total_cmp(&(b.frame.centre_x() - x).abs())
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::place::Frame;

    /// Rows of unequal length: three cards above, two below, centred.
    fn cards() -> Vec<Placed> {
        let card = |row: usize, x: f64| Placed {
            index: 0,
            row,
            frame: Frame {
                x,
                y: row as f64 * 300.0,
                width: 200.0,
                height: 200.0,
            },
        };
        vec![
            card(0, 100.0),
            card(0, 400.0),
            card(0, 700.0),
            card(1, 250.0),
            card(1, 550.0),
        ]
    }

    fn nav(cards: &[Placed], focus: Focus) -> Nav<'_> {
        Nav {
            cards,
            workspaces: 4,
            selected: 1,
            focus,
            axis: Axis::Horizontal,
            rtl: false,
        }
    }

    fn focus(cards: &[Placed], from: Focus, k: Key) -> Focus {
        key(&nav(cards, from), k).focus
    }

    #[test]
    fn arrows_cross_rows_of_unequal_length() {
        let cards = cards();
        assert_eq!(focus(&cards, Focus::Grid(0), Key::Right), Focus::Grid(1));
        assert_eq!(
            focus(&cards, Focus::Grid(2), Key::Right),
            Focus::Grid(2),
            "the row's end"
        );
        assert_eq!(focus(&cards, Focus::Grid(1), Key::Left), Focus::Grid(0));
        assert_eq!(
            focus(&cards, Focus::Grid(0), Key::Down),
            Focus::Grid(3),
            "nearest below"
        );
        assert_eq!(focus(&cards, Focus::Grid(2), Key::Down), Focus::Grid(4));
        assert_eq!(
            focus(&cards, Focus::Grid(4), Key::Up),
            Focus::Grid(1),
            "nearest above"
        );
        assert_eq!(
            focus(&cards, Focus::Grid(4), Key::Down),
            Focus::Grid(4),
            "the last row"
        );
        assert_eq!(focus(&cards, Focus::Grid(3), Key::Right), Focus::Grid(4));
    }

    #[test]
    fn tab_moves_between_strip_and_grid() {
        let cards = cards();
        assert_eq!(focus(&cards, Focus::Strip(1), Key::Tab), Focus::Grid(0));
        assert_eq!(focus(&cards, Focus::Grid(3), Key::Tab), Focus::Strip(1));
        assert_eq!(focus(&cards, Focus::Grid(3), Key::BackTab), Focus::Strip(1));
        assert_eq!(
            focus(&[], Focus::Strip(1), Key::Tab),
            Focus::Strip(1),
            "an empty grid"
        );
    }

    #[test]
    fn page_keys_and_ctrl_digits_select_a_workspace() {
        let cards = cards();
        let step = |from, k| {
            let s = key(&nav(&cards, from), k);
            (s.focus, s.selected)
        };
        assert_eq!(step(Focus::Strip(1), Key::PageUp), (Focus::Strip(0), 0));
        assert_eq!(step(Focus::Strip(1), Key::PageDown), (Focus::Strip(2), 2));
        assert_eq!(step(Focus::Grid(2), Key::PageDown), (Focus::Grid(0), 2));
        assert_eq!(step(Focus::Grid(2), Key::CtrlDigit(4)), (Focus::Grid(0), 3));
        assert_eq!(
            step(Focus::Grid(2), Key::CtrlDigit(5)),
            (Focus::Grid(2), 1),
            "no fifth"
        );
        assert_eq!(step(Focus::Grid(2), Key::CtrlDigit(0)), (Focus::Grid(2), 1));
        let mut first = nav(&cards, Focus::Strip(0));
        first.selected = 0;
        assert_eq!(
            key(&first, Key::PageUp).selected,
            0,
            "no workspace before the first"
        );
        assert_eq!(step(Focus::Strip(1), Key::Right), (Focus::Strip(2), 2));
        let mut rtl = nav(&cards, Focus::Strip(1));
        rtl.rtl = true;
        assert_eq!(
            key(&rtl, Key::Left).selected,
            2,
            "the strip runs from the right"
        );
    }

    #[test]
    fn delete_does_nothing() {
        let cards = cards();
        let before = nav(&cards, Focus::Grid(3));
        assert_eq!(
            key(&before, Key::Delete),
            Step {
                focus: Focus::Grid(3),
                selected: 1,
                effect: Effect::None
            }
        );
    }

    #[test]
    fn enter_activates_and_escape_hides() {
        let cards = cards();
        assert_eq!(
            key(&nav(&cards, Focus::Grid(3)), Key::Enter).effect,
            Effect::Activate(Focus::Grid(3))
        );
        assert_eq!(
            key(&nav(&cards, Focus::Strip(1)), Key::Escape).effect,
            Effect::Hide
        );
    }
}
