//! Settings' colours and measures: the toolkit's theme (`athanor_style::sal`,
//! doc_visual_language.md VL10) for the appearance's variant and accent, as the layout
//! chooser's.

use athanor_sal::{Rgba, TextStyle, Theme, TitleBarStyle, Ui, WidgetId};
use athanor_style::appearance::Appearance;
use athanor_style::sal;

/// Calmo's font, and its `size.body` and `size.small`, which set the small text's proportion:
/// the body's size is the appearance's, as the dock's, so that it follows "Large text".
const FONT_FAMILY: &str = "Inter";
const BODY: f32 = 13.0;
const SMALL: f32 = 11.5;

/// The height of a page's scrolling view at the default text size, and the most it grows to.
const VIEW_HEIGHT: f32 = 440.0;
const VIEW_HEIGHT_MOST: f32 = 560.0;
/// More than the list of pages takes with every page and "Large text" at its largest.
const LIST_HEIGHT_MOST: f32 = 620.0;

/// What a screen's height holds beside the view: the bar and the dock, which keep 56 and 72 px
/// free of windows in the default preset, and the window's title bar, page title and margins at
/// the largest text. The bar is a 32 px button, 2 px above and below it, and its island's margins
/// of 6 and 14; the dock a 40 px icon, 6 px above and below it, and the same margins.
/// shortcut: the default preset's sizes, as Settings cannot read what the surfaces keep free;
/// read it when the compositor tells its clients.
const BESIDE_VIEW: f32 = 56.0 + 72.0 + 132.0;

/// The height that a screen `height` logical pixels high leaves a view: never under the default
/// text's, as the window's own least height holds that view.
pub fn room(height: i32) -> f32 {
    (height as f32 - BESIDE_VIEW).max(VIEW_HEIGHT)
}

#[derive(Clone)]
pub struct Look {
    pub theme: Theme,
    /// The text size over the default's, never under 1: what a length that holds text grows by.
    pub grow: f32,
    /// The height that the lowest screen leaves a view ([`room`]); no bound until a screen is
    /// known.
    pub room: f32,
    /// The width of the narrowest screen; no bound until a screen is known.
    pub wide: f32,
    /// The secondary lines' ink: Calmo's `ink2`.
    secondary: Rgba,
}

pub fn look(appearance: &Appearance) -> Look {
    let palette = sal::palette(appearance);
    let mut theme = Theme::default();
    theme.background = Rgba(palette.surf);
    theme.surface = Rgba(palette.surf2);
    // The sheet of the search field and the list of pages, dark in the dark variants under their
    // light text, as the launcher's: Sal's default is white.
    theme.view = Rgba(palette.surf2);
    theme.text = Rgba(palette.ink);
    theme.accent = Rgba(palette.acc);
    theme.on_accent = Rgba(palette.acc_ink);
    theme.border = Rgba(palette.line);
    theme.title_bar = Rgba(palette.bar);
    theme.focus = Rgba(palette.acc_fg);
    theme.font_family = Some(FONT_FAMILY.into());
    theme.font_size = appearance.font_size;
    theme.title_bar_style = TitleBarStyle::Bare;
    theme.margin = 18.0;
    theme.section_gap = 18.0;
    theme.gap = 8.0;
    Look {
        theme,
        grow: (appearance.font_size / Appearance::default().font_size).max(1.0),
        room: f32::INFINITY,
        wide: f32::INFINITY,
        secondary: Rgba(palette.ink2),
    }
}

impl Look {
    /// The height of a page's scrolling view.
    pub fn view_height(&self) -> f32 {
        (VIEW_HEIGHT * self.grow).min(self.text_height())
    }

    /// The most the view of a page of text alone takes: such a page is as high as its text, and
    /// has no control to scroll it by.
    pub fn text_height(&self) -> f32 {
        self.room.min(VIEW_HEIGHT_MOST)
    }

    /// The most the list of pages takes before it scrolls, when it may not fit: on a low screen
    /// with a larger text. The search above it is 2 px higher than what is above a page's view.
    pub fn list_height(&self) -> Option<f32> {
        (self.grow > 1.0 && self.room < LIST_HEIGHT_MOST).then_some(self.room - 2.0)
    }

    /// A page's title: Calmo's `title-3`.
    pub fn title(&self, ui: &mut Ui, label: WidgetId) {
        let style = TextStyle {
            scale: sal::size::TITLE_3.scale,
            weight: sal::size::TITLE_3.weight,
            ..TextStyle::default()
        };
        ui.set_text_style(label, style);
    }

    /// A group's heading, semi-bold in `ink2`, `SMALL` to `BODY` of the body's size.
    pub fn heading(&self, ui: &mut Ui, label: WidgetId) {
        self.small(ui, label, 600);
    }

    /// A secondary line in `ink2`, at the heading's size.
    pub fn note(&self, ui: &mut Ui, label: WidgetId) {
        self.small(ui, label, 400);
    }

    /// The secondary line's text style (`caption`).
    pub fn caption(&self) -> TextStyle {
        TextStyle {
            scale: SMALL / BODY,
            weight: 400,
            ..TextStyle::default()
        }
    }

    /// The secondary line's ink (`ink2`).
    pub fn secondary(&self) -> Rgba {
        self.secondary
    }

    fn small(&self, ui: &mut Ui, label: WidgetId, weight: u16) {
        let style = TextStyle {
            scale: SMALL / BODY,
            weight,
            ..TextStyle::default()
        };
        ui.set_text_style(label, style);
        ui.set_ink(label, Some(self.secondary));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_is_the_appearances_size() {
        for font_size in [Appearance::default().font_size, 22.0] {
            let theme = look(&Appearance {
                font_size,
                ..Appearance::default()
            })
            .theme;
            assert_eq!(theme.font_size, font_size);
        }
    }
}
