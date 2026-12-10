//! The `image-data` hint (doc_bar.md BR4): accepted only when its fields agree with its
//! length and stay within bounds, then scaled down to the size a popup draws. The bounds
//! keep every product below 2^23; the arithmetic is still checked, and a result out of range
//! refuses the image instead of ending the daemon.

/// The largest width or height accepted, in pixels.
pub const MAX_SIDE: i32 = 1024;
/// The longest side of an image after [`accept`] scales it down, in pixels.
pub const SHOWN_SIDE: usize = 96;
/// Row padding a toolkit may add: GdkPixbuf aligns to 4, others to 16 or 64.
const MAX_PADDING: usize = 64;

/// An accepted image, at most [`SHOWN_SIDE`] pixels on its longer side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Width in pixels, at least 1.
    pub width: u32,
    /// Height in pixels, at least 1.
    pub height: u32,
    /// Straight (not premultiplied) RGBA, `width * 4` bytes a row.
    pub rgba: Vec<u8>,
}

/// The fields of `(iiibiiay)`, in their order.
#[derive(Debug, Clone, Copy)]
pub struct Raw<'a> {
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Bytes from the start of one row to the start of the next.
    pub rowstride: i32,
    /// Whether each pixel carries a fourth, alpha, sample.
    pub has_alpha: bool,
    /// Bits per sample; only 8 is accepted.
    pub bits_per_sample: i32,
    /// Samples per pixel; must be 4 with alpha and 3 without.
    pub channels: i32,
    /// The pixel bytes, row by row.
    pub data: &'a [u8],
}

/// The image `raw` describes, converted to straight RGBA and scaled down to [`SHOWN_SIDE`] on
/// its longer side, never up. `None` unless both sides are 1 to [`MAX_SIDE`], samples have 8
/// bits, `channels` agrees with `has_alpha`, the rowstride is a row's length plus at most 64
/// bytes of padding, and the data holds exactly `height` rows of that stride, the last one
/// padded or not.
#[must_use]
pub fn accept(raw: &Raw<'_>) -> Option<Image> {
    let channels: usize = if raw.has_alpha { 4 } else { 3 };
    let sides_ok = (1..=MAX_SIDE).contains(&raw.width) && (1..=MAX_SIDE).contains(&raw.height);
    if !sides_ok || raw.bits_per_sample != 8 || usize::try_from(raw.channels).ok() != Some(channels)
    {
        return None;
    }
    let (width, height) = (
        usize::try_from(raw.width).ok()?,
        usize::try_from(raw.height).ok()?,
    );
    let row = width.checked_mul(channels)?;
    let stride = usize::try_from(raw.rowstride).ok()?;
    if stride
        .checked_sub(row)
        .is_none_or(|padding| padding > MAX_PADDING)
    {
        return None;
    }
    // GdkPixbuf leaves the last row unpadded; others pad every row.
    let padded = stride.checked_mul(height)?;
    let tight = padded.checked_sub(stride)?.checked_add(row)?;
    if raw.data.len() != tight && raw.data.len() != padded {
        return None;
    }
    scale(raw.data, width, height, stride, channels)
}

/// Box filter over premultiplied samples, down to `SHOWN_SIDE` on the longer side; never up.
/// `None` only if a bound [`accept`] checks did not hold: a row shorter than `width` pixels,
/// or a sum out of range.
fn scale(
    data: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    channels: usize,
) -> Option<Image> {
    let longest = width.max(height);
    let (target_w, target_h) = if longest <= SHOWN_SIDE {
        (width, height)
    } else {
        (
            width.checked_mul(SHOWN_SIDE)?.checked_div(longest)?.max(1),
            height.checked_mul(SHOWN_SIDE)?.checked_div(longest)?.max(1),
        )
    };
    let row = width.checked_mul(channels)?;
    let rows = data
        .chunks(stride)
        .map(|line| line.get(..row))
        .collect::<Option<Vec<_>>>()?;
    let mut rgba = Vec::with_capacity(target_w.checked_mul(target_h)?.checked_mul(4)?);
    for ty in 0..target_h {
        let (y0, y1) = span(ty, target_h, height)?;
        for tx in 0..target_w {
            let (x0, x1) = span(tx, target_w, width)?;
            // Premultiplied red, green and blue, then the alpha and the pixel count.
            let (mut sums, mut a, mut n) = ([0u64; 3], 0u64, 0u64);
            for line in rows.get(y0..y1)? {
                for pixel in line.chunks_exact(channels).take(x1).skip(x0) {
                    let (samples, alpha) = match *pixel {
                        [r, g, b, alpha] => ([r, g, b], u64::from(alpha)),
                        [r, g, b] => ([r, g, b], 255),
                        _ => return None,
                    };
                    for (sum, sample) in sums.iter_mut().zip(samples) {
                        *sum = sum.checked_add(u64::from(sample).checked_mul(alpha)?)?;
                    }
                    a = a.checked_add(alpha)?;
                    n = n.checked_add(1)?;
                }
            }
            // A fully transparent box keeps black: its colour is never seen.
            let [r, g, b] = sums.map(|sum| sum.checked_div(a).unwrap_or(0) as u8);
            rgba.extend_from_slice(&[r, g, b, a.checked_div(n)? as u8]);
        }
    }
    Some(Image {
        width: target_w as u32,
        height: target_h as u32,
        rgba,
    })
}

