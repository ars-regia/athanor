//! The reveal key's name plates (`doc_own_stack.md` OS4, decision 31): while Super+Alt+T is
//! held, each window whose client carries a security context shows the name that context gives,
//! drawn by the compositor over the window, never the client's own title. The text is drawn from
//! one font file of the image, `FONT`, which no client and no setting names: skrifa reads its
//! outlines and `Coverage` fills them, as font-rs does, with no shaping.

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

/// The system font of `doc_visual_language.md` VL6, from the image's adwaita-sans-fonts.
const FONT: &str = "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf";
/// Past this the font is not read: the image's file is under 1 MiB.
const FONT_BYTES: u64 = 8 << 20;
/// The most characters of a context's name a plate shows.
pub const NAME_CHARS: usize = 64;
/// The most app ids shown changed that are logged at info, each once; past them, at debug.
const LOGGED_IDS: usize = 256;
/// The text's size in logical pixels, and the bounds of that size in an output's pixels.
const TEXT: f32 = 13.0;
const TEXT_PIXELS: (f32, f32) = (6.0, 96.0);
/// The plate's margin around the text in logical pixels, and its bounds in an output's pixels.
const PAD: f32 = 6.0;
const PAD_PIXELS: (f32, f32) = (1.0, 48.0);
/// The widest plate, in an output's pixels, whatever room the window leaves.
const WIDEST: i32 = 4096;
/// The straight segments an outline's quadratic and cubic curves are cut into.
const QUAD_STEPS: u8 = 8;
const CUBIC_STEPS: u8 = 12;

/// The name a security context gives, as a plate shows it: at most `NAME_CHARS` characters,
/// each one an application id may hold, ASCII letters, digits, `.`, `_` and `-`, kept, and any
/// other shown as U+FFFD, so that no confusable, invisible or reordering character makes one
/// name look like another; a longer name ends in U+FFFD, so that it never reads as the shorter
/// one it starts with. `None` when the name is empty.
pub fn bounded(name: &str) -> Option<String> {
    let long = name.chars().nth(NAME_CHARS).is_some();
    let kept: String = name
        .chars()
        .take(if long {
            NAME_CHARS.saturating_sub(1)
        } else {
            NAME_CHARS
        })
        .chain(long.then_some(char::REPLACEMENT_CHARACTER))
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                char::REPLACEMENT_CHARACTER
            }
        })
        .collect();
    (!kept.is_empty()).then_some(kept)
}

/// Logs that a plate shows `app_id` as `shown`: at info the first time, for the first
/// `LOGGED_IDS` ids, and at debug otherwise, so that a client connecting in a loop does not
/// fill the journal.
pub fn log_changed(app_id: &str, shown: Option<&str>) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let first = SEEN
        .get_or_init(Mutex::default)
        .lock()
        .is_ok_and(|mut seen| newly_seen(&mut seen, app_id));
    if first {
        tracing::info!(
            ?app_id,
            ?shown,
            "a security context's app id is shown changed on its plate"
        );
    } else {
        tracing::debug!(
            ?app_id,
            ?shown,
            "a security context's app id is shown changed on its plate"
        );
    }
}

/// Whether `app_id` is new to `seen`, which keeps at most `LOGGED_IDS`.
fn newly_seen(seen: &mut HashSet<String>, app_id: &str) -> bool {
    seen.len() < LOGGED_IDS && !seen.contains(app_id) && seen.insert(app_id.to_owned())
}

/// The font's bytes, read once; `None`, logged once, when they cannot be.
fn font() -> Option<&'static [u8]> {
    static BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    BYTES
        .get_or_init(|| match read_bounded(Path::new(FONT)) {
            Ok(bytes) => match FontRef::new(&bytes) {
                Ok(_) => Some(bytes),
                Err(error) => {
                    tracing::warn!(%error, font = FONT, "the reveal key's font cannot be parsed: no name is shown");
                    None
                }
            },
            Err(error) => {
                tracing::warn!(%error, font = FONT, "the reveal key's font cannot be read: no name is shown");
                None
            }
        })
        .as_deref()
}

/// `path`'s bytes, refused past `FONT_BYTES`.
fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(FONT_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > FONT_BYTES {
        return Err(io::Error::other(format!("larger than {FONT_BYTES} bytes")));
    }
    Ok(bytes)
}

/// A plate as premultiplied bytes of `Fourcc::Argb8888`, `width` by `height` pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Plate {
    pub bytes: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

