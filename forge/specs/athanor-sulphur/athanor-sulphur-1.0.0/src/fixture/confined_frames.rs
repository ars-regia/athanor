//! Decision 31, "Where the border lies" (`marks.rs`): what a confined client's popup or window
//! paints around its frame does not show, and so covers no mark; and a name plate starts at the
//! corner of the rectangle the border surrounds. The blur such a client asks for (decision 35)
//! stays in its frame too, where it asks for it, and so does its input, but for a window's grips.

use super::background_effect::{blur_elements, on_pixman_m2, shm_buffer};
use super::full_screen::enter;
use super::marks::{at, clear_the_fixture, confined, frame, paint, ACCENT, WHITE};
use super::reveal::{context, hold, plate_of, shows_plate, INSET};
use super::*;
use crate::workspace::slide::{advance, DURATION};
use smithay::backend::input::TabletToolTipState;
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
pub(super) fn menu(
    run: &mut Running,
    local: &mut Local,
    offset: (i32, i32),
    side: i32,
    margin: i32,
) -> wl_surface::WlSurface {
    let (_, parent) = local.window.clone().expect("a window");
    menu_of(run, local, &parent, offset, side, margin).0
}

/// As `menu`, of `parent`, a window or a popup, from whose corner `offset` is.
fn menu_of(
    run: &mut Running,
    local: &mut Local,
    parent: &xdg_surface::XdgSurface,
    offset: (i32, i32),
    side: i32,
    margin: i32,
) -> (wl_surface::WlSurface, xdg_surface::XdgSurface) {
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
    let _popup = xdg.get_popup(Some(parent), &positioner, &qh, ());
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
    (surface, xdg)
}

/// Puts `local`'s window at `(x, y)` of the space, on top.
pub(super) fn put(run: &mut Running, local: &Local, (x, y): (i32, i32)) {
    let window = window_of(run, local.id.as_ref().expect("an id"));
    run.state.space.map_element(window.clone(), (x, y), true);
    run.state.focus(&window);
}

/// The first of `points` that is not white.
pub(super) fn not_white(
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
pub(super) fn white_line((x, y): (i32, i32), (w, h): (i32, i32)) -> Vec<(i32, i32)> {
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

/// One row of a popup's frame on the output is enough for its border, and nothing but its shadow
/// shows past it.
#[test]
fn a_popup_with_one_row_in_view_shows_its_border() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    menu(&mut run, &mut local, (0, 1 - SIDE - AT.1), SIDE, MARGIN);
    let shown = frame(&mut run);
    let below = (AT.0 + 20..AT.0 + SIDE - 20).map(|x| (x, 2));
    assert_eq!(not_white(&shown, OUTPUTS[0].width, below), None, "below it");
    assert!(unmarked(&at(&shown, AT.0 + SIDE / 2, 10)), "past it");
    run.stop();
}

/// A popup whose frame is under the bar paints nothing past the bar's zone, where its shadow is.
#[test]
fn a_popup_under_the_bar_shows_nothing_past_it() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let mut shell = Local::connect(&mut run, None);
    let _bar = shell.bar(&mut run, 30);
    let (mut local, _toplevel) = confined(&mut run);
    menu(&mut run, &mut local, (0, 25 - SIDE - AT.1), SIDE, MARGIN);
    let shown = frame(&mut run);
    let mut past =
        (30..200).flat_map(|y| (AT.0 - MARGIN..AT.0 + SIDE + MARGIN).map(move |x| (x, y)));
    let paint = past.find(|(x, y)| !unmarked(&at(&shown, *x, *y)));
    assert_eq!(paint, None, "the popup shows under the bar");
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
/// window, transparent, reaches over both from above. Its shadow may darken the outline.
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
        let outline = at(&shown, corner.0 - 1, y);
        assert!(dimmed(outline, ACCENT), "row {y}: {outline:?}");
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

/// A window and its menu, alone on the output: a confined client paints nothing around their
/// frames, where the compositor draws their shadows, and one outside a security context paints
/// both of its own.
#[test]
fn only_an_unconfined_client_paints_a_shadow() {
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
            assert!(past_the_window.iter().all(unmarked), "past the window");
            // The menu's shadow darkens the window.
            let past_the_menu = around(menu, 100, 20);
            let window = |[red, green, blue, _]: &[u8; 4]| *red < 60 && *green < 60 && *blue > 180;
            assert!(past_the_menu.iter().all(window), "{past_the_menu:?}");
        } else {
            assert_eq!(past_the_window, [BLUE; 4], "the window's shadow");
            assert_eq!(around(menu, 100, 20), [RED; 4], "the menu's shadow");
        }
        run.stop();
    }
}

