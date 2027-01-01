//! The focus outline and the border of confined windows (doc_own_stack.md decision 31). A mark is
//! stacked with its window, under whatever stands above it, so `stack` builds what Smithay's
//! `space_render_elements` does with the marks between the windows, for `draw_view` and for the
//! DRM path alike. Corners are small bitmaps, not a shader, because the renderers include Pixman.
//! The shadow of a window or a popup (`shadow.rs`) lies under its tree, and off the borders below.
//!
//! An unconfined window's outline and every window's divider follow cosmic-comp's (#918): a
//! ring along a rounded rectangle whose coverage `Indicator` computes for each pixel of the
//! output. They match the goldens at scale 1, and at scale 1.5 on every side where cosmic-comp
//! places the window as this compositor does, at whole logical coordinates; where it places the
//! window at a fractional offset, they land a pixel apart (#918). The divider lies inside the
//! window's geometry, where decision 31 places no mark, as the maintainer chose on 2026-11-04.

use crate::background_effect::Origin;
use crate::dnd::moved;
use crate::focus_theme::{Edge, Outline};
use crate::shadow::{Level, Shadow, Shadows};
use crate::space::Space;
use crate::state::{context_name, full_screen_area, inset, laid_out, unconfined};
use smithay::backend::renderer::element::memory::{
    MemoryRenderBuffer, MemoryRenderBufferRenderElement,
};
use smithay::backend::renderer::element::solid::SolidColorRenderElement;
use smithay::backend::renderer::element::surface::{
    render_elements_from_surface_tree, KindEvaluation, WaylandSurfaceRenderElement,
};
use smithay::backend::renderer::element::utils::CropRenderElement;
use smithay::backend::renderer::element::{Element, Id, Kind, RenderElement, UnderlyingStorage};
use smithay::backend::renderer::utils::{
    CommitCounter, DamageSet, OpaqueRegions, RendererSurfaceStateUserData,
};
use smithay::backend::renderer::{Color32F, ImportAll, ImportMem, Renderer, Texture};
use smithay::desktop::utils::{bbox_from_surface_tree, under_from_surface_tree};
use smithay::desktop::{
    layer_map_for_output, LayerSurface, PopupKind, PopupManager, Window, WindowSurfaceType,
};
use smithay::output::Output;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};
use smithay::wayland::compositor::{with_states, with_surface_tree_downward, TraversalAction};
use smithay::wayland::shell::wlr_layer::Layer;
use smithay::wayland::shell::xdg::ToplevelSurface;
use std::cell::RefCell;

/// The window radius of `doc_visual_language.md`, the corners a mark follows.
const WINDOW_RADIUS: i32 = 15;
/// How far a surface tree reaches past its geometry and is still taken for a shadow. An estimate
/// (decision 31): beyond it, or beyond a quarter of the geometry, the border goes around the tree.
const SHADOW_MARGIN: i32 = 64;
/// Past every output: a client's tree can reach as far as an `i32` does, and a ring's sums must not,
/// nor a popup's (`handlers::bound_positioner`).
pub const FAR: i32 = 1 << 24;
/// The border's lines, outside first, each 1 px and each in its ring of a surface's `Rings`: the
/// white one touches neither what lies around the window nor what the client paints.
const BORDER: [(RingSlot, [f32; 4]); 3] = [
    (RingSlot::Outer, [0.0, 0.0, 0.0, 1.0]),
    (RingSlot::Middle, [1.0, 1.0, 1.0, 1.0]),
    (RingSlot::Inner, [0.0, 0.0, 0.0, 1.0]),
];
const BORDER_WIDTH: i32 = BORDER.len() as i32;
/// How far past its frame a confined window still takes input: the compositor has no grip of its
/// own, and toolkits put theirs in the margin. GTK 4's `RESIZE_HANDLE_SIZE`; GTK 3, Qt's Adwaita
/// decoration and Chromium take 10.
const GRIP: i32 = 12;
/// An unconfined window's outline and every window's divider, in a surface's `Indicators`.
const OUTLINE: usize = 0;
const DIVIDER: usize = 1;

smithay::backend::renderer::element::render_elements! {
    pub Stacked<R> where R: ImportAll + ImportMem;
    Surface=SurfaceElement<R>,
    Line=SolidColorRenderElement,
    Corner=MemoryRenderBufferRenderElement<R>,
    Pixels=Pixels<R>,
    CutSurface=CutSurface<R>,
    Shadow=Shadow<R>,
}

impl<R> Origin for Stacked<R>
where
    R: Renderer + ImportAll + ImportMem,
    Self: Element,
{
    fn origin(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        match self {
            Stacked::CutSurface(cut) => cut.origin,
            _ => self.geometry(scale).loc,
        }
    }
}

/// A bitmap drawn pixel for pixel on the output's pixels at `geometry`. Smithay's own element
/// is sized in logical pixels, which a bitmap of any size cannot be at a fractional scale.
pub struct Pixels<R: Renderer> {
    inner: MemoryRenderBufferRenderElement<R>,
    geometry: Rectangle<i32, Physical>,
}

impl<R: Renderer> Element for Pixels<R> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<R> RenderElement<R> for Pixels<R>
where
    R: Renderer + ImportMem,
    R::TextureId: 'static,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        self.inner
            .draw(frame, src, dst, damage, opaque_regions, cache)
    }
}

/// A client's surface whose opaque region holds only the output's pixels it covers whole.
/// Smithay rounds each edge of the logical region to the nearest pixel, so that at a fractional
/// scale a pixel the region covers by half, which the client antialiases, counts as opaque and
/// nothing is drawn beneath it (#978). wl_surface.set_opaque_region makes the region a hint
/// that must not grow past what the client paints opaque; a pixel lost costs only overdraw.
pub struct SurfaceElement<R: Renderer> {
    inner: WaylandSurfaceRenderElement<R>,
    /// The surface's opaque region, in its own logical pixels.
    opaque: Vec<Rectangle<i32, Logical>>,
}

impl<R: Renderer + ImportAll> Element for SurfaceElement<R> {
    fn id(&self) -> &Id {
        self.inner.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }

    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }

    fn transform(&self) -> Transform {
        self.inner.transform()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.inner.alpha() < 1.0 {
            return OpaqueRegions::default();
        }
        // The buffer is stretched over the element's whole pixels, as its damage is.
        let size = self.inner.geometry(scale).size;
        let view = self.inner.view().dst;
        self.opaque
            .iter()
            .filter_map(|region| covered(*region, view, size))
            .collect()
    }

    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }

    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl<R> RenderElement<R> for SurfaceElement<R>
where
    R: Renderer + ImportAll,
    R::TextureId: Texture + 'static,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        self.inner
            .draw(frame, src, dst, damage, opaque_regions, cache)
    }

    fn underlying_storage(&self, renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        self.inner.underlying_storage(renderer)
    }
}

/// The part of a surface that shows in a frame, and where the whole surface is: Smithay's crop
/// does not give back what it cut.
pub struct CutSurface<R: Renderer> {
    shown: CropRenderElement<SurfaceElement<R>>,
    /// The whole surface's top left.
    origin: Point<i32, Physical>,
}

impl<R: Renderer + ImportAll> CutSurface<R> {
    /// `whole` cut to `frame`, or `None` when nothing of it is there.
    fn new(whole: SurfaceElement<R>, scale: f64, frame: Rectangle<i32, Physical>) -> Option<Self> {
        let origin = whole.geometry(scale.into()).loc;
        let shown = CropRenderElement::from_element(whole, scale, frame)?;
        Some(Self { shown, origin })
    }
}

impl<R: Renderer + ImportAll> Element for CutSurface<R> {
    fn id(&self) -> &Id {
        self.shown.id()
    }

    fn current_commit(&self) -> CommitCounter {
        self.shown.current_commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.shown.src()
    }

    fn transform(&self) -> Transform {
        self.shown.transform()
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.shown.geometry(scale)
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.shown.damage_since(scale, commit)
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        self.shown.opaque_regions(scale)
    }

    fn alpha(&self) -> f32 {
        self.shown.alpha()
    }

    fn kind(&self) -> Kind {
        self.shown.kind()
    }
}

impl<R> RenderElement<R> for CutSurface<R>
where
    R: Renderer + ImportAll,
    R::TextureId: Texture + 'static,
{
    fn draw(
        &self,
        frame: &mut R::Frame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), R::Error> {
        self.shown
            .draw(frame, src, dst, damage, opaque_regions, cache)
    }

    fn underlying_storage(&self, renderer: &mut R) -> Option<UnderlyingStorage<'_>> {
        self.shown.underlying_storage(renderer)
    }
}

/// The pixels `region` covers whole when a surface of `view` logical pixels is stretched over
/// `size` physical ones: its start rounded up, its end down, and nothing when no pixel is left.
fn covered(
    region: Rectangle<i32, Logical>,
    view: Size<i32, Logical>,
    size: Size<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    if view.w <= 0 || view.h <= 0 {
        return None;
    }
    let end = moved(region.loc, Point::from((region.size.w, region.size.h)));
    let start = (
        scaled(region.loc.x, view.w, size.w, true)?,
        scaled(region.loc.y, view.h, size.h, true)?,
    );
    let end = (
        scaled(end.x, view.w, size.w, false)?,
        scaled(end.y, view.h, size.h, false)?,
    );
    (end.0 > start.0 && end.1 > start.1).then(|| Rectangle::from_extremities(start, end))
}

/// The physical edge of logical edge `at` of a surface `view` wide stretched over `size` pixels,
/// rounded up or down. In integers: the ratio as a float, size / view, puts the far edge of a
/// whole surface a rounding error short of `size`, and the floor then drops its last row.
/// `None` when `view` is not positive: the product of two `i32` fits an `i64`.
fn scaled(at: i32, view: i32, size: i32, up: bool) -> Option<i32> {
    let product = i64::from(at.clamp(0, view)).checked_mul(i64::from(size))?;
    let view = i64::from(view);
    let rounding = if up { view.checked_sub(1)? } else { 0 };
    // At most `size`, since the edge is clamped to the surface.
    i32::try_from(product.checked_add(rounding)?.checked_div(view)?).ok()
}

