//! A tile of the control center (doc_visual_language.md VL7 and VL10): a toggle of its own,
//! apart from any group, that shows its icon in a disc, its title and a second line. The disc
//! takes the accent while the tile is on, and is the only part that does; the tile itself keeps
//! the controls' fill. AT-SPI reads it as GTK's ToggleButton: a toggle button named by its title,
//! described by its second line, pressed while on.

use std::num::NonZeroU32;
use std::sync::Arc;

use parley::Layout;

use crate::icon::Image;
use crate::text::{Brush, TextContext, TextStyle};
use crate::theme::Rgba;
use crate::widget::{Kind, Rect, Ui, WidgetId};
use crate::wrap::{self, Wrap};

/// A tile's height, its icon's disc and the glyph in it, and its corner radius: a 2×1 tile of
/// VL7, `size.icon.cc_disc` and `size.icon.cc_glyph` of the tokens.
pub(crate) const HEIGHT: f32 = 64.0;
pub(crate) const DISC: f32 = 36.0;
pub(crate) const GLYPH: f32 = 20.0;
pub(crate) const RADIUS: f32 = 18.0;
/// The second line's size against the theme's font: the `caption` step of VL6.
const CAPTION: f32 = 0.82;
/// The most characters the second line asks room for; a longer one ends in an ellipsis inside
/// the room its tile is given (maintainer decision, 2026-11-13: up to 13 characters, so that
/// "Not connected" shows whole).
const SECOND_CHARS: f32 = 13.0;

/// A tile: see [`Ui::tile`].
pub struct Tile {
    /// What it is: its name for assistive technologies.
    pub title: String,
    /// The state it is in, under the title: its description for assistive technologies.
    pub subtitle: String,
    /// The glyph in the disc; it is drawn in the ink of the disc, whatever its colour.
    pub image: Image,
    /// Whether the tile is on.
    pub active: bool,
    /// The second line, laid out by the last layout; boxed, so that a tile does not make every
    /// widget as large as a layout.
    pub(crate) second: Option<Box<Layout<Brush>>>,
    /// The width the last place gave the tile, which the second line ends in an ellipsis at;
    /// `None` before the first. [`Ui::layout`] records it.
    pub(crate) placed: Option<f32>,
    /// The glyph in the disc's inks, off and on, made by a layout from `image` and the theme's
    /// inks: kept between frames, so that the GPU keeps their textures and a frame tints nothing.
    pub(crate) glyphs: Option<Glyphs>,
}

/// A tile's glyph tinted in the disc's two inks, and what it was tinted from.
pub(crate) struct Glyphs {
    from: Image,
    inks: [Rgba; 2],
    /// Off, then on.
    pub(crate) tinted: [Image; 2],
}

impl Tile {
    /// The glyph as the disc draws it: in the theme's text colour while off, in the colour on
    /// the accent while on. `None` before the first layout.
    pub(crate) fn glyph(&self) -> Option<&Image> {
        self.glyphs
            .as_ref()
            .map(|g| &g.tinted[usize::from(self.active)])
    }

    /// Tints the glyph again when its image or the inks changed since the last time.
    fn tint(&mut self, inks: [Rgba; 2]) {
        let same = self
            .glyphs
            .as_ref()
            .is_some_and(|g| g.inks == inks && Arc::ptr_eq(g.from.pixmap(), self.image.pixmap()));
        if !same {
            self.glyphs = Some(Glyphs {
                from: self.image.clone(),
                inks,
                tinted: inks.map(|ink| self.image.tinted(ink)),
            });
        }
    }
}

impl Ui {
    /// Adds a tile titled `title`, with `subtitle` under it and `image` in its disc, on when
    /// `active`. Activating it turns it on or off and raises [`crate::Event::Toggled`]; set the
    /// second line with [`Ui::set_tile_subtitle`].
    ///
    /// # Panics
    ///
    /// When `parent` names no widget of this `Ui`.
    pub fn tile(
        &mut self,
        parent: WidgetId,
        title: &str,
        subtitle: &str,
        image: Image,
        active: bool,
    ) -> WidgetId {
        let tile = Tile {
            title: title.to_owned(),
            subtitle: subtitle.to_owned(),
            image,
            active,
            second: None,
            placed: None,
            glyphs: None,
        };
        self.add(parent, Kind::Tile(tile))
    }

