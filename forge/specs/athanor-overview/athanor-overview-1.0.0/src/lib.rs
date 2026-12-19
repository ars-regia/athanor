//! athanor-overview, the workspace overview of doc_overview.md (OV1 to OV19, as section 9
//! amends them): what runs without a display, so it is tested without one (OV2, OV18). The
//! model of the windows and workspaces of each output, the placement of the strip and of the
//! window cards, the keyboard's navigation, the drops and the menus, the thumbnails' scaling,
//! the accessible names, the workspace indicator's timer, the hot corner's input rule and the
//! shown or hidden state are pure; the bus and the confinement are beside them. The binary
//! draws the surfaces with Sal (OV30), and this library names no toolkit type.

pub mod a11y;
pub mod bus;
pub mod confine;
pub mod drag;
pub mod hot_corner;
pub mod i18n;
pub mod indicator;
pub mod layout;
pub mod menu;
pub mod model;
pub mod navigate;
pub mod place;
pub mod state;
pub mod thumbnail;

use athanor_unit::text;

/// The globals the overview needs under athanor-sulphur, which its line of the compositor's
/// allow-list grants (OV31, OV32): the overlay layer, the windows, their state and their
/// activation, the workspaces and their control, and the capture of windows and workspaces.
pub const GLOBALS: [&str; 8] = [
    "zwlr_layer_shell_v1",
    "ext_foreign_toplevel_list_v1",
    "athanor_toplevel_manager_v1",
    "athanor_toplevel_actions_v1",
    "ext_workspace_manager_v1",
    "athanor_workspace_manager_v1",
    "ext_foreign_toplevel_image_capture_source_manager_v1",
    "ext_image_copy_capture_manager_v1",
];

/// The globals of [`GLOBALS`] that `offered`, the interfaces the compositor announced, lacks.
pub fn missing(offered: &[String]) -> Vec<&'static str> {
    GLOBALS
        .into_iter()
        .filter(|global| !offered.iter().any(|o| o == global))
        .collect()
}

/// A window's title as a card shows it: one line, without control or bidirectional
/// characters, cleaned as BR4 and LA9 clean external text (OV5).
pub fn title(raw: &str) -> String {
    text::line(raw, text::TITLE_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_global_the_compositor_does_not_offer_is_named() {
        let offered = [
            "wl_compositor",
            "zwlr_layer_shell_v1",
            "ext_foreign_toplevel_list_v1",
            "athanor_toplevel_manager_v1",
            "athanor_toplevel_actions_v1",
            "ext_workspace_manager_v1",
            "ext_image_copy_capture_manager_v1",
        ]
        .map(String::from);
        assert_eq!(
            missing(&offered),
            [
                "athanor_workspace_manager_v1",
                "ext_foreign_toplevel_image_capture_source_manager_v1"
            ]
        );
        assert!(missing(&GLOBALS.map(String::from)).is_empty());
    }

    #[test]
    fn titles_lose_control_and_bidi_characters() {
        assert_eq!(title("a\u{202e}b\u{7}c\u{2067}d"), "abcd");
        assert_eq!(title("first\nsecond"), "firstsecond");
        assert_eq!(title(&"x".repeat(1000)).chars().count(), text::TITLE_CHARS);
    }
}
