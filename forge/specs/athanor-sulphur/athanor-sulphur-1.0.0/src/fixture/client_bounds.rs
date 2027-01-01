//! What a client may ask of its surfaces and regions without a bound in the protocol: extreme
//! damage on a buffer of any transform and scale, and the rectangles of a region.

use super::background_effect::shm_buffer;
use super::popup_grab::debug_capture;
use super::*;
use crate::background_effect::MOST_RECTS;
use crate::handlers::REGION_RECTS;
use smithay::backend::renderer::utils::with_renderer_surface_state;
use smithay::utils::Rectangle;
use smithay::wayland::compositor::{get_children, with_states, SurfaceAttributes};
use wayland_client::protocol::{wl_output::Transform, wl_region, wl_subcompositor, wl_subsurface};
use wayland_protocols::wp::viewporter::client::{wp_viewport, wp_viewporter};

const TRANSFORMS: [Transform; 8] = [
    Transform::Normal,
    Transform::_90,
    Transform::_180,
    Transform::_270,
    Transform::Flipped,
    Transform::Flipped90,
    Transform::Flipped180,
    Transform::Flipped270,
];

/// A client's window and a synchronised subsurface of it, each with the surface the compositor
/// serves for it.
fn surfaces(
    run: &mut Running,
    local: &mut Local,
) -> [(
    wl_surface::WlSurface,
    smithay::reexports::wayland_server::protocol::wl_surface::WlSurface,
); 2] {
    local.toplevel(run);
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let subcompositor: wl_subcompositor::WlSubcompositor = local.bind(1);
    let qh = local.queue.handle();
    let (parent, _) = local.window.clone().expect("a window");
    let child = compositor.create_surface(&qh, ());
    let _subsurface: wl_subsurface::WlSubsurface =
        subcompositor.get_subsurface(&child, &parent, &qh, ());
    parent.commit();
    local.roundtrip(run);
    let window = window_of(run, local.id.as_ref().expect("an id"));
    let served = window.toplevel().expect("a toplevel").wl_surface().clone();
    let served_child = get_children(&served).pop().expect("the subsurface");
    [(parent, served), (child, served_child)]
}

/// The damage of `rects`, each committed on its own on a window and on a synchronised
/// subsurface, for every transform and for buffer scales 1 and 2, covers what of the rectangle
/// falls in the surface, and nothing else when `exact`.
fn damages_what_falls_in_the_surface(rects: &[(i32, i32, i32, i32)], exact: bool) {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let surfaces = surfaces(&mut run, &mut local);
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut local, (8, 12), format, &[0; 8 * 12 * 4]);
    let (parent, _) = surfaces[0].clone();
    for (surface, served) in &surfaces {
        for (transform, scale) in TRANSFORMS.into_iter().flat_map(|t| [(t, 1), (t, 2)]) {
            surface.set_buffer_transform(transform);
            surface.set_buffer_scale(scale);
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
            parent.commit();
            local.roundtrip(&mut run);
            for &(x, y, width, height) in rects {
                let before = with_renderer_surface_state(served, |state| state.current_commit());
                surface.attach(Some(&buffer), 0, 0);
                surface.damage(x, y, width, height);
                surface.commit();
                parent.commit();
                local.roundtrip(&mut run);
                let (damage, expected) = with_renderer_surface_state(served, |state| {
                    let size = state.buffer_size().expect("a buffer");
                    let inside = Rectangle::new((x, y).into(), (width, height).into())
                        .intersection(Rectangle::from_size(size));
                    (
                        state.damage_since(before).to_vec(),
                        inside.map(|r| r.to_buffer(scale, state.buffer_transform(), &size)),
                    )
                })
                .expect("a committed surface");
                let right = if exact {
                    damage == expected.into_iter().collect::<Vec<_>>()
                } else {
                    expected.is_none_or(|part| damage.iter().any(|all| all.contains_rect(part)))
                };
                assert!(
                    right,
                    "{transform:?}, scale {scale}, {:?}: {damage:?} for {expected:?}",
                    (x, y, width, height)
                );
            }
        }
    }
    run.stop();
}

