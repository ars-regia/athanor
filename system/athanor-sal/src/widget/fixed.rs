//! A fixed: children at the rectangles the application gives them, as GTK's `Fixed`, for a
//! layout the application computes itself, as the overview's grid of window cards at the
//! places its placement gives them (doc_overview.md OV5).

use super::{Kind, Rect, Ui, WidgetId};

/// The size of a fixed whose children are `children`, measuring `sizes`, of which those named
/// in `frames` take their frame: as far as the furthest right and bottom edge of them.
pub(super) fn measure(
    children: &[WidgetId],
    sizes: &[(f32, f32)],
    frames: &[(WidgetId, Rect)],
) -> (f32, f32) {
    children
        .iter()
        .zip(sizes)
        .map(|(c, &(w, h))| match frames.iter().find(|(id, _)| id == c) {
            Some((_, f)) => (f.x + f.w, f.y + f.h),
            None => (w, h),
        })
        .fold((0.0, 0.0), |(w, h), (r, b)| (w.max(r), h.max(b)))
}

impl Ui {
    /// Adds a fixed: its children at the rectangles [`Ui::set_frame`] gives them, measured from
    /// the fixed's top left in logical pixels and never mirrored, since the application places
    /// them itself. See [`Kind::Fixed`].
    ///
    /// # Panics
    ///
    /// When `parent` names no widget of this `Ui`.
    pub fn fixed(&mut self, parent: WidgetId) -> WidgetId {
        self.add(parent, Kind::Fixed { frames: Vec::new() })
    }

    /// Places `child` of a fixed at `frame`, from the fixed's top left, at that size whatever
    /// it measures. A frame whose values are not finite or whose size is negative is taken as
    /// 0 there. Whether it changed: `false` for a widget whose parent is not a fixed, and for
    /// an id that names no widget of this `Ui`. Call [`Ui::layout`] afterwards.
    pub fn set_frame(&mut self, child: WidgetId, frame: Rect) -> bool {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        let frame = Rect {
            x: finite(frame.x),
            y: finite(frame.y),
            w: finite(frame.w).max(0.0),
            h: finite(frame.h).max(0.0),
        };
        let Some(parent) = self.widgets.get(child).and_then(|w| w.parent) else {
            return false;
        };
        let Some(Kind::Fixed { frames }) = self.widgets.get_mut(parent).map(|w| &mut w.kind) else {
            return false;
        };
        match frames.iter_mut().find(|(id, _)| *id == child) {
            Some((_, f)) if *f == frame => false,
            Some((_, f)) => {
                *f = frame;
                true
            }
            None => {
                frames.push((child, frame));
                true
            }
        }
    }

    /// Places the children of fixed `id`, at `x`, `y`: each at its frame and of its size, one
    /// without a frame at the top left at the size it measured.
    pub(super) fn place_fixed(&mut self, id: WidgetId, x: f32, y: f32) {
        let frames = match self.widgets.get(id).map(|w| &w.kind) {
            Some(Kind::Fixed { frames }) => frames.clone(),
            _ => return,
        };
        for c in self.visible_children(id) {
            let (dx, dy) = match frames.iter().find(|(f, _)| *f == c) {
                Some((_, f)) => {
                    if let Some(w) = self.widgets.get_mut(c) {
                        w.rect.w = f.w;
                        w.rect.h = f.h;
                    }
                    (f.x, f.y)
                }
                None => (0.0, 0.0),
            };
            self.place(c, x + dx, y + dy);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Event, Image, Kind, Rect, Theme, Ui};

    fn image() -> Image {
        Image::from_rgba8(16, 10, vec![255; 16 * 10 * 4]).expect("pixels")
    }

    #[test]
    fn a_fixed_places_each_child_at_its_frame_unmirrored() {
        for rtl in [false, true] {
            let theme = Theme {
                margin: 0.0,
                ..Theme::default()
            };
            let mut ui = Ui::new("Grid", theme, rtl);
            let fixed = ui.fixed(Ui::ROOT);
            let wide = ui.icon_button(fixed, "Wide", image(), 160.0, None);
            let low = ui.icon_button(fixed, "Low", image(), 40.0, None);
            let free = ui.add(fixed, Kind::Label("Free".into()));
            let frame = |x, y, w, h| Rect { x, y, w, h };
            assert!(ui.set_frame(wide, frame(12.0, 12.0, 160.0, 100.0)));
            assert!(ui.set_frame(low, frame(184.0, 30.0, 40.0, 25.0)));
            assert!(
                !ui.set_frame(low, frame(184.0, 30.0, 40.0, 25.0)),
                "unchanged"
            );
            ui.layout();
            let at = |id| ui.widget(id).rect;
            let origin = at(fixed);
            assert_eq!(
                at(wide),
                frame(origin.x + 12.0, origin.y + 12.0, 160.0, 100.0)
            );
            assert_eq!(
                at(low),
                frame(origin.x + 184.0, origin.y + 30.0, 40.0, 25.0)
            );
            assert_eq!(
                (at(free).x, at(free).y),
                (origin.x, origin.y),
                "no frame, top left"
            );
            assert_eq!(
                (origin.w, origin.h),
                (224.0, 112.0),
                "to the furthest edges"
            );
            // The pointer finds a child at its frame, and a drag ends on the one under it.
            let (cx, cy) = (origin.x + 92.0, origin.y + 62.0);
            assert_eq!(ui.hit(cx, cy), Some(wide));
            ui.pointer_press(cx, cy, crate::PointerButton::Primary);
            assert_eq!(
                ui.pointer_motion(origin.x + 200.0, origin.y + 40.0),
                Some(Event::DragStarted(wide))
            );
            assert!(matches!(
                ui.pointer_release(origin.x + 200.0, origin.y + 40.0, crate::PointerButton::Primary),
                Some(Event::DragEnded { from, to: Some(to), .. }) if from == wide && to == low
            ));
        }
    }

    #[test]
    fn removing_the_children_of_a_fixed_drops_their_frames() {
        let mut ui = Ui::new("Grid", Theme::default(), false);
        let fixed = ui.fixed(Ui::ROOT);
        let any = Rect {
            x: 1.0,
            y: 1.0,
            w: 1.0,
            h: 1.0,
        };
        for _ in 0..3 {
            let child = ui.add(fixed, Kind::Label("Placed".into()));
            assert!(ui.set_frame(child, any));
            ui.remove_children(fixed);
        }
        let Kind::Fixed { frames } = &ui.widget(fixed).kind else {
            panic!("a fixed");
        };
        assert!(frames.is_empty(), "{frames:?}");
    }

    #[test]
    fn only_a_child_of_a_fixed_takes_a_frame_and_bad_values_are_zero() {
        let mut ui = Ui::new("Grid", Theme::default(), false);
        let column = ui.add(Ui::ROOT, Kind::Column);
        let label = ui.add(column, Kind::Label("Not placed".into()));
        let any = Rect {
            x: 1.0,
            y: 1.0,
            w: 1.0,
            h: 1.0,
        };
        assert!(!ui.set_frame(label, any));
        assert!(!ui.set_frame(Ui::ROOT, any), "the root has no parent");
        let fixed = ui.fixed(column);
        let child = ui.add(fixed, Kind::Label("Placed".into()));
        assert!(ui.set_frame(
            child,
            Rect {
                x: f32::NAN,
                y: f32::INFINITY,
                w: -4.0,
                h: 3.0
            }
        ));
        let Kind::Fixed { frames } = &ui.widget(fixed).kind else {
            panic!("a fixed");
        };
        assert_eq!(
            frames[0].1,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 3.0
            }
        );
    }
}
