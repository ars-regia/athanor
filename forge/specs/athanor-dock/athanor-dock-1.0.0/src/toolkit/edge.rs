//! Where the dock's surface sits for a placement: the layer surface's anchors and zone, the
//! island's margin from Calmo's dock rules, and the sides its menus and indicators take.

use athanor_dock::autohide::STRIP_PX;
use athanor_dock::placement::{Anchor, Placement};
use athanor_sal::driver::{Anchor as Edges, KeyboardInteractivity, Layer, LayerOptions, Side};
use athanor_sal::Rect;
use athanor_style::dock;

/// The input region of a dock hidden by intellihide, `size` logical pixels: the strip of
/// `autohide::STRIP_PX` along its edge, where the pointer reveals it (`toolkit::dock`).
pub fn strip(anchor: Anchor, size: (f32, f32)) -> Rect {
    let (w, h) = size;
    let px = STRIP_PX as f32;
    let (x, y, w, h) = match anchor {
        Anchor::Bottom => (0.0, (h - px).max(0.0), w, px.min(h)),
        Anchor::Left => (0.0, 0.0, px.min(w), h),
        Anchor::Right => ((w - px).max(0.0), 0.0, px.min(w), h),
    };
    Rect { x, y, w, h }
}

/// The layer shell namespace the compositor and the rig know the dock by.
pub const NAMESPACE: &str = "athanor-dock";

/// The layer surface of `placement`, `depth` logical pixels deep across its edge, which
/// reserves its depth unless it `hides` by intellihide, and takes no input while it is not
/// `shown`, until the fade gives it its [`strip`]: `set_layer` commits, so a hidden dock rebuilt
/// never takes the pointer for a frame.
/// An output without a dock keeps an empty surface that takes no input, so the
/// surface is never unmapped and mapped again (`ui/surface.rs`).
pub fn layer(placement: Option<Placement>, depth: i32, hides: bool, shown: bool) -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Top);
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Edges::BOTTOM;
    options.keyboard = KeyboardInteractivity::OnDemand;
    options.input_region = Some(Vec::new());
    let Some(placement) = placement else {
        return options;
    };
    options.anchor = match placement.anchor {
        Anchor::Bottom => Edges::BOTTOM,
        Anchor::Left => Edges::LEFT,
        Anchor::Right => Edges::RIGHT,
    };
    options.input_region = if shown { None } else { Some(Vec::new()) };
    // Intellihide reserves nothing (doc_bar.md BR7), and -1 places the surface on the whole
    // output, where the dock can tell the compositor its rectangle (`intellihide::rectangle`).
    options.exclusive_zone = if hides { -1 } else { depth };
    options
}

/// The island's margin on `anchor`: top, right, bottom, left, as Calmo's dock rules.
pub fn margin(anchor: Anchor) -> [f32; 4] {
    let edge = dock::MARGIN_EDGE as f32;
    let inner = dock::MARGIN_INNER as f32;
    match anchor {
        Anchor::Bottom => {
            let along = dock::MARGIN_ALONG_BOTTOM as f32;
            [inner, along, edge, along]
        }
        Anchor::Left => {
            let along = dock::MARGIN_ALONG_SIDE as f32;
            [along, inner, along, edge]
        }
        Anchor::Right => {
            let along = dock::MARGIN_ALONG_SIDE as f32;
            [along, edge, along, inner]
        }
    }
}

/// The side an entry's menu opens on: towards the inside of the screen.
pub fn menu_side(anchor: Anchor) -> Side {
    match anchor {
        Anchor::Bottom => Side::Top,
        Anchor::Left => Side::Right,
        Anchor::Right => Side::Left,
    }
}