/// The elements of `surface`'s tree, as `render_elements_from_surface_tree` makes them, each
/// with its opaque region kept to the pixels it covers whole. Every client surface the
/// compositor draws goes through it.
pub fn surface_elements<R, E>(
    renderer: &mut R,
    surface: &WlSurface,
    location: impl Into<Point<i32, Physical>>,
    scale: impl Into<Scale<f64>>,
    alpha: f32,
    kind: impl Into<KindEvaluation>,
) -> Vec<E>
where
    R: Renderer + ImportAll,
    R::TextureId: Clone + 'static,
    E: From<SurfaceElement<R>>,
{
    let mut regions: Vec<(Id, Vec<Rectangle<i32, Logical>>)> = Vec::new();
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |surface, states, _| {
            let opaque = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .and_then(|data| data.lock().ok()?.opaque_regions().map(<[_]>::to_vec));
            if let Some(opaque) = opaque {
                regions.push((Id::from_wayland_resource(surface), opaque));
            }
        },
        |_, _, _| true,
    );
    render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<R>>(
        renderer, surface, location, scale, alpha, kind,
    )
    .into_iter()
    .map(|inner| {
        let opaque = regions
            .iter()
            .position(|(id, _)| id == inner.id())
            .map(|at| regions.swap_remove(at).1)
            .unwrap_or_default();
        E::from(SurfaceElement { inner, opaque })
    })
    .collect()
}

/// The black behind a full-screen window, whose element is `surface`'s for its whole life.
struct Backdrop(Id);

/// The shadow of `surface`, as `Backdrop`.
struct ShadowId(Id);

/// The elements of a stack under way, front to back, and the borders among them: each straight
/// side of one, its three lines together, with the count of the elements above it.
struct Pile<R>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    elements: Vec<Stacked<R>>,
    borders: Vec<(usize, Rectangle<i32, Physical>)>,
}

/// The parts of borders in sight on an output that a shadow looks through one by one: four to a
/// border that nothing covers, so 256 borders. Those past them are known only by the rectangle
/// around them all: no shadow is drawn over any part of it, even where no border is or where one
/// has since been covered.
const MOST_IN_SIGHT: usize = 1024;
/// The rectangles of one opaque region that hide a border, for the same reason.
const MOST_OPAQUE: usize = 32;

impl<R> Pile<R>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    fn new() -> Self {
        Self {
            elements: Vec::new(),
            borders: Vec::new(),
        }
    }

    /// The elements, each shadow drawn off the straight lines of the borders below it that are
    /// seen there, so that no number of shadows darkens a white line (decision 31). A line under
    /// an opaque region is not seen, and the shadow is whole over it.
    fn finish(self, scale: f64) -> Vec<Stacked<R>> {
        let Self {
            mut elements,
            mut borders,
        } = self;
        let mut seen: Vec<Rectangle<i32, Physical>> = Vec::new();
        let mut rest: Option<Rectangle<i32, Physical>> = None;
        let around =
            |rest: Option<Rectangle<_, _>>, side| Some(rest.map_or(side, |rest| rest.merge(side)));
        let mut kept = Vec::with_capacity(elements.len());
        while let Some(mut element) = elements.pop() {
            let drawn = match &mut element {
                Stacked::Shadow(shadow) => shadow.keep_off(&seen, rest),
                _ if seen.is_empty() && rest.is_none() => true,
                other => {
                    let at = other.geometry(scale.into()).loc;
                    let opaque = other.opaque_regions(scale.into());
                    let opaque = opaque
                        .iter()
                        .take(MOST_OPAQUE)
                        .map(|region| Rectangle::new(moved(at, region.loc), region.size));
                    let left = Vec::from_iter(rest);
                    rest = Rectangle::subtract_rects_many_in_place(left, opaque.clone())
                        .into_iter()
                        .fold(None, around);
                    seen = Rectangle::subtract_rects_many_in_place(seen, opaque);
                    let past = seen.drain(seen.len().min(MOST_IN_SIGHT)..);
                    rest = past.fold(rest, around);
                    true
                }
            };
            if drawn {
                kept.push(element);
            }
            // The border whose first line this was: above it, it is seen.
            while let Some((_, side)) = borders.pop_if(|(above, _)| *above == elements.len()) {
                if seen.len() < MOST_IN_SIGHT {
                    seen.push(side);
                } else {
                    rest = around(rest, side);
                }
            }
        }
        kept.reverse();
        kept
    }
}

/// What the marks of one frame need from the session, read before the backend is borrowed.
pub struct Marks {
    pub focused: Option<Window>,
    /// `None` when the setting is off.
    pub outline: Option<Outline>,
    pub edge: Edge,
    pub shadows: Shadows,
    /// The surfaces that set a blur region (`background_effect.rs`).
    pub blurred: crate::background_effect::Regions,
    /// The drag icons and where each goes (`State::drawn_drag_icons`).
    pub drag: Vec<(WlSurface, Point<i32, Logical>)>,
    /// The workspace slides under way (`workspace/slide.rs`).
    pub slides: Vec<crate::workspace::slide::Shown>,
    /// Whether the reveal key is held: each window shows its security context's name (OS4).
    pub reveal: bool,
}

/// Whether `surface` belongs to a confined client. A surface whose client is gone, or unknown,
/// counts as confined: the mark is what fails safe.
fn confined(surface: &WlSurface) -> bool {
    surface.client().is_none_or(|client| !unconfined(&client))
}

/// The rectangle a border surrounds: the geometry, or the tree when it strays beyond a shadow.
fn framed(
    geometry: Rectangle<i32, Logical>,
    tree: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let right = |r: Rectangle<i32, Logical>| r.loc.x.saturating_add(r.size.w);
    let bottom = |r: Rectangle<i32, Logical>| r.loc.y.saturating_add(r.size.h);
    let reach = |side: i32| SHADOW_MARGIN.min(side / 4);
    let (across, down) = (reach(geometry.size.w), reach(geometry.size.h));
    let strays = geometry.loc.x.saturating_sub(tree.loc.x) > across
        || geometry.loc.y.saturating_sub(tree.loc.y) > down
        || right(tree).saturating_sub(right(geometry)) > across
        || bottom(tree).saturating_sub(bottom(geometry)) > down;
    if strays {
        tree.merge(geometry)
    } else {
        geometry
    }
}

/// What the border of `window` surrounds and its name plate starts in, with the window's
/// geometry at `located`.
fn window_frame(window: &Window, located: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
    let bbox = window.bbox();
    let drawn_at = less(located.loc, window.geometry().loc);
    framed(
        located,
        Rectangle::new(moved(bbox.loc, drawn_at), bbox.size),
    )
}

/// What the border of `popup` surrounds, with its tree's origin at `tree_at`; `None` for one with
/// nothing mapped. As for a window, a client's geometry reaches no further than what it paints.
fn popup_frame(popup: &PopupKind, tree_at: Point<i32, Logical>) -> Option<Rectangle<i32, Logical>> {
    let tree = bbox_from_surface_tree(popup.wl_surface(), tree_at);
    if tree.is_empty() {
        return None;
    }
    let geometry = popup.geometry();
    let declared = Rectangle::new(moved(tree_at, geometry.loc), geometry.size);
    Some(framed(declared.intersection(tree).unwrap_or(tree), tree))
}

/// `popup_frame` for a popup of the window of `surface` that is drawn, and takes input, in it
/// alone: a confined client's. `None` for any other, and for one with nothing mapped.
fn popup_cut(
    surface: &WlSurface,
    popup: &PopupKind,
    tree_at: Point<i32, Logical>,
) -> Option<Rectangle<i32, Logical>> {
    (confined(surface) || confined(popup.wl_surface()))
        .then(|| popup_frame(popup, tree_at))
        .flatten()
}

/// The edge of a client outside a security context, whose surface tree is `tree`: the
/// compositor's, which then draws the shadow, when the client shows nothing past its `geometry`
/// (decision 31). `None` when it does, and with nothing mapped. A geometry reaches no further
/// than the tree, so the two are then one.
fn unconfined_edge(
    geometry: Rectangle<i32, Logical>,
    tree: Rectangle<i32, Logical>,
) -> Option<Rectangle<i32, Logical>> {
    (!tree.is_empty() && geometry.contains_rect(tree)).then_some(tree)
}

/// `unconfined_edge` of `popup`, with its tree's origin at `tree_at`.
fn popup_edge(popup: &PopupKind, tree_at: Point<i32, Logical>) -> Option<Rectangle<i32, Logical>> {
    let tree = bbox_from_surface_tree(popup.wl_surface(), tree_at);
    let geometry = popup.geometry();
    let declared = Rectangle::new(moved(tree_at, geometry.loc), geometry.size);
    // The geometry of a client that declares none is its tree.
    unconfined_edge(if geometry.is_empty() { tree } else { declared }, tree)
}

/// Where the tree of `root`, `window`'s surface or a popup's of it, takes input when its client is
/// confined, in `root`'s coordinates: the frame it is drawn in and, for a window that is neither
/// full screen nor maximised, the grips its toolkit may put around it. `None` for an unconfined
/// client's, which takes input wherever its regions say.
pub fn input_reach(window: &Window, root: &WlSurface) -> Option<Rectangle<i32, Logical>> {
    let toplevel = window.toplevel()?;
    let surface = toplevel.wl_surface();
    if root != surface {
        return PopupManager::popups_for_surface(surface)
            .find(|(popup, _)| popup.wl_surface() == root)
            .and_then(|(popup, _)| popup_cut(surface, &popup, Point::default()));
    }
    let grip = if marked(toplevel) { GRIP } else { 0 };
    confined(surface).then(|| grown(window_frame(window, window.geometry()), grip))
}

