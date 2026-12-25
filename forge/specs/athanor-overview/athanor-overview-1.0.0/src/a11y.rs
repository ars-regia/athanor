//! What assistive technologies read of the overview (doc_overview.md OV8): each output's
//! surface is named "Overview", each miniature "Workspace n, k windows" with "current" or
//! "kept" after it, each card "<title>, <application>" with "minimised" after it, and the
//! label under a miniature "Workspace n" (OV5). Every text is localised.

use crate::i18n::{tr, tr_fill};

/// The name of each output's surface.
pub fn surface() -> String {
    tr("Overview")
}

/// The label of the workspace at position `n`, from 1.
pub fn workspace(n: usize) -> String {
    tr_fill("Workspace {n}", &[("n", &n.to_string())])
}

/// The name of the miniature of the workspace at position `n`, from 1, with `windows` windows:
/// "current" for the output's active workspace, "kept" for a pinned one.
pub fn miniature(n: usize, windows: usize, current: bool, kept: bool) -> String {
    let n = n.to_string();
    let count = windows.to_string();
    let mut name = if windows == 1 {
        tr_fill("Workspace {n}, 1 window", &[("n", &n)])
    } else {
        tr_fill(
            "Workspace {n}, {count} windows",
            &[("n", &n), ("count", &count)],
        )
    };
    if current {
        name = tr_fill("{name}, current", &[("name", &name)]);
    }
    if kept {
        name = tr_fill("{name}, kept", &[("name", &name)]);
    }
    name
}

/// The name of a window's card: its title and its application, the application alone for a
/// window without a title, and "minimised" after it for a minimised window.
pub fn card(title: &str, application: &str, minimised: bool) -> String {
    let name = if title.is_empty() {
        application.to_owned()
    } else {
        tr_fill(
            "{title}, {application}",
            &[("title", title), ("application", application)],
        )
    };
    if minimised {
        tr_fill("{name}, minimised", &[("name", &name)])
    } else {
        name
    }
}

/// Said when a window was moved to the workspace at position `n`, from 1.
pub fn moved_to_workspace(n: usize) -> String {
    tr_fill("Window moved to workspace {n}", &[("n", &n.to_string())])
}

/// Said when a window was moved to a workspace of its own.
pub fn moved_to_new_workspace() -> String {
    tr("Window moved to a new workspace")
}

/// Said when a window was moved to the display `name`.
pub fn moved_to_display(name: &str) -> String {
    tr_fill("Window moved to {display}", &[("display", name)])
}

/// Said when the workspaces were reordered.
pub fn workspace_moved() -> String {
    tr("Workspace moved")
}

/// What is shown and said when a window could not be activated.
pub fn not_activated() -> String {
    tr("The window could not be activated")
}

/// What is shown and said when a workspace could not be opened.
pub fn not_opened() -> String {
    tr("The workspace could not be opened")
}

/// What is shown and said when a window could not be moved.
pub fn not_moved() -> String {
    tr("The window could not be moved")
}

/// What is shown and said when the workspaces could not be reordered.
pub fn not_reordered() -> String {
    tr("The workspaces could not be reordered")
}

/// What is shown and said when a window could not be closed.
pub fn not_closed() -> String {
    tr("The window could not be closed")
}

/// What is shown and said when a workspace could not be kept or let go.
pub fn not_changed() -> String {
    tr("The workspace could not be changed")
}

/// What is shown and said when a menu could not open.
pub fn no_menu() -> String {
    tr("The menu could not be opened")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_miniature_says_its_place_its_windows_and_its_state() {
        assert_eq!(miniature(1, 0, false, false), "Workspace 1, 0 windows");
        assert_eq!(
            miniature(2, 1, true, false),
            "Workspace 2, 1 window, current"
        );
        assert_eq!(
            miniature(3, 4, true, true),
            "Workspace 3, 4 windows, current, kept"
        );
        assert_eq!(workspace(7), "Workspace 7");
        assert_eq!(surface(), "Overview");
    }

    #[test]
    fn a_card_says_its_title_its_application_and_whether_it_is_minimised() {
        assert_eq!(
            card("Notes.txt", "Text Editor", false),
            "Notes.txt, Text Editor"
        );
        assert_eq!(card("", "Files", true), "Files, minimised");
        assert_eq!(
            card("{application}", "Files", false),
            "{application}, Files",
            "a title is never read as a placeholder"
        );
    }
}
