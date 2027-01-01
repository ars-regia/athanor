//! Decision 31, "The shadow" (`marks.rs`, `shadow.rs`), read from the frame on a white wallpaper,
//! where every shadow darkens: who has one, where it starts, and what it leaves as it was.

use super::background_effect::shm_buffer;
use super::confined_frames::{menu, not_white, part, put, white_line};
use super::marks::{at, clear_the_fixture, frame, paint, BLACK, WHITE};
use super::*;

/// Where `window` puts its window.
const AT: (i32, i32) = (400, 300);
/// What the border's lines add around a frame.
const BORDER: i32 = 3;
/// How far from a frame a shadow is still read, past its border.
const NEAR: i32 = BORDER + 5;
/// The room left between a frame and one beside it, which a shadow crosses.
const GAP: i32 = 20;

/// A white surface over the first output, on the background layer.
fn wallpaper(run: &mut Running) -> Local {
    use zwlr_layer_surface_v1::Anchor;
    let mut shell = Local::connect(run, None);
    let compositor: wl_compositor::WlCompositor = shell.bind(4);
    let layers: zwlr_layer_shell_v1::ZwlrLayerShellV1 = shell.bind(4);
    let qh = shell.queue.handle();
    let surface = compositor.create_surface(&qh, ());
    let layer = layers.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Background,
        "wallpaper".into(),
        &qh,
        (),
    );
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer.set_exclusive_zone(-1);
    assert!(shell.answer(run, &surface), "the wallpaper is configured");
    let (serial, ..) = shell.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let shm: wl_shm::WlShm = shell.bind(1);
    let (width, height) = (OUTPUTS[0].width, OUTPUTS[0].height);
    let (buffer, _) = shell.buffer(&shm, width, height, [255; 4]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    shell.roundtrip(run);
    shell
}

/// The fixture with its window out of the way and with the keyboard, over the wallpaper.
fn start() -> (Running, smithay::desktop::Window, Local) {
    let mut run = Running::start(None);
    let fixture = clear_the_fixture(&mut run);
    let wallpaper = wallpaper(&mut run);
    (run, fixture, wallpaper)
}

/// A window at `AT`, without the keyboard, of a client inside a security context or not.
fn window(
    run: &mut Running,
    sandboxed: bool,
    fixture: &smithay::desktop::Window,
) -> (Local, xdg_toplevel::XdgToplevel) {
    let context = sandboxed.then(|| sandbox(run));
    let mut local = Local::connect(run, context);
    let toplevel = local.toplevel(run);
    put(run, &local, AT);
    run.state.focus(fixture);
    (local, toplevel)
}

/// Whether the wallpaper is darkened at `(x, y)`.
fn shaded(shown: &[u8], (x, y): (i32, i32)) -> bool {
    let [red, green, blue, _] = at(shown, x, y);
    red < 255 && green < 255 && blue < 255
}

/// The points `by` past the middle of each side of a frame.
fn beside((x, y): (i32, i32), (w, h): (i32, i32), by: i32) -> [(i32, i32); 4] {
    [
        (x - 1 - by, y + h / 2),
        (x + w + by, y + h / 2),
        (x + w / 2, y - 1 - by),
        (x + w / 2, y + h + by),
    ]
}

/// The frame of the first output drawn anew, whole, into a buffer of its own.
fn whole(run: &mut Running) -> Vec<u8> {
    let marks = run.state.marks();
    let output = output_at(run, 0);
    let crate::state::Backend::Headless(headless) = &mut run.state.backend else {
        panic!("the fixture runs headless");
    };
    let target = crate::capture::Target::Output(output);
    headless
        .read_back(&target, &run.state.space, &marks, None, |pixels| {
            Ok(pixels.to_vec())
        })
        .expect("a frame")
}

/// Asserts that the frame drawn from the last one is the one drawn whole.
fn assert_no_trace(run: &mut Running, what: &str) {
    let (shown, whole) = (frame(run), whole(run));
    let width = OUTPUTS[0].width as usize;
    let differs = shown
        .as_chunks::<4>()
        .0
        .iter()
        .zip(whole.as_chunks::<4>().0)
        .position(|(one, other)| one != other)
        .map(|index| (index % width, index / width));
    assert_eq!(differs, None, "{what}");
}