/// `Window::surface_under` for `at` in the window's coordinates, with a confined client's trees
/// cut as they are drawn, so that a click goes to what is seen there: each to its `input_reach`.
pub fn surface_under(
    window: &Window,
    at: Point<f64, Logical>,
) -> Option<(WlSurface, Point<i32, Logical>)> {
    let surface = window.toplevel()?.wl_surface();
    let inside = |frame: Rectangle<i32, Logical>| frame.to_f64().contains(at);
    let all = WindowSurfaceType::ALL;
    let origin = window.geometry().loc;
    PopupManager::popups_for_surface(surface)
        .find_map(|(popup, offset)| {
            let tree_at = less(moved(origin, offset), popup.geometry().loc);
            if !popup_cut(surface, &popup, tree_at).is_none_or(inside) {
                return None;
            }
            under_from_surface_tree(popup.wl_surface(), at, tree_at, all)
        })
        .or_else(|| {
            if !input_reach(window, surface).is_none_or(inside) {
                return None;
            }
            under_from_surface_tree(surface, at, (0, 0), all)
        })
}

/// `rectangle` grown by `by` on every side, saturating at the coordinate bounds as Smithay's
/// own arithmetic on points and sizes does.
pub(crate) fn grown<Kind>(rectangle: Rectangle<i32, Kind>, by: i32) -> Rectangle<i32, Kind> {
    let twice = by.saturating_mul(2);
    Rectangle::new(
        less(rectangle.loc, Point::from((by, by))),
        Size::from((
            rectangle.size.w.saturating_add(twice),
            rectangle.size.h.saturating_add(twice),
        )),
    )
}

/// `at` less `by`, saturating at the coordinate bounds as Smithay's own arithmetic does.
pub(crate) fn less<Kind>(at: Point<i32, Kind>, by: Point<i32, Kind>) -> Point<i32, Kind> {
    Point::from((at.x.saturating_sub(by.x), at.y.saturating_sub(by.y)))
}

/// The bytes of a `w` by `h` bitmap of four bytes a pixel. In 64 bits they always fit; were they
/// not to, they are the most there are, so that no limit lets them through.
pub(crate) fn bitmap_bytes(w: i32, h: i32) -> usize {
    let side = |n: i32| usize::try_from(n).unwrap_or(0);
    side(w).saturating_mul(side(h)).saturating_mul(4)
}

/// One ring's corners and the ids of its lines. A window keeps its own, since the damage
/// tracker tells elements apart by id; `key` says what they were made for.
#[derive(Clone)]
struct Ring {
    key: (i32, i32, [f32; 4]),
    corners: Option<[MemoryRenderBuffer; 4]>,
    lines: [Id; 4],
}

/// The rings of a surface: the border's lines and the outline.
#[derive(Default)]
struct Rings(RefCell<RingSlots>);

/// A ring of a surface's `Rings`: one of the border's lines, outside first, or the focus outline
/// of a confined window, outside the border.
#[derive(Clone, Copy)]
enum RingSlot {
    Outer,
    Middle,
    Inner,
    Outline,
}

/// What each `RingSlot` of a surface holds, once made.
#[derive(Default)]
struct RingSlots {
    outer: Option<Ring>,
    middle: Option<Ring>,
    inner: Option<Ring>,
    outline: Option<Ring>,
}

impl RingSlots {
    fn slot(&mut self, slot: RingSlot) -> &mut Option<Ring> {
        match slot {
            RingSlot::Outer => &mut self.outer,
            RingSlot::Middle => &mut self.middle,
            RingSlot::Inner => &mut self.inner,
            RingSlot::Outline => &mut self.outline,
        }
    }

    /// The border's rings, outside first.
    fn border(&self) -> [&Option<Ring>; 3] {
        [&self.outer, &self.middle, &self.inner]
    }
}

/// How much of pixel (`across`, `down`) a quarter ring `line` thick covers in a square of side
/// `side`, both counted from the arc's centre.
fn coverage(side: i32, line: i32, across: i32, down: i32) -> f32 {
    let (outer, inner) = (side as f32, side.saturating_sub(line) as f32);
    let from = (across as f32 + 0.5).hypot(down as f32 + 0.5);
    (outer - from + 0.5).clamp(0.0, 1.0) * (from - inner + 0.5).clamp(0.0, 1.0)
}

/// The corner of a ring as a premultiplied bitmap: top left, or at the side `right` and `lower`
/// name.
fn corner(side: i32, line: i32, colour: [f32; 4], right: bool, lower: bool) -> MemoryRenderBuffer {
    let [red, green, blue, alpha] = colour;
    let mut bytes = Vec::with_capacity(bitmap_bytes(side, side));
    // The pixel as far from the other end: `at` is below `side`, so nothing saturates.
    let far = |at: i32| side.saturating_sub(at).saturating_sub(1);
    for y in 0..side {
        for x in 0..side {
            let across = if right { x } else { far(x) };
            let down = if lower { y } else { far(y) };
            let cover = coverage(side, line, across, down) * alpha;
            let byte = |channel: f32| (channel * cover * 255.0).round() as u8;
            bytes.extend([byte(blue), byte(green), byte(red), byte(1.0)]);
        }
    }
    MemoryRenderBuffer::from_slice(
        &bytes,
        smithay::backend::allocator::Fourcc::Argb8888,
        (side, side),
        1,
        Transform::Normal,
        None,
    )
}

/// The ring `slot` of `surface`, made anew when what it draws changed.
fn kept_ring(surface: &WlSurface, slot: RingSlot, side: i32, line: i32, colour: [f32; 4]) -> Ring {
    let key = (side, line, colour);
    with_states(surface, |states| {
        let rings = states.data_map.get_or_insert(Rings::default);
        let mut rings = rings.0.borrow_mut();
        let kept = rings.slot(slot);
        match kept {
            Some(ring) if ring.key == key => ring.clone(),
            _ => {
                let ring = Ring {
                    key,
                    corners: (side > 0).then(|| {
                        [(false, false), (true, false), (false, true), (true, true)]
                            .map(|(right, lower)| corner(side, line, colour, right, lower))
                    }),
                    lines: std::array::from_fn(|_| Id::new()),
                };
                *kept = Some(ring.clone());
                ring
            }
        }
    })
}

/// The radius of a corner of a mark `size` large: `radius` in logical pixels, no more than half
/// the shorter side holds, and in the output's pixels at `scale`.
fn corner_side(radius: i32, size: Size<i32, Physical>, scale: f64) -> (i32, i32) {
    let logical = radius.min(((size.w.min(size.h) / 2) as f64 / scale) as i32);
    let side = ((f64::from(logical) * scale).round() as i32).max(0);
    (logical, side)
}

/// A ring just inside `rectangle`, `line` pixels thick, and its lines at the top, the bottom, the
/// left and the right. The corners of `round` take `radius`, logical, and the others are square.
/// In the order top left, top right, bottom left and bottom right.
#[allow(clippy::too_many_arguments)]
fn ring<R>(
    renderer: &mut R,
    elements: &mut Vec<Stacked<R>>,
    surface: &WlSurface,
    slot: RingSlot,
    rectangle: Rectangle<i32, Physical>,
    line: i32,
    (radius, round): (i32, [bool; 4]),
    scale: f64,
    colour: [f32; 4],
) -> [Rectangle<i32, Physical>; 4]
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let (x, y, w, h) = (
        rectangle.loc.x,
        rectangle.loc.y,
        rectangle.size.w,
        rectangle.size.h,
    );
    let (logical, side) = corner_side(radius, rectangle.size, scale);
    let kept = kept_ring(surface, slot, side, line, colour);
    let inset = round.map(|round| if round { side } else { 0 });
    let [top_left, top_right, bottom_left, bottom_right] = inset;
    // Saturating at the coordinate bounds, as Smithay's own arithmetic does.
    let (right, bottom) = (x.saturating_add(w), y.saturating_add(h));
    let between = |length: i32, from: i32, to: i32| length.saturating_sub(from).saturating_sub(to);
    let lines = [
        (
            (x.saturating_add(top_left), y),
            (between(w, top_left, top_right), line),
        ),
        (
            (x.saturating_add(bottom_left), bottom.saturating_sub(line)),
            (between(w, bottom_left, bottom_right), line),
        ),
        (
            (x, y.saturating_add(top_left.max(line))),
            (line, between(h, top_left.max(line), bottom_left.max(line))),
        ),
        (
            (
                right.saturating_sub(line),
                y.saturating_add(top_right.max(line)),
            ),
            (
                line,
                between(h, top_right.max(line), bottom_right.max(line)),
            ),
        ),
    ]
    // On a ring too small for its corners no line is left between them.
    .map(|(at, (w, h)): ((i32, i32), (i32, i32))| {
        Rectangle::new(at.into(), (w.max(0), h.max(0)).into())
    });
    let [red, green, blue, alpha] = colour;
    let solid = Color32F::new(red * alpha, green * alpha, blue * alpha, alpha);
    for (id, drawn) in kept.lines.iter().zip(lines) {
        if !drawn.is_empty() {
            elements.push(Stacked::Line(SolidColorRenderElement::new(
                id.clone(),
                drawn,
                CommitCounter::default(),
                solid,
                Kind::Unspecified,
            )));
        }
    }
    let Some(corners) = &kept.corners else {
        return lines;
    };
    let (far_x, far_y) = (right.saturating_sub(side), bottom.saturating_sub(side));
    let places = [(x, y), (far_x, y), (x, far_y), (far_x, far_y)];
    for ((buffer, place), round) in corners.iter().zip(places).zip(round) {
        if !round {
            continue;
        }
        let drawn = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((f64::from(place.0), f64::from(place.1))),
            buffer,
            None,
            None,
            Some((logical, logical).into()),
            Kind::Unspecified,
        );
        match drawn {
            Ok(corner) => elements.push(Stacked::Corner(corner)),
            Err(error) => tracing::warn!(?error, "a mark's corner could not be imported"),
        }
    }
    lines
}