/// The side of a button its running indicator lines: the dock's edge.
pub fn indicator_side(anchor: Anchor) -> Side {
    match anchor {
        Anchor::Bottom => Side::Bottom,
        Anchor::Left => Side::Left,
        Anchor::Right => Side::Right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(anchor: Anchor, auto_hide: bool) -> Option<Placement> {
        Some(Placement { anchor, auto_hide })
    }

    #[test]
    fn a_dock_that_stays_shown_sits_on_its_edge_and_reserves_its_depth() {
        let options = layer(placed(Anchor::Bottom, false), 60, false, true);
        assert_eq!(options.anchor, Edges::BOTTOM);
        assert_eq!(options.exclusive_zone, 60);
        assert_eq!(options.namespace, NAMESPACE);
        assert_eq!(options.layer, Layer::Top);
        assert_eq!(options.keyboard, KeyboardInteractivity::OnDemand);
        assert_eq!(options.input_region, None);
    }

    #[test]
    fn an_intellihiding_dock_sits_on_its_edge_over_the_whole_output_and_reserves_nothing() {
        let options = layer(placed(Anchor::Left, true), 76, true, true);
        assert_eq!(options.anchor, Edges::LEFT);
        assert_eq!(options.exclusive_zone, -1);
        assert_eq!(options.input_region, None);
        let options = layer(placed(Anchor::Bottom, true), 60, true, true);
        assert_eq!(options.anchor, Edges::BOTTOM);
    }

    #[test]
    fn a_hidden_dock_takes_no_input_from_the_commit_that_places_it() {
        let options = layer(placed(Anchor::Bottom, true), 60, true, false);
        assert_eq!(options.input_region, Some(Vec::new()));
        assert_eq!(options.exclusive_zone, -1);
    }

    #[test]
    fn a_hidden_dock_keeps_a_strip_on_its_edge() {
        let px = STRIP_PX as f32;
        let at = |x, y, w, h| Rect { x, y, w, h };
        assert_eq!(
            strip(Anchor::Bottom, (500.0, 80.0)),
            at(0.0, 80.0 - px, 500.0, px)
        );
        assert_eq!(strip(Anchor::Left, (80.0, 500.0)), at(0.0, 0.0, px, 500.0));
        assert_eq!(
            strip(Anchor::Right, (80.0, 500.0)),
            at(80.0 - px, 0.0, px, 500.0)
        );
        assert_eq!(
            strip(Anchor::Bottom, (1.0, 1.0)),
            at(0.0, 0.0, 1.0, 1.0),
            "within the surface"
        );
    }

    #[test]
    fn auto_hide_that_cannot_hide_keeps_the_dock_visible() {
        // Under a compositor without athanor_dock_overlap_v1 the dock keeps its zone (BR7).
        let options = layer(placed(Anchor::Bottom, true), 60, false, true);
        assert_eq!(options.anchor, Edges::BOTTOM);
        assert_eq!(options.exclusive_zone, 60);
    }

    #[test]
    fn an_output_without_a_dock_keeps_a_surface_that_takes_no_input() {
        let options = layer(None, 0, false, true);
        assert_eq!(options.exclusive_zone, 0);
        assert_eq!(options.input_region, Some(Vec::new()));
    }

    #[test]
    fn the_island_keeps_its_shadow_room_and_its_distance_from_the_edge() {
        // Calmo's dock rules: 6px from the edge, 14px inside, 18px along a bottom dock and
        // 24px along a vertical one.
        assert_eq!(margin(Anchor::Bottom), [14.0, 18.0, 6.0, 18.0]);
        assert_eq!(margin(Anchor::Left), [24.0, 14.0, 24.0, 6.0]);
        assert_eq!(margin(Anchor::Right), [24.0, 6.0, 24.0, 14.0]);
    }

    #[test]
    fn menus_open_inwards_and_indicators_line_the_edge() {
        assert_eq!(menu_side(Anchor::Bottom), Side::Top);
        assert_eq!(menu_side(Anchor::Left), Side::Right);
        assert_eq!(menu_side(Anchor::Right), Side::Left);
        assert_eq!(indicator_side(Anchor::Bottom), Side::Bottom);
        assert_eq!(indicator_side(Anchor::Left), Side::Left);
        assert_eq!(indicator_side(Anchor::Right), Side::Right);
    }
}
