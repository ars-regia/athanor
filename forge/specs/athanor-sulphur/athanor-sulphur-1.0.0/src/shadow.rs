//! The shadow of a window or a popup whose edge is the compositor's (doc_own_stack.md decision
//! 31, "The shadow"; `marks.rs` says which). It is a bitmap, not a shader, as the marks' corners
//! are, because the renderers include Pixman: the blur of a rounded rectangle in the two layers
//! of `doc_visual_language.md` VL10, without the rectangle itself. A rectangle's blur stops
//! changing along its sides once it is far enough from the corners, so one bitmap whose middle
//! row and column are stretched draws every size but the small ones, and the bitmaps are shared.

use crate::dnd::moved;
use crate::marks::{bitmap_bytes, less, Rounded};
use athanor_style::sal;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement};
use smithay::backend::renderer::utils::CommitCounter;
use smithay::backend::renderer::{ImportMem, Renderer, Texture};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Physical, Point, Rectangle, Scale, Transform};
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// The most bytes the bitmaps take, all outputs together, whatever the clients show: a shadow
/// that finds no room is not drawn. The popups' large one takes 3 MiB at scale 2 and 12 MiB at 4,
/// the greatest scale (`output_management.rs`), the windows' less than 2 MiB; each popup of a size
/// of its own takes less than the large one.
const MOST_BYTES: usize = 32 << 20;
/// How long a bitmap is kept from its last use, whatever else is asked for. Since a new one waits
/// for room, a client whose popup takes a new size at every frame gets `MOST_BYTES` of them in
/// this time and no more.
const KEPT: Duration = Duration::from_secs(1);
/// How long before the last frame a bitmap must have been drawn to be kept. Counted from there
/// and not from now, since a screen where nothing changes draws nothing.
const UNUSED: Duration = Duration::from_secs(30);
/// The borders' sides one shadow stays off, and past them it is not drawn: four to a border, a
/// hidden one not counted, so more than sixty borders in sight under one shadow.
const MOST_HOLES: usize = 256;

/// The levels of `doc_visual_language.md` VL9 the compositor draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    /// A floating window's.
    Panel,
    /// A popup's.
    Float,
}

/// A layer on an output's pixels.
struct Layer {
    offset: i32,
    /// The standard deviation of its blur: CSS's is half the blur radius.
    sigma: f64,
    /// How far from the shape it is still seen: three deviations, past which even the darkest
    /// colour rounds to nothing.
    reach: i32,
    colour: [f64; 4],
}

/// The layers of `level`, near one first, at `scale`.
fn layers(level: Level, dark: bool, scale: f64) -> [Layer; 2] {
    let palette = if dark { &sal::DARK } else { &sal::LIGHT };
    let layers = match level {
        Level::Panel => sal::shadow::panel(palette),
        Level::Float => sal::shadow::float(palette),
    };
    layers.map(|layer| {
        let sigma = ((f64::from(layer.blur) * scale).round() / 2.0).max(0.5);
        Layer {
            offset: (f64::from(layer.offset) * scale).round() as i32,
            sigma,
            reach: (sigma * 3.0).ceil() as i32,
            colour: layer.colour.map(|channel| f64::from(channel) / 255.0),
        }
    })
}

/// How far a shadow reaches past its shape at the sides, the top and the bottom.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Margins {
    side: i32,
    top: i32,
    bottom: i32,
}

impl Margins {
    fn of(layers: &[Layer; 2]) -> Self {
        let most = |reach: fn(&Layer) -> i32| layers.iter().map(reach).fold(0, i32::max);
        Self {
            side: most(|layer| layer.reach),
            top: most(|layer| layer.reach.saturating_sub(layer.offset)),
            bottom: most(|layer| layer.reach.saturating_add(layer.offset)),
        }
    }
}

