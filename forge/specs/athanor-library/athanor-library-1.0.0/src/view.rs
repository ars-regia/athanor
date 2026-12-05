//! What the library shows (doc_launcher.md, LA7): the views of the sidebar, and the
//! applications of a view in the grid, alphabetical, or ranked as the launcher ranks them
//! (LA3) while the user types.

use athanor_search::apps::{self, Entry};
use athanor_search::item::Group as Section;
use athanor_search::rank::Ranker;
use athanor_search::usage::Usage;

use crate::groups::Group;

/// The freedesktop main categories, as the sidebar shows them; `Audio` and `Video` need
/// `AudioVideo`, so that one stands for the three.
pub const CATEGORIES: [&str; 11] = [
    "AudioVideo",
    "Development",
    "Education",
    "Game",
    "Graphics",
    "Network",
    "Office",
    "Science",
    "Settings",
    "System",
    "Utility",
];

/// An application the library shows: the launcher's entry, with its categories.
#[derive(Clone, Debug)]
pub struct App {
    pub entry: Entry,
    pub categories: Vec<String>,
}

impl App {
    /// The usage key the launcher records it under (LA3).
    pub fn key(&self) -> String {
        format!("app:{}", self.entry.id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    All,
    Frequent,
    Category(&'static str),
    Group(String),
}

/// The views, in the sidebar's order: All, Frequent, the main categories that hold an
/// application, then the user's groups.
pub fn sidebar(apps: &[App], groups: &[Group]) -> Vec<View> {
    let mut views = vec![View::All, View::Frequent];
    views.extend(
        CATEGORIES
            .iter()
            .filter(|category| {
                apps.iter()
                    .any(|app| app.categories.iter().any(|c| c == *category))
            })
            .map(|category| View::Category(category)),
    );
    views.extend(groups.iter().map(|group| View::Group(group.name.clone())));
    views
}

/// The indices into `apps` that `view` shows for `query`: with no query, alphabetical, and
/// Frequent by its weight; with one, ranked by LA3 within the view.
pub fn shown(
    view: &View,
    query: &str,
    apps: &[App],
    groups: &[Group],
    usage: &Usage,
    now: u64,
) -> Vec<usize> {
    let in_view = |app: &App| match view {
        View::All => true,
        View::Frequent => usage.weight(&app.key(), now) > 0.0,
        View::Category(category) => app.categories.iter().any(|c| c == category),
        View::Group(name) => groups
            .iter()
            .find(|group| &group.name == name)
            .is_some_and(|group| group.apps.contains(&app.entry.id)),
    };
    let mut kept: Vec<usize> = (0..apps.len()).filter(|&i| in_view(&apps[i])).collect();
    if query.trim().is_empty() {
        match view {
            View::Frequent => kept.sort_by(|&a, &b| {
                let weight = |i: usize| usage.weight(&apps[i].key(), now);
                weight(b)
                    .total_cmp(&weight(a))
                    .then_with(|| alphabetical(&apps[a], &apps[b]))
            }),
            _ => kept.sort_by(|&a, &b| alphabetical(&apps[a], &apps[b])),
        }
        return kept;
    }
    let entries: Vec<Entry> = kept.iter().map(|&i| apps[i].entry.clone()).collect();
    let mut hits = apps::search(
        &entries,
        Section::Apps,
        query,
        &mut Ranker::new(query),
        usage,
        now,
    );
    // As the launcher's board orders a group (`athanor_search::board`).
    hits.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    hits.iter()
        .filter_map(|hit| {
            let id = hit.key.strip_prefix("app:")?;
            kept.iter().copied().find(|&i| apps[i].entry.id == id)
        })
        .collect()
}

fn alphabetical(a: &App, b: &App) -> std::cmp::Ordering {
    a.entry
        .name
        .to_lowercase()
        .cmp(&b.entry.name.to_lowercase())
        .then_with(|| a.entry.id.cmp(&b.entry.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str, categories: &[&str]) -> App {
        App {
            entry: Entry {
                id: format!("{id}.desktop"),
                name: name.to_owned(),
                secondary: Vec::new(),
                icon: None,
            },
            categories: categories.iter().map(|c| (*c).to_owned()).collect(),
        }
    }

    fn apps() -> Vec<App> {
        vec![
            app("org.mozilla.firefox", "Firefox", &["Network"]),
            app("org.gnome.Calculator", "calculator", &["Utility"]),
            app(
                "org.gnome.TextEditor",
                "Text Editor",
                &["Utility", "Development"],
            ),
            app("org.example.Fax", "Fax", &[]),
        ]
    }

    fn names(apps: &[App], shown: &[usize]) -> Vec<String> {
        shown.iter().map(|&i| apps[i].entry.name.clone()).collect()
    }

    #[test]
    fn the_sidebar_lists_only_the_categories_that_hold_an_application() {
        let groups = vec![Group {
            name: "Work".into(),
            apps: Vec::new(),
        }];
        assert_eq!(
            sidebar(&apps(), &groups),
            vec![
                View::All,
                View::Frequent,
                View::Category("Development"),
                View::Category("Network"),
                View::Category("Utility"),
                View::Group("Work".into()),
            ]
        );
    }

    #[test]
    fn the_grid_is_alphabetical_and_a_query_ranks_within_the_view() {
        let (apps, usage) = (apps(), Usage::default());
        let all = shown(&View::All, "", &apps, &[], &usage, 0);
        assert_eq!(
            names(&apps, &all),
            ["calculator", "Fax", "Firefox", "Text Editor"]
        );
        let found = shown(&View::All, "fire", &apps, &[], &usage, 0);
        assert_eq!(
            names(&apps, &found).first().map(String::as_str),
            Some("Firefox")
        );
        let utility = shown(&View::Category("Utility"), "", &apps, &[], &usage, 0);
        assert_eq!(names(&apps, &utility), ["calculator", "Text Editor"]);
        assert!(shown(&View::Category("Utility"), "fire", &apps, &[], &usage, 0).is_empty());
    }

    #[test]
    fn frequent_holds_what_was_launched_and_a_group_its_own() {
        let apps = apps();
        let mut usage = Usage::default();
        usage.record("", "app:org.gnome.TextEditor.desktop", 100);
        let frequent = shown(&View::Frequent, "", &apps, &[], &usage, 100);
        assert_eq!(names(&apps, &frequent), ["Text Editor"]);
        let groups = vec![Group {
            name: "Work".into(),
            apps: vec!["org.example.Fax.desktop".into()],
        }];
        let work = shown(&View::Group("Work".into()), "", &apps, &groups, &usage, 100);
        assert_eq!(names(&apps, &work), ["Fax"]);
    }
}