/// The source pixels `[start, end)` that target pixel `t` of `target` covers, on an axis of
/// `source`. `None` when `target` is 0 or a product is out of range.
fn span(t: usize, target: usize, source: usize) -> Option<(usize, usize)> {
    let start = t.checked_mul(source)?.checked_div(target)?;
    let end = t.checked_add(1)?.checked_mul(source)?.checked_div(target)?;
    Some((start, end.max(start.checked_add(1)?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(
        width: i32,
        height: i32,
        rowstride: i32,
        has_alpha: bool,
        channels: i32,
        data: &[u8],
    ) -> Raw<'_> {
        Raw {
            width,
            height,
            rowstride,
            has_alpha,
            bits_per_sample: 8,
            channels,
            data,
        }
    }

    #[test]
    fn a_padded_rgb_image_is_copied_with_opaque_alpha() {
        // 2x2 RGB, rowstride 8 (2 bytes of padding), last row unpadded: 8 + 6 = 14 bytes.
        let data = [1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12];
        let image = accept(&raw(2, 2, 8, false, 3, &data)).expect("valid");
        assert_eq!((image.width, image.height), (2, 2));
        assert_eq!(
            image.rgba,
            [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 10, 11, 12, 255]
        );
        assert!(
            accept(&raw(2, 2, 8, false, 3, &[0; 16])).is_some(),
            "every row padded"
        );
    }

    #[test]
    fn fields_that_disagree_or_exceed_the_bounds_are_refused() {
        let data = [0u8; 14];
        assert!(
            accept(&raw(2, 2, 8, false, 3, &data[..13])).is_none(),
            "length"
        );
        assert!(
            accept(&raw(2, 2, 8, true, 3, &data)).is_none(),
            "alpha with 3 channels"
        );
        assert!(
            accept(&raw(2, 2, 5, false, 3, &data)).is_none(),
            "rowstride shorter than a row"
        );
        assert!(
            accept(&raw(2, 2, -8, false, 3, &data)).is_none(),
            "negative rowstride"
        );
        assert!(
            accept(&raw(0, 2, 8, false, 3, &data)).is_none(),
            "zero width"
        );
        assert!(
            accept(&raw(MAX_SIDE + 1, 1, 4 * 1025, true, 4, &data)).is_none(),
            "too wide"
        );
        assert!(
            accept(&raw(i32::MAX, i32::MAX, i32::MAX, true, 4, &data)).is_none(),
            "overflow bait"
        );
        assert!(
            accept(&raw(2, 2, 8 + 65, false, 3, &data)).is_none(),
            "absurd padding"
        );
        let mut deep = raw(2, 2, 8, false, 3, &data);
        deep.bits_per_sample = 16;
        assert!(accept(&deep).is_none(), "16 bits");
    }

    #[test]
    fn a_large_image_is_scaled_to_the_popup_size_keeping_its_shape() {
        let pixel = [10u8, 20, 30, 255];
        let data: Vec<u8> = pixel.iter().copied().cycle().take(1024 * 512 * 4).collect();
        let image = accept(&raw(1024, 512, 4096, true, 4, &data)).expect("valid");
        assert_eq!((image.width, image.height), (96, 48));
        assert!(image.rgba.as_chunks::<4>().0.iter().all(|p| *p == pixel));
    }

    #[test]
    fn transparent_pixels_do_not_darken_their_neighbours() {
        // 200x1: opaque red on the left half, fully transparent blue on the right.
        let mut data = Vec::new();
        for x in 0..200 {
            data.extend_from_slice(if x < 100 {
                &[255, 0, 0, 255]
            } else {
                &[0, 0, 255, 0]
            });
        }
        let image = accept(&raw(200, 1, 800, true, 4, &data)).expect("valid");
        assert_eq!(image.width, 96);
        assert_eq!(&image.rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&image.rgba[image.rgba.len() - 4..], &[0, 0, 0, 0]);
    }
}