/// A window that shows nothing past its geometry has a shadow on every side, and so has its
/// popup, a deeper one, inside a security context or not.
#[test]
fn a_window_that_paints_to_its_geometry_has_a_shadow() {
    for sandboxed in [true, false] {
        let (mut run, fixture, _wallpaper) = start();
        let (mut local, _toplevel) = window(&mut run, sandboxed, &fixture);
        let shown = frame(&mut run);
        for point in beside(AT, (WIDTH, HEIGHT), NEAR) {
            assert!(shaded(&shown, point), "{point:?}, sandboxed: {sandboxed}");
        }
        assert_eq!(at(&shown, AT.0 + 20, AT.1 + 20), BLACK, "not on the window");
        let below = |shown: &[u8], (x, y): (i32, i32)| at(shown, x + WIDTH / 2, y + 40)[0];
        assert_eq!(below(&shown, (AT.0, AT.1 + HEIGHT)), 255, "it ends");
        // Clear of the window and of its shadow.
        menu(&mut run, &mut local, (400, 0), HEIGHT, 0);
        let shown = frame(&mut run);
        for point in beside((AT.0 + 400, AT.1), (HEIGHT, HEIGHT), NEAR) {
            assert!(shaded(&shown, point), "the popup, {point:?}");
        }
        let popup = (AT.0 + 400 - WIDTH / 2 + HEIGHT / 2, AT.1 + HEIGHT);
        assert!(below(&shown, popup) < 255, "the popup's reaches further");
        run.stop();
    }
}

/// A client outside a security context that paints past its geometry, a window or a popup, keeps
/// the shadow it paints and gets no second one; one inside a security context shows nothing
/// there, and gets it.
#[test]
fn an_unconfined_client_with_its_own_shadow_gets_no_second_one() {
    const MARGIN: i32 = 10;
    const SIDE: i32 = 120;
    for sandboxed in [true, false] {
        let (mut run, fixture, _wallpaper) = start();
        let (mut local, _toplevel) = window(&mut run, sandboxed, &fixture);
        let shown = frame(&mut run);
        assert!(shaded(&shown, (AT.0 + WIDTH / 2, AT.1 + HEIGHT + NEAR)));
        let (_, xdg) = local.window.clone().expect("a window");
        xdg.set_window_geometry(MARGIN, MARGIN, SIDE, SIDE);
        let painted = SIDE + 2 * MARGIN;
        paint(&mut run, &mut local, painted, painted, [0, 255, 0, 255]);
        put(&mut run, &local, AT);
        run.state.focus(&fixture);
        menu(&mut run, &mut local, (400, 0), SIDE, MARGIN);
        let shown = frame(&mut run);
        for corner in [AT, (AT.0 + 400, AT.1)] {
            for point in beside(corner, (SIDE, SIDE), MARGIN + 2) {
                assert_eq!(shaded(&shown, point), sandboxed, "{point:?}, {sandboxed}");
            }
        }
        run.stop();
    }
}

