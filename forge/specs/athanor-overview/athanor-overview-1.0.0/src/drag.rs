//! What a drag in the overview does (doc_overview.md OV7): a card dropped on a miniature of its
//! output's strip moves the window to that workspace, onto the empty last one creating a
//! workspace (F-overview-03, F-overview-05); a miniature dropped on another reorders the
//! workspaces when both allow it (F-overview-06). A drop anywhere else does nothing, and drags
//! stay inside one output, since each output has a surface of its own.

use crate::model::Strip;

/// What was dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grab<W> {
    /// A window's card.
    Window(W),
    /// The miniature of the workspace at this index of the strip.
    Workspace(usize),
}

/// What a drop asks of the compositor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop<W, S> {
    /// Moves the window to the workspace.
    MoveWindow {
        /// The window.
        window: W,
        /// The workspace.
        to: S,
    },
    /// Places the workspace just before or just after the other.
    MoveWorkspace {
        /// The workspace dragged.
        workspace: S,
        /// The workspace it was dropped on.
        other: S,
        /// Before the other, when it was dragged towards the start; else after it.
        before: bool,
    },
}

/// The drop of `grab` on the miniature at index `onto` of `strip`, or on no miniature.
pub fn dropped<W: Copy + Eq, S: Copy + Eq>(
    strip: &Strip<W, S>,
    grab: Grab<W>,
    onto: Option<usize>,
) -> Option<Drop<W, S>> {
    let target = strip.workspaces.get(onto?)?;
    match grab {
        Grab::Window(window) => {
            // A window already there alone moves nowhere; a sticky one is moved off the others.
            let on: Vec<_> = strip
                .workspaces
                .iter()
                .filter(|space| space.cards.iter().any(|c| c.window == window))
                .map(|space| space.id)
                .collect();
            (on != [target.id]).then_some(Drop::MoveWindow {
                window,
                to: target.id,
            })
        }
        Grab::Workspace(from) => {
            let dragged = strip.workspaces.get(from)?;
            let onto = onto?;
            (from != onto && dragged.can_reorder && target.can_reorder).then_some(
                Drop::MoveWorkspace {
                    workspace: dragged.id,
                    other: target.id,
                    before: onto < from,
                },
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::strips;
    use crate::model::tests::{window, workspace};

    fn strip(reorder: [bool; 3]) -> Strip<u32, u32> {
        let windows = [window(1, &[10]), window(2, &[10, 11])];
        let mut spaces = [
            workspace(10, &[0]),
            workspace(11, &[1]),
            workspace(12, &[2]),
        ];
        for (space, reorder) in spaces.iter_mut().zip(reorder) {
            space.capabilities.reorder = reorder;
        }
        strips(&windows, &spaces).remove(0)
    }

    #[test]
    fn a_window_drop_on_a_strip_miniature_moves_it() {
        let strip = strip([true; 3]);
        assert_eq!(
            dropped(&strip, Grab::Window(1), Some(2)),
            Some(Drop::MoveWindow { window: 1, to: 12 }),
            "onto the empty last one, which makes a workspace"
        );
        assert_eq!(
            dropped(&strip, Grab::Window(1), Some(0)),
            None,
            "already there"
        );
        assert_eq!(
            dropped(&strip, Grab::Window(2), Some(0)),
            Some(Drop::MoveWindow { window: 2, to: 10 }),
            "a sticky window leaves the others"
        );
        assert_eq!(
            dropped(&strip, Grab::Window(1), None),
            None,
            "on no miniature"
        );
        assert_eq!(
            dropped(&strip, Grab::Window(1), Some(9)),
            None,
            "past the strip"
        );
    }

    #[test]
    fn a_workspace_drop_reorders_only_when_reorder_is_allowed() {
        let strip_all = strip([true; 3]);
        assert_eq!(
            dropped(&strip_all, Grab::Workspace(2), Some(0)),
            Some(Drop::MoveWorkspace {
                workspace: 12,
                other: 10,
                before: true
            })
        );
        assert_eq!(
            dropped(&strip_all, Grab::Workspace(0), Some(1)),
            Some(Drop::MoveWorkspace {
                workspace: 10,
                other: 11,
                before: false
            })
        );
        assert_eq!(
            dropped(&strip_all, Grab::Workspace(1), Some(1)),
            None,
            "on itself"
        );
        let fixed_target = strip([true, true, false]);
        assert_eq!(dropped(&fixed_target, Grab::Workspace(0), Some(2)), None);
        let fixed_source = strip([false, true, true]);
        assert_eq!(dropped(&fixed_source, Grab::Workspace(0), Some(1)), None);
    }
}
