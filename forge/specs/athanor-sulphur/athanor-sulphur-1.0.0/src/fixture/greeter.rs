//! Fixtures of the greeter's mode (doc_own_stack.md OS21 and decision 41): who is admitted,
//! what the admitted greeter is offered, and which keys the mode keeps. The connections go
//! through `State::connect`, as the mode's socket hands them over.

use super::*;
use crate::bindings::Action;
use crate::greeter_mode::{Greeter, GREETER};
use std::io::Read;

/// The compositor's own scope in the fixture, the greeter's logind session.
const SCOPE: &str = "0::/user.slice/user-1000.slice/session-c1.scope\n";

/// The fixture's compositor in the greeter's mode, its scope `SCOPE`.
fn greeter_mode() -> Running {
    let mut run = Running::start(None);
    *run.identity.lock().expect("identity") = (GREETER, SCOPE);
    let greeter = Greeter::read(run.state.process.as_ref(), 1, 1000).expect("the mode");
    run.state.greeter = Some(greeter);
    run
}

/// A connection through `State::connect` as `identity` with the executable file `file`, and
/// the client's end of it.
fn connect(run: &mut Running, identity: (&'static str, &'static str), file: FileId) -> UnixStream {
    *run.identity.lock().expect("identity") = identity;
    *run.executable_file.lock().expect("file") = file;
    let (server_end, client_end) = UnixStream::pair().expect("socket pair");
    run.state.connect(server_end);
    client_end
}

/// Whether the compositor closed `stream` without sending it a byte: no global reached it.
fn closed_unsent(stream: &mut UnixStream) -> bool {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let mut byte = [0u8; 1];
    matches!(stream.read(&mut byte), Ok(0))
}

/// The warnings logged on this thread while the guard `capture` returns lives.
#[derive(Clone, Default)]
struct Warnings(Arc<Mutex<Vec<u8>>>);

impl Write for Warnings {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Warnings {
    fn capture(&self) -> tracing::subscriber::DefaultGuard {
        let writer = self.clone();
        tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_max_level(tracing::Level::WARN)
                .with_ansi(false)
                .finish(),
        )
    }

    /// The lines that close a connection to the mode.
    fn closed(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock().expect("the log"))
            .lines()
            .filter(|line| line.contains("a connection to the greeter's mode is closed"))
            .map(str::to_owned)
            .collect()
    }
}

/// Decision 41's tests: the greeter's executable, its very file, in the compositor's own
/// scope, is admitted once; the same executable in another scope or beneath a user manager,
/// another executable in the scope, an unreadable peer, another file at the greeter's path, a
/// second connection while the first is open and one after it closed are each closed at
/// connect, sent nothing, and logged once with the executable and the unit read.
#[test]
fn greeter_admission_only_the_first_greeter_in_the_scope() {
    let mut run = greeter_mode();
    let warnings = Warnings::default();
    let _guard = warnings.capture();
    for (identity, file, what, logged) in [
        (
            (GREETER, "0::/user.slice/user-1000.slice/session-c2.scope\n"),
            GREETER_FILE,
            "the greeter in another scope",
            "unit=session-c2.scope",
        ),
        (
            (
                GREETER,
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/session-c1.scope\n",
            ),
            GREETER_FILE,
            "the greeter in a scope of the user manager named as the compositor's",
            "unit=session-c1.scope",
        ),
        (
            (BAR.0, SCOPE),
            BAR_FILE,
            "another executable in the scope",
            "executable=/usr/bin/athanor-bar",
        ),
        (
            ("", SCOPE),
            GREETER_FILE,
            "an unreadable peer",
            "executable=(unreadable)",
        ),
        (
            (GREETER, SCOPE),
            FileId { dev: 1, ino: 99 },
            "another file at the greeter's path",
            "executable=/usr/bin/athanor-greeter-ui",
        ),
    ] {
        let before = warnings.closed().len();
        let mut stream = connect(&mut run, identity, file);
        assert!(closed_unsent(&mut stream), "{what}: not closed at connect");
        let lines = warnings.closed();
        assert_eq!(lines.len(), before + 1, "{what}: {lines:?}");
        assert!(lines[before].contains(logged), "{what}: {}", lines[before]);
    }
    assert!(
        !run.state.greeter.as_ref().is_some_and(Greeter::taken),
        "taken by a closed one"
    );

    let stream = connect(&mut run, (GREETER, SCOPE), GREETER_FILE);
    let greeter = Local::over(&mut run, stream, None);
    assert!(greeter.sees("wl_compositor"), "the greeter is admitted");
    assert_eq!(
        warnings.closed().len(),
        5,
        "the greeter is logged as closed"
    );

    let mut second = connect(&mut run, (GREETER, SCOPE), GREETER_FILE);
    assert!(
        closed_unsent(&mut second),
        "a second greeter while the first is open"
    );
    drop(greeter);
    let after = Instant::now() + Duration::from_millis(200);
    run.until("the greeter's connection is gone", |_| {
        Instant::now() > after
    });
    let mut third = connect(&mut run, (GREETER, SCOPE), GREETER_FILE);
    assert!(
        closed_unsent(&mut third),
        "a greeter after the first closed"
    );
    assert_eq!(warnings.closed().len(), 7);
    run.stop();
}

