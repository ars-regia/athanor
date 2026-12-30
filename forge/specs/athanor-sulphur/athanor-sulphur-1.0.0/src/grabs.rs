//! The window actions a client asks for on a button press or a touch of its own
//! (doc_own_stack.md, OS12 and decision 33): the pointer and touch grabs that move a window, kept
//! where its title bar can be grabbed again, and that resize it from the edge it names, within
//! the sizes it accepts.

use crate::handlers::{moved, shown, size_limits, SizeLimits};
use crate::state::{answered, kept_before, relocate_step, step_of, State};
use smithay::backend::input::InputTime;
use smithay::desktop::Window;
use smithay::input::pointer::{
    AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
    GesturePinchEndEvent, GesturePinchUpdateEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent,
    GestureSwipeUpdateEvent, GrabStartData, MotionEvent, PointerGrab, PointerInnerHandle,
    RelativeMotionEvent,
};
use smithay::input::touch::{self, TouchGrab, TouchInnerHandle};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::{self, ResizeEdge};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, Rectangle, Serial, Size, SERIAL_COUNTER};
use smithay::wayland::compositor::with_states;
use smithay::wayland::shell::xdg::SurfaceCachedState;
use std::cell::Cell;

/// How much of a window, in logical pixels, stays inside the window area across.
const REACHABLE: i32 = 32;

/// The events a window grab does not act on, passed on as they come.
macro_rules! passed_on {
    () => {
        fn relative_motion(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            focus: Option<(WlSurface, Point<f64, Logical>)>,
            event: &RelativeMotionEvent,
        ) {
            handle.relative_motion(data, focus, event);
        }

        fn axis(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            details: AxisFrame,
        ) {
            handle.axis(data, details);
        }

        fn frame(&mut self, data: &mut State, handle: &mut PointerInnerHandle<'_, State>) {
            handle.frame(data);
        }

        fn gesture_swipe_begin(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeBeginEvent,
        ) {
            handle.gesture_swipe_begin(data, event);
        }

        fn gesture_swipe_update(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeUpdateEvent,
        ) {
            handle.gesture_swipe_update(data, event);
        }

        fn gesture_swipe_end(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureSwipeEndEvent,
        ) {
            handle.gesture_swipe_end(data, event);
        }

        fn gesture_pinch_begin(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchBeginEvent,
        ) {
            handle.gesture_pinch_begin(data, event);
        }

        fn gesture_pinch_update(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchUpdateEvent,
        ) {
            handle.gesture_pinch_update(data, event);
        }

        fn gesture_pinch_end(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GesturePinchEndEvent,
        ) {
            handle.gesture_pinch_end(data, event);
        }

        fn gesture_hold_begin(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureHoldBeginEvent,
        ) {
            handle.gesture_hold_begin(data, event);
        }

        fn gesture_hold_end(
            &mut self,
            data: &mut State,
            handle: &mut PointerInnerHandle<'_, State>,
            event: &GestureHoldEndEvent,
        ) {
            handle.gesture_hold_end(data, event);
        }

        fn start_data(&self) -> &GrabStartData<State> {
            &self.start
        }
    };
}

/// Where a touch grab started: the finger it follows.
type TouchStart = touch::GrabStartData<State>;

/// The touch events a window grab does not act on, passed on as they come: the other fingers'
/// shape and orientation, a frame of what was passed on, and a cancel, which ends the grab. A
/// frame with nothing passed on since the last is not sent, which Smithay would warn of.
macro_rules! touch_passed_on {
    () => {
        fn frame(&mut self, data: &mut State, handle: &mut TouchInnerHandle<'_, State>) {
            if std::mem::take(&mut self.unframed) {
                handle.frame(data);
            }
        }

        fn cancel(&mut self, data: &mut State, handle: &mut TouchInnerHandle<'_, State>) {
            handle.cancel(data);
            handle.unset_grab(self, data);
        }

        fn shape(
            &mut self,
            data: &mut State,
            handle: &mut TouchInnerHandle<'_, State>,
            event: &touch::ShapeEvent,
        ) {
            handle.shape(data, event);
            self.unframed = true;
        }

        fn orientation(
            &mut self,
            data: &mut State,
            handle: &mut TouchInnerHandle<'_, State>,
            event: &touch::OrientationEvent,
        ) {
            handle.orientation(data, event);
            self.unframed = true;
        }

        fn start_data(&self) -> &TouchStart {
            &self.start
        }

        fn unset(&mut self, data: &mut State) {
            self.ended(data);
        }
    };
}

