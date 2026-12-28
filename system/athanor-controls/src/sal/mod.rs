//! The pages drawn with Athanor's own toolkit (doc_own_stack.md, OS7): the same pages as the GTK
//! ones, which the control center's stack and the bar's popovers hold. A page adds its widgets
//! under a parent of the surface's [`athanor_sal::Ui`], applies the model's state to them in the
//! surface's turn, and takes the events of its own widgets. A surface draws its tree again when a
//! page says its shape changed, a network or a device coming or going.

pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod network;
pub mod widgets;

/// What a page's turn did to its widgets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// Nothing new to show.
    Unchanged,
    /// It set its widgets to the model's state: the surface lays out and draws again.
    Updated,
    /// Its shape changed, a device came or went: the surface builds its widgets again, with a
    /// new [`athanor_sal::Ui`] in which the page's `build` runs again.
    Rebuild,
}

/// That each control `build` returns is the same one when the page is built again with other
/// texts beside it, `build(true)`. `Ui::carry` passes the focus by the same match as the
/// accessible objects, which only Sal can read.
#[cfg(test)]
fn keeps_its_controls(build: impl Fn(bool) -> (athanor_sal::Ui, Vec<athanor_sal::WidgetId>)) {
    let controls = build(false).1.len();
    assert_ne!(controls, 0);
    for at in 0..controls {
        let (mut before, was) = build(false);
        before.set_focus(Some(was[at]));
        assert_eq!(
            before.focus(),
            Some(was[at]),
            "control {at} takes the focus"
        );
        let (mut after, now) = build(true);
        after.carry(&before);
        assert_eq!(after.focus(), Some(now[at]), "control {at}");
    }
}

/// The middle of `id`, where a pointer presses it.
#[cfg(test)]
fn middle(ui: &athanor_sal::Ui, id: athanor_sal::WidgetId) -> (f32, f32) {
    let at = ui.widget(id).rect;
    (at.x + at.w / 2.0, at.y + at.h / 2.0)
}

/// That the focus, a held Space and a press begun on the row `build(false)` returns end on the
/// same row of the page built again, `build(true)`, where it has moved, and on no other.
#[cfg(test)]
fn keeps_a_row(build: impl Fn(bool) -> (athanor_sal::Ui, athanor_sal::WidgetId)) {
    use athanor_sal::{Event, Key, PointerButton};
    let begun = || {
        let (mut before, was) = build(false);
        before.layout();
        before.set_focus(Some(was));
        assert_eq!(before.focus(), Some(was), "the row takes the focus");
        let at = middle(&before, was);
        (before, at)
    };
    let again = |before: &athanor_sal::Ui| {
        let (mut after, now) = build(true);
        after.carry(before);
        after.layout();
        (after, now)
    };
    let acted = |event, now| match event {
        Some(Event::Clicked(id) | Event::Toggled(id)) => id == now,
        _ => false,
    };

    let (mut before, _) = begun();
    assert_eq!(before.key(Key::Text(" ".into())), None);
    let (mut after, now) = again(&before);
    assert_eq!(after.focus(), Some(now), "the focus");
    let event = after.release_key(Key::Text(" ".into()));
    assert!(acted(event, now), "the held Space");

    for stays in [true, false] {
        let (mut before, was) = begun();
        before.pointer_press(was.0, was.1, PointerButton::Primary);
        let (mut after, now) = again(&before);
        let to = middle(&after, now);
        assert_ne!(was, to, "the row moved");
        let (x, y) = if stays { was } else { to };
        let event = after.pointer_release(x, y, PointerButton::Primary);
        assert_eq!(acted(event.clone(), now), !stays, "the press: {event:?}");
        assert!(!stays || event.is_none(), "another row acted: {event:?}");
    }
}
