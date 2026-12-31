//! OS14 and #2156: an output that leaves hands its workspaces whole to the first output left,
//! unshown, and a monitor of the same identity that comes back in the session takes them back,
//! with each window where it was; the outputs close the gap one leaves, and a set of outputs
//! takes back the arrangement it had in the session. An unplug here is what `udev.rs`'s
//! `disconnected` does, and a return builds a new `Output`, as `connected` does.

use super::*;
use crate::workspace::WorkspaceId;
use smithay::desktop::{PopupManager, Window};
use smithay::output::Output;
use smithay::utils::{Rectangle, Transform};

/// The workspaces B1 builds on the second output, and their windows.
struct Scene {
    local: Local,
    first: Output,
    second: Output,
    /// Shown, with `floating`.
    w1: WorkspaceId,
    /// Tiled, with `tiles`.
    w2: WorkspaceId,
    /// Pinned and empty.
    w3: WorkspaceId,
    floating: [Window; 2],
    floating_surfaces: [Other; 2],
    tiles: [Window; 2],
    tile_surfaces: [Other; 2],
    /// Each window's place relative to the second output's top left, W2 shown for its tiles.
    places: Vec<(Window, Point<i32, Logical>)>,
}

/// `window`'s place relative to `output`'s top left, while shown.
fn place_on(run: &Running, window: &Window, output: &Output) -> Point<i32, Logical> {
    let at = run.state.space.element_location(window).expect("shown");
    let origin = run.state.space.output_geometry(output).expect("placed").loc;
    at - origin
}

/// The second output with W1 shown (two floating windows, a popup open on the second), W2
/// tiled with two tiles and W3 pinned and empty, last.
fn scene(run: &mut Running) -> Scene {
    let mut local = Local::connect(run, None);
    let (first, second) = (output_at(run, 0), output_at(run, 1));
    let area = run.state.space.output_geometry(&second).expect("placed");
    let mut window = |run: &mut Running, title: &str| {
        let other = local.another(run, title);
        let window = local.server_window(run, &other.surface);
        (other, window)
    };
    let (a_surface, a) = window(run, "a");
    let (b_surface, b) = window(run, "b");
    let (t1_surface, t1) = window(run, "t1");
    let (t2_surface, t2) = window(run, "t2");
    for (window, by) in [
        (&a, (10, 20)),
        (&b, (300, 200)),
        (&t1, (0, 0)),
        (&t2, (0, 0)),
    ] {
        run.state.space.relocate_element(window, area.loc);
        run.state.settle(window);
        run.state
            .space
            .relocate_element(window, area.loc + Point::from(by));
    }
    let w1 = workspaces_of(run, 1)[0];
    let w2 = workspaces_of(run, 1)[1];
    for tile in [&t1, &t2] {
        assert!(run.state.move_window_to(tile, w2));
    }
    run.state.set_tiling(w2, true);
    let w3 = workspaces_of(run, 1)[2];
    run.state.pinned.push(w3);
    run.state.workspaces_changed();
    assert_eq!(
        workspaces_of(run, 1),
        [w1, w2, w3],
        "W3, pinned, is kept last"
    );
    assert!(run.state.activate_workspace(w2));
    let mut places: Vec<_> = [&t1, &t2]
        .into_iter()
        .map(|tile| (tile.clone(), place_on(run, tile, &second)))
        .collect();
    assert!(run.state.activate_workspace(w1));
    places.extend(
        [&a, &b]
            .into_iter()
            .map(|window| (window.clone(), place_on(run, window, &second))),
    );
    grabbing_popup(&mut local, run, &b_surface.xdg);
    assert!(popups_of(&b), "the popup is open");
    let floating_surfaces = [a_surface, b_surface];
    Scene {
        local,
        first,
        second,
        w1,
        w2,
        w3,
        floating: [a, b],
        floating_surfaces,
        tiles: [t1, t2],
        tile_surfaces: [t1_surface, t2_surface],
        places,
    }
}

/// `other`, `window`'s client surface, answers the last configure of `window`: acked, with a
/// buffer of the size it gives, so that the place that waits on the commit is taken.
fn answer(local: &mut Local, run: &mut Running, other: &Other, window: &Window) {
    local.roundtrip(run);
    let id = other.xdg.id();
    let serial = local
        .client
        .configures
        .iter()
        .rev()
        .find(|(of, _)| *of == id)
        .map(|(_, serial)| *serial)
        .expect("a configure");
    let size = window
        .toplevel()
        .expect("a toplevel")
        .with_pending_state(|state| state.size)
        .expect("a configured size");
    other.xdg.ack_configure(serial);
    let shm: wl_shm::WlShm = local.bind(1);
    let (buffer, _) = local.buffer(&shm, size.w, size.h, [0, 0, 0, 255]);
    other.surface.attach(Some(&buffer), 0, 0);
    other.surface.commit();
    local.roundtrip(run);
}

