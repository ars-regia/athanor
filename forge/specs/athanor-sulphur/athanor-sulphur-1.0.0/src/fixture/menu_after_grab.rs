//! A window's menu opened after the compositor took the keyboard from another client's open menu:
//! at Super+Escape with no lock after it, at a lock, at a surface that takes the keyboard
//! exclusively, as its window is minimised, and at a drag, a move or a resize from the press that
//! opened it. The first menu ends there, whatever its client does, and the second opens.

use super::*;
use wayland_client::backend::protocol::ProtocolError;
use wayland_client::protocol::{wl_data_device, wl_data_device_manager};

/// What takes the keyboard from the first menu.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Taken {
    /// Super+Escape, with no lock client to take the lock.
    Escape,
    /// A lock with no key, as at logind's Lock, then the unlock.
    Lock,
    /// A surface on the overlay layer that takes the keyboard exclusively, then closes.
    Exclusive,
    /// The first menu's window minimised.
    Minimised,
}

impl Taken {
    const ALL: [Self; 4] = [Self::Escape, Self::Lock, Self::Exclusive, Self::Minimised];
}

/// The first menu.
#[derive(Clone, Copy, Debug, PartialEq)]
enum First {
    /// Its client closes it before the second opens, which is the control.
    Closed,
    /// Its client keeps it.
    Open,
    /// It has a menu of its own, which has the keyboard; its client keeps both.
    Nested,
    /// It suspends an input method's keyboard grab; its client keeps it.
    OverInputMethod,
    /// An input method asks for the keyboard while it is open; its client keeps it.
    UnderInputMethod,
}

/// A popup's xdg_popup, xdg_surface and surface, on the client's side.
type Popup = (
    xdg_popup::XdgPopup,
    xdg_surface::XdgSurface,
    wl_surface::WlSurface,
);

/// Whether a menu has the keyboard.
fn menu_has_keyboard(run: &Running) -> bool {
    use smithay::desktop::PopupKeyboardGrab;
    let keyboard = run.state.seat.get_keyboard().expect("a keyboard");
    keyboard.with_grab(|_, grab| grab.is::<PopupKeyboardGrab<State>>()) == Some(true)
}

/// A client with a `wl_keyboard`, its window, and a menu of the window that has the keyboard.
fn window_with_menu(run: &mut Running) -> (Local, WlSurface, Popup) {
    *run.identity.lock().expect("identity") = (SH, BAR.1);
    let mut client = Local::connect(run, None);
    let seat: wl_seat::WlSeat = client.bind(1);
    seat.get_keyboard(&client.queue.handle(), ());
    let window = client.another(run, "first");
    let server = client.server_window(run, &window.surface);
    run.state.focus(&server);
    let root = surface_of(&server);
    let key = dock_key(run, &root);
    let parent = PopupParent::Popup(&window.xdg);
    let menu = open_popup(run, &mut client, parent, Some(key));
    assert!(menu_has_keyboard(run), "the menu has the keyboard");
    (client, root, menu)
}

/// A client granted the session lock, and the lock it asks for, in a request not sent yet.
fn asked_lock(run: &mut Running) -> (Local, ext_session_lock_v1::ExtSessionLockV1) {
    *run.identity.lock().expect("identity") = BAR;
    *run.executable_file.lock().expect("file") = BAR_FILE;
    let locker = Local::connect(run, None);
    let locks: ext_session_lock_manager_v1::ExtSessionLockManagerV1 = locker.bind(1);
    let lock = locks.lock(&locker.queue.handle(), ());
    (locker, lock)
}