/// A client outside a security context that paints a margin only while its window floats, as
/// toolkits do: at each change between floating, tiled and maximised, asked for and then
/// committed, the compositor adds no shadow to the margin, and none to a tile or a maximised
/// window. The same window without a margin has one while the state it committed floats.
#[test]
fn a_change_of_state_never_shows_two_shadows() {
    for margin in [10, 0] {
        let (mut run, fixture, _wallpaper) = start();
        let (mut local, toplevel) = window(&mut run, false, &fixture);
        assert!(run.state.minimise(&fixture), "one window on the workspace");
        let output = output_at(&run, 0);
        let id = run.state.active_workspace(&output).expect("a workspace");
        // The client keeps its size in a tile and maximised, which leaves the wallpaper beside it.
        let draw = |run: &mut Running, local: &mut Local, margin: i32| {
            let (_, xdg) = local.window.clone().expect("a window");
            xdg.set_window_geometry(margin, margin, WIDTH, HEIGHT);
            let (across, down) = (WIDTH + 2 * margin, HEIGHT + 2 * margin);
            paint(run, local, across, down, [0, 255, 0, 255]);
        };
        // Past the margin and past the focus outline.
        let has_one = |run: &mut Running, local: &Local| {
            let window = window_of(run, local.id.as_ref().expect("an id"));
            let geometry = run.state.space.element_geometry(&window).expect("mapped");
            let right = geometry.loc.x + WIDTH + margin + 5;
            shaded(&frame(run), (right, geometry.loc.y + HEIGHT / 2))
        };
        draw(&mut run, &mut local, margin);
        let own = margin == 0;
        let mut committed = own;
        assert_eq!(has_one(&mut run, &local), own, "floating, margin {margin}");
        type Change<'a> = &'a dyn Fn(&mut Running);
        let steps: [(&str, Change<'_>, bool); 4] = [
            ("tiled", &|run| run.state.set_tiling(id, true), false),
            ("maximised", &|_| toplevel.set_maximized(), false),
            ("tiled again", &|_| toplevel.unset_maximized(), false),
            (
                "floating again",
                &|run| run.state.set_tiling(id, false),
                true,
            ),
        ];
        for (what, change, floats) in steps {
            local.roundtrip(&mut run);
            local.client.configure = None;
            change(&mut run);
            local.pump(&mut run, what, |client, _| client.configure.is_some());
            let asked = has_one(&mut run, &local);
            assert_eq!(asked, committed, "asked to be {what}, margin {margin}");
            let (_, xdg) = local.window.clone().expect("a window");
            xdg.ack_configure(local.client.configure.take().expect("a configure"));
            draw(&mut run, &mut local, if floats { margin } else { 0 });
            committed = floats && own;
            assert_eq!(
                has_one(&mut run, &local),
                committed,
                "{what}, margin {margin}"
            );
        }
        run.stop();
    }
}

/// A subsurface that reaches past the geometry leaves the edge to a client outside a security
/// context while it is there; a client inside one is cut to its frame, and keeps the shadow.
#[test]
fn a_subsurface_past_the_geometry_leaves_the_edge_to_an_unconfined_client() {
    for sandboxed in [true, false] {
        let (mut run, fixture, _wallpaper) = start();
        let (mut local, _toplevel) = window(&mut run, sandboxed, &fixture);
        let (_, xdg) = local.window.clone().expect("a window");
        xdg.set_window_geometry(0, 0, WIDTH, HEIGHT);
        let below = (AT.0 + WIDTH / 2, AT.1 + HEIGHT + NEAR);
        let subsurface = part(&mut run, &mut local, (-10, 20), 30);
        assert_eq!(shaded(&frame(&mut run), below), sandboxed, "{sandboxed}");
        subsurface.attach(None, 0, 0);
        subsurface.commit();
        let (parent, _) = local.window.clone().expect("a window");
        parent.commit();
        local.roundtrip(&mut run);
        assert!(shaded(&frame(&mut run), below), "once it is gone");
        run.stop();
    }
}

/// The window of one pixel that wl-copy opens for the keyboard is there to be invisible.
#[test]
fn a_one_pixel_window_has_no_shadow() {
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, false, &fixture);
    paint(&mut run, &mut local, 2, 2, [255; 4]);
    let below = (AT.0, AT.1 + 2);
    assert!(shaded(&frame(&mut run), below), "two pixels have one");
    paint(&mut run, &mut local, 1, 1, [255; 4]);
    let below = (AT.0, AT.1 + 1);
    assert!(!shaded(&frame(&mut run), below), "one has none");
    run.stop();
}

