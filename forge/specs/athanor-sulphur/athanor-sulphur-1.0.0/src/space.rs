//! The space the windows and the outputs are laid out in: Smithay's, with the place of each
//! window kept by window. Smithay finds a window's place by going through the windows from the
//! first, so a walk of the windows that asks for the place of each takes their number squared.
//! Everything that places a window goes through here: the two cannot differ.

use smithay::desktop::space::SpaceElement;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::{IsAlive, Logical, Point, Rectangle};
use std::collections::HashMap;

/// Smithay's space, every use of which the fixture counts as a walk of all its windows, as a
/// window looked up in it is: nothing here reaches it uncounted.
mod walked {
    use smithay::desktop::{Space, Window};

    #[derive(Default)]
    pub struct Walked {
        space: Space<Window>,
        #[cfg(test)]
        pub looked_at: std::cell::Cell<usize>,
    }

    impl Walked {
        #[cfg(test)]
        fn count(&self) {
            let walk = self.space.elements().len();
            self.looked_at.set(self.looked_at.get() + walk);
        }
    }

    impl std::ops::Deref for Walked {
        type Target = Space<Window>;

        fn deref(&self) -> &Self::Target {
            #[cfg(test)]
            self.count();
            &self.space
        }
    }

    impl std::ops::DerefMut for Walked {
        fn deref_mut(&mut self) -> &mut Self::Target {
            #[cfg(test)]
            self.count();
            &mut self.space
        }
    }
}

#[derive(Default)]
pub struct Space {
    space: walked::Walked,
    /// The place of each window of `space`, and of no other.
    places: HashMap<Window, Point<i32, Logical>>,
}

impl Space {
    /// How many windows were gone through and places looked up.
    #[cfg(test)]
    pub fn looked_at(&self) -> &std::cell::Cell<usize> {
        &self.space.looked_at
    }

    /// The windows, back to front.
    pub fn elements(&self) -> impl DoubleEndedIterator<Item = &Window> + ExactSizeIterator {
        self.space.elements()
    }

    /// Places `window` at `location`, on top.
    pub fn map_element(
        &mut self,
        window: Window,
        location: impl Into<Point<i32, Logical>>,
        activate: bool,
    ) {
        let location = location.into();
        self.places.insert(window.clone(), location);
        self.space.map_element(window, location, activate);
    }

    /// Moves `window`, if it is placed, and leaves its height in the stack.
    pub fn relocate_element(&mut self, window: &Window, location: impl Into<Point<i32, Logical>>) {
        if let Some(place) = self.places.get_mut(window) {
            *place = location.into();
            self.space.relocate_element(window, *place);
        }
    }

    pub fn unmap_elem(&mut self, window: &Window) {
        self.places.remove(window);
        self.space.unmap_elem(window);
    }

    pub fn raise_element(&mut self, window: &Window, activate: bool) {
        self.space.raise_element(window, activate);
    }

    pub fn lower_element(&mut self, window: &Window) {
        self.space.lower_element(window);
    }

    /// Drops the destroyed windows, and tells the others which outputs they are on.
    pub fn refresh(&mut self) {
        self.places.retain(|window, _| window.alive());
        self.space.refresh();
    }

    /// Where the geometry of `window` starts.
    pub fn element_location(&self, window: &Window) -> Option<Point<i32, Logical>> {
        #[cfg(test)]
        self.looked_at().set(self.looked_at().get() + 1);
        self.places.get(window).copied()
    }

    /// The geometry of `window` where it is placed.
    pub fn element_geometry(&self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        let location = self.element_location(window)?;
        Some(Rectangle::new(location, window.geometry().size))
    }

    /// All `window` draws, its popups included, where it is placed.
    pub fn element_bbox(&self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        let location = self.element_location(window)?;
        let from = window.geometry().loc;
        let mut bbox = SpaceElement::bbox(window);
        bbox.loc.x = bbox.loc.x.saturating_add(location.x.saturating_sub(from.x));
        bbox.loc.y = bbox.loc.y.saturating_add(location.y.saturating_sub(from.y));
        Some(bbox)
    }

    pub fn outputs_for_element(&self, window: &Window) -> Vec<Output> {
        self.space.outputs_for_element(window)
    }

    pub fn map_output(&mut self, output: &Output, location: impl Into<Point<i32, Logical>>) {
        self.space.map_output(output, location);
    }

    pub fn unmap_output(&mut self, output: &Output) {
        self.space.unmap_output(output);
    }

    pub fn outputs(&self) -> impl Iterator<Item = &Output> {
        self.space.outputs()
    }

    pub fn output_geometry(&self, output: &Output) -> Option<Rectangle<i32, Logical>> {
        self.space.output_geometry(output)
    }

    pub fn output_under(
        &self,
        point: impl Into<Point<f64, Logical>>,
    ) -> impl Iterator<Item = &Output> {
        self.space.output_under(point)
    }

    /// Whether Smithay's space has the same windows, each where it is here.
    #[cfg(test)]
    pub fn agrees(&self) -> bool {
        self.space.elements().len() == self.places.len()
            && self.space.elements().all(|window| {
                self.element_location(window) == self.space.element_location(window)
                    && self.element_geometry(window) == self.space.element_geometry(window)
                    && self.element_bbox(window) == self.space.element_bbox(window)
            })
    }
}
