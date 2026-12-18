//! Thumbnails and miniatures from the compositor's captures (doc_overview.md OV6, OV32): a
//! capture is scaled down once, to the largest size it is drawn at, into straight-alpha RGBA,
//! and the full-size buffer is let go by the caller. A workspace whose own capture failed or
//! was refused is drawn from its windows' captures at their places, and a window without one
//! schematically, so that every window stays visible.

use athanor_sulphur_client::{Picture, PixelFormat};

use crate::model::Card;
use crate::place::Frame;

/// The size of a `width` by `height` picture scaled to fit `max_width` by `max_height` with its
/// aspect ratio kept, never enlarged, and at least one pixel on each side.
pub fn fit(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (1, 1);
    }
    let scale = (f64::from(max_width) / f64::from(width))
        .min(f64::from(max_height) / f64::from(height))
        .min(1.0);
    let side = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    (side(width), side(height))
}

/// `picture` scaled to fit `max_width` by `max_height`, as straight-alpha RGBA rows from the
/// top left: each pixel the mean of the pixels it covers. `None` for a picture whose rows do
/// not hold its pixels.
pub fn scaled(picture: &Picture, max_width: u32, max_height: u32) -> Option<(u32, u32, Vec<u8>)> {
    let (sw, sh, stride) = (picture.width, picture.height, picture.stride);
    let row = sw.checked_mul(4)?;
    if sw == 0 || sh == 0 || stride < row {
        return None;
    }
    if picture.bytes.len() < (stride as usize).checked_mul(sh as usize)? {
        return None;
    }
    // The rows of the picture, each `width` pixels long.
    let rows: Vec<&[u8]> = picture
        .bytes
        .chunks_exact(stride as usize)
        .take(sh as usize)
        .map(|line| line.get(..row as usize))
        .collect::<Option<_>>()?;
    let format = picture.format;
    // Red, green, blue and alpha of a pixel; a format without alpha is opaque.
    let rgba = |[p0, p1, p2, p3]: [u8; 4]| match format {
        PixelFormat::Argb8888 => [p2, p1, p0, p3],
        PixelFormat::Xrgb8888 => [p2, p1, p0, 255],
        PixelFormat::Abgr8888 => [p0, p1, p2, p3],
        PixelFormat::Xbgr8888 => [p0, p1, p2, 255],
    };
    let (dw, dh) = fit(sw, sh, max_width, max_height);
    let mut out = Vec::with_capacity((dw as usize).saturating_mul(dh as usize).saturating_mul(4));
    // The source pixels `d` of `dn` covers along a side `sn` long: at least one.
    let span = |d: u32, dn: u32, sn: u32| {
        let (d, dn, sn) = (u64::from(d), u64::from(dn.max(1)), u64::from(sn));
        let start = d.saturating_mul(sn).checked_div(dn).unwrap_or(0);
        let end = d.saturating_add(1).saturating_mul(sn).div_ceil(dn);
        (
            start as usize,
            end.max(start.saturating_add(1)).min(sn) as usize,
        )
    };
    for dy in 0..dh {
        let (y0, y1) = span(dy, dh, sh);
        let lines = rows.get(y0..y1).unwrap_or_default();
        for dx in 0..dw {
            let (x0, x1) = span(dx, dw, sw);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for line in lines {
                let pixels = line
                    .get(x0.saturating_mul(4)..x1.saturating_mul(4))
                    .unwrap_or_default();
                for pixel in pixels.chunks_exact(4) {
                    let Ok(pixel) = <[u8; 4]>::try_from(pixel) else {
                        continue;
                    };
                    for (total, value) in sum.iter_mut().zip(rgba(pixel)) {
                        *total = total.saturating_add(u64::from(value));
                    }
                    count = count.saturating_add(1);
                }
            }
            // The colours are premultiplied: dividing by the alpha gives them back straight.
            let [r, g, b, a] = sum;
            for c in [r, g, b] {
                let straight = c.saturating_mul(255).checked_div(a).unwrap_or(0);
                out.push(straight.min(255) as u8);
            }
            out.push(a.checked_div(count).unwrap_or(0).min(255) as u8);
        }
    }
    Some((dw, dh, out))
}

/// One window drawn in a workspace's miniature that falls back to its windows (OV32).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece<W> {
    /// The window.
    pub window: W,
    /// Its place in the miniature, from the miniature's top left.
    pub frame: Frame,
    /// Whether its capture was taken; else it is drawn schematically, as its rectangle with
    /// its application's icon (OV5).
    pub captured: bool,
}