/// A window following the pointer from a press its client was sent, until every button is up,
/// or a finger from a touch its client was sent (`S` is then `TouchStart`), until it is lifted.
/// No client has the pointer meanwhile, nor that finger.
pub struct MoveGrab<S = GrabStartData<State>> {
    start: S,
    /// Where the pointer or the finger was at the press, or the pointer at the request, for a
    /// menu's press.
    at: Point<f64, Logical>,
    /// Where the finger is now.
    now: Point<f64, Logical>,
    window: Window,
    /// Where the window's geometry was then.
    from: Point<i32, Logical>,
    /// Whether the seat's touch was given an event since its last frame.
    unframed: bool,
}

impl<S> MoveGrab<S> {
    /// The grab of `window`, which a layout leaves alone until it ends (`Held`). A move ends the
    /// resize it replaces, whose `unset` runs after this.
    pub fn new(
        start: S,
        at: Point<f64, Logical>,
        window: Window,
        from: Point<i32, Logical>,
    ) -> Self {
        hold(&window);
        if let Some(resizing) = window.user_data().get::<Resizing>() {
            resizing.0.set(None);
        }
        Self {
            start,
            at,
            now: at,
            window,
            from,
            unframed: false,
        }
    }

    /// The window under the pointer or the finger, now at `location`.
    fn follow(&mut self, data: &mut State, location: Point<f64, Logical>) {
        self.now = location;
        let Some(area) = data.window_area_at(location) else {
            return;
        };
        crate::handlers::moved(&self.window);
        let delta = (location - self.at).to_i32_round();
        let at = kept_reachable(area, self.from + delta, self.window.geometry().size);
        data.move_window(&self.window, at);
    }

    /// The window dropped with the pointer or the finger at `at`.
    fn drop_at(&self, data: &mut State, at: Point<f64, Logical>) {
        let from = data.workspace_of(&self.window);
        data.settle(&self.window);
        if data.workspace_of(&self.window) == from {
            data.drop_on_tile(&self.window, at);
        }
    }

    fn ended(&self, data: &mut State) {
        if let_go(&self.window) {
            data.grab_ended(&self.window);
        }
    }
}

impl PointerGrab<State> for MoveGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        self.follow(data, event.location);
    }

    fn button(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() {
            self.drop_at(data, handle.current_location());
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    passed_on!();

    fn unset(&mut self, data: &mut State) {
        self.ended(data);
    }
}

impl TouchGrab<State> for MoveGrab<TouchStart> {
    fn down(
        &mut self,
        _data: &mut State,
        _handle: &mut TouchInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        _event: &touch::DownEvent,
    ) {
    }

    /// The finger's client is sent its release, and the window is dropped where it is.
    fn up(
        &mut self,
        data: &mut State,
        handle: &mut TouchInnerHandle<'_, State>,
        event: &touch::UpEvent,
    ) {
        handle.up(data, event);
        self.unframed = true;
        if event.slot == self.start.slot {
            self.drop_at(data, self.now);
            crate::touch::end_touch_grab(self, data, handle);
        }
    }

    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut TouchInnerHandle<'_, State>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &touch::MotionEvent,
    ) {
        if event.slot == self.start.slot {
            self.follow(data, event.location);
        } else {
            handle.motion(data, focus, event);
            self.unframed = true;
        }
    }

    touch_passed_on!();
}