/// An exclusive surface on the overlay layer, mapped, of a client granted the layer shell.
fn exclusive(
    run: &mut Running,
) -> (
    Local,
    zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    wl_surface::WlSurface,
) {
    use zwlr_layer_surface_v1::KeyboardInteractivity;
    let mut client = Local::control_center(run);
    let compositor: wl_compositor::WlCompositor = client.bind(4);
    let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = client.bind(4);
    let shm: wl_shm::WlShm = client.bind(1);
    let qh = client.queue.handle();
    let surface = compositor.create_surface(&qh, ());
    let overlay = zwlr_layer_shell_v1::Layer::Overlay;
    let layer = shell.get_layer_surface(&surface, None, overlay, "exclusive".into(), &qh, ());
    layer.set_size(100, 100);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    assert!(client.answer(run, &surface), "the surface is configured");
    let (serial, _, _) = client.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let (buffer, _) = client.buffer(&shm, 100, 100, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    client.roundtrip(run);
    (client, layer, surface)
}

/// Whether the last popup grab goes on.
fn grab_goes_on(run: &Running) -> bool {
    let grab = run.state.popup_grab.as_ref();
    grab.is_some_and(|grab| !grab.has_ended())
}

/// Locks the session with no key, and unlocks it.
fn lock_and_unlock(run: &mut Running) {
    let (mut locker, lock) = asked_lock(run);
    locker.pump(run, "the session is locked", |client, _| client.locked);
    lock.unlock_and_destroy();
    locker.roundtrip(run);
    assert!(run.state.lock.is_none(), "unlocked");
}

/// How many popups of `root` are open.
fn open_popups(root: &WlSurface) -> usize {
    smithay::desktop::PopupManager::popups_for_surface(root).count()
}

/// A bar that never takes the keyboard, and its menu opened with a click, which has the pointer
/// alone.
fn bar_with_menu(run: &mut Running) -> (Local, WlSurface, Popup) {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    *run.identity.lock().expect("identity") = BAR;
    let top = Anchor::Top | Anchor::Left | Anchor::Right;
    let (mut bar, root, layer) = top_surface_on(run, "bar", top, KeyboardInteractivity::None, None);
    press(run, Point::from((20.0, 10.0)));
    release(run);
    let (serial, _) = run.state.grab_serials.button.clone().expect("a press");
    let menu = open_popup(run, &mut bar, PopupParent::Layer(&layer), Some(serial));
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    assert!(pointer.is_grabbed(), "the menu has the pointer");
    assert!(!menu_has_keyboard(run), "and not the keyboard");
    (bar, root, menu)
}

/// Opens a menu of the window `parent` on `serial`: the protocol error that ends its client, if
/// the compositor answers with one.
fn menu(
    run: &mut Running,
    client: &mut Local,
    parent: &xdg_surface::XdgSurface,
    serial: smithay::utils::Serial,
) -> Option<ProtocolError> {
    let compositor: wl_compositor::WlCompositor = client.bind(4);
    let wm_base: xdg_wm_base::XdgWmBase = client.bind(1);
    let seat: wl_seat::WlSeat = client.bind(1);
    let qh = client.queue.handle();
    let positioner = wm_base.create_positioner(&qh, ());
    positioner.set_size(40, 40);
    positioner.set_anchor_rect(0, 0, 1, 1);
    let surface = compositor.create_surface(&qh, ());
    let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
    let popup = xdg.get_popup(Some(parent), &positioner, &qh, ());
    popup.grab(&seat, serial.into());
    client.client.configure = None;
    surface.commit();
    client.connection.flush().expect("flush");
    let started = Instant::now();
    loop {
        if let Some(error) = client.connection.protocol_error() {
            return Some(error);
        }
        if let Some(guard) = client.queue.prepare_read() {
            drop(guard.read());
        }
        if client.connection.protocol_error().is_none() {
            client
                .queue
                .dispatch_pending(&mut client.client)
                .expect("client dispatch");
        }
        if client.client.configure.is_some() {
            return None;
        }
        assert!(started.elapsed() < TIMEOUT, "neither a menu nor an error");
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
        crate::after_dispatch(&mut run.state);
    }
}

/// The menu the keyboard is to be `taken` from, with its client and its root. At Super+Escape it
/// is of an exclusive surface, the only one that loses the keyboard there.
fn menu_to_lose(run: &mut Running, taken: Taken) -> (Local, WlSurface, Popup) {
    if taken != Taken::Escape {
        return window_with_menu(run);
    }
    let (mut client, layer, _surface) = exclusive(run);
    let seat: wl_seat::WlSeat = client.bind(1);
    seat.get_keyboard(&client.queue.handle(), ());
    let root = keyboard_focus(run).expect("the exclusive surface");
    let key = dock_key(run, &root);
    let menu = open_popup(run, &mut client, PopupParent::Layer(&layer), Some(key));
    (client, root, menu)
}

/// Takes the keyboard from the menu of `root`, as `taken` says.
fn take(run: &mut Running, taken: Taken, root: &WlSurface) {
    match taken {
        Taken::Escape => {
            chord(&mut run.state, &ESCAPE_CHORD);
            assert!(run.state.lock.is_none(), "no lock follows");
        }
        Taken::Lock => lock_and_unlock(run),
        Taken::Minimised => {
            let window = run.state.window_for(root).expect("the first window");
            assert!(run.state.minimise(&window), "minimised");
        }
        Taken::Exclusive => {
            let (mut client, layer, surface) = exclusive(run);
            layer.destroy();
            surface.destroy();
            client.roundtrip(run);
        }
    }
}

/// The menu `kind` open in one client, the keyboard `taken` from it, then a menu of another
/// client's window opened with a key: the error the second client ends with.
fn second_menu(taken: Taken, kind: First) -> Option<String> {
    let mut run = Running::start(None);
    let with_input_method = matches!(kind, First::OverInputMethod | First::UnderInputMethod);
    let mut input_method = with_input_method.then(|| {
        let mut client = Local::connect(&mut run, None);
        let method = SimulatedInputMethod::new(&mut client, &mut run);
        (client, method)
    });
    if let (First::OverInputMethod, Some((client, method))) = (kind, &mut input_method) {
        method.grab_keyboard(client, &mut run);
        assert!(run.state.input_method_grabbed(), "the input method's grab");
    }
    *run.identity.lock().expect("identity") = (SH, BAR.1);
    let mut second = Local::connect(&mut run, None);
    let keyboard: wl_seat::WlSeat = second.bind(1);
    keyboard.get_keyboard(&second.queue.handle(), ());
    let window = second.another(&mut run, "second");
    let server = second.server_window(&run, &window.surface);

    let (mut first, root, first_menu) = menu_to_lose(&mut run, taken);
    if kind == First::Nested {
        let outer = keyboard_focus(&run);
        let key = dock_key(&mut run, &root);
        let parent = PopupParent::Popup(&first_menu.1);
        open_popup(&mut run, &mut first, parent, Some(key));
        assert_ne!(keyboard_focus(&run), outer, "the inner menu has it");
    }
    if let (First::UnderInputMethod, Some((client, method))) = (kind, &mut input_method) {
        method.grab_keyboard(client, &mut run);
    }
    assert!(
        menu_has_keyboard(&run),
        "{taken:?}: the first menu has the keyboard"
    );

    take(&mut run, taken, &root);
    assert!(!menu_has_keyboard(&run), "{taken:?}: the keyboard is taken");
    // The client reads what it was sent meanwhile, and keeps its menu.
    first.roundtrip(&mut run);
    if kind == First::Closed {
        close_popup(&mut run, &mut first, first_menu);
        // As each frame does.
        run.state.popups.cleanup();
    }

    run.state.focus(&server);
    let key = dock_key(&mut run, &surface_of(&server));
    let error = menu(&mut run, &mut second, &window.xdg, key);
    run.stop();
    error.map(|error| error.to_string())
}

/// The control: the first menu closed by its client, the second opens.
#[test]
fn a_menu_opens_after_another_client_closed_its_own() {
    for taken in Taken::ALL {
        assert_eq!(second_menu(taken, First::Closed), None, "{taken:?}");
    }
}

/// The first menu is of an exclusive surface that Super+Escape took the keyboard from.
#[test]
fn a_menu_opens_after_super_escape_left_another_open() {
    assert_eq!(second_menu(Taken::Escape, First::Open), None);
}

/// The first menu was open when the session locked.
#[test]
fn a_menu_opens_after_an_unlock_with_another_still_open() {
    assert_eq!(second_menu(Taken::Lock, First::Open), None);
}

/// The first menu was open when a surface took the keyboard exclusively.
#[test]
fn a_menu_opens_after_an_exclusive_surface_with_another_still_open() {
    assert_eq!(second_menu(Taken::Exclusive, First::Open), None);
}

/// The first menu had a menu of its own open.
#[test]
fn a_menu_opens_after_nested_ones_lost_the_keyboard() {
    for taken in Taken::ALL {
        assert_eq!(second_menu(taken, First::Nested), None, "{taken:?}");
    }
}

/// The first menu had suspended an input method's keyboard grab, or kept the keyboard when an
/// input method asked for it.
#[test]
fn a_menu_opens_after_one_over_an_input_method_lost_the_keyboard() {
    for kind in [First::OverInputMethod, First::UnderInputMethod] {
        for taken in Taken::ALL {
            assert_eq!(second_menu(taken, kind), None, "{taken:?}, {kind:?}");
        }
    }
}

/// The first menu's window was minimised.
#[test]
fn a_menu_opens_after_a_minimised_window_left_another_open() {
    assert_eq!(second_menu(Taken::Minimised, First::Open), None);
}

/// The keyboard leaves a menu before the menu is told to close. A client that hands the keyboard
/// back to its window as its menu closes, as Sal does, would else show the focus there with the
/// keyboard elsewhere: the menu's `leave` would come for a surface that is gone.
#[test]
fn the_keyboard_leaves_a_menu_before_it_closes() {
    let mut late = Vec::new();
    for taken in Taken::ALL {
        let mut run = Running::start(None);
        let (mut client, root, (popup, _, surface)) = menu_to_lose(&mut run, taken);
        client.client.menu_log.clear();

        take(&mut run, taken, &root);

        client.roundtrip(&mut run);
        let log = std::mem::take(&mut client.client.menu_log);
        let at = |event| log.iter().position(|seen| *seen == event);
        let left = at(("leave", surface.id().protocol_id()));
        let done = at(("done", popup.id().protocol_id()));
        assert!(left.is_some() && done.is_some(), "{taken:?}: {log:?}");
        if left > done {
            late.push((taken, log));
        }
        run.stop();
    }
    assert!(late.is_empty(), "{late:?}");
}

/// The first menu was a bar's, which holds the pointer alone, when the session locked.
#[test]
fn a_menu_opens_after_an_unlock_with_a_bars_menu_still_open() {
    let mut run = Running::start(None);
    let (_bar, bar_surface, _menu) = bar_with_menu(&mut run);
    *run.identity.lock().expect("identity") = (SH, BAR.1);
    let mut second = Local::connect(&mut run, None);
    let seat: wl_seat::WlSeat = second.bind(1);
    seat.get_keyboard(&second.queue.handle(), ());
    let window = second.another(&mut run, "second");
    let server = second.server_window(&run, &window.surface);
    assert_eq!(open_popups(&bar_surface), 1, "the bar's menu is open");

    lock_and_unlock(&mut run);

    run.state.focus(&server);
    let key = dock_key(&mut run, &surface_of(&server));
    let error = menu(&mut run, &mut second, &window.xdg, key);
    assert_eq!(error.map(|error| error.to_string()), None);
    run.stop();
}

/// Minimising a window closes its own menus alone: another window's stays open, with the
/// keyboard.
#[test]
fn a_minimised_window_leaves_another_windows_menu_open() {
    let mut run = Running::start(None);
    let (_other, minimised) = focused_window(&mut run);
    let (mut client, root, _menu) = window_with_menu(&mut run);

    assert!(run.state.minimise(&minimised), "the other is minimised");

    client.roundtrip(&mut run);
    assert_eq!(open_popups(&root), 1, "the menu is open");
    assert!(menu_has_keyboard(&run), "and has the keyboard");
    assert!(grab_goes_on(&run), "and its grab goes on");
    run.stop();
}

/// A menu refused its grab, as another one holds the pointer, is shown without it. Neither the
/// end of that grab nor the menu's closing touches the menu another client opens next.
#[test]
fn a_refused_menu_leaves_the_next_one_alone() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let mut run = Running::start(None);
    let top = Anchor::Top | Anchor::Left | Anchor::Right;
    let none = KeyboardInteractivity::None;
    let (mut bar, bar_surface, layer) = top_surface_on(&mut run, "bar", top, none, None);
    // BTN_RIGHT, while the left button holds the pointer.
    let right = |run: &mut Running, state| run.state.button_input(0x111, state, InputTime::now());
    press(&mut run, Point::from((20.0, 10.0)));
    right(&mut run, ButtonState::Pressed);
    let (serial, _) = run.state.grab_serials.button.clone().expect("a press");
    let parent = PopupParent::Layer(&layer);
    let refused = open_popup(&mut run, &mut bar, parent, Some(serial));
    assert!(run.state.popup_grab.is_some(), "the grab is remembered");
    assert!(!grab_goes_on(&run), "and has ended");
    right(&mut run, ButtonState::Released);
    release(&mut run);

    let (_client, root, _menu) = window_with_menu(&mut run);
    let focus = keyboard_focus(&run);
    let untouched = |run: &Running, after: &str| {
        assert_eq!(open_popups(&root), 1, "{after}: the menu is open");
        assert!(menu_has_keyboard(run), "{after}: and has the keyboard");
        assert_eq!(keyboard_focus(run), focus, "{after}: where it was");
        assert!(grab_goes_on(run), "{after}: and its grab goes on");
    };
    run.state.dismiss_popups_of(&bar_surface);
    untouched(&run, "the refused menu dismissed");
    close_popup(&mut run, &mut bar, refused);
    untouched(&run, "the refused menu closed");
    run.stop();
}