/// Ten popups over one another, beside the border of their own window, of another's or of a
/// popup, leave its lines as they were, though they darken what lies around it.
#[test]
fn a_shadow_leaves_the_border_below_it_whole() {
    const SIDE: i32 = 120;
    for below in ["its own window's", "another window's", "a popup's"] {
        let (mut run, fixture, _wallpaper) = start();
        let (mut local, _toplevel) = window(&mut run, true, &fixture);
        let (corner, size) = match below {
            "a popup's" => {
                menu(&mut run, &mut local, (WIDTH + 100, 0), SIDE, 0);
                ((AT.0 + WIDTH + 100, AT.1), (SIDE, SIDE))
            }
            _ => (AT, (WIDTH, HEIGHT)),
        };
        let mut other = None;
        if below == "another window's" {
            let (above, _toplevel) = window(&mut run, true, &fixture);
            put(&mut run, &above, (AT.0, AT.1 + 200));
            run.state.focus(&fixture);
            other = Some(above);
        }
        let before = frame(&mut run);
        let line = white_line(corner, size);
        assert_eq!(not_white(&before, OUTPUTS[0].width, line.clone()), None);
        let from = if other.is_some() {
            (AT.0, AT.1 + 200)
        } else {
            AT
        };
        let place = (corner.0 + size.0 + GAP, corner.1);
        let offset = (place.0 - from.0, place.1 - from.1);
        for _ in 0..10 {
            menu(
                &mut run,
                other.as_mut().unwrap_or(&mut local),
                offset,
                SIDE,
                0,
            );
        }
        let shown = frame(&mut run);
        assert_eq!(not_white(&shown, OUTPUTS[0].width, line), None, "{below}");
        let (x, y) = (corner.0 + size.0, corner.1 + size.1 / 2);
        for (past, colour) in [(0, BLACK), (1, WHITE), (2, BLACK)] {
            assert_eq!(at(&shown, x + past, y), colour, "{below} line {past}");
        }
        let around = at(&shown, x + NEAR, y)[0];
        assert!(around < 200, "darkened around, {below}: {around}");
        run.stop();
    }
}

/// A border that a window covers leaves no trace in the shadow of a third one above both; seen
/// through a transparent window, it stays as it was.
#[test]
fn a_shadow_shows_no_trace_of_a_covered_border() {
    const SIDE: i32 = 300;
    for transparent in [false, true] {
        let (mut run, fixture, _wallpaper) = start();
        let (_bordered, _kept) = window(&mut run, true, &fixture);
        let (mut cover, _kept) = window(&mut run, false, &fixture);
        paint(&mut run, &mut cover, SIDE, SIDE, [255; 4]);
        if transparent {
            let clear = vec![0; usize::try_from(SIDE * SIDE * 4).expect("a size")];
            let format = wl_shm::Format::Argb8888;
            let buffer = shm_buffer(&mut cover, (SIDE, SIDE), format, &clear);
            let (surface, _) = cover.window.clone().expect("a window");
            surface.attach(Some(&buffer), 0, 0);
            surface.damage(0, 0, SIDE, SIDE);
            surface.commit();
            cover.roundtrip(&mut run);
        }
        put(&mut run, &cover, (AT.0 - 50, AT.1 - 50));
        let (above, _kept) = window(&mut run, false, &fixture);
        // Its shadow falls on the lower line of the border.
        put(&mut run, &above, (AT.0, AT.1 + HEIGHT + 10));
        run.state.focus(&fixture);
        let shown = frame(&mut run);
        let row = AT.1 + HEIGHT + 1;
        let line: Vec<_> = (AT.0 + 20..AT.0 + WIDTH - 20)
            .map(|x| at(&shown, x, row))
            .collect();
        if transparent {
            assert!(line.iter().all(|px| *px == WHITE), "seen through");
        } else {
            for (x, px) in (AT.0 + 20..).zip(line) {
                assert!(shaded(&shown, (x, row)), "a trace at {x}");
                let (above, below) = (at(&shown, x, row - 1)[0], at(&shown, x, row + 1)[0]);
                assert!((below..=above).contains(&px[0]), "a trace at {x}");
            }
        }
        run.stop();
    }
}

