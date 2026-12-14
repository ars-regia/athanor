//! [`Kind::Arrangement`]: the outputs of a display drawn as rectangles in proportion, for the
//! arrangement of the Displays page (doc_settings.md SL7, SE12). Each output is a
//! [`Kind::Output`], a stop of the focus that reads as a button named by its label (the number
//! Identify shows) and described by where it lies against the outputs it touches, in the words
//! the application gives ([`ArrangementText`]). Focusing or activating an output raises
//! [`Event::Selected`] for it.
//!
//! The pointer drags an output, which at the release goes edge to edge with another, sharing a
//! stretch of edge, its start, centre or end aligned with the other's when it is dropped within
//! [`Ui::DRAG_THRESHOLD`] of that alignment. An arrow moves the focused output along the edge of
//! the output it lies beside, a tenth of its own side at a time, stopping at each alignment and
//! turning past the corner onto the next side; away from that output it goes past the next
//! output on that side; toward it, it stays. A move that would overlap two outputs, or leave
//! them in two groups that do not touch, goes to the nearest position that does neither, or
//! does not happen. The arrangement is physical: it never mirrors. A move raises
//! [`Event::Changed`] for the arrangement, whose positions [`Ui::output_positions`] reads, the
//! least x and the least y at 0, and announces the moved output's new place.

use super::{Event, Key, Kind, Priority, Rect, Ui, WidgetId};

/// How far from the origin an output's corner may lie, on either axis: athanor-sulphur's
/// bound for a configured position (`output_management.rs#REACH`), 2^24.
const REACH: f64 = 16_777_216.0;
/// The arrangement's natural height, in lines of the theme's font size.
pub(super) const LINES: f32 = 12.0;
/// The room each rectangle leaves on every side, in logical pixels, so that two outputs that
/// touch are drawn apart and the focus ring shows between them.
const INSET: f32 = 2.0;
/// The most moves an arrow tries along its path for one that is allowed.
const PATH: usize = 64;

/// An output as the application gives it to [`Ui::output_arrangement`]: its label and where it
/// lies, in the compositor's logical pixels, its size after its scale and rotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRect {
    /// What the rectangle shows and assistive technologies read: the number Identify shows.
    pub label: String,
    /// The left edge.
    pub x: i32,
    /// The top edge.
    pub y: i32,
    /// The width, above 0.
    pub width: i32,
    /// The height, above 0.
    pub height: i32,
}

/// The words an arrangement describes its outputs with, in the application's language.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArrangementText {
    /// Where an output lies against another it touches, `{}` standing for the other's label:
    /// left of it, right of it, above it and below it.
    pub sides: [String; 4],
    /// What follows "left of" or "right of" when the two are aligned: at their tops, at their
    /// centres and at their bottoms.
    pub beside: [String; 3],
    /// What follows "above" or "below" when the two are aligned: at their left edges, at their
    /// centres and at their right edges.
    pub stacked: [String; 3],
    /// What separates two relations of one output.
    pub join: String,
    /// What is announced when an arrow or a drop cannot move the output: nowhere it may go.
    pub refused: String,
}

/// An output's place, in logical pixels of the compositor. Every value is a whole number within
/// twice [`REACH`], which an `f64` holds exactly, and so do their sums and halves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spot {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn other(self) -> Axis {
        match self {
            Axis::X => Axis::Y,
            Axis::Y => Axis::X,
        }
    }
}

/// Where an output lies against another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Above,
    Below,
}

/// An arrow: its axis, and whether it goes toward greater coordinates (right or down).
#[derive(Clone, Copy, Debug)]
struct Dir {
    axis: Axis,
    forward: bool,
}

impl Dir {
    /// The side an output lies on when the arrow points at it.
    fn ahead(self) -> Side {
        match (self.axis, self.forward) {
            (Axis::X, true) => Side::Right,
            (Axis::X, false) => Side::Left,
            (Axis::Y, true) => Side::Below,
            (Axis::Y, false) => Side::Above,
        }
    }
}

impl Spot {
    fn right(self) -> f64 {
        self.x + self.w
    }

    fn bottom(self) -> f64 {
        self.y + self.h
    }

    /// The position and the length along `axis`.
    fn along(self, axis: Axis) -> (f64, f64) {
        match axis {
            Axis::X => (self.x, self.w),
            Axis::Y => (self.y, self.h),
        }
    }

    /// The spot at `at` along `axis`.
    fn at(self, axis: Axis, at: f64) -> Spot {
        match axis {
            Axis::X => Spot { x: at, ..self },
            Axis::Y => Spot { y: at, ..self },
        }
    }
}

/// The output `o` as a spot, unless its size is not above 0 or a corner lies past [`REACH`].
fn spot(o: &OutputRect) -> Option<Spot> {
    let (x, y, w, h) = (
        f64::from(o.x),
        f64::from(o.y),
        f64::from(o.width),
        f64::from(o.height),
    );
    let within = |v: f64| v.abs() <= REACH;
    (w > 0.0 && h > 0.0 && [x, y, x + w, y + h].into_iter().all(within)).then_some(Spot {
        x,
        y,
        w,
        h,
    })
}

/// Whether the two share an area.
fn overlap(a: Spot, b: Spot) -> bool {
    a.x < b.right() && b.x < a.right() && a.y < b.bottom() && b.y < a.bottom()
}

/// Where `a` lies against `b`, if the two share a stretch of edge: a corner alone is not one,
/// since the pointer cannot cross it.
fn side(a: Spot, b: Spot) -> Option<Side> {
    let rows = a.y.max(b.y) < a.bottom().min(b.bottom());
    let columns = a.x.max(b.x) < a.right().min(b.right());
    if rows && a.right() == b.x {
        Some(Side::Left)
    } else if rows && b.right() == a.x {
        Some(Side::Right)
    } else if columns && a.bottom() == b.y {
        Some(Side::Above)
    } else if columns && b.bottom() == a.y {
        Some(Side::Below)
    } else {
        None
    }
}

/// How far `spots` are from an arrangement an output may be in: the pairs that overlap, and the
/// groups of spots that reach one another through spots that touch or overlap.
fn faults(spots: &[Spot]) -> (usize, usize) {
    let overlapping = spots
        .iter()
        .enumerate()
        .map(|(i, &a)| {
            spots
                .iter()
                .skip(i.saturating_add(1))
                .filter(|&&b| overlap(a, b))
                .count()
        })
        .fold(0usize, usize::saturating_add);
    let mut reached = vec![false; spots.len()];
    let mut groups = 0usize;
    for start in 0..spots.len() {
        if reached.get(start).is_none_or(|&seen| seen) {
            continue;
        }
        groups = groups.saturating_add(1);
        let mut next = vec![start];
        if let Some(seen) = reached.get_mut(start) {
            *seen = true;
        }
        while let Some(i) = next.pop() {
            let Some(&a) = spots.get(i) else {
                continue;
            };
            for (j, &b) in spots.iter().enumerate() {
                if let Some(seen) = reached.get_mut(j).filter(|seen| !**seen) {
                    if side(a, b).is_some() || overlap(a, b) {
                        *seen = true;
                        next.push(j);
                    }
                }
            }
        }
    }
    (overlapping, groups)
}