/// A window's `edges` following the pointer from a press its client was sent, until every
/// button is up, or a finger from a touch until it is lifted: each motion sends a configure with
/// the `resizing` state and the size the pointer asks for, and each commit keeps the opposite
/// edges where they were.
pub struct ResizeGrab<S = GrabStartData<State>> {
    start: S,
    /// Where the pointer or the finger was at the press, or the pointer at the request, for a
    /// menu's press.
    at: Point<f64, Logical>,
    window: Window,
    edges: ResizeEdge,
    /// The window's geometry then.
    from: Rectangle<i32, Logical>,
    /// The size the last motion asked for.
    asked: Option<Size<i32, Logical>>,
    /// Whether the seat's touch was given an event since its last frame.
    unframed: bool,
}

impl<S> ResizeGrab<S> {
    pub fn new(
        start: S,
        at: Point<f64, Logical>,
        window: Window,
        edges: ResizeEdge,
        from: Rectangle<i32, Logical>,
    ) -> Self {
        hold(&window);
        let resize = Resize {
            edges,
            from,
            end: None,
        };
        window
            .user_data()
            .get_or_insert(Resizing::default)
            .0
            .set(Some(resize));
        Self {
            start,
            at,
            window,
            edges,
            from,
            asked: None,
            unframed: false,
        }
    }

    /// The size the pointer or the finger, now at `location`, asks for.
    fn resize_to(&mut self, location: Point<f64, Logical>) {
        let Some(toplevel) = self.window.toplevel() else {
            return;
        };
        let (min, max) = with_states(toplevel.wl_surface(), |states| {
            let mut cached = states.cached_state.get::<SurfaceCachedState>();
            let limits = cached.current();
            (limits.min_size, limits.max_size)
        });
        let delta = location - self.at;
        let size = resized(self.edges, self.from.size, delta, min, max);
        self.asked = Some(size);
        toplevel.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Resizing);
            state.size = Some(size);
        });
        toplevel.send_pending_configure();
    }

    /// The release, or the lock: a configure without the `resizing` state, and the window
    /// stays anchored until the commit that answers it. A grab that replaced this one keeps its
    /// own record; a tile is not anchored, since its layout places it, with the splits the
    /// resize moved (D11).
    fn ended(&mut self, data: &mut State) {
        let last = let_go(&self.window);
        if let Some(toplevel) = self.window.toplevel() {
            toplevel.with_pending_state(|state| {
                state.states.unset(xdg_toplevel::State::Resizing);
            });
            let end = toplevel.send_pending_configure();
            if last {
                let resizing = self.window.user_data().get_or_insert(Resizing::default);
                let resize = resizing
                    .0
                    .get()
                    .zip(end)
                    .filter(|_| !data.is_tile(&self.window));
                resizing.0.set(resize.map(|(resize, end)| Resize {
                    end: Some(end),
                    ..resize
                }));
            }
        }
        if last {
            if let Some(size) = self.asked {
                data.resize_tile(&self.window, self.edges, self.from.size, size);
            }
            data.grab_ended(&self.window);
        }
    }
}

impl PointerGrab<State> for ResizeGrab {
    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &MotionEvent,
    ) {
        handle.motion(data, None, event);
        self.resize_to(event.location);
    }

    fn button(
        &mut self,
        data: &mut State,
        handle: &mut PointerInnerHandle<'_, State>,
        event: &ButtonEvent,
    ) {
        handle.button(data, event);
        if handle.current_pressed().is_empty() {
            handle.unset_grab(self, data, event.serial, event.time, true);
        }
    }

    passed_on!();

    fn unset(&mut self, data: &mut State) {
        self.ended(data);
    }
}

impl TouchGrab<State> for ResizeGrab<TouchStart> {
    fn down(
        &mut self,
        _data: &mut State,
        _handle: &mut TouchInnerHandle<'_, State>,
        _focus: Option<(WlSurface, Point<f64, Logical>)>,
        _event: &touch::DownEvent,
    ) {
    }