/// The error function, to 1.5e-7 (Abramowitz and Stegun, 7.1.26). Exactly odd, so that a shadow
/// is the same from its left end and from its right one.
fn erf(x: f64) -> f64 {
    let t = 1.0 / (1.0 + 0.327_591_1 * x.abs());
    let series = [
        1.061_405_429,
        -1.453_152_027,
        1.421_413_741,
        -0.284_496_736,
        0.254_829_592,
    ]
    .into_iter()
    .fold(0.0, |sum, term| (sum + term) * t);
    (1.0 - series * (-x * x).exp()).copysign(x)
}

/// One layer of a shape before its colour: the shape in strips, each the product of what it gives
/// to every column and to every row of the bitmap, since a rectangle's blur is one.
struct Blur(Vec<(Vec<f32>, Vec<f32>)>);

impl Blur {
    fn new(layer: &Layer, shape: &Rounded, margins: Margins, (width, height): (i32, i32)) -> Self {
        let [_, _, w, h] = shape.sides;
        let [top_left, top_right, bottom_right, bottom_left] = shape.radii();
        let (top, bottom) = (top_left.max(top_right), bottom_right.max(bottom_left));
        let mut strips = vec![([0.0, w], [top, h - bottom])];
        // Strips much thinner than the blur is wide do not show in it.
        let thickness = (layer.sigma / 4.0).max(1.0);
        let mut corners = |[left, right]: [f64; 2], band: f64, lower: bool| {
            let count = (band / thickness).ceil();
            for at in 0..count as i32 {
                let (from, to) = (
                    f64::from(at) * band / count,
                    (f64::from(at) + 1.0) * band / count,
                );
                let inset = |radius: f64| {
                    let up = (radius - (from + to) / 2.0).max(0.0);
                    radius - (radius * radius - up * up).sqrt()
                };
                let rows = if lower {
                    [h - to, h - from]
                } else {
                    [from, to]
                };
                strips.push(([inset(left), w - inset(right)], rows));
            }
        };
        corners([top_left, top_right], top, false);
        corners([bottom_left, bottom_right], bottom, true);
        let spread = |[from, to]: [f64; 2], length: i32, start: i32| -> Vec<f32> {
            let far = |at: f64| erf(at / (layer.sigma * std::f64::consts::SQRT_2));
            (0..length)
                .map(|at| f64::from(at) + 0.5 - f64::from(start))
                .map(|at| ((far(at - from) - far(at - to)) / 2.0) as f32)
                .collect()
        };
        let down = margins.top.saturating_add(layer.offset);
        Self(
            strips
                .into_iter()
                .filter(|(columns, rows)| columns[0] < columns[1] && rows[0] < rows[1])
                .map(|(columns, rows)| {
                    (
                        spread(columns, width, margins.side),
                        spread(rows, height, down),
                    )
                })
                .collect(),
        )
    }

    /// How much of the layer's colour each pixel of row `y` takes.
    fn row(&self, y: usize, row: &mut [f32]) {
        row.fill(0.0);
        for (columns, rows) in &self.0 {
            // A strip too far from the row to show.
            let Some(share) = rows.get(y).filter(|share| **share > 1e-4) else {
                continue;
            };
            for (sum, column) in row.iter_mut().zip(columns) {
                *sum += share * column;
            }
        }
    }
}