/// Damage whose position or size is extreme does not end the compositor, and what of it falls in
/// a surface with no viewport is damaged, at buffer scales 1 and 2 and in every transform.
#[test]
fn extreme_damage_covers_what_falls_in_the_surface() {
    let spans = [
        (i32::MIN, 1),
        (i32::MIN, i32::MAX),
        (-1, 3),
        (-1, i32::MAX),
        (0, 1),
        (1, 2),
        (1, i32::MAX),
        (i32::MAX, 1),
        (i32::MAX, i32::MAX),
    ];
    let rects: Vec<_> = spans
        .into_iter()
        .flat_map(|(x, width)| spans.map(|(y, height)| (x, y, width, height)))
        .collect();
    damages_what_falls_in_the_surface(&rects, false);
}

/// Damage of a usual size damages what of it falls in the surface and no more.
#[test]
fn usual_damage_is_exact() {
    let spans = [(0, 1), (1, 2), (3, 1), (2, 40), (1, 32767)];
    let rects: Vec<_> = spans
        .into_iter()
        .flat_map(|(x, width)| spans.map(|(y, height)| (x, y, width, height)))
        .collect();
    damages_what_falls_in_the_surface(&rects, true);
}

/// `damage(0, 0, INT32_MAX, INT32_MAX)`, how many clients say "all of it", damages it all.
#[test]
fn damage_of_everything_damages_everything() {
    damages_what_falls_in_the_surface(&[(0, 0, i32::MAX, i32::MAX)], true);
}

/// Damage of everything, committed at scale 1 before the buffer it is for, damages all of that
/// buffer, turned and at scale 2, on the window or on its synchronised subsurface.
fn damage_before_its_buffer_damages_it_all(which: usize) {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let surfaces = surfaces(&mut run, &mut local);
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut local, (8, 12), format, &[0; 8 * 12 * 4]);
    let (parent, _) = &surfaces[0];
    let (surface, served) = &surfaces[which];
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    parent.commit();
    local.roundtrip(&mut run);
    let before = with_renderer_surface_state(served, |state| state.current_commit());
    surface.damage(0, 0, i32::MAX, i32::MAX);
    surface.commit();
    surface.set_buffer_transform(Transform::_180);
    surface.set_buffer_scale(2);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    parent.commit();
    local.roundtrip(&mut run);
    let damage = with_renderer_surface_state(served, |state| state.damage_since(before).to_vec());
    assert_eq!(damage, Some(vec![Rectangle::from_size((8, 12).into())]));
    run.stop();
}

#[test]
fn damage_before_its_buffer_is_kept_on_a_window() {
    damage_before_its_buffer_damages_it_all(0);
}

/// Its two commits are merged into one, which has the scale and the transform of the last.
#[test]
fn damage_before_its_buffer_is_kept_on_a_synchronised_subsurface() {
    damage_before_its_buffer_damages_it_all(1);
}

delegate_noop!(Client: wp_viewporter::WpViewporter);
delegate_noop!(Client: wp_viewport::WpViewport);

/// Damage of the one point a viewport shows a turned buffer at scale 2 in, and any larger one,
/// damages all of the buffer.
#[test]
fn damage_through_a_viewport_smaller_than_its_source_is_kept() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let [(surface, served), _] = surfaces(&mut run, &mut local);
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut local, (8, 12), format, &[0; 8 * 12 * 4]);
    let viewporter: wp_viewporter::WpViewporter = local.bind(1);
    let viewport = viewporter.get_viewport(&surface, &local.queue.handle(), ());
    viewport.set_source(0.0, 0.0, 4.0, 6.0);
    viewport.set_destination(1, 1);
    surface.set_buffer_transform(Transform::_180);
    surface.set_buffer_scale(2);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    local.roundtrip(&mut run);
    for side in [1, 32768, 32769, i32::MAX] {
        let before = with_renderer_surface_state(&served, |state| state.current_commit());
        surface.attach(Some(&buffer), 0, 0);
        surface.damage(0, 0, side, side);
        surface.commit();
        local.roundtrip(&mut run);
        let damage =
            with_renderer_surface_state(&served, |state| state.damage_since(before).to_vec());
        let all = Rectangle::from_size((8, 12).into());
        assert_eq!(damage, Some(vec![all]), "of {side}");
    }
    run.stop();
}

