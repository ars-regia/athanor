//! OS4's trusted path (`doc_session.md` SN16, gap 2): the border on a confined client's window in
//! every state, floating, tiled, maximised and full-screen, and on no window outside a security
//! context, the agent's included; and the reveal key's name plates (`reveal.rs`), held and let
//! go, from the security context's name and never the client's title.

use super::marks::{at, clear_the_fixture, frame, BLACK, WHITE};
use super::*;
use crate::bindings::Action;
use smithay::backend::input::{InputTime, KeyState};

/// Where the tests put a window: on the first output, clear of its edges and of the fixture's.
const AT: (i32, i32) = (400, 300);
/// Where a window's plate starts inside its top left corner (`marks.rs`, `PLATE_INSET`).
pub(super) const INSET: i32 = 8;

/// A security context as the launcher creates one, naming `app_id`, made by the fixture's own
/// client.
pub(super) fn context(run: &Running, app_id: &str) -> SecurityContext {
    let (_, creator) = fixture_window(run);
    SecurityContext {
        sandbox_engine: Some("os.athanor.shell".into()),
        app_id: Some(app_id.into()),
        instance_id: None,
        creator_client_id: creator,
    }
}

/// A new window of a client, inside `context` if any, at `at`, on top and with the keyboard.
fn window_at(
    run: &mut Running,
    context: Option<SecurityContext>,
    at: (i32, i32),
) -> (Local, xdg_toplevel::XdgToplevel, smithay::desktop::Window) {
    let mut local = Local::connect(run, context);
    let toplevel = local.toplevel(run);
    let window = window_of(run, local.id.as_ref().expect("an id"));
    run.state.space.map_element(window.clone(), at, true);
    run.state.focus(&window);
    (local, toplevel, window)
}

/// Whether the border's white line is just outside the window's left edge at `x`, on row `y`,
/// with its outer black line beyond it, or just inside it where the window fills the output.
fn bordered_at(shown: &[u8], (x, y): (i32, i32)) -> bool {
    let (white, black) = if x == 0 { (1, 0) } else { (x - 2, x - 3) };
    at(shown, white, y) == WHITE && at(shown, black, y) == BLACK
}

/// A window inside a security context when `confined`, outside one otherwise, as the polkit
/// agent is: bordered in each of the four states when confined, in none otherwise.
fn trusted_border_in_every_state(confined: bool) {
    let mut run = Running::start(None);
    // Made while the fixture's window, its creator, is in the space.
    let context = confined.then(|| context(&run, "org.example.App"));
    let (fixture, _) = fixture_window(&run);
    assert!(
        run.state.minimise(&fixture),
        "the fixture's window is minimised"
    );
    let (mut local, toplevel, window) = window_at(&mut run, context, AT);
    let row = AT.1 + HEIGHT / 2;
    let what = if confined { "confined" } else { "unconfined" };

    assert_eq!(
        bordered_at(&frame(&mut run), (AT.0, row)),
        confined,
        "{what}, floating"
    );

    let output = run.state.space.outputs().next().expect("an output").clone();
    let id = run.state.active_workspace(&output).expect("a workspace");
    local.roundtrip(&mut run);
    local.client.configure = None;
    run.state.set_tiling(id, true);
    local.redraw(&mut run);
    let tile = run.state.space.element_geometry(&window).expect("mapped");
    assert_ne!((tile.loc.x, tile.loc.y), AT, "the window is tiled");
    let tiled = (tile.loc.x, tile.loc.y + tile.size.h / 2);
    assert_eq!(
        bordered_at(&frame(&mut run), tiled),
        confined,
        "{what}, tiled"
    );
    local.roundtrip(&mut run);
    local.client.configure = None;
    run.state.set_tiling(id, false);
    local.redraw(&mut run);

    local.roundtrip(&mut run);
    local.client.configure = None;
    toplevel.set_maximized();
    local.redraw(&mut run);
    let area = (OUTPUTS[0].width, OUTPUTS[0].height);
    run.until("the window is maximised", |state| {
        state.space.element_geometry(&window).map(|g| g.size) == Some(area.into())
    });
    assert_eq!(
        bordered_at(&frame(&mut run), (0, 400)),
        confined,
        "{what}, maximised"
    );

    local.roundtrip(&mut run);
    local.client.configure = None;
    toplevel.set_fullscreen(None);
    local.redraw(&mut run);
    assert!(crate::marks::whole_on(
        &window,
        run.state.space.output_geometry(&output).expect("mapped")
    ));
    assert_eq!(
        bordered_at(&frame(&mut run), (0, 400)),
        confined,
        "{what}, full-screen"
    );
    run.stop();
}

