//! The windows and workspaces of each output as the overview shows them (doc_overview.md OV5,
//! OV3 as amended on 2026-10-31): one strip per output, its workspaces in the compositor's
//! order, and on each workspace its windows as cards. Built from the compositor client's
//! `Window` and `Workspace`, and generic over their ids, which only the client makes, so that
//! every rule is tested without a compositor. Default workspace mode only: each output shows
//! its own group (maintainer decision, 2026-12-09).

use std::collections::BTreeMap;

use athanor_sulphur_client as client;
use athanor_sulphur_client::Rect;

/// Where a window without geometry is placed: at the output's origin, at 640 by 400 logical
/// pixels. Geometry comes from the workspace-window object of `Client::workspace_controls`
/// (maintainer decision, 2026-12-09), and a window seen before that object answers has none.
pub const NO_GEOMETRY: Rect = Rect {
    x: 0,
    y: 0,
    width: 640,
    height: 400,
};

/// A window as the model reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window<W, S> {
    /// The window's id.
    pub id: W,
    /// The application's id.
    pub app_id: String,
    /// The title, as the compositor reports it.
    pub title: String,
    /// Minimised.
    pub minimised: bool,
    /// Fullscreen.
    pub fullscreen: bool,
    /// The workspaces it is on, several for a sticky window.
    pub workspaces: Vec<S>,
    /// Its place on each output it overlaps, by connector.
    pub geometry: Vec<(String, Rect)>,
}

impl From<&client::Window> for Window<client::WindowId, client::WorkspaceId> {
    fn from(window: &client::Window) -> Self {
        Window {
            id: window.id,
            app_id: window.app_id.clone(),
            title: window.title.clone(),
            minimised: window.state.minimized,
            fullscreen: window.state.fullscreen,
            workspaces: window.workspaces.clone(),
            geometry: window.geometry.clone(),
        }
    }
}

/// A workspace as the model reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace<S> {
    /// The workspace's id, which orders workspaces by creation.
    pub id: S,
    /// The connector of its group's output; a workspace without one is on no strip.
    pub output: Option<String>,
    /// Its place in its group, from ext-workspace-v1.
    pub coordinates: Vec<u32>,
    /// The output's active workspace.
    pub active: bool,
    /// Kept when its last window leaves it.
    pub pinned: bool,
    /// What the compositor allows on it.
    pub capabilities: client::WorkspaceCapabilities,
}

impl From<&client::Workspace> for Workspace<client::WorkspaceId> {
    fn from(workspace: &client::Workspace) -> Self {
        Workspace {
            id: workspace.id,
            output: workspace.output.clone(),
            coordinates: workspace.coordinates.clone(),
            active: workspace.active,
            pinned: workspace.pinned,
            capabilities: workspace.capabilities,
        }
    }
}

/// The direction the strip runs, and in which the compositor switches workspaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Along the top edge.
    Horizontal,
    /// Down the start edge.
    Vertical,
}

/// A window on one workspace of one output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card<W> {
    /// The window's id.
    pub window: W,
    /// The application's id.
    pub app_id: String,
    /// The title, cleaned ([`crate::title`]).
    pub title: String,
    /// Its place on this output, else on the first output it overlaps, else [`NO_GEOMETRY`].
    pub rect: Rect,
    /// Minimised: it comes after every other card.
    pub minimised: bool,
    /// Fullscreen, which empties the hot corner's input region (OV14).
    pub fullscreen: bool,
}

/// A workspace of a strip, with its cards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space<W, S> {
    /// The workspace's id.
    pub id: S,
    /// The output's active workspace.
    pub active: bool,
    /// Kept when emptied: the miniature shows a pin.
    pub pinned: bool,
    /// The workspace menu offers to keep it or let it go.
    pub can_pin: bool,
    /// It can be dragged to another place in the strip.
    pub can_reorder: bool,
    /// Its windows, minimised ones last.
    pub cards: Vec<Card<W>>,
}

/// One output's workspaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip<W, S> {
    /// The output's connector.
    pub output: String,
    /// The axis along which the group's coordinates differ.
    pub axis: Axis,
    /// By coordinates, then by creation; the empty last one included (OV5).
    pub workspaces: Vec<Space<W, S>>,
}

