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