#[test]
fn trusted_border_on_a_confined_window_in_every_state() {
    trusted_border_in_every_state(true);
}

#[test]
fn trusted_border_on_no_window_outside_a_security_context() {
    trusted_border_in_every_state(false);
}

/// Presses or lets go of the key of evdev code `code`, as the backend hands it to the seat.
pub(super) fn key(run: &mut Running, code: u32, key_state: KeyState) {
    // An xkb keycode is the evdev code plus 8.
    run.state.key_input(
        (code + 8).into(),
        key_state,
        InputTime::now(),
        KeyboardSource::Physical,
    );
}

/// The plate of `name` as the output shows it at `corner`: each of its pixels in the frame.
pub(super) fn shows_plate(
    shown: &[u8],
    corner: (i32, i32),
    plate: &crate::reveal::Plate,
) -> bool {
    (0..plate.height).all(|y| {
        (0..plate.width).all(|x| {
            let i = usize::try_from((y * plate.width + x) * 4).expect("inside");
            let grey = plate.bytes[i];
            at(shown, corner.0 + x, corner.1 + y) == [grey, grey, grey, 255]
        })
    })
}

/// An X11 window, whose satellite's socket carries no security context and names nothing, is
/// bordered, and while the reveal key is held shows the plate empty: never what an unconfined
/// window, the real prompt's, shows.
#[test]
fn the_reveal_key_marks_an_x11_window_with_an_empty_plate() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let (server_end, client_end) = UnixStream::pair().expect("socket pair");
    let data = run.state.satellite_state();
    let id = run
        .state
        .display_handle
        .insert_client(server_end, data)
        .expect("client")
        .id();
    let mut x11 = Local::over(&mut run, client_end, Some(id));
    x11.toplevel(&mut run);
    let window = window_of(&run, x11.id.as_ref().expect("an id"));
    run.state.space.map_element(window.clone(), AT, true);
    run.state.focus(&window);
    x11.roundtrip(&mut run);
    let geometry = run.state.space.element_geometry(&window).expect("mapped");
    let corner = (geometry.loc.x + INSET, geometry.loc.y + INSET);
    let empty = plate_of("");
    assert!(
        !shows_plate(&frame(&mut run), corner, &empty),
        "nothing before"
    );
    for code in [KEY_LEFTMETA, KEY_LEFTALT, KEY_T] {
        key(&mut run, code, KeyState::Pressed);
    }
    let shown = frame(&mut run);
    assert!(bordered_at(
        &shown,
        (geometry.loc.x, geometry.loc.y + HEIGHT / 2)
    ));
    assert!(shows_plate(&shown, corner, &empty), "the empty plate, held");
    run.stop();
}

/// The plate a window of the fixture's width shows `name` on.
pub(super) fn plate_of(name: &str) -> crate::reveal::Plate {
    crate::reveal::plate(name, 1.0, (WIDTH - 2 * INSET, HEIGHT - 2 * INSET))
        .expect("the image's font")
}