    /// The finger's client is sent its release, and the resize ends.
    fn up(
        &mut self,
        data: &mut State,
        handle: &mut TouchInnerHandle<'_, State>,
        event: &touch::UpEvent,
    ) {
        handle.up(data, event);
        self.unframed = true;
        if event.slot == self.start.slot {
            crate::touch::end_touch_grab(self, data, handle);
        }
    }

    fn motion(
        &mut self,
        data: &mut State,
        handle: &mut TouchInnerHandle<'_, State>,
        focus: Option<(WlSurface, Point<f64, Logical>)>,
        event: &touch::MotionEvent,
    ) {
        if event.slot == self.start.slot {
            self.resize_to(event.location);
        } else {
            handle.motion(data, focus, event);
            self.unframed = true;
        }
    }

    touch_passed_on!();
}

/// How many window grabs hold a window. A grab replaced by another on the same window ends after
/// the new one began, so the count, not the grab installed, says whether one still does.
#[derive(Default)]
struct Held(Cell<u32>);

fn hold(window: &Window) {
    let held = window.user_data().get_or_insert(Held::default);
    held.0.set(held.0.get().saturating_add(1));
}

/// Ends a grab of `window`: whether no other holds it.
fn let_go(window: &Window) -> bool {
    let Some(held) = window.user_data().get::<Held>() else {
        return true;
    };
    let count = held.0.get().saturating_sub(1);
    held.0.set(count);
    count == 0
}

/// Whether a `MoveGrab` or a `ResizeGrab` holds `window`: a layout leaves it where the pointer
/// takes it.
pub fn is_held(window: &Window) -> bool {
    window
        .user_data()
        .get::<Held>()
        .is_some_and(|held| held.0.get() > 0)
}

/// A window's resize, kept in its user data from the press until the commit that answers its
/// last configure, as anvil keeps it.
#[derive(Default)]
struct Resizing(Cell<Option<Resize>>);

#[derive(Clone, Copy)]
struct Resize {
    edges: ResizeEdge,
    from: Rectangle<i32, Logical>,
    /// The serial of the configure that ended it.
    end: Option<Serial>,
}

impl State {
    /// Ends a move or resize of `window`, whose size and place maximising takes over: the
    /// grab, and the anchoring of a resize that ended without its last configure answered.
    pub fn end_window_grab(&mut self, window: &Window) {
        if let Some(touch) = self.seat.get_touch() {
            let grabbed = touch.with_grab(|_, grab| {
                grab.downcast_ref::<MoveGrab<TouchStart>>()
                    .map(|grab| &grab.window)
                    .or_else(|| {
                        grab.downcast_ref::<ResizeGrab<TouchStart>>()
                            .map(|grab| &grab.window)
                    })
                    == Some(window)
            });
            if grabbed == Some(true) {
                self.end_window_touch_grab(&touch);
            }
        }
        if let Some(pointer) = self.seat.get_pointer() {
            let grabbed = pointer.with_grab(|_, grab| {
                grab.downcast_ref::<MoveGrab>()
                    .map(|grab| &grab.window)
                    .or_else(|| grab.downcast_ref::<ResizeGrab>().map(|grab| &grab.window))
                    == Some(window)
            });
            if grabbed == Some(true) {
                pointer.unset_grab(self, SERIAL_COUNTER.next_serial(), InputTime::now());
            }
        }
        if let Some(resizing) = window.user_data().get::<Resizing>() {
            resizing.0.set(None);
        }
    }

    /// D11 for `window`, a tile dropped with the pointer at `at`: it swaps places with the tile
    /// under the pointer. A drop on no other tile changes nothing, and the layout puts it back.
    fn drop_on_tile(&mut self, window: &Window, at: Point<f64, Logical>) {
        let Some((tree, area)) = self.tree_of(window) else {
            return;
        };
        let under = tree
            .layout(area)
            .into_iter()
            .find(|(kept, tile)| *kept != window && tile.to_f64().contains(at))
            .map(|(kept, _)| kept.clone());
        if let Some(under) = under {
            tree.swap(window, &under);
        }
    }

