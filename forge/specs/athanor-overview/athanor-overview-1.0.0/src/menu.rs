//! The overview's menus (doc_overview.md OV7, F-overview-17): the window menu moves the window
//! to another workspace of its output, the empty last one among them as "New workspace", or to
//! the active workspace of another output, offered only with two or more outputs, and closes
//! it; the workspace menu keeps a workspace or lets it go, offered only where the compositor
//! allows the pin (OV3). Renaming is never offered: no workspace allows it (OV15).

use crate::model::Strip;

/// An item of a menu: what activating it asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item<S> {
    /// Moves the window to the workspace at this position of its strip, from 1.
    ToWorkspace(usize, S),
    /// Moves the window to the empty last workspace, which keeps it and makes a new one.
    ToNewWorkspace(S),
    /// Moves the window to the active workspace of the output with this connector.
    ToOutput(String, S),
    /// Closes the window.
    Close,
    /// Keeps the workspace when its last window leaves.
    Keep(S),
    /// Lets the workspace go when its last window leaves.
    LetGo(S),
}

/// The window menu of a card on `strip`'s output, with `others` the strips of the other
/// outputs: "Move to workspace", every workspace but the empty last, then "New workspace";
/// "Move to display", one item per other output with an active workspace; and "Close".
pub fn window<W, S: Copy>(strip: &Strip<W, S>, others: &[&Strip<W, S>]) -> Vec<Item<S>> {
    let mut items: Vec<Item<S>> = Vec::new();
    let count = strip.workspaces.len();
    for (i, space) in strip.workspaces.iter().enumerate() {
        if i + 1 == count && space.cards.is_empty() {
            items.push(Item::ToNewWorkspace(space.id));
        } else {
            items.push(Item::ToWorkspace(i + 1, space.id));
        }
    }
    for other in others {
        if let Some(active) = other.workspaces.iter().find(|space| space.active) {
            items.push(Item::ToOutput(other.output.clone(), active.id));
        }
    }
    items.push(Item::Close);
    items
}

/// The workspace menu of a miniature: keep or let go, where the compositor allows the pin;
/// empty otherwise, so that no menu opens.
pub fn workspace<W, S: Copy>(strip: &Strip<W, S>, index: usize) -> Vec<Item<S>> {
    match strip.workspaces.get(index) {
        Some(space) if space.can_pin && space.pinned => vec![Item::LetGo(space.id)],
        Some(space) if space.can_pin => vec![Item::Keep(space.id)],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::strips;
    use crate::model::tests::{window as a_window, workspace as a_workspace};

    #[test]
    fn pin_and_move_follow_the_capabilities() {
        let mut fixed = a_workspace(11, &[1]);
        fixed.capabilities.pin = false;
        let mut kept = a_workspace(10, &[0]);
        kept.pinned = true;
        let mut other = a_workspace(20, &[0]);
        other.output = Some("HDMI-A-1".into());
        other.active = true;
        let windows = [a_window(1, &[10]), a_window(2, &[11])];
        let all = strips(&windows, &[kept, fixed, a_workspace(12, &[2]), other]);
        let (here, there) = (&all[0], &all[1]);
        assert_eq!(workspace(here, 0), [Item::LetGo(10)]);
        assert_eq!(
            workspace(here, 1),
            [],
            "the compositor does not allow the pin"
        );
        assert_eq!(workspace(here, 2), [Item::Keep(12)]);
        assert_eq!(workspace(here, 9), []);
        assert_eq!(
            window(here, &[there]),
            [
                Item::ToWorkspace(1, 10),
                Item::ToWorkspace(2, 11),
                Item::ToNewWorkspace(12),
                Item::ToOutput("HDMI-A-1".into(), 20),
                Item::Close,
            ]
        );
        assert_eq!(
            window(here, &[]).last(),
            Some(&Item::Close),
            "one output: no move to a display"
        );
        assert!(!window(here, &[])
            .iter()
            .any(|i| matches!(i, Item::ToOutput(..))));
    }
}
