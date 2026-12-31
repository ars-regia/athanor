//! wlr-layer-shell (doc_own_stack.md, C1 task 3): the shell's surfaces on the four layers of an
//! output. Each output's layer map places them and keeps their exclusive zones; windows are
//! placed in what the zones leave (`State::window_area`). The keyboard follows each surface's
//! `keyboard_interactivity`, as register row 1 of CO3 asks: an exclusive surface on the top or
//! overlay layer holds the keyboard while it is mapped, an on-demand one takes it when clicked,
//! and one with none never has it. Super+Escape takes the keyboard from an exclusive
//! surface (`escape_exclusive`), and the layers of an output that goes are closed
//! (`close_layers`).

use crate::handlers::{popup_root, uncount_shell};
use crate::identity::{Identity, Privilege};
use crate::state::{granted, identity_of, State};
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::desktop::{layer_map_for_output, LayerSurface, WindowSurfaceType};
use smithay::output::Output;
use smithay::reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface};
use smithay::reexports::wayland_server::Resource;
use smithay::wayland::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, WlrLayerShellHandler,
    WlrLayerShellState,
};
use smithay::wayland::shell::xdg::PopupSurface;
use std::any::Any;
use std::cell::Cell;

/// Whether `request` of `resource` is refused before Smithay's handler sees it, its client
/// ended with the protocol error. `set_size` takes two `uint`s, which Smithay stores as
/// `(width as i32, height as i32)`: one above `i32::MAX` would turn negative, a `Size` that
/// fails Smithay's assertion in a debug build and is laid out inverted in a release one. Such
/// a size is `invalid_size` (issue #1199). The other requests of a layer surface take an `int`
/// or an enum Smithay checks, and its layer map adds the margins with saturation.
pub fn refused<I: Resource>(resource: &I, request: &dyn Any) -> bool {
    use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::{
        Error, Request,
    };
    let Some(Request::SetSize { width, height }) = request.downcast_ref() else {
        return false;
    };
    if i32::try_from(*width).is_ok() && i32::try_from(*height).is_ok() {
        return false;
    }
    resource.post_error(
        Error::InvalidSize,
        format!("a size of {width}x{height} is above {}", i32::MAX),
    );
    true
}

/// Whether `request` of `shell` would give a surface a second layer surface while its first is
/// still there, which Smithay takes: its client is ended with the shell's `role`.
pub fn second_refused<I: Resource>(state: &State, shell: &I, request: &dyn Any) -> bool {
    use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_shell_v1::{
        Error, Request,
    };
    let Some(Request::GetLayerSurface { surface, .. }) = request.downcast_ref() else {
        return false;
    };
    let mut known = state.layer_shell_state.layer_surfaces();
    if !known.any(|layer| layer.wl_surface() == surface) {
        return false;
    }
    shell.post_error(Error::Role, "the surface's layer surface is still there");
    true
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    /// Maps the surface on the output the client names, or on the active one when it names none
    /// (`State::active_output`); one it names that is no longer shown closes it.
    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        if !self.count_shell(surface.wl_surface()) {
            return;
        }
        let output = match &output {
            Some(named) => self.shown_output(named),
            None => self.active_output(),
        };
        let Some(output) = output else {
            // Nothing to show it on: the protocol's answer is `closed`.
            surface.send_close();
            return;
        };
        let mut map = layer_map_for_output(&output);
        if let Err(error) = map.map_layer(&LayerSurface::new(surface, namespace)) {
            tracing::warn!(%error, "a layer surface could not be mapped");
        }
    }

    /// An xdg_popup given a layer surface as its parent: kept inside the output from now, when
    /// its parent is known.
    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        self.unconstrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let wl_surface = surface.wl_surface();
        uncount_shell(wl_surface);
        for output in self.space.outputs() {
            let mut map = layer_map_for_output(output);
            if let Some(layer) = map
                .layer_for_surface(wl_surface, WindowSurfaceType::TOPLEVEL)
                .cloned()
            {
                map.unmap_layer(&layer);
            }
        }
        self.escaped_prompts.retain(|prompt| prompt != wl_surface);
        self.fit_maximised();
        self.fit_tiles();
        self.refocus(wl_surface);
    }
}