/// A ring `thickness` logical pixels wide just inside a rectangle of `size` logical pixels,
/// drawn on `pixels` of the output at `scale`, with outer corners of `radius`, top left, top
/// right, bottom right and bottom left: the ring cosmic-comp draws as the outline and as the divider.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Indicator {
    size: Size<i32, Logical>,
    pixels: Size<i32, Physical>,
    thickness: i32,
    radius: [i32; 4],
    scale: f64,
}

/// A rectangle with rounded corners, in physical pixels: its left, top, right and bottom sides,
/// and the radius of each corner in the order of `Indicator::radius`.
#[derive(Clone, Copy)]
pub(crate) struct Rounded {
    pub(crate) sides: [f64; 4],
    pub(crate) radius: [f64; 4],
}

impl Rounded {
    /// The radius of each corner, no more than half the shorter side holds.
    pub(crate) fn radii(&self) -> [f64; 4] {
        let [left, top, right, bottom] = self.sides;
        let half = ((right - left).min(bottom - top) / 2.0).max(0.0);
        self.radius.map(|radius| radius.clamp(0.0, half))
    }

    /// The signed distance from (`x`, `y`) to the boundary, negative inside. A point lies
    /// `past_x` beyond the nearer of the left and right sides and `past_y` beyond the nearer of
    /// the top and bottom, both negative within them. Within the radius of both sides it is in a
    /// corner's square, where the boundary is the corner's circle, centred `radius` in from both
    /// sides; anywhere else the boundary nearest to it is the nearer side.
    fn distance(&self, x: f64, y: f64) -> f64 {
        let [left, top, right, bottom] = self.sides;
        let [top_left, top_right, bottom_right, bottom_left] = self.radii();
        let radius = match (x < (left + right) / 2.0, y < (top + bottom) / 2.0) {
            (true, true) => top_left,
            (false, true) => top_right,
            (false, false) => bottom_right,
            (true, false) => bottom_left,
        };
        let past_x = (left - x).max(x - right);
        let past_y = (top - y).max(y - bottom);
        let (from_x, from_y) = (past_x + radius, past_y + radius);
        if from_x > 0.0 && from_y > 0.0 {
            from_x.hypot(from_y) - radius
        } else {
            past_x.max(past_y)
        }
    }

    /// How much of the pixel centred at (`x`, `y`) the shape covers: the share of the pixel a
    /// straight boundary at that distance leaves inside, so the band between covered and not is
    /// one pixel wide and centred on the boundary.
    pub(crate) fn covers(&self, x: f64, y: f64) -> f64 {
        (0.5 - self.distance(x, y)).clamp(0.0, 1.0)
    }
}

/// A rectangle of an indicator's pixels, from its top left pixel.
type Cell = Rectangle<i32, Physical>;

/// The runs of `range` where `covered` holds, each as its first and one past its last.
fn runs(range: std::ops::Range<i32>, covered: impl Fn(i32) -> bool) -> Vec<(i32, i32)> {
    let mut runs: Vec<(i32, i32)> = Vec::new();
    for at in range.filter(|&at| covered(at)) {
        match runs.last_mut() {
            // `at` lies in `range`, so one past it does not saturate.
            Some((_, end)) if *end == at => *end = at.saturating_add(1),
            _ => runs.push((at, at.saturating_add(1))),
        }
    }
    runs
}

impl Indicator {
    /// The ring's outer and inner boundaries, in the output's pixels from its top left pixel.
    /// The outer one is the pixels the ring is drawn on. The inner one is inset by the thickness
    /// at the scale, with each corner's radius smaller by as much, and each of its sides on the
    /// nearer line between two pixels; half way, the line above or to the left, as a rasteriser's
    /// top-left rule takes a pixel whose centre falls on an edge. A straight side then covers
    /// whole pixels: a thickness of 4.5 pixels is 4 on the left and the top and 5 on the right and
    /// the bottom. The chooser's golden at scale 1.5 shows the left, the right and the bottom so;
    /// its top is 5 and its divider a row lower, since cosmic-comp places that window at a
    /// fractional logical offset.
    fn boundaries(&self) -> [Rounded; 2] {
        let (w, h) = (f64::from(self.pixels.w), f64::from(self.pixels.h));
        let thickness = f64::from(self.thickness) * self.scale;
        let radius = self.radius.map(|corner| f64::from(corner) * self.scale);
        let line = |at: f64| (at - 0.5).ceil();
        let outer = Rounded {
            sides: [0.0, 0.0, w, h],
            radius,
        };
        let inner = Rounded {
            sides: [
                line(thickness),
                line(thickness),
                line(w - thickness),
                line(h - thickness),
            ],
            radius: radius.map(|corner| (corner - thickness).max(0.0)),
        };
        [outer, inner]
    }

    /// How much of pixel (`x`, `y`) the ring covers: what its outer boundary covers less what its
    /// inner one does.
    fn coverage(&self, x: i32, y: i32) -> f64 {
        let (x, y) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        let [outer, inner] = self.boundaries();
        (outer.covers(x, y) - inner.covers(x, y)).max(0.0)
    }

    /// How far in from the left, the top, the right and the bottom the ring's corners and its
    /// inner sides reach, in pixels: past them a pixel is covered as its row says, or its column.
    fn reach(&self) -> [f64; 4] {
        let [outer, inner] = self.boundaries();
        let [left, top, right, bottom] = inner.sides;
        let insets = [
            left,
            top,
            f64::from(self.pixels.w) - right,
            f64::from(self.pixels.h) - bottom,
        ];
        // The two corners at the ends of each side, in the order of `insets`.
        let by_side = |radii: [f64; 4]| {
            let [top_left, top_right, bottom_right, bottom_left] = radii;
            [
                [top_left, bottom_left],
                [top_left, top_right],
                [top_right, bottom_right],
                [bottom_right, bottom_left],
            ]
        };
        let mut reach = insets;
        let corners = by_side(outer.radii())
            .into_iter()
            .zip(by_side(inner.radii()));
        for (reach, (outer, inner)) in reach.iter_mut().zip(corners) {
            let inset = *reach;
            for (outer, inner) in outer.into_iter().zip(inner) {
                *reach = reach.max(outer).max(inset + inner);
            }
        }
        reach
    }

    /// The ring's pieces in `colour`: its corners' bitmaps and its lines' ids.
    fn made(&self, colour: [f32; 4]) -> Pieces {
        let (cells, lines) = self.pieces();
        Pieces {
            made_for: (*self, colour),
            bitmaps: cells
                .into_iter()
                .map(|cell| (self.bitmap(cell, colour), cell))
                .collect(),
            lines: lines.into_iter().map(|line| (Id::new(), line)).collect(),
        }
    }

    /// The ring in pieces, from its top left pixel: bitmaps at the corners, where a pixel can
    /// be partly covered, and lines along the sides, where a pixel is covered or not. Past the
    /// corners' reach a pixel is covered as its row says, between the left and right corners,
    /// or as its column says, between the top and bottom ones; inside both, not at all.
    fn pieces(&self) -> (Vec<Cell>, Vec<Cell>) {
        let (w, h) = (self.pixels.w, self.pixels.h);
        if w <= 0 || h <= 0 {
            return (Vec::new(), Vec::new());
        }
        let [left, top, right, bottom] = self.reach();
        let centre = |at: i32| f64::from(at) + 0.5;
        let (width, height) = (f64::from(w), f64::from(h));
        let left = (0..w).take_while(|&x| centre(x) < left).count() as i32;
        let right = (0..w)
            .rev()
            .take_while(|&x| centre(x) > width - right)
            .count() as i32;
        let top = (0..h).take_while(|&y| centre(y) < top).count() as i32;
        let bottom = (0..h)
            .rev()
            .take_while(|&y| centre(y) > height - bottom)
            .count() as i32;
        // On a ring too small for its corners, they meet and take every pixel between them.
        // Each count lies in 0..=w or 0..=h, so no difference saturates.
        let (right, bottom) = (
            right.min(w.saturating_sub(left)),
            bottom.min(h.saturating_sub(top)),
        );
        let (far_x, far_y) = (w.saturating_sub(right), h.saturating_sub(bottom));
        let (middle_w, middle_h) = (far_x.saturating_sub(left), far_y.saturating_sub(top));
        let cells = [
            ((0, 0), (left, top)),
            ((far_x, 0), (right, top)),
            ((0, far_y), (left, bottom)),
            ((far_x, far_y), (right, bottom)),
        ];
        let bitmaps = cells
            .into_iter()
            .filter(|(_, (cell_w, cell_h))| *cell_w > 0 && *cell_h > 0)
            .map(|(at, size)| Rectangle::new(at.into(), size.into()))
            .collect();
        let mut lines = Vec::new();
        if middle_w > 0 {
            for rows in [0..top, far_y..h] {
                for (from, to) in runs(rows, |y| self.coverage(left, y) >= 1.0) {
                    let length = to.saturating_sub(from);
                    lines.push(Rectangle::new(
                        (left, from).into(),
                        (middle_w, length).into(),
                    ));
                }
            }
        }
        if middle_h > 0 {
            for columns in [0..left, far_x..w] {
                for (from, to) in runs(columns, |x| self.coverage(x, top) >= 1.0) {
                    let length = to.saturating_sub(from);
                    lines.push(Rectangle::new(
                        (from, top).into(),
                        (length, middle_h).into(),
                    ));
                }
            }
        }
        (bitmaps, lines)
    }

    /// `cell` of the ring in `colour`, straight, as a premultiplied bitmap.
    fn bitmap(&self, cell: Rectangle<i32, Physical>, colour: [f32; 4]) -> MemoryRenderBuffer {
        let [red, green, blue, alpha] = colour;
        let mut bytes = Vec::with_capacity(bitmap_bytes(cell.size.w, cell.size.h));
        let end = moved(cell.loc, Point::from((cell.size.w, cell.size.h)));
        for y in cell.loc.y..end.y {
            for x in cell.loc.x..end.x {
                let cover = self.coverage(x, y) as f32 * alpha;
                let byte = |channel: f32| (channel * cover * 255.0).round() as u8;
                bytes.extend([byte(blue), byte(green), byte(red), byte(1.0)]);
            }
        }
        MemoryRenderBuffer::from_slice(
            &bytes,
            smithay::backend::allocator::Fourcc::Argb8888,
            (cell.size.w, cell.size.h),
            1,
            Transform::Normal,
            None,
        )
    }
}

