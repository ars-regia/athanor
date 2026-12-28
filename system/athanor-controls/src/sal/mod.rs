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
