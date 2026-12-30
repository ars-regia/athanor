//! Drawing: the whole window as one scene, at any scale. [`render`] rasterises it with vello_cpu
//! into a premultiplied RGBA pixmap; `gpu.rs` hands the same scene to vello_gpu.

use crate::driver::Side;
use crate::text::{Brush, TextStyle};
use crate::theme::{Backdrop, Rgba, Theme, TitleBarStyle};
use crate::widget::{
    knob_rect, label_x, mark_rect, mark_size, slider_knob, slider_knob_x, Kind, Mark,
    Rect as WRect, Ui, WidgetId, WindowButton,
};
use parley::{Layout, PositionedLayoutItem};
use std::sync::Arc;
use vello_cpu::kurbo::{Affine, BezPath, Circle, Line, Rect, RoundedRect, Shape, Stroke};
use vello_cpu::peniko::{Color, FontData, Gradient, ImageSampler};
use vello_cpu::{Glyph, Image, ImageSource, Pixmap, PixmapMut, RenderContext};

/// The error of drawing and of the GPU renderer: any error that can cross threads.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// The calls the window's scene makes, which vello_cpu's `RenderContext` and vello_gpu's
/// `Scene` both offer under the same names, on the types of their shared vello_common.
pub trait Canvas {
    /// What the canvas draws glyphs with and keeps between calls: a glyph cache or a font store.
    type Resources;
    /// Sets the transform applied to what is drawn next.
    fn set_transform(&mut self, transform: Affine);
    /// Sets the colour of the next fills.
    fn set_paint(&mut self, color: Color);
    fn set_gradient(&mut self, gradient: Gradient);
    /// Sets the stroke of the next strokes.
    fn set_stroke(&mut self, stroke: Stroke);
    /// Fills a rectangle with the current paint.
    fn fill_rect(&mut self, rect: &Rect);
    /// Fills a path with the current paint.
    fn fill_path(&mut self, path: &BezPath);
    /// Strokes a path with the current stroke and paint.
    fn stroke_path(&mut self, path: &BezPath);
    /// Fills `rect` with an image, scaled to it on each axis: the caller keeps the aspect ratio.
    fn fill_image(&mut self, resources: &Self::Resources, rect: &Rect, pixmap: &Arc<Pixmap>) {
        let whole = Rect::new(
            0.0,
            0.0,
            f64::from(pixmap.width()),
            f64::from(pixmap.height()),
        );
        self.fill_image_part(resources, rect, pixmap, &whole);
    }
    /// Fills `rect` with the part `source` of an image, in its pixels, scaled to it on each axis.
    /// vello_cpu reads the pixmap as it draws; vello_gpu draws the texture uploaded from it
    /// before the frame (`gpu.rs`), and draws nothing for a pixmap it has no texture of.
    fn fill_image_part(
        &mut self,
        resources: &Self::Resources,
        rect: &Rect,
        pixmap: &Arc<Pixmap>,
        source: &Rect,
    );
    /// Limits what is drawn next to the inside of a path, until the matching [`Canvas::pop_clip`].
    fn push_clip_path(&mut self, path: &BezPath);
    /// Ends the innermost clip.
    fn pop_clip(&mut self);
    /// Draws what follows at `opacity`, from 0 to 1, until the matching [`Canvas::pop_layer`].
    fn push_opacity_layer(&mut self, opacity: f32);
    /// Ends the innermost layer.
    fn pop_layer(&mut self);
    /// Fills a run of glyphs of one font and size, hinted.
    fn glyphs(
        &mut self,
        resources: &mut Self::Resources,
        font: &FontData,
        size: f32,
        glyphs: impl Iterator<Item = Glyph> + Clone,
    ) -> Result<(), Error>;
}

macro_rules! canvas {
    ($canvas:ty, $resources:ty, $image_source:path, $glyph_resources:path) => {
        impl Canvas for $canvas {
            type Resources = $resources;
            fn set_transform(&mut self, transform: Affine) {
                <$canvas>::set_transform(self, transform);
            }
            fn set_paint(&mut self, color: Color) {
                <$canvas>::set_paint(self, color);
            }
            fn set_gradient(&mut self, gradient: Gradient) {
                <$canvas>::set_paint(self, gradient);
            }
            fn set_stroke(&mut self, stroke: Stroke) {
                <$canvas>::set_stroke(self, stroke);
            }
            fn fill_rect(&mut self, rect: &Rect) {
                <$canvas>::fill_rect(self, rect);
            }
            fn fill_path(&mut self, path: &BezPath) {
                <$canvas>::fill_path(self, path);
            }
            fn stroke_path(&mut self, path: &BezPath) {
                <$canvas>::stroke_path(self, path);
            }
            fn fill_image_part(
                &mut self,
                resources: &$resources,
                rect: &Rect,
                pixmap: &Arc<Pixmap>,
                part: &Rect,
            ) {
                let Some(source) = $image_source(resources, pixmap) else {
                    return;
                };
                let image = Image {
                    image: source,
                    sampler: ImageSampler::default(),
                };
                <$canvas>::set_paint(self, image);
                <$canvas>::set_paint_transform(
                    self,
                    Affine::translate((rect.x0, rect.y0))
                        * Affine::scale_non_uniform(
                            rect.width() / part.width(),
                            rect.height() / part.height(),
                        )
                        * Affine::translate((-part.x0, -part.y0)),
                );
                <$canvas>::fill_rect(self, rect);
                <$canvas>::set_paint_transform(self, Affine::IDENTITY);
            }
            fn push_clip_path(&mut self, path: &BezPath) {
                <$canvas>::push_clip_path(self, path);
            }
            fn pop_clip(&mut self) {
                <$canvas>::pop_clip(self);
            }
            fn push_opacity_layer(&mut self, opacity: f32) {
                <$canvas>::push_opacity_layer(self, opacity);
            }
            fn pop_layer(&mut self) {
                <$canvas>::pop_layer(self);
            }
            fn glyphs(
                &mut self,
                resources: &mut $resources,
                font: &FontData,
                size: f32,
                glyphs: impl Iterator<Item = Glyph> + Clone,
            ) -> Result<(), Error> {
                self.glyph_run($glyph_resources(resources), font)
                    .font_size(size)
                    .hint(true)
                    .fill_glyphs(glyphs)?;
                Ok(())
            }
        }
    };
}

/// vello_cpu draws an image straight from its pixmap.
fn cpu_image(_: &vello_cpu::Resources, pixmap: &Arc<Pixmap>) -> Option<ImageSource> {
    Some(ImageSource::Pixmap(Arc::clone(pixmap)))
}

/// vello_cpu's resources are its glyph cache.
fn cpu_glyphs(resources: &mut vello_cpu::Resources) -> &mut vello_cpu::Resources {
    resources
}

canvas!(RenderContext, vello_cpu::Resources, cpu_image, cpu_glyphs);
#[cfg(feature = "gpu")]
canvas!(
    vello_gpu::Scene,
    crate::gpu::Resources,
    crate::gpu::Resources::image,
    crate::gpu::Resources::glyphs
);

/// `backdrop` over a surface `w` by `h` logical pixels: its canvas scaled to cover the surface
/// and centred, the gradient across the canvas, then each disc in order.
fn paint_backdrop<C: Canvas>(ctx: &mut C, backdrop: &Backdrop, w: f64, h: f64) {
    let aspect = f64::from(backdrop.aspect);
    if !(aspect.is_finite() && aspect > 0.0 && backdrop.angle.is_finite() && w > 0.0 && h > 0.0) {
        return;
    }
    let (cw, ch) = if w / h > aspect {
        (w, w / aspect)
    } else {
        (h * aspect, h)
    };
    let (x0, y0) = ((w - cw) / 2.0, (h - ch) / 2.0);

    let angle = f64::from(backdrop.angle).to_radians();
    let (ax, ay) = (angle.sin(), -angle.cos());
    let half = (cw * ax.abs() + ch * ay.abs()) / 2.0;
    let (mx, my) = (x0 + cw / 2.0, y0 + ch / 2.0);
    let [from, to] = backdrop.gradient;
    let start = (mx - ax * half, my - ay * half);
    let end = (mx + ax * half, my + ay * half);
    let stops = [(0.0, color(from)), (1.0, color(to))];
    ctx.set_gradient(Gradient::new_linear(start, end).with_stops(stops.as_slice()));
    ctx.fill_rect(&Rect::new(0.0, 0.0, w, h));

    let [fx, fy] = backdrop.center;
    let (cx, cy) = (x0 + f64::from(fx) * cw, y0 + f64::from(fy) * ch);
    let reach = [(x0, y0), (x0 + cw, y0), (x0, y0 + ch), (x0 + cw, y0 + ch)]
        .into_iter()
        .map(|(x, y)| (x - cx).hypot(y - cy))
        .fold(0.0, f64::max);
    for &(radius, fill) in &backdrop.discs {
        let r = f64::from(radius) * reach;
        if r.is_finite() && r > 0.0 {
            ctx.set_paint(color(fill));
            ctx.fill_path(&Circle::new((cx, cy), r).to_path(0.1));
        }
    }
}

/// Where `image` is drawn in `r`: it keeps its aspect ratio, centred.
fn fitted(image: &crate::icon::Image, r: crate::widget::Rect) -> Rect {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let fit = (f64::from(r.w) / w).min(f64::from(r.h) / h);
    let (w, h) = (w * fit, h * fit);
    let x = f64::from(r.x) + (f64::from(r.w) - w) / 2.0;
    let y = f64::from(r.y) + (f64::from(r.h) - h) / 2.0;
    Rect::new(x, y, x + w, y + h)
}

/// The mark of a selected tile of a grid that marks its selection: a ring of the text colour
/// round the tile's first widget, its disc or its picture, which holds against an accent swatch
/// where the accent fill does not.
fn draw_selection_ring<C: Canvas>(ctx: &mut C, ui: &Ui, tile: WidgetId, t: &Theme) {
    let Some(first) = ui
        .visible_children(tile)
        .first()
        .and_then(|&c| ui.widgets.get(c))
    else {
        return;
    };
    // A text tile of the same grid has nothing to ring.
    if !matches!(first.kind, Kind::Swatch { .. } | Kind::Image { .. }) {
        return;
    }
    let (r, gap) = (first.rect, 3.0);
    ctx.set_paint(color(t.text));
    ctx.set_stroke(Stroke::new(SELECTION_RING));
    if matches!(first.kind, Kind::Swatch { .. }) {
        let centre = (f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0));
        let radius = f64::from(r.w.min(r.h) / 2.0 + gap);
        ctx.stroke_path(&Circle::new(centre, radius).to_path(0.1));
    } else if let Kind::Image { image, .. } = &first.kind {
        // The picture as drawn, not its square cell: a 16:9 thumbnail is letterboxed in it.
        let f = fitted(image, r);
        let o = f64::from(gap);
        let radius = f64::from(t.radius) + o;
        let ring = RoundedRect::new(f.x0 - o, f.y0 - o, f.x1 + o, f.y1 + o, radius.max(0.0));
        ctx.stroke_path(&ring.to_path(0.1));
    }
}

/// The width of a selection ring, in logical pixels.
pub(crate) const SELECTION_RING: f64 = 2.0;

fn color(c: Rgba) -> Color {
    let [r, g, b, a] = c.0;
    Color::from_rgba8(r, g, b, a)
}

/// `base` with `part` of `ink` mixed in: a hovered control's fill, darker or lighter toward its
/// text as libadwaita's, whose buttons go from 10 to 15 percent of the text colour on hover.
pub(crate) fn mix(base: Rgba, ink: Rgba, part: f32) -> Rgba {
    let channel =
        |b: u8, i: u8| (f32::from(b) + (f32::from(i) - f32::from(b)) * part).round() as u8;
    let ([r, g, b, a], [ri, gi, bi, _]) = (base.0, ink.0);
    Rgba([channel(r, ri), channel(g, gi), channel(b, bi), a])
}

/// How much of its text colour a hovered control's fill takes.
pub(crate) const HOVER: f32 = 0.05;
/// How much of its opacity an insensitive widget keeps: half, as Adwaita's.
const INSENSITIVE: f32 = 0.5;

/// How much of the text a day of the month before or after keeps, as GTK's dimmed label.
const OTHER_MONTH: f32 = 0.35;
/// The width of an icon button's indicator, as the GTK dock's inset shadow.
const INDICATOR: f64 = 2.0;

/// The box of a check in `mark` with corners of `radius`, in the colours of
/// [`Theme::check_colours`], with its tick when checked.
fn draw_check<C: Canvas>(
    ctx: &mut C,
    t: &Theme,
    mark: WRect,
    radius: f32,
    active: bool,
    hovered: bool,
) {
    let colours = t.check_colours(active, hovered);
    ctx.set_paint(color(colours.fill));
    ctx.fill_path(&rounded(mark, 0.0, radius));
    ctx.set_paint(color(colours.outline));
    ctx.set_stroke(Stroke::new(1.0));
    ctx.stroke_path(&rounded(mark, -0.5, radius));
    if active {
        draw_tick(ctx, colours.tick, mark);
    }
}

/// A check's tick in `ink` in its box `mark`, drawn as two lines, as the window buttons' marks.
fn draw_tick<C: Canvas>(ctx: &mut C, ink: Rgba, mark: WRect) {
    let (x, y, s) = (f64::from(mark.x), f64::from(mark.y), f64::from(mark.w));
    ctx.set_paint(color(ink));
    ctx.set_stroke(Stroke::new(1.8));
    for (from, to) in [((0.24, 0.52), (0.42, 0.70)), ((0.42, 0.70), (0.76, 0.30))] {
        let line = Line::new(
            (x + from.0 * s, y + from.1 * s),
            (x + to.0 * s, y + to.1 * s),
        );
        ctx.stroke_path(&line.to_path(0.1));
    }
}

/// The eye of a trusted password field in `square`, as GTK's PasswordEntry's peek icon: open
/// while the masks show, struck through while the characters show (`view-reveal-symbolic` and
/// `view-conceal-symbolic`). Drawn, not taken from an icon theme, so that every program with
/// the field has it.
fn draw_eye<C: Canvas>(ctx: &mut C, t: &Theme, square: WRect, struck: bool) {
    let (x, y) = (
        f64::from(square.center_x()),
        f64::from(square.y + square.h / 2.0),
    );
    let s = f64::from(t.font_size);
    let (half_w, half_h) = (s * 0.5, s * 0.3);
    let mut lids = BezPath::new();
    lids.move_to((x - half_w, y));
    lids.quad_to((x, y - 2.0 * half_h), (x + half_w, y));
    lids.quad_to((x, y + 2.0 * half_h), (x - half_w, y));
    lids.close_path();
    ctx.set_paint(color(t.text));
    ctx.set_stroke(Stroke::new(1.5));
    ctx.stroke_path(&lids);
    ctx.fill_path(&Circle::new((x, y), half_h * 0.7).to_path(0.1));
    if struck {
        let line = Line::new((x - half_w, y + half_w), (x + half_w, y - half_w));
        ctx.stroke_path(&line.to_path(0.1));
    }
}