/// A viewport makes a surface at most 32768 a side, the bound of its damage.
#[test]
fn a_viewport_has_the_bound_of_the_damage() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let (surface, _) = local.window.clone().expect("a window");
    let window = window_of(&run, local.id.as_ref().expect("an id"));
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut local, (8, 12), format, &[90; 8 * 12 * 4]);
    let viewporter: wp_viewporter::WpViewporter = local.bind(1);
    let viewport = viewporter.get_viewport(&surface, &local.queue.handle(), ());
    for side in [40, 32768, 32769] {
        viewport.set_destination(side, side);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        local.roundtrip(&mut run);
        let bound = side.min(32768);
        assert_eq!(window.bbox().size, (bound, bound).into());
    }
    run.stop();
}

/// A region of `count` rectangles of one pixel, none of which touches another, sent in parts a
/// socket's buffer holds.
fn dots(run: &mut Running, local: &mut Local, count: usize) -> wl_region::WlRegion {
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let region = compositor.create_region(&local.queue.handle(), ());
    for n in 0..i32::try_from(count).expect("a count") {
        region.add(n % 64 * 2, n / 64 * 2, 1, 1);
        if n % 1024 == 1023 {
            local.roundtrip(run);
        }
    }
    region
}

/// An opaque region of up to `MOST_RECTS` rectangles is kept; a larger one, whose cost at each
/// commit grows with the square of their number, is as none, the hint it is.
#[test]
fn an_opaque_region_of_too_many_rectangles_is_ignored() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let surfaces = surfaces(&mut run, &mut local);
    let clear = vec![0; usize::try_from(WIDTH * HEIGHT * 4).expect("size")];
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut local, (WIDTH, HEIGHT), format, &clear);
    let (parent, _) = surfaces[0].clone();
    for (surface, served) in &surfaces {
        for (count, kept) in [(MOST_RECTS, MOST_RECTS), (MOST_RECTS + 1, 0), (3, 3)] {
            let region = dots(&mut run, &mut local, count);
            surface.set_opaque_region(Some(&region));
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
            parent.commit();
            local.roundtrip(&mut run);
            let opaque = with_renderer_surface_state(served, |state| {
                state.opaque_regions().map_or(0, <[_]>::len)
            });
            assert_eq!(opaque, Some(kept), "of {count}");
        }
    }
    run.stop();
}

/// The side of the square buffer the opaque regions below are for.
const SIDE: i32 = 65;

/// What a window of `SIDE` by `SIDE` is opaque in, at each of two commits of the region made by
/// adding (`true`) and subtracting `rects` in order.
fn opaque_of(rects: &[(bool, [i32; 4])]) -> [Vec<Rectangle<i32, Logical>>; 2] {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let [(surface, served), _] = surfaces(&mut run, &mut local);
    let clear = vec![0; usize::try_from(SIDE * SIDE * 4).expect("size")];
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut local, (SIDE, SIDE), format, &clear);
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let region = compositor.create_region(&local.queue.handle(), ());
    for &(add, [x, y, width, height]) in rects {
        if add {
            region.add(x, y, width, height);
        } else {
            region.subtract(x, y, width, height);
        }
    }
    surface.set_opaque_region(Some(&region));
    // The region stays pending, so the second commit works on what the first left.
    let opaque = [(); 2].map(|()| {
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        local.roundtrip(&mut run);
        with_renderer_surface_state(&served, |state| {
            state.opaque_regions().map_or(Vec::new(), <[_]>::to_vec)
        })
        .expect("a committed surface")
    });
    run.stop();
    opaque
}