/// A client that sets an opaque region over part of a border, and draws nothing anew, hides that
/// part, and the shadow above is whole there; once it takes the region back the shadow stays off.
#[test]
fn a_shadow_follows_an_opaque_region_alone() {
    const SIDE: i32 = 300;
    let (mut run, fixture, _wallpaper) = start();
    let (_bordered, _kept) = window(&mut run, true, &fixture);
    let (mut cover, _kept) = window(&mut run, false, &fixture);
    let compositor: wl_compositor::WlCompositor = cover.bind(4);
    let region = compositor.create_region(&cover.queue.handle(), ());
    // No element is hidden whole: everything below it would be drawn anew.
    region.add(80, 0, 80, SIDE);
    let white = vec![255; usize::try_from(SIDE * SIDE * 4).expect("a size")];
    let format = wl_shm::Format::Argb8888;
    let buffer = shm_buffer(&mut cover, (SIDE, SIDE), format, &white);
    let (surface, _) = cover.window.clone().expect("a window");
    surface.attach(Some(&buffer), 0, 0);
    surface.damage(0, 0, SIDE, SIDE);
    surface.commit();
    cover.roundtrip(&mut run);
    put(&mut run, &cover, (AT.0 - 50, AT.1 - 50));
    let (above, _kept) = window(&mut run, false, &fixture);
    put(&mut run, &above, (AT.0, AT.1 + HEIGHT + 10));
    run.state.focus(&fixture);
    let on_the_line = (AT.0 + WIDTH / 4, AT.1 + HEIGHT + 1);
    assert_eq!(at(&frame(&mut run), on_the_line.0, on_the_line.1), WHITE);
    for (region, hidden) in [(Some(&region), true), (None, false)] {
        surface.set_opaque_region(region);
        // Smithay reads the region with a buffer: the same one, without damage.
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        cover.roundtrip(&mut run);
        assert_no_trace(&mut run, &format!("hidden: {hidden}"));
        assert_eq!(shaded(&frame(&mut run), on_the_line), hidden, "{hidden}");
    }
    run.stop();
}

/// A border that moves under a shadow leaves nothing behind: what is drawn from the last frame is
/// what is drawn whole.
#[test]
fn a_border_moved_under_a_shadow_leaves_no_trace() {
    let (mut run, fixture, _wallpaper) = start();
    let (below, _toplevel) = window(&mut run, true, &fixture);
    let (above, _toplevel) = window(&mut run, false, &fixture);
    put(&mut run, &above, (AT.0, AT.1 + HEIGHT + GAP));
    run.state.focus(&fixture);
    let still = frame(&mut run);
    let moved = window_of(&run, below.id.as_ref().expect("an id"));
    for by in [1, 7, 15, 40] {
        let to = (AT.0 + by, AT.1 + by / 2);
        run.state.space.relocate_element(&moved, to);
        assert!(frame(&mut run) != still, "it moved");
        assert_no_trace(&mut run, &format!("moved by {by}"));
    }
    run.stop();
}

/// Two windows of one size share a shadow's bitmap, and each is drawn where it goes, and leaves
/// nothing where it was.
#[test]
fn two_windows_with_one_shadow_bitmap_are_damaged_apart() {
    let (mut run, fixture, _wallpaper) = start();
    let (mut one, _toplevel) = window(&mut run, false, &fixture);
    let (_other, _toplevel) = window(&mut run, false, &fixture);
    let moved = window_of(&run, one.id.as_ref().expect("an id"));
    for to in [(100, 500), (700, 100), (704, 102)] {
        run.state.space.relocate_element(&moved, to);
        let shown = frame(&mut run);
        for corner in [to, AT] {
            let below = (corner.0 + WIDTH / 2, corner.1 + HEIGHT + NEAR);
            assert!(shaded(&shown, below), "{corner:?}");
        }
        assert_no_trace(&mut run, &format!("at {to:?}"));
    }
    // Smaller, it takes another bitmap, while the other keeps the shared one: as many elements as
    // before, or everything below them would be drawn anew.
    paint(&mut run, &mut one, 60, 60, [0, 255, 0, 255]);
    assert_no_trace(&mut run, "smaller");
    run.stop();
}

/// A window whose shadow finds no room for its bitmap has none, and gets it once there is room:
/// each change is drawn from the last frame as it is drawn whole.
#[test]
fn a_shadow_without_room_is_not_drawn() {
    let (mut run, fixture, _wallpaper) = start();
    run.state.shadows.empty(true);
    let (_local, _toplevel) = window(&mut run, false, &fixture);
    let below = (AT.0 + WIDTH / 2, AT.1 + HEIGHT + NEAR);
    assert!(!shaded(&frame(&mut run), below), "without room");
    run.state.shadows.empty(false);
    assert_no_trace(&mut run, "with room");
    assert!(shaded(&frame(&mut run), below), "with room");
    run.stop();
}