/// The Caps Lock warning of a trusted password field in `square`, as GTK's PasswordEntry's
/// `caps-lock-symbolic`, which Adwaita does not have: an upward arrow over a bar.
fn draw_caps_lock<C: Canvas>(ctx: &mut C, t: &Theme, square: WRect) {
    let (x, y) = (
        f64::from(square.center_x()),
        f64::from(square.y + square.h / 2.0),
    );
    let s = f64::from(t.font_size);
    let (head, stem) = (s * 0.4, s * 0.18);
    let mut arrow = BezPath::new();
    arrow.move_to((x, y - s * 0.45));
    arrow.line_to((x + head, y));
    arrow.line_to((x + stem, y));
    arrow.line_to((x + stem, y + s * 0.15));
    arrow.line_to((x - stem, y + s * 0.15));
    arrow.line_to((x - stem, y));
    arrow.line_to((x - head, y));
    arrow.close_path();
    ctx.set_paint(color(t.text));
    ctx.set_stroke(Stroke::new(1.5));
    ctx.stroke_path(&arrow);
    ctx.fill_rect(&Rect::new(x - stem, y + s * 0.28, x + stem, y + s * 0.4));
}

/// A radio's disc in `mark`, as GTK's radio check button, in [`Theme::radio_colours`]: ringed in
/// the text colour, and the chosen one filled in the accent with a dot in its ink.
fn draw_radio<C: Canvas>(ctx: &mut C, t: &Theme, mark: WRect, active: bool, hovered: bool) {
    let centre = (f64::from(mark.center_x()), f64::from(mark.y + mark.h / 2.0));
    let colours = t.radio_colours(active, hovered);
    ctx.set_paint(color(colours.fill));
    ctx.fill_path(&Circle::new(centre, f64::from(mark.w / 2.0)).to_path(0.1));
    ctx.set_paint(color(colours.outline));
    ctx.set_stroke(Stroke::new(1.0));
    ctx.stroke_path(&Circle::new(centre, f64::from(mark.w / 2.0) - 0.5).to_path(0.1));
    if active {
        ctx.set_paint(color(colours.tick));
        ctx.fill_path(&Circle::new(centre, f64::from(mark.w / 5.0)).to_path(0.1));
    }
}

/// An arrow in the middle of `mark`, a chevron pointing left or right, as GTK's `pan-start` and
/// `pan-end` icons.
fn draw_arrow<C: Canvas>(ctx: &mut C, mark: WRect, left: bool, ink: Rgba) {
    let (cx, cy) = (f64::from(mark.center_x()), f64::from(mark.y + mark.h / 2.0));
    let arm = f64::from(mark.h) / 5.0;
    let tip = if left { cx - arm / 2.0 } else { cx + arm / 2.0 };
    let back = if left { cx + arm / 2.0 } else { cx - arm / 2.0 };
    ctx.set_paint(color(ink));
    ctx.set_stroke(Stroke::new(1.5));
    for end in [cy - arm, cy + arm] {
        ctx.stroke_path(&Line::new((back, end), (tip, cy)).to_path(0.1));
    }
}

fn rounded(r: crate::widget::Rect, outset: f32, radius: f32) -> BezPath {
    let o = f64::from(outset);
    RoundedRect::new(
        f64::from(r.x) - o,
        f64::from(r.y) - o,
        f64::from(r.x + r.w) + o,
        f64::from(r.y + r.h) + o,
        (f64::from(radius) + o).max(0.0),
    )
    .to_path(0.1)
}

/// The arrow of the island `id` marked by [`crate::Ui::set_arrow`], once its popup is placed: the
/// two ends of its base on the edge of `fill` that faces the popup's widget, and its tip, the
/// base kept clear of the fill's corners.
fn arrow(ui: &Ui, id: WidgetId, fill: crate::widget::Rect) -> Option<[(f64, f64); 3]> {
    let arrow = ui.arrow.filter(|arrow| arrow.island == id)?;
    let (side, at) = (arrow.side?, arrow.at?);
    let size = ui.theme.island_arrow;
    if size <= 0.0 {
        return None;
    }
    // Along the edge, between the corners' arcs.
    let clear = ui.theme.island_radius + size;
    let along = |start: f32, length: f32| {
        f64::from(at.clamp(start + clear, (start + length - clear).max(start + clear)))
    };
    let (s, f) = (f64::from(size), fill);
    let (left, top, right, bottom) = (
        f64::from(f.x),
        f64::from(f.y),
        f64::from(f.x + f.w),
        f64::from(f.bottom()),
    );
    Some(match side {
        // Below its widget: the arrow stands on the top edge, pointing up.
        Side::Bottom => {
            let x = along(f.x, f.w);
            [(x - s, top), (x, top - s), (x + s, top)]
        }
        Side::Top => {
            let x = along(f.x, f.w);
            [(x - s, bottom), (x, bottom + s), (x + s, bottom)]
        }
        Side::Right => {
            let y = along(f.y, f.h);
            [(left, y - s), (left - s, y), (left, y + s)]
        }
        Side::Left => {
            let y = along(f.y, f.h);
            [(right, y - s), (right + s, y), (right, y + s)]
        }
    })
}

/// An island's fill in `t.island`, with `t.island_border` of `outline` inside its edge, and
/// the `arrow` out of that edge drawn as part of the fill: the outline goes round the arrow,
/// not under it.
fn draw_island<C: Canvas>(
    ctx: &mut C,
    t: &Theme,
    outline: Rgba,
    fill: crate::widget::Rect,
    arrow: Option<[(f64, f64); 3]>,
) {
    let border = t.island_border;
    ctx.set_paint(color(t.island));
    ctx.fill_path(&rounded(fill, 0.0, t.island_radius));
    if border > 0.0 {
        ctx.set_stroke(Stroke::new(f64::from(border)));
        ctx.set_paint(color(outline));
        ctx.stroke_path(&rounded(fill, -border / 2.0, t.island_radius));
    }
    let Some([a, tip, b]) = arrow else {
        return;
    };
    // The base sinks into the fill by the border's width, so that the arrow's fill covers the
    // outline where the two meet.
    let (mx, my) = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let (dx, dy) = (mx - tip.0, my - tip.1);
    let length = dx.hypot(dy).max(f64::EPSILON);
    let sink = f64::from(border) / length;
    let inner = |p: (f64, f64)| (p.0 + dx * sink, p.1 + dy * sink);
    let mut path = BezPath::new();
    path.move_to(inner(a));
    path.line_to(tip);
    path.line_to(inner(b));
    path.close_path();
    ctx.set_paint(color(t.island));
    ctx.fill_path(&path);
    if border > 0.0 {
        let mut sides = BezPath::new();
        sides.move_to(a);
        sides.line_to(tip);
        sides.line_to(b);
        ctx.set_paint(color(outline));
        ctx.stroke_path(&sides);
    }
}

/// Draws `image` in the middle of `r`, fitted to a square of `side` logical pixels with its
/// aspect ratio kept.
fn draw_icon<C: Canvas>(
    ctx: &mut C,
    resources: &mut C::Resources,
    image: &crate::icon::Image,
    r: crate::widget::Rect,
    side: f32,
) {
    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
    let side = f64::from(side);
    let fit = (side / w).min(side / h);
    let (w, h) = (w * fit, h * fit);
    let x = f64::from(r.center_x()) - w / 2.0;
    let y = f64::from(r.y + r.h / 2.0) - h / 2.0;
    ctx.fill_image(resources, &Rect::new(x, y, x + w, y + h), image.pixmap());
}

fn draw_text<C: Canvas>(
    ctx: &mut C,
    resources: &mut C::Resources,
    layout: &Layout<Brush>,
    (x, y): (f32, f32),
    paint: Rgba,
) -> Result<(), Error> {
    ctx.set_paint(color(paint));
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let glyphs = run.positioned_glyphs().map(|g| Glyph {
                id: g.id,
                x: x + g.x,
                y: y + g.y,
            });
            ctx.glyphs(resources, run.run().font(), run.run().font_size(), glyphs)?;
            // An input method's preedit is underlined, from the font's own metrics.
            if let Some(underline) = &run.style().underline {
                let metrics = run.run().font_metrics();
                let size = underline.size.unwrap_or(metrics.underline_size).max(1.0);
                let offset = underline.offset.unwrap_or(metrics.underline_offset);
                let top = y + run.baseline() - offset;
                let left = x + run.offset();
                ctx.fill_rect(&Rect::new(
                    f64::from(left),
                    f64::from(top),
                    f64::from(left + run.advance()),
                    f64::from(top + size),
                ));
            }
        }
    }
    Ok(())
}

/// "Zoom" (fill and crop), as `athanor-wallpaper`'s `zoom` computes it (doc_session_daemons.md
/// SD6), which this crate cannot depend on: the centred part of an `image` (width, height) with
/// the aspect of the `buffer`, as x, y, width and height in image pixels, rounded down, so that
/// scaling it to the buffer may stretch it by less than one image pixel. `None` when either has
/// a zero side.
fn zoom(image: (u32, u32), buffer: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let ((iw, ih), (bw, bh)) = (image, buffer);
    if iw == 0 || ih == 0 || bw == 0 || bh == 0 {
        return None;
    }
    let (iw, ih, bw, bh) = (u64::from(iw), u64::from(ih), u64::from(bw), u64::from(bh));
    // The image is wider than the buffer when iw/ih > bw/bh: cut the sides, else top and bottom.
    let (width, height) = if iw * bh > ih * bw {
        ((ih * bw / bh).max(1), ih)
    } else {
        (iw, (iw * bh / bw).max(1))
    };
    // Each value is at most the image's side, so it fits in u32.
    let narrow = |v: u64| u32::try_from(v).ok();
    Some((
        narrow((iw - width) / 2)?,
        narrow((ih - height) / 2)?,
        narrow(width)?,
        narrow(height)?,
    ))
}

/// Lays the window out and draws it with vello_cpu at `scale` physical pixels per logical pixel.
pub fn render(ui: &mut Ui, scale: f32) -> Result<Pixmap, Error> {
    let (width, height) = layout(ui, scale)?;
    let mut pixmap = Pixmap::new(width, height);
    draw_laid_out(ui, scale, &mut pixmap)?;
    Ok(pixmap)
}

/// Draws the window, laid out at `scale` by [`layout`], into `target` of the size [`layout`]
/// returned, in premultiplied RGBA: every pixel is written, so what `target` held before never
/// shows through. The driver draws so into a reused `wl_shm` buffer, [`render`] into a new pixmap.
pub(crate) fn draw_laid_out<'a>(
    ui: &mut Ui,
    scale: f32,
    target: impl Into<PixmapMut<'a>>,
) -> Result<(), Error> {
    let target = target.into();
    let mut ctx = RenderContext::new(target.width(), target.height());
    let mut resources = vello_cpu::Resources::new();
    paint(ui, scale, &mut ctx, &mut resources)?;
    ctx.flush();
    ctx.render(target, &mut resources);
    Ok(())
}

/// [`render`] for a window laid out at `size` logical pixels, as the driver lays out one that
/// takes the size the compositor configures, a lock surface or a layer surface on all four
/// edges: a test or a golden draws it at an output's size.
pub fn render_configured(ui: &mut Ui, size: (f32, f32), scale: f32) -> Result<Pixmap, Error> {
    ui.configured = size;
    render(ui, scale)
}

/// Lays the window out; returns its size in physical pixels at `scale`, one logical pixel at
/// least along each axis: wl_shm refuses an empty buffer, and the refusal ends the connection.
pub fn layout(ui: &mut Ui, scale: f32) -> Result<(u16, u16), Error> {
    if !(scale.is_finite() && scale > 0.0) {
        return Err(format!("scale {scale} is not a positive number").into());
    }
    // Whole logical pixels: an integer buffer scale then divides the buffer, as wl_surface
    // requires, and the background covers every pixel.
    let (w, h) = ui.layout();
    Ok((physical(w.max(1.0), scale)?, physical(h.max(1.0), scale)?))
}

/// `logical` pixels, rounded up to whole ones, in physical pixels at `scale`, as
/// wp_fractional_scale_v1 computes them: in integers from the scale's 120ths, rounding half away
/// from zero. Integer scales give an exact multiple.
pub(crate) fn physical(logical: f32, scale: f32) -> Result<u16, Error> {
    let scale120 = ((scale * 120.0).round() as u64).max(1);
    let logical = logical.ceil() as u64;
    Ok(u16::try_from((logical * scale120 + 60) / 120)?)
}