/// Whether `window` has a popup open.
fn popups_of(window: &Window) -> bool {
    let toplevel = window.toplevel().expect("a toplevel");
    PopupManager::popups_for_surface(toplevel.wl_surface())
        .next()
        .is_some()
}

/// The monitor of `output` unplugged, as `disconnected` takes it out.
pub(super) fn unplug(run: &mut Running, output: &Output) {
    run.state.remove_output(output);
    crate::state::withdraw_output(&run.state, output);
}

/// A monitor plugged in on `name`, `width` by `height` at `scale`, a new output as `connected`
/// makes it, followed by the record of the new set as the scan ends.
fn plug(run: &mut Running, name: &str, (width, height, scale): (i32, i32, f64)) -> Output {
    let output = crate::state::new_output(
        &run.state.display_handle,
        name,
        "Headless",
        (width, height).into(),
        60_000,
        Transform::Normal,
        scale,
    );
    run.state.map_output(&output);
    run.state.restore_outputs();
    output
}

/// The second output's monitor plugged in again.
pub(super) fn plug_second(run: &mut Running) -> Output {
    plug(
        run,
        "headless-1",
        (OUTPUTS[1].width, OUTPUTS[1].height, OUTPUTS[1].scale),
    )
}

fn geometry(run: &Running, output: &Output) -> Rectangle<i32, Logical> {
    run.state.space.output_geometry(output).expect("placed")
}

/// B1: the second output's workspaces join the first's before its empty last one, unshown,
/// each with its windows, its tiling and its pin; the popup of a window that left is dismissed;
/// a client hears each workspace leave the gone group and come in the first, then the group go.
#[test]
fn an_unplugged_outputs_workspaces_join_the_first() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    let host_before = run.state.workspaces(&scene.first).to_vec();
    let shown_before = run.state.active_workspace(&scene.first);
    let leaving = run.state.workspaces(&scene.second).len();
    let (mut client, _manager) = workspace_client(&mut run);
    client.client.workspace_log.clear();

    unplug(&mut run, &scene.second);
    client.roundtrip(&mut run);
    let mut expected = host_before.clone();
    let last = expected.pop().expect("an empty last workspace");
    expected.extend([scene.w1, scene.w2, scene.w3, last]);
    assert_eq!(run.state.workspaces(&scene.first), expected);
    assert_eq!(run.state.active_workspace(&scene.first), shown_before);
    for window in &scene.floating {
        assert_eq!(run.state.workspace_of(window), Some(scene.w1));
        assert!(run.state.is_parked(window), "out of the space");
    }
    for tile in &scene.tiles {
        assert_eq!(run.state.workspace_of(tile), Some(scene.w2));
        assert!(run.state.is_tile(tile), "still a tile");
    }
    assert!(run.state.is_tiled(scene.w2));
    assert!(run.state.pinned.contains(&scene.w3), "still pinned");
    assert!(!popups_of(&scene.floating[1]), "the popup is dismissed");
    let mut heard = ["workspace_leave", "removed"].repeat(leaving);
    heard.extend(["group removed", "done"]);
    assert_eq!(client.client.workspace_log, heard);
    assert_eq!(
        super::heard(&client.client, 0).len(),
        run.state.workspaces(&scene.first).len(),
        "the first group has every workspace"
    );

    assert!(run.state.activate_workspace(scene.w1));
    let within = geometry(&run, &scene.first);
    for window in &scene.floating {
        let shown = run.state.space.element_geometry(window).expect("shown");
        assert!(within.contains_rect(shown), "inside the first output");
    }
    run.stop();
}

/// C1: the monitor comes back: its workspaces go back to it in their order, W1 shown, each
/// floating window where it was, W2's tiles as they were, W3 pinned; the first output is as it
/// was before the unplug.
#[test]
fn a_returning_monitor_takes_back_its_workspaces() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    let host_before = run.state.workspaces(&scene.first).to_vec();
    let shown_before = run.state.active_workspace(&scene.first);
    unplug(&mut run, &scene.second);
    let (mut client, _manager) = workspace_client(&mut run);

    let back = plug_second(&mut run);
    client.roundtrip(&mut run);
    let list = run.state.workspaces(&back).to_vec();
    assert_eq!(list[..3], [scene.w1, scene.w2, scene.w3]);
    assert_eq!(list.len(), 4, "then one empty workspace");
    assert_eq!(run.state.active_workspace(&back), Some(scene.w1));
    assert_eq!(run.state.workspaces(&scene.first), host_before);
    assert_eq!(run.state.active_workspace(&scene.first), shown_before);
    assert!(run.state.pinned.contains(&scene.w3));
    for (window, place) in &scene.places[2..] {
        assert_eq!(place_on(&run, window, &back), *place, "where it was");
    }
    assert!(run.state.activate_workspace(scene.w2));
    for (tile, place) in &scene.places[..2] {
        assert!(run.state.is_tile(tile));
        assert_eq!(place_on(&run, tile, &back), *place, "the same tile");
    }
    let group = client.client.groups.len() - 1;
    assert_eq!(super::heard(&client.client, group).len(), list.len());
    run.stop();
}

