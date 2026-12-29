//! Decision 31, "Where the border lies" (`marks.rs`): what a confined client's popup or window
//! paints around its frame does not show, and so covers no mark; and a name plate starts at the
//! corner of the rectangle the border surrounds. The blur such a client asks for (decision 35)
//! stays in its frame too, where it asks for it.

use super::background_effect::{blur_elements, on_pixman_m2, shm_buffer};
use super::full_screen::enter;
use super::marks::{at, clear_the_fixture, confined, frame, paint, ACCENT, WHITE};
use super::reveal::{context, hold, plate_of, shows_plate, INSET};
use super::*;
use crate::workspace::slide::{advance, DURATION};
use smithay::utils::{Physical, Rectangle};
use wayland_client::protocol::wl_subcompositor;
use wayland_protocols::ext::background_effect::v1::client::ext_background_effect_manager_v1;

/// Where `confined` puts its window.
const AT: (i32, i32) = (400, 300);
/// A popup's frame, and what it paints around it: as much as is still taken for a shadow.
const SIDE: i32 = 260;
const MARGIN: i32 = 64;
/// The room left between two frames, more than their two borders take and less than a margin.
const GAP: i32 = 20;
/// How far past an output's edge a frame lies when its border is off that output too, at the
/// scale of either.
const PAST: i32 = 4;

