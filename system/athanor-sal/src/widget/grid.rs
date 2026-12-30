//! A grid of tiles, as GTK's `FlowBox` in a scrolled window (doc_launcher.md, LA7 needs 1, 2
//! and 4): a [`Kind::List`] whose rows are tiles, laid out in rows that wrap with the width the
//! grid is placed at, in reading order and mirrored right to left. It is one stop of the Tab
//! order as a list is; the arrows move in two dimensions, and Page Up, Page Down, Home and End
//! as in a list. Assistive technologies read it as a list box of options, each with its
//! position and the size of the set: the grid reflows, so it has no fixed columns to name.

use std::num::NonZeroU32;

use super::{Key, Kind, Ui, WidgetId};
use crate::icon::Image;
use crate::theme::Rgba;
use crate::wrap::Wrap;

/// A grid's layout state: the width it was last placed at, which the number of its columns,
/// and so its height, depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Grid {
    pub(crate) placed: Option<f32>,
    /// Whether a selected tile draws a ring round its picture: see [`Ui::grid_mark`].
    pub(crate) mark: bool,
}

/// The most characters a tile's label asks room for, and the lines it shows before an
/// ellipsis, as GNOME's application grid.
const TILE_CHARS: u32 = 12;
const TILE_LINES: u32 = 2;

/// Where a key moves the selection of a grid, by index among its tiles.
#[derive(Debug, PartialEq)]
pub(super) enum Step {
    To(usize),
    /// Up on the first row or Down on the last: the focus leaves the grid, as from a list.
    Leave,
    /// Not a key that moves the selection.
    Other,
}

/// How many cells `cell` wide fit across `width`, at least one. A grid placed again, as a scroll
/// does, measures its cells at the width its last place stretched them to, `n` of them filling
/// `width` exactly, where rounding can leave the quotient a hair under `n`: a thousandth of a
/// cell of slack keeps the `n` columns.
fn columns(width: Option<f32>, cell: f32, gap: f32) -> usize {
    let Some(width) = width else { return 1 };
    let fit = ((width + gap) / (cell + gap) + 1e-3).floor();
    if fit.is_finite() && fit >= 1.0 {
        fit as usize
    } else {
        1
    }
}

/// The size a grid asks for, from its tiles' `sizes`: one cell wide, as tall as its rows at the
/// width it was placed at. Every cell is as large as the largest tile.
pub(super) fn measure(sizes: &[(f32, f32)], placed: Option<f32>, gap: f32) -> (f32, f32) {
    if sizes.is_empty() {
        return (0.0, 0.0);
    }
    let cell_w = sizes.iter().map(|s| s.0).fold(0.0, f32::max);
    let cell_h = sizes.iter().map(|s| s.1).fold(0.0, f32::max);
    let rows = sizes.len().div_ceil(columns(placed, cell_w, gap));
    (
        cell_w,
        rows as f32 * cell_h + rows.saturating_sub(1) as f32 * gap,
    )
}

impl Ui {
    /// Adds a grid of tiles named `name` for assistive technologies, with no tile selected. Its
    /// tiles are added with [`Ui::grid_tile`]; everything else is as in a list ([`Ui::list`]):
    /// [`Ui::selected`], [`Ui::select_row`], [`Ui::set_active_descendant`] and
    /// [`Ui::remove_children`] take the grid as they take a list.
    ///
    /// # Panics
    ///
    /// When `parent` names no widget of this `Ui`.
    pub fn grid(&mut self, parent: WidgetId, name: &str) -> WidgetId {
        let kind = Kind::List {
            name: name.to_owned(),
            selected: None,
            grid: Some(Grid::default()),
        };
        self.add(parent, kind)
    }