/// C2: with a state file whose record of the two monitors puts the second on the left, the
/// returning monitor is placed there after `map_output` put it on the right, and its windows
/// keep their place relative to it, not to the space.
#[test]
fn a_monitor_returning_on_the_left_keeps_its_windows_places() {
    let file = std::env::temp_dir().join(format!(
        "sulphur-return-left-{}/athanor-sulphur/outputs",
        std::process::id()
    ));
    let _stale = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
    let mut run = Running::start(None);
    run.state.output_management.store.path = Some(file.clone());
    run.state.restore_outputs();
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let left = (OUTPUTS[1].width as f64 / OUTPUTS[1].scale).round() as i32;
    let placed = control_center.configure_each(&mut run, &manager, serial, |config, seen, qh| {
        let head = config.enable_head(&seen.head, qh, ());
        let x = if seen.name == "headless-1" { 0 } else { left };
        head.set_position(x, 0);
    });
    assert_eq!(placed, "succeeded");
    let scene = scene(&mut run);
    unplug(&mut run, &scene.second);
    run.state.restore_outputs();
    let back = plug_second(&mut run);
    assert_eq!(
        geometry(&run, &back).loc,
        Point::from((0, 0)),
        "on the left"
    );
    assert_eq!(geometry(&run, &scene.first).loc, Point::from((left, 0)));
    for (window, place) in &scene.places[2..] {
        assert_eq!(place_on(&run, window, &back), *place, "where it was on it");
    }
    run.stop();
    let _done = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
}

/// C3: what the user changed while the monitor was away stays: a window moved to the first
/// output's own workspace stays there, a window moved into W1 goes with it, a closed tile is
/// gone, a window moved on the first output comes back at its new place, an unpinned emptied
/// workspace is not made again, and the first output shows its own workspace again.
#[test]
fn changes_made_while_away_are_kept() {
    let mut run = Running::start(None);
    let mut scene = scene(&mut run);
    let host_shown = run.state.active_workspace(&scene.first).expect("shown");
    let (fixture, _) = fixture_window(&run);
    unplug(&mut run, &scene.second);

    let [a, b] = scene.floating.clone();
    assert!(run.state.move_window_to(&a, host_shown));
    assert!(run.state.move_window_to(&fixture, scene.w1));
    let closed = &scene.tile_surfaces[1];
    closed.toplevel.destroy();
    closed.xdg.destroy();
    closed.surface.destroy();
    scene.local.roundtrip(&mut run);
    run.state.pinned.retain(|id| *id != scene.w3);
    run.state.workspaces_changed();
    assert!(run.state.activate_workspace(scene.w1));
    let origin = geometry(&run, &scene.first).loc;
    run.state
        .space
        .relocate_element(&b, origin + Point::from((50, 60)));
    run.state.settle(&b);

    let back = plug_second(&mut run);
    assert_eq!(run.state.workspace_of(&a), Some(host_shown), "stays");
    assert_eq!(
        run.state.workspace_of(&fixture),
        Some(scene.w1),
        "went with W1"
    );
    assert_eq!(run.state.output_of_workspace(scene.w1), Some(back.clone()));
    let list = run.state.workspaces(&back).to_vec();
    assert_eq!(list[..2], [scene.w1, scene.w2]);
    assert_eq!(list.len(), 3, "W3 went while away");
    assert_eq!(
        place_on(&run, &b, &back),
        Point::from((50, 60)),
        "its new place"
    );
    assert_eq!(
        run.state.active_workspace(&scene.first),
        Some(host_shown),
        "the first output shows its own again"
    );
    assert!(run.state.activate_workspace(scene.w2));
    assert!(run.state.is_tile(&scene.tiles[0]), "one tile left");
    run.stop();
}

/// D1: with no output left the workspaces wait; the second's monitor, back first, takes its
/// own, shown as before, and the first's; the first's, back, takes its own.
#[test]
fn with_no_output_left_the_workspaces_wait() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    let own = run.state.workspaces(&scene.first)[0];
    unplug(&mut run, &scene.second);
    unplug(&mut run, &scene.first);
    assert_eq!(run.state.space.outputs().count(), 0);

    let second = plug_second(&mut run);
    let list = run.state.workspaces(&second).to_vec();
    assert_eq!(list[..4], [scene.w1, scene.w2, scene.w3, own]);
    assert_eq!(run.state.active_workspace(&second), Some(scene.w1));
    let first = plug(
        &mut run,
        "headless-0",
        (OUTPUTS[0].width, OUTPUTS[0].height, OUTPUTS[0].scale),
    );
    assert_eq!(
        run.state.workspaces(&first)[0],
        own,
        "the first's own, back"
    );
    assert_eq!(
        run.state.workspaces(&second)[..3],
        [scene.w1, scene.w2, scene.w3]
    );
    run.stop();
}