/// Minimising a window whose menu has closed leaves open the menu a bar opened next, which has
/// the pointer alone.
#[test]
fn a_minimised_window_leaves_a_later_bars_menu_open() {
    let mut run = Running::start(None);
    let (mut client, root, menu) = window_with_menu(&mut run);
    close_popup(&mut run, &mut client, menu);
    run.state.popups.cleanup();
    let (_bar, bar_surface, _menu) = bar_with_menu(&mut run);

    let window = run.state.window_for(&root).expect("the window");
    assert!(run.state.minimise(&window), "minimised");

    assert_eq!(open_popups(&bar_surface), 1, "the bar's menu is open");
    assert!(grab_goes_on(&run), "and its grab goes on");
    run.stop();
}

/// A surface that takes the keyboard exclusively takes none from a bar's menu, which has the
/// pointer alone and stays open.
#[test]
fn an_exclusive_surface_leaves_a_bars_menu_open() {
    let mut run = Running::start(None);
    let (_bar, bar_surface, _menu) = bar_with_menu(&mut run);

    let (_client, _layer, _surface) = exclusive(&mut run);

    assert_eq!(open_popups(&bar_surface), 1, "the menu is open");
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    assert!(pointer.is_grabbed(), "and has the pointer");
    assert!(grab_goes_on(&run), "and its grab goes on");
    run.stop();
}