    /// Adds a tile at the end of grid `grid`: `image`, when there is one, in a square of `size`
    /// logical pixels, above `label` on at most two lines that end in an ellipsis. It is
    /// activated as a list's row is, and named by `label`; the image only decorates.
    ///
    /// # Panics
    ///
    /// When `grid` names no widget of this `Ui`.
    pub fn grid_tile(
        &mut self,
        grid: WidgetId,
        label: &str,
        image: Option<Image>,
        size: f32,
    ) -> WidgetId {
        let tile = self.add(grid, Kind::ListRow(label.to_owned()));
        if let Some(image) = image {
            self.image(tile, image, size, "");
        }
        let text = self.add(tile, Kind::Label(label.to_owned()));
        let wrap = Wrap {
            max_width_chars: NonZeroU32::new(TILE_CHARS),
            lines: NonZeroU32::new(TILE_LINES),
            ..Wrap::default()
        };
        self.set_wrap(text, Some(wrap));
        tile
    }

    /// Makes grid `grid` draw a ring of the text colour round the picture or swatch of its
    /// selected tile, besides the accent fill, which an accent swatch would hide. A grid of
    /// swatches ([`Ui::grid_swatch`]) does so already. A widget that is not a grid is left as
    /// it is.
    pub fn grid_mark(&mut self, grid: WidgetId) {
        if let Some(Kind::List { grid: Some(g), .. }) =
            self.widgets.get_mut(grid).map(|w| &mut w.kind)
        {
            g.mark = true;
        }
    }

    /// Adds a tile at the end of grid `grid`: a disc of `colour` in a square of `size` logical
    /// pixels, with no visible label. It is named by `name` for assistive technologies, and
    /// activated as a list's row is. The grid draws a ring round its selected tile
    /// ([`Ui::grid_mark`]).
    ///
    /// # Panics
    ///
    /// When `grid` names no widget of this `Ui`.
    pub fn grid_swatch(&mut self, grid: WidgetId, name: &str, colour: Rgba, size: f32) -> WidgetId {
        self.grid_mark(grid);
        let tile = self.add(grid, Kind::ListRow(name.to_owned()));
        self.add(tile, Kind::Swatch { colour, size });
        tile
    }

    /// Adds a tile at the end of grid `grid`: `image` fitted in a square of `size` logical
    /// pixels, with no visible label, named by `name` for assistive technologies: a thumbnail.
    ///
    /// # Panics
    ///
    /// When `grid` names no widget of this `Ui`.
    pub fn grid_picture(
        &mut self,
        grid: WidgetId,
        name: &str,
        image: Image,
        size: f32,
    ) -> WidgetId {
        let tile = self.add(grid, Kind::ListRow(name.to_owned()));
        self.image(tile, image, size, "");
        tile
    }

    /// Whether tile `id` is a tile of a grid that marks its selection.
    pub(crate) fn marks_selection(&self, id: WidgetId) -> bool {
        let list = self.widgets.get(id).and_then(|w| w.parent);
        matches!(
            list.and_then(|l| self.widgets.get(l)).map(|w| &w.kind),
            Some(Kind::List {
                grid: Some(Grid { mark: true, .. }),
                ..
            })
        )
    }

    /// The tile `key` moves the selection of grid `grid` to, from its selected tile, or from
    /// the first when none is: for an application that keeps the keyboard in a field while the
    /// arrows move the grid, as [`Ui::select_row`] moves a list. `None` at an edge, and for a
    /// key that moves nothing. Call it after [`Ui::layout`], which places the tiles in rows.
    ///
    /// # Panics
    ///
    /// When `grid` names no widget of this `Ui`.
    pub fn grid_target(&self, grid: WidgetId, key: &Key) -> Option<WidgetId> {
        if !self.is_grid(grid) {
            return None;
        }
        let tiles = self.tiles(grid);
        let first = *tiles.first()?;
        let Some(at) = self
            .selected(grid)
            .and_then(|s| tiles.iter().position(|&t| t == s))
        else {
            // Nothing selected yet: a key that moves selects the first tile, even in a grid of
            // one row, where Down from it would leave.
            return (!matches!(self.grid_step(grid, &tiles, 0, key), Step::Other)).then_some(first);
        };
        match self.grid_step(grid, &tiles, at, key) {
            Step::To(to) if to != at => tiles.get(to).copied(),
            _ => None,
        }
    }

    pub(super) fn is_grid(&self, id: WidgetId) -> bool {
        self.widgets
            .get(id)
            .is_some_and(|w| matches!(w.kind, Kind::List { grid: Some(_), .. }))
    }