/// D2: another monitor on the second's connector, with an EDID of its own, takes nothing.
#[test]
fn another_monitor_on_the_connector_takes_nothing() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    unplug(&mut run, &scene.second);
    let other = crate::state::build_output(
        "headless-1",
        &athanor_edid::Identity {
            make: "DEL".into(),
            model: "U2720Q".into(),
            serial: "7".into(),
        },
        (OUTPUTS[1].width, OUTPUTS[1].height).into(),
        60_000,
        Transform::Normal,
        1.0,
    );
    other
        .user_data()
        .insert_if_missing(|| crate::output_state::EdidRead);
    crate::state::publish_output(&run.state.display_handle, &other);
    run.state.map_output(&other);
    assert_eq!(run.state.workspaces(&other).len(), 1, "one empty workspace");
    assert_eq!(
        run.state.output_of_workspace(scene.w1),
        Some(scene.first.clone())
    );
    run.stop();
}

/// D3: an output disabled through output management and enabled again takes its workspaces
/// back, as one unplugged and plugged in again.
#[test]
fn a_disabled_output_enabled_again_takes_back_its_workspaces() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let disabled = control_center.configure_each(&mut run, &manager, serial, |config, seen, qh| {
        if seen.name == "headless-1" {
            config.disable_head(&seen.head);
        } else {
            config.enable_head(&seen.head, qh, ());
        }
    });
    assert_eq!(disabled, "succeeded");
    assert_eq!(
        run.state.output_of_workspace(scene.w1),
        Some(scene.first.clone())
    );
    control_center.pump(&mut run, "a new serial", |client, _| {
        client.output_serial != Some(serial)
    });
    let serial = control_center.client.output_serial.expect("a serial");
    let enabled = control_center.configure(&mut run, &manager, serial, "headless-1", |_| {});
    assert_eq!(enabled, "succeeded");
    let list = run.state.workspaces(&scene.second).to_vec();
    assert_eq!(list[..3], [scene.w1, scene.w2, scene.w3]);
    assert_eq!(run.state.active_workspace(&scene.second), Some(scene.w1));
    run.stop();
}

/// The session's arrangement of a set is its positions only: a scale and a turn set since, under
/// a larger set, stay when the set comes back to it (audit r1, finding 1).
#[test]
fn the_sessions_arrangement_keeps_a_scale_and_turn_set_since() {
    let file = std::env::temp_dir().join(format!(
        "sulphur-return-scale-{}/athanor-sulphur/outputs",
        std::process::id()
    ));
    let _stale = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
    let mut run = Running::start(None);
    run.state.output_management.store.path = Some(file.clone());
    run.state.restore_outputs();
    let first = output_at(&run, 0);
    let second = output_at(&run, 1);
    unplug(&mut run, &second);
    run.state.restore_outputs();
    let _second = plug_second(&mut run);
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let set = control_center.configure_each(&mut run, &manager, serial, |config, seen, qh| {
        let head = config.enable_head(&seen.head, qh, ());
        if seen.name == "headless-0" {
            head.set_scale(2.0);
            head.set_transform(wl_output::Transform::_90);
        }
    });
    assert_eq!(set, "succeeded");
    let second = output_at(&run, 1);
    unplug(&mut run, &second);
    run.state.restore_outputs();
    assert_eq!(
        first.current_scale().fractional_scale(),
        2.0,
        "the scale stays"
    );
    assert_eq!(
        first.current_transform(),
        smithay::utils::Transform::_90,
        "the turn stays"
    );
    run.stop();
    let _done = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
}

/// An output hanging below one that closes the gap moves with it, so that it is not left
/// touching the row at a corner only (audit r1, finding 2).
#[test]
fn an_output_below_a_moved_one_moves_with_it() {
    let mut run = Running::start(None);
    let (first, second) = (output_at(&run, 0), output_at(&run, 1));
    let gone = geometry(&run, &second);
    let right = gone.loc.x + gone.size.w;
    let row = plug(&mut run, "headless-2", (800, 600, 1.5));
    let hanging = plug(&mut run, "headless-3", (800, 600, 1.5));
    run.state.place_output(&row, Point::from((right, 0)));
    let below = geometry(&run, &row).size.h;
    run.state
        .place_output(&hanging, Point::from((right, below)));
    unplug(&mut run, &second);
    assert_eq!(geometry(&run, &row).loc, Point::from((gone.loc.x, 0)));
    assert_eq!(
        geometry(&run, &hanging).loc,
        Point::from((gone.loc.x, below)),
        "it moves with the output it hangs from"
    );
    assert_eq!(geometry(&run, &first).loc, Point::from((0, 0)));
    run.stop();
}