    /// Shows `text` as the tile's second line. Whether it changed: `false` for the same text
    /// and for a widget that is not a tile. Call [`Ui::layout`] afterwards.
    ///
    /// # Panics
    ///
    /// When `id` names no widget of this `Ui`.
    pub fn set_tile_subtitle(&mut self, id: WidgetId, text: &str) -> bool {
        match &mut self.widgets[id].kind {
            Kind::Tile(tile) if tile.subtitle != text => {
                tile.subtitle = text.to_owned();
                true
            }
            _ => false,
        }
    }
}

/// The tile's size: its padding around the disc and the wider of its title and its second line,
/// and at least its height. The second line, which GTK's tile ellipsizes, asks for its width up
/// to [`SECOND_CHARS`] characters (maintainer decision, 2026-11-13: up to 13 characters, so
/// that "Not connected" shows whole), the same on every pass, and ends in an ellipsis at the width the tile is placed at: a short one,
/// "Not connected", shows whole, and a long one, a network's name, widens the tile no further.
/// The title takes the widget's style at the `heading` weight; the layouts are kept for
/// drawing, the title's in the widget's `text`.
pub(crate) fn measure(
    tile: &mut Tile,
    text: &mut TextContext,
    title: &mut Option<Layout<Brush>>,
    (size, pad, gap, rtl): (f32, f32, f32, bool),
    style: &TextStyle,
    inks: [Rgba; 2],
) -> (f32, f32) {
    tile.tint(inks);
    let heading = TextStyle {
        weight: 700,
        ..style.clone()
    };
    let caption = TextStyle {
        scale: style.scale * CAPTION,
        weight: 400,
        ..style.clone()
    };
    let first = text.layout(&tile.title, size, rtl, &heading);
    let chrome = 2.0 * pad + DISC + gap;
    let full = text.layout(&tile.subtitle, size, rtl, &caption);
    let asked = full
        .width()
        .min(SECOND_CHARS * wrap::char_width(text, size, &caption));
    let second = match tile.placed {
        Some(placed) => {
            let one = Wrap {
                lines: NonZeroU32::new(1),
                ..Wrap::default()
            };
            let width = (placed - chrome).max(0.0);
            wrap::layout(text, &tile.subtitle, (size, rtl), &caption, &one, width)
        }
        None => full,
    };
    let w = chrome + first.width().max(asked);
    let h = (2.0 * pad + first.height() + second.height()).max(HEIGHT);
    *title = Some(first);
    tile.second = Some(Box::new(second));
    (w, h)
}

/// Where the tile draws its disc and the start of its lines: the disc at the start edge inside
/// the padding, the lines after it, mirrored in right-to-left.
pub(crate) fn disc(r: Rect, pad: f32, rtl: bool) -> Rect {
    let x = if rtl {
        r.x + r.w - pad - DISC
    } else {
        r.x + pad
    };
    Rect {
        x,
        y: r.y + (r.h - DISC) / 2.0,
        w: DISC,
        h: DISC,
    }
}

/// The x of a line `width` wide, after the disc in reading order.
pub(crate) fn line_x(r: Rect, pad: f32, gap: f32, rtl: bool, width: f32) -> f32 {
    if rtl {
        r.x + r.w - pad - DISC - gap - width
    } else {
        r.x + pad + DISC + gap
    }
}

/// Where `line` is drawn from, after the disc in reading order. A line broken at the tile's
/// room is aligned to the start edge of that room, which in right-to-left moves its glyphs by
/// the room it leaves: that offset is taken back, so that the line ends at the disc's gap.
pub(crate) fn line_origin(r: Rect, pad: f32, gap: f32, rtl: bool, line: &Layout<Brush>) -> f32 {
    let lead = line
        .lines()
        .next()
        .map_or(0.0, |first| first.metrics().offset);
    line_x(r, pad, gap, rtl, line.width()) - lead
}