/// Draws the window, laid out by [`layout`], on `ctx` at `scale`.
pub fn paint<C: Canvas>(
    ui: &mut Ui,
    scale: f32,
    ctx: &mut C,
    resources: &mut C::Resources,
) -> Result<(), Error> {
    let (w, h) = ui.size();
    let (w, h) = (w.ceil(), h.ceil());
    // The surface's motion: everything, the background included, in one layer at its opacity
    // and moved by its offset. At rest neither the layer nor the move is made.
    let pose = ui.pose;
    let faded = pose.opacity < 1.0;
    if faded {
        ctx.push_opacity_layer(pose.opacity.max(0.0));
    }
    let (dx, dy) = pose.offset;
    ctx.set_transform(
        Affine::scale(f64::from(scale)) * Affine::translate((f64::from(dx), f64::from(dy))),
    );
    let t = ui.theme.clone();
    ctx.set_paint(color(t.background));
    ctx.fill_rect(&Rect::new(0.0, 0.0, f64::from(w), f64::from(h)));
    if let Some(backdrop) = &t.backdrop {
        paint_backdrop(ctx, backdrop, f64::from(w), f64::from(h));
    }

    let (focus, hover) = (ui.focus, ui.hovered());
    let order = paint_order(ui);
    // The insensitive subtree being drawn in its layer, and where it starts in `order`.
    let mut faint: Option<(WidgetId, usize)> = None;
    for (n, &(id, root)) in order.iter().enumerate() {
        if faint.map(|(r, _)| r) != root {
            if let Some((_, start)) = faint.take() {
                indicators(ui, ctx, order[start..n].iter().map(|&(w, _)| w));
                ctx.pop_layer();
            }
            if let Some(root) = root {
                ctx.push_opacity_layer(INSENSITIVE);
                faint = Some((root, n));
            }
        }
        // Inside a scroll, only what its viewport shows.
        let clip = ui.clip(id);
        if clip.is_some_and(|c| !overlaps(ui.widgets[id].rect, c)) {
            continue;
        }
        let clips = clip.map_or(0, |view| push_scroll_clips(ui, ctx, id, view));
        let (flat, island) = (ui.is_flat(id), ui.island_fill(id));
        // A calendar's line goes under its heading, its first child.
        let heading = match ui.widgets[id].kind {
            Kind::Calendar(_) => ui.widgets[id].children.first().map(|&h| ui.widgets[h].rect),
            _ => None,
        };
        // A menu entry's label starts past the marks of its menu, as GTK's indicator size group.
        let indent = match ui.widgets[id].kind {
            Kind::MenuItem(_) | Kind::MenuEntry { .. } => ui.widgets[id]
                .parent
                .map_or(0.0, |menu| ui.menu_indent(menu)),
            _ => 0.0,
        };
        // The top of a preference row's second line, which its title sits on (Ui::switch_row).
        let second_line = ui
            .switch_line(id)
            .and_then(|_| ui.visible_children(id).first().copied());
        let second_line = second_line
            .and_then(|line| ui.widgets.get(line))
            .map(|w| w.rect.y);
        // A trusted password field's eye and Caps Lock warning (Ui::field_aids).
        let (aids, text_rect) = (ui.field_aids(id), ui.field_text_rect(id));
        let widget = &mut ui.widgets[id];
        let r = widget.rect;
        match &mut widget.kind {
            Kind::Column
            | Kind::Row
            | Kind::Inline { .. }
            | Kind::CenterBox
            | Kind::Fixed { .. }
            | Kind::Group(_)
            | Kind::Alert(_)
            | Kind::Menu
            | Kind::TimeEntry(_)
            | Kind::Scroll { .. } => {}
            // A spin button as GTK4 draws one: the field's view with its border, the value at
            // its start, and the − and + in squares at its end, each behind a line.
            Kind::TimeField(_) => {
                ctx.set_paint(color(t.view));
                ctx.fill_path(&rounded(r, 0.0, t.radius));
                ctx.set_paint(color(t.border));
                ctx.set_stroke(Stroke::new(1.0));
                ctx.stroke_path(&rounded(r, -0.5, t.radius));
                if let Some(layout) = &widget.text {
                    let at = (r.x + t.padding, r.y + (r.h - layout.height()) / 2.0);
                    draw_text(ctx, resources, layout, at, t.text)?;
                }
                let side = f64::from(r.h);
                let (top, bottom) = (f64::from(r.y), f64::from(r.bottom()));
                let arm = f64::from(t.font_size) * 0.35;
                let cy = f64::from(r.y + r.h / 2.0);
                for n in [2.0, 1.0] {
                    let left = f64::from(r.x + r.w) - n * side;
                    ctx.set_paint(color(t.border));
                    ctx.fill_rect(&Rect::new(left, top + 1.0, left + 1.0, bottom - 1.0));
                    let cx = left + side / 2.0;
                    let mut lines = vec![Line::new((cx - arm, cy), (cx + arm, cy))];
                    if n == 1.0 {
                        lines.push(Line::new((cx, cy - arm), (cx, cy + arm)));
                    }
                    ctx.set_paint(color(t.text));
                    ctx.set_stroke(Stroke::new(1.5));
                    for line in lines {
                        ctx.stroke_path(&line.to_path(0.1));
                    }
                }
            }
            // A line under its heading, as GTK's header border.
            Kind::Calendar(_) => {
                if let Some(h) = heading {
                    let y = f64::from((h.bottom() + t.gap / 2.0).floor());
                    ctx.set_paint(color(t.border));
                    ctx.fill_rect(&Rect::new(f64::from(r.x), y, f64::from(r.x + r.w), y + 1.0));
                }
            }
            Kind::Arrangement(_) => {}
            // The focused output, which is the selected one, in the text colour.
            Kind::Output(_) => {
                let colours = t.output_colours(focus == Some(id));
                ctx.set_paint(color(colours.fill));
                ctx.fill_path(&rounded(r, 0.0, t.radius));
                ctx.set_paint(color(colours.outline));
                ctx.set_stroke(Stroke::new(1.0));
                ctx.stroke_path(&rounded(r, -0.5, t.radius));
                if let Some(layout) = &widget.text {
                    let at = (
                        r.x + (r.w - layout.width()) / 2.0,
                        r.y + (r.h - layout.height()) / 2.0,
                    );
                    draw_text(ctx, resources, layout, at, colours.label)?;
                }
            }
            Kind::CalendarCell(cell) => {
                let mark = cell.day.unwrap_or_default();
                let ink = if mark.selected {
                    ctx.set_paint(color(t.accent));
                    ctx.fill_path(&rounded(r, 0.0, t.radius));
                    t.on_accent
                } else if mark.other {
                    mix(t.background, t.text, OTHER_MONTH)
                } else {
                    t.text
                };
                if mark.today && !mark.selected {
                    ctx.set_paint(color(t.accent));
                    let y = f64::from(r.bottom()) - 2.0;
                    ctx.fill_rect(&Rect::new(f64::from(r.x), y, f64::from(r.x + r.w), y + 2.0));
                }
                if let Some(layout) = &widget.text {
                    let at = (
                        r.x + (r.w - layout.width()) / 2.0,
                        r.y + (r.h - layout.height()) / 2.0,
                    );
                    draw_text(ctx, resources, layout, at, ink)?;
                }
            }
            Kind::Island { .. } => {
                if let Some(fill) = island {
                    let outline = ui.widgets[id].ink.unwrap_or(t.border);
                    draw_island(ctx, &t, outline, fill, arrow(ui, id, fill));
                }
            }
            // Flat, filled only under the pointer or while its popup is open, as GTK's checked
            // menu button, with its image in the middle and the line of a focused application
            // along its indicator's side.
            Kind::IconButton {
                image,
                size,
                indicator,
                ..
            } => {
                if hover == Some(id) || widget.expanded == Some(true) {
                    ctx.set_paint(color(mix(t.island, t.text, 2.0 * HOVER)));
                    ctx.fill_path(&rounded(r, 0.0, t.radius));
                }
                let (w, h) = (f64::from(image.width()), f64::from(image.height()));
                let side = f64::from(*size);
                let fit = (side / w).min(side / h);
                let (w, h) = (w * fit, h * fit);
                let x = f64::from(r.center_x()) - w / 2.0;
                let y = f64::from(r.y + r.h / 2.0) - h / 2.0;
                ctx.fill_image(resources, &Rect::new(x, y, x + w, y + h), image.pixmap());
                if let Some(side) = indicator {
                    let (x0, y0, x1, y1) = (
                        f64::from(r.x),
                        f64::from(r.y),
                        f64::from(r.x + r.w),
                        f64::from(r.bottom()),
                    );
                    let line = match side {
                        Side::Top => Rect::new(x0, y0, x1, y0 + INDICATOR),
                        Side::Bottom => Rect::new(x0, y1 - INDICATOR, x1, y1),
                        Side::Left => Rect::new(x0, y0, x0 + INDICATOR, y1),
                        Side::Right => Rect::new(x1 - INDICATOR, y0, x1, y1),
                    };
                    ctx.set_paint(color(t.accent));
                    ctx.fill_rect(&line);
                }
            }
            // Flat as an icon button, its image then its text centred together, mirrored in
            // right to left.
            Kind::LabelledButton { image, size, .. } => {
                if hover == Some(id) || widget.expanded == Some(true) {
                    ctx.set_paint(color(mix(t.island, t.text, 2.0 * HOVER)));
                    ctx.fill_path(&rounded(r, 0.0, t.radius));
                }
                let side = image.as_ref().map_or(0.0, |_| *size);
                let (image_x, text_x) = crate::widget::labelled::places(
                    (r.x, r.w),
                    image.as_ref().map(|_| side),
                    widget.text.as_ref().map(|l| l.width()),
                    t.gap,
                    ui.rtl,
                );
                if let Some(image) = image {
                    let (w, h) = (f64::from(image.width()), f64::from(image.height()));
                    let fit = (f64::from(side) / w).min(f64::from(side) / h);
                    let (w, h) = (w * fit, h * fit);
                    let x = f64::from(image_x + side / 2.0) - w / 2.0;
                    let y = f64::from(r.y + r.h / 2.0) - h / 2.0;
                    ctx.fill_image(resources, &Rect::new(x, y, x + w, y + h), image.pixmap());
                }
                if let Some(layout) = &widget.text {
                    let at = (text_x, r.y + (r.h - layout.height()) / 2.0);
                    draw_text(ctx, resources, layout, at, t.text)?;
                }
            }
            // The view's sheet under its rows, as GTK's list.
            Kind::List { .. } => {
                ctx.set_paint(color(t.view));
                ctx.fill_path(&rounded(r, 0.0, t.radius));
            }
            // A row with its text at the start edge: tinted with the accent when selected, and
            // toward the text under the pointer. A heading is neither.
            Kind::ListRow(_) | Kind::ListHeading(_) => {
                let selected = widget.parent.and_then(|l| ui.selected(l)) == Some(id);
                let fill = if selected {
                    Some(mix(t.view, t.accent, SELECTED))
                } else {
                    None
                };
                let fill = match (fill, hover == Some(id)) {
                    (fill, true) => Some(mix(fill.unwrap_or(t.view), t.text, HOVER)),
                    (fill, false) => fill,
                };
                if let Some(fill) = fill {
                    ctx.set_paint(color(fill));
                    ctx.fill_path(&rounded(r, -1.0, t.radius - 1.0));
                }
                if selected && ui.marks_selection(id) {
                    draw_selection_ring(ctx, ui, id, &t);
                }
                let widget = &ui.widgets[id];
                if let Some(layout) = &widget.text {
                    // A text that wraps is already set to the start edge of its room.
                    let x = if ui.rtl && widget.wrap.is_none() {
                        r.x + r.w - t.padding - layout.width()
                    } else {
                        r.x + t.padding
                    };
                    let at = (x, r.y + (r.h - layout.height()) / 2.0);
                    draw_text(ctx, resources, layout, at, t.text)?;
                }
            }
            Kind::Separator => {
                let y = f64::from((r.y + r.h / 2.0).floor());
                ctx.set_paint(color(t.border));
                ctx.fill_rect(&Rect::new(f64::from(r.x), y, f64::from(r.x + r.w), y + 1.0));
            }
            // A flat row with its label at the start edge, after the room its menu leaves for
            // the marks, filled only under the pointer; a check, a radio or the way back from a
            // submenu at the start edge, a submenu's arrow at the end edge.
            Kind::MenuItem(_) | Kind::MenuEntry { .. } => {
                if hover == Some(id) {
                    ctx.set_paint(color(mix(t.background, t.text, 2.0 * HOVER)));
                    ctx.fill_path(&rounded(r, 0.0, t.radius));
                }
                let inner = WRect {
                    x: r.x + t.padding,
                    w: r.w - 2.0 * t.padding,
                    ..r
                };
                let size = mark_size(false, t.font_size);
                let start = mark_rect(inner, ui.rtl, size, false);
                let end = mark_rect(inner, ui.rtl, size, true);
                let hovered = hover == Some(id);
                let mark = match widget.kind {
                    Kind::MenuEntry { mark, .. } => Some(mark),
                    _ => None,
                };
                match mark {
                    Some(Mark::Check(active)) => {
                        draw_check(ctx, &t, start, start.h / 4.0, active, hovered);
                    }
                    Some(Mark::Radio(active)) => draw_radio(ctx, &t, start, active, hovered),
                    Some(Mark::Submenu(_)) => draw_arrow(ctx, end, ui.rtl, t.text),
                    Some(Mark::Back(_)) => draw_arrow(ctx, start, !ui.rtl, t.text),
                    None => {}
                }
                if let Some(layout) = &widget.text {
                    let x = match (mark, ui.rtl) {
                        // A submenu's title is centred, as GTK's.
                        (Some(Mark::Back(_)), _) => r.x + (r.w - layout.width()) / 2.0,
                        (_, true) => inner.x + inner.w - indent - layout.width(),
                        (_, false) => inner.x + indent,
                    };
                    let at = (x, r.y + (r.h - layout.height()) / 2.0);
                    draw_text(ctx, resources, layout, at, t.text)?;
                }
                if let Some(accel_layout) = &widget.accel_text {
                    let end_arrow = match mark {
                        Some(Mark::Submenu(_)) => t.gap + size.0,
                        _ => 0.0,
                    };
                    let ax = if ui.rtl {
                        inner.x + end_arrow
                    } else {
                        inner.x + inner.w - end_arrow - accel_layout.width()
                    };
                    let ay = r.y + (r.h - accel_layout.height()) / 2.0;
                    draw_text(
                        ctx,
                        resources,
                        accel_layout,
                        (ax, ay),
                        // The label's own ink: a dimmed one fell below 4.5:1 (doc_accessibility).
                        t.text,
                    )?;
                }
            }
            Kind::TitleBar => {
                ctx.set_paint(color(t.title_bar));
                ctx.fill_rect(&Rect::new(
                    f64::from(r.x),
                    f64::from(r.y),
                    f64::from(r.x + r.w),
                    f64::from(r.bottom()),
                ));
                ctx.set_paint(color(t.border));
                ctx.fill_rect(&Rect::new(
                    f64::from(r.x),
                    f64::from(r.bottom() - 1.0),
                    f64::from(r.x + r.w),
                    f64::from(r.bottom()),
                ));
            }
            // A round button with its mark drawn as lines, as GTK's symbolic icons; a bare one
            // is filled only under the pointer, as GTK's header bar buttons.
            Kind::WindowButton(button) => {
                let (cx, cy) = (f64::from(r.center_x()), f64::from(r.y + r.h / 2.0));
                let bare = t.title_bar_style == TitleBarStyle::Bare;
                let fill = match (hover == Some(id), bare) {
                    (true, true) => Some(mix(t.title_bar, t.text, HOVER)),
                    (true, false) => Some(mix(t.surface, t.text, HOVER)),
                    (false, true) => None,
                    (false, false) => Some(t.surface),
                };
                if let Some(fill) = fill {
                    ctx.set_paint(color(fill));
                    ctx.fill_path(&Circle::new((cx, cy), f64::from(r.w / 2.0)).to_path(0.1));
                }
                let arm = f64::from(r.w) * 0.16;
                let lines = match button {
                    WindowButton::Minimize => {
                        vec![Line::new((cx - arm, cy + arm), (cx + arm, cy + arm))]
                    }
                    WindowButton::Close => vec![
                        Line::new((cx - arm, cy - arm), (cx + arm, cy + arm)),
                        Line::new((cx + arm, cy - arm), (cx - arm, cy + arm)),
                    ],
                };
                ctx.set_paint(color(t.text));
                ctx.set_stroke(Stroke::new(1.5));
                for line in lines {
                    ctx.stroke_path(&line.to_path(0.1));
                }
            }
            Kind::Image { image, .. } => {
                ctx.fill_image(resources, &fitted(image, r), image.pixmap());
            }
            Kind::Swatch { colour, .. } => {
                let centre = (f64::from(r.x + r.w / 2.0), f64::from(r.y + r.h / 2.0));
                ctx.set_paint(color(*colour));
                ctx.fill_path(&Circle::new(centre, f64::from(r.w.min(r.h) / 2.0)).to_path(0.1));
            }
            Kind::Picture { image, .. } => {
                // Whole physical pixels that cover the rectangle, so that no edge is left
                // half drawn at a fractional scale, and pixels scaled to that size beforehand
                // are drawn one to one.
                let s = f64::from(scale);
                let (x0, y0) = ((f64::from(r.x) * s).floor(), (f64::from(r.y) * s).floor());
                let x1 = (f64::from(r.x + r.w) * s).ceil();
                let y1 = (f64::from(r.y + r.h) * s).ceil();
                let buffer = ((x1 - x0) as u32, (y1 - y0) as u32);
                let size = (u32::from(image.width()), u32::from(image.height()));
                if let Some((cx, cy, cw, ch)) = zoom(size, buffer) {
                    let part = Rect::new(
                        f64::from(cx),
                        f64::from(cy),
                        f64::from(cx + cw),
                        f64::from(cy + ch),
                    );
                    let rect = Rect::new(x0 / s, y0 / s, x1 / s, y1 / s);
                    ctx.fill_image_part(resources, &rect, image.pixmap(), &part);
                }
            }
            Kind::Label(_) | Kind::Tooltip(_) => {
                if let Some(layout) = &widget.text {
                    let ink = widget.ink.unwrap_or(t.text);
                    draw_text(ctx, resources, layout, (r.x, r.y), ink)?;
                }
            }
            // A button a menu holds reads as one of its rows.
            Kind::Button(_) if flat => {
                if hover == Some(id) {
                    ctx.set_paint(color(mix(t.background, t.text, 2.0 * HOVER)));
                    ctx.fill_path(&rounded(r, 0.0, t.radius));
                }
                if let Some(layout) = &widget.text {
                    let x = if ui.rtl {
                        r.x + r.w - t.padding - layout.width()
                    } else {
                        r.x + t.padding
                    };
                    let at = (x, r.y + (r.h - layout.height()) / 2.0);
                    draw_text(ctx, resources, layout, at, t.text)?;
                }
            }
            // A radio: one choice of several, drawn as GTK's radio check button rather than as
            // an on/off toggle, a disc at the start edge and the label after it; the chosen one's
            // disc takes the accent.
            Kind::Toggle {
                active,
                radio: true,
                ..
            } => {
                let size = mark_size(false, t.font_size);
                let mark = mark_rect(r, ui.rtl, size, false);
                draw_radio(ctx, &t, mark, *active, hover == Some(id));
                if let Some(layout) = &widget.text {
                    let x = label_x(r, mark, ui.rtl, false, t.gap, layout.width());
                    let y = r.y + (r.h - layout.height()) / 2.0;
                    draw_text(ctx, resources, layout, (x, y), t.text)?;
                }
            }
            // A drop-down: a raised button, its chosen item at the start edge and a downward
            // chevron at the end edge, as GTK's DropDown.
            Kind::DropDown(_) => {
                let fill = if hover == Some(id) {
                    mix(t.surface, t.text, HOVER)
                } else {
                    t.surface
                };
                ctx.set_paint(color(fill));
                ctx.fill_path(&rounded(r, 0.0, t.radius));
                let arrow = t.font_size * crate::drop_down::ARROW;
                let text_w = widget.text.as_ref().map_or(0.0, |layout| layout.width());
                let (x, ax) = crate::drop_down::spots(r, text_w, arrow, t.padding, ui.rtl);
                if let Some(layout) = &widget.text {
                    let at = (x, r.y + (r.h - layout.height()) / 2.0);
                    draw_text(ctx, resources, layout, at, t.text)?;
                }
                let (ax, ay) = (f64::from(ax), f64::from(r.y + r.h / 2.0));
                let a = f64::from(arrow);
                let mut chevron = BezPath::new();
                chevron.move_to((ax + a * 0.2, ay - a * 0.15));
                chevron.line_to((ax + a * 0.5, ay + a * 0.15));
                chevron.line_to((ax + a * 0.8, ay - a * 0.15));
                ctx.set_paint(color(t.text));
                ctx.set_stroke(Stroke::new(1.5));
                ctx.stroke_path(&chevron);
            }
            Kind::Button(_) | Kind::Toggle { .. } | Kind::Shortcut(_) => {
                let active = matches!(widget.kind, Kind::Toggle { active: true, .. });
                let (fill, ink) = if active {
                    (t.accent, t.on_accent)
                } else {
                    (t.surface, t.text)
                };
                let fill = if hover == Some(id) {
                    mix(fill, ink, HOVER)
                } else {
                    fill
                };
                // The outline, as GTK's border: the fill inside it, the radius its outer edge's.
                let border = t.control_border;
                if border > 0.0 {
                    ctx.set_paint(color(if active { t.accent } else { t.border }));
                    ctx.fill_path(&rounded(r, 0.0, t.radius));
                }
                ctx.set_paint(color(fill));
                ctx.fill_path(&rounded(r, -border, t.radius));
                if let Some(layout) = &widget.text {
                    let at = (
                        r.x + (r.w - layout.width()) / 2.0,
                        r.y + (r.h - layout.height()) / 2.0,
                    );
                    draw_text(ctx, resources, layout, at, ink)?;
                }
            }
            // A tile: the controls' fill, its icon's disc in the accent only while it is on
            // (VL10), and the title over the second line after the disc.
            Kind::Tile(tile) => {
                let fill = if hover == Some(id) {
                    mix(t.surface, t.text, HOVER)
                } else {
                    t.surface
                };
                ctx.set_paint(color(fill));
                ctx.fill_path(&rounded(r, 0.0, crate::tile::RADIUS));
                let disc = crate::tile::disc(r, t.padding, ui.rtl);
                // The glyph is in the ink of the disc: Tile::glyph.
                let disc_fill = if tile.active {
                    t.accent
                } else {
                    mix(t.surface, t.text, 2.0 * HOVER)
                };
                let centre = (f64::from(disc.center_x()), f64::from(disc.y + disc.h / 2.0));
                ctx.set_paint(color(disc_fill));
                ctx.fill_path(&Circle::new(centre, f64::from(disc.w / 2.0)).to_path(0.1));
                if let Some(glyph) = tile.glyph() {
                    draw_icon(ctx, resources, glyph, disc, crate::tile::GLYPH);
                }
                if let (Some(first), Some(second)) = (&widget.text, &tile.second) {
                    let top = r.y + (r.h - first.height() - second.height()) / 2.0;
                    let x = crate::tile::line_origin(r, t.padding, t.gap, ui.rtl, first);
                    draw_text(ctx, resources, first, (x, top), t.text)?;
                    let x = crate::tile::line_origin(r, t.padding, t.gap, ui.rtl, second);
                    draw_text(ctx, resources, second, (x, top + first.height()), t.text)?;
                }
            }
            // An icon toggle: raised, as a button, and darker or lighter toward its text while
            // it is on, without the accent (VL10).
            Kind::IconToggle(toggle) => {
                let base = if toggle.active {
                    mix(t.surface, t.text, crate::icon_toggle::ON)
                } else {
                    t.surface
                };
                let fill = if hover == Some(id) {
                    mix(base, t.text, HOVER)
                } else {
                    base
                };
                ctx.set_paint(color(fill));
                ctx.fill_path(&rounded(r, 0.0, t.radius));
                draw_icon(ctx, resources, &toggle.image, r, toggle.size);
            }
            Kind::Check { active, .. } | Kind::Switch { active, .. } => {
                let active = *active;
                let is_switch = matches!(widget.kind, Kind::Switch { .. });
                let size = mark_size(is_switch, t.font_size);
                let mark = mark_rect(r, ui.rtl, size, is_switch);
                if is_switch {
                    let colours = t.switch_colours(active, hover == Some(id));
                    let radius = mark.h / 2.0;
                    ctx.set_paint(color(colours.track));
                    ctx.fill_path(&rounded(mark, 0.0, radius));
                    ctx.set_paint(color(colours.outline));
                    ctx.set_stroke(Stroke::new(1.0));
                    ctx.stroke_path(&rounded(mark, -0.5, radius));
                    let knob = knob_rect(mark, ui.rtl, active);
                    let centre = (f64::from(knob.center_x()), f64::from(knob.y + knob.h / 2.0));
                    ctx.set_paint(color(colours.knob));
                    ctx.fill_path(&Circle::new(centre, f64::from(knob.w / 2.0)).to_path(0.1));
                } else {
                    draw_check(ctx, &t, mark, mark.h / 4.0, active, hover == Some(id));
                }
                if let Some(layout) = &widget.text {
                    let x = label_x(r, mark, ui.rtl, is_switch, t.gap, layout.width());
                    // Above a preference row's second line, or centred alone.
                    let y = second_line.map_or(r.y + (r.h - layout.height()) / 2.0, |top| {
                        top - layout.height()
                    });
                    draw_text(ctx, resources, layout, (x, y), t.text)?;
                }
            }
            // A track, filled with the accent from min to the knob, and a round knob on it.
            Kind::Slider(slider) => {
                let d = slider_knob(t.font_size);
                let fraction = (slider.value - slider.min) / (slider.max - slider.min);
                let x_min = slider_knob_x(r, ui.rtl, t.font_size, 0.0);
                let x_knob = slider_knob_x(r, ui.rtl, t.font_size, fraction);
                let x_max = slider_knob_x(r, ui.rtl, t.font_size, 1.0);
                let (cy, thick) = (r.y + r.h / 2.0, 4.0);
                let bar = |from: f32, to: f32| crate::widget::Rect {
                    x: from.min(to),
                    y: cy - thick / 2.0,
                    w: (to - from).abs(),
                    h: thick,
                };
                ctx.set_paint(color(t.border));
                ctx.fill_path(&rounded(bar(x_min, x_max), 0.0, thick / 2.0));
                ctx.set_paint(color(t.accent));
                ctx.fill_path(&rounded(bar(x_min, x_knob), 0.0, thick / 2.0));
                let knob = Circle::new((f64::from(x_knob), f64::from(cy)), f64::from(d / 2.0));
                let fill = if hover == Some(id) {
                    mix(t.on_accent, t.text, HOVER)
                } else {
                    t.on_accent
                };
                ctx.set_paint(color(fill));
                ctx.fill_path(&knob.to_path(0.1));
                ctx.set_paint(color(t.border));
                ctx.set_stroke(Stroke::new(1.0));
                let edge = Circle::new(knob.center, knob.radius - 0.5);
                ctx.stroke_path(&edge.to_path(0.1));
            }
            // A track from 0 to max, filled with the accent up to the full mark and with the
            // warning colour beyond it.
            Kind::Level(level) => {
                let at = |value: f64| {
                    let along = (value / level.max) as f32 * r.w;
                    if ui.rtl {
                        r.x + r.w - along
                    } else {
                        r.x + along
                    }
                };
                let (cy, thick) = (r.y + r.h / 2.0, 4.0);
                let bar = |from: f64, to: f64| {
                    let (from, to) = (at(from), at(to));
                    let rect = crate::widget::Rect {
                        x: from.min(to),
                        y: cy - thick / 2.0,
                        w: (to - from).abs(),
                        h: thick,
                    };
                    rounded(rect, 0.0, thick / 2.0)
                };
                ctx.set_paint(color(t.border));
                ctx.fill_path(&bar(0.0, level.max));
                if level.value > level.full {
                    ctx.set_paint(color(t.warning));
                    ctx.fill_path(&bar(level.full, level.value));
                }
                ctx.set_paint(color(t.accent));
                ctx.fill_path(&bar(0.0, level.value.min(level.full)));
            }
            Kind::Field(field) | Kind::TextArea(field) => {
                ctx.set_paint(color(t.view));
                ctx.fill_path(&rounded(r, 0.0, t.radius));
                ctx.set_paint(color(t.border));
                ctx.set_stroke(Stroke::new(1.0));
                ctx.stroke_path(&rounded(r, -0.5, t.radius));
                // A text area's lines are laid out at its width, which aligns them to the start
                // edge; it shows them from its scroll offset down. A single line follows its
                // caret.
                let inside = (t.padding, ui.rtl);
                let (x, y) = field.origin(&mut ui.text, text_rect, inside, focus == Some(id));
                let layout = field.drawn_layout(&mut ui.text);
                // Text longer than the field stays inside it, and out of the squares of its
                // aids at the end edge; the selection is filled under it.
                ctx.push_clip_path(&rounded(text_rect, 0.0, t.radius));
                ctx.set_paint(color(mix(t.view, t.accent, SELECTED_TEXT)));
                for b in field.selection_boxes() {
                    let (x, y) = (f64::from(x), f64::from(y));
                    ctx.fill_rect(&Rect::new(b.x0 + x, b.y0 + y, b.x1 + x, b.y1 + y));
                }
                draw_text(ctx, resources, &layout, (x, y), t.text)?;
                // The placeholder, dimmed, in an empty field, where its text would start.
                let empty = field.shown().is_empty() && !field.is_composing();
                if empty && !field.placeholder.is_empty() {
                    let style = TextStyle::default();
                    let hint = ui
                        .text
                        .layout(&field.placeholder, t.font_size, ui.rtl, &style);
                    let hint_x = if ui.rtl {
                        r.x + r.w - t.padding - hint.width()
                    } else {
                        r.x + t.padding
                    };
                    let dim = mix(t.view, t.text, INSENSITIVE);
                    draw_text(ctx, resources, &hint, (hint_x, y), dim)?;
                }
                if focus == Some(id) {
                    if let Some(c) = field.caret(&mut ui.text, 1.5) {
                        let (x, y) = (f64::from(x), f64::from(y));
                        ctx.set_paint(color(t.text));
                        ctx.fill_rect(&Rect::new(c.x0 + x, c.y0 + y, c.x1 + x, c.y1 + y));
                    }
                }
                ctx.pop_clip();
                if let Some(&eye) = aids.first() {
                    draw_eye(ctx, &t, eye, field.is_peeking());
                }
                if let Some(&caps) = aids.get(1) {
                    draw_caps_lock(ctx, &t, caps);
                }
            }
        }
        if focus == Some(id) && ui.quiet_focus != Some(id) {
            // A list row's and a menu item's ring stays inside it, where the list's or menu's
            // edge and a scroll's viewport do not cut it. A tile's follows its larger corners.
            let inside = matches!(ui.widgets[id].kind, Kind::ListRow(_))
                || crate::focus::menu_of(ui, id).is_some();
            let (outset, radius) = if inside {
                (-t.focus_width / 2.0 - 1.0, t.radius - 1.0)
            } else if matches!(ui.widgets[id].kind, Kind::Tile(_)) {
                (t.focus_width, crate::tile::RADIUS)
            } else {
                (t.focus_width, t.radius)
            };
            ctx.set_paint(color(t.focus));
            ctx.set_stroke(Stroke::new(f64::from(t.focus_width)));
            ctx.stroke_path(&rounded(r, outset, radius));
        }
        for _ in 0..clips {
            ctx.pop_clip();
        }
    }
    if let Some((_, start)) = faint {
        indicators(ui, ctx, order[start..].iter().map(|&(w, _)| w));
        ctx.pop_layer();
    }
    let sensitive = order.iter().filter(|&&(_, root)| root.is_none());
    indicators(ui, ctx, sensitive.map(|&(w, _)| w));
    if faded {
        ctx.pop_layer();
    }
    Ok(())
}