/// A row that would cover an output that stays, closing, keeps its gap: nothing moves.
#[test]
fn a_gap_that_cannot_close_without_covering_an_output_stays() {
    let mut run = Running::start(None);
    let second = output_at(&run, 1);
    let gone = geometry(&run, &second);
    let right = gone.loc.x + gone.size.w;
    let row = plug(&mut run, "headless-2", (800, 600, 1.0));
    let under = plug(&mut run, "headless-3", (800, 600, 1.5));
    run.state.place_output(&row, Point::from((right, 0)));
    run.state
        .place_output(&under, Point::from((gone.loc.x, gone.size.h)));
    let (kept_row, kept_under) = (geometry(&run, &row), geometry(&run, &under));
    unplug(&mut run, &second);
    assert_eq!(geometry(&run, &row), kept_row, "the row keeps its gap");
    assert_eq!(geometry(&run, &under), kept_under);
    run.stop();
}

/// A window moved while away by a path that does not settle it, a drag or an edge resize, comes
/// back where it is then, not at the place it kept (audit r1, finding 3).
#[test]
fn a_window_dragged_while_away_comes_back_where_it_is() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    unplug(&mut run, &scene.second);
    assert!(run.state.activate_workspace(scene.w1));
    let b = scene.floating[1].clone();
    let origin = geometry(&run, &scene.first).loc;
    run.state
        .space
        .relocate_element(&b, origin + Point::from((70, 80)));
    let back = plug_second(&mut run);
    assert_eq!(
        place_on(&run, &b, &back),
        Point::from((70, 80)),
        "its new place"
    );
    run.stop();
}

/// A monitor that showed its empty last workspace when it left shows an empty one again when it
/// comes back, not its first (audit r1, finding 4).
#[test]
fn a_monitor_that_showed_its_empty_workspace_shows_one_again() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    run.state.pinned.retain(|id| *id != scene.w3);
    run.state.workspaces_changed();
    let last = *workspaces_of(&run, 1)
        .last()
        .expect("an empty last workspace");
    assert!(run.state.activate_workspace(last));
    unplug(&mut run, &scene.second);
    let back = plug_second(&mut run);
    let list = run.state.workspaces(&back).to_vec();
    assert_eq!(list[..2], [scene.w1, scene.w2]);
    assert_eq!(
        run.state.active_workspace(&back),
        list.last().copied(),
        "an empty desktop"
    );
    run.stop();
}

/// The output that took the workspaces of another leaves in turn: each set goes on to the next
/// output, and each monitor that returns takes back its own only.
#[test]
fn a_host_that_leaves_passes_on_the_workspaces_it_took() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    let third = plug(&mut run, "headless-2", (800, 600, 1.0));
    let (fixture, _) = fixture_window(&run);
    let own = run.state.workspace_of(&fixture).expect("on a workspace");
    unplug(&mut run, &scene.second);
    unplug(&mut run, &scene.first);
    let list = run.state.workspaces(&third).to_vec();
    for id in [own, scene.w1, scene.w2, scene.w3] {
        assert!(list.contains(&id), "on the third output");
    }
    let back = plug_second(&mut run);
    assert_eq!(
        run.state.workspaces(&back)[..3],
        [scene.w1, scene.w2, scene.w3]
    );
    assert_eq!(run.state.output_of_workspace(own), Some(third.clone()));
    let first = plug(
        &mut run,
        "headless-0",
        (OUTPUTS[0].width, OUTPUTS[0].height, OUTPUTS[0].scale),
    );
    assert_eq!(run.state.output_of_workspace(own), Some(first));
    assert!(!run.state.workspaces(&third).contains(&scene.w1));
    run.stop();
}