/// An indicator's pieces as last made, from its top left pixel. A window keeps its own, since
/// the damage tracker tells elements apart by id; `made_for` says what they were made for.
#[derive(Clone)]
struct Pieces {
    made_for: (Indicator, [f32; 4]),
    bitmaps: Vec<(MemoryRenderBuffer, Rectangle<i32, Physical>)>,
    lines: Vec<(Id, Rectangle<i32, Physical>)>,
}

/// The pieces of a surface's outline and divider, one of each for every scale it is drawn at, so
/// that a window across outputs of two scales does not make them anew at every frame. Past
/// `SCALES` scales the oldest is dropped.
#[derive(Default)]
struct Indicators(RefCell<Vec<(usize, Pieces)>>);

/// The scales a surface keeps its indicators at: more than the outputs it spans at once.
const SCALES: usize = 4;

impl Indicators {
    /// The indicator `slot` in `shape` and `colour`, made anew when what it draws at that scale
    /// changed.
    fn pieces(&self, slot: usize, shape: Indicator, colour: [f32; 4]) -> Pieces {
        let made_for = (shape, colour);
        let mut kept = self.0.borrow_mut();
        let at_scale = |(kind, pieces): &&mut (usize, Pieces)| {
            *kind == slot && pieces.made_for.0.scale == shape.scale
        };
        let found = kept.iter_mut().find(at_scale);
        match found {
            Some((_, pieces)) if pieces.made_for == made_for => pieces.clone(),
            Some((_, pieces)) => {
                *pieces = shape.made(colour);
                pieces.clone()
            }
            None => {
                let full = kept.iter().filter(|(kind, _)| *kind == slot).count() >= SCALES;
                let oldest = kept.iter().position(|(kind, _)| *kind == slot);
                if let Some(oldest) = oldest.filter(|_| full) {
                    kept.remove(oldest);
                }
                let pieces = shape.made(colour);
                kept.push((slot, pieces.clone()));
                pieces
            }
        }
    }
}

/// The indicator `slot` of `surface`, made anew when what it draws changed.
fn kept_pieces(surface: &WlSurface, slot: usize, shape: Indicator, colour: [f32; 4]) -> Pieces {
    with_states(surface, |states| {
        states
            .data_map
            .get_or_insert(Indicators::default)
            .pieces(slot, shape, colour)
    })
}

/// The indicator `shape` with its top left pixel at `at`, in `colour`, straight.
fn indicator<R>(
    renderer: &mut R,
    elements: &mut Vec<Stacked<R>>,
    surface: &WlSurface,
    slot: usize,
    (shape, at): (Indicator, Point<i32, Physical>),
    colour: [f32; 4],
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let pieces = kept_pieces(surface, slot, shape, colour);
    let [red, green, blue, alpha] = colour;
    let solid = Color32F::new(red * alpha, green * alpha, blue * alpha, alpha);
    for (id, line) in pieces.lines {
        elements.push(Stacked::Line(SolidColorRenderElement::new(
            id,
            Rectangle::new(moved(at, line.loc), line.size),
            CommitCounter::default(),
            solid,
            Kind::Unspecified,
        )));
    }
    for (buffer, cell) in &pieces.bitmaps {
        let loc = moved(at, cell.loc);
        let drawn = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::<f64, Physical>::from((f64::from(loc.x), f64::from(loc.y))),
            buffer,
            None,
            None,
            None,
            Kind::Unspecified,
        );
        match drawn {
            Ok(inner) => elements.push(Stacked::Pixels(Pixels {
                inner,
                geometry: Rectangle::new(loc, cell.size),
            })),
            Err(error) => tracing::warn!(?error, "a mark's corner could not be imported"),
        }
    }
}

/// Where one output draws: its place in the space, and what a border is cut to.
struct Place {
    origin: Point<i32, Logical>,
    scale: f64,
    /// The whole output and its window area, both in the space.
    output: Rectangle<i32, Logical>,
    area: Rectangle<i32, Logical>,
}

impl Place {
    fn physical(&self, rectangle: Rectangle<i32, Logical>) -> Rectangle<i32, Physical> {
        let near = |at: Point<i32, Logical>| (at.x.clamp(-FAR, FAR), at.y.clamp(-FAR, FAR));
        let start = less(rectangle.loc, self.origin);
        let end = moved(start, Point::from((rectangle.size.w, rectangle.size.h)));
        Rectangle::<i32, Logical>::from_extremities(near(start), near(end))
            .to_physical_precise_round(Scale::from(self.scale))
    }

    fn pixels(&self, logical: i32) -> i32 {
        ((f64::from(logical) * self.scale).round() as i32).max(1)
    }

    /// The ring cosmic-comp draws over `rectangle`, and the output's pixel of its top left corner.
    fn indicator(
        &self,
        rectangle: Rectangle<i32, Logical>,
        thickness: i32,
        radius: [i32; 4],
    ) -> (Indicator, Point<i32, Physical>) {
        let shown = self.physical(rectangle);
        let shape = Indicator {
            size: rectangle.size,
            pixels: shown.size,
            thickness,
            radius,
            scale: self.scale,
        };
        (shape, shown.loc)
    }
}

/// What a shadow starts from on the output's pixels, and the radius of its corners, top left,
/// top right, bottom right and bottom left.
type Outside = (Rectangle<i32, Physical>, [f64; 4]);

/// `frame` grown by `line` pixels and cut to `cut`, and which of its corners stay round, top left,
/// top right, bottom left and bottom right: one is square where the cut falls.
fn cut_to(
    frame: Rectangle<i32, Logical>,
    line: i32,
    cut: Rectangle<i32, Logical>,
    place: &Place,
) -> Option<(Rectangle<i32, Physical>, [bool; 4])> {
    let around = grown(place.physical(frame), line);
    let shown = around.intersection(place.physical(cut))?;
    let (left, top) = (shown.loc.x == around.loc.x, shown.loc.y == around.loc.y);
    let right = shown.size.w + shown.loc.x == around.size.w + around.loc.x;
    let bottom = shown.size.h + shown.loc.y == around.size.h + around.loc.y;
    let round = [left && top, right && top, left && bottom, right && bottom];
    Some((shown, round))
}

/// The border around `frame`, cut to `cut`: outside the frame where it fits and over the
/// client's content where it does not, with square corners where the cut falls. Gives back its
/// outer edge, `None` when nothing of it is shown.
fn border<R>(
    renderer: &mut R,
    pile: &mut Pile<R>,
    surface: &WlSurface,
    frame: Rectangle<i32, Logical>,
    cut: Rectangle<i32, Logical>,
    place: &Place,
) -> Option<Outside>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let line = place.pixels(1);
    let (shown, round) = cut_to(frame, BORDER_WIDTH.saturating_mul(line), cut, place)?;
    let mut rectangle = shown;
    let mut radius = WINDOW_RADIUS + BORDER_WIDTH;
    let (_, corner) = corner_side(radius, shown.size, place.scale);
    let above = pile.elements.len();
    let mut sides: [Option<Rectangle<i32, Physical>>; 4] = [None; 4];
    for (slot, colour) in BORDER {
        let scale = place.scale;
        let rounded = (radius, round);
        let lines = ring(
            renderer,
            &mut pile.elements,
            surface,
            slot,
            rectangle,
            line,
            rounded,
            scale,
            colour,
        );
        for (side, line) in sides.iter_mut().zip(lines) {
            if !line.is_empty() {
                *side = Some(side.map_or(line, |side| side.merge(line)));
            }
        }
        rectangle = Rectangle::new(
            rectangle.loc + Point::from((line, line)),
            (
                (rectangle.size.w - line * 2).max(0),
                (rectangle.size.h - line * 2).max(0),
            )
                .into(),
        );
        radius -= 1;
    }
    let sides = sides.into_iter().flatten();
    pile.borders.extend(sides.map(|side| (above, side)));
    let [top_left, top_right, bottom_left, bottom_right] =
        round.map(|round| if round { f64::from(corner) } else { 0.0 });
    Some((shown, [top_left, top_right, bottom_right, bottom_left]))
}

/// What a shadow starts from where there is no border: `frame` cut to `cut` as a border is, with
/// the theme's window corners, square where the cut falls.
fn bare_edge(
    frame: Rectangle<i32, Logical>,
    cut: Rectangle<i32, Logical>,
    edge: &Edge,
    place: &Place,
) -> Option<Outside> {
    let (shown, [top_left, top_right, bottom_left, bottom_right]) = cut_to(frame, 0, cut, place)?;
    let round = [top_left, top_right, bottom_right, bottom_left];
    let mut radius = edge.radius.map(|corner| f64::from(corner) * place.scale);
    for (radius, round) in radius.iter_mut().zip(round) {
        if !round {
            *radius = 0.0;
        }
    }
    Some((shown, radius))
}

/// The shadow of `surface`, of `level`, around `outside`.
fn cast<R>(
    renderer: &mut R,
    pile: &mut Pile<R>,
    surface: &WlSurface,
    level: Level,
    outside: Outside,
    shadows: &Shadows,
    scale: f64,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let id = with_states(surface, |states| {
        let kept = states.data_map.get_or_insert(|| ShadowId(Id::new()));
        kept.0.clone()
    });
    match Shadow::new(renderer, id, shadows, level, outside, scale) {
        Ok(shadow) => pile.elements.extend(shadow.map(Stacked::Shadow)),
        Err(error) => tracing::warn!(?error, "a shadow could not be imported"),
    }
}

/// How far inside a window's top left corner its name plate is drawn, in logical pixels.
const PLATE_INSET: i32 = 8;

/// What a surface's name plate was last made for, the name, the bits of the scale and the
/// room it was given, and the plate.
type MadePlate = (
    (String, u64, (i32, i32)),
    MemoryRenderBuffer,
    Size<i32, Physical>,
);