/// Maps a red popup of `local`'s window whose frame, `side` by `side`, is at `offset` from the
/// window's corner, and which paints `margin` more on every side.
fn menu(
    run: &mut Running,
    local: &mut Local,
    offset: (i32, i32),
    side: i32,
    margin: i32,
) -> wl_surface::WlSurface {
    let (_, parent) = local.window.clone().expect("a window");
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let wm_base: xdg_wm_base::XdgWmBase = local.bind(1);
    let shm: wl_shm::WlShm = local.bind(1);
    let qh = local.queue.handle();
    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(side, side);
    positioner.set_anchor_rect(0, 0, 1, 1);
    positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    positioner.set_offset(offset.0, offset.1);
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let _popup = xdg.get_popup(Some(&parent), &positioner, &qh, ());
    local.client.configure = None;
    surface.commit();
    local.pump(run, "the popup is configured", |client, _| {
        client.configure.is_some()
    });
    xdg.ack_configure(local.client.configure.take().expect("a configure"));
    xdg.set_window_geometry(margin, margin, side, side);
    let painted = side + 2 * margin;
    let (buffer, _) = local.buffer(&shm, painted, painted, [0, 0, 255, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    local.roundtrip(run);
    surface
}

/// Puts `local`'s window at `(x, y)` of the space, on top.
fn put(run: &mut Running, local: &Local, (x, y): (i32, i32)) {
    let window = window_of(run, local.id.as_ref().expect("an id"));
    run.state.space.map_element(window.clone(), (x, y), true);
    run.state.focus(&window);
}

/// The first of `points` that is not white.
fn not_white(
    shown: &[u8],
    width: i32,
    points: impl IntoIterator<Item = (i32, i32)>,
) -> Option<(i32, i32)> {
    points
        .into_iter()
        .find(|(x, y)| pixel(shown, width, *x, *y) != WHITE)
}

/// The points of the border's white line along the four sides of a frame of the first output,
/// clear of the corners.
fn white_line((x, y): (i32, i32), (w, h): (i32, i32)) -> Vec<(i32, i32)> {
    let across = (x + 20..x + w - 20).flat_map(|at| [(at, y - 2), (at, y + h + 1)]);
    let down = (y + 20..y + h - 20).flat_map(|at| [(x - 2, at), (x + w + 1, at)]);
    across.chain(down).collect()
}

/// The plate starts at the corner of the rectangle the border surrounds, whatever small geometry
/// the client declares, and has that rectangle's room.
#[test]
fn a_plate_starts_at_the_corner_the_border_surrounds() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let context = context(&run, "org.example.App");
    let mut local = Local::connect(&mut run, Some(context));
    local.toplevel(&mut run);
    let (surface, xdg) = local.window.clone().expect("a window");
    let plate = plate_of("org.example.App");
    hold(&mut run);
    for (left, top) in [(WIDTH / 2, HEIGHT / 2), (WIDTH - 1, HEIGHT - 1), (0, 0)] {
        xdg.set_window_geometry(left, top, 1, 1);
        surface.commit();
        local.roundtrip(&mut run);
        put(&mut run, &local, AT);
        let corner = (AT.0 - left, AT.1 - top);
        let shown = frame(&mut run);
        assert_eq!(
            not_white(
                &shown,
                OUTPUTS[0].width,
                white_line(corner, (WIDTH, HEIGHT))
            ),
            None,
            "the border surrounds the window"
        );
        assert!(
            shows_plate(&shown, (corner.0 + INSET, corner.1 + INSET), &plate),
            "the plate, with the geometry at {left},{top}"
        );
    }
    run.stop();
}

/// A popup whose frame is off the output paints nothing on it, on any of its sides.
#[test]
fn a_popup_shows_nothing_where_its_frame_does_not() {
    let (width, height) = (OUTPUTS[0].width, OUTPUTS[0].height);
    let far = [
        (AT.0, -SIDE - PAST),
        (-SIDE - PAST, AT.1),
        (AT.0, height + PAST),
        (-SIDE - PAST, height + PAST),
        (-SIDE - PAST, -SIDE - PAST),
        (width - SIDE, height + PAST),
    ];
    let mut shows = Vec::new();
    for place in far {
        let mut run = Running::start(None);
        clear_the_fixture(&mut run);
        let (mut local, _toplevel) = confined(&mut run);
        let before = frame(&mut run);
        let offset = (place.0 - AT.0, place.1 - AT.1);
        menu(&mut run, &mut local, offset, SIDE, MARGIN);
        if frame(&mut run) != before {
            shows.push(place);
        }
        run.stop();
    }
    assert!(shows.is_empty(), "popups show at {shows:?}");
}

/// One row of a popup's frame on the output is enough for its border, and nothing shows past it.
#[test]
fn a_popup_with_one_row_in_view_shows_its_border() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    menu(&mut run, &mut local, (0, 1 - SIDE - AT.1), SIDE, MARGIN);
    let shown = frame(&mut run);
    let below = (AT.0 + 20..AT.0 + SIDE - 20).map(|x| (x, 2));
    assert_eq!(not_white(&shown, OUTPUTS[0].width, below), None, "below it");
    assert!(background(&at(&shown, AT.0 + SIDE / 2, 10)), "past it");
    run.stop();
}

/// A popup whose frame is under the bar paints nothing past the bar's zone.
#[test]
fn a_popup_under_the_bar_shows_nothing_past_it() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let mut shell = Local::connect(&mut run, None);
    let _bar = shell.bar(&mut run, 30);
    let (mut local, _toplevel) = confined(&mut run);
    let before = frame(&mut run);
    menu(&mut run, &mut local, (0, 25 - SIDE - AT.1), SIDE, MARGIN);
    assert!(frame(&mut run) == before, "the popup shows under the bar");
    run.stop();
}

/// Four popups around a window leave its border whole.
#[test]
fn no_margin_covers_a_window_s_border() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    let frames = [
        (-GAP - SIDE, (HEIGHT - SIDE) / 2),
        (WIDTH + GAP, (HEIGHT - SIDE) / 2),
        ((WIDTH - SIDE) / 2, -GAP - SIDE),
        ((WIDTH - SIDE) / 2, HEIGHT + GAP),
    ];
    for offset in frames {
        menu(&mut run, &mut local, offset, SIDE, MARGIN);
    }
    let shown = frame(&mut run);
    assert_eq!(
        not_white(&shown, OUTPUTS[0].width, white_line(AT, (WIDTH, HEIGHT))),
        None,
        "the window's border"
    );
    run.stop();
}