/// The session's positions of a set were taken under the scales of then: after a scale changed
/// under a larger set they are stale, and the outputs stay where the gap's closing left them,
/// edge to edge (audit r2).
#[test]
fn stale_session_positions_leave_the_outputs_edge_to_edge() {
    let file = std::env::temp_dir().join(format!(
        "sulphur-return-stale-{}/athanor-sulphur/outputs",
        std::process::id()
    ));
    let _stale = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
    let mut run = Running::start(None);
    run.state.output_management.store.path = Some(file.clone());
    run.state.restore_outputs();
    let third = plug(&mut run, "headless-2", (800, 600, 1.0));
    let (first, second) = (output_at(&run, 0), output_at(&run, 1));
    let narrow = (OUTPUTS[0].width as f64 / 2.0).round() as i32;
    let middle = (OUTPUTS[1].width as f64 / OUTPUTS[1].scale).round() as i32;
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);
    let set = control_center.configure_each(&mut run, &manager, serial, |config, seen, qh| {
        let head = config.enable_head(&seen.head, qh, ());
        match seen.name.as_str() {
            "headless-0" => {
                head.set_scale(2.0);
                head.set_position(0, 0);
            }
            "headless-1" => head.set_position(narrow, 0),
            _ => head.set_position(narrow + middle, 0),
        }
    });
    assert_eq!(set, "succeeded");
    let right = geometry(&run, &first).size.w;
    assert_eq!(geometry(&run, &second).loc.x, right, "edge to edge");
    unplug(&mut run, &third);
    run.state.restore_outputs();
    assert_eq!(
        geometry(&run, &second).loc,
        Point::from((right, 0)),
        "still edge to edge"
    );
    run.stop();
    let _done = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
}

/// D4b: an output below the first, unplugged, moves nothing: the second, right of the first
/// and not in the removed one's row, keeps its place.
#[test]
fn an_output_below_another_leaves_no_gap_to_close() {
    let mut run = Running::start(None);
    let third = plug(&mut run, "headless-2", (800, 600, 1.0));
    let (first, second) = (output_at(&run, 0), output_at(&run, 1));
    let below = Point::from((0, geometry(&run, &first).size.h));
    run.state.place_output(&third, below);
    let kept = geometry(&run, &second);
    unplug(&mut run, &third);
    assert_eq!(geometry(&run, &second), kept, "the second keeps its place");
    assert_eq!(geometry(&run, &first).loc, Point::from((0, 0)));
    run.stop();
}

/// D4: three outputs in a row: the middle one unplugged, the third closes its gap and the
/// pointer crosses; plugged in again, the row is as it was. The leftmost unplugged and plugged
/// in again goes back to the left, with its windows.
#[test]
fn the_gap_closes_and_the_arrangement_returns() {
    let file = std::env::temp_dir().join(format!(
        "sulphur-return-gap-{}/athanor-sulphur/outputs",
        std::process::id()
    ));
    let _stale = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
    // A file that is refused leaves the session's own arrangements as they are.
    std::fs::create_dir_all(file.parent().expect("a dir")).expect("dir");
    std::fs::write(&file, "version = 2\n").expect("a newer version's");
    let mut run = Running::start(None);
    run.state.output_management.store.path = Some(file.clone());
    run.state.restore_outputs();
    let third = plug(&mut run, "headless-2", (800, 600, 1.0));
    let (first, second) = (output_at(&run, 0), output_at(&run, 1));
    let row = [
        geometry(&run, &first),
        geometry(&run, &second),
        geometry(&run, &third),
    ];

    unplug(&mut run, &second);
    run.state.restore_outputs();
    let moved = geometry(&run, &third);
    assert_eq!(
        moved.loc,
        Point::from((row[2].loc.x - row[1].size.w, row[2].loc.y))
    );
    let edge = Point::from((f64::from(row[0].size.w) - 1.0, 10.0));
    let across = Point::from((f64::from(row[0].size.w) + 1.0, 10.0));
    let outputs = [geometry(&run, &first), moved];
    assert_eq!(crate::input::confine(&outputs, edge, across), Some(across));

    let second = plug_second(&mut run);
    assert_eq!(geometry(&run, &first), row[0]);
    assert_eq!(geometry(&run, &second).loc, row[1].loc);
    assert_eq!(geometry(&run, &third), row[2]);

    let (fixture, _) = fixture_window(&run);
    let own = run.state.workspace_of(&fixture).expect("on a workspace");
    unplug(&mut run, &first);
    run.state.restore_outputs();
    assert_eq!(geometry(&run, &second).loc.x, 0, "moved left");
    let first = plug(
        &mut run,
        "headless-0",
        (OUTPUTS[0].width, OUTPUTS[0].height, OUTPUTS[0].scale),
    );
    assert_eq!(geometry(&run, &first), row[0], "on the left again");
    assert_eq!(geometry(&run, &second).loc, row[1].loc);
    assert_eq!(run.state.output_of_workspace(own), Some(first));
    run.stop();
    let _done = std::fs::remove_dir_all(file.parent().and_then(Path::parent).expect("a dir"));
}

/// D5: a monitor that comes back while the session is locked takes back its workspaces, and
/// the keyboard stays on the lock surface.
#[test]
fn a_monitor_returning_to_a_locked_session_takes_back_its_workspaces() {
    let mut run = Running::start(None);
    let scene = scene(&mut run);
    let (_locker, _lock) = lock_session(&mut run);
    let focus = |run: &Running| {
        run.state
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
    };
    let locked = focus(&run).expect("the lock surface");
    unplug(&mut run, &scene.second);
    let back = plug_second(&mut run);
    assert_eq!(
        run.state.workspaces(&back)[..3],
        [scene.w1, scene.w2, scene.w3]
    );
    assert_eq!(focus(&run), Some(locked), "the keyboard stays on the lock");
    assert!(run.state.focused_window().is_none(), "no window has it");
    run.stop();
}