    /// Whether `id` is a tile of a grid.
    pub(super) fn in_grid(&self, id: WidgetId) -> bool {
        self.widgets.get(id).is_some_and(|w| {
            matches!(w.kind, Kind::ListRow(_)) && w.parent.is_some_and(|p| self.is_grid(p))
        })
    }

    /// The tiles of grid `grid` the keyboard reaches, in reading order.
    fn tiles(&self, grid: WidgetId) -> Vec<WidgetId> {
        let mut tiles = self.visible_children(grid);
        tiles.retain(|&t| self.widgets.get(t).is_some_and(|w| w.is_focusable()));
        tiles
    }

    /// Tile `id`'s position among the tiles of its grid, from 0, and their number: what
    /// assistive technologies read as its place in the set.
    pub(crate) fn grid_position(&self, id: WidgetId) -> Option<(usize, usize)> {
        if !self.in_grid(id) {
            return None;
        }
        let tiles = self.visible_children(self.widgets.get(id)?.parent?);
        Some((tiles.iter().position(|&t| t == id)?, tiles.len()))
    }

    /// Where `key` moves the selection from `tiles[at]`, `tiles` being the reachable tiles of
    /// grid `grid` as placed: Left and Right along the reading order, mirrored right to left;
    /// Up and Down a row, to the last tile when the row below is shorter; Page Up and Page Down
    /// as many rows as the viewport holds; Home and End to the ends.
    pub(super) fn grid_step(
        &self,
        grid: WidgetId,
        tiles: &[WidgetId],
        at: usize,
        key: &Key,
    ) -> Step {
        let Some(&first) = tiles.first() else {
            return Step::Other;
        };
        let Some(top) = self.widgets.get(first).map(|w| w.rect.y) else {
            return Step::Other;
        };
        let cols = tiles
            .iter()
            .take_while(|&&t| self.widgets.get(t).is_some_and(|w| w.rect.y == top))
            .count()
            .max(1);
        let last = tiles.len().saturating_sub(1);
        let (back, forth) = if self.rtl {
            (Key::Right, Key::Left)
        } else {
            (Key::Left, Key::Right)
        };
        match key {
            k if *k == back => Step::To(at.saturating_sub(1)),
            k if *k == forth => Step::To(at.saturating_add(1).min(last)),
            Key::Up if at < cols => Step::Leave,
            Key::Up => Step::To(at.saturating_sub(cols)),
            Key::Down if at.checked_div(cols) == last.checked_div(cols) => Step::Leave,
            Key::Down => Step::To(at.saturating_add(cols).min(last)),
            Key::Home => Step::To(0),
            Key::End => Step::To(last),
            Key::PageUp | Key::PageDown => {
                let by = self.page_rows(grid, first).saturating_mul(cols);
                Step::To(match key {
                    Key::PageUp => at.saturating_sub(by),
                    _ => at.saturating_add(by).min(last),
                })
            }
            _ => Step::Other,
        }
    }

    /// How many rows of tiles like `tile` the viewport of the scroll that holds `grid` shows,
    /// or the grid itself when no scroll does; at least one.
    fn page_rows(&self, grid: WidgetId, tile: WidgetId) -> usize {
        let Some(grid) = self.widgets.get(grid) else {
            return 1;
        };
        let mut viewport = grid.rect.h;
        let mut up = grid.parent.and_then(|p| self.widgets.get(p));
        while let Some(w) = up {
            if let Kind::Scroll { height, .. } = w.kind {
                viewport = height;
                break;
            }
            up = w.parent.and_then(|p| self.widgets.get(p));
        }
        let row = self.widgets.get(tile).map_or(0.0, |w| w.rect.h) + self.theme.gap;
        let rows = (viewport / row).floor();
        if rows.is_finite() && rows >= 1.0 {
            rows as usize
        } else {
            1
        }
    }