/// A lock with a menu open gives the keyboard to no window on its way: neither the menu's client
/// nor another one is sent an `enter`, and the keyboard is on no surface until the lock's.
#[test]
fn a_lock_with_a_menu_open_gives_no_window_the_keyboard() {
    let mut run = Running::start(None);
    let (mut other, _) = focused_window(&mut run);
    let (mut client, _, _menu) = window_with_menu(&mut run);
    client.roundtrip(&mut run);
    other.roundtrip(&mut run);
    let entered = |client: &Local| client.client.keyboard_entered.clone();
    let before = (entered(&client), entered(&other));
    assert!(!before.0.is_empty(), "the menu's client had the keyboard");
    assert!(!before.1.is_empty(), "the other client had it before");

    let (mut locker, _lock) = asked_lock(&mut run);
    locker.pump(&mut run, "the session is locked", |client, _| client.locked);

    assert_eq!(keyboard_focus(&run), None, "no lock surface yet");
    client.roundtrip(&mut run);
    other.roundtrip(&mut run);
    assert_eq!((entered(&client), entered(&other)), before);
    run.stop();
}

/// A lock with a menu open waits for nothing from the menu's client, which reads nothing it is
/// sent, or is gone: the lock is taken in the dispatch that reads its request.
#[test]
fn a_lock_waits_for_nothing_from_an_open_menus_client() {
    for gone in [false, true] {
        let mut run = Running::start(None);
        let (client, _, menu) = window_with_menu(&mut run);
        let (mut locker, _lock) = asked_lock(&mut run);
        assert!(menu_has_keyboard(&run), "gone: {gone}: still open");
        let _kept = (!gone).then_some((client, menu));

        locker.connection.flush().expect("flush");
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");

        assert!(run.state.lock.is_some(), "gone: {gone}: locked at once");
        assert!(!menu_has_keyboard(&run), "gone: {gone}: the menu lost it");
        locker.pump(&mut run, "the lock is confirmed", |client, _| client.locked);
        run.stop();
    }
}