/// The admitted greeter is offered exactly the standard globals and the layer shell: no
/// global of the `unconfined` class and no privileged one (OS21, what the greeter is granted).
#[test]
fn greeter_globals_are_the_standard_rows_and_the_layer_shell() {
    let mut run = greeter_mode();
    let stream = connect(&mut run, (GREETER, SCOPE), GREETER_FILE);
    let greeter = Local::over(&mut run, stream, None);
    let mut expected = rows(|class| matches!(class, Class::Standard));
    expected.insert("zwlr_layer_shell_v1");
    assert_eq!(greeter.listed(), expected);
    for unconfined in rows(|class| matches!(class, Class::Unconfined)) {
        assert!(!greeter.sees(unconfined), "{unconfined}");
    }
    run.stop();
}

/// The lease device, which `rows` leaves out as the udev backend's, is hidden from the greeter
/// by the filter its global is made with, and listed by it to a client of the session.
#[test]
fn greeter_globals_hide_the_lease_device() {
    let mut run = greeter_mode();
    let (_greeter, surface) = card(&mut run);
    let greeter = surface.client().expect("the greeter's client");
    assert!(!crate::drm_lease::shown_to(&greeter), "the greeter");
    run.stop();
    let mut session = Running::start(None);
    let mut open = Local::connect(&mut session, None);
    open.toplevel(&mut session);
    let client = window_of(&session, open.id.as_ref().expect("an id"))
        .toplevel()
        .expect("a toplevel")
        .wl_surface()
        .client()
        .expect("the client");
    assert!(
        crate::drm_lease::shown_to(&client),
        "a client of the session"
    );
    session.stop();
}

/// The greeter's card, an overlay surface with the keyboard exclusive, as `card_options` maps
/// it: the client and its surface on the compositor's side.
fn card(run: &mut Running) -> (Local, WlSurface) {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let stream = connect(run, (GREETER, SCOPE), GREETER_FILE);
    let mut local = Local::over(run, stream, None);
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let shm: wl_shm::WlShm = local.bind(1);
    let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = local.bind(4);
    let seat: wl_seat::WlSeat = local.bind(1);
    let qh = local.queue.handle();
    let _keyboard = seat.get_keyboard(&qh, ());
    let surface = compositor.create_surface(&qh, ());
    let layer = shell.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Overlay,
        "athanor-greeter".into(),
        &qh,
        (),
    );
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    assert!(local.answer(run, &surface), "the card is configured");
    let (serial, width, height) = local.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let (width, height) = (
        i32::try_from(width).expect("a width"),
        i32::try_from(height).expect("a height"),
    );
    let (buffer, _) = local.buffer(&shm, width, height, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    local.pump(run, "the card has the keyboard", |_, state| {
        state
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .and_then(|s| s.client())
            .and_then(|c| crate::state::identity_of(&c))
            .is_some_and(|identity| identity.executable == Path::new(GREETER))
    });
    let held = run
        .state
        .seat
        .get_keyboard()
        .and_then(|k| k.current_focus())
        .expect("the card's surface");
    (local, held)
}

/// OS21's keys: the mode binds only the switches to a text console. Super alone, Super+Escape,
/// Super+A, Super+Alt+S and the session's other keys reach the greeter, do nothing and leave it
/// the keyboard; no lock is asked for.
#[test]
fn greeter_keys_only_the_terminal_switch_is_bound() {
    const KEY_F3: u32 = 61;
    let mut run = greeter_mode();
    let (mut greeter, surface) = card(&mut run);
    let requests = run.state.lock_requests;
    for (codes, what) in [
        (&[KEY_LEFTMETA][..], "Super"),
        (&[KEY_LEFTMETA, KEY_ESC], "Super+Escape"),
        (&[KEY_LEFTMETA, KEY_A], "Super+A"),
        (&[KEY_LEFTMETA, KEY_LEFTALT, KEY_S], "Super+Alt+S"),
        (&[KEY_LEFTMETA, KEY_LEFTALT, KEY_T], "Super+Alt+T"),
        (&[KEY_LEFTMETA, KEY_LEFTALT, KEY_ESC], "Super+Alt+Escape"),
        (
            &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_ESC],
            "Super+Shift+Escape",
        ),
        (&[KEY_LEFTMETA, KEY_EQUAL], "Super+="),
        (&[KEY_LEFTCTRL, KEY_LEFTALT, KEY_TAB], "Ctrl+Alt+Tab"),
        (&[KEY_LEFTALT, KEY_TAB], "Alt+Tab"),
    ] {
        reaches(&mut greeter, &mut run, codes, what);
        let focus = run
            .state
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus());
        assert_eq!(
            focus.as_ref(),
            Some(&surface),
            "{what}: the card keeps the keyboard"
        );
    }
    assert_eq!(run.state.lock_requests, requests, "no lock is asked for");
    acts(
        &mut greeter,
        &mut run,
        &[KEY_LEFTCTRL, KEY_LEFTALT, KEY_F3],
        Some(Action::Vt(3)),
        "Ctrl+Alt+F3",
    );
    run.stop();
}