impl State {
    /// A commit of a layer surface: its output's layers are arranged again, a configure goes
    /// out when its size changed or it has had none, unless the commit unmapped it, and the
    /// keyboard follows its interactivity.
    pub fn layer_commit(&mut self, surface: &WlSurface) {
        if self.refuse_top_layers(surface) {
            return;
        }
        let Some(layer) = self.space.outputs().find_map(|output| {
            let mut map = layer_map_for_output(output);
            let layer = map
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()?;
            map.arrange();
            Some(layer)
        }) else {
            return;
        };
        // A commit with no buffer, of a surface that showed one, unmaps it: wlr-layer-shell
        // returns it to its state before its first commit, and the client maps it again with
        // another commit without a buffer, answered by a configure. One sent now, of the state
        // it was reset to, would be the first the client reads after that commit, and the
        // surface would be mapped again at that stale size.
        let shown = layer.user_data().get_or_insert(Shown::default);
        let unmapped = shown.0.replace(mapped(surface)) && !mapped(surface);
        if !unmapped {
            layer.layer_surface().send_pending_configure();
        }
        self.fit_maximised();
        // At each of a bar's frames: a tile whose size did not change is sent nothing.
        self.fit_tiles();

        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let focus = keyboard.current_focus();
        let focused = focus.as_ref() == Some(surface);
        if holds_exclusively(&layer) {
            // The surface holds the keyboard itself or through its own popup, whose grab
            // `grab` let it take: a commit leaves that grab alone.
            let held = focused
                || focus
                    .and_then(|focus| self.popups.find_popup(&focus))
                    .and_then(|popup| popup_root(&popup))
                    .is_some_and(|root| &root == surface);
            // Only the surface `exclusive_layer` picks: a top-layer client committing each frame
            // does not take the keyboard from an overlay one.
            if !held && self.exclusive_layer().as_ref() == Some(surface) {
                self.focus_exclusive(surface.clone());
            }
        } else if focused && !(layer.can_receive_keyboard_focus() && mapped(surface)) {
            self.refocus(surface);
        }
    }

    /// A surface on the top or overlay layer, whether asked for at its creation or by
    /// `set_layer` since, of a client not granted them (OS4): unmapped and closed. A layer takes
    /// effect at a commit, so a refused surface is never drawn there.
    fn refuse_top_layers(&mut self, surface: &WlSurface) -> bool {
        if surface
            .client()
            .is_some_and(|client| granted(&client, Privilege::TopLayers))
        {
            return false;
        }
        let refused = self.space.outputs().find_map(|output| {
            let mut map = layer_map_for_output(output);
            let layer = map
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .cloned()?;
            if !matches!(layer.layer(), Layer::Top | Layer::Overlay) {
                return None;
            }
            map.unmap_layer(&layer);
            Some(layer)
        });
        let Some(layer) = refused else {
            return false;
        };
        tracing::info!(
            namespace = layer.namespace(),
            "a surface on the top layers of a client not granted them was closed"
        );
        layer.layer_surface().send_close();
        self.refocus(surface);
        true
    }