/// What a client starts from a press it was sent.
#[derive(Clone, Copy, Debug)]
enum Started {
    /// A drag, with no source: one inside the client.
    Drag,
    /// A move of its window.
    Move,
    /// A resize of its window.
    Resize,
}

impl Started {
    const ALL: [Self; 3] = [Self::Drag, Self::Move, Self::Resize];
}

/// A client's window with a press still held, and the menu opened on it, which has the keyboard.
struct Pressed {
    client: Local,
    toplevel: xdg_toplevel::XdgToplevel,
    device: wl_data_device::WlDataDevice,
    /// The window's surface in the compositor.
    root: WlSurface,
    menu: Option<Popup>,
    /// The press.
    serial: u32,
}

impl Pressed {
    fn new(run: &mut Running) -> Self {
        let mut pressed = Self::with_no_menu(run);
        let (_, xdg) = pressed.client.window.clone().expect("a window");
        let parent = PopupParent::Popup(&xdg);
        let serial = Some(pressed.serial.into());
        pressed.menu = Some(open_popup(run, &mut pressed.client, parent, serial));
        assert!(menu_has_keyboard(run), "the menu has the keyboard");
        assert!(menu_has_pointer(run), "and the pointer");
        pressed
    }

    fn with_no_menu(run: &mut Running) -> Self {
        let mut client = Local::connect(run, None);
        let toplevel = client.toplevel(run);
        let seat = client.seat.clone().expect("a seat");
        let manager: wl_data_device_manager::WlDataDeviceManager = client.bind(3);
        let device = manager.get_data_device(&seat, &client.queue.handle(), ());
        let id = client.id.clone().expect("an id");
        let root = surface_of(&window_of(run, &id));
        let serial = Self::press(run, &mut client, (60.0, 60.0));
        Self {
            client,
            toplevel,
            device,
            root,
            menu: None,
            serial,
        }
    }