/// E1: a layer surface of the second output is closed when it leaves; on the output that comes
/// back a new one with an exclusive zone shapes the area its windows take: a W1 window
/// maximised before the unplug fills what the zone leaves, and W2's tiles lie in it.
#[test]
fn layer_surfaces_close_and_new_ones_shape_the_returned_output() {
    const ZONE: i32 = 48;
    let mut run = Running::start(None);
    let mut scene = scene(&mut run);
    let maximised = scene.floating[0].clone();
    run.state.maximise(&maximised);
    answer(
        &mut scene.local,
        &mut run,
        &scene.floating_surfaces[0],
        &maximised,
    );
    let mut bar = Local::connect(&mut run, None);
    let output = bar.output(1);
    let _old = top_bar(&mut bar, &mut run, &output, ZONE);
    bar.client.layer_closed = false;
    unplug(&mut run, &scene.second);
    bar.roundtrip(&mut run);
    assert!(bar.client.layer_closed, "the layer surface is closed");

    let back = plug_second(&mut run);
    bar.roundtrip(&mut run);
    let (name, version) = bar
        .client
        .globals
        .iter()
        .rfind(|(_, interface, _)| interface == "wl_output")
        .map(|(name, _, version)| (*name, *version))
        .expect("the new output's global");
    let output = bar
        .registry
        .bind(name, version.min(4), &bar.queue.handle(), ());
    let _new = top_bar(&mut bar, &mut run, &output, ZONE);
    let shown = geometry(&run, &back);
    let area = run.state.window_area_on(&back).expect("an area");
    assert_eq!(area.loc.y, shown.loc.y + ZONE, "the zone is taken");
    answer(
        &mut scene.local,
        &mut run,
        &scene.floating_surfaces[0],
        &maximised,
    );
    assert_eq!(
        run.state.space.element_geometry(&maximised),
        Some(area),
        "the maximised window fills what is left"
    );
    assert!(run.state.activate_workspace(scene.w2));
    for (tile, surface) in scene.tiles.iter().zip(&scene.tile_surfaces) {
        answer(&mut scene.local, &mut run, surface, tile);
        let geometry = run.state.space.element_geometry(tile).expect("shown");
        assert!(
            area.contains_rect(geometry),
            "a tile inside the area: {geometry:?} in {area:?}"
        );
    }
    run.stop();
}

/// A bar: a layer surface on the top layer of `output`, anchored at the top, `zone` high, with
/// an exclusive zone of that height, drawn black.
fn top_bar(
    bar: &mut Local,
    run: &mut Running,
    output: &wl_output::WlOutput,
    zone: i32,
) -> (
    wl_surface::WlSurface,
    zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
) {
    use zwlr_layer_surface_v1::Anchor;
    let compositor: wl_compositor::WlCompositor = bar.bind(4);
    let shm: wl_shm::WlShm = bar.bind(1);
    let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = bar.bind(4);
    let qh = bar.queue.handle();
    let surface = compositor.create_surface(&qh, ());
    let layer = shell.get_layer_surface(
        &surface,
        Some(output),
        zwlr_layer_shell_v1::Layer::Top,
        "bar".into(),
        &qh,
        (),
    );
    layer.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
    layer.set_size(0, zone.unsigned_abs());
    layer.set_exclusive_zone(zone);
    assert!(bar.answer(run, &surface), "the bar is configured");
    let (serial, width, _) = bar.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let width = i32::try_from(width).expect("a width");
    let (buffer, _) = bar.buffer(&shm, width, zone, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    bar.roundtrip(run);
    (surface, layer)
}

/// The output that paces `surface`'s frame callbacks, after a frame of every output, of which only
/// `output` shows it.
fn paced_by(
    run: &mut Running,
    output: &Output,
    surface: &wl_surface::WlSurface,
    local: &Local,
) -> Option<Output> {
    use smithay::backend::renderer::element::{
        Id, RenderElementPresentationState, RenderElementState, RenderElementStates,
    };
    let window = local.server_window(run, surface);
    let server = window.toplevel().expect("a toplevel").wl_surface().clone();
    let shown = RenderElementState {
        visible_area: 10_000,
        presentation_state: RenderElementPresentationState::Rendering { reason: None },
        needs_capture: false,
    };
    let states = RenderElementStates {
        states: [(Id::from_wayland_resource(&server), shown)].into(),
    };
    let now = run.state.clock.now();
    let period = Duration::from_millis(16);
    let outputs: Vec<Output> = run.state.space.outputs().cloned().collect();
    for other in outputs.iter().filter(|other| *other != output) {
        let nothing = RenderElementStates::default();
        run.state.frame_done(other, &nothing, true, now, period);
    }
    run.state.frame_done(output, &states, true, now, period);
    smithay::wayland::compositor::with_states(&server, |states| {
        smithay::desktop::utils::surface_primary_scanout_output(&server, states)
    })
}

/// A window follows its monitor's new output when the monitor comes back, though something still
/// holds the output that went: paced by that one, which draws no more, it would get a frame
/// callback only once per `FRAME_THROTTLE`.
#[test]
fn a_window_is_paced_by_the_output_that_came_back() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let gone = plug(&mut run, "DP-9", (800, 600, 1.0));
    let other = local.another(&mut run, "w");
    let window = local.server_window(&run, &other.surface);
    let at = geometry(&run, &gone).loc;
    run.state.space.relocate_element(&window, at);
    run.state.settle(&window);
    assert!(paced_by(&mut run, &gone, &other.surface, &local).as_ref() == Some(&gone));
    unplug(&mut run, &gone);
    let back = plug(&mut run, "DP-9", (800, 600, 1.0));
    assert!(paced_by(&mut run, &back, &other.surface, &local).as_ref() == Some(&back));
    // Held until here, as a client's object may hold it.
    drop(gone);
    run.stop();
}

