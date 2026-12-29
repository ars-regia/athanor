//! Decision 31, "Where the border lies" (`marks.rs`): what a confined client's popup or window
//! paints around its frame shows only where the frame does, and covers no border; and a name
//! plate starts at the corner of the rectangle the border surrounds.

use super::full_screen::enter;
use super::marks::{at, clear_the_fixture, confined, frame, paint, ACCENT, BORDER, WHITE};
use super::reveal::{context, hold, plate_of, shows_plate, INSET};
use super::*;
use crate::workspace::slide::{advance, DURATION};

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
fn menu(run: &mut Running, local: &mut Local, offset: (i32, i32), side: i32, margin: i32) {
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

/// One row of a popup's frame on the output is enough for its border, and what it paints around
/// the frame stands outside that border.
#[test]
fn a_popup_with_one_row_in_view_shows_its_border() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    menu(&mut run, &mut local, (0, 1 - SIDE - AT.1), SIDE, MARGIN);
    let shown = frame(&mut run);
    let below = (AT.0 + 20..AT.0 + SIDE - 20).map(|x| (x, 2));
    assert_eq!(not_white(&shown, OUTPUTS[0].width, below), None, "below it");
    assert_eq!(at(&shown, AT.0 + SIDE / 2, 10), RED, "the margin past it");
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

/// A border kept over a margin stays below the windows that stand above both.
#[test]
fn a_window_above_covers_a_border_kept_over_a_margin() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (_below, _kept) = confined(&mut run);
    let (mut middle, _toplevel) = confined(&mut run);
    let (_, xdg) = middle.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
    let painted = SIDE + 2 * MARGIN;
    paint(&mut run, &mut middle, painted, painted, [0, 0, 255, 255]);
    put(&mut run, &middle, (AT.0 + WIDTH + GAP, AT.1));
    let mut top = Local::connect(&mut run, None);
    top.toplevel(&mut run);
    paint(&mut run, &mut top, 100, 100, [0, 255, 0, 255]);
    let corner = (AT.0 + WIDTH - 50, AT.1 - 60);
    put(&mut run, &top, corner);
    let shown = frame(&mut run);
    let over = pixel(&shown, OUTPUTS[0].width, corner.0 + 5, corner.1 + 5);
    for y in AT.1 + 5..AT.1 + 35 {
        assert_eq!(at(&shown, AT.0 + WIDTH + 1, y), over, "on row {y}");
    }
    assert_eq!(at(&shown, AT.0 + WIDTH + 1, AT.1 + 70), WHITE, "below");
    run.stop();
}

/// The outline of the window with the keyboard goes over the border of one below, though that
/// border goes over the first's margin.
#[test]
fn a_border_kept_over_a_margin_stays_below_the_outline() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (_below, _kept) = confined(&mut run);
    let (mut above, _toplevel) = confined(&mut run);
    let (_, xdg) = above.window.clone().expect("a window");
    xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
    let painted = SIDE + 2 * MARGIN;
    paint(&mut run, &mut above, painted, painted, [0, 0, 255, 255]);
    let corner = (AT.0 + WIDTH / 2, AT.1 - 100);
    put(&mut run, &above, corner);
    let shown = frame(&mut run);
    let outline = corner.0 - BORDER - 1;
    assert_eq!(at(&shown, outline - 10, AT.1 - 2), WHITE, "the border");
    assert_eq!(at(&shown, outline, AT.1 - 2), ACCENT, "the outline");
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

/// What one frame costs with as many confined popups as keep their margins, each margin across
/// the others' borders, and with none: a measure to read, not a bound.
#[test]
#[ignore = "a measure, run by hand"]
fn measure_a_frame_of_crossed_margins() {
    for popups in [0, 4, 8, 16, 30] {
        for margin in [0, MARGIN] {
            let mut run = Running::start(None);
            clear_the_fixture(&mut run);
            let (mut local, _toplevel) = confined(&mut run);
            for n in 0..popups {
                let offset = ((n % 6) * 90 - 300, (n / 6) * 90 - 200);
                menu(&mut run, &mut local, offset, 100, margin);
            }
            frame(&mut run);
            let mut taken: Vec<_> = (0..101)
                .map(|_| {
                    let started = Instant::now();
                    frame(&mut run);
                    started.elapsed()
                })
                .collect();
            taken.sort();
            println!(
                "{popups} popups, margin {margin}: {:?} the middle frame, {:?} the longest",
                taken[50], taken[100]
            );
            run.stop();
        }
    }
}

/// With more windows and popups on an output than keep their margins, every confined one is drawn
/// in its frame alone.
#[test]
fn many_popups_show_their_frames_alone() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (mut local, _toplevel) = confined(&mut run);
    // The windows of the fixture and of the client, and a popup more than there is room for.
    for _ in 0..22 {
        menu(&mut run, &mut local, (0, 0), 20, 5);
    }
    let frames: Vec<_> = (0..9).map(|n| (40 + n * 130, 500)).collect();
    for (x, y) in &frames {
        menu(&mut run, &mut local, (x - AT.0, y - AT.1), 100, 25);
    }
    let shown = frame(&mut run);
    for (x, y) in frames {
        assert_eq!(at(&shown, x + 50, y + 50), RED, "the frame at {x}");
        assert!(background(&at(&shown, x + 50, y - 15)), "above {x}");
        assert!(background(&at(&shown, x - 10, y + 50)), "beside {x}");
        let line = white_line((x, y), (100, 100));
        assert_eq!(not_white(&shown, OUTPUTS[0].width, line), None);
    }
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

/// A menu's shadow is drawn as before: around a confined popup in view, past its border, and
/// over the whole window of a client outside a security context.
#[test]
fn a_menu_in_view_keeps_its_shadow() {
    for sandboxed in [true, false] {
        let mut run = Running::start(None);
        clear_the_fixture(&mut run);
        let context = sandboxed.then(|| sandbox(&run));
        let mut local = Local::connect(&mut run, context);
        local.toplevel(&mut run);
        put(&mut run, &local, AT);
        menu(&mut run, &mut local, (60, 60), 100, 25);
        let shown = frame(&mut run);
        let (x, y) = (AT.0 + 60, AT.1 + 60);
        for (at_x, at_y, what) in [
            (x - 20, y + 20, "over the window"),
            (x + 50, y - 20, "above"),
            (x + 120, y + 50, "past the window"),
            (x + 50, y + 120, "below"),
        ] {
            assert_eq!(at(&shown, at_x, at_y), RED, "{what}, {sandboxed}");
        }
        run.stop();
    }
}