/// Whether no two spots overlap and every spot reaches every other through spots that touch.
fn valid(spots: &[Spot]) -> bool {
    faults(spots) == (0, spots.len().min(1))
}

/// Whether the outputs may go from `before` to `after`: within [`REACH`] of the origin once
/// normalised, and valid, or, from an arrangement given with overlaps or apart, no worse in
/// either; so a move never overlaps or splits outputs, and one given so is not stuck.
fn allowed(before: &[Spot], after: &[Spot]) -> bool {
    let extent = |lo: fn(&Spot) -> f64, hi: fn(&Spot) -> f64| {
        let least = after.iter().map(lo).fold(f64::INFINITY, f64::min);
        let most = after.iter().map(hi).fold(f64::NEG_INFINITY, f64::max);
        most - least
    };
    if extent(|s| s.x, |s| s.right()) > REACH || extent(|s| s.y, |s| s.bottom()) > REACH {
        return false;
    }
    let ((was_over, was_apart), (over, apart)) = (faults(before), faults(after));
    valid(after) || (over <= was_over && apart <= was_apart)
}

/// The spots moved together so that the least x and the least y are 0.
fn normalised(spots: &[Spot]) -> Vec<Spot> {
    let x = spots.iter().map(|s| s.x).fold(f64::INFINITY, f64::min);
    let y = spots.iter().map(|s| s.y).fold(f64::INFINITY, f64::min);
    spots
        .iter()
        .map(|s| Spot {
            x: s.x - x,
            y: s.y - y,
            ..*s
        })
        .collect()
}

/// `spots` with the one at `i` replaced by `s`.
fn with(spots: &[Spot], i: usize, s: Spot) -> Vec<Spot> {
    let mut now = spots.to_vec();
    if let Some(at) = now.get_mut(i) {
        *at = s;
    }
    now
}

/// The positions along an edge of `b` where `a`, of `len` along it, is aligned with `b`: at
/// their starts, at their centres (rounded down to a whole pixel) and at their ends.
fn alignments(b: Spot, axis: Axis, len: f64) -> [f64; 3] {
    let (q, m) = b.along(axis);
    [q, (q + (m - len) / 2.0).floor(), q + m - len]
}

/// The range an arrow slides `a`, of `len`, along an edge of `b`: between the alignment at the
/// starts and the one at the ends, the corners of the longer of the two.
fn slide_range(b: Spot, axis: Axis, len: f64) -> (f64, f64) {
    let (q, m) = b.along(axis);
    (q.min(q + m - len), q.max(q + m - len))
}

/// `a` put past `b` on the side ahead of `dir`, at the start edges along the other axis.
fn turn(a: Spot, b: Spot, dir: Dir) -> Spot {
    match (dir.axis, dir.forward) {
        (Axis::X, true) => Spot {
            x: b.right(),
            y: b.y,
            ..a
        },
        (Axis::X, false) => Spot {
            x: b.x - a.w,
            y: b.y,
            ..a
        },
        (Axis::Y, true) => Spot {
            x: b.x,
            y: b.bottom(),
            ..a
        },
        (Axis::Y, false) => Spot {
            x: b.x,
            y: b.y - a.h,
            ..a
        },
    }
}

/// `a` moved along the edge of `b` it lies beside, by an arrow along that edge.
fn slide(a: Spot, b: Spot, dir: Dir) -> Spot {
    let (pos, len) = a.along(dir.axis);
    let (lo, hi) = slide_range(b, dir.axis, len);
    let stops = alignments(b, dir.axis, len);
    let step = (len / 10.0).round().max(1.0);
    if dir.forward {
        if pos >= hi {
            return turn(a, b, dir);
        }
        let stop = stops.into_iter().filter(|&s| s > pos).fold(hi, f64::min);
        a.at(dir.axis, (pos + step).min(stop))
    } else {
        if pos <= lo {
            return turn(a, b, dir);
        }
        let stop = stops.into_iter().filter(|&s| s < pos).fold(lo, f64::max);
        a.at(dir.axis, (pos - step).max(stop))
    }
}

/// `a` put past `c` on the side ahead of `dir`, its place along `c`'s edge kept within the
/// range an arrow slides it there.
fn past(a: Spot, c: Spot, dir: Dir) -> Spot {
    let across = dir.axis.other();
    let (lo, hi) = slide_range(c, across, a.along(across).1);
    let a = a.at(across, a.along(across).0.clamp(lo, hi));
    let at = match (dir.axis, dir.forward) {
        (Axis::X, true) => c.right(),
        (Axis::X, false) => c.x - a.w,
        (Axis::Y, true) => c.bottom(),
        (Axis::Y, false) => c.y - a.h,
    };
    a.at(dir.axis, at)
}

/// Where one press of `dir` takes the output at `i`, allowed or not; `None` where it stays.
fn step(spots: &[Spot], i: usize, dir: Dir) -> Option<Spot> {
    let a = *spots.get(i)?;
    let others = || {
        spots
            .iter()
            .enumerate()
            .filter(move |&(j, _)| j != i)
            .map(|(_, &s)| s)
    };
    // Toward an output it touches, it stays.
    if others().any(|b| side(b, a) == Some(dir.ahead())) {
        return None;
    }
    // Along the edge of the first output it lies beside.
    let beside = others().find(|&b| match side(b, a) {
        Some(Side::Above | Side::Below) => dir.axis == Axis::X,
        Some(Side::Left | Side::Right) => dir.axis == Axis::Y,
        None => false,
    });
    if let Some(b) = beside {
        return Some(slide(a, b, dir));
    }
    // Away from the outputs it touches: past the nearest output on the side ahead.
    let (pos, len) = a.along(dir.axis);
    let ahead = |c: &Spot| {
        let (q, m) = c.along(dir.axis);
        if dir.forward {
            q >= pos + len
        } else {
            q + m <= pos
        }
    };
    let near = |c: &Spot| {
        let (q, m) = c.along(dir.axis);
        if dir.forward {
            q
        } else {
            -(q + m)
        }
    };
    let c = others()
        .filter(ahead)
        .min_by(|c, d| near(c).total_cmp(&near(d)))?;
    Some(past(a, c, dir))
}

/// The arrangement after `dir` moves the output at `i`, normalised: the first position along
/// the path of its presses that is allowed; `None` where none is.
fn arrow(spots: &[Spot], i: usize, dir: Dir) -> Option<Vec<Spot>> {
    let mut now = spots.to_vec();
    for _ in 0..PATH {
        let next = step(&now, i, dir)?;
        now = with(&now, i, next);
        if now == spots {
            return None;
        }
        if allowed(spots, &now) {
            return Some(normalised(&now));
        }
    }
    None
}