/// While Super+Alt+T is held a confined window shows its context's name and an unconfined one
/// none; let go, the plate goes. The client is sent neither the key's press nor its release,
/// and while the session is locked the key shows nothing.
#[test]
fn the_reveal_key_shows_the_names_while_held() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let context = context(&run, "org.example.App");
    let other = (100, 500);
    let (mut agent, _, agent_window) = window_at(&mut run, None, other);
    // With a wl_keyboard, which `window_at`'s client has not, to read the keys it is sent.
    let (mut local, window) = focused_window_in(&mut run, Some(context));
    run.state.space.map_element(window.clone(), AT, true);
    run.state.focus(&window);
    local.roundtrip(&mut run);
    let inside = |run: &Running, window: &smithay::desktop::Window| {
        let geometry = run.state.space.element_geometry(window).expect("mapped");
        (geometry.loc.x + INSET, geometry.loc.y + INSET)
    };
    let corner = inside(&run, &window);
    let plate = plate_of("org.example.App");
    assert!(
        !shows_plate(&frame(&mut run), corner, &plate),
        "no plate before"
    );

    let (pressed, released) = (local.client.keys.len(), local.client.released.len());
    for code in [KEY_LEFTMETA, KEY_LEFTALT, KEY_T] {
        key(&mut run, code, KeyState::Pressed);
    }
    assert!(run.state.reveal.is_some(), "held");
    let shown = frame(&mut run);
    assert_eq!(corner, inside(&run, &window), "the window stays");
    assert!(
        shows_plate(&shown, corner, &plate),
        "the context's name, held"
    );
    let unconfined = inside(&run, &agent_window);
    assert_eq!(
        at(&shown, unconfined.0, unconfined.1),
        BLACK,
        "no plate outside a context"
    );

    key(&mut run, KEY_T, KeyState::Released);
    assert!(run.state.reveal.is_none(), "let go");
    assert!(
        !shows_plate(&frame(&mut run), corner, &plate),
        "the plate goes"
    );
    for code in [KEY_LEFTALT, KEY_LEFTMETA] {
        key(&mut run, code, KeyState::Released);
    }
    local.roundtrip(&mut run);
    assert_eq!(
        local.client.keys[pressed..],
        [KEY_LEFTMETA, KEY_LEFTALT],
        "no press of T"
    );
    assert_eq!(
        local.client.released[released..],
        [KEY_LEFTALT, KEY_LEFTMETA],
        "nor its release"
    );
    assert_eq!(run.state.fired, [Action::Reveal]);
    agent.roundtrip(&mut run);

    let (_locker, _lock) = lock_session(&mut run);
    for code in [KEY_LEFTMETA, KEY_LEFTALT, KEY_T] {
        key(&mut run, code, KeyState::Pressed);
    }
    assert!(run.state.reveal.is_none(), "locked, the key shows nothing");
    run.stop();
}

/// A confined client titles its window "Fake prompt": the plate shows the name its security
/// context gives, never the title.
#[test]
fn the_reveal_name_from_context_never_the_title() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let context = context(&run, "org.example.Other");
    let (mut local, toplevel, window) = window_at(&mut run, Some(context), AT);
    toplevel.set_title("Fake prompt".into());
    let (surface, _) = local.window.clone().expect("a window");
    surface.commit();
    local.roundtrip(&mut run);
    let client = window
        .toplevel()
        .and_then(|t| t.wl_surface().client())
        .expect("a client");
    assert_eq!(
        crate::state::context_name(&client).as_deref(),
        Some("org.example.Other")
    );

    for code in [KEY_LEFTMETA, KEY_LEFTALT, KEY_T] {
        key(&mut run, code, KeyState::Pressed);
    }
    let shown = frame(&mut run);
    let corner = (AT.0 + INSET, AT.1 + INSET);
    assert!(
        shows_plate(&shown, corner, &plate_of("org.example.Other")),
        "the context's name"
    );
    assert!(
        !shows_plate(&shown, corner, &plate_of("Fake prompt")),
        "not the title"
    );
    run.stop();
}

/// Holds Super+Alt+T.
pub(super) fn hold(run: &mut Running) {
    for code in [KEY_LEFTMETA, KEY_LEFTALT, KEY_T] {
        key(run, code, KeyState::Pressed);
    }
}