/// Each point of a window is opaque once when the last of `rects` it falls in is added, and not
/// at all otherwise, at both commits.
fn opaque_is_exact(rects: &[(bool, [i32; 4])]) {
    for (commit, opaque) in opaque_of(rects).iter().enumerate() {
        for (x, y) in (0..SIDE).flat_map(|x| (0..SIDE).map(move |y| (x, y))) {
            let last = rects.iter().rev().find(|(_, [left, top, width, height])| {
                (*left..left + width).contains(&x) && (*top..top + height).contains(&y)
            });
            let pieces = opaque.iter().filter(|piece| piece.contains((x, y))).count();
            let expected = usize::from(last.is_some_and(|(add, _)| *add));
            assert_eq!(pieces, expected, "({x}, {y}), commit {commit}: {opaque:?}");
        }
    }
}

/// An opaque region of few rectangles that break one another into many pieces is as none, too.
#[test]
fn an_opaque_region_that_breaks_into_too_many_pieces_is_ignored() {
    let whole = (true, [0, 0, SIDE, SIDE]);
    let mut rects = vec![whole];
    rects.extend((0..32).map(|k| (false, [0, 2 * k + 1, SIDE, 1])));
    rects.extend((0..32).map(|k| (false, [2 * k + 1, 0, 1, SIDE])));
    rects.extend([whole; 63]);
    assert_eq!(rects.len(), MOST_RECTS);
    assert_eq!(opaque_of(&rects).map(|opaque| opaque.len()), [0, 0]);
}

/// What of an opaque region is left of a surface or above it makes nothing in it opaque.
#[test]
fn an_opaque_region_that_starts_outside_its_surface_is_exact() {
    opaque_is_exact(&[
        (true, [-10, -10, 20, 20]),
        (true, [-5, 20, 15, 10]),
        (true, [40, -3, 10, 6]),
        (true, [-30, 40, 20, 10]),
    ]);
}

#[test]
fn an_opaque_region_with_a_hole_is_exact() {
    opaque_is_exact(&[
        (true, [0, 0, 40, 40]),
        (false, [10, 10, 10, 10]),
        (true, [30, 30, 20, 20]),
        (true, [12, 12, 2, 2]),
    ]);
}

/// A region of the most rectangles one may have takes no more, which is said once, and its
/// client stays, with its other regions; the count of a region goes with it.
#[test]
fn a_region_past_its_bound_stops_growing() {
    let log = Errors::default();
    let _capture = debug_capture(&log);
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let [(surface, served), _] = surfaces(&mut run, &mut local);
    let said = || log.text().matches("too many rectangles").count();
    let region = dots(&mut run, &mut local, REGION_RECTS);
    // Smithay keeps no empty rectangle, so none counts.
    region.add(0, 0, 0, 1);
    region.subtract(0, 0, 1, -1);
    local.roundtrip(&mut run);
    assert_eq!((run.state.region_rects.len(), said()), (1, 0));
    // What is taken away counts too: Smithay keeps it as it does what is added.
    region.subtract(0, 0, 1, 1);
    region.add(0, 0, 1, 1);
    region.subtract(0, 0, 1, 1);
    let other = dots(&mut run, &mut local, 3);
    for (region, kept) in [(&region, REGION_RECTS), (&other, 3)] {
        surface.set_input_region(Some(region));
        surface.commit();
        local.roundtrip(&mut run);
        let rects = with_states(&served, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            let region = attributes.current().input_region.as_ref();
            region.map(|region| region.rects.len())
        });
        assert_eq!(rects, Some(kept));
    }
    assert_eq!(said(), 1);
    region.destroy();
    other.destroy();
    local.roundtrip(&mut run);
    assert!(run.state.region_rects.is_empty());
    run.stop();
}