/// The popups of `local`, whose window is at `from`, that make with its border 257 in sight:
/// one more than a shadow looks through, the last one, at (730, 730).
fn many_borders(run: &mut Running, local: &mut Local, from: (i32, i32)) {
    for at in 0..256 {
        let (x, y) = (10 + at % 16 * 48, 10 + at / 16 * 48);
        menu(run, local, (x - from.0, y - from.1), 40, 0);
    }
}

/// Over a border past those in sight that a shadow looks through none is drawn; elsewhere one
/// is, and so are the borders.
#[test]
fn a_shadow_over_a_border_past_those_in_sight_is_not_drawn() {
    const FROM: (i32, i32) = (1000, 300);
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, true, &fixture);
    put(&mut run, &local, FROM);
    run.state.focus(&fixture);
    many_borders(&mut run, &mut local, FROM);
    for (x, y) in [(850, 700), (1000, 60)] {
        menu(&mut run, &mut local, (x - FROM.0, y - FROM.1), 60, 0);
    }
    let shown = frame(&mut run);
    assert!(!shaded(&shown, (880, 760 + NEAR)), "over it");
    assert_eq!(at(&shown, 880, 761), WHITE, "its border");
    assert!(shaded(&shown, (1030, 120 + NEAR)), "elsewhere");
    assert_no_trace(&mut run, "past the limit");
    run.stop();
}

/// A narrow window across the sides of a border cuts them in two, and makes more of them than a
/// shadow looks through: over those past the limit none is drawn, and with that window away it is.
#[test]
fn a_shadow_over_a_cut_border_past_those_in_sight_is_not_drawn() {
    const FROM: (i32, i32) = (950, 300);
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, true, &fixture);
    put(&mut run, &local, FROM);
    run.state.focus(&fixture);
    // With the window's, every side that a shadow looks through, and none past them.
    for at in 0..255 {
        let (x, y) = (10 + at % 16 * 48, 10 + at / 16 * 48);
        menu(&mut run, &mut local, (x - FROM.0, y - FROM.1), 40, 0);
    }
    let (mut cover, _kept) = window(&mut run, false, &fixture);
    paint(&mut run, &mut cover, 5, HEIGHT + 2 * GAP, [255; 4]);
    put(&mut run, &cover, (FROM.0, 600));
    let (above, _kept) = window(&mut run, false, &fixture);
    // Beside the window, over the ends of its sides above and below.
    let to = (FROM.0 + WIDTH + BORDER + 1, FROM.1);
    put(&mut run, &above, to);
    run.state.focus(&fixture);
    let clear = (to.0 + WIDTH / 2 - GAP, to.1 + HEIGHT + NEAR);
    assert!(shaded(&frame(&mut run), clear), "every side in sight");
    let moved = window_of(&run, cover.id.as_ref().expect("an id"));
    let across = (FROM.0 + WIDTH / 2, FROM.1 - GAP);
    run.state.space.relocate_element(&moved, across);
    let shown = frame(&mut run);
    assert!(!shaded(&shown, clear), "over a side past them");
    assert_eq!(at(&shown, FROM.0 + 40, FROM.1 - 2), WHITE, "its border");
    assert_no_trace(&mut run, "cut");
    run.stop();
}

/// Borders that an opaque window covers, however many, take no shadow from what is above it.
#[test]
fn borders_covered_by_a_window_take_no_shadow_from_those_above() {
    const FROM: (i32, i32) = (850, 640);
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, true, &fixture);
    put(&mut run, &local, FROM);
    run.state.focus(&fixture);
    many_borders(&mut run, &mut local, FROM);
    let (mut cover, _toplevel) = window(&mut run, false, &fixture);
    let compositor: wl_compositor::WlCompositor = cover.bind(4);
    let region = compositor.create_region(&cover.queue.handle(), ());
    region.add(0, 0, 1100, 790);
    let (surface, _) = cover.window.clone().expect("a window");
    surface.set_opaque_region(Some(&region));
    paint(&mut run, &mut cover, 1100, 790, [255; 4]);
    put(&mut run, &cover, (0, 0));
    // The last one's shadow would lie over the borders past those looked through.
    let (above, _toplevel) = window(&mut run, false, &fixture);
    put(&mut run, &above, (600, 600));
    run.state.focus(&fixture);
    let below = (600 + WIDTH / 2, 600 + HEIGHT + NEAR);
    assert!(shaded(&frame(&mut run), below), "above the cover");
    run.stop();
}

