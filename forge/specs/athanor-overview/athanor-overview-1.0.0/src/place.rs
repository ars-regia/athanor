//! The placement of the window cards in the grid (doc_overview.md OV5), a pure function: the
//! windows ordered by their position on the output, top to bottom and then start to end,
//! minimised ones last; laid out in the fewest rows that fit them all at the largest common
//! scale not above 1, every card scaled alike so that relative sizes are kept; mirrored under
//! right-to-left text, where "start" is the right.

use athanor_sulphur_client::Rect;

/// The space between two cards, and between the cards and the edge of the grid, in logical
/// pixels: a multiple of 6 (VL7).
pub const GAP: f64 = 12.0;

/// A rectangle in logical pixels of the grid.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    /// The left edge.
    pub x: f64,
    /// The top edge.
    pub y: f64,
    /// The width.
    pub width: f64,
    /// The height.
    pub height: f64,
}

impl Frame {
    /// The horizontal centre.
    pub fn centre_x(&self) -> f64 {
        self.x + self.width / 2.0
    }
}

/// A window to place: its place on the output, and whether it is minimised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    /// Its place on the output.
    pub rect: Rect,
    /// Minimised: placed after every other window.
    pub minimised: bool,
}

/// One placed card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// Its index among the items.
    pub index: usize,
    /// Its row, from the top.
    pub row: usize,
    /// Its frame in the grid.
    pub frame: Frame,
}

/// The cards in reading order, with the scale they share.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placement {
    /// In reading order: by row, then from start to end.
    pub cards: Vec<Placed>,
    /// The scale of every card, at most 1.
    pub scale: f64,
}