/// `name` on a plate for an output at `scale`, cut to `room`, the width and height it may take:
/// white text on black in a white rim, the colours of the border. The glyphs that do not fit are
/// left out. With no name, no font or no glyph that fits, the plate is the rim alone, so that a
/// bordered window never shows what the real prompt shows. `None` only when not even a rim fits.
pub fn plate(name: &str, scale: f64, (widest, tallest): (i32, i32)) -> Option<Plate> {
    let scale = scale as f32;
    let pixels = (TEXT * scale).clamp(TEXT_PIXELS.0, TEXT_PIXELS.1);
    let pad = (PAD * scale).round().clamp(PAD_PIXELS.0, PAD_PIXELS.1);
    let widest = widest.min(WIDEST);
    let font = font().and_then(|bytes| FontRef::new(bytes).ok());
    let line = font.and_then(|font| Line::of(font, name, pixels, widest as f32 - 2.0 * pad));
    // The rim alone is as high as a line and twice as wide.
    let (across, down) = line.as_ref().map_or((2.0 * pixels, 1.25 * pixels), |line| {
        (line.width, line.ascent - line.descent)
    });
    let width = ((across + 2.0 * pad).ceil() as i32).min(widest);
    let height = ((down + 2.0 * pad).ceil() as i32).min(tallest);
    if width < 1 || height < 1 {
        return None;
    }
    let mut coverage = Coverage::new(width, height);
    if let Some(line) = line {
        line.draw(&mut coverage, pad);
    }
    Some(coverage.plate())
}

/// The glyphs of a name laid out on one line, from its left end, and its extent.
struct Line<'a> {
    font: FontRef<'a>,
    size: Size,
    glyphs: Vec<(GlyphId, f32)>,
    width: f32,
    ascent: f32,
    descent: f32,
}

impl<'a> Line<'a> {
    /// The glyphs of `name`'s characters at `pixels`, as many as fit `room`, ending in U+FFFD
    /// when not all do, so that a name cut short never reads as the shorter one it starts with;
    /// `None` when not even that fits.
    fn of(font: FontRef<'a>, name: &str, pixels: f32, room: f32) -> Option<Self> {
        let size = Size::new(pixels);
        let location = LocationRef::default();
        let metrics = font.metrics(size, location);
        let advances = font.glyph_metrics(size, location);
        let charmap = font.charmap();
        let glyph = |c: char| {
            let id = charmap.map(c).unwrap_or(GlyphId::NOTDEF);
            (id, advances.advance_width(id).unwrap_or(0.0).max(0.0))
        };
        let mut glyphs = Vec::new();
        let mut pen = 0.0f32;
        let mut chars = name.chars();
        let mut whole = true;
        for c in chars.by_ref().take(NAME_CHARS) {
            let (id, advance) = glyph(c);
            if pen + advance > room {
                whole = false;
                break;
            }
            glyphs.push((id, pen));
            pen += advance;
        }
        if !whole || chars.next().is_some() {
            let (mark, advance) = glyph(char::REPLACEMENT_CHARACTER);
            while pen + advance > room {
                let (_, at) = glyphs.pop()?;
                pen = at;
            }
            glyphs.push((mark, pen));
            pen += advance;
        }
        (!glyphs.is_empty()).then_some(Self {
            font,
            size,
            glyphs,
            width: pen,
            ascent: metrics.ascent,
            descent: metrics.descent,
        })
    }

    /// Fills the glyphs into `coverage`, `pad` pixels in from its top left corner.
    fn draw(&self, coverage: &mut Coverage, pad: f32) {
        let outlines = self.font.outline_glyphs();
        for (id, x) in &self.glyphs {
            let Some(glyph) = outlines.get(*id) else {
                continue;
            };
            let mut placed = Placed {
                origin: (pad + x, pad + self.ascent),
                coverage,
                start: (0.0, 0.0),
                at: (0.0, 0.0),
            };
            let settings = DrawSettings::unhinted(self.size, LocationRef::default());
            if let Err(error) = glyph.draw(settings, &mut placed) {
                tracing::warn!(%error, "a glyph of a name plate cannot be drawn");
            }
        }
    }
}

/// The signed area each pixel's edges add, accumulated along each row into its coverage: the
/// rasteriser of font-rs, with every write bounded.
struct Coverage {
    width: usize,
    height: usize,
    cells: Vec<f32>,
}