/// Makes `count` windows of `local` that draw nothing.
fn undrawn(run: &mut Running, local: &mut Local, count: usize) {
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let wm_base: xdg_wm_base::XdgWmBase = local.bind(1);
    let qh = local.queue.handle();
    for _ in 0..count {
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
        xdg.get_toplevel(&qh, ());
    }
    local.roundtrip(run);
}

/// Ends the connection of `local` and waits until the compositor has let go of what it left.
pub(super) fn leaves(run: &mut Running, local: Local) {
    let id = local.id.clone().expect("an id");
    let clients = run.state.display_handle.backend_handle();
    drop(local);
    let started = Instant::now();
    while clients.get_client_data(id.clone()).is_ok() {
        assert!(started.elapsed() < TIMEOUT, "still connected");
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
    }
}

/// The surface the pointer is on.
fn pointed(run: &Running) -> Option<WlSurface> {
    run.state.seat.get_pointer()?.current_focus()
}

const MANY: usize = 64;

/// `MANY` windows of `local`, which draw or draw nothing.
fn windows(run: &mut Running, local: &mut Local, drawn: bool) {
    if drawn {
        for _ in 0..MANY {
            local.another(run, "drawn");
        }
    } else {
        undrawn(run, local, MANY);
    }
}

/// Looking for what is under a point goes through the windows a few times, however many there are,
/// and looks each one's place up as often.
#[test]
fn what_is_under_a_point_takes_a_few_looks_at_each_window() {
    for drawn in [false, true] {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        windows(&mut run, &mut local, drawn);
        let output = output_at(&run, 0);
        let area = run.state.space.output_geometry(&output).expect("an output");
        let corner = area.loc + area.size - Point::from((1, 1));
        let count = run.state.space.elements().count();
        assert!(count > MANY);
        run.state.space.looked_at().set(0);
        assert!(run.state.under(corner.to_f64()).is_none());
        let looked = run.state.space.looked_at().get();
        assert!(looked <= 12 * count, "{looked} looks, drawn: {drawn}");
        run.stop();
    }
}

/// The end of a client with many windows looks for what is under the pointer and gives the keyboard
/// a few times, not once for each window that goes, and its cost stays within the windows' square.
/// The keyboard is then on the window left.
#[test]
fn the_end_of_a_client_moves_the_focus_a_few_times() {
    for drawn in [false, true] {
        let mut run = Running::start(None);
        let (left, _) = fixture_window(&run);
        let mut local = Local::connect(&mut run, None);
        windows(&mut run, &mut local, drawn);
        if drawn {
            let one = window_of(&run, local.id.as_ref().expect("an id"));
            run.state.focus(&one);
        }
        run.state.space.looked_at().set(0);
        run.state.looked_under.set(0);
        run.state.focused = 0;
        leaves(&mut run, local);
        let looked = run.state.space.looked_at().get();
        assert!(run.state.looked_under.get() <= 8, "drawn: {drawn}");
        assert_eq!(run.state.focused, usize::from(drawn));
        assert!(looked <= 2 * MANY * MANY, "{looked} looks, drawn: {drawn}");
        assert_eq!(keyboard_focus(&run), Some(surface_of(&left)));
        run.stop();
    }
}