    /// Gives the keyboard to `surface`, the exclusive layer. A popup grab that holds the
    /// keyboard ends first, and its popups close: while it holds it, Smithay lets no other
    /// surface have the focus, and at its end hands the focus to the popup's root.
    pub fn focus_exclusive(&mut self, surface: WlSurface) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        self.end_keyboard_grab(&keyboard);
        self.set_keyboard_focus(Some(surface));
    }

    /// The surface that holds the keyboard exclusively: the top one of the mapped exclusive
    /// surfaces of the overlay layer, else of the top layer, the escape key has not taken the
    /// keyboard from (`escaped`).
    // ponytail: the outputs in order, not the one the user is on; per output with several.
    pub fn exclusive_layer(&self) -> Option<WlSurface> {
        [Layer::Overlay, Layer::Top].into_iter().find_map(|layer| {
            self.space.outputs().find_map(|output| {
                layer_map_for_output(output)
                    .layers_on(layer)
                    .rev()
                    .find(|surface| {
                        holds_exclusively(surface) && !self.escaped(surface.wl_surface())
                    })
                    .map(|surface| surface.wl_surface().clone())
            })
        })
    }

    /// Super+Escape: the keyboard back from the surface that holds it exclusively, and from its
    /// popup's grab, to the next exclusive surface or the top window, at the press, whether or
    /// not a lock client takes the lock that follows. A client granted the top layers can map a
    /// transparent exclusive surface that never ends; the user still gets the keyboard back.
    /// The escape holds for the identity the grant went to (executable and unit), not for the
    /// connection or the surface: no exclusive surface of it, on any connection, remapped or
    /// new, takes the keyboard until the user clicks on one of its layer surfaces that takes
    /// the keyboard (`click_focus`). A client that exits and starts again stays escaped.
    ///
    /// Of an identity marked `trusted-prompt` only the surfaces open at the press are escaped:
    /// they take the keyboard again at that click alone, whether or not a lock follows, while a
    /// password request it opens later, as the one shown again after the unlock (LP11), has the
    /// keyboard at once.
    pub fn escape_exclusive(&mut self) {
        let Some(surface) = self.exclusive_layer() else {
            return;
        };
        tracing::info!("Super+Escape took the keyboard back from an exclusive surface");
        if let Some(identity) = identity_behind(&surface) {
            let prompts = surface
                .client()
                .is_some_and(|client| granted(&client, Privilege::TrustedPrompt));
            if prompts {
                for output in self.space.outputs() {
                    let map = layer_map_for_output(output);
                    let surfaces = map.layers().map(|layer| layer.wl_surface().clone());
                    self.escaped_prompts.extend(
                        surfaces.filter(|open| identity_behind(open).as_ref() == Some(&identity)),
                    );
                }
            } else if !self.escaped.contains(&identity) {
                self.escaped.push(identity);
            }
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            self.end_keyboard_grab(&keyboard);
        }
        self.focus_top();
    }

    /// Ctrl+Alt+Tab: the keyboard goes to the next of the mapped on-demand surfaces of the top
    /// layer of the output that has it: the layer surface's output, or the focused window's,
    /// else the output under the pointer, else the first. A popup counts as its root surface,
    /// so the cycle continues after a layer surface's popup, which closes. Those anchored to
    /// the top come first, then the others, each group in the order its surfaces were created;
    /// after the last it goes back to the window
    /// (`focus_top`). The keyboard is not taken from an exclusive surface (D10), and the
    /// surfaces that wait for a click since Super+Escape (`escaped`) are skipped. Not while
    /// locked: `fire` refuses it.
    pub fn focus_cycle(&mut self) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if self.exclusive_layer().is_some() {
            return;
        }
        let held = keyboard.current_focus();
        let popup_root = held
            .as_ref()
            .and_then(|focus| self.popups.find_popup(focus))
            .and_then(|popup| popup_root(&popup));
        let focus = popup_root.clone().or(held);
        let on_layer = focus.as_ref().and_then(|focus| {
            self.space.outputs().find(|output| {
                layer_map_for_output(output)
                    .layer_for_surface(focus, WindowSurfaceType::TOPLEVEL)
                    .is_some()
            })
        });
        let output = on_layer.cloned().or_else(|| self.active_output());
        let Some(output) = output else {
            return;
        };
        let mut ring: Vec<(bool, WlSurface)> = layer_map_for_output(&output)
            .layers_on(Layer::Top)
            .filter(|layer| {
                layer.cached_state().keyboard_interactivity == KeyboardInteractivity::OnDemand
                    && mapped(layer.wl_surface())
                    && !self.escaped(layer.wl_surface())
            })
            .map(|layer| {
                (
                    !layer.cached_state().anchor.contains(Anchor::TOP),
                    layer.wl_surface().clone(),
                )
            })
            .collect();
        ring.sort_by_key(|(below, _)| *below);
        let next = match ring
            .iter()
            .position(|(_, surface)| Some(surface) == focus.as_ref())
        {
            Some(at) => ring.get(at + 1),
            None => ring.first(),
        };
        // Nothing to cycle to from a window: leave its input method's grab alone.
        if next.is_none() && on_layer.is_none() {
            return;
        }
        self.keep_tokens_of(None);
        // The popup the keyboard leaves closes, with its grabs.
        if let Some(root) = &popup_root {
            self.dismiss_popups_of(root);
        }
        if keyboard.is_grabbed() {
            keyboard.unset_grab(self);
        }
        match next {
            Some((_, surface)) => self.set_keyboard_focus(Some(surface.clone())),
            None => self.focus_top(),
        }
    }

    /// An output that goes: its layer surfaces are closed, as the protocol asks, and the
    /// keyboard leaves them.
    // ponytail: closed, not moved to another output; a shell maps them again where it wants.
    pub fn close_layers(&mut self, output: &Output) {
        let layers: Vec<LayerSurface> = layer_map_for_output(output).layers().cloned().collect();
        for layer in &layers {
            layer_map_for_output(output).unmap_layer(layer);
            layer.layer_surface().send_close();
        }
        for layer in &layers {
            self.refocus(layer.wl_surface());
        }
    }

    /// Whether Super+Escape took the keyboard from the client of `surface` or, for a client
    /// marked `trusted-prompt`, from `surface` itself.
    pub fn escaped(&self, surface: &WlSurface) -> bool {
        self.escaped_prompts.contains(surface)
            || identity_behind(surface).is_some_and(|identity| self.escaped.contains(&identity))
    }

    /// Whether `surface` can hold the keyboard: a window can, and a layer surface unless its
    /// interactivity is `none` or it waits for a click since Super+Escape (`escaped`).
    pub fn takes_keyboard(&self, surface: &WlSurface) -> bool {
        self.space
            .outputs()
            .find_map(|output| {
                layer_map_for_output(output)
                    .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                    .map(|layer| layer.can_receive_keyboard_focus() && !self.escaped(surface))
            })
            .unwrap_or(true)
    }

    /// A click on `layer`: it takes the keyboard if it asks for it on demand and no surface
    /// holds the keyboard exclusively. A click on a surface of the client whose surface holds
    /// it gives that surface the keyboard, which the escape key may have taken.
    pub fn focus_layer(&mut self, layer: &LayerSurface) {
        if !layer.can_receive_keyboard_focus() {
            return;
        }
        let client = |surface: &WlSurface| surface.client().map(|client| client.id());
        match self.exclusive_layer() {
            Some(exclusive) if client(&exclusive) == client(layer.wl_surface()) => {
                self.focus_exclusive(exclusive)
            }
            Some(_) => {}
            None => self.set_keyboard_focus(Some(layer.wl_surface().clone())),
        }
    }
}

