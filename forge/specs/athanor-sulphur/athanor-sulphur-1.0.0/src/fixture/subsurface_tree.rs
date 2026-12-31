//! How deep and how large a tree of subsurfaces may grow, whichever way a client puts it together.

use super::devices::protocol_error;
use super::*;
use crate::handlers::{SUBSURFACE_DEPTH, TREE_SURFACES};
use smithay::wayland::compositor::get_children;
use wayland_client::protocol::{wl_subcompositor, wl_subsurface};

/// A client with a window, and what it makes subsurfaces with.
pub(super) struct Maker {
    pub(super) local: Local,
    compositor: wl_compositor::WlCompositor,
    subcompositor: wl_subcompositor::WlSubcompositor,
    pub(super) window: wl_surface::WlSurface,
    /// How many surfaces it made: a roundtrip now and then keeps the requests of the others
    /// within what a socket's buffer holds.
    made: usize,
}

impl Maker {
    pub(super) fn new(run: &mut Running) -> Self {
        let mut local = Local::connect(run, None);
        local.toplevel(run);
        Self {
            compositor: local.bind(4),
            subcompositor: local.bind(1),
            window: local.window.clone().expect("a window").0,
            local,
            made: 0,
        }
    }

    fn surface(&self) -> wl_surface::WlSurface {
        self.compositor
            .create_surface(&self.local.queue.handle(), ())
    }

    fn put(
        &self,
        child: &wl_surface::WlSurface,
        parent: &wl_surface::WlSurface,
    ) -> wl_subsurface::WlSubsurface {
        self.subcompositor
            .get_subsurface(child, parent, &self.local.queue.handle(), ())
    }

    /// A new surface on `parent`.
    fn add(&mut self, run: &mut Running, parent: &wl_surface::WlSurface) -> wl_surface::WlSurface {
        let child = self.surface();
        self.put(&child, parent);
        self.made += 1;
        if self.made.is_multiple_of(256) {
            self.local.roundtrip(run);
        }
        child
    }

    /// The last of `count` surfaces, the first on `top` and each other on the one before it, or
    /// `top` when there are none.
    fn chain(
        &mut self,
        run: &mut Running,
        top: &wl_surface::WlSurface,
        count: usize,
    ) -> wl_surface::WlSurface {
        (0..count).fold(top.clone(), |parent, _| self.add(run, &parent))
    }

    /// The window's commit, which takes in every synchronised subsurface's, is served, and the
    /// compositor has `levels` of subsurfaces under the window, `surfaces` with it.
    fn holds(mut self, run: &mut Running, levels: usize, surfaces: usize) {
        self.window.commit();
        self.local.roundtrip(run);
        let window = window_of(run, self.local.id.as_ref().expect("an id"));
        let mut level = vec![window.toplevel().expect("a toplevel").wl_surface().clone()];
        let mut sizes = Vec::new();
        while !level.is_empty() {
            sizes.push(level.len());
            level = level.iter().flat_map(get_children).collect();
        }
        assert_eq!(
            (sizes.len(), sizes.iter().sum::<usize>()),
            (levels + 1, surfaces)
        );
    }

    /// The last request ends the client with the error for a parent that cannot be one, and the
    /// compositor serves the others.
    fn ends(mut self, run: &mut Running) {
        let error = protocol_error(run, &mut self.local);
        assert_eq!(error.object_interface, "wl_subcompositor");
        assert_eq!(
            error.code,
            wl_subcompositor::Error::BadParent as u32,
            "{error:?}"
        );
        Local::connect(run, None).roundtrip(run);
    }

    /// Puts a surface, with a chain of `below` made under it first, on the last of a chain of
    /// `above` under the window.
    fn join(&mut self, run: &mut Running, above: usize, below: usize) {
        let window = self.window.clone();
        let bottom = self.chain(run, &window, above);
        let top = self.surface();
        self.chain(run, &top, below);
        self.local.roundtrip(run);
        self.put(&top, &bottom);
    }
}

/// How many levels are above and below the surface that joins two trees into one as deep as the
/// bound: at its bottom, in its middle and at its top.
const JOINS: [(usize, usize); 3] = [
    (SUBSURFACE_DEPTH - 1, 0),
    (SUBSURFACE_DEPTH / 2, SUBSURFACE_DEPTH / 2 - 1),
    (0, SUBSURFACE_DEPTH - 1),
];

#[test]
fn a_tree_as_deep_as_the_bound_is_served() {
    let mut run = Running::start(None);
    for (above, below) in JOINS {
        let mut maker = Maker::new(&mut run);
        maker.join(&mut run, above, below);
        maker.holds(&mut run, SUBSURFACE_DEPTH, SUBSURFACE_DEPTH + 1);
    }
    run.stop();
}

#[test]
fn a_tree_deeper_than_the_bound_ends_its_client() {
    let mut run = Running::start(None);
    for (above, below) in JOINS {
        let mut maker = Maker::new(&mut run);
        maker.join(&mut run, above + 1, below);
        maker.ends(&mut run);
    }
    run.stop();
}

/// The bound is of the surfaces a tree has now: one that goes makes room for another.
#[test]
fn a_tree_of_as_many_surfaces_as_the_bound_is_served() {
    let mut run = Running::start(None);
    let mut maker = Maker::new(&mut run);
    let window = maker.window.clone();
    for _ in 2..TREE_SURFACES {
        maker.add(&mut run, &window);
    }
    let last = maker.surface();
    for _ in 0..3 {
        maker.put(&last, &window).destroy();
    }
    maker.put(&last, &window);
    maker.holds(&mut run, 1, TREE_SURFACES);
    run.stop();
}

/// Whether the last to come is one surface or a tree made apart, and whether it goes on the
/// window or on one of its subsurfaces, which has none of its own.
#[test]
fn a_tree_of_more_surfaces_than_the_bound_ends_its_client() {
    let mut run = Running::start(None);
    for (apart, on_the_window) in [(1, true), (TREE_SURFACES / 2, true), (1, false)] {
        let mut maker = Maker::new(&mut run);
        let (window, top) = (maker.window.clone(), maker.surface());
        for _ in 1..apart {
            maker.add(&mut run, &top);
        }
        let mut child = window.clone();
        for _ in apart..TREE_SURFACES {
            child = maker.add(&mut run, &window);
        }
        maker.local.roundtrip(&mut run);
        maker.put(&top, if on_the_window { &window } else { &child });
        maker.ends(&mut run);
    }
    run.stop();
}