#[cfg(test)]
mod tests {
    use crate::theme::Theme;
    use crate::widget::{Event, Kind, Ui};

    fn glyph() -> crate::icon::Image {
        match crate::icon::Image::from_rgba8(1, 1, vec![0, 0, 0, 255]) {
            Ok(image) => image,
            Err(err) => unreachable!("a 1×1 image is valid: {err}"),
        }
    }

    #[test]
    fn a_tile_turns_on_and_off_by_itself_and_keeps_its_height() {
        let mut ui = Ui::new("t", Theme::default(), false);
        let row = ui.add(Ui::ROOT, Kind::Row);
        let wifi = ui.tile(row, "Wi-Fi", "On", glyph(), true);
        let dark = ui.tile(row, "Dark mode", "Off", glyph(), false);
        assert!(ui.widget(wifi).is_focusable());
        assert_eq!(ui.activate(dark), Some(Event::Toggled(dark)));
        assert!(
            ui.is_active(dark) && ui.is_active(wifi),
            "no group: both on"
        );
        assert_eq!(ui.activate(wifi), Some(Event::Toggled(wifi)));
        assert!(!ui.is_active(wifi));
        assert_eq!(ui.set_active(wifi, false), None, "already off");
        assert_eq!(ui.set_active(wifi, true), Some(Event::Toggled(wifi)));
        assert!(ui.set_tile_subtitle(wifi, "Connecting"));
        assert!(!ui.set_tile_subtitle(wifi, "Connecting"));
        ui.layout();
        assert!(ui.widget(wifi).rect.h >= super::HEIGHT);
    }

    #[test]
    fn a_tile_tints_its_glyph_once_until_the_image_or_the_theme_changes() {
        let mut ui = Ui::new("t", Theme::default(), false);
        let wifi = ui.tile(Ui::ROOT, "Wi-Fi", "On", glyph(), true);
        let tinted = |ui: &Ui| match &ui.widget(wifi).kind {
            Kind::Tile(tile) => tile.glyph().map(|g| std::sync::Arc::clone(g.pixmap())),
            _ => None,
        };
        assert!(tinted(&ui).is_none(), "before a layout");
        ui.layout();
        let first = tinted(&ui).expect("a layout tints it");
        let ink = ui.theme.on_accent.0;
        let pixel = first.data()[0];
        assert_eq!(
            [pixel.r, pixel.g, pixel.b],
            [ink[0], ink[1], ink[2]],
            "on: on the accent"
        );
        ui.layout();
        let again = tinted(&ui).expect("still tinted");
        assert!(
            std::sync::Arc::ptr_eq(&first, &again),
            "the same theme and image: kept"
        );
        ui.theme.on_accent = crate::Rgba([1, 2, 3, 255]);
        ui.layout();
        let other = tinted(&ui).expect("tinted again");
        assert!(
            !std::sync::Arc::ptr_eq(&first, &other),
            "a new theme: tinted again"
        );
        if let Kind::Tile(tile) = &mut ui.widgets[wifi].kind {
            tile.image = glyph();
        }
        ui.layout();
        let image = tinted(&ui).expect("tinted again");
        assert!(
            !std::sync::Arc::ptr_eq(&other, &image),
            "a new image: tinted again"
        );
    }

