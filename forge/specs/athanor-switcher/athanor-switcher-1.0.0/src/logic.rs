//! What the switcher decides (doc_overview.md section 8): the order of use (OV23), the window
//! selected and how the calls move it, the held modifier and the quick press (OV24), and the
//! names the rows read with (OV25). No Sal, Wayland or D-Bus type: every rule here is tested
//! without a display.

use athanor_unit::text;

use crate::i18n::{tr, tr_fill, tr_with};

/// A call of `os.athanor.Switcher1` (OV20), and the keys that do the same while the card is
/// shown: Tab and Down as `Next`, Shift+Tab and Up as `Previous` (OV24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Next,
    Previous,
}

/// The windows in order of most recent use (OV23), each with whether the compositor reports it
/// activated. Kept by the client, never saved.
#[derive(Debug)]
pub struct Order<K> {
    windows: Vec<(K, bool)>,
}

impl<K: Copy + Eq> Order<K> {
    /// At start: the activated window first, the others in the order the compositor reported
    /// them.
    pub fn new(reported: impl IntoIterator<Item = (K, bool)>) -> Order<K> {
        let (mut windows, others): (Vec<_>, Vec<_>) =
            reported.into_iter().partition(|&(_, activated)| activated);
        windows.extend(others);
        Order { windows }
    }

    /// A window added or changed: it moves to the front when its state gains `activated`; a new
    /// one enters at the front when it is activated and second otherwise.
    pub fn seen(&mut self, id: K, activated: bool) {
        match self.windows.iter().position(|&(w, _)| w == id) {
            Some(at) => {
                let was = std::mem::replace(&mut self.windows[at].1, activated);
                if activated && !was {
                    let window = self.windows.remove(at);
                    self.windows.insert(0, window);
                }
            }
            None => {
                let at = if activated {
                    0
                } else {
                    self.windows.len().min(1)
                };
                self.windows.insert(at, (id, activated));
            }
        }
    }

    /// A window closed: it leaves the order.
    pub fn removed(&mut self, id: K) {
        self.windows.retain(|&(w, _)| w != id);
    }

    /// The windows, the one used last first.
    pub fn ids(&self) -> Vec<K> {
        self.windows.iter().map(|&(id, _)| id).collect()
    }
}

/// The card's rows, the order of use when it opened, and the selected row (OV24).
#[derive(Debug, PartialEq, Eq)]
pub struct Card<K> {
    rows: Vec<K>,
    selected: usize,
}

impl<K: Copy + Eq> Card<K> {
    /// The card a call opens on `order`: the second window for `Next`, the last for
    /// `Previous`, or the only one; none without a window.
    pub fn open(order: Vec<K>, call: Call) -> Option<Card<K>> {
        let n = order.len();
        let selected = match (n, call) {
            (0, _) => return None,
            (1, _) => 0,
            (_, Call::Next) => 1,
            (_, Call::Previous) => n - 1,
        };
        Some(Card {
            rows: order,
            selected,
        })
    }

    /// Moves the selection by one, wrapping after the last row and before the first.
    pub fn step(&mut self, call: Call) {
        let n = self.rows.len();
        self.selected = match call {
            Call::Next => (self.selected + 1) % n,
            Call::Previous => (self.selected + n - 1) % n,
        };
    }

    pub fn rows(&self) -> &[K] {
        &self.rows
    }

    pub fn selected(&self) -> K {
        self.rows[self.selected]
    }

    /// Selects the row of `id`, as a click chooses it; `false` for a window not on the card.
    pub fn select(&mut self, id: K) -> bool {
        match self.rows.iter().position(|&w| w == id) {
            Some(at) => {
                self.selected = at;
                true
            }
            None => false,
        }
    }

    /// A window closed while the card is shown: it leaves the card, and when it was selected the
    /// next one is (failure behaviour of section 8). `false` once no row is left: the card closes.
    pub fn removed(&mut self, id: K) -> bool {
        if let Some(at) = self.rows.iter().position(|&w| w == id) {
            self.rows.remove(at);
            if at < self.selected {
                self.selected -= 1;
            }
            if self.selected >= self.rows.len() {
                self.selected = 0;
            }
        }
        !self.rows.is_empty()
    }
}

/// The modifier that keeps the card open while it is held (OV24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Alt,
    /// Super, when it alone is held: Super+Tab under cosmic-comp.
    Super,
}

/// The held modifier read from the first `modifiers` event after the keyboard entered, from
/// the modifiers pressed or locked: none is a quick press. A latched modifier was used by the
/// Tab that called the switcher, so the caller leaves it out.
pub fn held(alt: bool, logo: bool) -> Option<Held> {
    match (alt, logo) {
        (true, _) => Some(Held::Alt),
        (false, true) => Some(Held::Super),
        (false, false) => None,
    }
}

/// Whether `held` is still pressed or locked: once it is not, the selected window is chosen.
pub fn still_held(held: Held, alt: bool, logo: bool) -> bool {
    match held {
        Held::Alt => alt,
        Held::Super => logo,
    }
}

/// A window's title as a row shows it: one line, without control or bidirectional characters
/// (OV22, as OV5 cleans titles).
pub fn title(raw: &str) -> String {
    text::line(raw, text::TITLE_CHARS)
}

/// The name a row reads with: "<title>, <application>", the application alone for a window
/// without a title, and "minimised" after it for a minimised window (OV25). AT-SPI has no
/// state for a minimised window, so its name carries it.
pub fn row_name(title: &str, application: &str, minimised: bool) -> String {
    let name = if title.is_empty() {
        application.to_owned()
    } else {
        tr_fill(
            "{title}, {application}",
            &[("title", title), ("application", application)],
        )
    };
    if minimised {
        tr_with("{name}, minimised", "name", &name)
    } else {
        name
    }
}