/// A surface's name plate as last made. A window keeps its own, since the damage tracker
/// tells elements apart by the buffer's id.
#[derive(Default)]
struct NamePlate(RefCell<Option<MadePlate>>);

/// While the reveal key is held: the name `surface`'s security context gives, on a plate
/// inside the top left corner of `frame` cut to `cut`, over the client's content (OS4). A
/// window outside a security context shows none; a confined one whose context names nothing,
/// an X11 window's included, shows the plate's rim alone, as it does when the font is missing.
/// The plate's place depends on its own window alone: nothing above it moves, hides or cuts it,
/// so that no client can move a plate away from a corner where it draws a false one.
fn name_plate<R>(
    renderer: &mut R,
    elements: &mut Vec<Stacked<R>>,
    surface: &WlSurface,
    frame: Rectangle<i32, Logical>,
    cut: Rectangle<i32, Logical>,
    place: &Place,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    if !confined(surface) {
        return;
    }
    let name = surface
        .client()
        .and_then(|client| context_name(&client))
        .unwrap_or_default();
    let Some(shown) = place.physical(frame).intersection(place.physical(cut)) else {
        return;
    };
    let inset = place.pixels(PLATE_INSET);
    let fits = |side: i32| side > inset.saturating_mul(2);
    let inset = if fits(shown.size.w) && fits(shown.size.h) {
        inset
    } else {
        0
    };
    let room = (
        shown.size.w.saturating_sub(inset.saturating_mul(2)),
        shown.size.h.saturating_sub(inset.saturating_mul(2)),
    );
    let key = (name, place.scale.to_bits(), room);
    let made = with_states(surface, |states| {
        let kept = states.data_map.get_or_insert(NamePlate::default);
        let mut kept = kept.0.borrow_mut();
        if let Some((made_for, buffer, size)) = kept.as_ref() {
            if *made_for == key {
                return Some((buffer.clone(), *size));
            }
        }
        let plate = crate::reveal::plate(&key.0, place.scale, room)?;
        let buffer = MemoryRenderBuffer::from_slice(
            &plate.bytes,
            smithay::backend::allocator::Fourcc::Argb8888,
            (plate.width, plate.height),
            1,
            Transform::Normal,
            None,
        );
        let size = Size::from((plate.width, plate.height));
        *kept = Some((key, buffer.clone(), size));
        Some((buffer, size))
    });
    let Some((buffer, size)) = made else {
        return;
    };
    let at = moved(shown.loc, Point::from((inset, inset)));
    let drawn = MemoryRenderBufferRenderElement::from_buffer(
        renderer,
        Point::<f64, Physical>::from((f64::from(at.x), f64::from(at.y))),
        &buffer,
        None,
        None,
        None,
        Kind::Unspecified,
    );
    match drawn {
        Ok(inner) => elements.push(Stacked::Pixels(Pixels {
            inner,
            geometry: Rectangle::new(at, size),
        })),
        Err(error) => tracing::warn!(?error, "a name plate could not be imported"),
    }
}

/// `window`'s plate, at its place in the space moved by `shift`, in the rectangle its border
/// surrounds and cut as the border is.
fn window_plate<R>(
    renderer: &mut R,
    elements: &mut Vec<Stacked<R>>,
    window: &Window,
    located: Rectangle<i32, Logical>,
    shift: Point<i32, Logical>,
    place: &Place,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let Some(toplevel) = window.toplevel() else {
        return;
    };
    let located = Rectangle::new(moved(located.loc, shift), located.size);
    let (full_screen, _) = committed(toplevel);
    let cut = if full_screen {
        place.output
    } else {
        place.area
    };
    name_plate(
        renderer,
        elements,
        toplevel.wl_surface(),
        window_frame(window, located),
        cut,
        place,
    );
}

/// `surface`'s tree with its top left at `at`, cut to `frame` if any.
fn surface_tree<R>(
    renderer: &mut R,
    surface: &WlSurface,
    at: Point<i32, Logical>,
    frame: Option<Rectangle<i32, Logical>>,
    place: &Place,
) -> Vec<Stacked<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let frame = frame.map(|frame| place.physical(frame));
    surface_elements::<_, SurfaceElement<R>>(
        renderer,
        surface,
        less(at, place.origin).to_physical_precise_round(place.scale),
        place.scale,
        1.0,
        Kind::Unspecified,
    )
    .into_iter()
    .filter_map(|element| match frame {
        Some(frame) => CutSurface::new(element, place.scale, frame).map(Stacked::CutSurface),
        None => Some(Stacked::Surface(element)),
    })
    .collect()
}

/// Whether `toplevel` is full screen, and whether it is maximised, as its client last
/// committed.
fn committed(toplevel: &ToplevelSurface) -> (bool, bool) {
    toplevel.with_committed_state(|state| {
        state.map_or((false, false), |state| {
            (
                state.states.contains(xdg_toplevel::State::Fullscreen),
                state.states.contains(xdg_toplevel::State::Maximized),
            )
        })
    })
}

/// Whether `toplevel` may have the focus outline: neither full screen nor maximised.
pub(crate) fn marked(toplevel: &ToplevelSurface) -> bool {
    let (full_screen, maximised) = committed(toplevel);
    !full_screen && !maximised
}

/// Whether `toplevel` floats, as its client last committed: neither full screen, nor maximised,
/// nor a tile.
fn floating(toplevel: &ToplevelSurface) -> bool {
    let tiled = toplevel.with_committed_state(|state| {
        state.is_some_and(|state| {
            let mut tiled = crate::workspace::TILED.iter();
            tiled.any(|side| state.states.contains(*side))
        })
    });
    marked(toplevel) && !tiled
}

/// The drag icon with its top left at `at`, above everything else, as the cursor is: not drawn
/// when its tree is larger than a client's cursor may be, and with the border when its client
/// is confined (decision 40).
fn icon_elements<R>(
    renderer: &mut R,
    pile: &mut Pile<R>,
    icon: &WlSurface,
    at: Point<i32, Logical>,
    place: &Place,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let tree = bbox_from_surface_tree(icon, at);
    let limit = crate::cursor::MAX_CLIENT_CURSOR;
    if tree.size.w > limit || tree.size.h > limit {
        return;
    }
    if confined(icon) && !tree.is_empty() {
        border(renderer, pile, icon, tree, place.output, place);
    }
    pile.elements
        .extend(surface_tree(renderer, icon, at, None, place));
}

/// `window` as it stands in the stack, front to back: its popups, each with a border when its
/// client is confined, the window's own marks, and its surface tree, and under each tree its
/// shadow, when its edge is the compositor's. A confined client's trees are cut to the frames
/// their borders surround, so that they cover no mark past them.
fn window_elements<R>(
    renderer: &mut R,
    pile: &mut Pile<R>,
    window: &Window,
    located: Rectangle<i32, Logical>,
    shift: Point<i32, Logical>,
    marks: &Marks,
    place: &Place,
) where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let Some(toplevel) = window.toplevel() else {
        return;
    };
    // A workspace slide draws the window `shift` from its place, its black with it.
    let located = Rectangle::new(moved(located.loc, shift), located.size);
    let surface = toplevel.wl_surface();
    let offset = window.geometry().loc;
    let drawn_at = less(located.loc, offset);
    let (full_screen, maximised) = committed(toplevel);
    let cut = if full_screen {
        place.output
    } else {
        place.area
    };
    let is_confined = confined(surface);
    for (popup, at) in PopupManager::popups_for_surface(surface) {
        let popup_surface = popup.wl_surface();
        let tree_at = less(moved(located.loc, at), popup.geometry().loc);
        let within = popup_cut(surface, &popup, tree_at);
        // Past the window area too, where a client can place a popup.
        let outside = match within {
            Some(frame) => border(renderer, pile, popup_surface, frame, place.output, place),
            None => popup_edge(&popup, tree_at)
                .and_then(|frame| bare_edge(frame, place.output, &marks.edge, place)),
        };
        let tree = surface_tree(renderer, popup_surface, tree_at, within, place);
        pile.elements.extend(tree);
        if let Some(outside) = outside {
            let (level, shadows) = (Level::Float, &marks.shadows);
            cast(
                renderer,
                pile,
                popup_surface,
                level,
                outside,
                shadows,
                place.scale,
            );
        }
    }
    let frame = if is_confined {
        window_frame(window, located)
    } else {
        located
    };
    let outside = if is_confined {
        border(renderer, pile, surface, frame, cut, place)
    } else {
        let bbox = window.bbox();
        let tree = Rectangle::new(moved(bbox.loc, drawn_at), bbox.size);
        unconfined_edge(located, tree).and_then(|frame| bare_edge(frame, cut, &marks.edge, place))
    };
    let focused = marks.focused.as_ref() == Some(window);
    let marked = !full_screen && !maximised;
    if let Some(outline) = marks.outline.filter(|_| focused && marked) {
        if is_confined {
            // Outside the border, in whole pixels (decision 31).
            ring(
                renderer,
                &mut pile.elements,
                surface,
                RingSlot::Outline,
                grown(
                    place.physical(frame),
                    place
                        .pixels(1)
                        .saturating_mul(BORDER_WIDTH)
                        .saturating_add(place.pixels(outline.width)),
                ),
                place.pixels(outline.width),
                (
                    (WINDOW_RADIUS + BORDER_WIDTH).saturating_add(outline.width),
                    [true; 4],
                ),
                place.scale,
                outline.colour,
            );
        } else {
            // cosmic-comp 1.11.0 draws a focused window's outline over the geometry grown by the
            // width, with corners concentric with the window's, in the hint's colour without its
            // alpha.
            let width = outline.width;
            let radius = marks.edge.radius.map(|corner| corner.saturating_add(width));
            let shape = place.indicator(grown(located, width), width, radius);
            let [red, green, blue, _] = outline.colour;
            indicator(
                renderer,
                &mut pile.elements,
                surface,
                OUTLINE,
                shape,
                [red, green, blue, 1.0],
            );
        }
    }
    if marked {
        // cosmic-comp 1.11.0 draws its divider as 1 px of `bg_divider` just inside the geometry
        // of every window neither maximised nor full-screen.
        let shape = place.indicator(located, 1, marks.edge.radius);
        indicator(
            renderer,
            &mut pile.elements,
            surface,
            DIVIDER,
            shape,
            marks.edge.divider,
        );
    }
    let within = is_confined.then_some(frame);
    let tree = surface_tree(renderer, surface, drawn_at, within, place);
    pile.elements.extend(tree);
    let casts = floating(toplevel) && !crate::handlers::one_pixel(window);
    if let Some(outside) = outside.filter(|_| casts) {
        let (level, shadows) = (Level::Panel, &marks.shadows);
        cast(
            renderer,
            pile,
            surface,
            level,
            outside,
            shadows,
            place.scale,
        );
    }
    if full_screen && full_screen_area(window) == Some(place.output) {
        // A client smaller than its output: nothing of the session shows below it.
        let id = with_states(surface, |states| {
            let backdrop = states.data_map.get_or_insert(|| Backdrop(Id::new()));
            backdrop.0.clone()
        });
        let backdrop = Rectangle::new(moved(place.output.loc, shift), place.output.size);
        pile.elements
            .push(Stacked::Line(SolidColorRenderElement::new(
                id,
                place.physical(backdrop),
                CommitCounter::default(),
                Color32F::new(0.0, 0.0, 0.0, 1.0),
                Kind::Unspecified,
            )));
    }
}

