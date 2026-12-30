//! Favourites and open windows grouped into the entries of the running-applications module
//! (doc_bar.md, BR3, BR7), minimised windows included. An app id comes from the window, so
//! from the application: it becomes a desktop id only when it is one, and never a path.

use std::collections::{BTreeSet, HashMap};

use athanor_layout::favorites::is_desktop_id;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Open<K> {
    pub id: K,
    pub app_id: String,
    pub title: String,
    pub activated: bool,
    pub minimized: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry<K> {
    /// What the entry launches and pins; `None` when the app id is not a desktop id.
    pub desktop_id: Option<String>,
    pub app_id: String,
    pub pinned: bool,
    pub windows: Vec<Open<K>>,
}

/// What a press on the entry does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Primary<K> {
    Launch,
    Activate(K),
    Minimize(K),
    /// Several windows: the menu lists them.
    Choose,
}

pub fn desktop_id(app_id: &str) -> Option<String> {
    let id = format!("{app_id}.desktop");
    is_desktop_id(&id).then_some(id)
}

/// The installed applications, by what a window can be matched with: the stem of a desktop
/// id (`firefox` for `firefox.desktop`), and the `StartupWMClass` a desktop entry declares
/// for an app whose windows do not carry its desktop id. Both compare ignoring ASCII case.
#[derive(Clone, Debug, Default)]
pub struct AppIndex {
    ids: BTreeSet<String>,
    stems: HashMap<String, String>,
    wm_classes: HashMap<String, String>,
}

impl AppIndex {
    /// `apps` are `(desktop id, StartupWMClass, shown)` triples, `shown` being
    /// `DesktopAppInfo::should_show()` (not `NoDisplay`/`Hidden`). When two entries claim
    /// the same key, a shown entry wins over a hidden one, so a helper like a NoDisplay
    /// URL-handler entry never steals a class or a stem from the application it belongs
    /// to; among ties of the same visibility, the first desktop id in byte order wins, so
    /// the result does not depend on the order GIO lists them in.
    pub fn new(apps: impl IntoIterator<Item = (String, Option<String>, bool)>) -> AppIndex {
        let mut apps: Vec<_> = apps
            .into_iter()
            .filter(|(id, _, _)| is_desktop_id(id))
            .collect();
        apps.sort_by(|(id_a, _, shown_a), (id_b, _, shown_b)| {
            (!shown_a, id_a).cmp(&(!shown_b, id_b))
        });
        let mut index = AppIndex::default();
        for (id, wm_class, _shown) in apps {
            if let Some(stem) = id.strip_suffix(".desktop") {
                index
                    .stems
                    .entry(stem.to_ascii_lowercase())
                    .or_insert_with(|| id.clone());
            }
            if let Some(class) = wm_class.filter(|class| !class.is_empty()) {
                index
                    .wm_classes
                    .entry(class.to_ascii_lowercase())
                    .or_insert_with(|| id.clone());
            }
            index.ids.insert(id);
        }
        index
    }

    pub fn contains(&self, desktop_id: &str) -> bool {
        self.ids.contains(desktop_id)
    }

    /// The desktop id for a window's app id: an installed one by stem, then by
    /// `StartupWMClass`; otherwise the app id as a desktop id, when it can be one. `None`
    /// for an empty app id.
    pub fn resolve(&self, app_id: &str) -> Option<String> {
        if app_id.is_empty() {
            return None;
        }
        let key = app_id.to_ascii_lowercase();
        self.stems
            .get(&key)
            .or_else(|| self.wm_classes.get(&key))
            .cloned()
            .or_else(|| desktop_id(app_id))
    }
}