impl Coverage {
    fn new(width: i32, height: i32) -> Self {
        let side = |n: i32| usize::try_from(n).unwrap_or(0);
        let (width, height) = (side(width), side(height));
        // One more cell: a row's last edge may land just past its last pixel.
        let cells = vec![0.0; width.saturating_mul(height).saturating_add(1)];
        Self {
            width,
            height,
            cells,
        }
    }

    fn add(&mut self, cell: usize, area: f32) {
        if let Some(cell) = self.cells.get_mut(cell) {
            *cell += area;
        }
    }

    /// The edge from `from` to `to`, in pixels from the top left, its ends kept to the plate's
    /// columns so that each row's areas still sum to nothing.
    fn line(&mut self, from: (f32, f32), to: (f32, f32)) {
        let right = self.width as f32;
        let kept = |(x, y): (f32, f32)| (x.clamp(0.0, right), y);
        let (from, to) = (kept(from), kept(to));
        if (from.1 - to.1).abs() <= f32::EPSILON || !(from.1.is_finite() && to.1.is_finite()) {
            return;
        }
        let (direction, top, bottom) = if from.1 < to.1 {
            (1.0, from, to)
        } else {
            (-1.0, to, from)
        };
        let dxdy = (bottom.0 - top.0) / (bottom.1 - top.1);
        let mut x = top.0 - top.1.min(0.0) * dxdy;
        let first = top.1.max(0.0) as usize;
        let last = bottom.1.min(self.height as f32).ceil().max(0.0) as usize;
        for row in first..last {
            let y = row as f32;
            let dy = (y + 1.0).min(bottom.1) - y.max(top.1);
            let next = x + dxdy * dy;
            let d = dy * direction;
            let start = row.saturating_mul(self.width);
            let cell = |column: f32| start.saturating_add(column as usize);
            let (left, right) = if x < next { (x, next) } else { (next, x) };
            let (floor, ceil) = (left.floor(), right.ceil());
            if ceil - floor <= 1.0 {
                let middle = 0.5 * (x + next) - floor;
                self.add(cell(floor), d - d * middle);
                self.add(cell(floor + 1.0), d * middle);
            } else {
                let s = (right - left).recip();
                let from_floor = left - floor;
                let a0 = 0.5 * s * (1.0 - from_floor) * (1.0 - from_floor);
                let to_ceil = right - ceil + 1.0;
                let am = 0.5 * s * to_ceil * to_ceil;
                self.add(cell(floor), d * a0);
                if ceil - floor <= 2.0 {
                    self.add(cell(floor + 1.0), d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - from_floor);
                    self.add(cell(floor + 1.0), d * (a1 - a0));
                    let mut column = floor + 2.0;
                    while column < ceil - 1.0 {
                        self.add(cell(column), d * s);
                        column += 1.0;
                    }
                    let a2 = a1 + (ceil - floor - 3.0) * s;
                    self.add(cell(ceil - 1.0), d * (1.0 - a2 - am));
                }
                self.add(cell(ceil), d * am);
            }
            x = next;
        }
    }

    /// The coverage as grey on black, opaque, in a rim of white one pixel wide.
    fn plate(self) -> Plate {
        let pixels = self.width.saturating_mul(self.height);
        let mut bytes = Vec::with_capacity(pixels.saturating_mul(4));
        let mut sum = 0.0f32;
        for (y, row) in self
            .cells
            .chunks(self.width.max(1))
            .take(self.height)
            .enumerate()
        {
            for (x, cell) in row.iter().enumerate() {
                sum += cell;
                let rim = x == 0
                    || y == 0
                    || x.saturating_add(1) == self.width
                    || y.saturating_add(1) == self.height;
                let cover = if rim { 1.0 } else { sum.abs().min(1.0) };
                let grey = (cover * 255.0).round() as u8;
                bytes.extend([grey, grey, grey, 255]);
            }
        }
        let side = |n: usize| i32::try_from(n).unwrap_or(0);
        Plate {
            bytes,
            width: side(self.width),
            height: side(self.height),
        }
    }
}

/// A glyph's outline drawn into `coverage` with its origin at `origin`, in pixels, the font's
/// y axis turned down.
struct Placed<'a> {
    origin: (f32, f32),
    coverage: &'a mut Coverage,
    start: (f32, f32),
    at: (f32, f32),
}

impl Placed<'_> {
    fn point(&self, x: f32, y: f32) -> (f32, f32) {
        (self.origin.0 + x, self.origin.1 - y)
    }

    fn to(&mut self, point: (f32, f32)) {
        self.coverage.line(self.at, point);
        self.at = point;
    }
}