/// The visible widgets in the order they are drawn, the order of the tree, each with the
/// topmost insensitive widget above it or itself: the subtree of each such widget is one run
/// of it, which [`paint`] draws in one layer at [`INSENSITIVE`] opacity, as GTK draws an
/// insensitive widget and everything under it as one group.
fn paint_order(ui: &Ui) -> Vec<(WidgetId, Option<WidgetId>)> {
    let mut faint: Vec<Option<WidgetId>> = vec![None; ui.len()];
    let mut order = Vec::with_capacity(ui.len());
    // A parent comes before its children in the order of the tree.
    for id in ui.ids() {
        let widget = &ui.widgets[id];
        let above = widget.parent.and_then(|p| faint[p.index()]);
        faint[id.index()] = above.or((!widget.sensitive).then_some(id));
        if ui.is_visible(id) {
            order.push((id, faint[id.index()]));
        }
    }
    order
}

/// Draws the indicators of the scrolls among `ids` whose content overflows them.
fn indicators<C: Canvas>(ui: &Ui, ctx: &mut C, ids: impl Iterator<Item = WidgetId>) {
    for id in ids {
        if let Some(bar) = scroll_indicator(ui, id) {
            ctx.set_paint(color(ui.theme.border));
            ctx.fill_path(&rounded(bar, 0.0, bar.w / 2.0));
        }
    }
}

/// How much of the accent a selected list row's fill takes.
const SELECTED: f32 = 0.15;

/// How much of the accent the fill behind a field's selected text takes.
const SELECTED_TEXT: f32 = 0.3;