/// A shadow over more sides of borders than it stays off is not drawn, and leaves what it would
/// lie on as it was.
#[test]
fn a_shadow_over_too_many_borders_is_not_drawn() {
    const FROM: (i32, i32) = (1000, 640);
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, true, &fixture);
    put(&mut run, &local, FROM);
    run.state.focus(&fixture);
    let mut popup = |run: &mut Running, (x, y): (i32, i32), side: i32| {
        menu(run, &mut local, (x - FROM.0, y - FROM.1), side, 0);
    };
    for at in 0..240 {
        popup(&mut run, (10 + at % 16 * 48, 10 + at / 16 * 48), 40);
    }
    let before = frame(&mut run);
    // Past its right side, clear of the others' borders.
    let beside = (800, 370);
    popup(&mut run, (240, 120), 500);
    let shown = frame(&mut run);
    assert_eq!(at(&shown, 741, 370), WHITE, "its border");
    assert_eq!(
        at(&shown, beside.0, beside.1),
        at(&before, beside.0, beside.1)
    );
    popup(&mut run, (850, 300), 60);
    let near = (850 - NEAR, 330);
    let after = frame(&mut run);
    assert!(
        at(&after, near.0, near.1)[0] < at(&shown, near.0, near.1)[0],
        "a shadow over few"
    );
    run.stop();
}

/// A popup whose frame and border are off the output casts nothing on it; one with a row of its
/// frame there does.
#[test]
fn a_popup_cut_away_casts_no_shadow() {
    const SIDE: i32 = 120;
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, true, &fixture);
    let before = frame(&mut run);
    menu(&mut run, &mut local, (0, -SIDE - BORDER - AT.1), SIDE, 0);
    assert!(frame(&mut run) == before, "off the output");
    menu(&mut run, &mut local, (0, 1 - SIDE - AT.1), SIDE, 0);
    let below = (AT.0 + SIDE / 2, NEAR + 1);
    assert!(shaded(&frame(&mut run), below), "one row in view");
    run.stop();
}

/// At a fractional scale too a shadow starts where the border ends, or the window that has none:
/// no pixel of the wallpaper is left as it was between them, on the sides and around the corners.
#[test]
fn a_shadow_meets_its_border_at_a_fractional_scale() {
    for scale in [1.25, 1.5] {
        for sandboxed in [true, false] {
            let (mut run, fixture, _wallpaper) = start();
            let first = output_at(&run, 0);
            let fractional = smithay::output::Scale::Fractional(scale);
            first.change_current_state(None, None, Some(fractional), None);
            layer_map_for_output(&first).arrange();
            run.state.arrange_outputs();
            let (mut local, _toplevel) = window(&mut run, sandboxed, &fixture);
            paint(&mut run, &mut local, WIDTH + 1, HEIGHT + 1, [0, 0, 0, 255]);
            put(&mut run, &local, (AT.0 + 1, AT.1 + 1));
            run.state.focus(&fixture);
            let shown = frame(&mut run);
            let scaled = |at: i32| (f64::from(at) * scale).round() as i32;
            let line = if sandboxed { scaled(1) * BORDER } else { 0 };
            let (left, top) = (scaled(AT.0 + 1) - line, scaled(AT.1 + 1) - line);
            let (right, bottom) = (
                scaled(AT.0 + 1) + scaled(WIDTH + 1) + line,
                scaled(AT.1 + 1) + scaled(HEIGHT + 1) + line,
            );
            // Each line from outside in ends at the first pixel that is not a shadow's.
            let what = format!("scale {scale}, sandboxed: {sandboxed}");
            let middle = ((left + right) / 2, (top + bottom) / 2);
            for (point, inside) in [
                ((left - 1, middle.1), (left, middle.1)),
                ((right, middle.1), (right - 1, middle.1)),
                ((middle.0, top - 1), (middle.0, top)),
                ((middle.0, bottom), (middle.0, bottom - 1)),
            ] {
                assert!(shaded(&shown, point), "{what}: {point:?}");
                if sandboxed {
                    assert_eq!(at(&shown, inside.0, inside.1), BLACK, "{what}: {inside:?}");
                }
            }
            for step in 0..scaled(8) {
                for (x, y) in [
                    (left + step, top + step),
                    (right - 1 - step, top + step),
                    (left + step, bottom - 1 - step),
                    (right - 1 - step, bottom - 1 - step),
                ] {
                    assert_ne!(at(&shown, x, y), WHITE, "{what}: corner at {x},{y}");
                    if at(&shown, x, y) == BLACK {
                        break;
                    }
                }
            }
            run.stop();
        }
    }
}