/// A confined client's cursor surface, as large as a cursor may be, cannot stand over its plate:
/// while the key is held the pointer shows the theme's cursor, and the client's again after.
#[test]
fn the_reveal_key_shows_the_theme_cursor_over_a_plate() {
    use smithay::input::pointer::{CursorIcon, CursorImageStatus};
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let context = context(&run, "org.example.Forger");
    let mut local = Local::connect(&mut run, Some(context));
    let serial = pointed_at(&mut run, &mut local);
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let shm: wl_shm::WlShm = local.bind(1);
    let qh = local.queue.handle();
    let cursor = compositor.create_surface(&qh, ());
    let side = crate::cursor::MAX_CLIENT_CURSOR;
    let (buffer, _) = local.buffer(&shm, side, side, [255, 255, 255, 255]);
    let pointer = local.pointer.clone().expect("a pointer");
    pointer.set_cursor(serial, Some(&cursor), 0, 0);
    cursor.attach(Some(&buffer), 0, 0);
    cursor.commit();
    local.roundtrip(&mut run);
    let client_cursor = |run: &Running| matches!(run.state.shown_cursor(), CursorImageStatus::Surface(_));
    assert!(client_cursor(&run), "the client's cursor, before");

    hold(&mut run);
    assert_eq!(
        run.state.shown_cursor(),
        CursorImageStatus::Named(CursorIcon::Default),
        "the theme's cursor while the key is held"
    );
    let window = window_of(&run, local.id.as_ref().expect("an id"));
    let geometry = run.state.space.element_geometry(&window).expect("mapped");
    let corner = (geometry.loc.x + INSET, geometry.loc.y + INSET);
    assert!(
        shows_plate(&frame(&mut run), corner, &plate_of("org.example.Forger")),
        "the real plate"
    );
    key(&mut run, KEY_T, KeyState::Released);
    assert!(client_cursor(&run), "the client's cursor, after");
    run.stop();
}

/// Another window's popup, placed over a window's plate, does not cover it: the plates stand
/// above every surface a client supplies.
#[test]
fn the_reveal_plate_stands_above_another_windows_popup() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let real = context(&run, "org.example.Real");
    let (_real, _real_toplevel, _real_window) = window_at(&mut run, Some(real), AT);
    let forger = context(&run, "org.example.Forger");
    let beside = (AT.0 - WIDTH - 20, AT.1);
    let (mut local, _toplevel, _window) = window_at(&mut run, Some(forger), beside);
    // A popup of 120 by 40 white pixels, centred on the window's middle and moved onto the
    // corner of the window beside it.
    let (parent, parent_xdg) = local.window.clone().expect("a window");
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let wm_base: xdg_wm_base::XdgWmBase = local.bind(1);
    let shm: wl_shm::WlShm = local.bind(1);
    let qh = local.queue.handle();
    let positioner = wm_base.create_positioner(&qh, ());
    let (w, h) = (120, 40);
    positioner.set_size(w, h);
    positioner.set_anchor_rect(0, 0, WIDTH, HEIGHT);
    let goal = (AT.0 + INSET, AT.1 + INSET);
    let centred = (beside.0 + WIDTH / 2 - w / 2, beside.1 + HEIGHT / 2 - h / 2);
    positioner.set_offset(goal.0 - centred.0, goal.1 - centred.1);
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let _popup = xdg.get_popup(Some(&parent_xdg), &positioner, &qh, ());
    local.client.configure = None;
    surface.commit();
    local.pump(&mut run, "the popup is configured", |client, _| {
        client.configure.is_some()
    });
    xdg.ack_configure(local.client.configure.take().expect("a configure"));
    let (buffer, _) = local.buffer(&shm, w, h, [255, 255, 255, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    parent.commit();
    local.roundtrip(&mut run);
    let shown = frame(&mut run);
    // Clear of the popup's rounded corner, and inside where the plate goes.
    assert_eq!(at(&shown, goal.0 + 20, goal.1 + 16), WHITE, "the popup is over the corner");

    hold(&mut run);
    assert!(
        shows_plate(&frame(&mut run), goal, &plate_of("org.example.Real")),
        "the real plate, above the popup"
    );
    run.stop();
}

/// The lock ends the reveal: the key held when the session locks shows no plate while locked,
/// nor once the session unlocks with the key still held.
#[test]
fn the_lock_ends_the_reveal() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let context = context(&run, "org.example.App");
    let (_local, _toplevel, window) = window_at(&mut run, Some(context), AT);
    let geometry = run.state.space.element_geometry(&window).expect("mapped");
    let corner = (geometry.loc.x + INSET, geometry.loc.y + INSET);
    let plate = plate_of("org.example.App");
    hold(&mut run);
    assert!(shows_plate(&frame(&mut run), corner, &plate), "held");
    let (mut locker, lock) = lock_session(&mut run);
    assert_eq!(run.state.reveal, None, "the lock ends it");
    assert!(!shows_plate(&frame(&mut run), corner, &plate), "no plate while locked");
    lock.unlock_and_destroy();
    locker.roundtrip(&mut run);
    run.until("unlocked", |state| state.lock.is_none());
    assert!(
        !shows_plate(&frame(&mut run), corner, &plate),
        "no plate after, with the key still held"
    );
    run.stop();
}