/// The favourites first, in their order, each with its windows; then one entry per app no
/// favourite claimed, in window order, and one per window without an app id. Windows are
/// matched through `index`: a window joins the entry of the desktop id its app id resolves
/// to, or, when either side has none, the entry of the same app id. A favourite with no
/// window shows only when `index` holds its desktop id. Favourites that differ in ASCII case alone
/// are one entry, in the place of the first, with the first desktop id that `index` holds.
pub fn entries<K: Clone>(
    favorites: &[String],
    windows: &[Open<K>],
    index: &AppIndex,
) -> Vec<Entry<K>> {
    let installed = |id: Option<&str>| id.is_some_and(|id| index.contains(id));
    let mut entries: Vec<Entry<K>> = Vec::with_capacity(favorites.len());
    for id in favorites {
        let favorite = Entry {
            desktop_id: Some(id.clone()),
            app_id: id.strip_suffix(".desktop").unwrap_or(id).to_owned(),
            pinned: true,
            windows: Vec::new(),
        };
        let known = entries.iter_mut().find(|entry| {
            let known = entry.desktop_id.as_deref();
            known.is_some_and(|known| known.eq_ignore_ascii_case(id))
        });
        match known {
            None => entries.push(favorite),
            Some(known) if !installed(known.desktop_id.as_deref()) && installed(Some(id)) => {
                *known = favorite;
            }
            Some(_) => {}
        }
    }
    for window in windows {
        let resolved = index.resolve(&window.app_id);
        let joined = if window.app_id.is_empty() {
            None
        } else {
            entries
                .iter()
                .position(|entry| match (&entry.desktop_id, &resolved) {
                    (Some(entry_id), Some(window_id)) => entry_id.eq_ignore_ascii_case(window_id),
                    _ => entry.app_id.eq_ignore_ascii_case(&window.app_id),
                })
        };
        match joined.and_then(|position| entries.get_mut(position)) {
            Some(entry) => entry.windows.push(window.clone()),
            None => entries.push(Entry {
                desktop_id: resolved,
                app_id: window.app_id.clone(),
                pinned: false,
                windows: vec![window.clone()],
            }),
        }
    }
    entries.retain(|entry| !entry.windows.is_empty() || installed(entry.desktop_id.as_deref()));
    entries
}

/// The index among `entries` of the entry that `old` became, as a window's title, focus or
/// application changes: the one of its application with one of its windows, else, when it is
/// pinned and so in the row without a window too, the one of its application, else the one with
/// one of its windows, else the one of its application.
pub fn same_entry<'a, K: PartialEq + 'a>(
    old: &Entry<K>,
    entries: impl Iterator<Item = &'a Entry<K>> + Clone,
) -> Option<usize> {
    let has_window = |entry: &Entry<K>| {
        entry
            .windows
            .iter()
            .any(|window| old.windows.iter().any(|was| was.id == window.id))
    };
    // As `entries` joins them: windows without an app id are an entry each.
    let same_app = |entry: &Entry<K>| match (&entry.desktop_id, &old.desktop_id) {
        (Some(id), Some(was)) => id.eq_ignore_ascii_case(was),
        _ => !old.app_id.is_empty() && entry.app_id.eq_ignore_ascii_case(&old.app_id),
    };
    entries
        .clone()
        .position(|entry| same_app(entry) && has_window(entry))
        .or_else(|| entries.clone().position(same_app).filter(|_| old.pinned))
        .or_else(|| entries.clone().position(has_window))
        .or_else(|| entries.clone().position(same_app))
}

pub fn primary<K: Copy>(entry: &Entry<K>) -> Primary<K> {
    match entry.windows.as_slice() {
        [] => Primary::Launch,
        [window] if window.activated && !window.minimized => Primary::Minimize(window.id),
        [window] => Primary::Activate(window.id),
        _ => Primary::Choose,
    }
}