/// Gives `local`'s window, at `AT`, a frame with a margin painted around it.
fn with_a_margin(run: &mut Running, local: &mut Local) {
    let (_, xdg) = local.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
    let painted = SIDE + 2 * MARGIN;
    paint(run, local, painted, painted, [255, 0, 0, 255]);
    put(run, local, AT);
}

/// A confined window at `AT`, alone on an output that blurs, with a margin around its frame.
fn on_a_blurring_output(run: &mut Running) -> Local {
    clear_the_fixture(run);
    let (mut local, _toplevel) = confined(run);
    with_a_margin(run, &mut local);
    on_pixman_m2(run, &mut local);
    local
}

/// A subsurface of `local`'s window, `side` by `side`, at `at` of the window's surface.
pub(super) fn part(
    run: &mut Running,
    local: &mut Local,
    at: (i32, i32),
    side: i32,
) -> wl_surface::WlSurface {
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

/// Puts the first output at scale 1.5.
fn scale_the_output(run: &mut Running) {
    let first = output_at(run, 0);
    let scale = smithay::output::Scale::Fractional(1.5);
    first.change_current_state(None, None, Some(scale), None);
    layer_map_for_output(&first).arrange();
    run.state.arrange_outputs();
}

/// At scale 1.5 too, with the frame's corner in the middle of a pixel: the blur is cut to the
/// pixels the frame is, and starts from those of the whole surface.
#[test]
fn a_blur_stays_in_its_frame_at_a_fractional_scale() {
    let mut run = Running::start(None);
    scale_the_output(&mut run);
    let mut local = on_a_blurring_output(&mut run);
    put(&mut run, &local, (201, 101));
    let (surface, _) = local.window.clone().expect("a window");
    let painted = SIDE + 2 * MARGIN;
    let regions = [
        (MARGIN + 10, MARGIN + 20, 50, 40),
        (0, 0, MARGIN + 30, painted),
        (0, 0, MARGIN, painted),
    ];
    let [inside, across, outside] = blurs_of(&mut run, &mut local, &surface, regions);
    // The surface starts at pixel (206, 56), the frame at (302, 152).
    assert_eq!(inside, alone((317, 182, 75, 60)), "inside");
    assert_eq!(across, alone((302, 152, 45, 390)), "across the edge");
    assert_eq!(outside, [], "in the margin");
    run.stop();
}

/// How far past its frame a confined window takes input: the grips its toolkit puts there.
const GRIP: i32 = 12;

/// An unconfined window that reaches further on every side than one at `AT` with its margin.
fn beneath(run: &mut Running) -> Local {
    clear_the_fixture(run);
    let mut below = Local::connect(run, None);
    below.toplevel(run);
    let side = SIDE + 4 * MARGIN;
    paint(run, &mut below, side, side, [0, 255, 0, 255]);
    put(run, &below, (AT.0 - 2 * MARGIN, AT.1 - 2 * MARGIN));
    below
}

/// A window at `AT` that takes input on all it paints, its margin included, over the one of
/// `beneath`.
fn over_another(run: &mut Running, sandboxed: bool) -> (Local, Local) {
    let below = beneath(run);
    let context = sandboxed.then(|| sandbox(run));
    let mut above = Local::connect(run, context);
    above.toplevel(run);
    with_a_margin(run, &mut above);
    (above, below)
}

fn client_of(surface: Option<WlSurface>) -> Option<ClientId> {
    surface?.client().map(|client| client.id())
}

fn under(run: &Running, (x, y): (i32, i32)) -> Option<WlSurface> {
    let at = Point::<i32, Logical>::from((x, y)).to_f64();
    run.state.surface_under(at).map(|(surface, _)| surface)
}

/// The client a click at `(x, y)` goes to, and the keyboard with it.
fn clicked(run: &mut Running, (x, y): (i32, i32)) -> Option<ClientId> {
    press(run, Point::<i32, Logical>::from((x, y)).to_f64());
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    let to = client_of(pointer.current_focus());
    release(run);
    assert_eq!(client_of(keyboard_focus(run)), to, "the keyboard follows");
    to
}

/// A click in the margin that a confined window does not show goes to the window seen there, but
/// for the grips along the frame, by which its client resizes it; an unconfined window, whose
/// margin shows, takes it all.
#[test]
fn a_click_past_a_confined_window_s_grips_goes_to_what_is_seen_there() {
    for sandboxed in [true, false] {
        let mut run = Running::start(None);
        let (above, below) = over_another(&mut run, sandboxed);
        for past in [1, GRIP, GRIP + 1, MARGIN] {
            let (x, y) = (AT.0 + SIDE / 2, AT.1 + SIDE / 2);
            let far = SIDE + past - 1;
            for at in [
                (AT.0 - past, y),
                (AT.0 + far, y),
                (x, AT.1 - past),
                (x, AT.1 + far),
            ] {
                put(&mut run, &above, AT);
                let through = sandboxed && past > GRIP;
                let to = if through { &below.id } else { &above.id };
                assert_eq!(
                    &clicked(&mut run, at),
                    to,
                    "{at:?}, {past} past the frame, sandboxed: {sandboxed}"
                );
            }
        }
        run.stop();
    }
}

/// A popup has no grips: what is past its frame is its window, or what is below.
#[test]
fn a_confined_popup_takes_input_in_its_frame_alone() {
    for sandboxed in [true, false] {
        let mut run = Running::start(None);
        let (mut above, below) = over_another(&mut run, sandboxed);
        let id = above.id.clone().expect("an id");
        let window = surface_of(&window_of(&run, &id));
        let y = AT.1 + 130;
        menu(&mut run, &mut above, (80, 80), 100, 25);
        let edge = AT.0 + 80;
        let popup = under(&run, (edge, y));
        assert_ne!(popup, Some(window.clone()), "the popup");
        assert_eq!(client_of(popup.clone()), above.id, "its client");
        let past = if sandboxed { Some(window) } else { popup };
        assert_eq!(under(&run, (edge - 1, y)), past, "past it");
        // Its margin is past the window's grips, and lies over the window's own margin.
        menu(&mut run, &mut above, (SIDE + 40, 80), 100, 25);
        let edge = AT.0 + SIDE + 40;
        assert_eq!(client_of(under(&run, (edge, y))), above.id, "the other");
        let past = if sandboxed { below.id } else { above.id };
        assert_eq!(client_of(under(&run, (edge - 1, y))), past, "past it");
        run.stop();
    }
}

/// A popup of a popup takes input in its own frame alone too: past it are the popup it opened
/// from and the window.
#[test]
fn a_confined_nested_popup_takes_input_in_its_frame_alone() {
    for sandboxed in [true, false] {
        let mut run = Running::start(None);
        let (mut above, _below) = over_another(&mut run, sandboxed);
        let (_, parent) = above.window.clone().expect("a window");
        let (_, first) = menu_of(&mut run, &mut above, &parent, (80, 80), 100, 25);
        menu_of(&mut run, &mut above, &first, (60, 60), 80, 20);
        let on = |x: i32, y: i32| under(&run, (AT.0 + x, AT.1 + y));
        let (window, first, nested) = (on(20, 20), on(100, 100), on(140, 150));
        assert_ne!(first, window, "the first popup");
        assert_ne!(nested, window, "the nested popup");
        assert_ne!(nested, first, "over the first");
        assert_eq!(client_of(nested.clone()), above.id, "its client");
        for (past, seen) in [((139, 150), first), ((139, 200), window)] {
            let to = if sandboxed { seen } else { nested.clone() };
            assert_eq!(on(past.0, past.1), to, "{past:?}, sandboxed: {sandboxed}");
        }
        run.stop();
    }
}

/// A maximised window has no grips: what is past its frame is what is below.
#[test]
fn a_confined_maximised_window_takes_input_in_its_frame_alone() {
    let mut run = Running::start(None);
    let below = beneath(&mut run);
    let (mut above, toplevel) = confined(&mut run);
    above.roundtrip(&mut run);
    above.client.configure = None;
    toplevel.set_maximized();
    above.redraw(&mut run);
    with_a_margin(&mut run, &mut above);
    let y = AT.1 + 70;
    for (inside, past) in [(AT.0, AT.0 - 1), (AT.0 + SIDE - 1, AT.0 + SIDE)] {
        assert_eq!(client_of(under(&run, (inside, y))), above.id, "{inside}");
        assert_eq!(client_of(under(&run, (past, y))), below.id, "{past}");
    }
    run.stop();
}

/// At scale 1.5 too, with the edges of the grips in the middle of a pixel: the pixels up to
/// there are the window's.
#[test]
fn a_confined_window_s_grips_end_at_a_fractional_scale_too() {
    let mut run = Running::start(None);
    scale_the_output(&mut run);
    let (above, below) = over_another(&mut run, true);
    put(&mut run, &above, (AT.0 + 1, AT.1 + 1));
    // The grips are from 389 to 673, pixels 583.5 to 1009.5.
    for (pixel, to) in [
        (583, &below.id),
        (584, &above.id),
        (1009, &above.id),
        (1010, &below.id),
    ] {
        let at = Point::from((f64::from(pixel) / 1.5, 400.0));
        let on = run.state.surface_under(at).map(|(surface, _)| surface);
        assert_eq!(&client_of(on), to, "pixel {pixel}");
    }
    run.stop();
}

/// A subsurface that reaches past its window's frame takes input as the window does there.
#[test]
fn a_confined_subsurface_takes_input_where_its_window_does() {
    for sandboxed in [true, false] {
        let mut run = Running::start(None);
        let (mut above, below) = over_another(&mut run, sandboxed);
        let id = above.id.clone().expect("an id");
        let window = surface_of(&window_of(&run, &id));
        part(&mut run, &mut above, (MARGIN - 30, MARGIN + 50), 60);
        let y = AT.1 + 70;
        let within = under(&run, (AT.0 - GRIP, y));
        assert_ne!(within, Some(window), "the subsurface");
        assert_eq!(client_of(within), above.id, "its client");
        let past = if sandboxed { below.id } else { above.id };
        let to = client_of(under(&run, (AT.0 - GRIP - 1, y)));
        assert_eq!(to, past, "past the grips");
        run.stop();
    }
}

/// A press inside the frame keeps the pointer for its client until the release, wherever it is
/// moved meanwhile.
#[test]
fn a_drag_out_of_a_confined_window_s_frame_stays_its_own() {
    let mut run = Running::start(None);
    let (above, below) = over_another(&mut run, true);
    let inside = Point::<i32, Logical>::from((AT.0 + 50, AT.1 + 50));
    let margin = Point::<i32, Logical>::from((AT.0 - MARGIN / 2, AT.1 + 50));
    press(&mut run, inside.to_f64());
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    run.state.pointer_to(margin.to_f64(), InputTime::now());
    assert_eq!(client_of(pointer.current_focus()), above.id, "held");
    release(&mut run);
    run.state.pointer_to(margin.to_f64(), InputTime::now());
    assert_eq!(client_of(pointer.current_focus()), below.id, "let go");
    run.stop();
}

/// A finger and a pen land where a click does.
#[test]
fn a_finger_and_a_pen_land_past_a_confined_window_s_grips_on_what_is_seen_there() {
    let mut run = Running::start(None);
    let (above, mut below) = over_another(&mut run, true);
    let margin = Point::<i32, Logical>::from((AT.0 - MARGIN / 2, AT.1 + 50)).to_f64();
    super::touch::down(&mut run, 0, margin);
    assert_eq!(client_of(keyboard_focus(&run)), below.id, "the finger");
    super::touch::up(&mut run, 0);
    put(&mut run, &above, AT);
    let (_, tool, _) = super::devices::pen_at(&mut run, &mut below, margin);
    run.state
        .tool_tip(&tool, TabletToolTipState::Down, InputTime::now());
    assert_eq!(client_of(keyboard_focus(&run)), below.id, "the pen");
    run.stop();
}

/// A full-screen window has no grips, so none on the output beside its own.
#[test]
fn a_confined_full_screen_window_takes_no_input_on_another_output() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut full, toplevel) = confined(&mut run);
    enter(&mut run, &mut full, &toplevel, None);
    let (width, height) = (OUTPUTS[0].width, OUTPUTS[0].height);
    let (_, xdg) = full.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, width, height);
    let (across, down) = (width + 2 * MARGIN, height + 2 * MARGIN);
    paint(&mut run, &mut full, across, down, [0, 0, 255, 255]);
    let seam = seam(&run);
    assert_eq!(client_of(under(&run, (seam - 1, 100))), full.id, "its own");
    assert_eq!(under(&run, (seam, 100)), None, "the output beside");
    run.stop();
}
