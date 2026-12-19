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