/// Two popups side by side each keep their border whole beside the other's margin.
#[test]
fn no_margin_covers_a_popup_s_border() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    let left = (100, 450);
    let right = (left.0 + SIDE + GAP, left.1);
    for place in [left, right] {
        let offset = (place.0 - AT.0, place.1 - AT.1);
        menu(&mut run, &mut local, offset, SIDE, MARGIN);
    }
    let shown = frame(&mut run);
    for place in [left, right] {
        assert_eq!(
            not_white(&shown, OUTPUTS[0].width, white_line(place, (SIDE, SIDE))),
            None,
            "the border of the popup at {place:?}"
        );
    }
    run.stop();
}

/// A window above, or its popup, leaves the border of a window below whole past its own frame,
/// wherever their clients are.
#[test]
fn no_margin_covers_another_window_s_border() {
    let mut covered = Vec::new();
    for popup in [false, true] {
        let mut run = Running::start(None);
        clear_the_fixture(&mut run);
        let (_below, _kept) = confined(&mut run);
        let (mut above, _toplevel) = confined(&mut run);
        let side = (AT.0 + WIDTH + GAP, AT.1 + (HEIGHT - SIDE) / 2);
        if popup {
            let from = (AT.0 + WIDTH + 2 * GAP, 40);
            put(&mut run, &above, from);
            let offset = (side.0 - from.0, side.1 - from.1);
            menu(&mut run, &mut above, offset, SIDE, MARGIN);
        } else {
            let (_, xdg) = above.window.clone().expect("a window");
            xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
            let painted = SIDE + 2 * MARGIN;
            paint(&mut run, &mut above, painted, painted, [0, 0, 255, 255]);
            put(&mut run, &above, side);
        }
        let shown = frame(&mut run);
        assert_eq!(at(&shown, side.0 + SIDE / 2, side.1 + 50), RED, "above");
        let line = white_line(AT, (WIDTH, HEIGHT));
        if let Some(point) = not_white(&shown, OUTPUTS[0].width, line) {
            covered.push((popup, point));
        }
        run.stop();
    }
    assert!(covered.is_empty(), "a margin covers a border: {covered:?}");
}

/// The outline of the window with the keyboard stays over the border of one below, though a third
/// window, transparent, reaches over both from above.
#[test]
fn the_outline_of_a_window_between_two_others_stays_whole() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (_below, _kept) = confined(&mut run);
    let mut middle = Local::connect(&mut run, None);
    middle.toplevel(&mut run);
    paint(&mut run, &mut middle, SIDE, SIDE, [255, 0, 0, 255]);
    let corner = (AT.0 + WIDTH / 2, AT.1 - 100);
    let (mut above, _toplevel) = confined(&mut run);
    let (surface, xdg) = above.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
    let painted = SIDE + 2 * MARGIN;
    let clear = vec![0; usize::try_from(painted * painted * 4).expect("a size")];
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut above, (painted, painted), format, &clear);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    above.roundtrip(&mut run);
    put(&mut run, &above, (corner.0 - SIDE / 2, AT.1 - GAP - SIDE));
    put(&mut run, &middle, corner);
    // On top again, without the keyboard.
    let above = window_of(&run, above.id.as_ref().expect("an id"));
    run.state.space.raise_element(&above, false);
    let shown = frame(&mut run);
    for y in AT.1 - 3..AT.1 {
        assert_eq!(at(&shown, corner.0 - 1, y), ACCENT, "the outline, row {y}");
    }
    let beside = at(&shown, corner.0 - 20, AT.1 - 2);
    assert_eq!(beside, WHITE, "the border below");
    run.stop();
}