/// The windows of a workspace, `cards`, drawn into a miniature `size` large of an output
/// `output` large, logical pixels both: every window that is not minimised at its place scaled
/// alike, captured when `captured` names it, schematically otherwise, in the cards' order.
pub fn pieces<W: Copy + Eq>(
    cards: &[Card<W>],
    captured: &[W],
    output: (f64, f64),
    size: (f64, f64),
) -> Vec<Piece<W>> {
    let scale = if output.0 > 0.0 && output.1 > 0.0 {
        (size.0 / output.0).min(size.1 / output.1)
    } else {
        0.0
    };
    cards
        .iter()
        .filter(|card| !card.minimised)
        .map(|card| Piece {
            window: card.window,
            frame: Frame {
                x: f64::from(card.rect.x) * scale,
                y: f64::from(card.rect.y) * scale,
                width: f64::from(card.rect.width) * scale,
                height: f64::from(card.rect.height) * scale,
            },
            captured: captured.contains(&card.window),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_sulphur_client::Rect;

    fn picture(format: PixelFormat, width: u32, height: u32, pixel: [u8; 4]) -> Picture {
        let stride = width * 4 + 8;
        let mut bytes = vec![0; (stride * height) as usize];
        for y in 0..height {
            for x in 0..width {
                let at = (y * stride + x * 4) as usize;
                bytes[at..at + 4].copy_from_slice(&pixel);
            }
        }
        Picture {
            width,
            height,
            stride,
            format,
            bytes,
        }
    }

    #[test]
    fn a_capture_fits_its_box_and_is_never_enlarged() {
        assert_eq!(fit(1920, 1080, 480, 480), (480, 270));
        assert_eq!(fit(1080, 1920, 480, 480), (270, 480));
        assert_eq!(fit(100, 50, 480, 480), (100, 50), "never enlarged");
        assert_eq!(fit(10_000, 1, 100, 100), (100, 1), "at least a pixel");
        assert_eq!(fit(0, 10, 100, 100), (1, 1));
    }

    #[test]
    fn the_formats_give_straight_rgba() {
        // Half-transparent pure red, premultiplied: 128 of red at an alpha of 128.
        let argb = picture(PixelFormat::Argb8888, 4, 2, [0, 0, 128, 128]);
        let (w, h, rgba) = scaled(&argb, 2, 2).expect("scaled");
        assert_eq!((w, h), (2, 1));
        assert_eq!(&rgba[..4], &[255, 0, 0, 128]);
        let xbgr = picture(PixelFormat::Xbgr8888, 2, 2, [10, 20, 30, 0]);
        let (_, _, rgba) = scaled(&xbgr, 2, 2).expect("scaled");
        assert_eq!(&rgba[..4], &[10, 20, 30, 255], "an X format is opaque");
        let clear = picture(PixelFormat::Abgr8888, 2, 2, [0, 0, 0, 0]);
        assert_eq!(&scaled(&clear, 1, 1).expect("scaled").2, &[0, 0, 0, 0]);
    }

    #[test]
    fn rows_that_do_not_hold_the_picture_are_refused() {
        let mut short = picture(PixelFormat::Argb8888, 4, 4, [0; 4]);
        short.bytes.truncate(10);
        assert!(scaled(&short, 2, 2).is_none());
        let mut narrow = picture(PixelFormat::Argb8888, 4, 4, [0; 4]);
        narrow.stride = 8;
        assert!(scaled(&narrow, 2, 2).is_none());
    }

    #[test]
    fn a_refused_workspace_capture_falls_back_to_the_windows() {
        let card = |window: u32, x: i32, minimised: bool| Card {
            window,
            app_id: "app".into(),
            title: "Window".into(),
            rect: Rect {
                x,
                y: 100,
                width: 800,
                height: 600,
            },
            minimised,
            fullscreen: false,
        };
        let cards = [card(1, 0, false), card(2, 960, false), card(3, 0, true)];
        // The workspace's own capture was refused; only window 1's was taken.
        let drawn = pieces(&cards, &[1], (1920.0, 1080.0), (192.0, 108.0));
        assert_eq!(drawn.len(), 2, "a minimised window is not on the screen");
        assert!(drawn[0].captured);
        assert!(
            !drawn[1].captured,
            "drawn schematically, so it stays visible"
        );
        assert_eq!(
            drawn[1].frame,
            Frame {
                x: 96.0,
                y: 10.0,
                width: 80.0,
                height: 60.0
            }
        );
        assert!(pieces(&cards, &[], (0.0, 0.0), (10.0, 10.0))
            .iter()
            .all(|p| p.frame.width == 0.0));
    }
}