/// The shadow of a rectangle of `size` with corners of `radius` in `layers`, `margins` around it,
/// premultiplied, and empty where the rectangle is.
fn bitmap(
    layers: &[Layer; 2],
    (w, h): (i32, i32),
    radius: [f64; 4],
    margins: Margins,
) -> MemoryRenderBuffer {
    let shape = Rounded {
        sides: [0.0, 0.0, f64::from(w), f64::from(h)],
        radius,
    };
    let (width, height) = bitmap_size((w, h), margins);
    let [near, far] = layers;
    let blurs = [near, far].map(|layer| Blur::new(layer, &shape, margins, (width, height)));
    let [near_blur, far_blur] = &blurs;
    let row = || vec![0.0f32; usize::try_from(width).unwrap_or(0)];
    let (mut near_row, mut far_row) = (row(), row());
    let mut bytes = Vec::with_capacity(bitmap_bytes(width, height));
    for (index, y) in (0..height).enumerate() {
        near_blur.row(index, &mut near_row);
        far_blur.row(index, &mut far_row);
        let down = f64::from(y.saturating_sub(margins.top)) + 0.5;
        for (x, (near_share, far_share)) in (0..width).zip(near_row.iter().zip(&far_row)) {
            let across = f64::from(x.saturating_sub(margins.side)) + 0.5;
            let seen = 1.0 - shape.covers(across, down);
            let [near_red, near_green, near_blue, near_alpha] = near.colour;
            let [far_red, far_green, far_blue, far_alpha] = far.colour;
            let above = f64::from(*near_share) * near_alpha;
            let below = f64::from(*far_share) * far_alpha * (1.0 - above);
            let byte =
                |near: f64, far: f64| ((near * above + far * below) * seen * 255.0).round() as u8;
            bytes.extend([
                byte(near_blue, far_blue),
                byte(near_green, far_green),
                byte(near_red, far_red),
                byte(1.0, 1.0),
            ]);
        }
    }
    MemoryRenderBuffer::from_slice(
        &bytes,
        Fourcc::Argb8888,
        (width, height),
        1,
        Transform::Normal,
        None,
    )
}

/// The size of the bitmap of a rectangle of `size`.
fn bitmap_size((w, h): (i32, i32), margins: Margins) -> (i32, i32) {
    (
        w.saturating_add(margins.side).saturating_add(margins.side),
        h.saturating_add(margins.top).saturating_add(margins.bottom),
    )
}

/// What a bitmap was made for: its level, the mode, the bits of the scale and of the corners'
/// radii, and the size of its rectangle.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    level: Level,
    dark: bool,
    scale: u64,
    radius: [u64; 4],
    size: (i32, i32),
}

struct Made {
    buffer: MemoryRenderBuffer,
    /// No two bitmaps have the same, so a shadow that changes its bitmap is seen to change.
    serial: usize,
    bytes: usize,
    used: Instant,
}

/// The bitmaps, by what they were made for.
#[derive(Default)]
struct Bitmaps {
    made: HashMap<Key, Made>,
    bytes: usize,
    serial: usize,
    /// When the last frame was drawn.
    last: Option<Instant>,
}

impl Bitmaps {
    /// A frame is drawn `now`: what none drew for `UNUSED` before the last one goes.
    fn frame(&mut self, now: Instant) {
        let Some(last) = self.last.replace(now) else {
            return;
        };
        let bytes = &mut self.bytes;
        self.made.retain(|_, made| {
            let kept = last.saturating_duration_since(made.used) <= UNUSED;
            if !kept {
                *bytes = bytes.saturating_sub(made.bytes);
            }
            kept
        });
    }

    /// The bitmap of `key`, made by `make` when it is not kept: `None` when with its `bytes` they
    /// would all take more than `most`.
    fn get(
        &mut self,
        key: Key,
        now: Instant,
        bytes: usize,
        most: usize,
        make: impl FnOnce() -> MemoryRenderBuffer,
    ) -> Option<(MemoryRenderBuffer, usize)> {
        if let Some(made) = self.made.get_mut(&key) {
            made.used = now;
            return Some((made.buffer.clone(), made.serial));
        }
        while self.bytes.saturating_add(bytes) > most {
            let oldest = self
                .made
                .iter()
                .min_by_key(|(_, made)| made.used)
                .filter(|(_, made)| now.saturating_duration_since(made.used) > KEPT)
                .map(|(key, _)| *key);
            let made = self.made.remove(&oldest?)?;
            self.bytes = self.bytes.saturating_sub(made.bytes);
        }
        self.serial = self.serial.wrapping_add(1);
        let made = Made {
            buffer: make(),
            serial: self.serial,
            bytes,
            used: now,
        };
        let shown = (made.buffer.clone(), made.serial);
        self.bytes = self.bytes.saturating_add(bytes);
        self.made.insert(key, made);
        Some(shown)
    }
}