/// Half way through a workspace switch, the margin of a full-screen window that comes in covers no
/// border of the workspace that leaves beside it.
#[test]
fn no_margin_of_a_full_screen_window_covers_a_border_in_a_slide() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let list = workspaces_of(&run, 0);
    // The context names the client of the fixture's window, which the next workspace does not show.
    let context = sandbox(&run);
    assert!(run.state.activate_workspace(list[1]));
    advance(DURATION);
    let mut beside = Local::connect(&mut run, Some(context));
    let _kept = beside.toplevel(&mut run);
    let inset = 10;
    put(&mut run, &beside, (inset, AT.1));
    assert!(run.state.activate_workspace(list[0]));
    advance(DURATION);
    let (mut full, toplevel) = confined(&mut run);
    enter(&mut run, &mut full, &toplevel, None);
    let (width, height) = (OUTPUTS[0].width, OUTPUTS[0].height);
    let (_, xdg) = full.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, width, height);
    let (across, down) = (width + 2 * MARGIN, height + 2 * MARGIN);
    paint(&mut run, &mut full, across, down, [0, 0, 255, 255]);
    assert!(run.state.activate_workspace(list[1]));
    advance(DURATION);
    assert!(run.state.activate_workspace(list[0]));
    advance(DURATION / 2);
    let shown = frame(&mut run);
    let half = width / 2;
    assert_eq!(at(&shown, half - 100, AT.1 + 50), RED, "the full screen");
    let left = half + inset - 2;
    let line = (AT.1 + 20..AT.1 + HEIGHT - 20).map(|y| (left, y));
    assert_eq!(not_white(&shown, width, line), None, "the border beside");
    run.stop();
}

/// Where the second output starts in the space.
fn seam(run: &Running) -> i32 {
    let second = run.state.space.outputs().nth(1).expect("an output");
    let shown = run.state.space.output_geometry(second).expect("mapped");
    assert_eq!(shown.loc.y, 0, "beside the first");
    shown.loc.x
}

/// A popup whose frame and border end before the seam of two outputs paints nothing on the
/// second; one with a column of its frame there shows its border there.
#[test]
fn a_popup_s_margin_does_not_cross_to_another_output() {
    let width = OUTPUTS[1].width;
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    let seam = seam(&run);
    let before = run.state.capture(1).expect("a frame");
    let offset = (seam - SIDE - AT.0, 100 - AT.1);
    menu(
        &mut run,
        &mut local,
        (offset.0 - PAST, offset.1),
        SIDE,
        MARGIN,
    );
    let shown = run.state.capture(1).expect("a frame");
    assert!(shown == before, "the popup shows on the second output");
    menu(&mut run, &mut local, (offset.0 + 1, offset.1), SIDE, MARGIN);
    let shown = run.state.capture(1).expect("a frame");
    // The frame's last column takes one or two pixels; the white line follows the first black.
    let line = (150 + 60..150 + 300).step_by(30);
    for y in line {
        assert!(
            (0..8).any(|x| pixel(&shown, width, x, y) == WHITE),
            "the border at the seam, on row {y}"
        );
    }
    run.stop();
}

/// Nor does the margin of a window whose frame, border and outline end before the seam.
#[test]
fn a_window_s_margin_does_not_cross_to_another_output() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    let seam = seam(&run);
    let before = run.state.capture(1).expect("a frame");
    let (_, xdg) = local.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
    let painted = SIDE + 2 * MARGIN;
    paint(&mut run, &mut local, painted, painted, [0, 0, 255, 255]);
    // The focus outline goes around the border.
    put(&mut run, &local, (seam - SIDE - 2 * PAST, 100));
    let shown = run.state.capture(1).expect("a frame");
    assert!(shown == before, "the window shows on the second output");
    assert_eq!(at(&frame(&mut run), seam - 50, 200), RED, "the window");
    run.stop();
}

