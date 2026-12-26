//! Super+Escape and the password request of a client marked `trusted-prompt`: the request open at
//! the press takes the keyboard again only at a click, and one opened later, as the request that
//! comes back after the unlock (LP11 of `doc_lock_and_prompts.md`), has it at once.

use super::*;

/// The layer surface of a password request.
type Request = (
    wl_surface::WlSurface,
    zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
);

/// A client marked as athanor-polkit-agent is, with a keyboard: the control center's line of the
/// allow-list, with the mark added.
fn marked(run: &mut Running) -> (Local, wl_keyboard::WlKeyboard) {
    let list = FIXTURE_ALLOW_LIST.replace(
        "athanor_toplevel_manager_v1 athanor_material_manager_v1\n",
        "athanor_toplevel_manager_v1 athanor_material_manager_v1 trusted-prompt\n",
    );
    run.state.allow_list = AllowList::parse(&list).expect("allow-list");
    let prompt = Local::control_center(run);
    let seat: wl_seat::WlSeat = prompt.bind(1);
    let keyboard = seat.get_keyboard(&prompt.queue.handle(), ());
    (prompt, keyboard)
}

/// Shows `surface` with a new buffer, after the configure its commit with none is answered with.
fn map(prompt: &mut Local, run: &mut Running, (surface, layer): &Request) {
    layer.set_size(100, 100);
    layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    assert!(prompt.answer(run, surface), "the request is configured");
    let (serial, _, _) = prompt.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let shm: wl_shm::WlShm = prompt.bind(1);
    let (buffer, _) = prompt.buffer(&shm, 100, 100, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    prompt.roundtrip(run);
}

/// Opens a password request as athanor-polkit-agent does: a new surface on the overlay layer
/// that takes the keyboard exclusively.
fn ask(prompt: &mut Local, run: &mut Running) -> Request {
    let compositor: wl_compositor::WlCompositor = prompt.bind(4);
    let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = prompt.bind(4);
    let qh = prompt.queue.handle();
    let surface = compositor.create_surface(&qh, ());
    let layer = shell.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Overlay,
        "prompt".into(),
        &qh,
        (),
    );
    let request = (surface, layer);
    map(prompt, run, &request);
    request
}

/// Whether the client that has the keyboard is `prompt`.
fn has_the_keyboard(prompt: &Local, run: &Running) -> bool {
    let focus = run
        .state
        .seat
        .get_keyboard()
        .and_then(|k| k.current_focus());
    focus.and_then(|surface| surface.client()).map(|c| c.id()) == prompt.id
}

/// The middle of a request shown.
fn centre_of_a_request(run: &Running) -> Point<f64, Logical> {
    let output = run.state.space.outputs().next().expect("an output").clone();
    let origin = run
        .state
        .space
        .output_geometry(&output)
        .expect("placed")
        .loc;
    let map = layer_map_for_output(&output);
    let open = map.layers().find(|layer| layer.namespace() == "prompt");
    let place = map
        .layer_geometry(open.expect("the request"))
        .expect("placed");
    (origin + place.loc).to_f64() + Point::from((50.0, 50.0))
}

/// Clicks a request: the serial of the press.
fn click_a_request(run: &mut Running) -> smithay::utils::Serial {
    let centre = centre_of_a_request(run);
    press(run, centre);
    release(run);
    run.state.grab_serials.button.clone().expect("a press").0
}

/// The keys `prompt` is sent of an A typed now.
fn typed(prompt: &mut Local, run: &mut Running) -> Vec<u32> {
    // The keys sent before, as the first of Super+Escape's, are not counted.
    prompt.roundtrip(run);
    prompt.client.keys.clear();
    chord(&mut run.state, &[KEY_A]);
    prompt.roundtrip(run);
    prompt.client.keys.clone()
}

/// A request open at the lock, closed by it and shown again after the unlock: whether it has
/// the keyboard, and the keys it was sent of an A typed then. `escape`: Super+Escape locks;
/// otherwise the session locks with no key, as at logind's Lock.
fn asked_again_after_the_unlock(escape: bool) -> (bool, Vec<u32>) {
    let mut run = Running::start(None);
    let (mut prompt, _keyboard) = marked(&mut run);
    let (surface, layer) = ask(&mut prompt, &mut run);
    assert!(has_the_keyboard(&prompt, &run), "the first request has it");

    if escape {
        chord(&mut run.state, &ESCAPE_CHORD);
        assert_eq!(run.state.lock_requests, 1, "Super+Escape asks for the lock");
    }
    *run.identity.lock().expect("identity") = BAR;
    *run.executable_file.lock().expect("file") = BAR_FILE;
    let mut locker = Local::connect(&mut run, None);
    let locks: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker.bind(1);
    let lock = locks.lock(&locker.queue.handle(), ());
    locker.pump(&mut run, "the session is locked", |client, _| client.locked);
    layer.destroy();
    surface.destroy();
    prompt.roundtrip(&mut run);
    lock.unlock_and_destroy();
    locker.roundtrip(&mut run);

    let _again = ask(&mut prompt, &mut run);
    let has_it = has_the_keyboard(&prompt, &run);
    let keys = typed(&mut prompt, &mut run);
    run.stop();
    (has_it, keys)
}

/// The control: locked with no key, the request that comes back has the keyboard.
#[test]
fn a_request_shown_again_after_a_lock_has_the_keyboard() {
    assert_eq!(asked_again_after_the_unlock(false), (true, vec![KEY_A]));
}

/// Locked with Super+Escape while the request was open, the one that comes back has the
/// keyboard all the same.
#[test]
fn a_request_shown_again_after_super_escape_has_the_keyboard() {
    assert_eq!(asked_again_after_the_unlock(true), (true, vec![KEY_A]));
}

