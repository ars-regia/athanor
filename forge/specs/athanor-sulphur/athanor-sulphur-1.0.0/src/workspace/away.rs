//! The workspaces of an output that leaves, and their return (doc_own_stack.md OS14, #2156). An
//! output that goes, unplugged, asleep on DisplayPort, which reports standby as an unplug, or
//! disabled, hands its workspaces whole to the first output left: they join its list before its
//! empty last one, unshown, each with its windows, its tiling and its pin, and its empty last one
//! stays behind unless pinned. With no output left they wait for the next one. A monitor of the
//! same identity (ADR-0159) that comes back in the session takes back those still kept, in their
//! order then, the one it showed shown, and each window at the place it had on it unless the user
//! moved it meanwhile. Nothing is kept on disk, and a workspace emptied while away goes as any
//! other does.

use super::{on, Strip, WorkspaceId};
use crate::dnd::moved;
use crate::output_state::{returning, Identity};
use crate::state::State;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::{Logical, Point};
use std::cell::Cell;

/// The workspaces of an output that left, by the monitor that showed them.
pub struct Away {
    identity: Identity,
    connector: String,
    /// Its workspaces that left with it, in their order on it.
    ids: Vec<WorkspaceId>,
    /// The one it showed, `None` when it showed its empty last one, which stayed behind.
    shown: Option<WorkspaceId>,
    /// The one the first output showed when they joined it, shown there again if that output
    /// shows one of them when they go back.
    host_shown: Option<WorkspaceId>,
}

/// Where a window that left with its output comes back: its place relative to that output's top
/// left, and the place it was carried to, until the user moves it (`forget_away_place`, or a move
/// that leaves it elsewhere than it was carried to, `away_place`).
#[derive(Default)]
struct AwayPlace(Cell<Option<(Place, Place)>>);

/// A place in the space.
type Place = Point<i32, Logical>;

/// The place `window`, out of the space at `at`, keeps for its return, unless a drag or a resize
/// left it elsewhere than it was carried to.
fn away_place(window: &Window, at: Point<i32, Logical>) -> Option<Point<i32, Logical>> {
    window
        .user_data()
        .get::<AwayPlace>()
        .and_then(|kept| kept.0.get())
        .filter(|(_, carried)| *carried == at)
        .map(|(place, _)| place)
}

/// Keeps `place` for `window`'s return, while it stays at `carried`.
fn keep_away_place(window: &Window, place: Point<i32, Logical>, carried: Point<i32, Logical>) {
    window
        .user_data()
        .get_or_insert(AwayPlace::default)
        .0
        .set(Some((place, carried)));
}

/// Forgets where `window` comes back: the user moved it, to another place or another workspace,
/// and it comes back where it is then.
pub(crate) fn forget_away_place(window: &Window) {
    if let Some(kept) = window.user_data().get::<AwayPlace>() {
        kept.0.set(None);
    }
}

/// `at` relative to `origin`.
fn offset(at: Point<i32, Logical>, origin: Point<i32, Logical>) -> Point<i32, Logical> {
    Point::from((at.x.saturating_sub(origin.x), at.y.saturating_sub(origin.y)))
}

impl State {
    /// `output` leaves (`State::remove_output`, while it is still in the space): its workspaces
    /// join the first other output's before its empty last one, or wait for the next output.
    pub(crate) fn send_workspaces_away(&mut self, output: &Output) {
        let (Some(index), Some(origin)) = (
            self.workspaces
                .iter()
                .position(|strip| strip.output == *output),
            self.space.output_geometry(output).map(|area| area.loc),
        ) else {
            return;
        };
        let strip = self.workspaces.remove(index);
        let mut shown = strip.active_id();
        let mut ids = strip.list;
        let used: Vec<WorkspaceId> = self.windows().filter_map(on).collect();
        if ids
            .last()
            .is_some_and(|last| !used.contains(last) && !self.pinned.contains(last))
            // The empty last one stays behind; if it was shown, an empty one is shown at the return.
            && ids.pop() == shown
        {
            shown = None;
        }
        if ids.is_empty() {
            return;
        }
        let leaving: Vec<Window> = self
            .space
            .elements()
            .filter(|window| on(window).is_some_and(|id| ids.contains(&id)))
            .cloned()
            .collect();
        self.park(&leaving);
        for (window, at) in self.parked.iter().chain(&self.minimised) {
            if on(window).is_some_and(|id| ids.contains(&id)) && away_place(window, *at).is_none() {
                keep_away_place(window, offset(*at, origin), *at);
            }
        }
        // Workspaces that came from another output keep their own monitor.
        let own: Vec<WorkspaceId> = ids
            .iter()
            .copied()
            .filter(|id| !self.away.iter().any(|away| away.ids.contains(id)))
            .collect();
        let host = self.workspaces.first().map(|strip| strip.output.clone());
        if !own.is_empty() {
            self.away.push(Away {
                identity: Identity::of(output),
                connector: output.name(),
                ids: own,
                shown,
                host_shown: self.workspaces.first().and_then(Strip::active_id),
            });
        }
        let to = host.and_then(|host| self.space.output_geometry(&host));
        match (self.workspaces.first_mut(), to) {
            (Some(host), Some(to)) => {
                let last = host.list.len().saturating_sub(1);
                if host.active >= last {
                    host.active = host.active.saturating_add(ids.len());
                }
                host.list.splice(last..last, ids.iter().copied());
                self.carry_places(&ids, |_| Some(origin), to.loc);
            }
            _ => self.waiting.extend(ids),
        }
        self.focus_shown();
    }