/// The shadow of a popup too small for whole corners has no seam: it is the same from either end,
/// and darkens towards the middle without a step back, but for the rounding of a colour.
#[test]
fn a_small_popup_s_shadow_has_no_seam() {
    let (mut run, fixture, _wallpaper) = start();
    let (mut local, _toplevel) = window(&mut run, false, &fixture);
    for (index, side) in [30, 61, 160].into_iter().enumerate() {
        let index = i32::try_from(index).expect("small");
        let corner = (800, 60 + 250 * index);
        let offset = (corner.0 - AT.0, corner.1 - AT.1);
        menu(&mut run, &mut local, offset, side, 0);
        let shown = frame(&mut run);
        for row in [corner.1 + side + 4, corner.1 + side + 30] {
            let line: Vec<u8> = (corner.0 - 100..corner.0 + side + 100)
                .map(|x| at(&shown, x, row)[1])
                .collect();
            let half = line.len() / 2;
            assert!(line[half] < 254, "a shadow under {side}: {}", line[half]);
            for (index, pair) in line[..half].windows(2).enumerate() {
                assert!(
                    pair[1] <= pair[0].saturating_add(1),
                    "{side}: a step at {index} on {row}"
                );
            }
            let back: Vec<u8> = line.iter().rev().copied().collect();
            assert_eq!(line, back, "{side}: the two ends differ on {row}");
        }
    }
    run.stop();
}

/// Under the magnifier a shadow leaves the lines whole too.
#[test]
fn a_magnified_shadow_leaves_the_border_below_it_whole() {
    let mut run = Running::start(None);
    let fixture = clear_the_fixture(&mut run);
    let (mut local, _toplevel) = window(&mut run, true, &fixture);
    let pointer = Point::<i32, Logical>::from((AT.0 + WIDTH, AT.1 + HEIGHT / 2 + 1));
    // The view follows the pointer once the change of focus is behind it.
    local.roundtrip(&mut run);
    run.state.pointer_to(pointer.to_f64(), InputTime::now());
    run.state.zoom_step(true);
    let before = frame(&mut run);
    for _ in 0..10 {
        menu(&mut run, &mut local, (WIDTH + GAP, -100), 300, 0);
    }
    let shown = frame(&mut run);
    assert!(shown != before, "the popups");
    // Every white pixel left of the popups is the window's line: nothing else is white there.
    let (width, end) = (OUTPUTS[0].width, pointer.x + BORDER + 2);
    let mut lines = 0;
    for y in 0..OUTPUTS[0].height {
        for x in 0..end {
            if at(&before, x, y) == WHITE {
                assert_eq!(pixel(&shown, width, x, y), WHITE, "at {x},{y}");
                lines += 1;
            }
        }
    }
    assert!(lines > 200, "the line is in view: {lines}");
    run.stop();
}

/// The theme's mode reaches the shadow: a dark theme's is darker.
#[test]
fn a_shadow_follows_the_mode() {
    let (mut run, fixture, _wallpaper) = start();
    let (_local, _toplevel) = window(&mut run, false, &fixture);
    let below = (AT.0 + WIDTH / 2, AT.1 + HEIGHT + NEAR);
    let light = at(&frame(&mut run), below.0, below.1)[0];
    let path = std::env::temp_dir().join(format!("athanor-shadow-{}.toml", std::process::id()));
    std::fs::write(&path, "schema = 1\nis_dark = true\n").expect("a theme");
    run.state.load_focus_theme(&path);
    let dark = at(&frame(&mut run), below.0, below.1)[0];
    assert!(dark < light && light < 255, "{dark} and {light}");
    assert_no_trace(&mut run, "the mode changed");
    std::fs::remove_file(path).expect("the file");
    run.stop();
}