/// The session's bitmaps, and what a frame's shadows have in common.
#[derive(Clone)]
pub struct Shadows {
    bitmaps: Rc<RefCell<Bitmaps>>,
    /// Whether the theme's mode is the dark one.
    dark: bool,
    now: Instant,
}

impl Default for Shadows {
    fn default() -> Self {
        Self {
            bitmaps: Rc::default(),
            dark: false,
            now: Instant::now(),
        }
    }
}

impl Shadows {
    /// No bitmap made, and the room of them all taken, as if by others, or free.
    #[cfg(test)]
    pub(crate) fn empty(&self, taken: bool) {
        let mut bitmaps = self.bitmaps.borrow_mut();
        bitmaps.made.clear();
        bitmaps.bytes = if taken { MOST_BYTES } else { 0 };
    }

    /// For a frame drawn now, in the theme's mode.
    pub fn frame(&self, dark: bool) -> Self {
        let now = Instant::now();
        self.bitmaps.borrow_mut().frame(now);
        Self {
            bitmaps: self.bitmaps.clone(),
            dark,
            now,
        }
    }

    /// The bitmap a shadow of `level` around `shape` is drawn from, at `scale`, with corners of
    /// `radius`, top left, top right, bottom right and bottom left. `None` when there is no room
    /// for one.
    fn made(
        &self,
        level: Level,
        shape: (i32, i32),
        radius: [f64; 4],
        scale: f64,
    ) -> Option<(MemoryRenderBuffer, usize, Cut)> {
        let layers = layers(level, self.dark, scale);
        let margins = Margins::of(&layers);
        let largest = radius.into_iter().fold(0.0, f64::max);
        let corner = largest.ceil() as i32;
        // From here on in, the rows and the columns of the shape's blur are those of its middle.
        let settled = margins
            .side
            .max(margins.bottom)
            .saturating_add(corner)
            .saturating_add(1);
        let most = settled.saturating_mul(2).saturating_add(1);
        let get = |size: (i32, i32), radius: [f64; 4], room: usize| {
            let key = Key {
                level,
                dark: self.dark,
                scale: scale.to_bits(),
                radius: radius.map(f64::to_bits),
                size,
            };
            let (width, height) = bitmap_size(size, margins);
            let bytes = bitmap_bytes(width, height);
            self.bitmaps
                .borrow_mut()
                .get(key, self.now, bytes, room, || {
                    bitmap(&layers, size, radius, margins)
                })
        };
        // At most half the shape, which leaves a middle of a pixel or two.
        let half = |side: i32| side.saturating_sub(1).max(0) / 2;
        let cut = |made: (i32, i32), kept: (i32, i32)| Cut {
            margins,
            shape,
            made,
            kept: (kept.0.min(half(shape.0)), kept.1.min(half(shape.1))),
        };
        let large = (most, most);
        let (width, height) = bitmap_size(large, margins);
        // The bitmaps of one size leave the room of one large one, so that a popup that takes a
        // new size at every frame falls back to it. Large ones of several kinds (level, corners,
        // scale) can still fill the memory: at scale 4 one of a popup takes about 12 MiB, and a
        // third finds no room.
        let room = MOST_BYTES.saturating_sub(bitmap_bytes(width, height));
        let size = (shape.0.min(most), shape.1.min(most));
        if let Some((buffer, serial)) = get(size, radius, room) {
            return Some((buffer, serial, cut(size, (settled, settled))));
        }
        // The large one, with its corners whole: along a side too short for it, it is compressed,
        // and so darker than the shape's own, without a seam.
        let kept = |side: i32| if side < most { corner } else { settled };
        let (buffer, serial) = get(large, radius, MOST_BYTES)?;
        Some((buffer, serial, cut(large, (kept(shape.0), kept(shape.1)))))
    }
}

/// How a bitmap is cut in nine pieces and laid around a shape: its corners, `kept` pixels into
/// the shape, as they are, and what lies between them stretched.
#[derive(Clone, Copy, Debug)]
struct Cut {
    margins: Margins,
    /// The size of the shape, and of the rectangle the bitmap was made for.
    shape: (i32, i32),
    made: (i32, i32),
    kept: (i32, i32),
}