/// Places `items` in a grid of `width` by `height` logical pixels.
pub fn place(items: &[Item], width: f64, height: f64, rtl: bool) -> Placement {
    let size = |i: usize| {
        items.get(i).map_or((1.0, 1.0), |item| {
            (
                f64::from(item.rect.width).max(1.0),
                f64::from(item.rect.height).max(1.0),
            )
        })
    };
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&a, &b| {
        let key = |i: usize| {
            items.get(i).map_or((false, 0.0, 0.0), |item| {
                let r = item.rect;
                let start = if rtl {
                    -(f64::from(r.x) + f64::from(r.width))
                } else {
                    f64::from(r.x)
                };
                (item.minimised, f64::from(r.y), start)
            })
        };
        let (ka, kb) = (key(a), key(b));
        ka.0.cmp(&kb.0)
            .then(ka.1.total_cmp(&kb.1))
            .then(ka.2.total_cmp(&kb.2))
    });
    if order.is_empty() {
        return Placement {
            cards: Vec::new(),
            scale: 1.0,
        };
    }
    let inner_width = (width - 2.0 * GAP).max(1.0);
    let inner_height = (height - 2.0 * GAP).max(1.0);
    // The scale `rows` consecutive slices of `per` cards allow.
    let scale_of = |per: usize| {
        let mut needed_height = 0.0;
        let mut scale: f64 = 1.0;
        let mut rows = 0.0;
        for row in order.chunks(per) {
            let gaps = GAP * row.len().saturating_sub(1) as f64;
            let widths: f64 = row.iter().map(|&i| size(i).0).sum();
            scale = scale.min((inner_width - gaps).max(1.0) / widths);
            needed_height += row.iter().map(|&i| size(i).1).fold(0.0, f64::max);
            rows += 1.0;
        }
        let gaps = GAP * (rows - 1.0);
        scale.min((inner_height - gaps).max(1.0) / needed_height)
    };
    // Ascending rows: a strictly larger scale wins, so a tie keeps the fewer rows.
    let mut best = (order.len(), 0.0);
    let mut last_per = 0;
    for rows in 1..=order.len() {
        let per = order.len().div_ceil(rows);
        if per == last_per {
            continue;
        }
        last_per = per;
        let scale = scale_of(per);
        if scale > best.1 {
            best = (per, scale);
        }
    }
    let (per, scale) = best;

    let rows: Vec<&[usize]> = order.chunks(per).collect();
    let heights: Vec<f64> = rows
        .iter()
        .map(|row| row.iter().map(|&i| size(i).1 * scale).fold(0.0, f64::max))
        .collect();
    let total_height: f64 = heights.iter().sum::<f64>() + GAP * rows.len().saturating_sub(1) as f64;
    let mut y = (height - total_height) / 2.0;
    let mut cards = Vec::with_capacity(order.len());
    for (row_index, (row, row_height)) in rows.iter().zip(&heights).enumerate() {
        let row_width: f64 = row.iter().map(|&i| size(i).0 * scale).sum::<f64>()
            + GAP * row.len().saturating_sub(1) as f64;
        let mut x = (width - row_width) / 2.0;
        for &index in row.iter() {
            let (w, h) = size(index);
            let (w, h) = (w * scale, h * scale);
            let left = if rtl { width - x - w } else { x };
            cards.push(Placed {
                index,
                row: row_index,
                frame: Frame {
                    x: left,
                    y: y + (row_height - h) / 2.0,
                    width: w,
                    height: h,
                },
            });
            x += w + GAP;
        }
        y += row_height + GAP;
    }
    Placement { cards, scale }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(x: i32, y: i32, width: i32, height: i32) -> Item {
        Item {
            rect: Rect {
                x,
                y,
                width,
                height,
            },
            minimised: false,
        }
    }

    fn inside(placement: &Placement, width: f64, height: f64) -> bool {
        placement.cards.iter().all(|c| {
            let f = c.frame;
            f.x >= 0.0 && f.y >= 0.0 && f.x + f.width <= width && f.y + f.height <= height
        })
    }

    fn overlap(a: Frame, b: Frame) -> bool {
        a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
    }

    #[test]
    fn zero_one_and_forty_windows_fit_the_output() {
        assert!(place(&[], 1920.0, 1080.0, false).cards.is_empty());
        let one = place(&[item(0, 0, 800, 600)], 1920.0, 1080.0, false);
        assert_eq!(one.cards.len(), 1);
        assert!(inside(&one, 1920.0, 1080.0));
        let forty: Vec<_> = (0..40).map(|i| item(i * 10, i * 5, 800, 600)).collect();
        let placed = place(&forty, 1920.0, 1080.0, false);
        assert_eq!(placed.cards.len(), 40);
        assert!(inside(&placed, 1920.0, 1080.0));
        for (i, a) in placed.cards.iter().enumerate() {
            for b in &placed.cards[i + 1..] {
                assert!(!overlap(a.frame, b.frame), "{a:?} {b:?}");
            }
        }
        let mut indices: Vec<_> = placed.cards.iter().map(|c| c.index).collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..40).collect::<Vec<_>>());
    }

    #[test]
    fn extreme_aspect_ratios_keep_relative_sizes() {
        let items = [
            item(0, 0, 3000, 100),
            item(0, 200, 100, 3000),
            item(500, 0, 1, 1),
        ];
        let placed = place(&items, 1280.0, 800.0, false);
        assert!(inside(&placed, 1280.0, 800.0));
        for card in &placed.cards {
            let rect = items[card.index].rect;
            let (sx, sy) = (
                card.frame.width / f64::from(rect.width),
                card.frame.height / f64::from(rect.height),
            );
            assert!((sx - placed.scale).abs() < 1e-9 && (sy - placed.scale).abs() < 1e-9);
        }
    }

    #[test]
    fn the_scale_never_exceeds_one() {
        let placed = place(
            &[item(0, 0, 200, 100), item(300, 0, 100, 100)],
            1920.0,
            1080.0,
            false,
        );
        assert_eq!(placed.scale, 1.0);
        assert_eq!(placed.cards[0].frame.width, 200.0);
    }

    #[test]
    fn right_to_left_mirrors_the_order() {
        let items = [item(0, 0, 400, 300), item(800, 0, 400, 300)];
        let ltr = place(&items, 1920.0, 1080.0, false);
        let rtl = place(&items, 1920.0, 1080.0, true);
        let first = |p: &Placement| p.cards.iter().map(|c| c.index).collect::<Vec<_>>();
        assert_eq!(first(&ltr), [0, 1]);
        assert_eq!(first(&rtl), [1, 0], "the start is the right");
        for (l, r) in ltr.cards.iter().zip(&rtl.cards) {
            assert!((r.frame.x - (1920.0 - l.frame.x - l.frame.width)).abs() < 1e-9);
            assert_eq!(r.frame.y, l.frame.y);
        }
        assert!(
            rtl.cards[0].frame.x > rtl.cards[1].frame.x,
            "the first card is on the right"
        );
    }

    #[test]
    fn cards_are_ordered_top_to_bottom_then_start_to_end() {
        let mut minimised = item(0, 0, 400, 300);
        minimised.minimised = true;
        let items = [
            item(900, 500, 400, 300),
            item(100, 500, 400, 300),
            minimised,
            item(900, 0, 400, 300),
            item(100, 0, 400, 300),
        ];
        let placed = place(&items, 1920.0, 1080.0, false);
        let order: Vec<_> = placed.cards.iter().map(|c| c.index).collect();
        assert_eq!(order, [4, 3, 1, 0, 2]);
    }
}