/// Whether every line of OS4's border around `surface` is among `elements`, whole inside the
/// output showing `area`: the border of a frame that may tear (`tearing.rs`). A line left out
/// of the frame, or pushed off the output by the magnifier, is not drawn.
pub fn bordered<E: Element>(
    surface: &WlSurface,
    elements: &[E],
    area: Rectangle<i32, Logical>,
    output: &Output,
) -> bool {
    let scale = output.current_scale().fractional_scale();
    let shown = Rectangle::from_size(area.size).to_physical_precise_round(scale);
    let lines: Vec<Id> = with_states(surface, |states| {
        let Some(rings) = states.data_map.get::<Rings>() else {
            return Vec::new();
        };
        let rings = rings.0.borrow();
        rings
            .border()
            .into_iter()
            .flatten()
            .flat_map(|ring| ring.lines.clone())
            .collect()
    });
    lines.len() == BORDER.len() * 4
        && lines.iter().all(|id| {
            elements.iter().any(|element| {
                element.id() == id && shown.contains_rect(element.geometry(scale.into()))
            })
        })
}

/// Whether `window` has the output showing `area` whole and its client has answered a request
/// for it, this one or an earlier one. A null buffer takes the answer back.
pub fn whole_on(window: &Window, area: Rectangle<i32, Logical>) -> bool {
    full_screen_area(window) == Some(area)
        && window.toplevel().is_some_and(|toplevel| {
            toplevel.with_committed_state(|state| {
                state.is_some_and(|state| state.states.contains(xdg_toplevel::State::Fullscreen))
            })
        })
}

/// The focused window, when `output` is the one it has whole and nothing stands above it there:
/// it stands above the top layer, on no other output it reaches, and a dialog of its own stays
/// above it, with the window below the top layer while it does.
pub fn lifted<'a>(
    focused: Option<&'a Window>,
    space: &Space,
    output: &Output,
) -> Option<&'a Window> {
    let area = space.output_geometry(output)?;
    let top = space.elements().rev().find(|window| {
        space
            .element_bbox(window)
            .is_some_and(|bbox| area.overlaps(bbox))
    });
    focused.filter(|window| whole_on(window, area) && top == Some(*window))
}

/// The layer surfaces and the windows of `output`, front to back, with the windows' marks.
pub fn stack<R>(renderer: &mut R, space: &Space, output: &Output, marks: &Marks) -> Vec<Stacked<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let scale = output.current_scale().fractional_scale();
    let mut pile = Pile::new();
    let map = layer_map_for_output(output);
    let (lower, upper): (Vec<&LayerSurface>, Vec<&LayerSurface>) = map
        .layers()
        .rev()
        .partition(|layer| matches!(layer.layer(), Layer::Background | Layer::Bottom));
    let layers = |renderer: &mut R, layers: Vec<&LayerSurface>, elements: &mut Vec<Stacked<R>>| {
        for layer in layers {
            if let Some(geometry) = map.layer_geometry(layer) {
                // A layer surface's popups stand above it.
                let at = geometry.loc.to_physical_precise_round(scale);
                let surface = layer.wl_surface();
                let tree = |renderer: &mut R, surface: &WlSurface, at: Point<i32, Physical>| {
                    surface_elements::<_, Stacked<R>>(
                        renderer,
                        surface,
                        at,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    )
                };
                for (popup, offset) in PopupManager::popups_for_surface(surface) {
                    let offset =
                        less(offset, popup.geometry().loc).to_physical_precise_round(scale);
                    elements.extend(tree(renderer, popup.wl_surface(), moved(at, offset)));
                }
                elements.extend(tree(renderer, surface, at));
            }
        }
    };
    let (overlay, top): (Vec<&LayerSurface>, Vec<&LayerSurface>) = upper
        .into_iter()
        .partition(|layer| layer.layer() == Layer::Overlay);
    let lifted = lifted(marks.focused.as_ref(), space, output);
    let slide = marks.slides.iter().find(|shown| shown.output == *output);
    let shift = |window: &Window| slide.map_or_else(Point::default, |shown| shown.shift(window));
    let places = space.output_geometry(output).map(|geometry| {
        // As `State::window_area_on`, which would take the map's lock again.
        let area = laid_out(output).map(|size| inset(geometry, size, map.non_exclusive_zone()));
        Place {
            origin: geometry.loc,
            scale,
            output: geometry,
            area: area.unwrap_or(geometry),
        }
    });
    if let Some(place) = places.as_ref().filter(|_| marks.reveal) {
        // First, above every surface a client supplies: a drag icon, a layer surface and any
        // window's popup, so that none can draw a plate over another's (OS4). The pointer's
        // cursor is the theme's while the key is held (`State::shown_cursor`).
        let front = lifted.into_iter();
        let rest = space
            .elements()
            .rev()
            .filter(|window| Some(*window) != lifted);
        for window in front.chain(rest) {
            if let Some(located) = space.element_geometry(window) {
                window_plate(
                    renderer,
                    &mut pile.elements,
                    window,
                    located,
                    shift(window),
                    place,
                );
            }
        }
        for (window, located, by) in slide.iter().flat_map(|shown| shown.leaving.iter().rev()) {
            window_plate(renderer, &mut pile.elements, window, *located, *by, place);
        }
    }
    if let Some(place) = places.as_ref() {
        for (icon, at) in &marks.drag {
            icon_elements(renderer, &mut pile, icon, *at, place);
        }
    }
    layers(renderer, overlay, &mut pile.elements);
    if let Some((window, place)) = lifted.zip(places.as_ref()) {
        if let Some(located) = space.element_geometry(window) {
            let by = shift(window);
            window_elements(renderer, &mut pile, window, located, by, marks, place);
        }
    }
    layers(renderer, top, &mut pile.elements);
    if let Some(place) = &places {
        for window in space
            .elements()
            .rev()
            .filter(|window| Some(*window) != lifted)
        {
            let overlaps = space
                .element_bbox(window)
                .is_some_and(|bbox| place.output.overlaps(bbox));
            if let Some(located) = space.element_geometry(window).filter(|_| overlaps) {
                let by = shift(window);
                window_elements(renderer, &mut pile, window, located, by, marks, place);
            }
        }
        // The workspaces left, out of the space, below the one activated.
        for (window, located, by) in slide.iter().flat_map(|shown| shown.leaving.iter().rev()) {
            window_elements(renderer, &mut pile, window, *located, *by, marks, place);
        }
    }
    layers(renderer, lower, &mut pile.elements);
    pile.finish(scale)
}