/// The arrangement after the output at `i` is dropped with its corner at (`x`, `y`), normalised:
/// at the allowed position nearest the drop that shares an edge with another output, aligned
/// with it where the drop is within `snap` of an alignment; `None` where no position is
/// allowed.
fn dropped(spots: &[Spot], i: usize, x: f64, y: f64, snap: f64) -> Option<Vec<Spot>> {
    let a = *spots.get(i)?;
    let mut best: Option<(f64, Spot)> = None;
    let others = spots
        .iter()
        .enumerate()
        .filter(|&(j, _)| j != i)
        .map(|(_, &s)| s);
    for b in others.clone() {
        for (axis, across) in [
            (Axis::Y, b.x - a.w),
            (Axis::Y, b.right()),
            (Axis::X, b.y - a.h),
            (Axis::X, b.bottom()),
        ] {
            let len = a.along(axis).1;
            let (q, m) = b.along(axis);
            // At least a logical pixel of shared edge.
            let (first, last) = (q - len + 1.0, q + m - 1.0);
            let stops = alignments(b, axis, len);
            let dropped = match axis {
                Axis::X => x,
                Axis::Y => y,
            }
            .round()
            .clamp(first, last);
            let snapped = stops
                .into_iter()
                .filter(|s| (s - dropped).abs() <= snap)
                .min_by(|s, t| (s - dropped).abs().total_cmp(&(t - dropped).abs()))
                .unwrap_or(dropped);
            // The other places worth trying when that one is not allowed: the alignments, the
            // corners, and beside each other output along the edge.
            let mut tries = vec![snapped];
            tries.extend(stops);
            tries.extend([first, last]);
            for c in others.clone() {
                let (r, n) = c.along(axis);
                tries.extend([r - len, r + n]);
            }
            for along in tries.into_iter().filter(|v| (first..=last).contains(v)) {
                let s = a.at(axis.other(), across).at(axis, along);
                if !allowed(spots, &with(spots, i, s)) {
                    continue;
                }
                let d = (s.x - x).powi(2) + (s.y - y).powi(2);
                if best.is_none_or(|(e, _)| d < e) {
                    best = Some((d, s));
                }
            }
        }
    }
    let (_, s) = best?;
    Some(normalised(&with(spots, i, s)))
}

/// Where the output at `i` lies against each output it touches, in `text`'s words.
fn relations(spots: &[Spot], labels: &[&str], text: &ArrangementText, i: usize) -> String {
    let Some(&a) = spots.get(i) else {
        return String::new();
    };
    let [left, right, above, below] = &text.sides;
    let found: Vec<String> = spots
        .iter()
        .zip(labels)
        .enumerate()
        .filter(|&(j, _)| j != i)
        .filter_map(|(_, (&b, label))| {
            let side = side(a, b)?;
            let (phrase, words, axis) = match side {
                Side::Left => (left, &text.beside, Axis::Y),
                Side::Right => (right, &text.beside, Axis::Y),
                Side::Above => (above, &text.stacked, Axis::X),
                Side::Below => (below, &text.stacked, Axis::X),
            };
            let [start, centre, end] = words;
            // As the arrows stop: a centre half a pixel off, of an odd difference, is centred.
            let p = a.along(axis).0;
            let [at_start, at_centre, at_end] = alignments(b, axis, a.along(axis).1);
            let aligned = if p == at_start {
                start.as_str()
            } else if p == at_centre {
                centre.as_str()
            } else if p == at_end {
                end.as_str()
            } else {
                ""
            };
            Some(format!("{}{aligned}", phrase.replacen("{}", label, 1)))
        })
        .collect();
    found.join(&text.join)
}

/// The state of a [`Kind::Arrangement`]: its name, its words, where its outputs lie, the scale
/// its last place drew them at, and the drag in progress. Add one with
/// [`Ui::output_arrangement`].
#[derive(Clone, Debug, PartialEq)]
pub struct Arrangement {
    pub(crate) name: String,
    text: ArrangementText,
    spots: Vec<Spot>,
    view: Option<View>,
    drag: Option<Drag>,
}

/// How a place draws the outputs: the logical pixels of the widget for one of the compositor,
/// and where the corner of their bounding box lies, from the widget's corner.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    scale: f64,
    dx: f64,
    dy: f64,
    ox: f64,
    oy: f64,
}

impl View {
    /// The view that fits `spots`, centred, in `area`, `pad` inside its edges, with room on
    /// every side for the largest output, so that a drag can put any output past any edge.
    fn fit(spots: &[Spot], area: Rect, pad: f32) -> View {
        let left = spots.iter().map(|s| s.x).fold(f64::INFINITY, f64::min);
        let top = spots.iter().map(|s| s.y).fold(f64::INFINITY, f64::min);
        let right = spots
            .iter()
            .map(|s| s.right())
            .fold(f64::NEG_INFINITY, f64::max);
        let bottom = spots
            .iter()
            .map(|s| s.bottom())
            .fold(f64::NEG_INFINITY, f64::max);
        let (w, h) = ((right - left).max(1.0), (bottom - top).max(1.0));
        let (aw, ah) = (
            f64::from(area.w - 2.0 * pad).max(1.0),
            f64::from(area.h - 2.0 * pad).max(1.0),
        );
        let room_w = spots.iter().map(|s| s.w).fold(0.0, f64::max);
        let room_h = spots.iter().map(|s| s.h).fold(0.0, f64::max);
        let scale = (aw / (w + 2.0 * room_w)).min(ah / (h + 2.0 * room_h));
        View {
            scale,
            dx: (f64::from(area.w) - w * scale) / 2.0,
            dy: (f64::from(area.h) - h * scale) / 2.0,
            ox: left,
            oy: top,
        }
    }

    /// Where `s` is drawn in `area`.
    fn rect(self, area: Rect, s: Spot) -> Rect {
        let x = f64::from(area.x) + self.dx + (s.x - self.ox) * self.scale;
        let y = f64::from(area.y) + self.dy + (s.y - self.oy) * self.scale;
        Rect {
            x: x as f32 + INSET,
            y: y as f32 + INSET,
            w: (s.w * self.scale) as f32 - 2.0 * INSET,
            h: (s.h * self.scale) as f32 - 2.0 * INSET,
        }
        .at_least_one()
    }

    /// The corner of the output drawn at `r` in `area`, in the compositor's pixels.
    fn corner(self, area: Rect, r: Rect) -> (f64, f64) {
        let x = f64::from(r.x - INSET - area.x) - self.dx;
        let y = f64::from(r.y - INSET - area.y) - self.dy;
        (self.ox + x / self.scale, self.oy + y / self.scale)
    }
}

impl Rect {
    /// The rectangle at least a logical pixel wide and high.
    fn at_least_one(self) -> Rect {
        Rect {
            w: self.w.max(1.0),
            h: self.h.max(1.0),
            ..self
        }
    }
}

/// A drag of an output: which, where it was drawn when it started, and where it is drawn now.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Drag {
    output: usize,
    from: Rect,
    to: Rect,
}