/// Super+Escape with no lock after it, as when logind fails or no lock client runs: neither
/// request open at the press takes the keyboard back by itself, at a commit, mapped again or
/// when another window goes; a click on one of them gives it back, and no closed request is
/// remembered.
#[test]
fn a_request_open_at_super_escape_waits_for_a_click_when_no_lock_follows() {
    let mut run = Running::start(None);
    run.until("the window has the keyboard", |state| {
        state
            .seat
            .get_keyboard()
            .is_some_and(|k| k.current_focus().is_some())
    });
    let (mut prompt, _keyboard) = marked(&mut run);
    let first = ask(&mut prompt, &mut run);
    let second = ask(&mut prompt, &mut run);
    assert!(has_the_keyboard(&prompt, &run), "a request has it");

    chord(&mut run.state, &ESCAPE_CHORD);
    assert_eq!(run.state.lock_requests, 1, "Super+Escape asks for the lock");
    assert!(run.state.lock.is_none(), "no lock follows");
    assert!(run.state.escaped.is_empty(), "the identity is not escaped");
    let window = run
        .state
        .seat
        .get_keyboard()
        .and_then(|k| k.current_focus());
    assert!(window.is_some(), "the window has the keyboard");
    assert!(
        typed(&mut prompt, &mut run).is_empty(),
        "no key reaches a request"
    );

    first.0.commit();
    second.0.commit();
    prompt.roundtrip(&mut run);
    assert!(!has_the_keyboard(&prompt, &run), "not at a commit");
    second.0.attach(None, 0, 0);
    second.0.commit();
    prompt.roundtrip(&mut run);
    map(&mut prompt, &mut run, &second);
    assert!(!has_the_keyboard(&prompt, &run), "not mapped again");
    run.state.refocus(&window.expect("the window"));
    assert!(!has_the_keyboard(&prompt, &run), "not when a window goes");
    assert!(typed(&mut prompt, &mut run).is_empty(), "still no key");

    let centre = centre_of_a_request(&run);
    run.state.click_focus(centre);
    assert!(has_the_keyboard(&prompt, &run), "a click gives it back");
    assert_eq!(typed(&mut prompt, &mut run), [KEY_A], "and the keys");

    chord(&mut run.state, &ESCAPE_CHORD);
    assert!(!has_the_keyboard(&prompt, &run), "a second press takes it");
    for (surface, layer) in [first, second] {
        layer.destroy();
        surface.destroy();
    }
    prompt.roundtrip(&mut run);
    assert!(run.state.escaped_prompts.is_empty(), "none is remembered");
    run.stop();
}

/// A menu of a request open at Super+Escape, opened after it on the click before it, takes the
/// pointer alone, whether its client is marked `trusted-prompt` or not. A menu of a window of the
/// same client takes the keyboard, as any window's, and so does a menu of the request opened on a
/// new click on it, which hands the keyboard back to the request.
#[test]
fn a_menu_of_a_request_open_at_super_escape_waits_for_a_click() {
    for mark in [true, false] {
        let mut run = Running::start(None);
        let (mut prompt, _keyboard) = if mark {
            marked(&mut run)
        } else {
            let client = Local::control_center(&mut run);
            let seat: wl_seat::WlSeat = client.bind(1);
            let keyboard = seat.get_keyboard(&client.queue.handle(), ());
            (client, keyboard)
        };
        let other = prompt.another(&mut run, "window");
        let window = prompt.server_window(&run, &other.surface);
        let (_surface, layer) = ask(&mut prompt, &mut run);
        let request = keyboard_focus(&run);
        assert_ne!(request, Some(surface_of(&window)), "the request has it");
        let clicked = click_a_request(&mut run);
        let pointer = run.state.seat.get_pointer().expect("a pointer");
        let keyboard = run.state.seat.get_keyboard().expect("a keyboard");

        chord(&mut run.state, &ESCAPE_CHORD);
        let left = keyboard_focus(&run);
        assert_ne!(left, request, "Super+Escape takes the keyboard");
        let menu = open_popup(
            &mut run,
            &mut prompt,
            PopupParent::Layer(&layer),
            Some(clicked),
        );
        assert!(
            pointer.is_grabbed(),
            "marked {mark}: the menu has the pointer"
        );
        assert!(!keyboard.is_grabbed(), "marked {mark}: not the keyboard");
        assert_eq!(keyboard_focus(&run), left, "marked {mark}: which stays");
        close_popup(&mut run, &mut prompt, menu);
        assert_eq!(keyboard_focus(&run), left, "marked {mark}: also closed");

        run.state.focus(&window);
        let key = dock_key(&mut run, &surface_of(&window));
        let menu = open_popup(
            &mut run,
            &mut prompt,
            PopupParent::Popup(&other.xdg),
            Some(key),
        );
        assert!(keyboard.is_grabbed(), "marked {mark}: a window's menu");
        close_popup(&mut run, &mut prompt, menu);
        assert_eq!(
            keyboard_focus(&run),
            Some(surface_of(&window)),
            "marked {mark}: the window has it back"
        );
        // As each frame does: the closed menu's grab is over at the click.
        run.state.popups.cleanup();

        let clicked = click_a_request(&mut run);
        assert_eq!(keyboard_focus(&run), request, "marked {mark}: a click");
        let menu = open_popup(
            &mut run,
            &mut prompt,
            PopupParent::Layer(&layer),
            Some(clicked),
        );
        assert!(
            keyboard.is_grabbed(),
            "marked {mark}: the menu after a click"
        );
        assert_ne!(keyboard_focus(&run), request, "marked {mark}: has it");
        close_popup(&mut run, &mut prompt, menu);
        assert_eq!(
            keyboard_focus(&run),
            request,
            "marked {mark}: and hands it back"
        );
        run.stop();
    }
}