impl OutlinePen for Placed<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.start = self.point(x, y);
        self.at = self.start;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let point = self.point(x, y);
        self.to(point);
    }

    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        let (from, control, end) = (self.at, self.point(cx0, cy0), self.point(x, y));
        for step in 1..=QUAD_STEPS {
            let t = f32::from(step) / f32::from(QUAD_STEPS);
            let u = 1.0 - t;
            let along = |a: f32, b: f32, c: f32| u * u * a + 2.0 * u * t * b + t * t * c;
            self.to((
                along(from.0, control.0, end.0),
                along(from.1, control.1, end.1),
            ));
        }
    }

    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        let (from, first, second, end) = (
            self.at,
            self.point(cx0, cy0),
            self.point(cx1, cy1),
            self.point(x, y),
        );
        for step in 1..=CUBIC_STEPS {
            let t = f32::from(step) / f32::from(CUBIC_STEPS);
            let u = 1.0 - t;
            let along = |a: f32, b: f32, c: f32, d: f32| {
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            self.to((
                along(from.0, first.0, second.0, end.0),
                along(from.1, first.1, second.1, end.1),
            ));
        }
    }

    fn close(&mut self) {
        let start = self.start;
        self.to(start);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The grey of pixel (`x`, `y`) of `plate`.
    fn grey(plate: &Plate, x: i32, y: i32) -> u8 {
        let at = usize::try_from(y * plate.width + x).expect("inside") * 4;
        plate.bytes[at]
    }

    /// A square's inside is covered whole and its outside not at all, a half-covered column by
    /// half: the fill keeps each row's sum, whichever way the edges run.
    #[test]
    fn a_square_is_filled_and_nothing_past_it() {
        for clockwise in [false, true] {
            let mut coverage = Coverage::new(10, 10);
            let corners = [(2.0, 2.0), (6.5, 2.0), (6.5, 7.0), (2.0, 7.0)];
            let order: Vec<_> = if clockwise {
                corners.iter().rev().copied().collect()
            } else {
                corners.to_vec()
            };
            for (from, to) in order.iter().zip(order.iter().cycle().skip(1)) {
                coverage.line(*from, *to);
            }
            let plate = coverage.plate();
            assert_eq!(grey(&plate, 3, 4), 255, "inside");
            assert_eq!(grey(&plate, 7, 4), 0, "outside, right");
            assert_eq!(grey(&plate, 1, 4), 0, "outside, left");
            assert_eq!(grey(&plate, 4, 8), 0, "outside, below");
            assert_eq!(grey(&plate, 6, 4), 128, "the half-covered column");
        }
    }

    /// An outline past the plate's sides is kept to them, and one above or below it is left
    /// out, with no write outside the plate.
    #[test]
    fn an_outline_past_the_plate_writes_nothing_outside_it() {
        let mut coverage = Coverage::new(4, 4);
        let corners = [(-50.0, -50.0), (90.0, -50.0), (90.0, 90.0), (-50.0, 90.0)];
        for (from, to) in corners.iter().zip(corners.iter().cycle().skip(1)) {
            coverage.line(*from, *to);
        }
        coverage.line((0.0, f32::NAN), (1.0, 2.0));
        let plate = coverage.plate();
        assert_eq!(plate.bytes.len(), 4 * 4 * 4);
        assert_eq!(grey(&plate, 1, 1), 255, "covered whole");
    }

    /// The name is bounded: control and formatting characters go, at most `NAME_CHARS` stay,
    /// and a name with nothing visible is none.
    #[test]
    fn a_name_is_bounded() {
        assert_eq!(
            bounded("org.example.App").as_deref(),
            Some("org.example.App")
        );
        assert_eq!(
            bounded("org.\u{202e}ppA\u{200b}.x\n").as_deref(),
            Some("org.\u{fffd}ppA\u{fffd}.x\u{fffd}")
        );
        // Cyrillic і, a soft hyphen, a variation selector, a tag and a combining mark.
        for forged in [
            "org.gnome.Sett\u{0456}ngs",
            "org.gnome.Sett\u{00ad}ings",
            "org.gnome.Settings\u{fe0f}",
            "org.gnome.Settings\u{e0041}",
            "org.gnome.Settin\u{0301}gs",
        ] {
            let shown = bounded(forged).expect("a name");
            assert_ne!(shown, "org.gnome.Settings", "{forged:?}");
            assert!(shown.contains('\u{fffd}'), "{forged:?}");
        }
        let long = "é".repeat(NAME_CHARS + 10);
        assert_eq!(
            bounded(&long).map(|name| name.chars().count()),
            Some(NAME_CHARS)
        );
        // A name past the limit ends in the mark; one at the limit is whole.
        let at_limit = "a".repeat(NAME_CHARS);
        assert_eq!(bounded(&at_limit), Some(at_limit.clone()));
        let past = bounded(&format!("{at_limit}b")).expect("a name");
        assert_eq!(past.chars().count(), NAME_CHARS);
        assert!(past.ends_with('\u{fffd}'), "{past:?}");
        assert_eq!(bounded(""), None);
    }

    /// How many pixels of `plate` are lit beyond its rim.
    fn lit(plate: &Plate) -> usize {
        let all = plate.bytes.chunks(4).filter(|pixel| pixel[0] > 0).count();
        all - (2 * (plate.width + plate.height) - 4) as usize
    }

    /// The image's font draws a name: a white rim, a black inside and white text, cut to the room
    /// it is given. Fails, not skips, without the font.
    #[test]
    fn a_plate_draws_a_name_within_its_room() {
        let plate = plate("org.example.App", 1.0, (400, 400)).expect("the image's font");
        assert!(plate.width <= 400 && plate.height > 0);
        assert_eq!(plate.bytes.len(), (plate.width * plate.height * 4) as usize);
        assert_eq!(grey(&plate, 0, 0), 255, "the rim");
        assert_eq!(grey(&plate, 2, 2), 0, "the inside");
        assert!(lit(&plate) > 0, "the text is drawn");
        let narrow = super::plate("org.example.App", 1.0, (60, 400)).expect("a glyph fits");
        assert!(narrow.width <= 60 && narrow.width < plate.width);
        let low = super::plate("org.example.App", 1.0, (400, 10)).expect("cut");
        assert_eq!(
            (low.width, low.height),
            (plate.width, 10),
            "cut to the room's height"
        );
        assert_ne!(
            super::plate("Fake prompt", 1.0, (400, 400)),
            Some(plate),
            "another name draws another plate"
        );
        let huge = super::plate("W", 1000.0, (i32::MAX, i32::MAX)).expect("a glyph fits");
        assert!(
            huge.width <= WIDEST && huge.height < 400,
            "the size is bounded"
        );
    }

    /// Each id is new once, and no more than `LOGGED_IDS` are kept.
    #[test]
    fn a_changed_id_is_logged_once_and_the_ids_kept_are_bounded() {
        let mut seen = HashSet::new();
        assert!(newly_seen(&mut seen, "org.example.\u{fffd}"));
        assert!(!newly_seen(&mut seen, "org.example.\u{fffd}"), "once");
        for n in 1..LOGGED_IDS {
            assert!(newly_seen(&mut seen, &n.to_string()));
        }
        assert!(!newly_seen(&mut seen, "past the bound"));
        assert_eq!(seen.len(), LOGGED_IDS);
    }

    /// A name cut by its room ends in the mark: it never draws the plate of the shorter name it
    /// starts with.
    #[test]
    fn a_name_cut_short_is_marked() {
        let prefix = plate("org.athanor.PolkitAgent", 1.0, (400, 400)).expect("the image's font");
        let cut = plate("org.athanor.PolkitAgent.Evil", 1.0, (prefix.width, 400)).expect("cut");
        assert!(cut.width <= prefix.width);
        assert_ne!(cut, prefix, "not the shorter name's plate");
        let whole = plate("org.athanor.PolkitAgent.Evil", 1.0, (400, 400)).expect("whole");
        assert!(whole.width > prefix.width, "the whole name, given the room");
    }

    /// With no name, or no room for one glyph, the plate is its rim alone, never nothing: a
    /// bordered window shows it. Only a room too small for a rim has none.
    #[test]
    fn a_plate_without_a_name_is_its_rim() {
        for (name, room) in [("", (400, 400)), ("org.example.App", (10, 400))] {
            let plate = plate(name, 1.0, room).expect("a rim");
            assert_eq!(grey(&plate, 0, 0), 255, "the rim of {name:?}");
            assert_eq!(lit(&plate), 0, "nothing inside it");
        }
        let thin = plate("org.example.App", 1.0, (2, 400)).expect("a rim as thin as the room");
        assert_eq!(thin.width, 2);
        assert!(thin.bytes.chunks(4).all(|pixel| pixel[0] == 255), "all rim");
        assert_eq!(plate("org.example.App", 1.0, (0, 400)), None);
    }
}