/// The strips of every output, by connector.
pub fn strips<W: Copy + Eq, S: Copy + Ord>(
    windows: &[Window<W, S>],
    workspaces: &[Workspace<S>],
) -> Vec<Strip<W, S>> {
    let mut groups: BTreeMap<&str, Vec<&Workspace<S>>> = BTreeMap::new();
    for workspace in workspaces {
        if let Some(output) = &workspace.output {
            groups.entry(output).or_default().push(workspace);
        }
    }
    groups
        .into_iter()
        .map(|(output, mut group)| {
            group.sort_by(|a, b| (&a.coordinates, a.id).cmp(&(&b.coordinates, b.id)));
            Strip {
                output: output.to_owned(),
                axis: axis(&group),
                workspaces: group
                    .into_iter()
                    .map(|workspace| space(output, workspace, windows))
                    .collect(),
            }
        })
        .collect()
}

/// The first coordinate in which the group's workspaces differ: the second is vertical, and a
/// group whose workspaces never differ, one workspace among them, runs horizontally.
fn axis<S>(group: &[&Workspace<S>]) -> Axis {
    let differs = |i: usize| {
        let mut values = group.iter().map(|w| w.coordinates.get(i));
        let first = values.next().flatten();
        values.any(|v| v != first)
    };
    if !differs(0) && differs(1) {
        Axis::Vertical
    } else {
        Axis::Horizontal
    }
}

fn space<W: Copy + Eq, S: Copy + Eq>(
    output: &str,
    workspace: &Workspace<S>,
    windows: &[Window<W, S>],
) -> Space<W, S> {
    let (mut cards, minimised): (Vec<_>, Vec<_>) = windows
        .iter()
        .filter(|window| window.workspaces.contains(&workspace.id))
        .map(|window| card(output, window))
        .partition(|card| !card.minimised);
    cards.extend(minimised);
    Space {
        id: workspace.id,
        active: workspace.active,
        pinned: workspace.pinned,
        can_pin: workspace.capabilities.pin,
        can_reorder: workspace.capabilities.reorder,
        cards,
    }
}