    /// Presses the left button at `at` in `client`'s window: the press's serial.
    fn press(run: &mut Running, client: &mut Local, at: (f64, f64)) -> u32 {
        let id = client.id.clone().expect("an id");
        let at = location_of(run, &id).to_f64() + Point::from(at);
        client.client.button = None;
        press(run, at);
        client.pump(run, "the press", |client, _| client.button.is_some());
        client.client.button.expect("a press")
    }

    /// Asks for `started` from the press `serial`, a drag from the surface `origin`.
    fn start(
        &mut self,
        run: &mut Running,
        started: Started,
        serial: u32,
        origin: &wl_surface::WlSurface,
    ) {
        let seat = self.client.seat.clone().expect("a seat");
        match started {
            Started::Drag => self.device.start_drag(None, origin, None, serial),
            Started::Move => self.toplevel._move(&seat, serial),
            Started::Resize => {
                let edges = xdg_toplevel::ResizeEdge::BottomRight;
                self.toplevel.resize(&seat, serial, edges);
            }
        }
        self.client.roundtrip(run);
    }

    /// Asserts that the menu is open, with the keyboard and the pointer.
    fn assert_untouched(&self, run: &Running, after: &str) {
        assert_eq!(open_popups(&self.root), 1, "{after}: the menu is open");
        assert!(menu_has_keyboard(run), "{after}: and has the keyboard");
        assert!(menu_has_pointer(run), "{after}: and the pointer");
        assert!(grab_goes_on(run), "{after}: and its grab goes on");
    }
}