    /// D11 for `window`, a tile whose `edges` a resize took from a size of `from` to `size`: the
    /// splits by the sides that moved move with them, before the grab's end lays the workspace
    /// out. The change applies to the tile, which the client's geometry need not fill.
    fn resize_tile(
        &mut self,
        window: &Window,
        edges: ResizeEdge,
        from: Size<i32, Logical>,
        size: Size<i32, Logical>,
    ) {
        let Some((tree, area)) = self.tree_of(window) else {
            return;
        };
        let Some(tile) = tree
            .layout(area)
            .into_iter()
            .find(|(kept, _)| *kept == window)
            .map(|(_, tile)| tile)
        else {
            return;
        };
        let grown = |tile: i32, from: i32, size: i32| tile.saturating_add(size - from).max(1);
        let size = Size::from((
            grown(tile.size.w, from.w, size.w),
            grown(tile.size.h, from.h, size.h),
        ));
        let to = Rectangle::new(anchored(edges, tile, size), size);
        tree.resize(window, to, area);
    }

    /// The tree that holds `window`, a tile, with the area of its workspace.
    fn tree_of(
        &mut self,
        window: &Window,
    ) -> Option<(&mut crate::tiling::Tree<Window>, Rectangle<i32, Logical>)> {
        let id = self.workspace_of(window)?;
        let area = self
            .output_of_workspace(id)
            .and_then(|output| self.window_area_on(&output))?;
        self.tilings
            .iter_mut()
            .find(|(kept, tree)| *kept == id && tree.holds(window))
            .map(|(_, tree)| (tree, area))
    }

    /// Keeps the edges opposite a resize's where they were, at each commit while the resize
    /// lasts and at the commit that answers its last configure, whatever size the client drew.
    pub fn anchor_resized(&mut self, window: &Window) {
        let Some(resizing) = window.user_data().get::<Resizing>() else {
            return;
        };
        let Some(resize) = resizing.0.get() else {
            return;
        };
        let at = anchored(resize.edges, resize.from, window.geometry().size);
        if let (Some(end), Some(toplevel)) = (resize.end, window.toplevel()) {
            if answered(toplevel, end) {
                resizing.0.set(None);
            }
        }
        self.move_window(window, at);
    }

    /// Super+R and Super+Shift+R on the focused window when it floats (OS13): each of its sides
    /// moves `by` pixels, outward when positive, at the commit that answers. A maximised or
    /// full-screen window keeps its size, and one a grab holds or a drag carries follows the
    /// pointer or the finger.
    pub(crate) fn grow_floating(&mut self, by: i32) {
        let Some(window) = self.focused_window().filter(|window| {
            shown(window)
                && !self.is_tile(window)
                && kept_before(window).is_none()
                && !is_held(window)
                && !self.carried_windows().contains(window)
        }) else {
            return;
        };
        let (Some(toplevel), Some(area)) = (window.toplevel(), self.home_area(&window)) else {
            return;
        };
        // The step starts where the last one asked for leads, and the window lands by what its
        // client takes of them all, from the geometry it was seen at.
        let (from, seen) = match ending(&window) {
            Some(end) => (end, self.space.element_geometry(&window).unwrap_or(end)),
            None => {
                let from = self.settled_geometry(&window);
                let waiting = step_of(&window);
                (from, waiting.map_or(from, |step| step.start(from.loc)))
            }
        };
        let mut to = stepped(from, by, size_limits(toplevel), area);
        to.loc = self.kept_as_reachable(&window, from, to.loc, to.size);
        // Empty while the window waits for its first place.
        if from.is_empty() || to == from {
            return;
        }
        if let Some(resizing) = window.user_data().get::<Resizing>() {
            resizing.0.set(None);
        }
        moved(&window);
        toplevel.with_pending_state(|state| state.size = Some(to.size));
        // Sent even when this size was the last one asked: the client may have left it since.
        let serial = toplevel.send_configure();
        relocate_step(&window, Step { from: seen, to }, serial);
    }