    /// GTK's tile ellipsizes its second line at the end: a network's long name ends in an
    /// ellipsis inside the tile, and past its thirteen characters a longer one leaves the row as
    /// wide as it was.
    #[test]
    fn a_long_second_line_ends_in_an_ellipsis_and_widens_the_row_no_further() {
        let long = "A network whose name runs on for sixty characters or nearly";
        let lay = |subtitle: &str| {
            let mut ui = Ui::new("t", Theme::default(), false);
            let row = ui.add(Ui::ROOT, Kind::Row);
            let wifi = ui.tile(row, "Wi-Fi", subtitle, glyph(), true);
            ui.tile(row, "Bluetooth", "Off", glyph(), false);
            ui.layout();
            (ui, wifi)
        };
        let (longer, _) = lay(&format!("{long}, and longer still"));
        let (ui, wifi) = lay(long);
        assert_eq!(
            ui.size(),
            longer.size(),
            "past the cap, a longer name widens nothing"
        );
        let r = ui.widget(wifi).rect;
        let room = r.w - 2.0 * ui.theme.padding - super::DISC - ui.theme.gap;
        let Kind::Tile(tile) = &ui.widget(wifi).kind else {
            unreachable!("a tile");
        };
        assert_eq!(tile.placed, Some(r.w), "the layout recorded its place");
        let second = tile.second.as_deref().expect("laid out");
        assert_eq!(second.len(), 1, "one line");
        assert!(second.width() <= room + 0.5, "{} in {room}", second.width());
        assert!(
            second.width() > 0.0,
            "the start of the name and the ellipsis"
        );
    }

    /// The second line asks for its width up to thirteen characters (maintainer decision,
    /// 2026-11-13): "Not connected" shows whole beside a short title, and a network's long name
    /// widens the tile to the padding, the disc and thirteen characters only, and ends in an
    /// ellipsis there; another layout keeps the width.
    #[test]
    fn the_second_line_asks_for_up_to_thirteen_characters() {
        let lay = |subtitle: &str, min_width: f32| {
            let mut ui = Ui::new("t", Theme::default(), false);
            ui.min_width = min_width;
            let wifi = ui.tile(Ui::ROOT, "Wi-Fi", subtitle, glyph(), true);
            ui.layout();
            (ui, wifi)
        };
        let second = |ui: &Ui, id| match &ui.widget(id).kind {
            Kind::Tile(tile) => tile.second.as_deref().map(|l| (l.len(), l.width())),
            _ => None,
        };
        // In a wide window the line is never cut: its whole width.
        let whole = |subtitle: &str| {
            let (ui, id) = lay(subtitle, 2000.0);
            second(&ui, id).expect("laid out").1
        };
        let (ui, wifi) = lay("Not connected", 0.0);
        let shown = second(&ui, wifi).expect("laid out");
        let full = whole("Not connected");
        assert_eq!(shown.0, 1);
        assert!((shown.1 - full).abs() < 0.5, "whole: {shown:?} of {full}");

        // 59 characters and no space to break at, as a network's name can be.
        let long = "Home_Network_of_the_Flat_on_the_Third_Floor_5GHz_Extended_1";
        assert_eq!(long.chars().count(), 59);
        let (mut capped, id) = lay(long, 0.0);
        let r = capped.widget(id).rect;
        let caption = crate::text::TextStyle {
            scale: capped.widget(id).style.scale * super::CAPTION,
            weight: 400,
            ..capped.widget(id).style.clone()
        };
        let size = capped.theme.font_size;
        let cap = super::SECOND_CHARS * crate::wrap::char_width(&mut capped.text, size, &caption);
        let chrome = 2.0 * capped.theme.padding + super::DISC + capped.theme.gap;
        assert!(
            (r.w - (chrome + cap)).abs() < 0.5,
            "{} = {chrome} + {cap}",
            r.w
        );
        let cut = second(&capped, id).expect("laid out");
        assert_eq!(cut.0, 1, "one line");
        assert!(cut.1 <= cap + 0.5, "inside the cap: {cut:?}");
        assert!(cut.1 < whole(long) / 2.0, "ends in an ellipsis: {cut:?}");
        let before = capped.size();
        capped.layout();
        assert_eq!(capped.size(), before, "the next pass keeps the width");
    }