/// Whether a menu has the pointer.
fn menu_has_pointer(run: &Running) -> bool {
    use smithay::desktop::PopupPointerGrab;
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    pointer.with_grab(|_, grab| grab.is::<PopupPointerGrab<State>>()) == Some(true)
}

/// `started` from the press that opened a menu, then a menu of another client's window opened
/// with a key: the error the second client ends with.
fn menu_after(started: Started) -> Option<String> {
    let mut run = Running::start(None);
    let mut second = Local::connect(&mut run, None);
    let seat: wl_seat::WlSeat = second.bind(1);
    seat.get_keyboard(&second.queue.handle(), ());
    let window = second.another(&mut run, "second");
    let server = second.server_window(&run, &window.surface);
    let mut first = Pressed::new(&mut run);
    let (surface, _) = first.client.window.clone().expect("a window");

    first.start(&mut run, started, first.serial, &surface);
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    assert!(pointer.is_grabbed(), "{started:?} goes on");
    assert!(!menu_has_pointer(&run), "{started:?} has the pointer");
    assert!(!menu_has_keyboard(&run), "{started:?}: the keyboard left");
    release(&mut run);
    first.client.roundtrip(&mut run);
    assert!(!pointer.is_grabbed(), "{started:?} is over");

    run.state.focus(&server);
    let key = dock_key(&mut run, &surface_of(&server));
    let error = menu(&mut run, &mut second, &window.xdg, key);
    run.stop();
    error.map(|error| error.to_string())
}

/// A drag, a move or a resize from the press that opened a menu gives the keyboard back to the
/// menu's window, after the menu is told to close.
#[test]
fn a_drag_move_or_resize_gives_the_menus_window_the_keyboard() {
    for started in Started::ALL {
        let mut run = Running::start(None);
        let mut first = Pressed::new(&mut run);
        let seat = first.client.seat.clone().expect("a seat");
        seat.get_keyboard(&first.client.queue.handle(), ());
        first.client.roundtrip(&mut run);
        let (surface, _) = first.client.window.clone().expect("a window");
        let (popup, _, _) = first.menu.clone().expect("a menu");

        first.start(&mut run, started, first.serial, &surface);

        let log = &first.client.client.menu_log;
        let done = ("done", popup.id().protocol_id());
        assert!(log.contains(&done), "{started:?}: {log:?}");
        let entered = ("enter", surface.id().protocol_id());
        assert_eq!(log.last(), Some(&entered), "{started:?}: {log:?}");
        assert_eq!(keyboard_focus(&run).as_ref(), Some(&first.root));
        run.stop();
    }
}

/// The press that opened the first menu dragged something.
#[test]
fn a_menu_opens_after_a_drag_from_the_press_of_another() {
    assert_eq!(menu_after(Started::Drag), None);
}

/// The press that opened the first menu moved its window.
#[test]
fn a_menu_opens_after_a_move_from_the_press_of_another() {
    assert_eq!(menu_after(Started::Move), None);
}

/// The press that opened the first menu resized its window.
#[test]
fn a_menu_opens_after_a_resize_from_the_press_of_another() {
    assert_eq!(menu_after(Started::Resize), None);
}