/// The identity the client of `surface` connected with, when it could be read.
pub fn identity_behind(surface: &WlSurface) -> Option<Identity> {
    surface.client().and_then(|client| identity_of(&client))
}

/// Whether `layer` holds the keyboard while it is mapped: exclusive interactivity, on the top
/// or overlay layer. On the bottom and background layers it takes the keyboard on demand.
fn holds_exclusively(layer: &LayerSurface) -> bool {
    layer.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
        && matches!(layer.layer(), Layer::Top | Layer::Overlay)
        && mapped(layer.wl_surface())
}

/// Whether a layer surface showed a buffer at its last commit, kept in its user data.
#[derive(Default)]
struct Shown(Cell<bool>);

/// Whether `surface` shows a buffer.
pub(crate) fn mapped(surface: &WlSurface) -> bool {
    with_renderer_surface_state(surface, |state| state.buffer().is_some()).unwrap_or(false)
}

impl State {
    /// Where a layer surface opened without an output, and a new window, go (maintainer
    /// decisions, 2026-12-03 and 2026-12-15): the active output, the output the user acted on
    /// last (`last_output`) while it is in the space, else the output of the workspace of the
    /// window with the keyboard focus (`focused_window`, a popup counting as its window), else
    /// the output under the pointer (`output_nearest`), else the first output. A window across
    /// two outputs counts on its workspace's, as `home_output` has it. An output turned off
    /// (`OutputPower::is_on`) is passed over while any output is on (`first_on`).
    pub fn active_output(&self) -> Option<Output> {
        let last = self
            .last_output
            .as_ref()
            .and_then(|output| output.upgrade())
            .filter(|output| self.space.output_geometry(output).is_some());
        let focused = self
            .focused_window()
            .and_then(|window| self.workspace_of(&window))
            .and_then(|id| self.output_of_workspace(id))
            .filter(|output| self.space.output_geometry(output).is_some());
        let pointer = self
            .seat
            .get_pointer()
            .and_then(|pointer| self.output_nearest(pointer.current_location()).cloned());
        let candidates = last
            .into_iter()
            .chain(focused)
            .chain(pointer)
            .chain(self.space.outputs().cloned());
        first_on(candidates, |output| self.output_power.is_on(output))
    }
}

