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

impl<W: Copy + Eq, S: Copy + Eq> Drop<W, S> {
    /// Whether the compositor's strips show that it happened: the requests have no reply and a
    /// refused one changes nothing, so the state is the only answer.
    pub fn shown_by(&self, strips: &[Strip<W, S>]) -> bool {
        match *self {
            Drop::MoveWindow { window, to } => {
                let mut on = strips
                    .iter()
                    .flat_map(|strip| &strip.workspaces)
                    .filter(|space| space.cards.iter().any(|card| card.window == window))
                    .map(|space| space.id);
                on.next() == Some(to) && on.next().is_none()
            }
            Drop::MoveWorkspace {
                workspace,
                other,
                before,
            } => strips.iter().any(|strip| {
                let at = |id| strip.workspaces.iter().position(|space| space.id == id);
                let (first, second) = if before {
                    (at(workspace), at(other))
                } else {
                    (at(other), at(workspace))
                };
                first
                    .zip(second)
                    .is_some_and(|(a, b)| a.checked_add(1) == Some(b))
            }),
        }
    }
}

/// The number, from 1, of `workspace` on its strip.
pub fn number<W, S: Copy + Eq>(strips: &[Strip<W, S>], workspace: S) -> Option<usize> {
    strips.iter().find_map(|strip| {
        let at = strip.workspaces.iter().position(|w| w.id == workspace)?;
        at.checked_add(1)
    })
}

/// The moves sent and not yet seen in the strips, each with what to say about it.
pub struct Pending<W, S, T> {
    moves: Vec<(Drop<W, S>, u64, T)>,
}

impl<W, S, T> Default for Pending<W, S, T> {
    fn default() -> Self {
        Self { moves: Vec::new() }
    }
}

impl<W: Copy + Eq, S: Copy + Eq, T> Pending<W, S, T> {
    /// `drop` was sent, numbered `serial`. An earlier move of the same window or workspace
    /// is forgotten: it can no longer be shown, and it did not fail.
    pub fn send(&mut self, drop: Drop<W, S>, serial: u64, what: T) {
        self.moves.retain(|(old, ..)| match (*old, drop) {
            (Drop::MoveWindow { window: a, .. }, Drop::MoveWindow { window: b, .. }) => a != b,
            (
                Drop::MoveWorkspace { workspace: a, .. },
                Drop::MoveWorkspace { workspace: b, .. },
            ) => a != b,
            _ => true,
        });
        self.moves.push((drop, serial, what));
    }

    /// Forgets the moves `gone` names: there is no surface left to say them on.
    pub fn forget(&mut self, gone: impl Fn(&T) -> bool) {
        self.moves.retain(|(.., what)| !gone(what));
    }

    /// Takes the moves the strips now show.
    pub fn shown(&mut self, strips: &[Strip<W, S>]) -> Vec<T> {
        let (done, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.moves)
            .into_iter()
            .partition(|(drop, ..)| drop.shown_by(strips));
        self.moves = waiting;
        done.into_iter().map(|(.., what)| what).collect()
    }

    /// Takes the move numbered `serial`, whose time is up, unless it is no longer pending.
    pub fn due(&mut self, serial: u64) -> Option<(Drop<W, S>, T)> {
        let at = self.moves.iter().position(|(_, s, _)| *s == serial)?;
        let (drop, _, what) = self.moves.remove(at);
        Some((drop, what))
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
    fn a_later_move_of_the_same_thing_replaces_the_pending_one() {
        let before = [strip([true; 3])];
        let after = [strips(&[window(1, &[12])], &[workspace(12, &[0])]).remove(0)];
        let to = |window, to| Drop::MoveWindow { window, to };
        let reorder = |other| Drop::MoveWorkspace {
            workspace: 10,
            other,
            before: false,
        };
        let mut pending = Pending::default();
        pending.send(to(1, 11), 1, "first");
        pending.send(to(1, 12), 2, "second");
        pending.send(to(2, 12), 3, "another window");
        pending.send(reorder(11), 4, "first order");
        pending.send(reorder(12), 5, "second order");
        assert_eq!(pending.due(1), None, "replaced, so it cannot fail");
        assert_eq!(pending.due(4), None, "replaced, so it cannot fail");
        assert!(pending.shown(&before).is_empty());
        assert_eq!(pending.shown(&after), ["second"]);
        assert_eq!(pending.due(2), None, "said already");
        assert_eq!(pending.due(3), Some((to(2, 12), "another window")));
        assert_eq!(pending.due(5), Some((reorder(12), "second order")));
    }

    #[test]
    fn a_move_happened_only_once_the_strips_show_it() {
        let strips = [strip([true; 3])];
        let window = |window, to| Drop::MoveWindow { window, to };
        assert!(window(1, 10).shown_by(&strips), "on it alone");
        assert!(!window(1, 12).shown_by(&strips), "not yet there");
        assert!(!window(2, 10).shown_by(&strips), "still on another too");
        assert!(!window(3, 10).shown_by(&strips), "gone");
        let moved = |workspace, other, before| Drop::MoveWorkspace {
            workspace,
            other,
            before,
        };
        assert!(moved(10, 11, true).shown_by(&strips));
        assert!(moved(12, 11, false).shown_by(&strips));
        assert!(!moved(12, 10, true).shown_by(&strips));
        assert!(!moved(10, 11, false).shown_by(&strips));
        assert!(!moved(13, 10, true).shown_by(&strips), "gone");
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

    #[test]
    fn a_forgotten_move_is_neither_shown_nor_late() {
        let mut pending = Pending::default();
        let strips = [strip([true; 3])];
        pending.send(Drop::MoveWindow { window: 1, to: 10 }, 1, "gone");
        pending.forget(|what| *what == "gone");
        assert!(pending.shown(&strips).is_empty());
        assert!(pending.due(1).is_none());
    }

    #[test]
    fn a_workspace_is_numbered_as_the_strips_show_it_now() {
        let mut strips = [strip([true; 3])];
        assert_eq!(number(&strips, 12), Some(3));
        strips[0].workspaces.remove(0);
        assert_eq!(number(&strips, 12), Some(2));
        assert_eq!(number(&strips, 10), None);
    }
}