/// The environment variable that makes `greeter_start_plan_keymap_is_the_environment_s` the
/// child's half.
const KEYMAP_CHILD: &str = "ATHANOR_SULPHUR_GREETER_KEYMAP_CHILD";

/// The mode starts no keymap reader (OS21): the keymap the greeter is sent is libxkbcommon's
/// from the `XKB_DEFAULT_*` variables the script exports. Under US-International the key right
/// of `;` is the dead acute, and a client composing it with `e`, as the greeter does, types
/// `é`. The variables are the process's, so the check runs in a child of the test binary.
#[test]
fn greeter_start_plan_keymap_is_the_environment_s() {
    use smithay::input::keyboard::xkb;
    if std::env::var_os(KEYMAP_CHILD).is_none() {
        let name = "fixture::greeter::greeter_start_plan_keymap_is_the_environment_s";
        let out = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([name, "--exact", "--test-threads=1"])
            .env(KEYMAP_CHILD, "1")
            .env("XKB_DEFAULT_LAYOUT", "us")
            .env("XKB_DEFAULT_VARIANT", "intl")
            .env_remove("XKB_DEFAULT_MODEL")
            .env_remove("XKB_DEFAULT_OPTIONS")
            .env_remove("XKB_DEFAULT_RULES")
            .output()
            .expect("the child");
        let log = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{log}");
        assert!(log.contains("1 passed"), "the child ran no test: {log}");
        return;
    }
    let mut event_loop: EventLoop<State> = EventLoop::try_new().expect("event loop");
    let display: Display<State> = Display::new().expect("display");
    let mut state =
        headless::start(&mut event_loop, display, None, &OUTPUTS).expect("headless backend");
    let keyboard = state.seat.get_keyboard().expect("a keyboard");
    let text = keyboard.with_xkb_state(&mut state, |context| {
        crate::input::keymap_text(context.xkb())
    });
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_string(
        &context,
        text,
        xkb::KEYMAP_FORMAT_TEXT_V1,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .expect("the keymap the greeter is sent");
    // KEY_APOSTROPHE, 40, as an xkb keycode.
    let sym = xkb::State::new(&keymap).key_get_one_sym(xkb::Keycode::new(40 + 8));
    assert_eq!(sym, xkb::Keysym::dead_acute);
    let table = xkb::compose::Table::new_from_locale(
        &context,
        std::ffi::OsStr::new("en_US.UTF-8"),
        xkb::compose::COMPILE_NO_FLAGS,
    )
    .expect("the compose table");
    let mut compose = xkb::compose::State::new(&table, xkb::compose::STATE_NO_FLAGS);
    compose.feed(xkb::Keysym::dead_acute);
    compose.feed(xkb::Keysym::e);
    assert_eq!(compose.status(), xkb::compose::Status::Composed);
    assert_eq!(compose.utf8().as_deref(), Some("é"));
}

/// In the greeter's mode no overview runs: the compositor keeps a three-finger swipe up or
/// down, which calls nothing and never reaches the greeter (doc_overview.md OV33); a
/// two-finger swipe still does.
#[test]
fn a_three_finger_swipe_calls_nothing_in_the_greeters_mode() {
    use wayland_protocols::wp::pointer_gestures::zv1::client::zwp_pointer_gestures_v1;
    let mut run = greeter_mode();
    let (mut greeter, _surface) = card(&mut run);
    let seat: wl_seat::WlSeat = greeter.bind(1);
    let qh = greeter.queue.handle();
    let pointer = seat.get_pointer(&qh, ());
    let gestures: zwp_pointer_gestures_v1::ZwpPointerGesturesV1 = greeter.bind(1);
    let _swipe = gestures.get_swipe_gesture(&pointer, &qh, ());
    greeter.roundtrip(&mut run);
    run.state
        .pointer_to(Point::from((100.0, 100.0)), InputTime::now());
    greeter.pump(&mut run, "the pointer enters the card", |client, _| {
        client.pointer_enter.is_some()
    });
    for (fingers, travel) in [(3, -200.0), (3, 200.0), (2, -200.0)] {
        run.state.swipe_begin(InputTime::now(), fingers);
        run.state
            .swipe_update(InputTime::now(), Point::from((0.0, travel)));
        run.state.swipe_end(InputTime::now(), false);
    }
    greeter.pump(&mut run, "the two-finger swipe arrives", |client, _| {
        client.devices.swipe_ended == 1
    });
    assert_eq!(
        greeter.client.devices.swipe_fingers,
        [2],
        "no three-finger swipe reaches the greeter"
    );
    assert!(run.state.fired.is_empty(), "{:?}", run.state.fired);
    run.stop();
}