/// The output a window was placed on is freed once its monitor is gone and its global is
/// withdrawn, though the window stays open: nothing of the window's holds it.
#[test]
fn an_output_that_went_is_freed_while_its_window_stays() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    run.state.output_grace = Duration::from_millis(50);
    let gone = plug(&mut run, "DP-9", (800, 600, 1.0));
    run.state.last_output = Some(gone.downgrade());
    let other = local.another(&mut run, "w");
    let window = local.server_window(&run, &other.surface);
    let placed = run
        .state
        .workspace_of(&window)
        .and_then(|id| run.state.output_of_workspace(id));
    assert!(
        placed.as_ref() == Some(&gone),
        "placed on the output that goes"
    );
    drop(placed);
    unplug(&mut run, &gone);
    local.roundtrip(&mut run);
    let freed = gone.downgrade();
    drop(gone);
    let deadline = Instant::now() + Duration::from_secs(10);
    while freed.is_alive() && Instant::now() < deadline {
        local.roundtrip(&mut run);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !freed.is_alive(),
        "something still holds the output that went"
    );
    run.stop();
}

/// An output disabled and enabled again with no frame in between is the same `Output` under a
/// new global: a client that lists the windows is told that they left it and, once it binds the
/// new global, that they are on it.
#[test]
fn a_window_enters_again_an_output_enabled_before_the_next_frame() {
    use athanor_toplevel::athanor_toplevel_manager_v1::AthanorToplevelManagerV1;
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let _list: ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1 = local.bind(1);
    let manager: AthanorToplevelManagerV1 = local.bind(1);
    let bound = local.output(1);
    let second = output_at(&run, 1);
    run.state.last_output = Some(second.downgrade());
    let _probe = local.another(&mut run, "probe");
    let handle = local.handle(&mut run, "probe");
    let object = manager.get_toplevel_state(&handle, &local.queue.handle(), ());
    let events = local.state_events(&mut run, &object);
    assert!(
        events.contains(&StateEvent::Enter(bound.id())),
        "{events:?}"
    );
    let mut control_center = Local::control_center(&mut run);
    let (manager, serial) = control_center.output_manager(&mut run);

    headless(&mut run).still = true;
    let disabled = control_center.configure_each(&mut run, &manager, serial, |config, seen, qh| {
        if seen.name == "headless-1" {
            config.disable_head(&seen.head);
        } else {
            config.enable_head(&seen.head, qh, ());
        }
    });
    assert_eq!(disabled, "succeeded");
    control_center.pump(&mut run, "a new serial", |client, _| {
        client.output_serial != Some(serial)
    });
    let serial = control_center.client.output_serial.expect("a serial");
    let enabled = control_center.configure(&mut run, &manager, serial, "headless-1", |_| {});
    assert_eq!(enabled, "succeeded");
    let events = local.state_events(&mut run, &object);
    assert!(
        events.contains(&StateEvent::Leave(bound.id())),
        "{events:?}"
    );

    let offered = local.outputs_offered(&mut run);
    let qh = local.queue.handle();
    let again: wl_output::WlOutput =
        local
            .registry
            .bind(*offered.last().expect("a global again"), 4, &qh, ());
    let events = local.state_events(&mut run, &object);
    assert!(
        events.contains(&StateEvent::Enter(again.id())),
        "{events:?}"
    );
    run.stop();
}
