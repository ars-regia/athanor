//! athanor-switcher, the window switcher on Alt+Tab of doc_overview.md section 8: what runs
//! without a display, so it is tested without one. The surface is in `surface.rs`, beside the
//! binary.

pub mod bus;
pub mod confine;
pub mod i18n;
pub mod logic;

/// The globals the switcher needs under athanor-sulphur, which its line of the compositor's
/// allow-list grants (OV26): the overlay layer, the windows, their state and their activation.
pub const GLOBALS: [&str; 4] = [
    "zwlr_layer_shell_v1",
    "ext_foreign_toplevel_list_v1",
    "athanor_toplevel_manager_v1",
    "athanor_toplevel_actions_v1",
];

/// The globals of [`GLOBALS`] that `offered`, the interfaces the compositor announced, lacks.
pub fn missing(offered: &[String]) -> Vec<&'static str> {
    GLOBALS
        .into_iter()
        .filter(|global| !offered.iter().any(|o| o == global))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_global_the_compositor_does_not_offer_is_named() {
        let offered = [
            "wl_compositor",
            "zwlr_layer_shell_v1",
            "athanor_toplevel_manager_v1",
        ]
        .map(String::from);
        assert_eq!(
            missing(&offered),
            [
                "ext_foreign_toplevel_list_v1",
                "athanor_toplevel_actions_v1"
            ]
        );
        assert!(missing(&GLOBALS.map(String::from)).is_empty());
    }
}