impl Ui {
    /// Adds an arrangement of `outputs`, named `name` for assistive technologies, which
    /// describes each output against the others in `text`'s words (doc_settings.md SL7). It
    /// fills the width of its column. `None`, and nothing added, when an output's size is not
    /// above 0 or one of its corners lies more than 2^24 logical pixels from the origin, as
    /// athanor-sulphur refuses; or when there is no output.
    pub fn output_arrangement(
        &mut self,
        parent: WidgetId,
        name: &str,
        outputs: &[OutputRect],
        text: &ArrangementText,
    ) -> Option<WidgetId> {
        let spots = outputs.iter().map(spot).collect::<Option<Vec<_>>>()?;
        if spots.is_empty() {
            return None;
        }
        let id = self.add(
            parent,
            Kind::Arrangement(Box::new(Arrangement {
                name: name.to_owned(),
                text: text.clone(),
                spots,
                view: None,
                drag: None,
            })),
        );
        for output in outputs {
            self.add(id, Kind::Output(output.label.clone()));
        }
        self.describe(id);
        Some(id)
    }

    /// Where the outputs of arrangement `id` lie, in the order they were given, the least x and
    /// the least y at 0 once one has moved; empty for any other widget.
    pub fn output_positions(&self, id: WidgetId) -> Vec<(i32, i32)> {
        // Whole numbers within twice the reach, which an i32 holds.
        self.arrangement(id).map_or_else(Vec::new, |a| {
            a.spots.iter().map(|s| (s.x as i32, s.y as i32)).collect()
        })
    }

    fn arrangement(&self, id: WidgetId) -> Option<&Arrangement> {
        match &self.widgets.get(id)?.kind {
            Kind::Arrangement(a) => Some(a),
            _ => None,
        }
    }

    fn arrangement_mut(&mut self, id: WidgetId) -> Option<&mut Arrangement> {
        match &mut self.widgets.get_mut(id)?.kind {
            Kind::Arrangement(a) => Some(a),
            _ => None,
        }
    }

    /// The arrangement output `id` belongs to, and its index among the outputs.
    pub(crate) fn arrangement_of(&self, id: WidgetId) -> Option<(WidgetId, usize)> {
        let widget = self.widgets.get(id)?;
        if !matches!(widget.kind, Kind::Output(_)) {
            return None;
        }
        let parent = widget.parent?;
        self.arrangement(parent)?;
        let at = self
            .widgets
            .get(parent)?
            .children
            .iter()
            .position(|&c| c == id)?;
        Some((parent, at))
    }

    /// Writes each output's relations to the others as its description.
    fn describe(&mut self, id: WidgetId) {
        let Some(widget) = self.widgets.get(id) else {
            return;
        };
        let children = widget.children.clone();
        let Some(a) = self.arrangement(id) else {
            return;
        };
        let labels: Vec<&str> = children
            .iter()
            .map(|&c| match self.widgets.get(c).map(|w| &w.kind) {
                Some(Kind::Output(label)) => label.as_str(),
                _ => "",
            })
            .collect();
        let texts: Vec<String> = (0..children.len())
            .map(|i| relations(&a.spots, &labels, &a.text, i))
            .collect();
        for (child, text) in children.into_iter().zip(texts) {
            if let Some(w) = self.widgets.get_mut(child) {
                w.description = (!text.is_empty()).then_some(text);
            }
        }
    }

    /// Takes `spots` as arrangement `id`'s, after a move of its output at `i`: describes the
    /// outputs again and announces where that one lies now. `None` when nothing moved.
    fn commit_move(&mut self, id: WidgetId, i: usize, spots: Vec<Spot>) -> Option<Event> {
        let a = self.arrangement_mut(id)?;
        if a.spots == spots {
            return None;
        }
        a.spots = spots;
        self.describe(id);
        let output = self.widgets.get(id)?.children.get(i).copied()?;
        if let Some(text) = self.widgets.get(output)?.description.clone() {
            self.announce(&text, Priority::Polite);
        }
        Some(Event::Changed(id))
    }

    /// Places the outputs of arrangement `id` in proportion in its rect, centred, and a dragged
    /// one where the pointer holds it. The scale stays the one the drag started at.
    pub(super) fn place_arrangement(&mut self, id: WidgetId) {
        let Some(area) = self.widgets.get(id).map(|w| w.rect) else {
            return;
        };
        let pad = self.theme.padding;
        let Some(children) = self.widgets.get(id).map(|w| w.children.clone()) else {
            return;
        };
        let Some(a) = self.arrangement_mut(id) else {
            return;
        };
        let view = match (a.drag, a.view) {
            (Some(_), Some(view)) => view,
            _ => View::fit(&a.spots, area, pad),
        };
        a.view = Some(view);
        let drag = a.drag;
        let rects: Vec<Rect> = a.spots.iter().map(|&s| view.rect(area, s)).collect();
        for (i, (child, rect)) in children.into_iter().zip(rects).enumerate() {
            let rect = match drag {
                Some(d) if d.output == i => d.to,
                _ => rect,
            };
            if let Some(w) = self.widgets.get_mut(child) {
                w.rect = rect;
            }
        }
    }

    /// An arrow on a focused output moves it: `None` when the focus is on no output or the key
    /// is not an arrow, which the output leaves to the others.
    pub(super) fn arrangement_key(&mut self, key: &Key) -> Option<Option<Event>> {
        let (id, at) = self.arrangement_of(self.focus?)?;
        // Physical: Left is toward smaller x in either direction of the text.
        let dir = match key {
            Key::Left => Dir {
                axis: Axis::X,
                forward: false,
            },
            Key::Right => Dir {
                axis: Axis::X,
                forward: true,
            },
            Key::Up => Dir {
                axis: Axis::Y,
                forward: false,
            },
            Key::Down => Dir {
                axis: Axis::Y,
                forward: true,
            },
            _ => return None,
        };
        let moved = arrow(&self.arrangement(id)?.spots, at, dir);
        let Some(spots) = moved else {
            self.refuse(id);
            return Some(None);
        };
        Some(self.commit_move(id, at, spots))
    }

    /// Announces that arrangement `id` could not move an output, in its words.
    fn refuse(&mut self, id: WidgetId) {
        let Some(text) = self.arrangement(id).map(|a| a.text.refused.clone()) else {
            return;
        };
        if !text.is_empty() {
            self.announce(&text, Priority::Polite);
        }
    }

    /// Whether an output is being dragged, which the pointer moves on screen at each motion
    /// though no event is raised until the release.
    pub(crate) fn dragging_output(&self) -> bool {
        self.press
            .is_some_and(|p| p.dragging && self.arrangement_of(p.widget).is_some())
    }

    /// The pointer moved with the primary button held on output `id`: past
    /// [`Ui::DRAG_THRESHOLD`] the output follows it, inside its arrangement. `None` when `id` is
    /// no output.
    pub(super) fn drag_output(&mut self, id: WidgetId, x: f32, y: f32) -> Option<Option<Event>> {
        let (arrangement, at) = self.arrangement_of(id)?;
        let press = self.press?;
        let (dx, dy) = (x - press.x, y - press.y);
        if !press.dragging && dx.abs().max(dy.abs()) <= Self::DRAG_THRESHOLD {
            return Some(None);
        }
        if let Some(p) = self.press.as_mut() {
            p.dragging = true;
        }
        let area = self.widgets.get(arrangement)?.rect;
        let start = self.widgets.get(id)?.rect;
        let a = self.arrangement_mut(arrangement)?;
        let from = a.drag.map_or(start, |d| d.from);
        let to = Rect {
            x: (from.x + dx).min(area.x + area.w - from.w).max(area.x),
            y: (from.y + dy).min(area.y + area.h - from.h).max(area.y),
            ..from
        };
        a.drag = Some(Drag {
            output: at,
            from,
            to,
        });
        if let Some(w) = self.widgets.get_mut(id) {
            w.rect = to;
        }
        Some(None)
    }