/// The windows of a workspace of `output`, front to back, each at its geometry in the space with
/// its marks as `stack` draws them: no layer surface, no drag icon, and no slide (decision 32).
pub fn workspace<R>(
    renderer: &mut R,
    windows: &[(Window, Rectangle<i32, Logical>)],
    space: &Space,
    output: &Output,
    marks: &Marks,
) -> Vec<Stacked<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + Texture + 'static,
{
    let mut pile = Pile::new();
    let Some(geometry) = space.output_geometry(output) else {
        return pile.elements;
    };
    let area = {
        let map = layer_map_for_output(output);
        laid_out(output).map(|size| inset(geometry, size, map.non_exclusive_zone()))
    };
    let place = Place {
        origin: geometry.loc,
        scale: output.current_scale().fractional_scale(),
        output: geometry,
        area: area.unwrap_or(geometry),
    };
    for (window, located) in windows {
        window_elements(
            renderer,
            &mut pile,
            window,
            *located,
            Point::default(),
            marks,
            &place,
        );
    }
    pile.finish(place.scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rectangle(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    /// A fullscreen surface on 1366x768 at scale 1.25 is 1093x614 logical pixels stretched over
    /// the whole output: its opaque region covers every row and column, where the ratio as a
    /// float, 768 / 614, put the bottom edge at 767.999 and lost the last row.
    #[test]
    fn a_whole_surface_stays_opaque_to_its_last_pixel() {
        let view = Size::from((1093, 614));
        let size = Size::from((1366, 768));
        assert_eq!(
            covered(rectangle(0, 0, 1093, 614), view, size),
            Some(Rectangle::new((0, 0).into(), (1366, 768).into()))
        );
        // A region past the surface covers no more than the surface.
        assert_eq!(
            covered(rectangle(-5, -5, 1200, 700), view, size),
            Some(Rectangle::new((0, 0).into(), (1366, 768).into()))
        );
        // Inside, an edge still rounds inward: logical 1 to 3 is physical 1.25 to 3.75.
        let (view, size) = (Size::from((4, 4)), Size::from((5, 5)));
        assert_eq!(
            covered(rectangle(1, 1, 2, 2), view, size),
            Some(Rectangle::new((2, 2).into(), (1, 1).into()))
        );
        assert_eq!(covered(rectangle(1, 1, 1, 1), view, size), None);
    }

    /// A shadow stays outside the frame; a tree past the margin, or past a quarter of a small
    /// geometry, takes it.
    #[test]
    fn the_frame_is_the_geometry_until_the_tree_strays() {
        let geometry = rectangle(100, 100, 400, 400);
        let shadow = rectangle(36, 36, 528, 528);
        assert_eq!(framed(geometry, shadow), geometry);
        let tree = rectangle(35, 100, 465, 400);
        assert_eq!(framed(geometry, tree), tree);
        let sliver = rectangle(100, 100, 1, 1);
        let around = rectangle(36, 36, 129, 129);
        assert_eq!(framed(sliver, around), around);
    }

    /// A rectangle at the far end of the coordinates comes back within them, sums included.
    #[test]
    fn a_far_rectangle_stays_in_range() {
        let origin = Rectangle::<i32, Logical>::from_size((800, 600).into());
        let place = Place {
            origin: (1280, 0).into(),
            scale: 1.5,
            output: origin,
            area: origin,
        };
        let far = place.physical(rectangle(i32::MAX - 400, i32::MIN, i32::MAX, i32::MAX));
        assert!(far.loc.x.checked_add(far.size.w).is_some());
        assert!(far.loc.y.checked_add(far.size.h).is_some());
    }

    /// The goldens' chooser at scale 1.5 (`chooser-dark-1.5-en`): a window of 420 by 297 at
    /// (216, 66), with Calmo's radius of 12, grown by `grow`.
    fn chooser(thickness: i32, grow: i32) -> (Indicator, Point<i32, Physical>) {
        let output = Rectangle::<i32, Logical>::from_size((853, 533).into());
        let place = Place {
            origin: (0, 0).into(),
            scale: 1.5,
            output,
            area: output,
        };
        let window = grown(rectangle(216, 66, 420, 297), grow);
        place.indicator(window, thickness, [12 + grow; 4])
    }

    /// How many pixels of row `y` the ring covers whole from the left, and from the right.
    fn sides(shape: &Indicator, y: i32) -> (i32, i32) {
        let covered = |x| shape.coverage(x, y) >= 1.0;
        let left = (0..shape.pixels.w).take_while(|&x| covered(x)).count() as i32;
        let right = (0..shape.pixels.w)
            .rev()
            .take_while(|&x| covered(x))
            .count() as i32;
        (left, right)
    }

    /// At scale 1.5 cosmic-comp's outline of 3 is 4 px on the left and 5 on the right, and its
    /// divider 1 and 2, as the golden shows them: columns 320 to 323 and 954 to 958, and 324 and
    /// 952 to 953.
    #[test]
    fn the_indicators_match_the_golden_at_scale_one_and_a_half() {
        let (outline, at) = chooser(3, 3);
        assert_eq!((at.x, outline.pixels.w), (320, 639));
        assert_eq!(sides(&outline, outline.pixels.h / 2), (4, 5));
        let (divider, at) = chooser(1, 0);
        assert_eq!((at.x, divider.pixels.w), (324, 630));
        assert_eq!(sides(&divider, divider.pixels.h / 2), (1, 2));
    }

    /// How many pixels of column `x` the ring covers whole from the top, and from the bottom.
    fn rows(shape: &Indicator, x: i32) -> (i32, i32) {
        let covered = |y| shape.coverage(x, y) >= 1.0;
        let top = (0..shape.pixels.h).take_while(|&y| covered(y)).count() as i32;
        let bottom = (0..shape.pixels.h)
            .rev()
            .take_while(|&y| covered(y))
            .count() as i32;
        (top, bottom)
    }

    /// The top and the bottom follow the rule of the left and the right: at scale 1.5 the
    /// outline of 3 is 4 px at the top and 5 at the bottom, and the divider 1 and 2, on the rows
    /// of a window at a whole logical offset.
    #[test]
    fn the_indicators_rows_follow_their_columns() {
        let (outline, at) = chooser(3, 3);
        assert_eq!((at.y, outline.pixels.h), (95, 455));
        assert_eq!(rows(&outline, outline.pixels.w / 2), (4, 5));
        let (divider, at) = chooser(1, 0);
        assert_eq!((at.y, divider.pixels.h), (99, 446));
        assert_eq!(rows(&divider, divider.pixels.w / 2), (1, 2));
    }

    /// A window across outputs of two scales keeps the pieces of both: drawn at one scale and
    /// then at the other, frame after frame, it makes nothing anew.
    #[test]
    fn the_pieces_are_kept_for_each_scale() {
        let kept = Indicators::default();
        let colour = [1.0, 0.0, 0.0, 1.0];
        let shape = |scale: f64| Indicator {
            size: (420, 297).into(),
            pixels: Size::<i32, Logical>::from((420, 297))
                .to_f64()
                .to_physical(scale)
                .to_i32_round(),
            thickness: 1,
            radius: [12; 4],
            scale,
        };
        let ids = |pieces: Pieces| {
            pieces
                .lines
                .into_iter()
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        let one = ids(kept.pieces(DIVIDER, shape(1.0), colour));
        let other = ids(kept.pieces(DIVIDER, shape(1.5), colour));
        assert_ne!(one, other);
        for _ in 0..2 {
            assert_eq!(ids(kept.pieces(DIVIDER, shape(1.0), colour)), one);
            assert_eq!(ids(kept.pieces(DIVIDER, shape(1.5), colour)), other);
        }
        let outline = ids(kept.pieces(OUTLINE, shape(1.0), colour));
        assert_eq!(ids(kept.pieces(OUTLINE, shape(1.0), colour)), outline);
        assert_eq!(ids(kept.pieces(DIVIDER, shape(1.0), colour)), one);
        for scale in [1.25, 1.75, 2.0] {
            kept.pieces(DIVIDER, shape(scale), colour);
        }
        let again = ids(kept.pieces(DIVIDER, shape(1.0), colour));
        assert_ne!(again, one, "past four scales the oldest is dropped");
        assert_eq!(ids(kept.pieces(OUTLINE, shape(1.0), colour)), outline);
    }

    /// At scale 1 the outline is as wide as its width on every side, and its corner is round:
    /// the corner pixel is empty, the arc's middle covered, and the inside empty.
    #[test]
    fn an_indicator_is_a_rounded_ring() {
        let shape = Indicator {
            size: (426, 303).into(),
            pixels: (426, 303).into(),
            thickness: 3,
            radius: [15; 4],
            scale: 1.0,
        };
        assert_eq!(sides(&shape, 150), (3, 3));
        let column = |x| (0..303).filter(|&y| shape.coverage(x, y) >= 1.0).count();
        assert_eq!(column(200), 6, "3 at the top and 3 at the bottom");
        assert_eq!(shape.coverage(0, 0), 0.0, "outside the corner");
        // The arc's middle, 13.5 from the corner's centre along the diagonal.
        let on = (15.0 - 13.5 / std::f64::consts::SQRT_2) as i32;
        assert!(shape.coverage(on, on) > 0.5, "on the arc");
        assert_eq!(shape.coverage(20, 20), 0.0, "inside the ring");
        assert_eq!(shape.coverage(200, 150), 0.0, "inside the window");
    }

    /// The pieces draw every pixel of the ring once: a line's pixels are covered whole, and a
    /// pixel outside every piece is not covered at all. A ring smaller than its corners is all
    /// corners.
    #[test]
    fn the_pieces_cover_the_ring_once() {
        let sizes = [
            ((426, 303), 1.0),
            ((420, 297), 1.5),
            ((10, 300), 1.5),
            ((6, 6), 1.0),
        ];
        for (size, scale) in sizes {
            let pixels = Size::<i32, Logical>::from(size)
                .to_f64()
                .to_physical(scale)
                .to_i32_round();
            let shape = Indicator {
                size: size.into(),
                pixels,
                thickness: 3,
                radius: [15, 15, 0, 15],
                scale,
            };
            let (cells, lines) = shape.pieces();
            let mut seen = vec![0u8; (pixels.w * pixels.h) as usize];
            for piece in cells.iter().chain(&lines) {
                for y in piece.loc.y..piece.loc.y + piece.size.h {
                    for x in piece.loc.x..piece.loc.x + piece.size.w {
                        seen[(y * pixels.w + x) as usize] += 1;
                    }
                }
            }
            for line in &lines {
                for y in line.loc.y..line.loc.y + line.size.h {
                    for x in line.loc.x..line.loc.x + line.size.w {
                        assert!(shape.coverage(x, y) >= 1.0, "{size:?}: line at {x}, {y}");
                    }
                }
            }
            for y in 0..pixels.h {
                for x in 0..pixels.w {
                    let times = seen[(y * pixels.w + x) as usize];
                    assert!(times <= 1, "{size:?}: {x}, {y} drawn twice");
                    if times == 0 {
                        assert_eq!(shape.coverage(x, y), 0.0, "{size:?}: {x}, {y} left out");
                    }
                }
            }
        }
        let tiny = Indicator {
            size: (6, 6).into(),
            pixels: (6, 6).into(),
            thickness: 3,
            radius: [15; 4],
            scale: 1.0,
        };
        assert!(
            tiny.pieces().1.is_empty(),
            "no line between corners that meet"
        );
    }

    /// The bitmap's outer corner is empty, its arc is drawn, and its inner corner is empty.
    #[test]
    fn a_corner_is_a_quarter_ring() {
        let cover = |x, y| coverage(16, 2, x, y);
        assert_eq!(cover(0, 0), 0.0, "outside the arc");
        assert!(cover(15, 0) > 0.9, "on the arc, at the top");
        assert!(cover(0, 15) > 0.9, "on the arc, at the left");
        assert_eq!(cover(15, 15), 0.0, "inside the ring");
    }
}