/// At scale 1.5 too a popup's margin leaves the window's border whole.
#[test]
fn no_margin_covers_a_border_at_a_fractional_scale() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    let seam = seam(&run);
    put(&mut run, &local, (seam + 151, 151));
    let (side, margin) = (100, 25);
    menu(&mut run, &mut local, (-side - 11, 0), side, margin);
    menu(&mut run, &mut local, (51, -side - 11), side, margin);
    let shown = run.state.capture(1).expect("a frame");
    let width = OUTPUTS[1].width;
    // The window's frame starts at pixel 226 or 227; the lines are two pixels wide.
    let lines = |along: &dyn Fn(i32, i32) -> (i32, i32)| {
        (260..340).all(|at| {
            let white = (220..227)
                .filter(|across| {
                    let (x, y) = along(at, *across);
                    pixel(&shown, width, x, y) == WHITE
                })
                .count();
            white == 2
        })
    };
    assert!(lines(&|at, across| (across, at)), "the left line");
    assert!(lines(&|at, across| (at + 60, across)), "the top line");
    run.stop();
}

/// A window and its menu, alone on the output: a confined client shows nothing around their
/// frames, and one outside a security context keeps both shadows.
#[test]
fn only_an_unconfined_client_shows_a_shadow() {
    for sandboxed in [true, false] {
        let mut run = Running::start(None);
        clear_the_fixture(&mut run);
        let context = sandboxed.then(|| sandbox(&run));
        let mut local = Local::connect(&mut run, context);
        local.toplevel(&mut run);
        let (_, xdg) = local.window.clone().expect("a window");
        xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
        let painted = SIDE + 2 * MARGIN;
        paint(&mut run, &mut local, painted, painted, [255, 0, 0, 255]);
        put(&mut run, &local, AT);
        menu(&mut run, &mut local, (80, 80), 100, 25);
        let shown = frame(&mut run);
        let around = |(x, y): (i32, i32), side: i32, by: i32| {
            let middle = side / 2;
            [
                (x - by, y + middle),
                (x + side + by, y + middle),
                (x + middle, y - by),
                (x + middle, y + side + by),
            ]
            .map(|(x, y)| at(&shown, x, y))
        };
        let menu = (AT.0 + 80, AT.1 + 80);
        assert_eq!(at(&shown, menu.0 + 50, menu.1 + 50), RED, "the menu");
        assert_eq!(at(&shown, AT.0 + 20, AT.1 + 20), BLUE, "the window");
        let past_the_window = around(AT, SIDE, 30);
        if sandboxed {
            assert!(past_the_window.iter().all(background), "past the window");
            assert_eq!(around(menu, 100, 20), [BLUE; 4], "past the menu");
        } else {
            assert_eq!(past_the_window, [BLUE; 4], "the window's shadow");
            assert_eq!(around(menu, 100, 20), [RED; 4], "the menu's shadow");
        }
        run.stop();
    }
}

/// A confined window at `AT`, alone on an output that blurs, with a margin around its frame.
fn on_a_blurring_output(run: &mut Running) -> Local {
    clear_the_fixture(run);
    let (mut local, _toplevel) = confined(run);
    let (_, xdg) = local.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
    let painted = SIDE + 2 * MARGIN;
    paint(run, &mut local, painted, painted, [255, 0, 0, 255]);
    put(run, &local, AT);
    on_pixman_m2(run, &mut local);
    local
}