    /// The primary button was released after a drag of output `id`: it goes to the nearest
    /// allowed position, or back where it was. `None` when `id` is no output or did not move
    /// past the threshold, which a click activates.
    pub(super) fn drop_output(&mut self, id: WidgetId, dragging: bool) -> Option<Option<Event>> {
        let (arrangement, at) = self.arrangement_of(id)?;
        if !dragging {
            return None;
        }
        let area = self.widgets.get(arrangement)?.rect;
        let a = self.arrangement_mut(arrangement)?;
        let (Some(drag), Some(view)) = (a.drag.take(), a.view) else {
            return Some(None);
        };
        let (x, y) = view.corner(area, drag.to);
        let snap = f64::from(Self::DRAG_THRESHOLD) / view.scale;
        let moved = dropped(&a.spots, at, x, y, snap);
        a.view = None;
        // Nowhere allowed, or back where it was: the output goes back, and says so.
        let event = moved.and_then(|spots| self.commit_move(arrangement, at, spots));
        if event.is_none() {
            self.refuse(arrangement);
        }
        Some(event)
    }

    /// The pointer left during a drag of output `id`: it goes back where it was. Whether `id`
    /// is an output.
    pub(super) fn cancel_output_drag(&mut self, id: WidgetId) -> bool {
        let Some((arrangement, _)) = self.arrangement_of(id) else {
            return false;
        };
        if let Some(a) = self.arrangement_mut(arrangement) {
            a.drag = None;
            a.view = None;
        }
        true
    }

    /// [`Event::Selected`] for the output the focus moved to from `before`, if it did.
    pub(super) fn output_focused(&self, before: Option<WidgetId>) -> Option<Event> {
        let focus = self.focus.filter(|&f| Some(f) != before)?;
        self.arrangement_of(focus).map(|_| Event::Selected(focus))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a11y::node;
    use crate::{PointerButton, Theme};
    use accesskit::{Action, Role};

    fn text() -> ArrangementText {
        ArrangementText {
            sides: ["Left of {}", "Right of {}", "Above {}", "Below {}"].map(String::from),
            beside: [", tops aligned", ", centred", ", bottoms aligned"].map(String::from),
            stacked: [", left edges aligned", ", centred", ", right edges aligned"]
                .map(String::from),
            join: "; ".to_owned(),
            refused: "Cannot move there".to_owned(),
        }
    }

    fn out(label: &str, x: i32, y: i32, width: i32, height: i32) -> OutputRect {
        OutputRect {
            label: label.to_owned(),
            x,
            y,
            width,
            height,
        }
    }

    /// A window holding an arrangement of `outputs`, laid out: the arrangement and its outputs.
    fn arranged(outputs: &[OutputRect], rtl: bool) -> (Ui, WidgetId, Vec<WidgetId>) {
        let mut ui = Ui::new("Displays", Theme::default(), rtl);
        let Some(id) = ui.output_arrangement(Ui::ROOT, "Arrangement", outputs, &text()) else {
            panic!("the arrangement was refused");
        };
        ui.layout();
        let children = ui.widget(id).children.clone();
        (ui, id, children)
    }

    fn centre(r: Rect) -> (f32, f32) {
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    /// The widget pixels per compositor pixel of the output drawn at `r`, `w` wide.
    fn scale_of(r: Rect, w: f32) -> f32 {
        (r.w + 2.0 * INSET) / w
    }

    /// Drags output `o` so that its corner moves by (`dx`, `dy`) compositor pixels, and drops it.
    fn drag_by(ui: &mut Ui, o: WidgetId, dx: f32, dy: f32, scale: f32) -> Option<Event> {
        let (x, y) = centre(ui.widget(o).rect);
        assert_eq!(ui.pointer_press(x, y, PointerButton::Primary), None);
        let (tx, ty) = (x + dx * scale, y + dy * scale);
        assert_eq!(ui.pointer_motion(tx, ty), None, "motion raises nothing");
        ui.pointer_release(tx, ty, PointerButton::Primary)
    }

    fn description(ui: &Ui, o: WidgetId) -> Option<String> {
        node(ui, o, 1.0).description().map(str::to_owned)
    }

    #[test]
    fn the_arrangement_draws_outputs_in_proportion_and_fits_them_centred() {
        let (ui, id, outs) = arranged(
            &[out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 2560, 1440)],
            false,
        );
        let (a, b) = (ui.widget(outs[0]).rect, ui.widget(outs[1]).rect);
        let (wa, wb) = (a.w + 2.0 * INSET, b.w + 2.0 * INSET);
        assert!(
            (wa * 4.0 - wb * 3.0).abs() <= 0.5 * 4.0,
            "{wa} : {wb} is not 3 : 4"
        );
        let (sx, sy) = (scale_of(a, 1920.0), (a.h + 2.0 * INSET) / 1080.0);
        assert!(
            ((sx - sy) * 1080.0).abs() <= 0.5,
            "the axes scale alike: {sx} {sy}"
        );
        let area = ui.widget(id).rect;
        let pad = ui.theme.padding;
        let (left, right) = (a.x - INSET - area.x, area.x + area.w - (b.x + b.w + INSET));
        let (top, bottom) = (b.y - INSET - area.y, area.y + area.h - (b.y + b.h + INSET));
        assert!(left >= pad - 0.5 && right >= pad - 0.5 && top >= pad - 0.5 && bottom >= pad - 0.5);
        assert!(
            (left - right).abs() <= 0.5 && (top - bottom).abs() <= 0.5,
            "centred"
        );
    }

    #[test]
    fn the_scale_of_an_arrangement_changes_only_at_a_layout_after_a_drag() {
        let wide = [
            out("1", 0, 0, 1920, 1080),
            out("2", 1920, 0, 1920, 1080),
            out("3", 3840, 0, 1920, 1080),
        ];
        let (mut ui, id, outs) = arranged(&wide, false);
        let first = ui.widget(outs[0]).rect;
        let s = scale_of(first, 1920.0);
        let (x, y) = centre(ui.widget(outs[2]).rect);
        ui.pointer_press(x, y, PointerButton::Primary);
        let (tx, ty) = (x - 3840.0 * s, y + 1080.0 * s);
        assert_eq!(ui.pointer_motion(tx, ty), None);
        ui.layout();
        assert_eq!(
            ui.widget(outs[0]).rect,
            first,
            "no new scale during the drag"
        );
        assert_eq!(
            ui.pointer_release(tx, ty, PointerButton::Primary),
            Some(Event::Changed(id))
        );
        ui.layout();
        assert!(
            ui.widget(outs[0]).rect.w > first.w,
            "a narrower arrangement draws larger"
        );
    }

    #[test]
    fn each_output_shows_its_label_and_is_named_by_it() {
        let (ui, id, outs) = arranged(
            &[out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)],
            false,
        );
        for (o, label) in outs.iter().zip(["1", "2"]) {
            assert!(
                ui.widget(*o).text.is_some(),
                "output {label} draws its label"
            );
            let n = node(&ui, *o, 1.0);
            assert_eq!((n.role(), n.label()), (Role::Button, Some(label)));
            assert!(n.supports_action(Action::Click) && n.supports_action(Action::Focus));
            let r = ui.widget(*o).rect;
            let b = n.bounds().map(|b| (b.x0, b.y0, b.x1, b.y1));
            let drawn = (r.x, r.y, r.x + r.w, r.y + r.h);
            let drawn = (
                f64::from(drawn.0),
                f64::from(drawn.1),
                f64::from(drawn.2),
                f64::from(drawn.3),
            );
            assert_eq!(b, Some(drawn), "its bounds are the rectangle's");
        }
        let n = node(&ui, id, 1.0);
        assert_eq!((n.role(), n.label()), (Role::Group, Some("Arrangement")));
    }