/// Limits what is drawn next to `view`, what the scrolls that hold widget `id` show of it, and
/// says how many clips that took. Its corners are square, so that a text flush with one is whole,
/// but round for a list or a menu, whose sheet and rows end where the viewport cuts them, with
/// their text further in. An island round a scroll cuts what its own corners would.
fn push_scroll_clips<C: Canvas>(
    ui: &Ui,
    ctx: &mut C,
    id: WidgetId,
    view: crate::widget::Rect,
) -> usize {
    let t = &ui.theme;
    let chain = || std::iter::successors(Some(id), |&w| ui.widgets.get(w)?.parent);
    let kind = |w: WidgetId| ui.widgets.get(w).map(|w| &w.kind);
    let outside_scroll = |w: &WidgetId| !matches!(kind(*w), Some(Kind::Scroll { .. }));
    let rows = chain()
        .take_while(outside_scroll)
        .any(|w| matches!(kind(w), Some(Kind::List { .. } | Kind::Menu)));
    ctx.push_clip_path(&rounded(view, 0.0, if rows { t.radius } else { 0.0 }));
    let mut clips: usize = 1;
    let around = chain().skip_while(outside_scroll);
    for fill in around.filter_map(|w| ui.island_fill(w)) {
        if corners_cut(fill, t.island_radius, view) {
            ctx.push_clip_path(&rounded(fill, 0.0, t.island_radius));
            clips = clips.saturating_add(1);
        }
    }
    clips
}

/// Whether the corners of `fill`, round by `radius`, cut any of `view`, which is inside it.
fn corners_cut(fill: crate::widget::Rect, radius: f32, view: crate::widget::Rect) -> bool {
    let side = (view.x - fill.x).min(fill.x + fill.w - view.x - view.w);
    let end = (view.y - fill.y).min(fill.bottom() - view.bottom());
    (radius - side).max(0.0).hypot((radius - end).max(0.0)) > radius
}

/// Whether two rectangles share any area.
fn overlaps(a: crate::widget::Rect, b: crate::widget::Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.bottom() && b.y < a.bottom()
}