    /// The workspaces of `output`, new in the space: those of its monitor still kept, in their
    /// order now, the one it showed shown, then an empty one; and with them, for the only output,
    /// the workspaces that waited for one.
    pub(super) fn arrive(&mut self, output: &Output) {
        let Some(to) = self.space.output_geometry(output).map(|area| area.loc) else {
            return;
        };
        let keys: Vec<(&Identity, &str)> = self
            .away
            .iter()
            .map(|away| (&away.identity, away.connector.as_str()))
            .collect();
        let back = returning(&keys, &Identity::of(output), &output.name())
            .map(|index| self.away.remove(index));
        let mut list: Vec<WorkspaceId> = Vec::new();
        if let Some(away) = &back {
            list = self
                .workspaces
                .iter()
                .flat_map(|strip| strip.list.iter())
                .chain(&self.waiting)
                .copied()
                .filter(|id| away.ids.contains(id))
                .collect();
        }
        let returned = list.len();
        if self.workspaces.is_empty() {
            let waited: Vec<WorkspaceId> = self
                .waiting
                .iter()
                .copied()
                .filter(|id| !list.contains(id))
                .collect();
            list.extend(waited);
        }
        let origins: Vec<(WorkspaceId, Option<Point<i32, Logical>>)> = list
            .iter()
            .map(|id| {
                let area = self
                    .output_of_workspace(*id)
                    .and_then(|output| self.space.output_geometry(&output));
                (*id, area.map(|area| area.loc))
            })
            .collect();
        let leaving: Vec<Window> = self
            .space
            .elements()
            .filter(|window| on(window).is_some_and(|id| list.contains(&id)))
            .cloned()
            .collect();
        self.park(&leaving);
        self.carry_places(
            &list,
            |id| {
                origins
                    .iter()
                    .find(|(kept, _)| *kept == id)
                    .and_then(|(_, origin)| *origin)
            },
            to,
        );
        // Home again, a window forgets where it came back to.
        for window in self.windows() {
            if on(window).is_some_and(|id| list.iter().take(returned).any(|kept| *kept == id)) {
                forget_away_place(window);
            }
        }
        let host_shown = back.as_ref().and_then(|away| away.host_shown);
        let mut shows = Vec::new();
        for strip in &mut self.workspaces {
            let was = strip.active_id();
            strip.list.retain(|id| !list.contains(id));
            let now = was.filter(|id| strip.list.contains(id)).or_else(|| {
                host_shown
                    .filter(|id| strip.list.contains(id))
                    .or_else(|| strip.list.first().copied())
            });
            strip.active = now
                .and_then(|now| strip.list.iter().position(|id| *id == now))
                .unwrap_or(0);
            if now != was {
                shows.extend(now);
            }
        }
        self.waiting.retain(|id| !list.contains(id));
        let active = match back.map(|away| away.shown) {
            // It showed its empty last one: the new one, pushed next.
            Some(None) => list.len(),
            Some(Some(shown)) => list.iter().position(|id| *id == shown).unwrap_or(0),
            None => 0,
        };
        self.next_workspace += 1;
        list.push(WorkspaceId(self.next_workspace));
        shows.extend(list.get(active).copied());
        self.workspaces.push(Strip {
            output: output.clone(),
            list,
            active,
        });
        self.unpark(|window| on(window).is_some_and(|id| shows.contains(&id)));
        self.focus_shown();
    }

    /// Moves the places of the windows of `ids`, out of the space, onto the output at `to`: each
    /// to the place it keeps (`AwayPlace`), else to where it was on its workspace's output, whose
    /// top left `from` gives; one with neither keeps its place. A move on its way goes with it.
    fn carry_places(
        &mut self,
        ids: &[WorkspaceId],
        from: impl Fn(WorkspaceId) -> Option<Point<i32, Logical>>,
        to: Point<i32, Logical>,
    ) {
        for (window, at) in self.parked.iter_mut().chain(self.minimised.iter_mut()) {
            let Some(id) = on(window).filter(|id| ids.contains(id)) else {
                continue;
            };
            let kept = away_place(window, *at);
            let place = kept.or_else(|| from(id).map(|from| offset(*at, from)));
            if let Some(place) = place {
                let was = std::mem::replace(at, moved(to, place));
                crate::state::carry(window, offset(*at, was));
            }
            if let Some(kept) = kept {
                keep_away_place(window, kept, *at);
            }
        }
    }

    /// The keyboard leaves a window taken out of the space for the top window shown.
    fn focus_shown(&mut self) {
        if self
            .focused_window()
            .is_some_and(|window| self.is_parked(&window))
        {
            self.focus_top();
        }
    }

    /// Forgets the workspaces gone while away, and a monitor none of whose workspaces is left.
    pub(super) fn prune_away(&mut self) {
        let workspaces = &self.workspaces;
        let waiting = &self.waiting;
        let kept = |id: &WorkspaceId| {
            waiting.contains(id) || workspaces.iter().any(|strip| strip.list.contains(id))
        };
        self.away.retain_mut(|away| {
            away.ids.retain(kept);
            !away.ids.is_empty()
        });
    }
}
