//! Intellihide, the toolkit dock's `auto-hide` (doc_bar.md BR7; doc_visual_language.md VL7):
//! the dock hides while a window covers it and shows while none does, as athanor-sulphur
//! answers through `athanor_dock_overlap_v1` (doc_own_stack.md decision 35). The keyboard on
//! the dock shows it too, while it holds it: Ctrl+Alt+Tab (AX7) can reach a hidden dock, and
//! where the focus is shows. Its open menu keeps it shown, as the keyboard does, since the
//! compositor moves the keyboard to the menu. The pointer shows it too (maintainer decision,
//! 2026-12-15): a hidden dock keeps a strip of `autohide::STRIP_PX` on its edge, the pointer
//! resting there `autohide::REVEAL_DELAY` reveals it, and it stays revealed while the pointer is
//! on it and `autohide::HIDE_DELAY` after it leaves, through [`crate::autohide::AutoHide`]. No
//! drag holds it. While the session is locked the compositor sends nothing, so the dock keeps its
//! state, and it takes the answer sent at unlock. A dock that starts in `auto-hide` and one switched to it while running
//! both start from [`Intellihide::default`], drawn until the first answer (doc_shell_standard.md
//! ST6).

use athanor_layout::preset::PanelEdge;

use crate::autohide::Rect;
use crate::placement::Anchor;

/// The compositor's last answer for one dock surface, whether the keyboard is on it and
/// whether its menu is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Intellihide {
    overlapped: bool,
    keyboard: bool,
    menu: bool,
    revealed: bool,
}

impl Intellihide {
    /// Whether the dock is drawn: while no window covers it, or while it holds the keyboard, its
    /// menu is open or the pointer revealed it.
    pub fn shown(self) -> bool {
        !self.overlapped || self.keyboard || self.menu || self.revealed
    }

    /// The compositor's answer, `overlapped`; whether the dock is shown or hidden anew, and so
    /// fades. The answer sent again at unlock, unchanged, moves nothing.
    pub fn answer(&mut self, overlapped: bool) -> bool {
        self.set(|state| state.overlapped = overlapped)
    }

    /// The keyboard entered the dock (`true`) or left it; whether it is shown or hidden anew.
    pub fn keyboard(&mut self, focused: bool) -> bool {
        self.set(|state| state.keyboard = focused)
    }

    /// The dock's menu opened (`true`) or closed; whether it is shown or hidden anew. A menu
    /// opened from the keyboard takes it: the dock hears the keyboard leave as the menu opens.
    pub fn menu(&mut self, open: bool) -> bool {
        self.set(|state| state.menu = open)
    }

    /// The pointer revealed the dock from its strip (`true`, `AutoHide::shown`) or the delay
    /// after it left ran out; whether it is shown or hidden anew.
    pub fn revealed(&mut self, revealed: bool) -> bool {
        self.set(|state| state.revealed = revealed)
    }

    fn set(&mut self, change: impl FnOnce(&mut Self)) -> bool {
        let shown = self.shown();
        change(self);
        shown != self.shown()
    }
}

/// Whether the rectangle of [`rectangle`] is where the compositor puts the dock on `anchor`,
/// with the panel on `panel`: the dock sets an exclusive zone of -1, which ignores the other
/// surfaces' zones, so it would sit on the bar where both share the bottom edge (a portrait
/// output with the panel below, `dock_edge`). There, the dock keeps its exclusive zone and does
/// not hide, as under a compositor without the global.
pub fn placeable(anchor: Anchor, panel: PanelEdge) -> bool {
    !(anchor == Anchor::Bottom && panel == PanelEdge::Bottom)
}

