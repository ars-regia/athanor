//! Whether the overview is shown, and what its grid holds (doc_overview.md OV10, OV11, OV6):
//! `Show()` shows and leaves a shown overview shown, `Toggle()` flips, `ShowApplication(app_id)`
//! limits the grid to that application's windows across every workspace of the output and hides
//! the strip. The lock hides the overview and drops every cached thumbnail, which is kept in
//! memory only. Generic over the thumbnail, which the surfaces bring with the next step.

use std::collections::HashMap;
use std::hash::Hash;

use crate::model::{Card, Strip};

/// What a shown overview holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    /// The strip and the selected workspace's windows.
    Workspaces,
    /// The windows of the application with this id, on every workspace; no strip.
    Application(String),
}

/// The overview on every output at once (OV10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// Hidden.
    Hidden,
    /// Shown.
    Shown(Scope),
}

/// The overview's state and its cached thumbnails, by window.
#[derive(Debug)]
pub struct State<K, T> {
    view: View,
    thumbnails: HashMap<K, T>,
}

impl<K: Eq + Hash, T> Default for State<K, T> {
    fn default() -> Self {
        State {
            view: View::Hidden,
            thumbnails: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, T> State<K, T> {
    /// Shown or hidden, and what for.
    pub fn view(&self) -> &View {
        &self.view
    }

    /// `Show()`: shows every workspace, and leaves a shown overview as it is.
    pub fn show(&mut self) {
        if self.view == View::Hidden {
            self.view = View::Shown(Scope::Workspaces);
        }
    }

    /// `Toggle()`: hides a shown overview and shows a hidden one.
    pub fn toggle(&mut self) {
        self.view = match self.view {
            View::Hidden => View::Shown(Scope::Workspaces),
            View::Shown(_) => View::Hidden,
        };
    }

    /// `ShowApplication(app_id)`: shows the windows of `app_id` alone.
    pub fn show_application(&mut self, app_id: &str) {
        self.view = View::Shown(Scope::Application(app_id.to_owned()));
    }

    /// `Hide()`, Escape, or a window activated; a hidden overview stays hidden.
    pub fn hide(&mut self) {
        self.view = View::Hidden;
    }

    /// `LockedHint` turned true: hidden, and every thumbnail dropped (OV6, OV10).
    pub fn on_locked(&mut self) {
        self.view = View::Hidden;
        self.thumbnails.clear();
    }

    /// Keeps `thumbnail` for `window`, replacing an older one.
    pub fn keep(&mut self, window: K, thumbnail: T) {
        self.thumbnails.insert(window, thumbnail);
    }

    /// The cached thumbnail of `window`.
    pub fn thumbnail(&self, window: &K) -> Option<&T> {
        self.thumbnails.get(window)
    }

    /// Keeps only the thumbnails whose key `live` holds: those of the windows and workspaces
    /// that still exist (OV6).
    pub fn retain(&mut self, mut live: impl FnMut(&K) -> bool) {
        self.thumbnails.retain(|key, _| live(key));
    }

    /// How many thumbnails are kept.
    pub fn kept(&self) -> usize {
        self.thumbnails.len()
    }

    /// Whether the strip is shown.
    pub fn strip_shown(&self) -> bool {
        self.view == View::Shown(Scope::Workspaces)
    }

    /// The cards of the grid on `strip`'s output with the workspace at `selected` selected: that
    /// workspace's, or every window of the application, once each, in strip order. Nothing
    /// while hidden.
    pub fn grid<'a, W: Copy + Eq, S>(
        &self,
        strip: &'a Strip<W, S>,
        selected: usize,
    ) -> Vec<&'a Card<W>> {
        match &self.view {
            View::Hidden => Vec::new(),
            View::Shown(Scope::Workspaces) => strip
                .workspaces
                .get(selected)
                .map(|space| space.cards.iter().collect())
                .unwrap_or_default(),
            View::Shown(Scope::Application(app_id)) => {
                let mut cards: Vec<&Card<W>> = Vec::new();
                for card in strip.workspaces.iter().flat_map(|space| &space.cards) {
                    if &card.app_id == app_id && !cards.iter().any(|c| c.window == card.window) {
                        cards.push(card);
                    }
                }
                cards
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::strips;
    use crate::model::tests::{window, workspace};

    #[test]
    fn show_is_idempotent_and_toggle_flips() {
        let mut state = State::<u32, ()>::default();
        state.show();
        state.show();
        assert_eq!(state.view(), &View::Shown(Scope::Workspaces));
        state.toggle();
        assert_eq!(state.view(), &View::Hidden);
        state.toggle();
        assert_eq!(state.view(), &View::Shown(Scope::Workspaces));
        state.show_application("app1");
        state.show();
        assert_eq!(
            state.view(),
            &View::Shown(Scope::Application("app1".into())),
            "already shown"
        );
        state.toggle();
        assert_eq!(state.view(), &View::Hidden);
    }

    #[test]
    fn locking_hides_and_empties_the_cache() {
        let mut state = State::<u32, &str>::default();
        state.keep(1, "thumbnail");
        state.show();
        assert_eq!(state.thumbnail(&1), Some(&"thumbnail"));
        state.on_locked();
        assert_eq!(state.view(), &View::Hidden);
        assert_eq!(state.thumbnail(&1), None);
        assert_eq!(state.kept(), 0);
    }

    #[test]
    fn a_closed_window_loses_its_thumbnail() {
        let mut state = State::<u32, &str>::default();
        state.keep(1, "one");
        state.keep(2, "two");
        state.retain(|&window| window != 2);
        assert_eq!((state.kept(), state.thumbnail(&2)), (1, None));
    }

    #[test]
    fn show_application_limits_to_that_app_across_workspaces() {
        let mut other = window(2, &[1]);
        other.app_id = "other".into();
        let mut second = window(3, &[2]);
        second.app_id = "app1".into();
        let sticky = window(1, &[1, 2]);
        let strips = strips(
            &[sticky, other, second],
            &[workspace(1, &[0]), workspace(2, &[1])],
        );
        let mut state = State::<u32, ()>::default();
        assert!(state.grid(&strips[0], 0).is_empty(), "hidden");
        state.show();
        let all: Vec<_> = state.grid(&strips[0], 0).iter().map(|c| c.window).collect();
        assert_eq!(all, [1, 2]);
        assert!(state.strip_shown());
        state.show_application("app1");
        let app: Vec<_> = state.grid(&strips[0], 0).iter().map(|c| c.window).collect();
        assert_eq!(app, [1, 3], "across workspaces, the sticky window once");
        assert!(!state.strip_shown());
    }
}
