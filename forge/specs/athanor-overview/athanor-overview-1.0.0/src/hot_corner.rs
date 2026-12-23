//! The hot corner's rule (doc_overview.md OV14): a 1×1 surface in the top corner on the start
//! side, the top-left one or the top-right one under right-to-left text, whose input region is
//! empty while the setting is off, while the output's active workspace holds a fullscreen
//! window that is not minimised, and while the overview is shown. The surface is never destroyed
//! for it (OV4).

use crate::model::Strip;

/// The corner the surface is anchored to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    /// Left-to-right text.
    TopLeft,
    /// Right-to-left text.
    TopRight,
}

/// The start side's top corner.
pub fn corner(rtl: bool) -> Corner {
    if rtl {
        Corner::TopRight
    } else {
        Corner::TopLeft
    }
}

/// Whether the corner's input region covers its pixel: the setting `enabled`, the overview
/// hidden, and `fullscreen` false, which is the answer of [`fullscreen`].
pub fn takes_input(enabled: bool, fullscreen: bool, shown: bool) -> bool {
    enabled && !fullscreen && !shown
}

/// Whether the active workspace of the strip's output holds a fullscreen window. A minimised one
/// keeps its fullscreen state and covers nothing, so it does not count.
pub fn fullscreen<W, S>(strip: &Strip<W, S>) -> bool {
    strip
        .workspaces
        .iter()
        .filter(|space| space.active)
        .any(|space| {
            space
                .cards
                .iter()
                .any(|card| card.fullscreen && !card.minimised)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::strips;
    use crate::model::tests::{window, workspace};

    #[test]
    fn the_region_is_empty_when_off_fullscreen_or_shown() {
        assert!(takes_input(true, false, false));
        assert!(!takes_input(false, false, false), "off");
        assert!(!takes_input(true, true, false), "fullscreen");
        assert!(!takes_input(true, false, true), "shown");

        let mut active = workspace(1, &[0]);
        active.active = true;
        let workspaces = [active, workspace(2, &[1])];
        let full = |on: u32| {
            let mut w = window(1, &[on]);
            w.fullscreen = true;
            w
        };
        assert!(fullscreen(&strips(&[full(1)], &workspaces)[0]));
        assert!(
            !fullscreen(&strips(&[full(2)], &workspaces)[0]),
            "on a workspace that is not the active one"
        );
        let mut minimised = full(1);
        minimised.minimised = true;
        assert!(
            !fullscreen(&strips(&[minimised], &workspaces)[0]),
            "minimised"
        );
        assert!(!fullscreen(&strips(&[window(1, &[1])], &workspaces)[0]));
    }

    #[test]
    fn the_start_corner_flips_under_right_to_left() {
        assert_eq!(corner(false), Corner::TopLeft);
        assert_eq!(corner(true), Corner::TopRight);
    }
}