/// The rectangle the island occupies when shown, in its output's logical coordinates, for
/// `set_rectangle`. A layer surface of `size` anchored on `anchor` alone, with an exclusive zone
/// of -1, sits on that edge of the whole output and is centred along it (wlr-layer-shell, as
/// Smithay's layer map arranges it, halves included); `island` is in the surface's coordinates.
pub fn rectangle(anchor: Anchor, output: (i32, i32), size: (i32, i32), island: Rect) -> Rect {
    let (width, height) = output;
    // The compositor clamps a surface to its output.
    let (w, h) = (size.0.min(width), size.1.min(height));
    // Saturating: the sizes come from the compositor.
    let centred = |outer: i32, inner: i32| (outer / 2).saturating_sub(inner / 2);
    let (x, y) = match anchor {
        Anchor::Bottom => (centred(width, w), height.saturating_sub(h)),
        Anchor::Left => (0, centred(height, h)),
        Anchor::Right => (width.saturating_sub(w), centred(height, h)),
    };
    Rect {
        x: x.saturating_add(island.x),
        y: y.saturating_add(island.y),
        w: island.w,
        h: island.h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // doc_shell_standard.md ST6, intellihide's scenarios. The fades' times, within 0.3 s, are
    // the toolkit dock's tests (`toolkit/dock.rs`).

    #[test]
    fn the_pointer_resting_on_the_strip_shows_the_dock() {
        use crate::autohide::{AutoHide, Event, Timer, HIDE_DELAY, REVEAL_DELAY};
        let (mut hide, mut reveal) = (Intellihide::default(), AutoHide::default());
        assert!(hide.answer(true), "a window covers it: hidden");
        assert_eq!(reveal.feed(Event::PointerIn), Timer::Start(REVEAL_DELAY));
        assert!(
            !hide.revealed(reveal.shown()),
            "a pass over the strip shows nothing"
        );
        reveal.feed(Event::Timer);
        assert!(
            hide.revealed(reveal.shown()) && hide.shown(),
            "after the rest it shows"
        );
        assert_eq!(reveal.feed(Event::PointerOut), Timer::Start(HIDE_DELAY));
        assert!(
            !hide.revealed(reveal.shown()),
            "it stays for the delay after the pointer left"
        );
        reveal.feed(Event::Timer);
        assert!(
            hide.revealed(reveal.shown()) && !hide.shown(),
            "then it hides, still covered"
        );

        // Back on it before the delay runs out, it stays.
        reveal.feed(Event::PointerIn);
        reveal.feed(Event::Timer);
        hide.revealed(reveal.shown());
        reveal.feed(Event::PointerOut);
        assert_eq!(reveal.feed(Event::PointerIn), Timer::Cancel);
        assert!(
            !hide.revealed(reveal.shown()) && hide.shown(),
            "kept while the pointer is on it"
        );
    }

    #[test]
    fn with_no_window_over_it_the_dock_stays_drawn() {
        // Nothing but an answer moves it, so no time without input can hide it.
        let mut hide = Intellihide::default();
        assert!(hide.shown(), "drawn before the first answer");
        assert!(
            !hide.answer(false),
            "the first answer, none, changes nothing"
        );
        assert!(hide.shown());
    }

    #[test]
    fn a_window_moved_over_it_hides_it_and_one_that_leaves_shows_it() {
        let mut hide = Intellihide::default();
        assert!(hide.answer(true), "a window over it: the dock fades out");
        assert!(!hide.shown());
        assert!(hide.answer(false), "the window left: the dock fades in");
        assert!(hide.shown());
    }

    #[test]
    fn the_answer_sent_again_at_unlock_keeps_the_state_and_a_new_one_applies() {
        // Locked, the compositor sends nothing: the state is the one before the lock.
        let mut hide = Intellihide::default();
        hide.answer(true);
        assert!(
            !hide.answer(true),
            "unlocked under the same window: no fade"
        );
        assert!(!hide.shown());
        assert!(
            hide.answer(false),
            "the window left while locked: shown at unlock"
        );
        assert!(hide.shown());
    }

    #[test]
    fn the_keyboard_on_a_hidden_dock_shows_it_until_it_leaves() {
        // AX7: Ctrl+Alt+Tab reaches the dock under a window; where the focus is shows.
        let mut hide = Intellihide::default();
        hide.answer(true);
        assert!(hide.keyboard(true), "the keyboard came: the dock fades in");
        assert!(hide.shown());
        assert!(
            !hide.answer(true),
            "an answer while it holds the keyboard hides nothing"
        );
        assert!(
            hide.keyboard(false),
            "the keyboard left under the window: it fades out"
        );
        assert!(!hide.shown());
    }

    #[test]
    fn a_menu_opened_from_the_keyboard_keeps_a_covered_dock_until_it_closes() {
        let mut hide = Intellihide::default();
        hide.answer(true);
        hide.keyboard(true);
        assert!(!hide.menu(true));
        assert!(
            !hide.keyboard(false),
            "the keyboard went to the menu: the dock stays"
        );
        assert!(hide.shown());
        assert!(
            hide.menu(false),
            "the menu closed elsewhere: the dock fades out"
        );
        assert!(!hide.shown());
    }

    #[test]
    fn a_menu_closed_by_escape_gives_the_keyboard_back_and_the_dock_stays() {
        let mut hide = Intellihide::default();
        hide.answer(true);
        hide.keyboard(true);
        hide.menu(true);
        hide.keyboard(false);
        // Escape ends the grab, which hands the keyboard back to the dock.
        assert!(!hide.keyboard(true));
        assert!(!hide.menu(false));
        assert!(hide.shown());
    }

    #[test]
    fn the_keyboard_on_a_shown_dock_changes_nothing() {
        let mut hide = Intellihide::default();
        assert!(!hide.keyboard(true));
        assert!(
            !hide.answer(true),
            "covered while it holds the keyboard: it stays"
        );
        assert!(hide.shown());
        assert!(hide.keyboard(false), "and hides once the keyboard leaves");
    }

    #[test]
    fn switching_to_auto_hide_starts_as_starting_in_it() {
        // The toolkit dock makes a new machine at both: the same state, then the same answers.
        let (mut started, mut switched) = (Intellihide::default(), Intellihide::default());
        assert_eq!(started, switched);
        assert_eq!(started.answer(true), switched.answer(true));
        assert_eq!(started, switched);
    }

    #[test]
    fn the_rectangle_is_the_island_where_the_compositor_places_the_surface() {
        let island = Rect {
            x: 18,
            y: 14,
            w: 300,
            h: 60,
        };
        // A bottom dock 337 wide and 80 deep on 1280 x 800: centred, halves rounded down.
        assert_eq!(
            rectangle(Anchor::Bottom, (1280, 800), (337, 80), island),
            Rect {
                x: 640 - 168 + 18,
                y: 720 + 14,
                w: 300,
                h: 60,
            }
        );
        let island = Rect {
            x: 6,
            y: 24,
            w: 60,
            h: 300,
        };
        assert_eq!(
            rectangle(Anchor::Left, (1280, 800), (80, 348), island),
            Rect {
                x: 6,
                y: 400 - 174 + 24,
                w: 60,
                h: 300,
            }
        );
        assert_eq!(
            rectangle(Anchor::Right, (1280, 800), (80, 348), island),
            Rect {
                x: 1200 + 6,
                y: 400 - 174 + 24,
                w: 60,
                h: 300,
            }
        );
    }

    #[test]
    fn at_scale_1_5_the_rectangle_is_in_logical_pixels_with_odd_halves_rounded_down() {
        // 2560 x 1600 at 1.5 is 1707 x 1067 logical pixels; the surface's sizes are logical too.
        let island = Rect {
            x: 18,
            y: 14,
            w: 301,
            h: 60,
        };
        assert_eq!(
            rectangle(Anchor::Bottom, (1707, 1067), (337, 81), island),
            Rect {
                x: 853 - 168 + 18,
                y: 1067 - 81 + 14,
                w: 301,
                h: 60,
            }
        );
        // A right-hand dock, as right-to-left text places it (placement.rs), at the same scale.
        let island = Rect {
            x: 14,
            y: 24,
            w: 60,
            h: 301,
        };
        assert_eq!(
            rectangle(Anchor::Right, (1707, 1067), (81, 349), island),
            Rect {
                x: 1707 - 81 + 14,
                y: 533 - 174 + 24,
                w: 60,
                h: 301,
            }
        );
    }

    #[test]
    fn an_odd_surface_on_an_even_output_is_centred_with_its_half_rounded_down() {
        // Smithay's arrange: 1000 / 2 - 337 / 2 = 500 - 168, not (1000 - 337) / 2 = 331.
        let island = Rect {
            x: 0,
            y: 0,
            w: 337,
            h: 80,
        };
        let rect = rectangle(Anchor::Bottom, (1000, 600), (337, 80), island);
        assert_eq!((rect.x, rect.y), (332, 520));
    }

    #[test]
    fn a_surface_larger_than_its_output_is_clamped_as_the_compositor_clamps_it() {
        let island = Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        };
        let rect = rectangle(Anchor::Bottom, (640, 480), (900, 80), island);
        assert_eq!((rect.x, rect.y), (0, 400));
    }

    #[test]
    fn only_a_dock_that_shares_the_bottom_edge_with_the_panel_cannot_be_placed() {
        assert!(placeable(Anchor::Bottom, PanelEdge::Top));
        assert!(placeable(Anchor::Left, PanelEdge::Bottom));
        assert!(placeable(Anchor::Right, PanelEdge::Bottom));
        assert!(!placeable(Anchor::Bottom, PanelEdge::Bottom));
    }
}