    /// Places the tiles of grid `id`, `width` wide at (`x`, `y`): in rows of equal cells that
    /// share the width, from the start edge.
    pub(super) fn place_grid(&mut self, id: WidgetId, x: f32, y: f32, width: f32) {
        let gap = self.theme.gap;
        let tiles = self.visible_children(id);
        let rects: Vec<_> = tiles
            .iter()
            .filter_map(|&t| self.widgets.get(t).map(|w| w.rect))
            .collect();
        let cell_w = rects.iter().map(|r| r.w).fold(0.0, f32::max);
        let cell_h = rects.iter().map(|r| r.h).fold(0.0, f32::max);
        let cols = columns(Some(width), cell_w, gap);
        let n = cols as f32;
        let w = ((width - gap * (n - 1.0)) / n).max(0.0);
        for (at, tile) in tiles.into_iter().enumerate() {
            let (row, col) = (
                at.checked_div(cols).unwrap_or(0),
                at.checked_rem(cols).unwrap_or(0),
            );
            let start = col as f32 * (w + gap);
            let end = if col.saturating_add(1) == cols {
                width
            } else {
                start + w
            };
            let (tx, tw) = super::strip::mirrored(x, width, start, end, self.rtl);
            if let Some(widget) = self.widgets.get_mut(tile) {
                widget.rect.w = tw;
                widget.rect.h = cell_h;
            }
            self.place(tile, tx, y + row as f32 * (cell_h + gap));
        }
    }

    /// Places the image and the label of tile `id`, `width` wide at (`x`, `y`): one above the
    /// other inside its padding, each centred across it.
    pub(super) fn place_tile(&mut self, id: WidgetId, x: f32, y: f32, width: f32) {
        let (pad, gap) = (self.theme.padding, self.theme.gap);
        let mut cy = y + pad;
        for c in self.visible_children(id) {
            let Some(r) = self.widgets.get(c).map(|w| w.rect) else {
                continue;
            };
            self.place(c, x + (width - r.w) / 2.0, cy);
            cy += r.h + gap;
        }
    }