/// A piece of one axis: where it starts and ends in the bitmap, and in the shadow.
type Span = ((i32, i32), (i32, i32));

impl Cut {
    fn spans(before: i32, kept: i32, after: i32, made: i32, shape: i32) -> [Span; 3] {
        let start = before.saturating_add(kept);
        let ends = |side: i32| {
            let end = before.saturating_add(side);
            (end.saturating_sub(kept), end.saturating_add(after))
        };
        let ((from, from_end), (to, to_end)) = (ends(made), ends(shape));
        [
            ((0, start), (0, start)),
            ((start, from), (start, to)),
            ((from, from_end), (to, to_end)),
        ]
    }

    fn columns(&self) -> [Span; 3] {
        let side = self.margins.side;
        Self::spans(side, self.kept.0, side, self.made.0, self.shape.0)
    }

    fn rows(&self) -> [Span; 3] {
        let Margins { top, bottom, .. } = self.margins;
        Self::spans(top, self.kept.1, bottom, self.made.1, self.shape.1)
    }

    /// The part of the shape no corner of `corner` pixels touches, from the shadow's top left:
    /// nothing is drawn there.
    fn inside(&self, corner: i32) -> [Rectangle<i32, Physical>; 2] {
        let ((w, h), Margins { side, top, .. }) = (self.shape, self.margins);
        let within = |x: i32, y: i32| {
            let less = |side: i32, by: i32| side.saturating_sub(by).saturating_sub(by).max(0);
            Rectangle::new(
                (side.saturating_add(x), top.saturating_add(y)).into(),
                (less(w, x), less(h, y)).into(),
            )
        };
        [within(corner, 0), within(0, corner)]
    }
}

/// `rectangle` of an element `from` wide and high as it is drawn at the size `to`: its start and
/// its end each taken to a whole pixel by its own rounding.
fn placed(
    rectangle: Rectangle<i32, Physical>,
    (from, to): (Rectangle<i32, Physical>, Rectangle<i32, Physical>),
    [start, end]: [fn(f64) -> f64; 2],
) -> Rectangle<i32, Physical> {
    let x = |at: i32, round: fn(f64) -> f64| {
        round(f64::from(at) * f64::from(to.size.w) / f64::from(from.size.w)) as i32
    };
    let y = |at: i32, round: fn(f64) -> f64| {
        round(f64::from(at) * f64::from(to.size.h) / f64::from(from.size.h)) as i32
    };
    let far = moved(
        rectangle.loc,
        Point::from((rectangle.size.w, rectangle.size.h)),
    );
    Rectangle::from_extremities(
        (x(rectangle.loc.x, start), y(rectangle.loc.y, start)),
        (x(far.x, end), y(far.y, end)),
    )
}

/// The shadow of one shape on an output. Its id is its surface's, so that two shadows of one
/// bitmap are damaged apart.
pub struct Shadow<R: Renderer> {
    inner: MemoryRenderBufferRenderElement<R>,
    id: Id,
    serial: usize,
    commit: CommitCounter,
    geometry: Rectangle<i32, Physical>,
    cut: Cut,
    /// From the shadow's top left: where the shape lies, and the lines the shadow stays off.
    inside: [Rectangle<i32, Physical>; 2],
    holes: Vec<Rectangle<i32, Physical>>,
}