/// While the session is locked, with no lock surface yet, the end of a client with many windows
/// gives no window the keyboard; the unlock gives it, once, to the window left.
#[test]
fn the_end_of_a_client_while_locked_leaves_the_focus_to_the_unlock() {
    let mut run = Running::start(None);
    let (left, _) = fixture_window(&run);
    let mut local = Local::connect(&mut run, None);
    windows(&mut run, &mut local, true);
    let one = window_of(&run, local.id.as_ref().expect("an id"));
    run.state.focus(&one);
    let mut locker = Local::connect(&mut run, None);
    let locks: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker.bind(1);
    let lock = locks.lock(&locker.queue.handle(), ());
    locker.pump(&mut run, "locked", |client, _| client.locked);
    assert_eq!(keyboard_focus(&run), None);
    run.state.focused = 0;
    leaves(&mut run, local);
    assert_eq!(run.state.focused, 0);
    assert_eq!(keyboard_focus(&run), None);
    lock.unlock_and_destroy();
    locker.roundtrip(&mut run);
    assert_eq!(run.state.focused, 1);
    assert_eq!(keyboard_focus(&run), Some(surface_of(&left)));
    run.stop();
}

/// The end of a client with many windows changes the workspaces once if they were alone on theirs,
/// which goes, and not at all if another client's window stays on it.
#[test]
fn the_end_of_a_client_changes_the_workspaces_once_at_most() {
    for (alone, shown) in [(true, false), (false, false), (false, true)] {
        let mut run = Running::start(None);
        let (left, _) = fixture_window(&run);
        let mut local = Local::connect(&mut run, None);
        windows(&mut run, &mut local, true);
        let mut other = Local::connect(&mut run, None);
        let elsewhere = other.another(&mut run, "elsewhere");
        let elsewhere = other.server_window(&run, &elsewhere.surface);
        let list = workspaces_of(&run, 0);
        assert!(run.state.move_window_to(&elsewhere, list[1]));
        if alone {
            assert!(run.state.move_window_to(&left, list[1]));
        }
        if !shown {
            assert!(run.state.activate_workspace(list[1]));
        }
        let before = workspaces_of(&run, 0);
        assert_eq!(before.len(), 3);
        run.state.space.looked_at().set(0);
        run.state.workspace_changes = 0;
        leaves(&mut run, local);
        let looked = run.state.space.looked_at().get();
        assert_eq!(run.state.workspace_changes, usize::from(alone));
        assert_eq!(workspaces_of(&run, 0), before[usize::from(alone)..]);
        assert!(looked <= 2 * MANY * MANY, "{looked} looks, alone: {alone}");
        run.stop();
    }
}

/// A workspace not shown goes with its last window, and stays, the workspaces unchanged, while
/// another window is on it, minimised or not.
#[test]
fn a_workspace_goes_with_its_last_window() {
    for minimised in [false, true] {
        let mut run = Running::start(None);
        let (window, _) = fixture_window(&run);
        let mut local = Local::connect(&mut run, None);
        let gone = local.another(&mut run, "gone");
        let last = local.another(&mut run, "last");
        let kept = local.server_window(&run, &last.surface);
        let list = workspaces_of(&run, 0);
        assert!(run.state.move_window_to(&window, list[1]));
        if minimised {
            assert!(run.state.minimise(&kept));
        }
        assert!(run.state.activate_workspace(list[1]));
        let before = workspaces_of(&run, 0);
        assert_eq!(before.len(), 3);

        run.state.workspace_changes = 0;
        gone.toplevel.destroy();
        local.roundtrip(&mut run);
        assert_eq!(run.state.workspace_changes, 0, "minimised: {minimised}");
        assert_eq!(workspaces_of(&run, 0), before);

        last.toplevel.destroy();
        local.roundtrip(&mut run);
        assert_eq!(run.state.workspace_changes, 1, "minimised: {minimised}");
        assert_eq!(workspaces_of(&run, 0), before[1..]);
        run.stop();
    }
}