    /// Where `window` goes when its client answers `step` with a draw of `size`, `at` being where
    /// the whole step takes it: between the two places in the share its client took of the step,
    /// so that an axis that kept its size keeps its place.
    pub(crate) fn landing(
        &self,
        window: &Window,
        step: Step,
        at: Point<i32, Logical>,
        size: Size<i32, Logical>,
    ) -> Point<i32, Logical> {
        let from = step.start(at);
        let asked = step.to.size;
        let along = |at: i32, from: (i32, i32), asked: i32, size: i32| {
            let back = from.0.saturating_sub(at);
            let drawn = size.max(from.1.min(asked)).min(from.1.max(asked));
            let share = asked
                .saturating_sub(drawn)
                .saturating_mul(back)
                .checked_div(asked.saturating_sub(from.1));
            // None when the steps lead back to the size it has.
            at.saturating_add(share.unwrap_or(back))
        };
        let x = along(at.x, (from.loc.x, from.size.w), asked.w, size.w);
        let y = along(at.y, (from.loc.y, from.size.h), asked.h, size.h);
        self.kept_as_reachable(window, from, (x, y).into(), size)
    }

    /// `at`, where `window`, seen at `from`, would go at `size`: along an axis it gets smaller on,
    /// no side moves inwards past where `kept_reachable` keeps the window, or past where the side
    /// is already, and the other side moves instead. It is kept on the area of its home output, or
    /// of the output nearest to its middle when its home output does not show it.
    fn kept_as_reachable(
        &self,
        window: &Window,
        from: Rectangle<i32, Logical>,
        at: Point<i32, Logical>,
        size: Size<i32, Logical>,
    ) -> Point<i32, Logical> {
        let centre = Point::<i32, Logical>::from((
            from.loc.x.saturating_add(from.size.w / 2),
            from.loc.y.saturating_add(from.size.h / 2),
        ));
        let area = if self.shown_at_home(window, from) {
            self.home_area(window)
        } else {
            self.window_area_at(centre.to_f64())
        };
        let Some(area) = area else {
            return at;
        };
        let kept = kept_reachable(area, at, size);
        let along = |at: i32, kept: i32, (from, length): (i32, i32), size: i32| {
            if size >= length {
                at
            } else if kept > at {
                let end = from.saturating_add(length).saturating_sub(size);
                kept.min(end).max(at)
            } else {
                kept.max(from).min(at)
            }
        };
        let x = along(at.x, kept.x, (from.loc.x, from.size.w), size.w);
        let y = along(at.y, kept.y, (from.loc.y, from.size.h), size.h);
        (x, y).into()
    }
}

/// Where a resize of `window` that ended, its last configure not answered yet, leaves it.
fn ending(window: &Window) -> Option<Rectangle<i32, Logical>> {
    let resize = window.user_data().get::<Resizing>()?.0.get()?;
    let size = window
        .toplevel()?
        .with_pending_state(|state| state.size)
        .unwrap_or(resize.from.size);
    let at = anchored(resize.edges, resize.from, size);
    Some(Rectangle::new(at, size))
}

/// The steps of the resize keys a client has not answered: the geometry the window is seen at
/// and the one the last of them asks for.
#[derive(Clone, Copy)]
pub(crate) struct Step {
    pub(crate) from: Rectangle<i32, Logical>,
    pub(crate) to: Rectangle<i32, Logical>,
}

impl Step {
    /// `from`, moved as far as `at` is from `to`: a window on its way follows its output.
    pub(crate) fn start(&self, at: Point<i32, Logical>) -> Rectangle<i32, Logical> {
        let along = |from: i32, to: i32, at: i32| from.saturating_add(at.saturating_sub(to));
        let x = along(self.from.loc.x, self.to.loc.x, at.x);
        let y = along(self.from.loc.y, self.to.loc.y, at.y);
        Rectangle::new((x, y).into(), self.from.size)
    }
}