impl<R: Renderer + ImportMem> Shadow<R>
where
    R::TextureId: Send + Clone + 'static,
{
    /// The shadow of `level` around `shape`, on the output's pixels at `scale`, whose corners
    /// have `radius`, top left, top right, bottom right and bottom left. `id` is the same for as
    /// long as its surface lives. `None` when there is no room for its bitmap.
    pub fn new(
        renderer: &mut R,
        id: Id,
        shadows: &Shadows,
        level: Level,
        (shape, radius): (Rectangle<i32, Physical>, [f64; 4]),
        scale: f64,
    ) -> Result<Option<Self>, R::Error> {
        let size = (shape.size.w, shape.size.h);
        let Some((buffer, serial, cut)) = shadows.made(level, size, radius, scale) else {
            return Ok(None);
        };
        let inner = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::default(),
            &buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        )?;
        let corner = Point::from((cut.margins.side, cut.margins.top));
        let largest = radius.into_iter().fold(0.0, f64::max).ceil() as i32;
        let mut shadow = Self {
            inner,
            id,
            serial,
            commit: CommitCounter::default(),
            geometry: Rectangle::new(
                less(shape.loc, corner),
                bitmap_size(size, cut.margins).into(),
            ),
            cut,
            inside: cut.inside(largest),
            holes: Vec::new(),
        };
        shadow.keep_off(&[], None);
        Ok(Some(shadow))
    }
}

impl<R: Renderer> Shadow<R> {
    /// Leaves out what of `lines`, on the output's pixels, lies under the shadow. False when
    /// they are more than a shadow stays off, or when it lies over `rest`, the rectangle around
    /// other lines, and it must not be drawn.
    pub fn keep_off(
        &mut self,
        lines: &[Rectangle<i32, Physical>],
        rest: Option<Rectangle<i32, Physical>>,
    ) -> bool {
        let under = |line: &Rectangle<i32, Physical>| {
            let line = line.intersection(self.geometry)?;
            let line = Rectangle::new(less(line.loc, self.geometry.loc), line.size);
            let hidden = self.inside.iter().any(|inside| inside.contains_rect(line));
            (!hidden).then_some(line)
        };
        let over_the_rest = rest.as_ref().and_then(under).is_some();
        self.holes = lines
            .iter()
            .filter_map(under)
            .take(MOST_HOLES.saturating_add(1))
            .collect();
        // A line can come into sight with nothing drawn anew where it is, when the client above
        // it takes back its opaque region: the holes are part of what the shadow draws.
        let mut hasher = DefaultHasher::new();
        self.serial.hash(&mut hasher);
        for hole in &self.holes {
            (hole.loc.x, hole.loc.y, hole.size.w, hole.size.h).hash(&mut hasher);
        }
        self.commit = CommitCounter::from(hasher.finish() as usize);
        self.holes.len() <= MOST_HOLES && !over_the_rest
    }
}