    /// The second line stays the tile's description over a tooltip, as the GTK panel sets it;
    /// without one, the tooltip describes it.
    #[test]
    fn the_second_line_describes_the_tile_over_a_tooltip() {
        let mut ui = Ui::new("t", Theme::default(), false);
        let wifi = ui.tile(Ui::ROOT, "Wi-Fi", "Home", glyph(), true);
        ui.set_tooltip(wifi, Some("Wi-Fi"));
        ui.layout();
        let described = |ui: &Ui| {
            crate::a11y::node(ui, wifi, 1.0)
                .description()
                .map(str::to_owned)
        };
        assert_eq!(described(&ui).as_deref(), Some("Home"));
        assert!(ui.set_tile_subtitle(wifi, ""));
        assert_eq!(described(&ui).as_deref(), Some("Wi-Fi"));
    }

    /// The title and the second line are labels inside the tile, as the GtkLabels inside the GTK
    /// panel's tiles; a tile without a second line holds its title alone.
    #[test]
    fn the_title_and_the_second_line_are_labels_inside_the_tile() {
        use crate::a11y::{node_id, text_run_id, tree_update};
        let mut ui = Ui::new("t", Theme::default(), false);
        let wifi = ui.tile(Ui::ROOT, "Wi-Fi", "On", glyph(), true);
        ui.layout();
        let labels = |ui: &Ui| {
            let update = tree_update(ui, 1.0);
            let find = |id| {
                update
                    .nodes
                    .iter()
                    .find(|(n, _)| *n == id)
                    .map(|(_, node)| node)
            };
            let tile = find(node_id(ui, wifi))
                .map(|n| n.children().to_vec())
                .unwrap_or_default();
            tile.into_iter()
                .filter_map(|id| find(id).map(|n| (n.role(), n.value().map(str::to_owned))))
                .collect::<Vec<_>>()
        };
        let label = |text: &str| (accesskit::Role::Label, Some(text.to_owned()));
        assert_eq!(labels(&ui), [label("Wi-Fi"), label("On")]);
        assert_eq!(
            text_run_id(&ui, wifi, 1).0 >> 40,
            2,
            "the second line's own node"
        );
        assert!(ui.set_tile_subtitle(wifi, ""));
        assert_eq!(labels(&ui), [label("Wi-Fi")]);
    }

    /// In right-to-left both lines end at the disc's gap, the second as well when it is broken
    /// at the room of a tile wider than its text.
    #[test]
    fn in_right_to_left_both_lines_end_beside_the_disc() {
        let mut ui = Ui::new("t", Theme::default(), true);
        ui.min_width = 400.0;
        let wifi = ui.tile(Ui::ROOT, "Wi-Fi", "On", glyph(), true);
        ui.layout();
        let widget = ui.widget(wifi);
        let (r, t) = (widget.rect, &ui.theme);
        let Kind::Tile(tile) = &widget.kind else {
            unreachable!("a tile")
        };
        assert!(
            tile.placed.is_some(),
            "the second line is broken at the tile's room"
        );
        let end = r.x + r.w - t.padding - super::DISC - t.gap;
        for line in [widget.text.as_ref(), tile.second.as_deref()] {
            let line = line.expect("laid out");
            let x = super::line_origin(r, t.padding, t.gap, true, line);
            let lead = line
                .lines()
                .next()
                .map_or(0.0, |first| first.metrics().offset);
            let right = x + lead + line.width();
            assert!(
                (right - end).abs() < 0.5,
                "ends at {right}, the disc's gap at {end}"
            );
        }
    }

    #[test]
    fn the_disc_and_the_lines_follow_the_reading_order() {
        let r = crate::widget::Rect {
            x: 10.0,
            y: 0.0,
            w: 200.0,
            h: 64.0,
        };
        let ltr = super::disc(r, 12.0, false);
        let rtl = super::disc(r, 12.0, true);
        assert_eq!((ltr.x, ltr.y), (22.0, 14.0));
        assert_eq!(rtl.x + rtl.w, 198.0);
        assert_eq!(super::line_x(r, 12.0, 6.0, false, 50.0), 64.0);
        assert_eq!(super::line_x(r, 12.0, 6.0, true, 50.0), 106.0);
    }
}