/// The label a minimised window's row shows beside its title (OV22).
pub fn minimised_label() -> String {
    tr("Minimised")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_start_the_activated_window_comes_first_and_the_others_keep_their_order() {
        let order = Order::new([(1, false), (2, false), (3, true), (4, false)]);
        assert_eq!(order.ids(), [3, 1, 2, 4]);
    }

    #[test]
    fn a_window_moves_to_the_front_when_it_gains_activated() {
        let mut order = Order::new([(1, true), (2, false), (3, false)]);
        order.seen(1, false);
        order.seen(3, true);
        assert_eq!(order.ids(), [3, 1, 2]);
        // A change that keeps it activated, a new title say, moves nothing.
        order.seen(2, false);
        order.seen(3, true);
        assert_eq!(order.ids(), [3, 1, 2]);
        order.seen(3, false);
        order.seen(2, true);
        assert_eq!(order.ids(), [2, 3, 1]);
    }

    #[test]
    fn a_new_window_enters_first_when_activated_and_second_otherwise() {
        let mut order = Order::new([(1, true), (2, false)]);
        order.seen(3, false);
        assert_eq!(order.ids(), [1, 3, 2]);
        order.seen(4, true);
        assert_eq!(order.ids(), [4, 1, 3, 2]);
        let mut empty = Order::new([]);
        empty.seen(5, false);
        assert_eq!(empty.ids(), [5]);
    }

    #[test]
    fn a_closed_window_leaves_the_order() {
        let mut order = Order::new([(1, true), (2, false), (3, false)]);
        order.removed(2);
        order.removed(9);
        assert_eq!(order.ids(), [1, 3]);
    }

    #[test]
    fn the_first_call_selects_the_second_the_last_or_the_only_window() {
        assert_eq!(Card::<u32>::open(Vec::new(), Call::Next), None);
        let selected = |order: Vec<u32>, call| Card::open(order, call).map(|c| c.selected());
        assert_eq!(selected(vec![7], Call::Next), Some(7));
        assert_eq!(selected(vec![7], Call::Previous), Some(7));
        assert_eq!(selected(vec![1, 2, 3], Call::Next), Some(2));
        assert_eq!(selected(vec![1, 2, 3], Call::Previous), Some(3));
    }

    /// With Tab pressed n times while the modifier is held, the first press included, the
    /// selection is n places back in the order of use, the window in use counting as 0, and
    /// wrapping after the last (OV24; acceptance item 6).
    #[test]
    fn n_presses_select_the_window_n_places_back_and_wrap() {
        let order: Vec<u32> = (0..5).collect();
        for n in 1..=12 {
            let mut card = Card::open(order.clone(), Call::Next).expect("windows");
            for _ in 1..n {
                card.step(Call::Next);
            }
            assert_eq!(card.selected(), n % 5, "{n} presses");
        }
        let mut card = Card::open(order, Call::Previous).expect("windows");
        assert_eq!(card.selected(), 4);
        card.step(Call::Next);
        assert_eq!(card.selected(), 0, "Next wraps after the last");
        card.step(Call::Previous);
        card.step(Call::Previous);
        assert_eq!(card.selected(), 3);
    }

    #[test]
    fn a_selected_window_that_closes_gives_the_selection_to_the_next() {
        let mut card = Card::open(vec![1, 2, 3], Call::Next).expect("windows");
        assert!(card.removed(2));
        assert_eq!((card.rows(), card.selected()), (&[1, 3][..], 3));
        assert!(card.removed(3));
        assert_eq!(card.selected(), 1, "after the last, the first");
        assert!(card.removed(9), "a window not on the card changes nothing");
        assert!(!card.removed(1), "no row left: the card closes");
    }

    #[test]
    fn a_window_before_the_selection_that_closes_keeps_the_selection() {
        let mut card = Card::open(vec![1, 2, 3], Call::Previous).expect("windows");
        assert!(card.removed(1));
        assert_eq!(card.selected(), 3);
        assert!(card.select(2));
        assert!(!card.select(9));
        assert_eq!(card.selected(), 2);
    }

    #[test]
    fn alt_holds_the_card_and_super_only_alone() {
        assert_eq!(held(false, false), None, "a quick press");
        assert_eq!(held(true, false), Some(Held::Alt));
        assert_eq!(held(true, true), Some(Held::Alt));
        assert_eq!(held(false, true), Some(Held::Super));
        assert!(still_held(Held::Alt, true, false));
        assert!(!still_held(Held::Alt, false, true), "Alt released: chosen");
        assert!(!still_held(Held::Super, true, false));
    }

    #[test]
    fn a_row_reads_its_title_then_its_application() {
        assert_eq!(
            row_name("Notes", "Text Editor", false),
            "Notes, Text Editor"
        );
        assert_eq!(row_name("", "Terminal", false), "Terminal");
        assert_eq!(row_name("a", "Files", true), "a, Files, minimised");
    }

    #[test]
    fn a_title_that_looks_like_a_placeholder_is_read_as_it_is() {
        assert_eq!(
            row_name("{application}", "Files", false),
            "{application}, Files"
        );
        assert_eq!(
            row_name("{name}", "{title}", true),
            "{name}, {title}, minimised"
        );
    }

    #[test]
    fn a_title_is_one_line_without_bidirectional_controls() {
        assert_eq!(title("ab\u{202e}c\nd\u{7}"), "abcd");
    }
}
