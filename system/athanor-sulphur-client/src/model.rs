//! The compositor's state in our own types, and the table that turns double-buffered
//! protocol state into changes. No Wayland or GTK type appears here, so every rule is
//! tested without a display.

use std::collections::BTreeMap;

/// A window for as long as it exists. Never reused within one [`crate::Client`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WindowId(pub(crate) u64);

/// A workspace for as long as it exists. Never reused within one [`crate::Client`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WorkspaceId(pub(crate) u64);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowState {
    pub activated: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
}

impl WindowState {
    /// Decodes the `state` array of `zcosmic_toplevel_handle_v1`: 32-bit values in the
    /// host's byte order. Values this crate does not know, and a trailing partial value,
    /// are ignored.
    pub(crate) fn from_cosmic(array: &[u8]) -> Self {
        let mut state = Self::default();
        for chunk in array.as_chunks::<4>().0 {
            match u32::from_ne_bytes(*chunk) {
                0 => state.maximized = true,
                1 => state.minimized = true,
                2 => state.activated = true,
                3 => state.fullscreen = true,
                _ => {}
            }
        }
        state
    }

    /// Decodes the `state` bitfield of `athanor_toplevel_state_v1`. Bits this crate does not
    /// know are ignored; no version carries `maximized`, and version 1 no `fullscreen`.
    pub(crate) fn from_athanor(flags: u32) -> Self {
        Self {
            activated: flags & 1 != 0,
            minimized: flags & 2 != 0,
            fullscreen: flags & 4 != 0,
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: WindowId,
    pub app_id: String,
    pub title: String,
    pub state: WindowState,
    /// The connectors of the outputs the window is on, as GDK names them, in the order it
    /// entered them, from COSMIC's toplevel extension or Athanor's toplevel state. Empty on
    /// compositors with neither.
    pub outputs: Vec<String>,
    /// The workspaces the window is on, several for a sticky window. Under athanor-sulphur
    /// empty until `Client::workspace_controls`, the overview's (doc_overview.md OV3).
    pub workspaces: Vec<WorkspaceId>,
    /// The window's place on each output it overlaps, by the output's connector, in logical
    /// pixels relative to that output; for a window not shown, the place it comes back to.
    /// Empty until `Client::workspace_controls`, as `workspaces`.
    pub geometry: Vec<(String, Rect)>,
}

/// A rectangle in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    /// The left edge.
    pub x: i32,
    /// The top edge.
    pub y: i32,
    /// The width.
    pub width: i32,
    /// The height.
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tiling {
    Floating,
    Tiled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub name: String,
    pub active: bool,
    /// `None` until the compositor reports it: cosmic-comp through COSMIC's workspace
    /// extension, athanor-sulphur after `Client::watch_tiling`.
    pub tiling: Option<Tiling>,
    /// The connector of the first output of the workspace's group, as GDK names it.
    pub output: Option<String>,
    /// Its place among its group's workspaces, from ext-workspace-v1's `coordinates`; empty
    /// where the compositor sends none.
    pub coordinates: Vec<u32>,
    /// Kept when its last window leaves it. Under athanor-sulphur false until
    /// `Client::workspace_controls`.
    pub pinned: bool,
    /// What the compositor lets the client do to it.
    pub capabilities: WorkspaceCapabilities,
}

/// What the compositor allows on a workspace; an action it does not allow is refused by this
/// crate and is not offered (doc_overview.md OV3). Rename has no request in ext-workspace-v1
/// nor in athanor-workspace-v1, so it is never allowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceCapabilities {
    /// `Client::activate_workspace`, from ext-workspace-v1.
    pub activate: bool,
    /// `WorkspaceControls::set_pinned`; under athanor-sulphur false until
    /// `Client::workspace_controls`.
    pub pin: bool,
    /// `WorkspaceControls::move_workspace_before` and `move_workspace_after`, as `pin`.
    pub reorder: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScreenFilter {
    #[default]
    None,
    Greyscale,
    Protanopia,
    Deuteranopia,
    Tritanopia,
    /// A filter the compositor applies that this crate cannot name. It is read, never set.
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Accessibility {
    pub magnifier: bool,
    pub inverted: bool,
    pub filter: ScreenFilter,
    /// What sticky keys hold for the next key, as a mask of `Modifier`.
    pub latched: u32,
    /// What sticky keys hold until the modifier is pressed again, as a mask of `Modifier`.
    pub locked: u32,
}

/// A modifier sticky keys hold, its value the bit of `athanor_a11y_v1`'s mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Shift = 1,
    Control = 2,
    Alt = 4,
    Super = 8,
    AltGr = 16,
}

impl Modifier {
    pub const ALL: [Self; 5] = [
        Self::Shift,
        Self::Control,
        Self::Alt,
        Self::Super,
        Self::AltGr,
    ];

    pub fn is_in(self, mask: u32) -> bool {
        mask & self as u32 != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardAid {
    Sticky,
    Slow,
    Bounce,
}

/// The longest delay of slow and bounce keys, in ms (doc_accessibility.md AX11).
pub const MAX_AID_DELAY: u32 = 2000;

/// The settings of the keyboard aids, which the compositor keeps for the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyboardAids {
    pub sticky: bool,
    pub two_key_off: bool,
    pub slow: bool,
    pub slow_delay: u32,
    pub bounce: bool,
    pub bounce_delay: u32,
    /// Whether the compositor tells the Shift gestures.
    pub gestures: bool,
}

/// A change, delivered after the compositor finished describing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    WindowAdded(Window),
    WindowChanged(Window),
    WindowRemoved(WindowId),
    WorkspaceAdded(Workspace),
    WorkspaceChanged(Workspace),
    WorkspaceRemoved(WorkspaceId),
    /// The names of the configured layouts, in group order.
    KeyboardLayouts(Vec<String>),
    /// The index of the active layout in [`Event::KeyboardLayouts`].
    KeyboardGroup(u32),
    Accessibility(Accessibility),
    /// Slow or bounce keys rejected a key; which key is never told.
    AidRejected(KeyboardAid),
    /// A Shift gesture asked for the aid.
    AidGesture(KeyboardAid),
    /// The compositor turned the aid off itself.
    AidOff(KeyboardAid),
    /// The colour temperature athanor-sulphur draws night light at, in kelvin, 6500 when off
    /// (`Client::set_night_light`).
    NightLight(u32),
    /// The touchpad key turned the touchpads on (`true`) or off, under athanor-sulphur
    /// (`Client::watch_touchpad`).
    Touchpad(bool),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Change<T> {
    Added(T),
    Changed(T),
}

/// Protocol state is double-buffered: events fill the pending copy, and a `done` makes it
/// current. The pending copy is kept after a commit, because the next events carry only
/// what changed.
#[derive(Debug)]
pub(crate) struct Table<K, T> {
    pending: BTreeMap<K, T>,
    committed: BTreeMap<K, T>,
}

impl<K, T> Default for Table<K, T> {
    fn default() -> Self {
        Self {
            pending: BTreeMap::new(),
            committed: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Copy, T: Clone + PartialEq> Table<K, T> {
    pub(crate) fn insert(&mut self, key: K, value: T) {
        self.pending.insert(key, value);
    }

    pub(crate) fn pending(&mut self, key: &K) -> Option<&mut T> {
        self.pending.get_mut(key)
    }

    pub(crate) fn pending_values(&mut self) -> impl Iterator<Item = &mut T> {
        self.pending.values_mut()
    }

    /// The copy a reader has seen, for a value that comes outside the double buffer.
    pub(crate) fn committed(&mut self, key: &K) -> Option<&mut T> {
        self.committed.get_mut(key)
    }

    pub(crate) fn committed_values(&mut self) -> impl Iterator<Item = &mut T> {
        self.committed.values_mut()
    }

    /// Makes the pending copy current. `None` when nothing a reader can see changed.
    pub(crate) fn commit(&mut self, key: &K) -> Option<Change<T>> {
        let next = self.pending.get(key)?;
        match self.committed.insert(*key, next.clone()) {
            None => Some(Change::Added(next.clone())),
            Some(previous) if previous != *next => Some(Change::Changed(next.clone())),
            Some(_) => None,
        }
    }

    pub(crate) fn commit_all(&mut self) -> Vec<Change<T>> {
        let keys: Vec<K> = self.pending.keys().copied().collect();
        keys.iter().filter_map(|key| self.commit(key)).collect()
    }

    /// Forgets the key. `true` when a reader had seen it, so its removal is news.
    pub(crate) fn remove(&mut self, key: &K) -> bool {
        self.pending.remove(key);
        self.committed.remove(key).is_some()
    }

    pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
        self.committed.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn states(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn cosmic_state_array_decodes_known_values() {
        let state = WindowState::from_cosmic(&states(&[2, 1]));
        assert_eq!(
            state,
            WindowState {
                activated: true,
                minimized: true,
                ..WindowState::default()
            }
        );
        let all = WindowState::from_cosmic(&states(&[0, 3]));
        assert!(all.maximized && all.fullscreen && !all.activated);
    }

    #[test]
    fn cosmic_state_array_ignores_unknown_values_and_a_partial_tail() {
        let mut bytes = states(&[4, 99, 2]);
        bytes.extend_from_slice(&[1, 0]);
        assert_eq!(
            WindowState::from_cosmic(&bytes),
            WindowState {
                activated: true,
                ..WindowState::default()
            }
        );
        assert_eq!(WindowState::from_cosmic(&[]), WindowState::default());
    }

    #[test]
    fn window_state_from_athanor_flags() {
        assert_eq!(WindowState::from_athanor(0), WindowState::default());
        let activated = WindowState {
            activated: true,
            ..WindowState::default()
        };
        let minimized = WindowState {
            minimized: true,
            ..WindowState::default()
        };
        assert_eq!(WindowState::from_athanor(1), activated);
        assert_eq!(WindowState::from_athanor(2), minimized);
        assert_eq!(
            WindowState::from_athanor(3),
            WindowState {
                activated: true,
                minimized: true,
                ..WindowState::default()
            }
        );
        let fullscreen = WindowState {
            fullscreen: true,
            ..WindowState::default()
        };
        assert_eq!(WindowState::from_athanor(4), fullscreen);
        assert_eq!(WindowState::from_athanor(8), WindowState::default());
    }

    #[test]
    fn a_commit_reports_added_then_changed_then_nothing() {
        let mut table: Table<u64, String> = Table::default();
        table.insert(1, "a".into());
        assert_eq!(table.values().count(), 0, "nothing is visible before done");
        assert_eq!(table.commit(&1), Some(Change::Added("a".into())));
        assert_eq!(table.commit(&1), None);
        if let Some(value) = table.pending(&1) {
            value.push('b');
        }
        assert_eq!(table.values().next().map(String::as_str), Some("a"));
        assert_eq!(table.commit(&1), Some(Change::Changed("ab".into())));
        assert_eq!(table.values().count(), 1);
    }

    #[test]
    fn commit_all_reports_only_what_changed() {
        let mut table: Table<u64, u32> = Table::default();
        table.insert(1, 10);
        table.insert(2, 20);
        assert_eq!(table.commit_all().len(), 2);
        for value in table.pending_values() {
            *value = 10;
        }
        assert_eq!(table.commit_all(), vec![Change::Changed(10)]);
    }

    #[test]
    fn removing_a_key_never_committed_is_not_news() {
        let mut table: Table<u64, u32> = Table::default();
        table.insert(1, 10);
        assert!(!table.remove(&1));
        table.insert(2, 20);
        table.commit(&2);
        assert!(table.remove(&2));
        assert!(table.pending(&2).is_none());
        assert_eq!(table.commit(&2), None);
    }
}
