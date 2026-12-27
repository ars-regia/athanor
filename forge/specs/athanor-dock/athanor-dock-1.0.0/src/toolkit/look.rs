//! The toolkit dock's colours and measures: the toolkit's theme (`athanor_style::sal`,
//! doc_visual_language.md VL10) for the appearance's variant and accent, and the dock's
//! geometry of VL7 (the island, its icons and their highlights).

use athanor_style::appearance::Appearance;
use athanor_style::{dock, sal};

use athanor_sal::{Rgba, Theme};

/// The themes of the dock's surfaces and of its menus.
pub struct Look {
    pub dock: Theme,
    pub menu: Theme,
}

/// The tallest output, in logical pixels, that takes the compact icons: a small screen
/// (doc_visual_language.md VL7).
const SMALL_SCREEN: i32 = 800;

/// The size of the dock's icons on an output `height` logical pixels tall: 48, or 40 on a
/// small screen (VL7). Each icon fills its button, so the island is the icon plus
/// `space.s` on each side: 60, or 52.
pub fn icon_size(height: i32) -> f32 {
    if height <= SMALL_SCREEN {
        sal::size::icon::DOCK_COMPACT
    } else {
        sal::size::icon::DOCK
    }
}

/// The look of `appearance`: its variant's colours, with its accent when it has one.
pub fn look(appearance: &Appearance) -> Look {
    let palette = sal::palette(appearance);
    let mut dock = Theme::default();
    dock.background = Rgba([0, 0, 0, 0]);
    dock.surface = Rgba(palette.chip);
    dock.text = Rgba(palette.ink);
    dock.accent = Rgba(palette.acc_fg);
    dock.on_accent = Rgba(palette.acc_ink);
    dock.border = Rgba(palette.line);
    dock.title_bar = Rgba(palette.bar);
    dock.focus = Rgba(palette.acc_fg);
    // The system font's size: the menus' text follows the user's font (VL6).
    dock.font_size = appearance.font_size;
    dock.margin = 0.0;
    dock.island = Rgba(palette.bar);
    dock.island_radius = sal::radius::DOCK;
    // The geometry of VL7 (VL12 step 8): each icon fills its button, the buttons stand
    // `space.m` apart, and the island holds them at an inset of `space.s`, 48 + 6 + 6 = 60.
    dock.padding = 0.0;
    dock.gap = sal::space::M;
    dock.island_padding = sal::space::S;
    dock.button_min = sal::size::icon::DOCK;
    // The highlights are concentric with the island: its radius less their inset of
    // `space.s`, 22 - 6 = 16 (doc_visual_language.md VL7, VL10).
    dock.radius = sal::radius::DOCK - sal::space::S;

    let mut menu = dock.clone();
    menu.background = Rgba(palette.surf);
    menu.padding = 8.0;
    menu.margin = 4.0;
    menu.gap = 2.0;
    menu.radius = 8.0;
    // The menus keep the GTK dock's buttons: only the island takes the geometry of VL7.
    menu.button_min = dock::BUTTON as f32;
    Look { dock, menu }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_island_is_the_bar_colour_and_the_indicator_the_accent_foreground() {
        let appearance = Appearance::default();
        let palette = sal::palette(&appearance);
        let look = look(&appearance);
        assert_eq!(look.dock.island, Rgba(palette.bar));
        assert_eq!(look.dock.text, Rgba(palette.ink));
        assert_eq!(look.dock.accent, Rgba(palette.acc_fg));
        assert_eq!(
            look.dock.background.0[3], 0,
            "the dock's surface is transparent"
        );
        assert_eq!(look.menu.background, Rgba(palette.surf));
        assert_eq!((look.menu.padding, look.menu.gap), (8.0, 2.0));
        assert_eq!(look.menu.button_min, athanor_style::dock::BUTTON as f32);
    }

    #[test]
    fn the_island_holds_the_icon_plus_6_and_6_and_its_icons_stand_12_apart() {
        let look = look(&Appearance::default());
        assert_eq!(look.dock.button_min + 2.0 * look.dock.island_padding, 60.0);
        assert_eq!((look.dock.padding, look.dock.gap), (0.0, 12.0));
    }

    #[test]
    fn a_small_screen_takes_the_compact_icons() {
        assert_eq!(icon_size(800), 40.0);
        assert_eq!(icon_size(533), 40.0);
        assert_eq!(icon_size(801), 48.0);
        assert_eq!(icon_size(1080), 48.0);
    }

    #[test]
    fn the_highlights_are_concentric_with_the_island() {
        let look = look(&Appearance::default());
        assert_eq!(look.dock.island_radius, sal::radius::DOCK);
        assert_eq!(look.dock.radius + sal::space::S, look.dock.island_radius);
        assert_eq!(
            look.dock.radius, 16.0,
            "VL7: highlights of 16 px at a 6 px inset"
        );
    }

    #[test]
    fn the_text_is_the_system_fonts_size() {
        let large = Appearance {
            font_size: 22.0,
            ..Appearance::default()
        };
        let look = look(&large);
        assert_eq!((look.dock.font_size, look.menu.font_size), (22.0, 22.0));
    }
}