fn card<W: Copy, S>(output: &str, window: &Window<W, S>) -> Card<W> {
    let rect = window
        .geometry
        .iter()
        .find(|(on, _)| on == output)
        .or_else(|| window.geometry.first())
        .map_or(NO_GEOMETRY, |&(_, rect)| rect);
    Card {
        window: window.id,
        app_id: window.app_id.clone(),
        title: crate::title(&window.title),
        rect,
        minimised: window.minimised,
        fullscreen: window.fullscreen,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn window(id: u32, on: &[u32]) -> Window<u32, u32> {
        Window {
            id,
            app_id: format!("app{id}"),
            title: format!("Window {id}"),
            minimised: false,
            fullscreen: false,
            workspaces: on.to_vec(),
            geometry: vec![(
                "DP-1".into(),
                Rect {
                    x: 0,
                    y: 0,
                    width: 800,
                    height: 600,
                },
            )],
        }
    }

    pub(crate) fn workspace(id: u32, coordinates: &[u32]) -> Workspace<u32> {
        Workspace {
            id,
            output: Some("DP-1".into()),
            coordinates: coordinates.to_vec(),
            active: false,
            pinned: false,
            capabilities: client::WorkspaceCapabilities {
                activate: true,
                pin: true,
                reorder: true,
            },
        }
    }

    fn ids(strip: &Strip<u32, u32>) -> Vec<u32> {
        strip.workspaces.iter().map(|w| w.id).collect()
    }

    #[test]
    fn the_strip_follows_coordinates_then_creation_order() {
        let workspaces = [
            workspace(4, &[1]),
            workspace(1, &[2]),
            workspace(3, &[0]),
            workspace(2, &[1]),
        ];
        let strips = strips::<u32, u32>(&[], &workspaces);
        assert_eq!(strips.len(), 1);
        assert_eq!(ids(&strips[0]), [3, 2, 4, 1]);
    }

    #[test]
    fn each_output_has_its_own_strip() {
        let mut other = workspace(2, &[0]);
        other.output = Some("HDMI-A-1".into());
        let mut nowhere = workspace(3, &[0]);
        nowhere.output = None;
        let strips = strips::<u32, u32>(&[], &[workspace(1, &[0]), other, nowhere]);
        let outputs: Vec<_> = strips.iter().map(|s| s.output.as_str()).collect();
        assert_eq!(outputs, ["DP-1", "HDMI-A-1"]);
    }

    #[test]
    fn the_axis_is_where_coordinates_differ() {
        let row = [workspace(1, &[0, 0]), workspace(2, &[1, 0])];
        let column = [workspace(1, &[0, 0]), workspace(2, &[0, 1])];
        let alone = [workspace(1, &[0, 0])];
        assert_eq!(strips::<u32, u32>(&[], &row)[0].axis, Axis::Horizontal);
        assert_eq!(strips::<u32, u32>(&[], &column)[0].axis, Axis::Vertical);
        assert_eq!(strips::<u32, u32>(&[], &alone)[0].axis, Axis::Horizontal);
        assert_eq!(
            strips::<u32, u32>(&[], &[workspace(1, &[]), workspace(2, &[])])[0].axis,
            Axis::Horizontal,
            "no coordinates"
        );
    }

    #[test]
    fn a_sticky_window_is_on_each_of_its_workspaces() {
        let strips = strips(
            &[window(7, &[1, 2])],
            &[workspace(1, &[0]), workspace(2, &[1])],
        );
        for space in &strips[0].workspaces {
            assert_eq!(
                space.cards.iter().map(|c| c.window).collect::<Vec<_>>(),
                [7]
            );
        }
    }

    #[test]
    fn minimised_windows_come_last() {
        let mut first = window(1, &[1]);
        first.minimised = true;
        let strips = strips(
            &[first, window(2, &[1]), window(3, &[1])],
            &[workspace(1, &[0])],
        );
        let cards: Vec<_> = strips[0].workspaces[0]
            .cards
            .iter()
            .map(|c| (c.window, c.minimised))
            .collect();
        assert_eq!(cards, [(2, false), (3, false), (1, true)]);
    }

    #[test]
    fn geometry_comes_from_the_workspace_window_object() {
        let mut two = window(1, &[1]);
        let elsewhere = Rect {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        };
        let here = Rect {
            x: 50,
            y: 60,
            width: 400,
            height: 300,
        };
        two.geometry = vec![("HDMI-A-1".into(), elsewhere), ("DP-1".into(), here)];
        let mut abroad = window(2, &[1]);
        abroad.geometry = vec![("HDMI-A-1".into(), elsewhere)];
        let mut none = window(3, &[1]);
        none.geometry.clear();
        let strips = strips(&[two, abroad, none], &[workspace(1, &[0])]);
        let rects: Vec<_> = strips[0].workspaces[0]
            .cards
            .iter()
            .map(|c| c.rect)
            .collect();
        assert_eq!(rects, [here, elsewhere, NO_GEOMETRY]);
    }

    #[test]
    fn the_empty_last_workspace_is_kept() {
        let strips = strips(
            &[window(1, &[1])],
            &[workspace(1, &[0]), workspace(2, &[1])],
        );
        assert_eq!(ids(&strips[0]), [1, 2]);
        assert!(strips[0].workspaces[1].cards.is_empty());
    }

    #[test]
    fn a_workspace_that_does_not_allow_pin_or_reorder_offers_neither() {
        let mut fixed = workspace(1, &[0]);
        fixed.capabilities = client::WorkspaceCapabilities {
            activate: true,
            pin: false,
            reorder: false,
        };
        let strips = strips::<u32, u32>(&[], &[fixed, workspace(2, &[1])]);
        let offered: Vec<_> = strips[0]
            .workspaces
            .iter()
            .map(|w| (w.can_pin, w.can_reorder))
            .collect();
        assert_eq!(offered, [(false, false), (true, true)]);
    }

    #[test]
    fn a_card_title_is_cleaned() {
        let mut odd = window(1, &[1]);
        odd.title = "a\u{202e}b".into();
        let strips = strips(&[odd], &[workspace(1, &[0])]);
        assert_eq!(strips[0].workspaces[0].cards[0].title, "ab");
    }
}