/// A window above whose shadow, pixels outside its geometry that its client still draws, reaches
/// the corner of the window below does not take that window's plate away, and the plate does not
/// stand over the shadow: it moves to the largest part of the window below that the window above
/// does not reach.
#[test]
fn the_reveal_plate_moves_off_a_shadow_above() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let below = context(&run, "org.example.Real");
    let (_below, _below_toplevel, below_window) = window_at(&mut run, Some(below), AT);
    let forger = context(&run, "org.example.Forger");
    // 200 by 100 pixels of black, of which only the left 140 are the window: the rest is its
    // shadow, and reaches 60 pixels into the window below, past its plate's corner.
    let over = (AT.0 - 140, AT.1 - 40);
    let (mut local, _toplevel, window) = window_at(&mut run, Some(forger), over);
    let (surface, xdg) = local.window.clone().expect("a window");
    xdg.set_window_geometry(0, 0, WIDTH - 60, HEIGHT);
    surface.commit();
    local.roundtrip(&mut run);
    run.state.space.map_element(window.clone(), over, true);
    let space = &run.state.space;
    assert_eq!(
        space.element_geometry(&window).map(|g| (g.loc.x, g.size.w)),
        Some((over.0, WIDTH - 60))
    );
    assert_eq!(space.element_bbox(&window).map(|b| b.loc.x + b.size.w), Some(AT.0 + 60));
    assert_eq!(space.element_geometry(&below_window).map(|g| g.loc), Some(AT.into()));

    hold(&mut run);
    let shown = frame(&mut run);
    assert!(
        !shows_plate(&shown, (AT.0 + INSET, AT.1 + INSET), &plate_of("org.example.Real")),
        "not over the shadow"
    );
    // The part to the right of the shadow, 140 by 60 pixels, is larger than the one below it,
    // 200 by 40.
    let corner = (AT.0 + 60 + INSET, AT.1 + INSET);
    let room = (WIDTH - 60 - 2 * INSET, 60 - 2 * INSET);
    let plate = crate::reveal::plate("org.example.Real", 1.0, room).expect("the image's font");
    assert!(shows_plate(&shown, corner, &plate), "the plate, off the shadow");
    run.stop();
}

/// A plate is not drawn where a window above covers it: over the window above, it would name
/// what that window shows. The window above shows its own.
#[test]
fn the_reveal_draws_no_plate_a_window_above_covers() {
    let mut run = Running::start(None);
    clear_the_fixture(&mut run);
    let below = context(&run, "org.example.Real");
    let (_below, _below_toplevel, _below_window) = window_at(&mut run, Some(below), AT);
    let forger = context(&run, "org.example.Forger");
    // Far enough up that its own plate does not reach the one below.
    let over = (AT.0 - 60, AT.1 - 60);
    let (_over, _over_toplevel, _over_window) = window_at(&mut run, Some(forger), over);
    hold(&mut run);
    let shown = frame(&mut run);
    assert!(
        !shows_plate(&shown, (AT.0 + INSET, AT.1 + INSET), &plate_of("org.example.Real")),
        "not the covered window's plate"
    );
    assert!(
        shows_plate(&shown, (over.0 + INSET, over.1 + INSET), &plate_of("org.example.Forger")),
        "the window above's own"
    );
    run.stop();
}