/// `from` with each side moved `by` pixels, outward when positive, within the client's `min` and
/// `max` (`resized`): the sides of an axis share evenly what a limit leaves them, the odd pixel
/// going to the right or the bottom one, and then each stops by itself at the edge of `area`,
/// or stays where it is past it. An axis whose size the client fixes stays.
fn stepped(
    from: Rectangle<i32, Logical>,
    by: i32,
    (min, max): SizeLimits,
    area: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let two = by.saturating_mul(2);
    let delta = Point::from((f64::from(two), f64::from(two)));
    let fitted = resized(ResizeEdge::BottomRight, from.size, delta, min, max);
    let along = |(at, size): (i32, i32), fitted: i32, (min, max): (i32, i32), area: (i32, i32)| {
        // A window outside its own limits moves no further than the step, nor the other way.
        let grown = if max > 0 && min >= max {
            0
        } else {
            fitted.saturating_sub(size).clamp(two.min(0), two.max(0))
        };
        let end = |(at, size): (i32, i32)| at.saturating_add(size);
        let before = (grown / 2).min(at.saturating_sub(area.0).max(0));
        let after = grown
            .saturating_sub(grown / 2)
            .min(end(area).saturating_sub(end((at, size))).max(0));
        (
            at.saturating_sub(before),
            size.saturating_add(before).saturating_add(after),
        )
    };
    let (x, w) = along(
        (from.loc.x, from.size.w),
        fitted.w,
        (min.w, max.w),
        (area.loc.x, area.size.w),
    );
    let (y, h) = along(
        (from.loc.y, from.size.h),
        fitted.h,
        (min.h, max.h),
        (area.loc.y, area.size.h),
    );
    Rectangle::new((x, y).into(), (w, h).into())
}

fn left(edges: ResizeEdge) -> bool {
    matches!(
        edges,
        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
    )
}

fn top(edges: ResizeEdge) -> bool {
    matches!(
        edges,
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
    )
}

fn right(edges: ResizeEdge) -> bool {
    matches!(
        edges,
        ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight
    )
}

fn bottom(edges: ResizeEdge) -> bool {
    matches!(
        edges,
        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight
    )
}

/// The size a window of size `from` asks for when its `edges` moved by `delta`, within the
/// client's `min` and `max`, where 0 on an axis is no limit, and at least 1x1.
pub fn resized(
    edges: ResizeEdge,
    from: Size<i32, Logical>,
    delta: Point<f64, Logical>,
    min: Size<i32, Logical>,
    max: Size<i32, Logical>,
) -> Size<i32, Logical> {
    let delta = delta.to_i32_round::<i32>();
    let along = |length: i32, before: bool, after: bool, moved: i32| match (before, after) {
        (true, _) => length.saturating_sub(moved),
        (_, true) => length.saturating_add(moved),
        _ => length,
    };
    let fit = |length: i32, min: i32, max: i32| {
        let length = if max > 0 { length.min(max) } else { length };
        length.max(min).max(1)
    };
    let w = along(from.w, left(edges), right(edges), delta.x);
    let h = along(from.h, top(edges), bottom(edges), delta.y);
    (fit(w, min.w, max.w), fit(h, min.h, max.h)).into()
}

/// Where a window of `size` goes so that the edges opposite `edges` stay where they were in
/// `start`.
pub fn anchored(
    edges: ResizeEdge,
    start: Rectangle<i32, Logical>,
    size: Size<i32, Logical>,
) -> Point<i32, Logical> {
    let x = if left(edges) {
        start
            .loc
            .x
            .saturating_add(start.size.w)
            .saturating_sub(size.w)
    } else {
        start.loc.x
    };
    let y = if top(edges) {
        start
            .loc
            .y
            .saturating_add(start.size.h)
            .saturating_sub(size.h)
    } else {
        start.loc.y
    };
    (x, y).into()
}