    #[test]
    fn a_dragged_output_follows_the_pointer_inside_the_arrangement() {
        let (mut ui, id, outs) = arranged(
            &[out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)],
            false,
        );
        let start = ui.widget(outs[1]).rect;
        let (x, y) = centre(start);
        assert_eq!(ui.pointer_press(x, y, PointerButton::Primary), None);
        assert_eq!(ui.pointer_motion(x + 3.0, y + 3.0), None);
        assert_eq!(ui.widget(outs[1]).rect, start, "not before the threshold");
        assert_eq!(
            ui.pointer_motion(x - 30.0, y + 10.0),
            None,
            "no DragStarted"
        );
        ui.layout();
        let r = ui.widget(outs[1]).rect;
        assert_eq!(
            (r.x, r.y, r.w, r.h),
            (start.x - 30.0, start.y + 10.0, start.w, start.h)
        );
        // Far outside, it stays inside the arrangement.
        assert_eq!(ui.pointer_motion(x + 5000.0, y + 5000.0), None);
        let (r, area) = (ui.widget(outs[1]).rect, ui.widget(id).rect);
        let (dx, dy) = (area.x + area.w - r.x - r.w, area.y + area.h - r.y - r.h);
        assert!(
            dx.abs() < 0.01 && dy.abs() < 0.01,
            "at the corner: {r:?} {area:?}"
        );
    }

    #[test]
    fn a_dropped_output_snaps_edge_to_edge_and_to_an_alignment_within_the_threshold() {
        let two = [out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)];
        let (mut ui, id, outs) = arranged(&two, false);
        let s = scale_of(ui.widget(outs[0]).rect, 1920.0);
        // Below output 1, a gap of 50 pixels and 1000 to the right: the gap closes, the offset
        // stays, past the snap distance of the alignments.
        let event = drag_by(&mut ui, outs[1], 1000.0 - 1920.0, 1130.0, s);
        assert_eq!(event, Some(Event::Changed(id)));
        let p = ui.output_positions(id);
        assert_eq!(p[0], (0, 0));
        assert_eq!(p[1].1, 1080, "edge to edge");
        assert!((p[1].0 - 1000).abs() <= 2, "the offset stays: {p:?}");
        assert_eq!(description(&ui, outs[1]).as_deref(), Some("Below 1"));
        // Within the threshold of the left edges, they align.
        ui.layout();
        let s = scale_of(ui.widget(outs[0]).rect, 1920.0);
        let near = Ui::DRAG_THRESHOLD / s / 2.0;
        let event = drag_by(&mut ui, outs[1], near - p[1].0 as f32, 0.0, s);
        assert_eq!(event, Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (0, 1080)]);
        assert_eq!(
            description(&ui, outs[1]).as_deref(),
            Some("Below 1, left edges aligned")
        );
    }

    #[test]
    fn a_dropped_output_snaps_to_the_centre_and_the_end_alignments() {
        let two = [out("1", 0, 0, 2560, 1440), out("2", 2560, 0, 1920, 1080)];
        let (mut ui, id, outs) = arranged(&two, false);
        let s = scale_of(ui.widget(outs[0]).rect, 2560.0);
        // A quarter of the snap distance: in this small arrangement the three alignments lie
        // within it of one another, and the nearest one is taken.
        let near = Ui::DRAG_THRESHOLD / s / 4.0;
        // Below 1, just right of the centres' alignment at 320: it takes the alignment.
        let event = drag_by(&mut ui, outs[1], 320.0 + near - 2560.0, 1440.0, s);
        assert_eq!(event, Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (320, 1440)]);
        assert_eq!(
            description(&ui, outs[1]).as_deref(),
            Some("Below 1, centred")
        );
        // Just left of the right edges' alignment at 640.
        ui.layout();
        let s = scale_of(ui.widget(outs[0]).rect, 2560.0);
        let near = Ui::DRAG_THRESHOLD / s / 4.0;
        // A move shorter than the drag threshold: the pointer goes past it first, then back.
        let (x, y) = centre(ui.widget(outs[1]).rect);
        ui.pointer_press(x, y, PointerButton::Primary);
        assert_eq!(ui.pointer_motion(x, y + 4.0 * Ui::DRAG_THRESHOLD), None);
        let tx = x + (640.0 - near - 320.0) * s;
        assert_eq!(ui.pointer_motion(tx, y), None);
        let event = ui.pointer_release(tx, y, PointerButton::Primary);
        assert_eq!(event, Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (640, 1440)]);
        assert_eq!(
            description(&ui, outs[1]).as_deref(),
            Some("Below 1, right edges aligned")
        );
    }

    #[test]
    fn an_overlapping_drop_goes_to_the_nearest_allowed_place_or_back() {
        let two = [out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)];
        let (mut ui, id, outs) = arranged(&two, false);
        let s = scale_of(ui.widget(outs[0]).rect, 1920.0);
        // Onto output 1, at (800, 200): below it is nearest.
        let event = drag_by(&mut ui, outs[1], 800.0 - 1920.0, 200.0, s);
        assert_eq!(event, Some(Event::Changed(id)));
        let p = ui.output_positions(id);
        assert_eq!((p[0], p[1].1), ((0, 0), 1080), "{p:?}");
        assert!((p[1].0 - 800).abs() <= 2, "{p:?}");
        // Edges that only touch are no overlap: the drop above is allowed.
        assert!(valid(&[
            Spot {
                x: 0.0,
                y: 0.0,
                w: 10.0,
                h: 10.0
            },
            Spot {
                x: 10.0,
                y: 0.0,
                w: 10.0,
                h: 10.0
            },
        ]));
        // Alone, an output has no place to go: back, and no event.
        let (mut ui, id, outs) = arranged(&[out("1", 0, 0, 1920, 1080)], false);
        let start = ui.widget(outs[0]).rect;
        let s = scale_of(start, 1920.0);
        assert_eq!(drag_by(&mut ui, outs[0], 1000.0, 600.0, s), None);
        ui.layout();
        assert_eq!(ui.output_positions(id), [(0, 0)]);
        assert_eq!(ui.widget(outs[0]).rect, start);
    }

    #[test]
    fn a_move_that_would_split_the_outputs_is_refused() {
        let row = [
            out("1", 0, 0, 1920, 1080),
            out("2", 1920, 0, 1920, 1080),
            out("3", 3840, 0, 1920, 1080),
        ];
        let (mut ui, id, outs) = arranged(&row, false);
        let s = scale_of(ui.widget(outs[0]).rect, 1920.0);
        // Below output 1 would leave 3 alone: the middle one stays between the others.
        drag_by(&mut ui, outs[1], -1920.0, 1300.0, s);
        let p = ui.output_positions(id);
        assert_eq!((p[0], p[2]), ((0, 0), (3840, 0)), "{p:?}");
        assert_eq!(p[1].0, 1920, "{p:?}");
        let spots: Vec<Spot> = p
            .iter()
            .map(|&(x, y)| Spot {
                x: f64::from(x),
                y: f64::from(y),
                w: 1920.0,
                h: 1080.0,
            })
            .collect();
        assert!(valid(&spots));
        // Nor do the arrows split them: whichever way the middle one goes, it stays, or goes
        // where the three still touch.
        for axis in [Axis::X, Axis::Y] {
            for forward in [true, false] {
                if let Some(moved) = arrow(&spots, 1, Dir { axis, forward }) {
                    assert!(valid(&moved), "{axis:?} forward {forward}: {moved:?}");
                }
            }
        }
        // Down, it would leave 3 alone at the corner past 1: it stays.
        let below = Dir {
            axis: Axis::Y,
            forward: true,
        };
        assert_eq!(arrow(&spots, 1, below), None);
    }

    #[test]
    fn a_move_that_cannot_happen_is_announced() {
        let (mut ui, _, outs) = arranged(
            &[out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)],
            false,
        );
        ui.set_focus(Some(outs[1]));
        // Toward the output it touches: nothing moves, and the refusal is heard.
        assert_eq!(ui.key(Key::Left), None);
        assert_eq!(
            ui.announcement(),
            Some(("Cannot move there", Priority::Polite))
        );
        // Alone, a drop goes back, and says so.
        let (mut ui, _, outs) = arranged(&[out("1", 0, 0, 1920, 1080)], false);
        let s = scale_of(ui.widget(outs[0]).rect, 1920.0);
        assert_eq!(drag_by(&mut ui, outs[0], 1000.0, 600.0, s), None);
        assert_eq!(
            ui.announcement(),
            Some(("Cannot move there", Priority::Polite))
        );
    }

    #[test]
    fn an_arrangement_given_overlapping_may_move_without_getting_worse() {
        // 1 and 2 overlap as given; 3, half as wide, lies below 1. 3 slides along 1, which
        // leaves the overlap as it was and the outputs touching.
        let (mut ui, id, outs) = arranged(
            &[
                out("1", 0, 0, 100, 100),
                out("2", 50, 0, 100, 100),
                out("3", 0, 100, 50, 100),
            ],
            false,
        );
        ui.set_focus(Some(outs[2]));
        assert_eq!(ui.key(Key::Right), Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (50, 0), (5, 100)]);
        // Moving 2 clear of 1 to where it touches nothing would split them: refused as ever.
        let given = [
            Spot {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            Spot {
                x: 50.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
        ];
        let apart = Spot {
            x: 300.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        assert!(!allowed(&given, &with(&given, 1, apart)));
    }

    #[test]
    fn an_odd_difference_of_size_is_centred_where_the_arrows_stop() {
        // (1921 - 1000) / 2 is 460.5: the centre's stop is at 460, and there it reads as centred.
        let (mut ui, id, outs) = arranged(
            &[out("1", 0, 0, 1921, 1080), out("2", 0, 1080, 1000, 1080)],
            false,
        );
        ui.set_focus(Some(outs[1]));
        for _ in 0..5 {
            ui.key(Key::Right);
        }
        assert_eq!(ui.output_positions(id), [(0, 0), (460, 1080)]);
        assert_eq!(
            description(&ui, outs[1]).as_deref(),
            Some("Below 1, centred")
        );
    }

    #[test]
    fn a_move_never_takes_the_outputs_past_the_reach() {
        // 1 as wide as the reach less 1000; 2, 2000 wide, below it at the left edges. Left would
        // turn 2 to the left of 1, 2^24 + 1000 from 1's right edge: refused.
        let wide = (1 << 24) - 1000;
        let (mut ui, id, outs) = arranged(
            &[out("1", 0, 0, wide, 1000), out("2", 0, 1000, 2000, 1000)],
            false,
        );
        ui.set_focus(Some(outs[1]));
        assert_eq!(ui.key(Key::Left), None);
        assert_eq!(ui.output_positions(id), [(0, 0), (0, 1000)]);
        let below = [
            Spot {
                x: 0.0,
                y: 0.0,
                w: f64::from(wide),
                h: 1000.0,
            },
            Spot {
                x: 0.0,
                y: 1000.0,
                w: 2000.0,
                h: 1000.0,
            },
        ];
        let left = Spot {
            x: -2000.0,
            y: 0.0,
            w: 2000.0,
            h: 1000.0,
        };
        let turned = with(&below, 1, left);
        assert!(valid(&turned), "valid, but too wide");
        assert!(!allowed(&below, &turned));
    }

    #[test]
    fn tab_reaches_each_output_and_selects_it() {
        let (mut ui, _, outs) = arranged(
            &[out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)],
            false,
        );
        assert_eq!(ui.key(Key::Tab), Some(Event::Selected(outs[0])));
        assert_eq!(ui.key(Key::Tab), Some(Event::Selected(outs[1])));
        assert_eq!(ui.key(Key::BackTab), Some(Event::Selected(outs[0])));
        assert_eq!(ui.focus, Some(outs[0]));
        // A click selects too.
        let (x, y) = centre(ui.widget(outs[1]).rect);
        ui.pointer_press(x, y, PointerButton::Primary);
        assert_eq!(
            ui.pointer_release(x, y, PointerButton::Primary),
            Some(Event::Selected(outs[1]))
        );
    }

    #[test]
    fn the_arrows_slide_an_output_along_its_neighbour_and_turn_past_the_corner() {
        let (mut ui, id, outs) = arranged(
            &[out("1", 0, 0, 2560, 1440), out("2", 2560, 0, 1920, 1080)],
            false,
        );
        ui.set_focus(Some(outs[1]));
        assert_eq!(
            description(&ui, outs[1]).as_deref(),
            Some("Right of 1, tops aligned")
        );
        // A tenth of 1080 is 108; the centre is at 180 and the bottoms align at 360.
        for y in [108, 180, 288, 360] {
            assert_eq!(ui.key(Key::Down), Some(Event::Changed(id)));
            assert_eq!(ui.output_positions(id), [(0, 0), (2560, y)]);
            assert_eq!(ui.focus, Some(outs[1]), "the focus stays");
        }
        assert_eq!(
            description(&ui, outs[1]).as_deref(),
            Some("Right of 1, bottoms aligned")
        );
        // Past the corner: below 1, at the left edges.
        assert_eq!(ui.key(Key::Down), Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (0, 1440)]);
        let turned = Some("Below 1, left edges aligned");
        assert_eq!(description(&ui, outs[1]).as_deref(), turned);
        assert_eq!(
            ui.announcement(),
            Some(("Below 1, left edges aligned", Priority::Polite))
        );
        // Away from 1, with no output beyond, and toward it: nothing.
        assert_eq!(ui.key(Key::Down), None);
        assert_eq!(ui.key(Key::Up), None);
        assert_eq!(ui.output_positions(id), [(0, 0), (0, 1440)]);
        // Right slides along 1's bottom edge.
        assert_eq!(ui.key(Key::Right), Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (192, 1440)]);
    }

    #[test]
    fn an_arrow_goes_past_the_next_output_and_over_places_that_are_not_allowed() {
        // 2 right of 1, 3 right of 2: Left from 3, Right from 1 and Left from 2 are each toward
        // an output they touch, and change nothing.
        let row = [
            out("1", 0, 0, 1920, 1080),
            out("2", 1920, 0, 1920, 1080),
            out("3", 3840, 0, 1920, 1080),
        ];
        let (mut ui, id, outs) = arranged(&row, false);
        for (o, key) in [
            (outs[2], Key::Left),
            (outs[0], Key::Right),
            (outs[1], Key::Left),
        ] {
            ui.set_focus(Some(o));
            assert_eq!(ui.key(key), None);
        }
        // Down from 2: as tall as 1, it is at the corner and would turn below 1, which leaves 3
        // alone, and nothing further on its path is allowed.
        ui.set_focus(Some(outs[1]));
        assert_eq!(ui.key(Key::Down), None);
        assert_eq!(ui.output_positions(id)[1], (1920, 0));
        // 2 right of a tall 1, 3 right of 1 a little below 2: each step of 2 down along 1
        // overlaps 3, and the first allowed place on the path is past the corner, below 1.
        let stack = [
            out("1", 0, 0, 100, 300),
            out("2", 100, 0, 100, 100),
            out("3", 100, 105, 100, 100),
        ];
        let (mut ui, id, outs) = arranged(&stack, false);
        ui.set_focus(Some(outs[1]));
        assert_eq!(ui.key(Key::Down), Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(0, 0), (0, 300), (100, 105)]);
        // Right of 1, with nothing on its right: away from 1, nowhere to go.
        let spots = [
            Spot {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            Spot {
                x: 100.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
        ];
        let away = Dir {
            axis: Axis::X,
            forward: true,
        };
        assert_eq!(arrow(&spots, 1, away), None);
        // Away from 1, past 3 beyond a gap, as given: 1 is left alone there, but the outputs
        // were in two groups already and stay in two, so the move is allowed.
        let gap = [
            Spot {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            Spot {
                x: 100.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
            Spot {
                x: 300.0,
                y: 0.0,
                w: 100.0,
                h: 100.0,
            },
        ];
        let past_3 = Spot {
            x: 400.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        assert_eq!(step(&gap, 1, away), Some(past_3));
        assert_eq!(arrow(&gap, 1, away), Some(with(&gap, 1, past_3)));
        // Alone, the arrows change nothing.
        let (mut ui, id, outs) = arranged(&[out("1", 0, 0, 1920, 1080)], false);
        ui.set_focus(Some(outs[0]));
        for key in [Key::Left, Key::Right, Key::Up, Key::Down] {
            assert_eq!(ui.key(key), None);
        }
        assert_eq!(ui.output_positions(id), [(0, 0)]);
    }

    #[test]
    fn right_to_left_the_arrangement_does_not_mirror() {
        let outputs = [out("1", 0, 0, 2560, 1440), out("2", 0, 1440, 1920, 1080)];
        let (mut ui, id, outs) = arranged(&outputs, true);
        let (a, b) = (ui.widget(outs[0]).rect, ui.widget(outs[1]).rect);
        assert!(
            (a.x - b.x).abs() < 0.5,
            "both at the left edge: {a:?} {b:?}"
        );
        ui.set_focus(Some(outs[1]));
        // Left from below 1 at its left edges: past the corner, to the left of 1.
        assert_eq!(ui.key(Key::Left), Some(Event::Changed(id)));
        assert_eq!(ui.output_positions(id), [(1920, 0), (0, 0)]);
        ui.layout();
        assert!(ui.widget(outs[1]).rect.x < ui.widget(outs[0]).rect.x);
    }

    #[test]
    fn the_positions_start_at_zero_and_the_sizes_stay() {
        let spots = [
            Spot {
                x: 0.0,
                y: 0.0,
                w: 100.0,
                h: 50.0,
            },
            Spot {
                x: -40.0,
                y: 50.0,
                w: 60.0,
                h: 30.0,
            },
        ];
        let n = normalised(&spots);
        assert_eq!(
            n,
            [
                Spot {
                    x: 40.0,
                    y: 0.0,
                    w: 100.0,
                    h: 50.0
                },
                Spot {
                    x: 0.0,
                    y: 50.0,
                    w: 60.0,
                    h: 30.0
                },
            ]
        );
    }

    #[test]
    fn an_output_of_no_size_or_beyond_the_reach_is_refused() {
        let mut ui = Ui::new("Displays", Theme::default(), false);
        let refused = [
            vec![out("1", 0, 0, 0, 1080)],
            vec![out("1", 0, 0, 1920, -1)],
            vec![out("1", 1 << 24, 0, 1, 1)],
            vec![out("1", i32::MIN, 0, 1920, 1080)],
            vec![out("1", 0, i32::MAX, 1920, 1080)],
            vec![out("1", 0, 0, i32::MAX, 1)],
            vec![],
        ];
        for outputs in refused {
            assert_eq!(
                ui.output_arrangement(Ui::ROOT, "A", &outputs, &text()),
                None,
                "{outputs:?}"
            );
        }
        assert!(ui.widget(Ui::ROOT).children.is_empty(), "nothing added");
        let edge = [out("1", -(1 << 24), (1 << 24) - 1080, 1920, 1080)];
        assert!(ui
            .output_arrangement(Ui::ROOT, "A", &edge, &text())
            .is_some());
    }

    #[test]
    fn the_pointer_leaving_during_a_drag_puts_the_output_back() {
        let (mut ui, id, outs) = arranged(
            &[out("1", 0, 0, 1920, 1080), out("2", 1920, 0, 1920, 1080)],
            false,
        );
        let start = ui.widget(outs[1]).rect;
        let (x, y) = centre(start);
        ui.pointer_press(x, y, PointerButton::Primary);
        ui.pointer_motion(x - 40.0, y + 40.0);
        assert_eq!(ui.pointer_leave(), None);
        ui.layout();
        assert_eq!(ui.widget(outs[1]).rect, start);
        assert_eq!(ui.output_positions(id), [(0, 0), (1920, 0)]);
    }
}