impl<R: Renderer> Element for Shadow<R> {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl<R> RenderElement<R> for Shadow<R>
where
    R: Renderer + ImportMem,
    R::TextureId: Texture + 'static,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        _src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        let sizes = (self.geometry, dst);
        // The magnifier rounds a line on the output, and a hole is rounded from the shadow's own
        // corner: a pixel more on every side holds the line either way.
        let more = if dst.size == self.geometry.size { 0 } else { 1 };
        let holes = self.holes.iter().map(|hole| {
            let hole = placed(*hole, sizes, [f64::floor, f64::ceil]);
            crate::marks::grown(hole, more)
        });
        let inside = self
            .inside
            .iter()
            .filter(|inside| !inside.is_empty())
            .map(|inside| placed(*inside, sizes, [f64::ceil, f64::floor]));
        let shown = Rectangle::subtract_rects_many_in_place(damage.to_vec(), inside.chain(holes));
        if shown.is_empty() {
            return Ok(());
        }
        for (from_rows, rows) in self.cut.rows() {
            for (from_columns, columns) in self.cut.columns() {
                let piece = Rectangle::from_extremities((columns.0, rows.0), (columns.1, rows.1));
                let piece = placed(piece, sizes, [f64::round, f64::round]);
                let damage: Vec<_> = shown
                    .iter()
                    .filter_map(|part| part.intersection(piece))
                    .map(|part| Rectangle::new(less(part.loc, piece.loc), part.size))
                    .collect();
                if damage.is_empty() {
                    continue;
                }
                let src = Rectangle::<i32, Buffer>::from_extremities(
                    (from_columns.0, from_rows.0),
                    (from_columns.1, from_rows.1),
                );
                let at = Rectangle::new(moved(dst.loc, piece.loc), piece.size);
                self.inner
                    .draw(frame, src.to_f64(), at, &damage, &[], cache)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(size: i32) -> Key {
        Key {
            level: Level::Float,
            dark: false,
            scale: 1.0f64.to_bits(),
            radius: [0; 4],
            size: (size, size),
        }
    }

    fn pixel() -> MemoryRenderBuffer {
        MemoryRenderBuffer::from_slice(
            &[0; 4],
            Fourcc::Argb8888,
            (1, 1),
            1,
            Transform::Normal,
            None,
        )
    }

    /// The bitmaps stay within their bytes: what was used in the last second is kept, a new one
    /// takes the room of the oldest after it, and none is made past them.
    #[test]
    fn the_bitmaps_stay_within_their_bytes() {
        let mut bitmaps = Bitmaps::default();
        let start = Instant::now();
        let quarter = MOST_BYTES / 4;
        for size in 0..4 {
            assert!(bitmaps
                .get(key(size), start, quarter, MOST_BYTES, pixel)
                .is_some());
        }
        assert!(bitmaps
            .get(key(4), start, quarter, MOST_BYTES, pixel)
            .is_none());
        assert_eq!((bitmaps.made.len(), bitmaps.bytes), (4, MOST_BYTES));
        let later = start + KEPT * 2;
        let kept = |_: ()| -> MemoryRenderBuffer { panic!("it is kept") };
        for size in 1..4 {
            assert!(bitmaps
                .get(key(size), later, quarter, MOST_BYTES, || kept(()))
                .is_some());
        }
        assert!(bitmaps
            .get(key(4), later, quarter, MOST_BYTES, pixel)
            .is_some());
        assert!(!bitmaps.made.contains_key(&key(0)), "the oldest went");
        assert_eq!((bitmaps.made.len(), bitmaps.bytes), (4, MOST_BYTES));
        assert!(bitmaps
            .get(key(5), later, quarter, MOST_BYTES, pixel)
            .is_none());
    }

    /// A bitmap goes once the frames drawn for a while did without it, and stays however long
    /// nothing was drawn.
    #[test]
    fn a_bitmap_no_frame_draws_goes() {
        let shadows = Shadows::default().frame(false);
        let start = shadows.now;
        let bytes = || shadows.bitmaps.borrow().bytes;
        assert!(shadows
            .made(Level::Float, (60, 40), [18.0; 4], 1.0)
            .is_some());
        let taken = bytes();
        assert!(taken > 0);
        shadows.bitmaps.borrow_mut().last = Some(start + UNUSED);
        let _ = shadows.frame(false);
        assert_eq!(bytes(), taken, "nothing was drawn since");
        shadows.bitmaps.borrow_mut().last = Some(start + UNUSED * 2);
        let _ = shadows.frame(false);
        assert_eq!(bytes(), 0, "the frames did without it");
        assert!(shadows.bitmaps.borrow().made.is_empty());
    }

    /// The bytes of the large bitmap of popups at scale 1, with corners of 18.
    fn whole() -> usize {
        let shadows = Shadows::default();
        let made = shadows.made(Level::Float, (9000, 9000), [18.0; 4], 1.0);
        assert!(made.is_some());
        let bytes = shadows.bitmaps.borrow().bytes;
        bytes
    }

    /// Whatever corners the clients show, the bitmaps take no more than their bytes: past them a
    /// shadow has none.
    #[test]
    fn popups_of_many_corners_do_not_fill_the_memory() {
        let shadows = Shadows::default();
        let mut without = 0;
        for radius in 80..85 {
            let made = shadows.made(Level::Float, (9000, 9000), [f64::from(radius); 4], 4.0);
            without += usize::from(made.is_none());
            assert!(shadows.bitmaps.borrow().bytes <= MOST_BYTES, "{radius}");
        }
        assert_eq!(without, 3, "two at the greatest scale have room");
    }

    /// Drawn from the large bitmap for want of room, a shadow is compressed only along the sides
    /// too short for it, and the next frame, which finds that bitmap, draws it the same.
    #[test]
    fn a_long_popup_without_room_is_stretched_as_with_it() {
        let shadows = Shadows::default();
        // The rest of the room, as if taken by others.
        shadows.bitmaps.borrow_mut().bytes = MOST_BYTES - whole();
        let made = |shape: (i32, i32)| {
            let made = shadows.made(Level::Float, shape, [18.0; 4], 1.0);
            let (_, serial, cut) = made.expect("the large one");
            (serial, cut.made, cut.kept)
        };
        let settled = made((800, 800));
        assert_eq!(made((800, 800)), settled, "the next frame");
        let (_, _, menu) = made((200, 800));
        assert_eq!(menu, (18, settled.2 .1), "a menu");
        // Of a popup that the output cuts below.
        shadows.bitmaps.borrow_mut().bytes = MOST_BYTES - whole();
        let cut = [18.0, 18.0, 0.0, 0.0];
        assert!(shadows.made(Level::Float, (200, 40), cut, 1.0).is_some());
        let square = |key: &Key| key.radius == cut.map(f64::to_bits);
        assert!(shadows.bitmaps.borrow().made.keys().any(square), "square");
        let own = Shadows::default().made(Level::Float, (800, 800), [18.0; 4], 1.0);
        assert_eq!(own.expect("its own").2.kept, settled.2, "with room");
    }

    /// A popup that takes a new size at every frame is given bitmaps of its own while there is
    /// room, then the large one, whose room they leave.
    #[test]
    fn a_popup_of_many_sizes_does_not_fill_the_memory() {
        let shadows = Shadows::default();
        let made = |side: i32| {
            shadows
                .made(Level::Float, (side, 40), [18.0; 4], 1.0)
                .expect("a bitmap")
                .2
                .made
        };
        assert_eq!(made(60), (60, 40), "one of its own");
        // The rest of the room but the large one's, as if taken by others.
        shadows.bitmaps.borrow_mut().bytes = MOST_BYTES - whole();
        let large = made(61);
        assert!(
            large.0 > 200 && large.0 == large.1,
            "the large one: {large:?}"
        );
        let bytes = shadows.bitmaps.borrow().bytes;
        for side in 62..90 {
            assert_eq!(made(side), large);
        }
        assert_eq!(shadows.bitmaps.borrow().bytes, bytes, "nothing more");
        assert_eq!(made(60), (60, 40), "the kept one stays");
    }

    /// The error function at a few points of its table.
    #[test]
    fn the_error_function_follows_its_table() {
        for (x, value) in [
            (0.5, 0.520_499_878),
            (1.0, 0.842_700_793),
            (2.0, 0.995_322_265),
        ] {
            assert!((erf(x) - value).abs() < 2e-7, "{x}");
            assert_eq!(erf(-x), -erf(x), "{x}");
        }
    }

    /// The pieces of a shadow cover it once, whatever the size of its shape, and a stretched one
    /// is a pixel of the bitmap.
    #[test]
    fn the_pieces_cover_the_shadow_once() {
        let shadows = Shadows::default();
        for side in [1, 2, 3, 40, 265, 266, 267, 900] {
            let made = shadows.made(Level::Float, (side, side), [18.0; 4], 1.0);
            let (_, _, cut) = made.expect("a bitmap");
            let (width, height) = bitmap_size((side, side), cut.margins);
            for (spans, length) in [(cut.columns(), width), (cut.rows(), height)] {
                let [first, middle, last] = spans.map(|(_, shown)| shown);
                assert_eq!((first.0, last.1), (0, length), "{side}");
                assert_eq!((first.1, middle.1), (middle.0, last.0), "{side}");
                assert!(middle.0 <= middle.1, "{side}");
                let [(first, _), (middle, _), (last, _)] = spans;
                assert_eq!((first.1, middle.1), (middle.0, last.0), "{side}: {cut:?}");
                assert!(middle.1 - middle.0 <= 2, "{side}: {cut:?}");
            }
        }
    }
}