    /// Selects `tile` as a key moved to it would, for the focused tile: [`super::Event::Selected`]
    /// when the selection changed.
    pub(super) fn grid_key(
        &mut self,
        grid: WidgetId,
        tile: WidgetId,
        key: Key,
    ) -> super::KeyOutcome {
        let tiles = self.tiles(grid);
        let at = tiles.iter().position(|&t| t == tile).unwrap_or(0);
        match self.grid_step(grid, &tiles, at, &key) {
            Step::To(to) => {
                let unmoved = to == at && self.selected(grid) == Some(tile);
                let event = if unmoved {
                    None
                } else {
                    tiles.get(to).copied().and_then(|to| self.activate(to))
                };
                super::KeyOutcome::taken(event)
            }
            Step::Leave => self.navigate_key(key),
            Step::Other => self.list_key_outcome(Some(tile), key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a11y::{node_id, tree_update};
    use crate::Event;
    use crate::Theme;

    /// A grid of `n` tiles named "Tile 1" to "Tile n" in a scroll, on a surface `width` wide.
    fn grid(n: usize, width: f32, rtl: bool) -> (Ui, WidgetId, Vec<WidgetId>) {
        let mut ui = Ui::new("Library", Theme::default(), rtl);
        ui.min_width = width;
        let scroll = ui.scroll(Ui::ROOT, 400.0);
        let grid = ui.grid(scroll, "Applications");
        let tiles = (1..=n)
            .map(|i| ui.grid_tile(grid, &format!("Tile {i}"), None, 48.0))
            .collect();
        ui.layout();
        (ui, grid, tiles)
    }

    fn row_of(ui: &Ui, tiles: &[WidgetId]) -> usize {
        let top = ui.widget(tiles[0]).rect.y;
        tiles
            .iter()
            .take_while(|&&t| ui.widget(t).rect.y == top)
            .count()
    }

    #[test]
    fn the_columns_follow_the_width_and_every_tile_sits_in_a_cell() {
        let (narrow, _, tiles) = grid(10, 300.0, false);
        let (wide, _, wide_tiles) = grid(10, 900.0, false);
        let (few, many) = (row_of(&narrow, &tiles), row_of(&wide, &wide_tiles));
        assert!(few >= 1 && many > few, "{few} then {many} columns");
        for (ui, tiles) in [(&narrow, &tiles), (&wide, &wide_tiles)] {
            let first = ui.widget(tiles[0]).rect;
            for &t in tiles.iter() {
                let r = ui.widget(t).rect;
                assert_eq!((r.w, r.h), (first.w, first.h), "equal cells");
            }
        }
        // Reading order: left to right, then the next row.
        let r = |i: usize| narrow.widget(tiles[i]).rect;
        assert!(r(1).x > r(0).x || few == 1);
        assert!(r(few).y > r(0).y);
    }

    #[test]
    fn the_grid_is_as_tall_as_its_rows_at_the_width_it_was_placed_at() {
        let (ui, grid, tiles) = grid(10, 600.0, false);
        let cols = row_of(&ui, &tiles);
        let rows = tiles.len().div_ceil(cols) as f32;
        let (cell, gap) = (ui.widget(tiles[0]).rect.h, ui.theme.gap);
        assert_eq!(ui.widget(grid).rect.h, rows * cell + (rows - 1.0) * gap);
    }

    #[test]
    fn right_to_left_the_first_tile_is_at_the_right() {
        let (ui, _, tiles) = grid(4, 900.0, true);
        let (a, b) = (ui.widget(tiles[0]).rect, ui.widget(tiles[1]).rect);
        assert!(a.x > b.x, "{} then {}", a.x, b.x);
    }

    #[test]
    fn the_arrows_move_in_two_dimensions_and_leave_at_the_top() {
        let (mut ui, grid, tiles) = grid(10, 300.0, false);
        let cols = row_of(&ui, &tiles);
        assert!(cols >= 2, "a narrow grid still holds two columns: {cols}");
        let field = ui.field(Ui::ROOT, "Search", "");
        ui.layout();
        // From the field, as the library drives it.
        assert_eq!(
            ui.grid_target(grid, &Key::Down),
            Some(tiles[0]),
            "the first tile first"
        );
        ui.select_row(tiles[0]);
        assert_eq!(ui.grid_target(grid, &Key::Right), Some(tiles[1]));
        assert_eq!(ui.grid_target(grid, &Key::Down), Some(tiles[cols]));
        assert_eq!(ui.grid_target(grid, &Key::Left), None, "the start edge");
        assert_eq!(ui.grid_target(grid, &Key::Up), None, "the top edge");
        assert_eq!(ui.grid_target(grid, &Key::End), Some(tiles[9]));
        assert_eq!(ui.grid_target(grid, &Key::Text("a".into())), None);
        // One row, nothing selected: Down still selects the first tile.
        let (one_row, row_grid, row_tiles) = self::grid(2, 600.0, false);
        assert_eq!(
            one_row.grid_target(row_grid, &Key::Down),
            Some(row_tiles[0])
        );
        assert_eq!(one_row.grid_target(row_grid, &Key::Text("a".into())), None);
        // With the focus on a tile.
        ui.set_focus(Some(tiles[0]));
        assert_eq!(ui.key(Key::Down), Some(Event::Selected(tiles[cols])));
        assert_eq!(ui.key(Key::Right), Some(Event::Selected(tiles[cols + 1])));
        assert_eq!(ui.key(Key::Up), Some(Event::Selected(tiles[1])));
        assert_eq!(ui.key(Key::Home), Some(Event::Selected(tiles[0])));
        assert_eq!(ui.key(Key::Up), None, "Up on the first row selects nothing");
        // The field lies below the grid here: Down on the last row leaves for it.
        ui.set_focus(Some(tiles[9]));
        ui.key(Key::Down);
        assert_eq!(
            ui.focus(),
            Some(field),
            "Down on the last row leaves the grid"
        );
    }

    #[test]
    fn down_into_a_shorter_last_row_goes_to_the_last_tile() {
        let (mut ui, grid, tiles) = grid(7, 300.0, false);
        let cols = row_of(&ui, &tiles);
        let last_row_start = (tiles.len() - 1) / cols * cols;
        // A tile above a gap in the last row, if there is one.
        if let Some(above) = (0..last_row_start)
            .rev()
            .find(|&i| i + cols > tiles.len() - 1)
        {
            ui.select_row(tiles[above]);
            if above / cols != (tiles.len() - 1) / cols {
                assert_eq!(ui.grid_target(grid, &Key::Down), Some(tiles[6]));
            }
        }
        ui.select_row(tiles[6]);
        assert_eq!(ui.grid_target(grid, &Key::Down), None, "the last row");
    }

    #[test]
    fn right_to_left_the_arrows_are_mirrored() {
        let (mut ui, grid, tiles) = grid(4, 900.0, true);
        ui.select_row(tiles[0]);
        assert_eq!(ui.grid_target(grid, &Key::Left), Some(tiles[1]));
        assert_eq!(ui.grid_target(grid, &Key::Right), None);
    }

    #[test]
    fn cells_stretched_to_fill_the_width_keep_their_columns() {
        // The widest cell `place_grid` leaves, the last, which ends on the grid's far edge: at
        // 273, three of them fell to two once a scroll placed the grid again (#1910).
        for (width, n) in [(273.0_f32, 3_u8), (280.0, 3), (500.0, 7), (1000.0, 9)] {
            let (gap, k) = (8.0, f32::from(n));
            let cell = (width - gap * (k - 1.0)) / k;
            let last = width - (k - 1.0) * (cell + gap);
            assert_eq!(
                columns(Some(width), cell.max(last), gap),
                usize::from(n),
                "{width} in {n}"
            );
        }
    }

    #[test]
    fn a_page_moves_by_the_rows_the_viewport_holds() {
        let (mut ui, grid, tiles) = grid(60, 300.0, false);
        let cols = row_of(&ui, &tiles);
        ui.select_row(tiles[0]);
        let Some(paged) = ui.grid_target(grid, &Key::PageDown) else {
            panic!("Page Down moves");
        };
        let at = tiles.iter().position(|&t| t == paged).unwrap_or(0);
        assert_eq!(at % cols, 0, "the same column");
        assert!(at >= cols, "at least a row");
        ui.select_row(paged);
        assert_eq!(ui.grid_target(grid, &Key::PageUp), Some(tiles[0]));
    }

    #[test]
    fn a_tile_is_an_option_named_by_its_label_with_its_place_in_the_set() {
        let (mut ui, grid, tiles) = grid(3, 600.0, false);
        ui.select_row(tiles[1]);
        let update = tree_update(&ui, 1.0);
        let node = |id| {
            update
                .nodes
                .iter()
                .find(|(n, _)| *n == node_id(&ui, id))
                .map(|(_, node)| node.clone())
        };
        let Some(list) = node(grid) else {
            panic!("the grid is in the tree")
        };
        assert_eq!(list.role(), accesskit::Role::ListBox);
        assert_eq!(list.size_of_set(), Some(3));
        assert_eq!(list.orientation(), Some(accesskit::Orientation::Horizontal));
        let Some(tile) = node(tiles[1]) else {
            panic!("the tile is in the tree")
        };
        assert_eq!(tile.role(), accesskit::Role::ListBoxOption);
        assert_eq!(tile.label(), Some("Tile 2"));
        assert_eq!(tile.position_in_set(), Some(1));
        assert_eq!(tile.is_selected(), Some(true));
    }

    #[test]
    fn a_long_label_breaks_into_two_lines_at_most() {
        let (mut ui, grid, _) = grid(0, 600.0, false);
        let long = "An application with a very long name that never ends";
        let tile = ui.grid_tile(grid, long, None, 48.0);
        let short = ui.grid_tile(grid, "Short", None, 48.0);
        ui.layout();
        let label = |t: WidgetId| ui.widget(t).children[0];
        let (long_h, short_h) = (
            ui.widget(label(tile)).rect.h,
            ui.widget(label(short)).rect.h,
        );
        assert!(long_h > short_h, "two lines: {long_h} against {short_h}");
        assert!(
            long_h < short_h * 2.5,
            "no third line: {long_h} against {short_h}"
        );
    }

    /// A grid of swatches and thumbnails named "Swatch 1" to "Swatch n", every third a picture.
    fn mixed(n: usize, width: f32, rtl: bool) -> (Ui, WidgetId, Vec<WidgetId>) {
        let mut ui = Ui::new("Library", Theme::default(), rtl);
        ui.min_width = width;
        let scroll = ui.scroll(Ui::ROOT, 400.0);
        let grid = ui.grid(scroll, "Accents");
        let tiles = (1..=n)
            .map(|i| {
                let name = format!("Swatch {i}");
                if i % 3 == 0 {
                    let pixels = vec![200; 16 * 9 * 4];
                    let image = Image::from_rgba8(16, 9, pixels).expect("a 16 by 9 image");
                    ui.grid_picture(grid, &name, image, 32.0)
                } else {
                    ui.grid_swatch(grid, &name, Rgba::rgb(10, 100, 200), 32.0)
                }
            })
            .collect();
        ui.layout();
        (ui, grid, tiles)
    }

    #[test]
    fn a_swatch_is_an_option_named_by_its_name_with_its_place_in_the_set() {
        let (mut ui, grid, tiles) = mixed(4, 600.0, false);
        let state = |ui: &Ui, id| {
            let update = tree_update(ui, 1.0);
            update
                .nodes
                .into_iter()
                .find(|(n, _)| *n == node_id(ui, id))
                .map(|(_, n)| n)
        };
        for (i, &tile) in tiles.iter().enumerate() {
            let Some(node) = state(&ui, tile) else {
                panic!("tile {i} has a node")
            };
            assert_eq!(node.role(), accesskit::Role::ListBoxOption);
            assert_eq!(node.label(), Some(format!("Swatch {}", i + 1).as_str()));
            assert_eq!(node.is_selected(), Some(false), "selectable from the start");
            assert_eq!(node.position_in_set(), Some(i));
        }
        ui.select_row(tiles[1]);
        assert_eq!(
            state(&ui, tiles[1]).and_then(|n| n.is_selected()),
            Some(true)
        );
        assert_eq!(
            state(&ui, tiles[0]).and_then(|n| n.is_selected()),
            Some(false)
        );
        assert_eq!(ui.selected(grid), Some(tiles[1]));
    }

    #[test]
    fn a_swatch_has_no_text_but_its_name() {
        let (ui, _, tiles) = mixed(3, 600.0, false);
        for &tile in &tiles {
            assert!(ui.widget(tile).text.is_none(), "no layout of text");
            let update = tree_update(&ui, 1.0);
            let labels = update
                .nodes
                .iter()
                .filter(|(_, n)| n.role() == accesskit::Role::Label);
            assert_eq!(labels.count(), 0, "no label node inside a tile");
        }
    }

    #[test]
    fn mixed_tiles_wrap_in_equal_cells_at_three_widths_and_mirror() {
        let mut previous = usize::MAX;
        for width in [120.0, 300.0, 900.0] {
            let (ui, _, tiles) = mixed(9, width, false);
            let cols = row_of(&ui, &tiles);
            assert!(
                cols >= 1 && (previous == usize::MAX || cols >= previous),
                "{cols} at {width}"
            );
            previous = cols;
            let first = ui.widget(tiles[0]).rect;
            for &t in &tiles {
                let r = ui.widget(t).rect;
                let (dw, dh) = ((r.w - first.w).abs(), (r.h - first.h).abs());
                assert!(dw < 0.01 && dh < 0.01, "equal cells at {width}");
            }
            let (rtl, _, mirrored) = mixed(9, width, true);
            assert!(
                rtl.widget(mirrored[0]).rect.x
                    > rtl.widget(*mirrored.last().expect("tiles")).rect.x
                    || cols < mirrored.len(),
                "the first tile starts at the right"
            );
        }
    }

    #[test]
    fn a_swatch_and_a_picture_are_chosen_by_pointer_enter_and_space_once() {
        for at in [0, 2] {
            let (mut ui, grid, tiles) = mixed(4, 600.0, false);
            let r = ui.widget(tiles[at]).rect;
            let hit = (r.center_x(), r.y + r.h / 2.0);
            assert_eq!(
                ui.click(hit.0, hit.1),
                Some(Event::Selected(tiles[at])),
                "pointer, tile {at}"
            );
            assert_eq!(ui.selected(grid), Some(tiles[at]));
            let next = tiles[at + 1];
            ui.set_focus(Some(next));
            assert_eq!(
                ui.key(Key::Enter),
                Some(Event::Selected(next)),
                "Enter, tile {at}"
            );
            assert_eq!(ui.selected(grid), Some(next), "the first is deselected");
            ui.set_focus(Some(tiles[at]));
            assert_eq!(
                ui.press_key(Some(Key::Text(" ".into())), None),
                None,
                "Space acts on release"
            );
            assert_eq!(
                ui.release_key(Key::Text(" ".into())),
                Some(Event::Selected(tiles[at]))
            );
            assert_eq!(ui.selected(grid), Some(tiles[at]));
        }
    }

    #[test]
    fn forty_mixed_tiles_rewrap_and_keep_the_selection_in_view_and_pages_go_by_rows() {
        let (mut ui, grid, tiles) = mixed(40, 300.0, false);
        let cols = row_of(&ui, &tiles);
        let target = tiles[30];
        ui.activate(target);
        ui.layout();
        let scroll = ui.widget(grid).parent.expect("the grid sits in a scroll");
        let inside = |ui: &Ui| {
            let (r, view) = (ui.widget(target).rect, ui.widget(scroll).rect);
            r.y >= view.y && r.bottom() <= view.bottom() + 0.5
        };
        assert!(inside(&ui), "in view at {cols} columns");
        ui.min_width = 900.0;
        ui.layout();
        let wide = row_of(&ui, &tiles);
        assert!(wide > cols, "{cols} then {wide} columns");
        assert_eq!(ui.selected(grid), Some(target), "still selected");
        ui.activate(target);
        ui.layout();
        assert!(inside(&ui), "in view at {wide} columns");
        ui.select_row(tiles[0]);
        let rows = ((400.0 / (ui.widget(tiles[0]).rect.h + ui.theme.gap)).floor() as usize).max(1);
        // A page is the rows the viewport holds, whatever the columns; the last tile ends it.
        let page = |columns: usize| tiles.get(rows * columns).or(tiles.last()).copied();
        assert_eq!(
            ui.grid_target(grid, &Key::PageDown),
            page(wide),
            "{rows} rows of {wide}"
        );
        ui.min_width = 300.0;
        ui.layout();
        assert_eq!(
            ui.grid_target(grid, &Key::PageDown),
            page(cols),
            "{rows} rows of {cols}"
        );
    }

    #[test]
    fn selecting_a_swatch_deselects_the_other_and_a_grid_of_none_or_one_does_not_panic() {
        let (mut ui, grid, tiles) = mixed(3, 600.0, false);
        assert_eq!(ui.selected(grid), None);
        assert_eq!(ui.select_row(tiles[0]), Some(Event::Selected(tiles[0])));
        ui.select_row(tiles[2]);
        assert_eq!(ui.selected(grid), Some(tiles[2]));
        for n in [0, 1] {
            let (ui, grid, _) = mixed(n, 600.0, false);
            for key in [Key::Left, Key::Down, Key::Home, Key::End, Key::PageDown] {
                let _ = ui.grid_target(grid, &key);
            }
        }
    }

    #[test]
    fn the_keys_move_among_swatches_and_pictures_and_pages_by_rows() {
        let (mut ui, grid, tiles) = mixed(60, 300.0, false);
        let cols = row_of(&ui, &tiles);
        ui.select_row(tiles[0]);
        assert_eq!(ui.grid_target(grid, &Key::Right), Some(tiles[1]));
        assert_eq!(ui.grid_target(grid, &Key::End), tiles.last().copied());
        assert_eq!(ui.grid_target(grid, &Key::Down), Some(tiles[cols]));
        let Some(paged) = ui.grid_target(grid, &Key::PageDown) else {
            panic!("Page Down moves")
        };
        assert!(tiles
            .iter()
            .position(|&t| t == paged)
            .is_some_and(|at| at >= cols));
    }
}