/// `at`, where a window of `size` would go, kept so that its top edge is inside `area` and at
/// least `REACHABLE` pixels of it across: its title bar can always be grabbed again.
pub fn kept_reachable(
    area: Rectangle<i32, Logical>,
    at: Point<i32, Logical>,
    size: Size<i32, Logical>,
) -> Point<i32, Logical> {
    let right = area.loc.x.saturating_add(area.size.w);
    let x =
        at.x.max(area.loc.x.saturating_add(REACHABLE).saturating_sub(size.w))
            .min(right.saturating_sub(REACHABLE));
    let bottom = area.loc.y.saturating_add(area.size.h);
    let y = at.y.min(bottom.saturating_sub(1)).max(area.loc.y);
    (x, y).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_top_edge_stays_in_the_area() {
        let area = Rectangle::new((0, 32).into(), (1280, 688).into());
        let size = Size::from((400, 300));
        assert_eq!(
            kept_reachable(area, (100, 0).into(), size),
            (100, 32).into()
        );
        assert_eq!(
            kept_reachable(area, (100, 900).into(), size),
            (100, 719).into()
        );
        assert_eq!(
            kept_reachable(area, (-1000, 100).into(), size),
            (-368, 100).into()
        );
        assert_eq!(
            kept_reachable(area, (1500, 100).into(), size),
            (1248, 100).into()
        );
    }

    /// A client's surface tree can be as large as `i32::MAX`: nothing overflows.
    #[test]
    fn the_largest_window_does_not_overflow() {
        let huge = Size::from((i32::MAX, i32::MAX));
        let none = Size::from((0, 0));
        let grown = resized(ResizeEdge::BottomRight, huge, (1.0, 1.0).into(), none, none);
        assert_eq!(grown, huge);
        let from_corner = resized(
            ResizeEdge::TopLeft,
            (1, 1).into(),
            (-1e12, -1e12).into(),
            none,
            none,
        );
        assert_eq!(from_corner, (i32::MAX, i32::MAX).into());
        let start = Rectangle::new((0, 32).into(), huge);
        assert_eq!(
            anchored(ResizeEdge::TopLeft, start, (1, 1).into()),
            (i32::MAX - 1, i32::MAX - 1).into()
        );
        let area = Rectangle::new((-1280, 0).into(), (1280, 720).into());
        assert_eq!(
            kept_reachable(area, (i32::MIN, 0).into(), huge),
            (i32::MIN, 0).into()
        );
    }

    #[test]
    fn resizing_respects_the_clients_limits() {
        let from = Size::from((400, 300));
        let (min, none) = (Size::from((200, 150)), Size::from((0, 0)));
        let size = |edges, delta: (f64, f64), max| resized(edges, from, delta.into(), min, max);
        assert_eq!(
            size(ResizeEdge::BottomRight, (50.0, 20.0), none),
            (450, 320).into()
        );
        assert_eq!(
            size(ResizeEdge::BottomRight, (-500.0, -500.0), none),
            (200, 150).into()
        );
        assert_eq!(size(ResizeEdge::Left, (50.0, 0.0), none), (350, 300).into());
        let max = Size::from((800, 0));
        assert_eq!(
            size(ResizeEdge::BottomRight, (900.0, 0.0), max),
            (800, 300).into()
        );
    }

    #[test]
    fn a_resize_from_the_top_left_keeps_the_bottom_right() {
        let start = Rectangle::new((100, 100).into(), (400, 300).into());
        // The client answered with 380x290, not the 350x250 asked for.
        let size = Size::from((380, 290));
        assert_eq!(
            anchored(ResizeEdge::TopLeft, start, size),
            (120, 110).into()
        );
        assert_eq!(
            anchored(ResizeEdge::BottomRight, start, size),
            (100, 100).into()
        );
    }
}