/// The entry that a click on the button of `old` acts on at its release, `now` being that entry
/// then, `None` once it has left the row: a pinned app then launches. A click on an app that was
/// not focused at the press shows its window and does not minimise it: that window alone while it
/// is there, whatever opened beside it. A click that began as a minimise minimises that window
/// alone, whatever took the focus since: `None` once it is gone or minimised already.
pub fn at_release<K: Copy + PartialEq>(old: &Entry<K>, now: Option<Entry<K>>) -> Option<Entry<K>> {
    let mut now = now.or_else(|| {
        old.pinned.then(|| Entry {
            desktop_id: old.desktop_id.clone(),
            app_id: old.app_id.clone(),
            pinned: true,
            windows: Vec::new(),
        })
    })?;
    match primary(old) {
        Primary::Minimize(id) => {
            now.windows
                .retain(|window| window.id == id && !window.minimized);
            now.windows.first_mut()?.activated = true;
        }
        pressed => {
            if let Primary::Activate(id) = pressed {
                if now.windows.iter().any(|window| window.id == id) {
                    now.windows.retain(|window| window.id == id);
                }
            }
            if let [window] = now.windows.as_mut_slice() {
                window.activated = false;
            }
        }
    }
    Some(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(id: u32, app_id: &str) -> Open<u32> {
        Open {
            id,
            app_id: app_id.to_owned(),
            title: format!("window {id}"),
            activated: false,
            minimized: false,
        }
    }

    fn titled(id: u32, app_id: &str, title: &str) -> Open<u32> {
        Open {
            title: title.to_owned(),
            ..open(id, app_id)
        }
    }

    fn index(apps: &[(&str, Option<&str>)]) -> AppIndex {
        AppIndex::new(
            apps.iter()
                .map(|(id, class)| ((*id).to_owned(), class.map(str::to_owned), true)),
        )
    }

    fn list(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_release_acts_on_the_entry_as_it_is_then() {
        let entry = |pinned, windows| Entry {
            desktop_id: Some("a.desktop".to_owned()),
            app_id: "a".to_owned(),
            pinned,
            windows,
        };
        let focused = Open {
            activated: true,
            ..open(1, "a")
        };
        let acts = |old: &Entry<u32>, now| at_release(old, now).map(|entry| primary(&entry));
        let idle = entry(true, Vec::new());
        let shown = entry(true, vec![focused.clone()]);
        // Opened under the press: shown, not minimised.
        assert_eq!(acts(&idle, Some(shown.clone())), Some(Primary::Activate(1)));
        assert_eq!(
            acts(&shown, Some(shown.clone())),
            Some(Primary::Minimize(1))
        );
        // A click that would minimise a window does nothing once that window is gone, even
        // where another of the app took the focus.
        let other = Open {
            activated: true,
            ..open(2, "a")
        };
        let replaced = entry(true, vec![other.clone()]);
        assert_eq!(acts(&shown, Some(replaced)), None);
        assert_eq!(acts(&shown, Some(idle.clone())), None);
        assert_eq!(acts(&shown, None), None);
        // Another window that opens under the press, and takes the focus, changes nothing.
        let opened = vec![open(1, "a"), other];
        assert_eq!(
            acts(&shown, Some(entry(true, opened))),
            Some(Primary::Minimize(1))
        );
        // So with a window to show: neither a second one, nor the application the window became
        // part of, opens a menu in place of the click.
        let behind = entry(true, vec![open(1, "a")]);
        let opened = entry(true, vec![open(1, "a"), open(2, "a")]);
        assert_eq!(acts(&behind, Some(opened)), Some(Primary::Activate(1)));
        let joined = Entry {
            desktop_id: Some("b.desktop".to_owned()),
            app_id: "b".to_owned(),
            pinned: false,
            windows: vec![open(2, "b"), open(1, "b")],
        };
        assert_eq!(
            acts(&entry(false, vec![open(1, "a")]), Some(joined)),
            Some(Primary::Activate(1))
        );
        // Gone meanwhile from behind another: a pinned app launches, anything else does nothing.
        assert_eq!(acts(&behind, Some(idle)), Some(Primary::Launch));
        assert_eq!(acts(&behind, None), Some(Primary::Launch));
        assert_eq!(acts(&entry(false, vec![focused]), None), None);
    }

    fn shape(entries: &[Entry<u32>]) -> Vec<(Option<&str>, Vec<u32>)> {
        entries
            .iter()
            .map(|entry| {
                (
                    entry.desktop_id.as_deref(),
                    entry.windows.iter().map(|window| window.id).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn favourites_come_first_then_the_other_applications_in_window_order() {
        let windows = [
            open(1, "org.gnome.Ptyxis"),
            open(2, "firefox"),
            open(3, "org.gnome.Ptyxis"),
        ];
        let found = entries(
            &list(&["firefox.desktop", "org.gnome.Nautilus.desktop"]),
            &windows,
            &index(&[
                ("firefox.desktop", None),
                ("org.gnome.Nautilus.desktop", None),
            ]),
        );
        assert_eq!(
            shape(&found),
            vec![
                (Some("firefox.desktop"), vec![2]),
                (Some("org.gnome.Nautilus.desktop"), vec![]),
                (Some("org.gnome.Ptyxis.desktop"), vec![1, 3]),
            ]
        );
        assert_eq!(
            found.iter().map(|entry| entry.pinned).collect::<Vec<_>>(),
            [true, true, false]
        );
    }

    #[test]
    fn a_window_joins_its_favourite_whatever_the_ascii_case() {
        let found = entries(
            &list(&["org.mozilla.firefox.desktop"]),
            &[open(1, "Org.Mozilla.Firefox")],
            &index(&[("org.mozilla.firefox.desktop", None)]),
        );
        assert_eq!(
            shape(&found),
            vec![(Some("org.mozilla.firefox.desktop"), vec![1])]
        );
    }

    /// A file edited by hand can hold two spellings of an id.
    #[test]
    fn favourites_that_differ_in_case_alone_are_one_entry_with_the_installed_id() {
        let favorites = list(&["Files.desktop", "mail.desktop", "files.desktop"]);
        let cases: [(&[&str], &str); 4] = [
            (&["files.desktop"], "files.desktop"),
            (&["Files.desktop"], "Files.desktop"),
            (&["Files.desktop", "files.desktop"], "Files.desktop"),
            (&[], "Files.desktop"),
        ];
        for (installed, kept) in cases {
            let mut apps = vec![("mail.desktop", None)];
            apps.extend(installed.iter().map(|id| (*id, None)));
            let found = entries(&favorites, &[open(1, "files")], &index(&apps));
            assert_eq!(
                shape(&found),
                vec![(Some(kept), vec![1]), (Some("mail.desktop"), vec![])],
                "{installed:?}"
            );
            assert_eq!(found[0].app_id, kept.trim_end_matches(".desktop"));
        }
        let found = entries(&favorites, &[], &index(&[("files.desktop", None)]));
        assert_eq!(shape(&found), vec![(Some("files.desktop"), vec![])]);
    }

    #[test]
    fn a_window_without_an_app_id_is_an_entry_of_its_own() {
        let found = entries(&[], &[open(1, ""), open(2, "")], &AppIndex::default());
        assert_eq!(shape(&found), vec![(None, vec![1]), (None, vec![2])]);
    }

    #[test]
    fn an_app_id_becomes_a_desktop_id_only_when_it_is_one() {
        assert_eq!(desktop_id("../x"), None);
        assert_eq!(desktop_id("a/b"), None);
        assert_eq!(desktop_id(""), None);
        assert_eq!(
            desktop_id("steam_app_570").as_deref(),
            Some("steam_app_570.desktop")
        );
        assert_eq!(
            desktop_id("Org.Mozilla.Firefox").as_deref(),
            Some("Org.Mozilla.Firefox.desktop")
        );
    }

    #[test]
    fn the_index_hides_only_idle_favourites_it_does_not_hold() {
        let installed = index(&[("kept.desktop", None), ("../x.desktop", None)]);
        assert!(!installed.contains("../x.desktop"));
        let found = entries(
            &list(&["missing.desktop", "kept.desktop"]),
            &[open(1, "../x")],
            &installed,
        );
        assert_eq!(
            shape(&found),
            vec![(Some("kept.desktop"), vec![]), (None, vec![1])]
        );
        let found = entries(
            &list(&["missing.desktop"]),
            &[open(2, "missing")],
            &installed,
        );
        assert_eq!(shape(&found), vec![(Some("missing.desktop"), vec![2])]);
    }

    #[test]
    fn a_window_resolves_by_stem_ignoring_ascii_case() {
        let apps = index(&[("google-chrome.desktop", None)]);
        assert_eq!(
            apps.resolve("Google-chrome").as_deref(),
            Some("google-chrome.desktop")
        );
    }

    #[test]
    fn a_window_resolves_by_startup_wm_class_when_no_stem_matches() {
        let apps = index(&[("com.visualstudio.code.desktop", Some("Code"))]);
        assert_eq!(
            apps.resolve("code").as_deref(),
            Some("com.visualstudio.code.desktop")
        );
    }

    #[test]
    fn a_stem_wins_over_a_startup_wm_class() {
        let apps = index(&[
            ("com.visualstudio.code.desktop", Some("code")),
            ("code.desktop", None),
        ]);
        assert_eq!(apps.resolve("code").as_deref(), Some("code.desktop"));
    }

    #[test]
    fn ties_go_to_the_first_desktop_id_whatever_the_listing_order() {
        let forward = index(&[("a.desktop", Some("X")), ("b.desktop", Some("x"))]);
        let backward = index(&[("b.desktop", Some("x")), ("a.desktop", Some("X"))]);
        assert_eq!(forward.resolve("x").as_deref(), Some("a.desktop"));
        assert_eq!(backward.resolve("x").as_deref(), Some("a.desktop"));
    }

    #[test]
    fn a_shown_entry_wins_a_startup_wm_class_tie_over_a_hidden_one() {
        let hidden_first = AppIndex::new([
            (
                "foo-url-handler.desktop".to_owned(),
                Some("Foo".to_owned()),
                false,
            ),
            ("foo.desktop".to_owned(), Some("Foo".to_owned()), true),
        ]);
        assert_eq!(hidden_first.resolve("Foo").as_deref(), Some("foo.desktop"));
        let shown_first = AppIndex::new([
            ("foo.desktop".to_owned(), Some("Foo".to_owned()), true),
            (
                "foo-url-handler.desktop".to_owned(),
                Some("Foo".to_owned()),
                false,
            ),
        ]);
        assert_eq!(shown_first.resolve("Foo").as_deref(), Some("foo.desktop"));
    }

    #[test]
    fn an_unknown_app_id_is_its_own_desktop_id_or_none() {
        let apps = AppIndex::default();
        assert_eq!(
            apps.resolve("org.example.App").as_deref(),
            Some("org.example.App.desktop")
        );
        assert_eq!(apps.resolve("a b"), None);
        assert_eq!(apps.resolve(""), None);
    }

    #[test]
    fn a_window_matched_by_wm_class_joins_its_favourite() {
        let apps = index(&[("com.visualstudio.code.desktop", Some("Code"))]);
        let favorites = vec!["com.visualstudio.code.desktop".to_owned()];
        let got = entries(&favorites, &[titled(1, "code", "main.rs")], &apps);
        assert_eq!(got.len(), 1);
        assert!(got[0].pinned);
        assert_eq!(got[0].windows.len(), 1);
    }

    #[test]
    fn an_entry_is_found_again_by_its_window_then_by_its_application() {
        let apps = index(&[("a.desktop", None), ("b.desktop", None)]);
        let before = entries(&[], &[titled(1, "a", "one"), titled(2, "b", "one")], &apps);
        // A new window before them moves both entries.
        let after = entries(
            &[],
            &[
                titled(3, "c", "new"),
                titled(1, "a", "two"),
                titled(2, "b", "one"),
            ],
            &apps,
        );
        assert_eq!(same_entry(&before[0], after.iter()), Some(1));
        assert_eq!(same_entry(&before[1], after.iter()), Some(2));
        // Its window gone, the entry is its application's.
        let pinned = entries(&["a.desktop".to_owned()], &[titled(2, "b", "one")], &apps);
        assert_eq!(same_entry(&before[0], pinned.iter()), Some(0));
        let gone = entries(&[], &[titled(2, "b", "one")], &apps);
        assert_eq!(same_entry(&before[0], gone.iter()), None);
        // The application's id is the same in any case, as `entries` joins it.
        let cased = entries(&[], &[titled(4, "A", "two")], &apps);
        assert_eq!(same_entry(&before[0], cased.iter()), Some(0));
        // Two windows without an app id are not of one application.
        let unnamed = entries(&[], &[titled(5, "", "one"), titled(6, "", "two")], &apps);
        let other = entries(&[], &[titled(6, "", "two")], &apps);
        assert_eq!(same_entry(&unnamed[0], other.iter()), None);
        assert_eq!(same_entry(&unnamed[1], other.iter()), Some(0));
    }

    #[test]
    fn an_entry_that_loses_a_window_to_another_application_stays_itself() {
        let apps = index(&[("a.desktop", None), ("b.desktop", None)]);
        let mut windows = [
            titled(1, "b", "one"),
            titled(2, "a", "one"),
            titled(3, "a", "two"),
        ];
        let before = entries(&[], &windows, &apps);
        windows[1].app_id = "b".to_owned();
        let after = entries(&[], &windows, &apps);
        assert_eq!(same_entry(&before[1], after.iter()), Some(1));

        // An application is its desktop id, whichever of its app ids its first window has.
        let apps = index(&[("org.a.desktop", Some("a")), ("b.desktop", None)]);
        let mut windows = [titled(1, "a", "one"), titled(2, "org.a", "two")];
        let before = entries(&[], &windows, &apps);
        windows[0].app_id = "b".to_owned();
        let after = entries(&[], &windows, &apps);
        assert_eq!(same_entry(&before[0], after.iter()), Some(1));

        // A pinned application stays in the row without its only window.
        let apps = index(&[("a.desktop", None), ("b.desktop", None)]);
        let pinned = list(&["a.desktop"]);
        let mut windows = [open(1, "a"), open(2, "b")];
        let before = entries(&pinned, &windows, &apps);
        windows[0].app_id = "b".to_owned();
        let after = entries(&pinned, &windows, &apps);
        assert_eq!(same_entry(&before[0], after.iter()), Some(0));
    }

    #[test]
    fn a_click_that_began_as_a_minimise_does_not_bring_the_window_back() {
        let entry = |minimized: bool| Entry {
            desktop_id: Some("a.desktop".to_owned()),
            app_id: "a".to_owned(),
            pinned: true,
            windows: vec![Open {
                activated: !minimized,
                minimized,
                ..open(1, "a")
            }],
        };
        // Minimised under the press, from the keyboard or by the application.
        assert_eq!(at_release(&entry(false), Some(entry(true))), None);
    }

    #[test]
    fn the_primary_action_launches_activates_minimises_or_lets_the_user_choose() {
        let entry = |windows: Vec<Open<u32>>| Entry {
            desktop_id: Some("a.desktop".to_owned()),
            app_id: "a".to_owned(),
            pinned: true,
            windows,
        };
        let mut focused = open(1, "a");
        focused.activated = true;
        let mut minimised = focused.clone();
        minimised.minimized = true;
        assert_eq!(primary(&entry(vec![])), Primary::Launch);
        assert_eq!(primary(&entry(vec![focused])), Primary::Minimize(1));
        assert_eq!(primary(&entry(vec![minimised])), Primary::Activate(1));
        assert_eq!(primary(&entry(vec![open(1, "a")])), Primary::Activate(1));
        assert_eq!(
            primary(&entry(vec![open(1, "a"), open(2, "a")])),
            Primary::Choose
        );
    }
}