/// A drag, a move or a resize asked for once the press that opened the menu is up is refused,
/// and the menu stays as it was.
#[test]
fn a_refused_drag_move_or_resize_leaves_the_menu_open() {
    for started in Started::ALL {
        let mut run = Running::start(None);
        let mut first = Pressed::new(&mut run);
        let (surface, _) = first.client.window.clone().expect("a window");
        release(&mut run);
        first.start(&mut run, started, first.serial, &surface);
        first.assert_untouched(&run, &format!("{started:?}"));
        run.stop();
    }
}

/// A drag asked for from a new press inside an open menu does not start, and the menu stays as
/// it was: the seat's pointer is the menu's, by the press that opened it.
#[test]
fn a_drag_from_inside_a_menu_leaves_it_open() {
    let mut run = Running::start(None);
    let mut first = Pressed::new(&mut run);
    release(&mut run);
    // The menu's middle is the window's corner.
    let serial = Pressed::press(&mut run, &mut first.client, (5.0, 5.0));
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    let under = pointer.current_focus();
    assert!(under.is_some(), "the press is on a surface");
    assert_ne!(under.as_ref(), Some(&first.root), "the menu's");
    let (_, _, origin) = first.menu.clone().expect("a menu");
    first.start(&mut run, Started::Drag, serial, &origin);
    first.assert_untouched(&run, "held");
    release(&mut run);
    first.client.roundtrip(&mut run);
    first.assert_untouched(&run, "released");
    run.stop();
}

/// How far a move takes the window of `pressed`, or a resize its size, with the pointer 4 by 3
/// from the press at the request and 30 by 20 from it after.
fn followed(run: &mut Running, mut pressed: Pressed, started: Started) -> (i32, i32) {
    let (surface, _) = pressed.client.window.clone().expect("a window");
    let id = pressed.client.id.clone().expect("an id");
    let window = window_of(run, &id);
    let toplevel = window.toplevel().expect("a toplevel").clone();
    let size = window.geometry().size;
    let corner = location_of(run, &id);
    let press = corner.to_f64() + Point::from((60.0, 60.0));

    let at = press + Point::from((4.0, 3.0));
    run.state.pointer_to(at, InputTime::now());
    pressed.start(run, started, pressed.serial, &surface);
    let at = press + Point::from((30.0, 20.0));
    run.state.pointer_to(at, InputTime::now());

    let moved = location_of(run, &id) - corner;
    let asked = toplevel.with_pending_state(|state| state.size);
    release(run);
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    assert!(!pointer.is_grabbed(), "the release ends {started:?}");
    match started {
        Started::Resize => {
            let asked = asked.expect("a size");
            (asked.w - size.w, asked.h - size.h)
        }
        _ => (moved.x, moved.y),
    }
}

/// A move from the press that opened a menu starts where the pointer is at the request: the
/// menu's grab does not hold where the press was.
#[test]
fn a_move_from_the_press_of_a_menu_follows_the_pointer() {
    let mut run = Running::start(None);
    let pressed = Pressed::new(&mut run);
    assert_eq!(followed(&mut run, pressed, Started::Move), (26, 17));
    run.stop();
}

/// A resize from the press that opened a menu starts where the pointer is, as a move does.
#[test]
fn a_resize_from_the_press_of_a_menu_follows_the_pointer() {
    let mut run = Running::start(None);
    let pressed = Pressed::new(&mut run);
    assert_eq!(followed(&mut run, pressed, Started::Resize), (26, 17));
    run.stop();
}

/// With no menu, a move and a resize start where the press was.
#[test]
fn a_move_or_a_resize_with_no_menu_starts_at_its_press() {
    for started in [Started::Move, Started::Resize] {
        let mut run = Running::start(None);
        let pressed = Pressed::with_no_menu(&mut run);
        let followed = followed(&mut run, pressed, started);
        assert_eq!(followed, (30, 20), "{started:?}");
        run.stop();
    }
}