/// The first of `candidates` that is `on`, else the first of them: an output that is off is
/// passed over, and with every output off the surface still gets the one it would have had.
fn first_on<T>(candidates: impl IntoIterator<Item = T>, on: impl Fn(&T) -> bool) -> Option<T> {
    let mut first = None;
    for candidate in candidates {
        if on(&candidate) {
            return Some(candidate);
        }
        first.get_or_insert(candidate);
    }
    first
}

#[cfg(test)]
mod tests {
    use super::first_on;

    /// The candidates in the order `State::active_output` gives them: the focused window's
    /// output, the pointer's, then every output.
    fn choose(candidates: &[&'static str], off: &[&str]) -> Option<&'static str> {
        first_on(candidates.iter().copied(), |output| !off.contains(output))
    }

    #[test]
    fn the_focused_windows_output_comes_first() {
        assert_eq!(choose(&["B", "A", "A", "B"], &[]), Some("B"));
    }

    #[test]
    fn without_a_focused_window_the_pointers_output() {
        assert_eq!(choose(&["B", "A", "B"], &[]), Some("B"));
    }

    #[test]
    fn without_a_window_or_a_pointer_the_first_output() {
        assert_eq!(choose(&["A", "B"], &[]), Some("A"));
    }

    #[test]
    fn an_output_that_is_off_is_passed_over() {
        assert_eq!(choose(&["B", "B", "A", "B"], &["B"]), Some("A"));
        assert_eq!(choose(&["B", "A", "A", "B"], &["B"]), Some("A"));
    }

    /// The focused window's output off, the pointer's on, and a third output on that comes
    /// first in the space: the pointer's.
    #[test]
    fn past_an_output_that_is_off_the_pointers_output_before_the_first() {
        assert_eq!(choose(&["B", "C", "A", "B", "C"], &["B"]), Some("C"));
    }

    #[test]
    fn with_every_output_off_the_first_candidate() {
        assert_eq!(choose(&["B", "A", "A", "B"], &["A", "B"]), Some("B"));
    }

    #[test]
    fn without_an_output_none() {
        assert_eq!(choose(&[], &[]), None);
    }
}
