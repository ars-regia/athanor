//! Where the strip and the grid lie on an output (doc_overview.md OV5): the strip runs along the
//! top edge when the workspaces switch horizontally and down the start edge when they switch
//! vertically, the start being the right under right-to-left text; each miniature has the
//! output's shape, with its label "Workspace n" under it, and the miniatures shrink together
//! until the strip fits the output. The grid takes the rest, or the whole output when the strip
//! is hidden (OV11).

use crate::model::Axis;
use crate::place::{Frame, GAP};

/// The share of the output's height the strip's miniatures take along a horizontal strip, and
/// of its width along a vertical one, a proposal and not a measurement.
pub const STRIP_SHARE: f64 = 0.15;
/// The height of a label under a miniature or a card, in logical pixels: a multiple of 6.
pub const LABEL: f64 = 24.0;

/// One miniature of the strip and its label.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Miniature {
    /// The miniature, of the output's shape.
    pub frame: Frame,
    /// Its label, under it.
    pub label: Frame,
}

/// Where everything lies on one output.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// The strip's miniatures in its order, none when the strip is hidden.
    pub miniatures: Vec<Miniature>,
    /// The room of the grid.
    pub grid: Frame,
}

/// The layout of an output `width` by `height` logical pixels with a strip of `count`
/// workspaces along `axis`, or none when `strip` is false.
pub fn layout(count: usize, axis: Axis, width: f64, height: f64, rtl: bool, strip: bool) -> Layout {
    let whole = Frame {
        x: 0.0,
        y: 0.0,
        width,
        height,
    };
    if !strip || count == 0 || width <= 0.0 || height <= 0.0 {
        return Layout {
            miniatures: Vec::new(),
            grid: whole,
        };
    }
    let aspect = width / height;
    let n = count as f64;
    let gaps = GAP * (n - 1.0);
    match axis {
        Axis::Horizontal => {
            let mut h = height * STRIP_SHARE;
            let mut w = h * aspect;
            let room = (width - 2.0 * GAP - gaps).max(n);
            if w * n > room {
                w = room / n;
                h = w / aspect;
            }
            let band = GAP + h + LABEL;
            let span = w * n + gaps;
            let start = (width - span) / 2.0;
            let miniatures = (0..count)
                .map(|i| {
                    let along = start + i as f64 * (w + GAP);
                    let x = if rtl { width - along - w } else { along };
                    let frame = Frame {
                        x,
                        y: GAP,
                        width: w,
                        height: h,
                    };
                    let label = Frame {
                        y: GAP + h,
                        height: LABEL,
                        ..frame
                    };
                    Miniature { frame, label }
                })
                .collect();
            Layout {
                miniatures,
                grid: Frame {
                    x: 0.0,
                    y: band,
                    width,
                    height: (height - band).max(0.0),
                },
            }
        }
        Axis::Vertical => {
            let mut w = width * STRIP_SHARE;
            let mut h = w / aspect;
            let room = (height - 2.0 * GAP - gaps - n * LABEL).max(n);
            if h * n > room {
                h = room / n;
                w = h * aspect;
            }
            let band = GAP + w + GAP;
            let span = (h + LABEL) * n + gaps;
            let top = (height - span) / 2.0;
            let x = if rtl { width - GAP - w } else { GAP };
            let miniatures = (0..count)
                .map(|i| {
                    let y = top + i as f64 * (h + LABEL + GAP);
                    let frame = Frame {
                        x,
                        y,
                        width: w,
                        height: h,
                    };
                    let label = Frame {
                        y: y + h,
                        height: LABEL,
                        ..frame
                    };
                    Miniature { frame, label }
                })
                .collect();
            Layout {
                miniatures,
                grid: Frame {
                    x: if rtl { 0.0 } else { band },
                    y: 0.0,
                    width: (width - band).max(0.0),
                    height,
                },
            }
        }
    }
}

/// The index of the miniature `count` workspaces long that a wheel turn of `steps` from
/// `selected` reaches, held at the ends.
pub fn scrolled(selected: usize, count: usize, steps: i32) -> usize {
    let last = count.saturating_sub(1) as i64;
    (selected as i64 + i64::from(steps)).clamp(0, last) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_horizontal_strip_runs_along_the_top_and_mirrors() {
        let ltr = layout(3, Axis::Horizontal, 1920.0, 1080.0, false, true);
        let rtl = layout(3, Axis::Horizontal, 1920.0, 1080.0, true, true);
        assert_eq!(ltr.miniatures.len(), 3);
        let first = ltr.miniatures[0].frame;
        assert_eq!(first.height, 1080.0 * STRIP_SHARE);
        assert!(
            (first.width / first.height - 16.0 / 9.0).abs() < 1e-9,
            "the output's shape"
        );
        assert!(ltr.miniatures[1].frame.x > first.x, "the start is the left");
        assert_eq!(
            rtl.miniatures[0].frame.x + first.width,
            1920.0 - first.x,
            "the start is the right"
        );
        assert_eq!(ltr.miniatures[0].label.y, first.y + first.height);
        assert_eq!(ltr.grid.y, GAP + first.height + LABEL);
        assert_eq!(ltr.grid.height, 1080.0 - ltr.grid.y);
    }

    #[test]
    fn many_workspaces_shrink_until_the_strip_fits() {
        let many = layout(40, Axis::Horizontal, 1280.0, 800.0, false, true);
        let last = many.miniatures[39].frame;
        assert!(many.miniatures[0].frame.x >= GAP - 1e-9);
        assert!(last.x + last.width <= 1280.0 - GAP + 1e-9);
        let column = layout(20, Axis::Vertical, 1280.0, 800.0, false, true);
        let bottom = column.miniatures[19].label;
        assert!(bottom.y + bottom.height <= 800.0 + 1e-9);
        assert!(column.grid.x > column.miniatures[0].frame.x);
    }

    #[test]
    fn a_vertical_strip_runs_down_the_start_edge() {
        let ltr = layout(2, Axis::Vertical, 1920.0, 1080.0, false, true);
        let rtl = layout(2, Axis::Vertical, 1920.0, 1080.0, true, true);
        assert_eq!(ltr.miniatures[0].frame.x, GAP);
        assert_eq!(
            rtl.miniatures[0].frame.x + rtl.miniatures[0].frame.width,
            1920.0 - GAP
        );
        assert_eq!(rtl.grid.x, 0.0);
        assert_eq!(ltr.grid.x + ltr.grid.width, 1920.0);
    }

    #[test]
    fn without_the_strip_the_grid_takes_the_output() {
        let alone = layout(3, Axis::Horizontal, 800.0, 600.0, false, false);
        assert!(alone.miniatures.is_empty());
        assert_eq!(alone.grid.width, 800.0);
        assert_eq!(
            layout(0, Axis::Horizontal, 800.0, 600.0, false, true)
                .grid
                .height,
            600.0
        );
    }

    #[test]
    fn the_wheel_steps_through_the_strip_and_holds_at_its_ends() {
        assert_eq!(scrolled(0, 3, 1), 1);
        assert_eq!(scrolled(2, 3, 1), 2);
        assert_eq!(scrolled(0, 3, -1), 0);
        assert_eq!(scrolled(0, 0, 1), 0);
    }
}