/// The thin bar at the end edge of the visible scroll `id` whose content is taller than its
/// viewport: as long as the viewport is of the content, at least 16 logical pixels, and as far
/// down it as the content is scrolled.
fn scroll_indicator(ui: &Ui, id: crate::widget::WidgetId) -> Option<crate::widget::Rect> {
    let Kind::Scroll { height, offset } = ui.widgets[id].kind else {
        return None;
    };
    let content = ui.content_height(id);
    if content <= height || !ui.is_visible(id) {
        return None;
    }
    let (r, w) = (ui.widgets[id].rect, crate::widget::SCROLL_BAR_WIDTH);
    let inset = crate::widget::SCROLL_BAR_INSET;
    let h = (height * height / content).max(16.0).min(height);
    let x = if ui.rtl {
        r.x + inset
    } else {
        r.x + r.w - inset - w
    };
    let y = r.y + (height - h) * offset / (content - height);
    Some(crate::widget::Rect { x, y, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chooser;
    use std::hash::{DefaultHasher, Hash, Hasher};

    fn hash(pixmap: &Pixmap) -> u64 {
        let mut h = DefaultHasher::new();
        pixmap.data_as_u8_slice().hash(&mut h);
        h.finish()
    }

    #[test]
    fn a_window_without_widgets_draws_one_pixel_at_least() -> Result<(), Error> {
        // Without a margin, as a surface whose widgets place themselves by their own margins.
        let theme = crate::Theme {
            margin: 0.0,
            ..crate::Theme::default()
        };
        let mut ui = crate::Ui::new("Hidden", theme, false);
        assert_eq!(ui.layout(), (0.0, 0.0));
        assert_eq!(layout(&mut ui, 1.0)?, (1, 1));
        assert_eq!(layout(&mut ui, 2.0)?, (2, 2));
        let pixmap = render(&mut ui, 1.0)?;
        assert_eq!((pixmap.width(), pixmap.height()), (1, 1));
        Ok(())
    }

    /// A field holding "abc", composed or committed, drawn without focus so no caret shows.
    fn field(composed: bool) -> Result<Pixmap, Error> {
        let mut ui = crate::Ui::new("Field", crate::Theme::default(), false);
        let field = ui.field(crate::Ui::ROOT, "Name", "");
        ui.set_focus(Some(field));
        // The focus stays, as losing it ends the composition; both carets are at the text's end.
        if composed {
            ui.compose("abc", Some((3, 3)));
        } else {
            ui.commit("abc");
        }
        render(&mut ui, 1.0)
    }

    /// A surface of `min` logical pixels with a margin of 0 holding only a picture of `pixels`,
    /// opaque RGB, `width` wide, drawn at `scale`: its pixels as RGB.
    fn picture(
        width: u32,
        pixels: &[[u8; 3]],
        min: (f32, f32),
        scale: f32,
    ) -> Result<Vec<[u8; 3]>, Error> {
        let height = pixels.len() as u32 / width;
        let rgba = pixels
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 255])
            .collect();
        let image = crate::Image::from_rgba8(width, height, rgba)?;
        let theme = crate::Theme {
            margin: 0.0,
            ..crate::Theme::default()
        };
        let mut ui = crate::Ui::new("Wallpaper", theme, false);
        ui.picture(crate::Ui::ROOT, image, "");
        (ui.min_width, ui.min_height) = min;
        let drawn = render(&mut ui, scale)?;
        let rgb = drawn.data_as_u8_slice().as_chunks::<4>().0;
        Ok(rgb.iter().map(|&[r, g, b, _]| [r, g, b]).collect())
    }

    const RED: [u8; 3] = [0xc0, 0x10, 0x20];
    const GREEN: [u8; 3] = [0x10, 0xc0, 0x30];
    const BLUE: [u8; 3] = [0x20, 0x30, 0xc0];
    const GREY: [u8; 3] = [0x80, 0x80, 0x80];

    #[test]
    fn zoom_crops_as_the_wallpapers_library_does() {
        // athanor-wallpaper's zoom.rs tests, case by case.
        assert_eq!(zoom((1920, 1080), (960, 540)), Some((0, 0, 1920, 1080)));
        assert_eq!(
            zoom((4000, 1000), (1000, 1000)),
            Some((1500, 0, 1000, 1000))
        );
        assert_eq!(zoom((1000, 4000), (2000, 1000)), Some((0, 1750, 1000, 500)));
        assert_eq!(zoom((101, 100), (100, 100)), Some((0, 0, 100, 100)));
        assert_eq!(zoom((0, 10), (10, 10)), None);
        assert_eq!(zoom((10, 10), (10, 0)), None);
        assert!(zoom((u32::MAX, u32::MAX), (u32::MAX, 1)).is_some());
        assert!(zoom((1, u32::MAX), (u32::MAX, 1)).is_some());
    }

    #[test]
    fn a_picture_fills_every_pixel_of_its_surface() -> Result<(), Error> {
        // 11 by 7 logical pixels are 16.5 by 10.5 at 1.5: the buffer's last column and row are
        // the picture's, not half the background's.
        for scale in [1.0, 1.5, 2.0] {
            let drawn = picture(1, &[GREY], (11.0, 7.0), scale)?;
            assert!(!drawn.is_empty());
            assert!(drawn.iter().all(|&px| px == GREY), "at {scale}");
        }
        Ok(())
    }

    #[test]
    fn a_picture_at_its_buffers_size_is_drawn_one_to_one() -> Result<(), Error> {
        let pixels = [RED, GREEN, BLUE, GREY, BLUE, GREEN, RED, GREY];
        assert_eq!(picture(4, &pixels, (4.0, 2.0), 1.0)?, pixels);
        assert_eq!(picture(4, &pixels, (2.0, 1.0), 2.0)?, pixels);
        Ok(())
    }

    #[test]
    fn a_picture_loses_what_overflows_its_surface() -> Result<(), Error> {
        assert_eq!(picture(3, &[RED, GREEN, BLUE], (1.0, 1.0), 1.0)?, [GREEN]);
        let tall = [RED, GREEN, BLUE];
        assert_eq!(picture(1, &tall, (1.0, 1.0), 1.0)?, [GREEN]);
        Ok(())
    }

    #[test]
    fn decoded_pixels_of_the_wrong_size_are_refused() {
        let image = |w, h, len| crate::Image::from_rgba8(w, h, vec![0; len]).is_ok();
        assert!(image(2, 3, 24));
        assert!(!image(2, 3, 23));
        assert!(!image(0, 3, 0));
        assert!(!image(65536, 1, 65536 * 4));
        // A capacity that is not whole pixels is copied, not refused.
        let mut odd = Vec::with_capacity(27);
        odd.resize(24, 0);
        assert!(crate::Image::from_rgba8(2, 3, odd).is_ok());
    }

    #[test]
    fn a_fields_selection_is_filled_under_its_text() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Field", crate::Theme::default(), false);
        let field = ui.field(crate::Ui::ROOT, "Name", "abc");
        let t = &ui.theme;
        let fill = mix(t.view, t.accent, SELECTED_TEXT).0;
        let filled = |p: &Pixmap| {
            let pixels = p.data_as_u8_slice().as_chunks::<4>().0;
            pixels.iter().filter(|&&px| px == fill).count()
        };
        ui.set_focus(Some(field));
        assert_eq!(filled(&render(&mut ui, 1.0)?), 0, "a caret fills nothing");
        ui.key(crate::widget::Key::SelectAll);
        let selected = filled(&render(&mut ui, 1.0)?);
        assert!(selected >= 50, "{selected} pixels of the selection's fill");
        Ok(())
    }

    /// Draws `ui` and gives where the caret of its field `id` is across it, from the start edge
    /// of the field's text, and how wide that text's room is.
    fn caret_across(ui: &mut Ui, id: WidgetId) -> Result<(f32, f32), Error> {
        render(ui, 1.0)?;
        let (r, pad, rtl) = (ui.field_text_rect(id), ui.theme.padding, ui.rtl);
        let Kind::Field(field) = &mut ui.widgets[id].kind else {
            panic!("not a field");
        };
        let (x, _) = field.origin(&mut ui.text, r, (pad, rtl), false);
        let caret = field.caret(&mut ui.text, 1.5).map_or(0.0, |c| c.x0 as f32);
        let from_left = x + caret - (r.x + pad);
        let room = r.w - 2.0 * pad;
        Ok((if rtl { room - from_left } else { from_left }, room))
    }

    #[test]
    fn a_line_longer_than_its_field_shows_the_caret() -> Result<(), Error> {
        use crate::widget::Key;
        let near = |a: f32, b: f32| (a - b).abs() < 0.5;
        for (rtl, first, text) in [(false, "a", "a path "), (true, "ש", "שלום עולם ")] {
            for trusted in [false, true] {
                let mut ui = Ui::new("Field", crate::Theme::default(), rtl);
                let id = if trusted {
                    ui.trusted_password(Ui::ROOT, "Password")
                } else {
                    ui.field(Ui::ROOT, "Path", "")
                };
                ui.layout();
                ui.set_focus(Some(id));
                let what = format!("rtl {rtl}, trusted {trusted}");
                ui.key(Key::Text(first.into()));
                let (at, room) = caret_across(&mut ui, id)?;
                assert!(at > 0.0 && at < room / 2.0, "{what}: a short text stays");
                ui.key(Key::Text(text.repeat(20)));
                let (at, room) = caret_across(&mut ui, id)?;
                assert!(near(at, room), "{what}: typed at {at} of {room}");
                // Back inside what is shown, the text stays and the caret moves.
                ui.key(if rtl { Key::Right } else { Key::Left });
                let (back, _) = caret_across(&mut ui, id)?;
                assert!(back < at && back > at - 30.0, "{what}: {back}");
                ui.key(Key::Home);
                let (start, _) = caret_across(&mut ui, id)?;
                assert!(near(start, 0.0), "{what}: at the start {start}");
                ui.key(Key::End);
                let (end, room) = caret_across(&mut ui, id)?;
                assert!(near(end, room), "{what}: at the end {end} of {room}");
                // A shorter text leaves no gap after it.
                for _ in 0..text.chars().count() * 19 {
                    ui.key(Key::Backspace);
                }
                let (at, room) = caret_across(&mut ui, id)?;
                assert!(at > 0.0 && at <= room, "{what}: {at} after deleting");
                let Kind::Field(field) = &ui.widgets[id].kind else {
                    panic!("not a field");
                };
                assert!(near(field.offset, 0.0), "{what}: a text that fits");
            }
        }
        Ok(())
    }

    #[test]
    fn a_caret_after_spaces_stays_in_a_field_of_either_direction() -> Result<(), Error> {
        for (rtl, text) in [(true, "a path"), (false, "שלום")] {
            let mut ui = Ui::new("Field", crate::Theme::default(), rtl);
            let id = ui.field(Ui::ROOT, "Path", "");
            ui.layout();
            ui.set_focus(Some(id));
            ui.key(crate::widget::Key::Text(format!(
                "{text}{}",
                " ".repeat(20)
            )));
            let (at, room) = caret_across(&mut ui, id)?;
            assert!(at > -0.5 && at < room, "rtl {rtl}: {at} of {room}");
        }
        Ok(())
    }

    #[test]
    fn a_press_in_a_scrolled_line_goes_to_the_character_under_it() -> Result<(), Error> {
        let mut ui = Ui::new("Field", crate::Theme::default(), false);
        let text = "0123456789".repeat(20);
        let id = ui.field(Ui::ROOT, "Path", &text);
        let other = ui.field(Ui::ROOT, "Name", "");
        ui.layout();
        ui.set_focus(Some(other));
        // Without the focus a new value shows from its start, where a press then goes.
        render(&mut ui, 1.0)?;
        let r = ui.field_text_rect(id);
        let (x, y) = (r.x + ui.theme.padding, r.y + r.h / 2.0);
        ui.pointer_press(x + 1.0, y, crate::widget::PointerButton::Primary);
        ui.pointer_release(x + 1.0, y, crate::widget::PointerButton::Primary);
        assert_eq!(ui.field_range(id), Some((0, 0)));
        ui.key(crate::widget::Key::End);
        render(&mut ui, 1.0)?;
        // The scrolled line stays as it is while the press puts the caret in it.
        ui.pointer_press(x + 1.0, y, crate::widget::PointerButton::Primary);
        let (first, _) = ui.field_range(id).unwrap_or_default();
        assert!(first > 100 && first < text.len(), "{first}");
        // A drag past the edge brings the text before it into view, a step at a time.
        ui.pointer_motion(r.x - 40.0, y);
        render(&mut ui, 1.0)?;
        ui.pointer_motion(r.x - 41.0, y);
        let (_, dragged) = ui.field_range(id).unwrap_or_default();
        assert!(dragged < first, "{dragged} from {first}");
        ui.pointer_release(r.x - 41.0, y, crate::widget::PointerButton::Primary);
        // It stays where it was when the focus leaves.
        render(&mut ui, 1.0)?;
        let offset = |ui: &Ui| match &ui.widgets[id].kind {
            Kind::Field(field) => field.offset,
            _ => f32::NAN,
        };
        let scrolled = offset(&ui);
        ui.set_focus(Some(other));
        render(&mut ui, 1.0)?;
        assert!(scrolled > 0.0 && offset(&ui) == scrolled);
        ui.set_field_text(id, &text);
        render(&mut ui, 1.0)?;
        assert_eq!(offset(&ui), 0.0, "a value set anew shows from its start");
        Ok(())
    }

    #[test]
    fn a_long_preedit_shows_its_end() -> Result<(), Error> {
        let mut ui = Ui::new("Field", crate::Theme::default(), false);
        let id = ui.field(Ui::ROOT, "Name", "");
        ui.layout();
        ui.set_focus(Some(id));
        ui.compose(&"word ".repeat(40), None);
        render(&mut ui, 1.0)?;
        let room = ui.field_text_rect(id).w - 2.0 * ui.theme.padding;
        let Kind::Field(field) = &mut ui.widgets[id].kind else {
            panic!("not a field");
        };
        let width = field.layout(&mut ui.text).width();
        assert!(width > room, "{width} in {room}");
        let end = width - field.offset;
        assert!(end > 0.0 && end <= room + 0.5, "{end} of {room}");
        Ok(())
    }

    #[test]
    fn a_preedit_is_drawn_underlined() -> Result<(), Error> {
        let (composed, committed) = (field(true)?, field(false)?);
        let width = usize::from(composed.width());
        let rows: Vec<usize> = composed
            .data_as_u8_slice()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(committed.data_as_u8_slice().as_chunks::<4>().0)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, _)| i / width)
            .collect();
        // The same glyphs, and one thin line more under them.
        let (top, bottom) = (rows.iter().min(), rows.iter().max());
        assert!(rows.len() >= 10, "{} pixels differ", rows.len());
        assert!(
            bottom.zip(top).is_some_and(|(b, t)| b - t <= 2),
            "rows {top:?} to {bottom:?}"
        );
        Ok(())
    }

    #[test]
    fn the_physical_size_rounds_as_the_fractional_scale_protocol_does() -> Result<(), Error> {
        // 101 at 1.25 is 126.25: 126, where a ceiling gives 127.
        assert_eq!(physical(101.0, 150.0 / 120.0)?, 126);
        // 100 at 1.2 is 120, where 1.2 in f32 times 100 rounds up to 121.
        assert_eq!(physical(100.0, 144.0 / 120.0)?, 120);
        // Half a pixel rounds away from zero; integer scales multiply.
        assert_eq!(physical(101.0, 1.5)?, 152);
        assert_eq!(physical(99.5, 2.0)?, 200);
        Ok(())
    }

    #[test]
    fn a_hovered_check_or_switch_changes_its_mark() -> Result<(), Error> {
        for (is_switch, active) in [(false, false), (false, true), (true, false), (true, true)] {
            let label = "Wi-Fi".to_owned();
            let mut ui = crate::Ui::new("Hover", crate::Theme::default(), false);
            let kind = if is_switch {
                crate::Kind::Switch { label, active }
            } else {
                crate::Kind::Check { label, active }
            };
            let id = ui.add(crate::Ui::ROOT, kind);
            let plain = render(&mut ui, 1.0)?;
            let r = ui.widget(id).rect;
            ui.pointer_motion(r.x + r.w / 2.0, r.y + r.h / 2.0);
            let (t, (w, h)) = (&ui.theme, mark_size(is_switch, ui.theme.font_size));
            let (fill, ink) = if active {
                (t.accent, t.on_accent)
            } else {
                (t.surface, t.text)
            };
            let (fill, m) = (
                mix(fill, ink, HOVER).0,
                mark_rect(r, false, (w, h), is_switch),
            );
            let knob = t.switch_colours(active, true).knob.0;
            let outline = t.check_colours(active, true).outline.0;
            // A corner of the mark's fill, clear of the knob and the tick.
            let (x, y) = (
                m.x + m.w * if active { 0.25 } else { 0.75 },
                m.y + m.h * 0.8,
            );
            let hovered = render(&mut ui, 1.0)?;
            let i = 4 * (usize::from(hovered.width()) * y as usize + x as usize);
            assert_eq!(hovered.data_as_u8_slice()[i..i + 4].to_vec(), fill.to_vec());
            if is_switch {
                // The knob's centre, in the colour the theme gives it (#1890).
                let k = knob_rect(m, false, active);
                let (x, y) = (k.center_x(), k.y + k.h / 2.0);
                let i = 4 * (usize::from(hovered.width()) * y as usize + x as usize);
                assert_eq!(hovered.data_as_u8_slice()[i..i + 4].to_vec(), knob.to_vec());
            } else {
                // The box's start edge, in the outline the theme gives it in both states (#1909).
                let (x, y) = (m.x, m.y + m.h / 2.0);
                let i = 4 * (usize::from(hovered.width()) * y as usize + x as usize);
                assert_eq!(
                    hovered.data_as_u8_slice()[i..i + 4].to_vec(),
                    outline.to_vec()
                );
            }
            ui.pointer_leave();
            assert_eq!(hash(&render(&mut ui, 1.0)?), hash(&plain));
        }
        Ok(())
    }

    #[test]
    fn a_radio_is_a_disc_filled_in_the_accent_only_when_chosen() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Radio", crate::Theme::default(), false);
        let group = ui.add(crate::Ui::ROOT, crate::Kind::Column);
        let chosen = ui.radio(group, "Headphones", true);
        let other = ui.radio(group, "Headset with microphone", false);
        let pixmap = render(&mut ui, 1.0)?;
        let t = ui.theme.clone();
        let at = |x: f32, y: f32| {
            let i = 4 * (usize::from(pixmap.width()) * y as usize + x as usize);
            pixmap.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let mark = |id| {
            let size = mark_size(false, t.font_size);
            mark_rect(ui.widget(id).rect, false, size, false)
        };
        let (on, off) = (mark(chosen), mark(other));
        let centre = |m: crate::widget::Rect| (m.center_x(), m.y + m.h / 2.0);
        let (x, y) = centre(on);
        assert_eq!(at(x, y), t.on_accent.0.to_vec(), "the chosen radio's dot");
        let (x, y) = centre(off);
        assert_eq!(at(x, y), t.surface.0.to_vec(), "no dot in the other");
        // Between the dot and the ring: the accent in the chosen one only.
        assert_eq!(at(on.x + 3.0, on.y + on.h / 2.0), t.accent.0.to_vec());
        assert_eq!(at(off.x + 3.0, off.y + off.h / 2.0), t.surface.0.to_vec());
        // Its label follows the ring, as a check button's does, not centred as a toggle's.
        let label = ui.widget(chosen).text.as_ref().map(|l| l.width());
        assert!(label.is_some_and(|w| ui.widget(chosen).rect.w >= on.w + t.gap + w));
        Ok(())
    }

    #[test]
    fn a_menu_items_focus_ring_is_drawn_inside_it_where_a_scroll_cannot_clip_it(
    ) -> Result<(), Error> {
        let mut ui = crate::Ui::new("Menu", crate::Theme::default(), false);
        let names: Vec<String> = (1..=40).map(|n| format!("Player {n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let players = ui.drop_down(crate::Ui::ROOT, "Media player", &names, 0);
        let Some((mut menu, items)) = ui.drop_down_menu(players, Some(200.0)) else {
            unreachable!("a drop-down with items opens a menu");
        };
        let (first, _) = items[0];
        menu.set_focus(Some(first));
        let pixmap = render(&mut menu, 1.0)?;
        let t = menu.theme.clone();
        let r = menu.widget(first).rect;
        let at = |x: f32, y: f32| {
            let i = 4 * (usize::from(pixmap.width()) * y as usize + x as usize);
            pixmap.data_as_u8_slice()[i..i + 4].to_vec()
        };
        // Across the item's start band, at its middle: the ring's colour inside its rect.
        let y = r.y + r.h / 2.0;
        let band = (0..(t.focus_width as usize + 3)).map(|dx| r.x + dx as f32);
        let inside = band.filter(|&x| at(x, y) == t.focus.0.to_vec()).count();
        assert!(inside > 0, "the ring is drawn inside the item at {r:?}");
        Ok(())
    }

    /// The focus the keyboard's entering gives draws no ring until a key is pressed (AX8).
    #[test]
    fn a_quiet_focus_draws_its_ring_once_a_key_is_pressed() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Bar", crate::Theme::default(), false);
        let button = ui.add(crate::Ui::ROOT, Kind::Button("Workspaces".into()));
        ui.layout();
        let ring = ui.theme.focus.0.to_vec();
        let has_ring = |ui: &mut crate::Ui| -> Result<bool, Error> {
            let pixmap = render(ui, 1.0)?;
            Ok(pixmap
                .data_as_u8_slice()
                .chunks(4)
                .any(|px| px == ring.as_slice()))
        };
        ui.focus_quietly(button);
        assert_eq!(ui.focus(), Some(button));
        assert!(!has_ring(&mut ui)?, "no ring before a key");
        ui.key(crate::widget::Key::Tab);
        assert_eq!(
            ui.focus(),
            Some(button),
            "Tab comes back round to the one control"
        );
        assert!(has_ring(&mut ui)?, "the ring once a key is pressed");
        Ok(())
    }

    #[test]
    fn an_insensitive_container_is_drawn_as_one_layer_with_its_scroll_indicator(
    ) -> Result<(), Error> {
        let mut ui = crate::Ui::new("Sensitive", crate::Theme::default(), false);
        // An island far from the background, so that a second layer over its fill would show.
        ui.theme.island = Rgba::rgb(0x20, 0x20, 0x20);
        let island = ui.island(crate::Ui::ROOT, true, [0.0; 4]);
        let button = ui.add(island, crate::Kind::Button("Files".into()));
        let scroll = ui.scroll(island, 40.0);
        for n in 0..6 {
            ui.add(scroll, crate::Kind::Button(format!("Row {n}")));
        }
        ui.set_sensitive(island, false);
        // Insensitive inside an insensitive island: no layer of its own.
        ui.set_sensitive(button, false);
        let faint = render(&mut ui, 1.0)?;
        let t = ui.theme.clone();
        let at = |x: f32, y: f32| {
            let i = 4 * (usize::from(faint.width()) * y as usize + x as usize);
            faint.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let near =
            |got: &[u8], want: Rgba| got.iter().zip(want.0).all(|(&a, b)| a.abs_diff(b) <= 1);
        // The button covers the island's fill: half of it over the window's background, as GTK
        // draws an insensitive widget's whole subtree at half its opacity.
        let r = ui.widget(button).rect;
        let fill = at(r.x + 4.0, r.y + r.h / 2.0);
        let half = mix(t.background, t.surface, INSENSITIVE);
        assert!(near(&fill, half), "{fill:?} is not {half:?}");
        let bar = scroll_indicator(&ui, scroll).expect("the rows overflow the scroll");
        let ink = at(bar.x + bar.w / 2.0, bar.y + bar.h / 2.0);
        let half = mix(t.background, t.border, INSENSITIVE);
        assert!(near(&ink, half), "the indicator {ink:?} is not {half:?}");
        Ok(())
    }

    /// The pixel at (x, y) of a surface of `size` that draws `backdrop` and no widget.
    fn backdrop_pixel(
        backdrop: crate::Backdrop,
        size: (f32, f32),
    ) -> Result<impl Fn(f32, f32) -> [u8; 4], Error> {
        backdrop_pixel_at(backdrop, size, 1.0)
    }

    /// [`backdrop_pixel`] at `scale`, (x, y) in physical pixels.
    fn backdrop_pixel_at(
        backdrop: crate::Backdrop,
        size: (f32, f32),
        scale: f32,
    ) -> Result<impl Fn(f32, f32) -> [u8; 4], Error> {
        let mut ui = crate::Ui::new("Backdrop", crate::Theme::default(), false);
        ui.theme.background = Rgba::rgb(0x00, 0xff, 0x00);
        ui.theme.backdrop = Some(backdrop);
        let pixmap = render_configured(&mut ui, size, scale)?;
        let drawn = (f32::from(pixmap.width()), f32::from(pixmap.height()));
        assert_eq!(drawn, (size.0 * scale, size.1 * scale));
        Ok(move |x: f32, y: f32| {
            let i = 4 * (usize::from(pixmap.width()) * y as usize + x as usize);
            let p = &pixmap.data_as_u8_slice()[i..i + 4];
            [p[0], p[1], p[2], p[3]]
        })
    }

    #[test]
    fn a_backdrops_gradient_spans_its_canvas_along_its_angle() -> Result<(), Error> {
        let black_to_white = |angle| crate::Backdrop {
            aspect: 2.0,
            gradient: [Rgba::rgb(0, 0, 0), Rgba::rgb(0xff, 0xff, 0xff)],
            angle,
            center: [0.5, 0.5],
            discs: Vec::new(),
        };
        // To the right: dark at the left edge, light at the right, grey in the middle, and the
        // background nowhere.
        let at = backdrop_pixel(black_to_white(90.0), (200.0, 100.0))?;
        assert!(at(0.0, 50.0)[0] < 4, "{:?}", at(0.0, 50.0));
        assert!(at(199.0, 50.0)[0] > 251, "{:?}", at(199.0, 50.0));
        assert!(
            at(100.0, 10.0)[0].abs_diff(128) < 3,
            "{:?}",
            at(100.0, 10.0)
        );
        assert_eq!(
            at(100.0, 10.0)[1],
            at(100.0, 10.0)[0],
            "no background shows"
        );
        // To the top: light at the top edge, dark at the bottom.
        let at = backdrop_pixel(black_to_white(0.0), (200.0, 100.0))?;
        assert!(at(100.0, 0.0)[0] > 251, "{:?}", at(100.0, 0.0));
        assert!(at(100.0, 99.0)[0] < 4, "{:?}", at(100.0, 99.0));
        // At 1.5 the same across the physical pixels.
        let at = backdrop_pixel_at(black_to_white(90.0), (200.0, 100.0), 1.5)?;
        assert!(at(0.0, 75.0)[0] < 4, "{:?}", at(0.0, 75.0));
        assert!(at(299.0, 75.0)[0] > 251, "{:?}", at(299.0, 75.0));
        assert!(
            at(150.0, 15.0)[0].abs_diff(128) < 3,
            "{:?}",
            at(150.0, 15.0)
        );
        Ok(())
    }

    #[test]
    fn an_oblique_gradient_spans_the_cropped_canvas_not_the_surface() -> Result<(), Error> {
        // A square canvas, 200 by 200, on a 200 by 100 surface, 50 above and below it. At 45
        // degrees the gradient runs from the canvas's bottom left corner, (0, 150), to its top
        // right one, (200, -50): t = ((x, y) - (0, 150)) . (200, -200) / 80000. The surface's
        // own corners would be 0.003 and 0.997.
        let oblique = crate::Backdrop {
            aspect: 1.0,
            gradient: [Rgba::rgb(0, 0, 0), Rgba::rgb(0xff, 0xff, 0xff)],
            angle: 45.0,
            center: [0.5, 0.5],
            discs: Vec::new(),
        };
        let at = backdrop_pixel(oblique, (200.0, 100.0))?;
        // Pixel centres: (0.5, 99.5) gives t = 0.1275, (199.5, 0.5) 0.8725, the middle 0.5.
        assert!(at(0.0, 99.0)[0].abs_diff(33) < 4, "{:?}", at(0.0, 99.0));
        assert!(at(199.0, 0.0)[0].abs_diff(222) < 4, "{:?}", at(199.0, 0.0));
        assert!(
            at(100.0, 50.0)[0].abs_diff(128) < 4,
            "{:?}",
            at(100.0, 50.0)
        );
        Ok(())
    }

    #[test]
    fn a_backdrop_whose_angle_is_not_finite_draws_nothing() -> Result<(), Error> {
        for angle in [f32::NAN, f32::INFINITY] {
            let at = backdrop_pixel(
                crate::Backdrop {
                    aspect: 1.0,
                    gradient: [Rgba::rgb(0, 0, 0); 2],
                    angle,
                    center: [0.5, 0.5],
                    discs: vec![(0.5, Rgba::rgb(0xff, 0, 0))],
                },
                (200.0, 100.0),
            )?;
            assert_eq!(
                at(100.0, 50.0),
                [0, 0xff, 0, 0xff],
                "the background, {angle}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_backdrops_canvas_covers_the_surface_centred_and_its_discs_draw_in_order(
    ) -> Result<(), Error> {
        // A square canvas on a surface twice as wide as tall: 200 by 200, 50 above and below
        // the surface. Its centre is the surface's; the farthest corner is 100 * sqrt(2) away.
        let grey = Rgba::rgb(0x40, 0x40, 0x40);
        let red = Rgba::rgb(0xff, 0, 0);
        let blue = Rgba::rgb(0, 0, 0xff);
        let discs = |center, discs| crate::Backdrop {
            aspect: 1.0,
            gradient: [grey; 2],
            angle: 0.0,
            center,
            discs,
        };
        let nested = discs([0.5, 0.5], vec![(0.5, red), (0.25, blue)]);
        let at = backdrop_pixel(nested, (200.0, 100.0))?;
        let reach = 100.0 * std::f32::consts::SQRT_2;
        assert_eq!(
            at(100.0, 50.0),
            [0, 0, 0xff, 0xff],
            "the smaller disc, drawn last"
        );
        assert_eq!(
            at(100.0 + 0.25 * reach + 3.0, 50.0),
            [0xff, 0, 0, 0xff],
            "the larger"
        );
        assert_eq!(
            at(100.0 + 0.5 * reach + 3.0, 50.0),
            [0x40, 0x40, 0x40, 0xff]
        );
        // Cropped, not squeezed: a disc about the canvas's top middle, 50 above the surface,
        // whose reach is sqrt(100^2 + 200^2) = 223.6, so a quarter of it, 55.9, ends 5.9 into
        // the surface. A canvas squeezed to the surface would put it 35.4 into it.
        let at = backdrop_pixel(discs([0.5, 0.0], vec![(0.25, red)]), (200.0, 100.0))?;
        assert_eq!(at(100.0, 2.0), [0xff, 0, 0, 0xff]);
        assert_eq!(at(100.0, 10.0), [0x40, 0x40, 0x40, 0xff]);
        Ok(())
    }

    #[test]
    fn a_popups_island_draws_its_outline_and_an_arrow_at_its_widget() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Popover", crate::Theme::default(), false);
        ui.theme.background = Rgba::rgb(0x00, 0xff, 0x00);
        ui.theme.island = Rgba::rgb(0x20, 0x20, 0x20);
        ui.theme.border = Rgba::rgb(0xff, 0x00, 0x00);
        ui.theme.island_radius = 6.0;
        ui.theme.island_padding = 12.0;
        ui.theme.island_border = 2.0;
        ui.theme.island_arrow = 8.0;
        let island = ui.island(crate::Ui::ROOT, true, [10.0, 0.0, 0.0, 0.0]);
        ui.add(island, crate::Kind::Label("A popover of some width".into()));
        ui.set_arrow(island);
        let unplaced = render(&mut ui, 1.0)?;
        let fill = ui.island_fill(island).expect("the island has a child");
        let pixel = |p: &Pixmap, x: f64, y: f64| {
            let i = 4 * (usize::from(p.width()) * y as usize + x as usize);
            p.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let (x, top) = (f64::from(fill.x) + 40.0, f64::from(fill.y));
        let (background, island_fill, border) = (
            ui.theme.background.0.to_vec(),
            ui.theme.island.0.to_vec(),
            ui.theme.border.0.to_vec(),
        );
        // Before the compositor places the popup, no arrow.
        assert_eq!(pixel(&unplaced, x, top - 3.0), background);
        let arrow = ui.arrow.as_mut().expect("marked");
        (arrow.side, arrow.at) = (Some(Side::Bottom), Some(fill.x + 40.0));
        let placed = render(&mut ui, 1.0)?;
        assert_eq!(
            pixel(&placed, x, top - 3.0),
            island_fill,
            "the arrow, above the fill"
        );
        assert_eq!(
            pixel(&placed, x, top + 0.5),
            island_fill,
            "no outline under the arrow"
        );
        assert_eq!(
            pixel(&placed, x + 20.0, top + 0.5),
            border,
            "the outline beside it"
        );
        assert_eq!(
            pixel(&placed, x + 12.0, top - 3.0),
            background,
            "beside the arrow"
        );
        // A widget past the island's end: the arrow stays clear of the corner.
        let arrow = ui.arrow.as_mut().expect("marked");
        arrow.at = Some(fill.x + fill.w + 50.0);
        let slid = render(&mut ui, 1.0)?;
        let clear = f64::from(fill.x + fill.w) - 6.0 - 8.0;
        assert_eq!(pixel(&slid, clear, top - 3.0), island_fill);
        // An island's ink outlines it in place of the theme's border, as a critical card's.
        let warning = Rgba::rgb(0xff, 0xa0, 0x00);
        assert!(ui.set_ink(island, Some(warning)));
        let inked = render(&mut ui, 1.0)?;
        assert_eq!(pixel(&inked, x + 20.0, top + 0.5), warning.0.to_vec());
        assert_eq!(
            pixel(&inked, clear, top - 3.0),
            island_fill,
            "the arrow keeps its fill"
        );
        Ok(())
    }

    #[test]
    fn a_pose_draws_the_surface_at_its_opacity_and_offset() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Pose", crate::Theme::default(), false);
        let button = ui.add(crate::Ui::ROOT, crate::Kind::Button("Files".into()));
        let rest = render(&mut ui, 2.0)?;
        let r = ui.widget(button).rect;
        // At physical pixel (x, y) of `p`, for logical coordinates at scale 2.
        let at = |p: &Pixmap, x: f32, y: f32| {
            let i = 4 * (usize::from(p.width()) * (y * 2.0) as usize + (x * 2.0) as usize);
            p.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let (x, y) = (r.x + 4.0, r.y + r.h / 2.0);
        ui.pose = crate::Pose {
            opacity: 0.5,
            offset: (0.0, 0.0),
        };
        let faded = render(&mut ui, 2.0)?;
        // Premultiplied: every channel of the opaque background and of the fill at half.
        for (got, want) in [
            (at(&faded, 1.0, 1.0), at(&rest, 1.0, 1.0)),
            (at(&faded, x, y), at(&rest, x, y)),
        ] {
            let off = got
                .iter()
                .zip(&want)
                .map(|(&a, &b)| a.abs_diff(b.div_ceil(2)))
                .max();
            assert!(
                off.is_some_and(|d| d <= 1),
                "{got:?} is not half of {want:?}"
            );
        }
        ui.pose = crate::Pose {
            opacity: 1.0,
            offset: (5.0, 7.0),
        };
        let moved = render(&mut ui, 2.0)?;
        assert_eq!(
            moved.width(),
            rest.width(),
            "the move keeps the surface's size"
        );
        assert_eq!(at(&moved, x + 5.0, y + 7.0), at(&rest, x, y));
        assert_ne!(at(&moved, x, y), at(&rest, x, y));
        ui.pose = crate::Pose::REST;
        assert_eq!(hash(&render(&mut ui, 2.0)?), hash(&rest));
        Ok(())
    }

    #[test]
    fn an_insensitive_widget_is_drawn_at_half_its_opacity() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Sensitive", crate::Theme::default(), false);
        let button = ui.add(crate::Ui::ROOT, crate::Kind::Button("Files".into()));
        let plain = render(&mut ui, 1.0)?;
        ui.set_sensitive(button, false);
        let faint = render(&mut ui, 1.0)?;
        let r = ui.widget(button).rect;
        let at = |p: &Pixmap| {
            let i =
                4 * (usize::from(p.width()) * (r.y + r.h / 2.0) as usize + (r.x + 4.0) as usize);
            p.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let t = &ui.theme;
        assert_eq!(at(&plain), t.surface.0.to_vec());
        // Half the button's fill over the window's background, give or take the rounding.
        let half = mix(t.background, t.surface, INSENSITIVE).0;
        let off = at(&faint)
            .iter()
            .zip(half)
            .map(|(&a, b)| a.abs_diff(b))
            .max();
        assert!(
            off.is_some_and(|d| d <= 1),
            "{:?} is not {half:?}",
            at(&faint)
        );
        assert_ne!(hash(&faint), hash(&plain));
        ui.set_sensitive(button, true);
        assert_eq!(hash(&render(&mut ui, 1.0)?), hash(&plain));
        Ok(())
    }

    #[test]
    fn a_hovered_control_is_drawn_toward_its_text() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Hover", crate::Theme::default(), false);
        let button = ui.add(crate::Ui::ROOT, crate::Kind::Button("Files".into()));
        let plain = render(&mut ui, 1.0)?;
        let r = ui.widget(button).rect;
        ui.pointer_motion(r.x + 1.0, r.y + r.h / 2.0);
        let hovered = render(&mut ui, 1.0)?;
        let t = &ui.theme;
        let fill = mix(t.surface, t.text, HOVER).0;
        let at = |p: &Pixmap| {
            let i =
                4 * (usize::from(p.width()) * (r.y + r.h / 2.0) as usize + (r.x + 4.0) as usize);
            p.data_as_u8_slice()[i..i + 4].to_vec()
        };
        assert_eq!(at(&plain), t.surface.0.to_vec());
        assert_eq!(at(&hovered), fill.to_vec());
        assert_ne!(fill, t.surface.0);
        ui.pointer_leave();
        assert_eq!(hash(&render(&mut ui, 1.0)?), hash(&plain));
        Ok(())
    }

    #[test]
    fn a_level_is_drawn_in_the_accent_and_in_warning_past_its_full_mark() -> Result<(), Error> {
        for rtl in [false, true] {
            let mut ui = crate::Ui::new("Level", crate::Theme::default(), rtl);
            let id = ui.level(crate::Ui::ROOT, "Volume", 120.0, 100.0, 150.0);
            let id = id.unwrap_or(crate::Ui::ROOT);
            let pixmap = render(&mut ui, 1.0)?;
            let (r, t) = (ui.widget(id).rect, ui.theme.clone());
            // The colour at `value` along the track, from the start edge of reading.
            let at = |value: f32| {
                let along = value / 150.0 * r.w;
                let x = if rtl { r.x + r.w - along } else { r.x + along };
                let y = r.y + r.h / 2.0;
                let i = 4 * (usize::from(pixmap.width()) * y as usize + x as usize);
                pixmap.data_as_u8_slice()[i..i + 4].to_vec()
            };
            assert_eq!(at(50.0), t.accent.0.to_vec(), "rtl {rtl}");
            assert_eq!(at(110.0), t.warning.0.to_vec(), "rtl {rtl}");
            assert_eq!(at(135.0), t.border.0.to_vec(), "rtl {rtl}");
            // At its full mark or under, no warning.
            assert!(ui.set_level(id, 100.0));
            let pixmap = render(&mut ui, 1.0)?;
            let (y, stride) = ((r.y + r.h / 2.0) as usize, 4 * usize::from(pixmap.width()));
            let row = &pixmap.data_as_u8_slice()[stride * y..][..stride];
            assert!(
                row.chunks(4).all(|p| p != t.warning.0),
                "rtl {rtl}: no warning at 100 of 150"
            );
        }
        Ok(())
    }

    #[test]
    fn a_slider_is_drawn_on_its_track_at_a_fractional_scale() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Slider", crate::Theme::default(), false);
        let id = ui.slider(crate::Ui::ROOT, "Level", 0.0, 100.0, 1.0, 50.0);
        let id = id.unwrap_or(crate::Ui::ROOT);
        let scale = 1.5;
        let pixmap = render(&mut ui, scale)?;
        let (r, font) = (ui.widget(id).rect, ui.theme.font_size);
        let at = |x: f32, y: f32| {
            let (px, py) = ((x * scale) as usize, (y * scale) as usize);
            let i = 4 * (usize::from(pixmap.width()) * py + px);
            pixmap.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let cy = r.y + r.h / 2.0;
        let knob = crate::widget::slider_knob_x(r, false, font, 0.5);
        let (from, to) = (
            crate::widget::slider_knob_x(r, false, font, 0.0),
            crate::widget::slider_knob_x(r, false, font, 1.0),
        );
        let t = &ui.theme;
        // The knob's centre, the accent before it and the plain track after it, at the scaled
        // pixels, and nothing on the rows above the track.
        assert_eq!(at(knob, cy), t.on_accent.0.to_vec());
        assert_eq!(at((from + knob) / 2.0, cy), t.accent.0.to_vec());
        assert_eq!(at((knob + to) / 2.0, cy), t.border.0.to_vec());
        assert_eq!(at((from + knob) / 2.0, cy - 6.0), t.background.0.to_vec());
        // The track and the knob stay inside the widget's rectangle.
        assert!(from - slider_knob_edge(font) >= r.x - 0.01);
        assert!(to + slider_knob_edge(font) <= r.x + r.w + 0.01);
        Ok(())
    }

    fn slider_knob_edge(font: f32) -> f32 {
        crate::widget::slider_knob(font) / 2.0
    }

    #[test]
    fn a_scale_that_is_not_positive_is_refused() {
        let mut ui = chooser::build(&athanor_i18n::Catalog::empty(), false).ui;
        for scale in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(render(&mut ui, scale).is_err(), "scale {scale}");
        }
    }

    #[test]
    fn the_chooser_renders_deterministically_at_both_scales() -> Result<(), Error> {
        let mut ui = chooser::build(&athanor_i18n::Catalog::empty(), false).ui;
        let w = ui.size().0.ceil();
        for scale in [1.0, 1.5] {
            let first = render(&mut ui, scale)?;
            let second = render(&mut ui, scale)?;
            assert_eq!(hash(&first), hash(&second), "scale {scale}");
            assert_eq!(first.width(), (w * scale).ceil() as u16);

            // The active toggles are filled with the accent, and the text adds the
            // antialiased shades between the theme's colours.
            let pixels = first.data_as_u8_slice().as_chunks::<4>().0;
            let [r, g, b, _] = ui.theme.accent.0;
            assert!(pixels.contains(&[r, g, b, 255]), "scale {scale}");
            let shades: std::collections::HashSet<&[u8; 4]> = pixels.iter().collect();
            assert!(shades.len() > 16, "scale {scale}: {} shades", shades.len());
        }
        Ok(())
    }

    #[test]
    fn a_scroll_shows_only_its_viewport_and_an_indicator_at_the_end_edge() -> Result<(), Error> {
        for rtl in [false, true] {
            // A dark sheet, apart from the white of text on the accent.
            let theme = crate::Theme {
                view: crate::Rgba::rgb(0x21, 0x15, 0x26),
                ..crate::Theme::default()
            };
            let mut ui = crate::Ui::new("Scroll", theme, rtl);
            let scroll = ui.scroll(crate::Ui::ROOT, 100.0);
            let list = ui.list(scroll, "Rows");
            let rows: Vec<_> = (1..=50)
                .map(|n| ui.list_row(list, &format!("Row {n}")))
                .collect();
            ui.add(crate::Ui::ROOT, crate::Kind::Button("After".into()));
            let pixmap = render(&mut ui, 1.0)?;
            let at = |x: f32, y: f32| {
                let i = 4 * (usize::from(pixmap.width()) * y as usize + x as usize);
                pixmap.data_as_u8_slice()[i..i + 4].to_vec()
            };
            let (view, t) = (ui.widget(scroll).rect, &ui.theme);
            // Inside the viewport the list's sheet shows; in the gap under it, the background,
            // though the list runs on far below.
            let middle = view.x + view.w / 2.0;
            assert_eq!(at(middle, view.y + 4.0), t.view.0.to_vec(), "rtl {rtl}");
            assert!(ui.widget(rows[49]).rect.y > view.bottom() + t.margin);
            assert_eq!(
                at(middle, view.bottom() + 2.0),
                t.background.0.to_vec(),
                "rtl {rtl}"
            );
            // The indicator sits at the top of the end edge: the right in LTR, the left in RTL.
            let edge = if rtl {
                view.x + 3.5
            } else {
                view.x + view.w - 3.5
            };
            let far = if rtl {
                view.x + view.w - 3.5
            } else {
                view.x + 3.5
            };
            assert_eq!(at(edge, view.y + 8.0), t.border.0.to_vec(), "rtl {rtl}");
            assert_ne!(at(far, view.y + 8.0), t.border.0.to_vec(), "rtl {rtl}");
            assert_ne!(
                at(edge, view.bottom() - 8.0),
                t.border.0.to_vec(),
                "rtl {rtl}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_text_in_the_corner_of_a_scroll_is_whole() -> Result<(), Error> {
        // On the page, as in Settings, and in an island whose padding clears its round corners,
        // as in the bar's popovers.
        let mut cut = Vec::new();
        for (rtl, island) in [(false, false), (true, false), (false, true), (true, true)] {
            let label = |scrolls: bool| -> Result<_, Error> {
                let mut ui = crate::Ui::new("Page", crate::Theme::default(), rtl);
                (ui.theme.island_radius, ui.theme.island_padding) = (30.0, 12.0);
                ui.theme.font_size = 13.0;
                let page = if island {
                    ui.island(crate::Ui::ROOT, true, [0.0; 4])
                } else {
                    crate::Ui::ROOT
                };
                let page = if scrolls { ui.scroll(page, 60.0) } else { page };
                let column = ui.add(page, Kind::Column);
                let text = if rtl { "\u{5d3}\u{5d3}" } else { "Layouts" };
                let label = ui.add(column, Kind::Label(text.into()));
                // A heading of Settings: its capitals reach the top of its line.
                let style = TextStyle {
                    scale: 11.5 / 13.0,
                    weight: 600,
                    ..TextStyle::default()
                };
                ui.set_text_style(label, style);
                let pixmap = render(&mut ui, 1.0)?;
                let r = ui.widget(label).rect;
                let width = usize::from(pixmap.width());
                let rows = (r.y as usize..r.bottom() as usize).flat_map(|y| {
                    let (from, to) = (r.x as usize, (r.x + r.w) as usize);
                    pixmap.data_as_u8_slice()[4 * (y * width + from)..4 * (y * width + to)].to_vec()
                });
                Ok((r, rows.collect::<Vec<u8>>()))
            };
            let (plain, scrolled) = (label(false)?, label(true)?);
            assert_eq!(plain.0, scrolled.0, "rtl {rtl}, island {island}");
            if plain.1 != scrolled.1 {
                cut.push((rtl, island));
            }
        }
        assert_eq!(
            cut,
            [],
            "(right to left, in an island) where the text is cut"
        );
        Ok(())
    }

    #[test]
    fn a_heading_that_wraps_is_drawn_where_one_on_a_line_is() -> Result<(), Error> {
        for (rtl, text) in [(false, "Files"), (true, "\u{5d3}\u{5d3}")] {
            let drawn = |wrap: Option<crate::Wrap>| -> Result<_, Error> {
                let mut ui = crate::Ui::new("Heading", crate::Theme::default(), rtl);
                ui.min_width = 300.0;
                let list = ui.list(crate::Ui::ROOT, "Rows");
                let heading = ui.list_heading(list, text);
                assert!(ui.set_wrap(heading, wrap));
                Ok(render(&mut ui, 1.0)?.data_as_u8_slice().to_vec())
            };
            let same = drawn(None)? == drawn(Some(crate::Wrap::default()))?;
            assert!(same, "rtl {rtl}");
        }
        Ok(())
    }

    #[test]
    fn a_list_a_scroll_cuts_keeps_round_corners() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Scroll", crate::Theme::default(), false);
        ui.theme.view = Rgba::rgb(0x21, 0x15, 0x26);
        let scroll = ui.scroll(crate::Ui::ROOT, 100.0);
        let list = ui.list(scroll, "Rows");
        for n in 0..50 {
            ui.list_row(list, &format!("Row {n}"));
        }
        let pixmap = render(&mut ui, 1.0)?;
        let view = ui.widget(scroll).rect;
        let pixel = |x: f32, y: f32| {
            let i = 4 * (usize::from(pixmap.width()) * y as usize + x as usize);
            pixmap.data_as_u8_slice()[i..i + 4].to_vec()
        };
        let corner = pixel(view.x + 1.0, view.bottom() - 1.0);
        assert_eq!(corner, ui.theme.background.0.to_vec());
        let inside = pixel(view.x + 12.0, view.bottom() - 1.0);
        assert_eq!(inside, ui.theme.view.0.to_vec());
        Ok(())
    }

    #[test]
    fn what_a_scroll_shows_stays_inside_the_round_corners_of_its_island() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Island", crate::Theme::default(), false);
        ui.theme.island = Rgba::rgb(0x20, 0x20, 0x20);
        (ui.theme.island_radius, ui.theme.island_padding) = (20.0, 0.0);
        let island = ui.island(crate::Ui::ROOT, true, [0.0; 4]);
        let scroll = ui.scroll(island, 100.0);
        let list = ui.list(scroll, "Rows");
        for n in 0..50 {
            ui.list_row(list, &format!("Row {n}"));
        }
        let pixmap = render(&mut ui, 1.0)?;
        let fill = ui.island_fill(island).expect("the island holds a scroll");
        for y in [fill.y + 4.0, fill.bottom() - 5.0] {
            let i = 4 * (usize::from(pixmap.width()) * y as usize + (fill.x + 4.0) as usize);
            assert_eq!(
                pixmap.data_as_u8_slice()[i..i + 4],
                ui.theme.background.0,
                "at {y}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_scrolls_indicator_keeps_clear_of_what_its_content_draws_at_the_end_edge() {
        // Settings' page: switches whose tracks end on the scroll's end edge (#1910).
        let page = |rtl, height| {
            let mut ui = crate::Ui::new("Scroll", crate::Theme::default(), rtl);
            let scroll = ui.scroll(crate::Ui::ROOT, height);
            let column = ui.add(scroll, Kind::Column);
            let switches: Vec<_> = (1..=10)
                .map(|n| ui.switch_row(column, &format!("Switch {n}"), "A second line", false))
                .collect();
            let natural = ui.layout().0;
            (ui, scroll, column, switches, natural)
        };
        for rtl in [false, true] {
            // A viewport of about half the content, so that the indicator runs down several rows.
            let (ui, scroll, column, switches, natural) = page(rtl, 300.0);
            let bar = scroll_indicator(&ui, scroll).expect("the switches overflow the scroll");
            let size = mark_size(true, ui.theme.font_size);
            let marks: Vec<_> = switches
                .iter()
                .map(|&id| mark_rect(ui.widget(id).rect, rtl, size, true))
                .collect();
            // Some tracks lie level with the indicator, and none under it.
            assert!(marks
                .iter()
                .any(|m| m.y < bar.bottom() && bar.y < m.bottom()));
            for mark in marks {
                assert!(!overlaps(bar, mark), "rtl {rtl}: {bar:?} over {mark:?}");
            }
            // The scroll adds the indicator's room to its content's natural width, and keeps it
            // only while the indicator shows.
            let (tall, tall_scroll, tall_column, _, roomy) = page(rtl, 10_000.0);
            assert!(scroll_indicator(&tall, tall_scroll).is_none());
            assert_eq!(
                tall.widget(tall_column).rect.w,
                tall.widget(tall_scroll).rect.w
            );
            assert_eq!(
                ui.widget(column).rect.w,
                tall.widget(tall_column).rect.w,
                "rtl {rtl}"
            );
            assert!(natural > roomy, "rtl {rtl}");
        }
    }

    #[test]
    fn the_fourth_child_of_a_centre_box_is_neither_read_nor_drawn() {
        let mut ui = crate::Ui::new("Strip", crate::Theme::default(), false);
        let center = ui.add(crate::Ui::ROOT, Kind::CenterBox);
        for text in ["Start", "Middle", "End", "Fourth"] {
            ui.add(center, Kind::Button(text.into()));
        }
        ui.layout();
        let children = ui.widget(center).children.clone();
        let (three, fourth) = (&children[..3], children[3]);
        let tree = crate::a11y::tree_update(&ui, 1.0);
        let node = |id| {
            tree.nodes
                .iter()
                .find(|(n, _)| *n == crate::a11y::node_id(&ui, id))
        };
        let read = node(center).map(|(_, n)| n.children().to_vec());
        let three_read: Vec<_> = three
            .iter()
            .map(|&c| crate::a11y::node_id(&ui, c))
            .collect();
        assert_eq!(
            read,
            Some(three_read),
            "the centre box reads its first three children"
        );
        assert!(node(fourth).is_none(), "no node of its own");
        let drawn: Vec<_> = paint_order(&ui).into_iter().map(|(id, _)| id).collect();
        assert!(three.iter().all(|c| drawn.contains(c)));
        assert!(!drawn.contains(&fourth), "not drawn");
    }

    /// The pixel of `p` at logical `(x, y)`, drawn at scale 1.
    fn pixel(p: &Pixmap, x: f32, y: f32) -> Vec<u8> {
        let i = 4 * (usize::from(p.width()) * y as usize + x as usize);
        p.data_as_u8_slice()[i..i + 4].to_vec()
    }

    #[test]
    fn a_label_is_drawn_in_its_own_ink() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Ink", crate::Theme::default(), false);
        let label = ui.add(crate::Ui::ROOT, crate::Kind::Label("WWWW".into()));
        let red = crate::Rgba::rgb(255, 0, 0);
        ui.set_ink(label, Some(red));
        let pixmap = render(&mut ui, 1.0)?;
        let r = ui.widget(label).rect;
        let inked = (r.x as u32..(r.x + r.w) as u32)
            .flat_map(|x| (r.y as u32..r.bottom() as u32).map(move |y| (x, y)))
            .any(|(x, y)| pixel(&pixmap, x as f32, y as f32) == red.0.to_vec());
        assert!(inked, "no pixel of the label is in its ink");
        Ok(())
    }

    #[test]
    fn a_control_outline_is_the_border_or_the_active_toggles_accent() -> Result<(), Error> {
        // Two pixels wide, so that one whole pixel lies inside the outline wherever a control
        // starts between two pixels.
        let theme = crate::Theme {
            control_border: 2.0,
            radius: 0.0,
            ..crate::Theme::default()
        };
        let mut ui = crate::Ui::new("Outline", theme, false);
        let row = ui.add(crate::Ui::ROOT, crate::Kind::Row);
        let on = ui.toggle(row, "On", true);
        let off = ui.toggle(row, "Off", false);
        let pixmap = render(&mut ui, 1.0)?;
        let t = &ui.theme;
        for (id, outline, fill) in [(on, t.accent, t.accent), (off, t.border, t.surface)] {
            let r = ui.widget(id).rect;
            let mid = r.y + r.h / 2.0;
            assert_eq!(pixel(&pixmap, r.x + 1.0, mid), outline.0.to_vec());
            assert_eq!(pixel(&pixmap, r.x + 3.0, mid), fill.0.to_vec());
        }
        Ok(())
    }

    #[test]
    fn a_bare_window_button_is_filled_only_under_the_pointer() -> Result<(), Error> {
        let theme = crate::Theme {
            title_bar_style: TitleBarStyle::Bare,
            ..crate::Theme::default()
        };
        let mut ui = crate::Ui::new("Bare", theme, false);
        ui.add_title_bar();
        // The title bar is the root's first child.
        let bar = ui.widget(crate::Ui::ROOT).children[0];
        let close = *ui.widget(bar).children.last().expect("the Close button");
        let plain = render(&mut ui, 1.0)?;
        let r = ui.widget(close).rect;
        // Inside the circle, away from the mark.
        let (x, y) = (r.center_x(), r.y + 2.0);
        let t = ui.theme.clone();
        assert_eq!(pixel(&plain, x, y), t.title_bar.0.to_vec());
        ui.pointer_motion(x, y);
        let hovered = render(&mut ui, 1.0)?;
        assert_eq!(
            pixel(&hovered, x, y),
            mix(t.title_bar, t.text, HOVER).0.to_vec()
        );
        Ok(())
    }

    #[test]
    fn a_selected_picture_is_ringed_round_the_image_as_drawn_not_its_square() -> Result<(), Error> {
        let mut ui = crate::Ui::new("Pictures", crate::Theme::default(), false);
        let grid = ui.grid(crate::Ui::ROOT, "Wallpapers");
        ui.grid_mark(grid);
        let green = [10, 200, 30, 255].repeat(16 * 9);
        let picture = crate::icon::Image::from_rgba8(16, 9, green)?;
        let tile = ui.grid_picture(grid, "Wallpaper", picture, 64.0);
        let other = crate::icon::Image::from_rgba8(16, 9, [1, 2, 3, 255].repeat(16 * 9))?;
        ui.grid_picture(grid, "Other", other, 64.0);
        ui.layout();
        let cell = ui.widget(ui.visible_children(tile)[0]).rect;
        // 16:9 in a 64 pixel square: 36 pixels high, centred, so 14 pixels of cell above it.
        let top = cell.y + (cell.h - cell.w * 9.0 / 16.0) / 2.0;
        let c = cell.center_x();
        ui.select_row(tile);
        let after = render(&mut ui, 1.0)?;
        let ink = ui.theme.text.0.to_vec();
        let at = |y: f32| pixel(&after, c, y);
        assert_eq!(
            at(top - 3.0),
            ink,
            "the ring hugs the image, 3 pixels off its top"
        );
        assert_ne!(
            at(cell.y + 1.0),
            ink,
            "and not the cell's edge, 14 pixels off"
        );
        assert_eq!(at(top + 2.0), vec![10, 200, 30, 255], "the image");
        Ok(())
    }

    #[test]
    fn a_selected_swatch_is_ringed_in_the_text_colour_and_a_text_tile_is_not() -> Result<(), Error>
    {
        let mut ui = crate::Ui::new("Swatches", crate::Theme::default(), false);
        let grid = ui.grid(crate::Ui::ROOT, "Accents");
        let accent = ui.theme.accent;
        let swatch = ui.grid_swatch(grid, "Accent", accent, 32.0);
        ui.grid_swatch(grid, "Other", accent, 32.0);
        let text = ui.grid_tile(grid, "Text", None, 0.0);
        ui.layout();
        let before = render(&mut ui, 1.0)?;
        let ink = ui.theme.text.0;
        let inked = |p: &Pixmap| {
            p.data_as_u8_slice()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|&&px| px == ink)
                .count()
        };
        ui.select_row(swatch);
        let after = render(&mut ui, 1.0)?;
        // A ring of two pixels at a radius of about 19: well over a hundred pixels of ink.
        assert!(
            inked(&after) >= inked(&before) + 100,
            "{} then {}",
            inked(&before),
            inked(&after)
        );
        let r = ui.widget(swatch).rect;
        let c = r.center_x();
        assert_eq!(
            pixel(&after, c, r.y + r.h / 2.0),
            accent.0.to_vec(),
            "the disc"
        );
        ui.select_row(text);
        let moved = render(&mut ui, 1.0)?;
        assert!(
            inked(&moved) < inked(&after),
            "the ring went with the selection"
        );
        Ok(())
    }
}