/// A subsurface of `local`'s window, `side` by `side`, at `at` of the window's surface.
fn part(run: &mut Running, local: &mut Local, at: (i32, i32), side: i32) -> wl_surface::WlSurface {
    let (parent, _) = local.window.clone().expect("a window");
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let subcompositor: wl_subcompositor::WlSubcompositor = local.bind(1);
    let shm: wl_shm::WlShm = local.bind(1);
    let qh = local.queue.handle();
    let surface = compositor.create_surface(&qh, ());
    let subsurface = subcompositor.get_subsurface(&surface, &parent, &qh, ());
    subsurface.set_position(at.0, at.1);
    let (buffer, _) = local.buffer(&shm, side, side, [0, 0, 255, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    parent.commit();
    local.roundtrip(run);
    surface
}

/// The blurs drawn when `surface`, of `local`'s tree, asks for each of `regions` in turn.
fn blurs_of<const N: usize>(
    run: &mut Running,
    local: &mut Local,
    surface: &wl_surface::WlSurface,
    regions: [(i32, i32, i32, i32); N],
) -> [Vec<Rectangle<i32, Physical>>; N] {
    let (parent, _) = local.window.clone().expect("a window");
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let manager: ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1 = local.bind(1);
    let qh = local.queue.handle();
    let effect = manager.get_background_effect(surface, &qh, ());
    regions.map(|(x, y, w, h)| {
        let region = compositor.create_region(&qh, ());
        region.add(x, y, w, h);
        effect.set_blur_region(Some(&region));
        surface.commit();
        parent.commit();
        local.roundtrip(run);
        blur_elements(run)
    })
}

/// `(x, y, w, h)` of the output, the only blur drawn.
fn alone((x, y, w, h): (i32, i32, i32, i32)) -> Vec<Rectangle<i32, Physical>> {
    vec![Rectangle::new((x, y).into(), (w, h).into())]
}

/// A window cut to its frame is blurred where its client asks, from the corner of the whole
/// surface, and nowhere past the frame.
#[test]
fn a_window_s_blur_stays_in_its_frame() {
    let mut run = Running::start(None);
    let mut local = on_a_blurring_output(&mut run);
    let (surface, _) = local.window.clone().expect("a window");
    let painted = SIDE + 2 * MARGIN;
    let regions = [
        (MARGIN + 10, MARGIN + 20, 50, 40),
        (0, 0, MARGIN + 30, painted),
        (0, 0, MARGIN, painted),
    ];
    let [inside, across, outside] = blurs_of(&mut run, &mut local, &surface, regions);
    assert_eq!(inside, alone((AT.0 + 10, AT.1 + 20, 50, 40)), "inside");
    assert_eq!(across, alone((AT.0, AT.1, 30, SIDE)), "across the edge");
    assert_eq!(outside, [], "in the margin");
    run.stop();
}

/// So is a popup.
#[test]
fn a_popup_s_blur_stays_in_its_frame() {
    let mut run = Running::start(None);
    let mut local = on_a_blurring_output(&mut run);
    let surface = menu(&mut run, &mut local, (80, 80), 100, 25);
    let regions = [(35, 45, 50, 40), (0, 0, 55, 150), (0, 0, 25, 150)];
    let [inside, across, outside] = blurs_of(&mut run, &mut local, &surface, regions);
    let (x, y) = (AT.0 + 80, AT.1 + 80);
    assert_eq!(inside, alone((x + 10, y + 20, 50, 40)), "inside");
    assert_eq!(across, alone((x, y, 30, 100)), "across the edge");
    assert_eq!(outside, [], "in the margin");
    run.stop();
}

/// So is a subsurface that the frame cuts at its top and its left; one all in the margin has no
/// blur.
#[test]
fn a_subsurface_s_blur_stays_in_its_window_s_frame() {
    let mut run = Running::start(None);
    let mut local = on_a_blurring_output(&mut run);
    let hidden = part(&mut run, &mut local, (0, 0), 40);
    let [none] = blurs_of(&mut run, &mut local, &hidden, [(0, 0, 40, 40)]);
    assert_eq!(run.state.blurred.len(), 1, "it has a region");
    assert_eq!(none, [], "all in the margin");
    let cut = part(&mut run, &mut local, (MARGIN - 30, MARGIN - 20), 100);
    let regions = [(40, 50, 10, 10), (0, 0, 100, 100)];
    let [inside, whole] = blurs_of(&mut run, &mut local, &cut, regions);
    assert_eq!(inside, alone((AT.0 + 10, AT.1 + 30, 10, 10)), "inside");
    assert_eq!(whole, alone((AT.0, AT.1, 70, 80)), "all of it");
    run.stop();
}