/// The end of a client without the keyboard, with the pointer on a bar among another client's
/// windows, looks for what is under the pointer a few times.
#[test]
fn the_end_of_a_client_without_the_keyboard_looks_under_the_pointer_a_few_times() {
    let mut run = Running::start(None);
    let (window, _) = fixture_window(&run);
    assert!(run.state.minimise(&window));
    let mut bar = Local::connect(&mut run, None);
    bar.bar(&mut run, 30);
    undrawn(&mut run, &mut bar, MANY);
    run.state
        .pointer_to(Point::from((20.0, 10.0)), InputTime::now());
    let mut local = Local::connect(&mut run, None);
    undrawn(&mut run, &mut local, MANY);
    assert_eq!(keyboard_focus(&run), None);
    let on_the_bar = pointed(&run).expect("the bar");
    run.state.looked_under.set(0);
    leaves(&mut run, local);
    let looked = run.state.looked_under.get();
    assert!(looked <= 8, "{looked} times");
    assert_eq!(pointed(&run), Some(on_the_bar));
    run.stop();
}

/// When a window goes, and when its client does, the pointer and the keyboard are on the window
/// that was under it.
#[test]
fn a_window_that_goes_leaves_the_pointer_and_the_keyboard_to_the_next() {
    let mut run = Running::start(None);
    let mut kept = Local::connect(&mut run, None);
    let mut leaving = Local::connect(&mut run, None);
    let below = kept.another(&mut run, "below");
    let below = kept.server_window(&run, &below.surface);
    let middle = leaving.another(&mut run, "middle");
    let middle = leaving.server_window(&run, &middle.surface);
    let top = leaving.another(&mut run, "top");
    let above = leaving.server_window(&run, &top.surface);
    let at = run.state.space.element_location(&below).expect("a place");
    for window in [&below, &middle, &above] {
        run.state.space.relocate_element(window, at);
        run.state.focus(window);
    }
    run.state
        .pointer_to(at.to_f64() + Point::from((20.0, 10.0)), InputTime::now());
    let on = |run: &Running| (pointed(run), keyboard_focus(run));
    let both = |window| (Some(surface_of(window)), Some(surface_of(window)));
    assert_eq!(on(&run), both(&above));

    top.toplevel.destroy();
    top.xdg.destroy();
    top.surface.destroy();
    leaving.roundtrip(&mut run);
    assert_eq!(on(&run), both(&middle));

    leaves(&mut run, leaving);
    assert_eq!(on(&run), both(&below));
    run.stop();
}

/// The wheel of a virtual pointer, turned in the same flush that destroys the window under the
/// pointer, scrolls the window that was under that one.
#[test]
fn a_virtual_wheel_scrolls_the_window_under_the_one_that_just_went() {
    let mut run = Running::start(None);
    let mut kept = Local::connect(&mut run, None);
    let mut leaving = Local::connect(&mut run, None);
    let pointer: wl_seat::WlSeat = kept.bind(1);
    pointer.get_pointer(&kept.queue.handle(), ());
    let below = kept.another(&mut run, "below");
    let below = kept.server_window(&run, &below.surface);
    let top = leaving.another(&mut run, "top");
    let above = leaving.server_window(&run, &top.surface);
    let at = run.state.space.element_location(&below).expect("a place");
    for window in [&below, &above] {
        run.state.space.relocate_element(window, at);
        run.state.focus(window);
    }
    run.state
        .pointer_to(at.to_f64() + Point::from((20.0, 10.0)), InputTime::now());
    assert_eq!(pointed(&run), Some(surface_of(&above)));
    let seat: wl_seat::WlSeat = leaving.bind(1);
    let manager: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 = leaving.bind(2);
    let wheel = manager.create_virtual_pointer(Some(&seat), &leaving.queue.handle(), ());
    leaving.roundtrip(&mut run);
    assert_eq!(kept.client.axes, 0);

    top.toplevel.destroy();
    wheel.axis_source(wl_pointer::AxisSource::Wheel);
    wheel.axis_discrete(0, wl_pointer::Axis::VerticalScroll, 15.0, 1);
    wheel.frame();
    leaving.roundtrip(&mut run);
    kept.roundtrip(&mut run);
    assert_eq!(pointed(&run), Some(surface_of(&below)));
    assert_eq!(kept.client.axes, 1);
    run.stop();
}
