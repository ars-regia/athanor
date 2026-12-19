//! AX10 (`a11y.rs`, `look.rs`, `screen_filter.rs`): the magnifier and the colour filters,
//! switched through athanor-a11y-v1 and the keys, drawn on the outputs and not on captures, and
//! stored where cosmic-comp stores them.

use super::*;
use crate::bindings::Action;
use crate::look::holds_pass;
use super::marks::{belled, hidden, outlined, ring, settled, widened};
use crate::screen_filter::{filter_text, parse_filter, Movement, ScreenFilter};
use athanor_a11y::athanor_a11y_manager_v1::{self, ActiveState, AthanorA11yManagerV1, Filter};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::pixman::PixmanRenderer;

/// An event of the manager, its enums as numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Seen {
    Magnifier(u32, f64),
    Filter(u32, u32),
    Modifiers(u32, u32),
    Rejected(u32),
    Gesture(u32),
    AidOff(u32),
    NightLight(u32),
}

/// The events a manager was sent, in order.
type Log = Arc<Mutex<Vec<Seen>>>;

impl Dispatch<AthanorA11yManagerV1, Log> for Client {
    fn event(
        _: &mut Self,
        _: &AthanorA11yManagerV1,
        event: athanor_a11y_manager_v1::Event,
        log: &Log,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use athanor_a11y_manager_v1::Event;
        let seen = match event {
            Event::Magnifier { active, level } => Seen::Magnifier(active.into(), level),
            Event::ScreenFilter { inverted, filter } => {
                Seen::Filter(inverted.into(), filter.into())
            }
            Event::Modifiers { latched, locked } => Seen::Modifiers(latched.into(), locked.into()),
            Event::KeyRejected { aid } => Seen::Rejected(aid.into()),
            Event::Gesture { aid } => Seen::Gesture(aid.into()),
            Event::AidOff { aid } => Seen::AidOff(aid.into()),
            Event::NightLight { temperature } => Seen::NightLight(temperature),
        };
        log.lock().expect("the events").push(seen);
    }
}

const MANAGER: &str = "athanor_a11y_manager_v1";

/// What a manager is sent when it is bound with everything off.
const AT_BIND: [Seen; 3] = [
    Seen::Magnifier(0, 1.0),
    Seen::Filter(0, 0),
    Seen::Modifiers(0, 0),
];

/// `local`'s manager, and its events once the first roundtrip has brought them.
fn manager(local: &mut Local, run: &mut Running) -> (AthanorA11yManagerV1, Log) {
    manager_at(local, run, 1)
}

/// The same, bound at `version`.
fn manager_at(local: &mut Local, run: &mut Running, version: u32) -> (AthanorA11yManagerV1, Log) {
    let name = local
        .client
        .globals
        .iter()
        .find(|(_, interface, _)| interface == MANAGER)
        .map(|(name, _, _)| *name)
        .expect("the manager's global");
    let log = Log::default();
    let manager = local
        .registry
        .bind(name, version, &local.queue.handle(), log.clone());
    local.roundtrip(run);
    (manager, log)
}

/// The events of `log` since the last call.
fn taken(log: &Log) -> Vec<Seen> {
    std::mem::take(&mut *log.lock().expect("the events"))
}

/// The middle of the fixture's window, red above it and blue below.
fn window_middle(run: &Running) -> Point<i32, Logical> {
    let (window, _) = fixture_window(run);
    let area = run.state.space.element_geometry(&window).expect("mapped");
    area.loc + Point::from((WIDTH / 2, HEIGHT / 2))
}

/// A scratch directory of its own for test `name`, empty.
fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("athanor-a11y-{name}-{}", std::process::id()));
    drop(std::fs::remove_dir_all(&dir));
    std::fs::create_dir_all(&dir).expect("the scratch directory");
    dir
}

/// `athanor_a11y_manager_v1` is privileged (OS4, OS5): the fixture's bar, granted it, sees it;
/// the bar's identity inside a security context, the control center and a client with no line
/// do not.
#[test]
fn the_a11y_manager_is_privileged() {
    let mut run = Running::start(None);
    let bar = Local::connect(&mut run, None);
    assert!(bar.sees(MANAGER), "the bar, granted it");
    let context = sandbox(&run);
    let sandboxed = Local::connect(&mut run, Some(context));
    assert!(!sandboxed.sees(MANAGER), "the bar inside a context");
    let control_center = Local::control_center(&mut run);
    assert!(!control_center.sees(MANAGER), "the control center");
    *run.identity.lock().expect("identity") = (SH, OTHER_UNIT);
    let other = Local::connect(&mut run, None);
    assert!(!other.sees(MANAGER), "a client with no line");
    run.stop();
}

/// A manager is sent the state at once; set_magnifier, zoom_in and zoom_out step the level by
/// cosmic-comp's increment, between 1 and 256, every manager hears each change, and the
/// magnifier comes back on at its last level.
#[test]
fn the_magnifier_is_switched_and_stepped() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager(&mut bar, &mut run);
    let mut other = Local::connect(&mut run, None);
    let (_other, other_log) = self::manager(&mut other, &mut run);
    assert_eq!(taken(&log), AT_BIND, "the state at bind");
    taken(&other_log);

    manager.set_magnifier(ActiveState::Enabled);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Magnifier(1, 1.5)], "on at one step");
    other.roundtrip(&mut run);
    assert_eq!(
        taken(&other_log),
        [Seen::Magnifier(1, 1.5)],
        "the other hears it"
    );
    manager.zoom_in();
    manager.zoom_out();
    manager.zoom_out();
    manager.zoom_out();
    bar.roundtrip(&mut run);
    assert_eq!(
        taken(&log),
        [
            Seen::Magnifier(1, 2.25),
            Seen::Magnifier(1, 1.5),
            Seen::Magnifier(0, 1.0),
        ],
        "a step each way; at 1 off, and no further"
    );
    manager.zoom_in();
    manager.zoom_in();
    manager.set_magnifier(ActiveState::Disabled);
    manager.set_magnifier(ActiveState::Enabled);
    bar.roundtrip(&mut run);
    assert_eq!(
        taken(&log),
        [
            Seen::Magnifier(1, 1.5),
            Seen::Magnifier(1, 2.25),
            Seen::Magnifier(0, 1.0),
            Seen::Magnifier(1, 2.25),
        ],
        "back on at the last level"
    );
    for _ in 0..20 {
        manager.zoom_in();
    }
    bar.roundtrip(&mut run);
    let seen = taken(&log);
    assert_eq!(seen.last(), Some(&Seen::Magnifier(1, 256.0)), "at most 256");
    assert_eq!(run.state.a11y.level, 256.0);
    run.stop();
}

/// cosmic-comp's increment sets the step; an increment of 0 would never change the level and is
/// 50.
#[test]
fn the_step_is_cosmic_comps_increment() {
    let dir = scratch("increment");
    let path = dir.join("accessibility_zoom");
    let record = |increment: u32| {
        format!(
            "(start_on_login: false, show_overlay: true, increment: {increment}, \
             view_moves: Continuously, enable_mouse_zoom_shortcuts: true)"
        )
    };
    let mut run = Running::start(None);
    std::fs::write(&path, record(25)).expect("the record");
    run.state.load_zoom(&path);
    run.state.zoom_step(true);
    assert_eq!(run.state.a11y.level, 1.25, "a quarter");
    run.state.zoom_step(false);
    std::fs::write(&path, record(0)).expect("the record");
    run.state.load_zoom(&path);
    run.state.zoom_step(true);
    assert_eq!(run.state.a11y.level, 1.5, "0 is 50");
    run.stop();
}

/// Super+= and Super+- step the magnifier, the window is sent neither key, and they act under a
/// shortcut inhibitor too (decision 30, `constraints::an_inhibitor_keeps_the_way_out`). While
/// the session is locked they do nothing.
#[test]
fn super_equal_and_minus_step_the_magnifier() {
    let mut run = Running::start(None);
    let (mut window, _) = focused_window(&mut run);
    let zoom_in = [KEY_LEFTMETA, KEY_EQUAL];
    let zoom_out = [KEY_LEFTMETA, KEY_MINUS];
    acts(
        &mut window,
        &mut run,
        &zoom_in,
        Some(Action::ZoomIn),
        "Super+=",
    );
    assert_eq!(run.state.a11y.level, 1.5);
    acts(
        &mut window,
        &mut run,
        &zoom_in,
        Some(Action::ZoomIn),
        "Super+=",
    );
    assert_eq!(run.state.a11y.level, 2.25);
    acts(
        &mut window,
        &mut run,
        &zoom_out,
        Some(Action::ZoomOut),
        "Super+-",
    );
    assert_eq!(run.state.a11y.level, 1.5);

    let (_locker, _lock) = lock_session(&mut run);
    let fired = run.state.fired.len();
    chord(&mut run.state, &zoom_in);
    chord(&mut run.state, &zoom_out);
    assert_eq!(run.state.fired.len(), fired, "locked, nothing fires");
    assert_eq!(run.state.a11y.level, 1.5, "and the level stays");
    run.stop();
}

/// Super with the scroll wheel zooms, five percent a notch, and the scroll is not sent on;
/// without Super, or with cosmic-comp's mouse shortcuts off, it does nothing to the level.
#[test]
fn super_scroll_zooms() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let seat: wl_seat::WlSeat = bar.bind(1);
    let manager: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 = bar.bind(2);
    let device = manager.create_virtual_pointer(Some(&seat), &bar.queue.handle(), ());
    let notch = |bar: &mut Local, run: &mut Running, up: bool| {
        let (value, discrete) = if up { (-15.0, -1) } else { (15.0, 1) };
        device.axis_source(wl_pointer::AxisSource::Wheel);
        device.axis_discrete(0, wl_pointer::Axis::VerticalScroll, value, discrete);
        device.frame();
        bar.roundtrip(run);
    };

    notch(&mut bar, &mut run, true);
    assert_eq!(run.state.a11y.level, 1.0, "without Super");
    key(&mut run.state, KEY_LEFTMETA, true);
    notch(&mut bar, &mut run, true);
    assert!((run.state.a11y.level - 1.05).abs() < 1e-9, "a notch up with Super");
    notch(&mut bar, &mut run, true);
    assert!((run.state.a11y.level - 1.1025).abs() < 1e-9, "and another");
    notch(&mut bar, &mut run, false);
    assert!(
        (run.state.a11y.level - 1.05).abs() < 1e-9,
        "a notch down: {}",
        run.state.a11y.level
    );
    run.state.a11y.zoom.mouse_shortcuts = false;
    notch(&mut bar, &mut run, true);
    assert!(
        (run.state.a11y.level - 1.05).abs() < 1e-9,
        "the mouse shortcuts off"
    );
    key(&mut run.state, KEY_LEFTMETA, false);
    run.stop();
}

/// The magnified frame is scaled about the pointer: the window's red and blue reach points of
/// the output that are background at level 1.
#[test]
fn the_magnifier_scales_the_frame_about_the_pointer() {
    let mut run = Running::start(None);
    let middle = window_middle(&run);
    run.state.pointer_to(middle.to_f64(), InputTime::now());
    let w = OUTPUTS[0].width;
    let (above, below) = ((middle.x, middle.y - 80), (middle.x, middle.y + 80));
    let frame = run.state.capture(0).expect("frame of output 0");
    assert!(
        background(&pixel(&frame, w, above.0, above.1)),
        "above, at level 1"
    );
    assert!(
        background(&pixel(&frame, w, below.0, below.1)),
        "below, at level 1"
    );

    run.state.zoom_step(true);
    run.state.zoom_step(true);
    assert_eq!(run.state.a11y.level, 2.25);
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(pixel(&frame, w, above.0, above.1), RED, "above, magnified");
    assert_eq!(pixel(&frame, w, below.0, below.1), BLUE, "below, magnified");
    run.stop();
}

/// The view follows the keyboard's focus (`doc_accessibility.md` section 5, item 8): with the
/// pointer in a corner, the keyboard going to the window brings its middle into view, as
/// `view_moves` brings the pointer; the next motion of the pointer takes the view back.
#[test]
fn the_magnifier_follows_the_keyboard_focus() {
    let mut run = Running::start(None);
    let middle = window_middle(&run);
    let w = OUTPUTS[0].width;
    let (above, below) = ((middle.x, middle.y - 80), (middle.x, middle.y + 80));
    run.state
        .pointer_to(Point::from((1.0, 1.0)), InputTime::now());
    run.state.zoom_step(true);
    run.state.zoom_step(true);
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_ne!(pixel(&frame, w, above.0, above.1), RED, "the corner is magnified");

    let (window, _) = fixture_window(&run);
    run.state.set_keyboard_focus(None);
    run.state.focus(&window);
    // The view moves once the dispatch that moved the keyboard is done.
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(pixel(&frame, w, above.0, above.1), RED, "above, the focus magnified");
    assert_eq!(pixel(&frame, w, below.0, below.1), BLUE, "below, the focus magnified");

    run.state
        .pointer_to(Point::from((2.0, 2.0)), InputTime::now());
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_ne!(pixel(&frame, w, above.0, above.1), RED, "the pointer followed again");
    run.stop();
}

/// The view follows the keys that move the keyboard, as it follows anything else that is not
/// the pointer.
#[test]
fn the_magnifier_follows_the_focus_keys() {
    use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
    let mut run = Running::start(None);
    let anchor = Anchor::Top | Anchor::Left | Anchor::Right;
    let (_bar, bar_surface) = top_surface(&mut run, "bar", anchor, KeyboardInteractivity::OnDemand);
    run.state.zoom_step(true);
    chord(&mut run.state, &[KEY_LEFTCTRL, KEY_LEFTALT, KEY_TAB]);
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    assert_eq!(keyboard_focus(&run), Some(bar_surface), "the keyboard moved");
    assert!(run.state.a11y.focus.is_some(), "the view follows it");
    run.stop();
}

/// The focus followed is the middle of what a window shows, its shadow left out: a window's
/// place in the space is its geometry's top left (#873).
#[test]
fn the_focus_followed_is_the_middle_of_the_geometry() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let geometry = shadowed(&mut run, &mut local);
    let id = local.id.clone().expect("an id");
    let window = window_of(&run, &id);
    let corner = location_of(&run, &id).to_f64();
    run.state.zoom_step(true);
    run.state.set_keyboard_focus(None);
    run.state.focus(&window);
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    let half = geometry.size.to_f64().downscale(2.0);
    assert_eq!(
        run.state.a11y.focus.map(|(at, _)| at),
        Some(corner + Point::from((half.w, half.h)))
    );
    run.stop();
}

/// A click at the edge of a window that does not have the keyboard gives it the keyboard and
/// leaves the view where the pointer has it: followed, the view would jump to the window's
/// middle and the pointer out of it until the mouse moves.
#[test]
fn a_click_does_not_move_the_magnified_view() {
    let mut run = Running::start(None);
    let (window, _) = fixture_window(&run);
    let area = run.state.space.element_geometry(&window).expect("mapped");
    let edge = (area.loc + Point::from((2, 2))).to_f64();
    // The focus outline would change the frame, and the view is what is compared.
    run.state.focus_theme.hint = false;
    run.state.set_keyboard_focus(None);
    run.state.pointer_to(edge, InputTime::now());
    run.state.zoom_step(true);
    run.state.zoom_step(true);
    let before = run.state.capture(0).expect("frame of output 0");
    press(&mut run, edge);
    release(&mut run);
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    let focused = keyboard_focus(&run).expect("the click focuses the window");
    assert_eq!(&focused, window.toplevel().expect("a toplevel").wl_surface());
    assert_eq!(run.state.a11y.focus, None, "the focus is not followed");
    let after = run.state.capture(0).expect("frame of output 0");
    assert!(before == after, "the view stayed");
    run.stop();
}

/// A click after the focus was followed gives the view back to the pointer, which the user sees
/// is where the click went.
#[test]
fn a_click_ends_the_following_of_the_focus() {
    let mut run = Running::start(None);
    let (window, _) = fixture_window(&run);
    run.state.zoom_step(true);
    run.state.set_keyboard_focus(None);
    run.state.focus(&window);
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    assert!(run.state.a11y.focus.is_some(), "followed");
    let at = run
        .state
        .seat
        .get_pointer()
        .expect("a pointer")
        .current_location();
    press(&mut run, at);
    release(&mut run);
    assert_eq!(run.state.a11y.focus, None, "back to the pointer");
    run.stop();
}

/// A click outside a popup that grabs the seat, with the magnifier on, ends the grab and gives
/// the keyboard back to the popup's root: Smithay moves the keyboard from inside the pointer's
/// button, and the magnifier reads the pointer's location only once that is done. Read inside,
/// it would lock the pointer the button holds, and the compositor would hang.
#[test]
fn a_click_outside_a_grabbing_popup_with_the_magnifier_on() {
    let mut run = Running::start(None);
    let (server_end, client_end) = UnixStream::pair().expect("socket pair");
    let client_state = run.state.admitted_state(&server_end, None);
    let shell_id = run
        .state
        .display_handle
        .insert_client(server_end, client_state)
        .expect("client")
        .id();
    let (steps, steps_rx) = mpsc::channel();
    let shell = std::thread::spawn(move || {
        shell_client(client_end, &steps_rx).map_err(|error| error.to_string())
    });

    let focus = |state: &State| state.seat.get_keyboard().and_then(|k| k.current_focus());
    steps.send(Step::Exclusive).expect("the shell's client");
    run.until("the exclusive surface takes the keyboard", |state| {
        focus(state)
            .is_some_and(|surface| surface.client().map(|c| c.id()) == Some(shell_id.clone()))
    });
    let exclusive = focus(&run.state).expect("the exclusive surface");
    let serial = SERIAL_COUNTER.next_serial();
    run.state.grab_serials.key_press = Some((serial, shell_id.clone()));
    steps
        .send(Step::Popup(serial.into()))
        .expect("the shell's client");
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    run.until("the popup's grab takes the pointer", |_| {
        pointer.is_grabbed()
    });

    run.state.zoom_step(true);
    let corner = Point::from((
        f64::from(OUTPUTS[0].width - 2),
        f64::from(OUTPUTS[0].height - 2),
    ));
    run.state.pointer_to(corner, InputTime::now());
    // A hang is no failure the harness sees: the test ends the process if the click does not
    // come back.
    let (back, watch) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        if watch.recv_timeout(TIMEOUT) == Err(mpsc::RecvTimeoutError::Timeout) {
            eprintln!("a_click_outside_a_grabbing_popup_with_the_magnifier_on: the click hung");
            std::process::exit(101);
        }
    });
    run.state
        .button_input(BTN_LEFT, ButtonState::Pressed, InputTime::now());
    drop(back);
    release(&mut run);
    run.until("the keyboard is back on the popup's root", |state| {
        focus(state).as_ref() == Some(&exclusive)
    });
    assert!(!pointer.is_grabbed(), "the click ends the grab");

    drop(steps);
    run.until("the shell's client is done", |_| shell.is_finished());
    shell
        .join()
        .expect("the shell's client thread")
        .expect("the shell's client");
    run.stop();
}

/// A device that points at the screen names the point shown under it. A view that moves at its
/// edge stays, so a motion 90 pixels right of the pointer at level 2.25 moves it 40, the same
/// event again moves nothing, and a level not drawn yet counts. A view that follows the pointer
/// goes with it, so the pointer is where the device points, however often it says so.
#[test]
fn an_absolute_motion_points_through_the_magnifier() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let seat: wl_seat::WlSeat = bar.bind(1);
    let manager: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 = bar.bind(2);
    let device = manager.create_virtual_pointer(Some(&seat), &bar.queue.handle(), ());
    let area = run
        .state
        .output_areas()
        .into_iter()
        .reduce(|all, area| all.merge(area))
        .expect("the outputs");
    let (w, h) = (area.size.w as u32, area.size.h as u32);
    let mut point = |run: &mut Running, at: Point<i32, Logical>| {
        let local = at - area.loc;
        device.motion_absolute(0, local.x as u32, local.y as u32, w, h);
        device.frame();
        bar.roundtrip(run);
        run.state
            .seat
            .get_pointer()
            .expect("a pointer")
            .current_location()
    };
    let middle = window_middle(&run);
    let right = middle + Point::from((90, 0));
    assert_eq!(point(&mut run, right), right.to_f64(), "at level 1");

    run.state.a11y.zoom.moves = Movement::OnEdge;
    run.state.pointer_to(middle.to_f64(), InputTime::now());
    run.state.zoom_step(true);
    run.state.zoom_step(true);
    // Drawn, so that the view is around the pointer.
    run.state.capture(0).expect("frame of output 0");
    let shown = (middle + Point::from((40, 0))).to_f64();
    for _ in 0..3 {
        assert_eq!(point(&mut run, right), shown, "at level 2.25");
    }

    run.state.zoom_step(true);
    assert_eq!(
        point(&mut run, right),
        shown + (right.to_f64() - shown).downscale(3.375),
        "before the new level is drawn"
    );

    run.state.a11y.zoom.moves = Movement::Continuously;
    for _ in 0..3 {
        assert_eq!(point(&mut run, right), right.to_f64(), "followed");
        run.state.capture(0).expect("frame of output 0");
    }
    run.stop();
}

/// A device that points at the screen names what the view shows, and after a followed focus the
/// view shows the focus, not the pointer: the pointer lands on the point under the device and the
/// view stays where it is.
#[test]
fn an_absolute_motion_after_a_followed_focus_points_through_the_view() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let seat: wl_seat::WlSeat = bar.bind(1);
    let manager: zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1 = bar.bind(2);
    let device = manager.create_virtual_pointer(Some(&seat), &bar.queue.handle(), ());
    let area = run
        .state
        .output_areas()
        .into_iter()
        .reduce(|all, area| all.merge(area))
        .expect("the outputs");
    let (w, h) = (area.size.w as u32, area.size.h as u32);
    let middle = window_middle(&run);

    run.state.a11y.zoom.moves = Movement::OnEdge;
    run.state
        .pointer_to(Point::from((1.0, 1.0)), InputTime::now());
    run.state.zoom_step(true);
    run.state.zoom_step(true);
    run.state.capture(0).expect("frame of output 0");
    let corner = run.state.a11y.focal.clone().expect("the view").1;

    let (window, _) = fixture_window(&run);
    run.state.set_keyboard_focus(None);
    run.state.focus(&window);
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    run.state.capture(0).expect("frame of output 0");
    let (_, view, level) = run.state.a11y.focal.clone().expect("the view");
    assert_ne!(view, corner, "the view went to the focus");

    let at = middle + Point::from((90, 0));
    let local = at - area.loc;
    device.motion_absolute(0, local.x as u32, local.y as u32, w, h);
    device.frame();
    bar.roundtrip(&mut run);
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    // The view is computed back from its start in floats.
    let close = |a: Point<f64, Logical>, b: Point<f64, Logical>| {
        (a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6
    };
    let shown = view + (at.to_f64() - view).downscale(level);
    assert!(close(pointer.current_location(), shown), "the point shown under the device");
    run.state.capture(0).expect("frame of output 0");
    let stayed = run.state.a11y.focal.clone().expect("the view").1;
    assert!(close(stayed, view), "the view stayed");
    run.stop();
}

/// The inversion and the filters are one pass on the frame shown: the window's red inverted is
/// cyan, and greyscale is its luma.
#[test]
fn the_filters_are_drawn_on_the_output() {
    use crate::a11y::Affine;
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager(&mut bar, &mut run);
    let middle = window_middle(&run);
    let w = OUTPUTS[0].width;
    let red = (middle.x, middle.y - HEIGHT / 4);

    manager.set_screen_filter(ActiveState::Enabled, Filter::None);
    bar.roundtrip(&mut run);
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(
        pixel(&frame, w, red.0, red.1),
        [0, 255, 255, 255],
        "inverted"
    );

    manager.set_screen_filter(ActiveState::Disabled, Filter::Greyscale);
    bar.roundtrip(&mut run);
    let frame = run.state.capture(0).expect("frame of output 0");
    let grey = pixel(&frame, w, red.0, red.1);
    let expected = Affine::of(&run.state.a11y.screen)
        .expect("a pass")
        .apply(RED);
    assert_eq!(grey, expected, "greyscale");
    assert!(
        grey[0] == grey[1] && grey[1] == grey[2] && grey[0] < 255,
        "{grey:?}"
    );

    manager.set_screen_filter(ActiveState::Disabled, Filter::None);
    bar.roundtrip(&mut run);
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(pixel(&frame, w, red.0, red.1), RED, "off");
    run.stop();
}

/// Each channel of `got` within rounding of `expected`: a GPU blends in floats.
fn near(got: [u8; 4], expected: [u8; 4]) -> bool {
    got.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2)
}

/// The pass on a GPU, where it is a shader: `ATHANOR_RENDER_NODE=/dev/dri/renderD128 cargo test
/// -- --ignored`. It compiles, each filter draws, the frame is the right way up, also magnified,
/// and off, the offscreen frame goes.
#[test]
#[ignore = "needs a render node, named by ATHANOR_RENDER_NODE"]
fn the_filters_on_a_render_node() {
    let node = PathBuf::from(
        std::env::var_os("ATHANOR_RENDER_NODE").expect("ATHANOR_RENDER_NODE names a render node"),
    );
    let mut run = Running::start(Some(&node));
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager(&mut bar, &mut run);
    taken(&log);
    let middle = window_middle(&run);
    let w = OUTPUTS[0].width;
    let quarter = HEIGHT / 4;
    let (above, below) = ((middle.x, middle.y - quarter), (middle.x, middle.y + quarter));
    run.state.pointer_to(middle.to_f64(), InputTime::now());
    let shown = |run: &mut Running, what: &str| {
        let frame = run.state.capture(0).expect("frame of output 0");
        let (top, bottom) = (
            pixel(&frame, w, above.0, above.1),
            pixel(&frame, w, below.0, below.1),
        );
        let [red, blue] = match crate::a11y::Affine::of(&run.state.a11y.screen) {
            Some(affine) => [affine.apply(RED), affine.apply(BLUE)],
            None => [RED, BLUE],
        };
        assert!(near(top, red), "{what}, above: {top:?} for {red:?}");
        assert!(near(bottom, blue), "{what}, below: {bottom:?} for {blue:?}");
    };

    shown(&mut run, "off");
    manager.set_screen_filter(ActiveState::Enabled, Filter::None);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Filter(1, 0)], "the shader compiled");
    shown(&mut run, "inverted");
    manager.set_screen_filter(ActiveState::Disabled, Filter::Greyscale);
    bar.roundtrip(&mut run);
    shown(&mut run, "greyscale");
    manager.set_screen_filter(ActiveState::Disabled, Filter::Protanopia);
    bar.roundtrip(&mut run);
    shown(&mut run, "protanopia");
    manager.zoom_in();
    manager.zoom_in();
    bar.roundtrip(&mut run);
    shown(&mut run, "magnified");
    let held = |run: &Running| {
        let mut outputs = run.state.space.outputs();
        outputs.any(holds_pass::<GlesRenderer>)
    };
    assert!(held(&run), "the offscreen frame is kept while the filter is on");

    manager.set_screen_filter(ActiveState::Disabled, Filter::None);
    bar.roundtrip(&mut run);
    assert!(!held(&run), "the offscreen frame goes with the filter, with no frame drawn");
    shown(&mut run, "off again");
    run.stop();
}

/// A renderer whose pass does not compile cannot draw a filter: no manager is told one is on,
/// not even one that asks for it or binds later, and the frame has no pass.
#[test]
fn a_filter_that_cannot_be_drawn_is_reported_off() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager_of_bar, log) = manager(&mut bar, &mut run);
    let middle = window_middle(&run);
    let w = OUTPUTS[0].width;
    let red = (middle.x, middle.y - HEIGHT / 4);
    manager_of_bar.set_screen_filter(ActiveState::Enabled, Filter::None);
    bar.roundtrip(&mut run);
    taken(&log);

    run.state.no_filter_pass();
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Filter(0, 0)], "told it is off");
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(pixel(&frame, w, red.0, red.1), RED, "no pass");

    let stored = run.state.a11y.screen.clone();
    assert!(stored.inverted, "stored before the pass failed");
    manager_of_bar.set_screen_filter(ActiveState::Enabled, Filter::Greyscale);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Filter(0, 0)], "asked for one");
    assert_eq!(run.state.a11y.screen, stored, "what cannot be shown is not stored");
    manager_of_bar.set_screen_filter(ActiveState::Disabled, Filter::None);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Filter(0, 0)], "asked for none");
    assert_eq!(run.state.a11y.screen, stored, "nor lowered, by a user who sees it off");

    let (_later, log) = manager(&mut bar, &mut run);
    assert!(taken(&log).contains(&Seen::Filter(0, 0)), "bound later");
    run.stop();
}

/// The offscreen frame of the pass is kept from frame to frame while a filter is on, and let go
/// on every output when it goes off, with no frame drawn: a head turned off draws none, and would
/// hold a whole output's memory for nothing.
#[test]
fn the_offscreen_frame_goes_with_the_filter() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager(&mut bar, &mut run);
    let held = |run: &Running| {
        let mut outputs = run.state.space.outputs();
        outputs.any(holds_pass::<PixmanRenderer>)
    };
    manager.set_screen_filter(ActiveState::Enabled, Filter::None);
    bar.roundtrip(&mut run);
    run.state.capture(0).expect("frame of output 0");
    run.state.capture(1).expect("frame of output 1");
    run.state.capture(0).expect("frame of output 0");
    assert!(held(&run), "kept");
    manager.set_screen_filter(ActiveState::Disabled, Filter::None);
    bar.roundtrip(&mut run);
    assert!(!held(&run), "let go");
    run.state.capture(0).expect("frame of output 0");
    assert!(!held(&run), "and not drawn again");
    run.stop();
}

/// A capture is the screen's contents, not the user's view of it: with the inversion and the
/// magnifier on, a capture of the output holds the window's red where it is unmagnified.
#[test]
fn a_capture_has_neither_the_filter_nor_the_magnifier() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager(&mut bar, &mut run);
    let middle = window_middle(&run);
    run.state.pointer_to(middle.to_f64(), InputTime::now());
    manager.set_screen_filter(ActiveState::Enabled, Filter::None);
    manager.zoom_in();
    manager.zoom_in();
    bar.roundtrip(&mut run);
    let shm: wl_shm::WlShm = bar.bind(1);
    let copy: ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1 = bar.bind(1);
    let (_source, session) = output_session(
        &mut bar,
        &mut run,
        &copy,
        0,
        ext_image_copy_capture_manager_v1::Options::empty(),
    );
    let (w, h) = (OUTPUTS[0].width, OUTPUTS[0].height);
    let (buffer, file) = bar.buffer(&shm, w, h, [0x55; 4]);
    let frame = session.create_frame(&bar.queue.handle(), ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, w, h);
    frame.capture();
    bar.pump(&mut run, "the frame is captured", |client, _| {
        client.captured.is_some()
    });
    assert_eq!(bar.client.captured, Some(Ok(())), "the frame is ready");
    let captured = contents(&file, (w * h * 4) as usize);
    let at = |x: i32, y: i32| {
        let [b, g, r, a] = pixel(&captured, w, x, y);
        [r, g, b, a]
    };
    assert_eq!(at(middle.x, middle.y - HEIGHT / 4), RED, "not inverted");
    assert!(background(&at(middle.x, middle.y - 80)), "not magnified");
    let shown = run.state.capture(0).expect("frame of output 0");
    assert_ne!(
        pixel(&shown, w, middle.x, middle.y - HEIGHT / 4),
        RED,
        "the output itself is"
    );
    run.stop();
}

/// The inversion and the filter are read from cosmic-comp's file and written back to it in its
/// format at each change; a filter this compositor does not name is sent as unknown, not drawn,
/// and kept when only the inversion changes.
#[test]
fn the_filter_is_stored_as_cosmic_comp_stores_it() {
    let dir = scratch("stored");
    let path = dir.join("a11y_screen_filter.ron");
    std::fs::write(
        &path,
        "(\n    inverted: true,\n    color_filter: Some(Greyscale),\n)",
    )
    .expect("cosmic-comp's file");
    let mut run = Running::start(None);
    run.state.load_screen_filter(path.clone());
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager(&mut bar, &mut run);
    assert_eq!(
        taken(&log)[1],
        Seen::Filter(1, Filter::Greyscale as u32),
        "read at start"
    );

    manager.set_screen_filter(ActiveState::Disabled, Filter::Protanopia);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Filter(0, Filter::Protanopia as u32)]);
    let stored = std::fs::read_to_string(&path).expect("the file");
    let expected = ScreenFilter {
        inverted: false,
        filter: Some("Protanopia".into()),
    };
    assert_eq!(stored, filter_text(&expected), "cosmic-comp's format");
    assert_eq!(parse_filter(&stored).expect("readable"), expected);

    std::fs::write(&path, "(inverted: false, color_filter: Some(Sepia))").expect("a newer name");
    run.state.load_screen_filter(path.clone());
    let (_again, again) = self::manager(&mut bar, &mut run);
    assert_eq!(
        taken(&again)[1],
        Seen::Filter(0, Filter::Unknown as u32),
        "unknown"
    );
    assert!(
        crate::a11y::Affine::of(&run.state.a11y.screen).is_none(),
        "not drawn"
    );
    manager.set_screen_filter(ActiveState::Enabled, Filter::Unknown);
    bar.roundtrip(&mut run);
    let stored = std::fs::read_to_string(&path).expect("the file");
    assert_eq!(
        parse_filter(&stored).expect("readable"),
        ScreenFilter {
            inverted: true,
            filter: Some("Sepia".into()),
        },
        "the unknown filter kept"
    );
    run.stop();
}

/// A file that cannot be read changes nothing and is not written over until the user changes
/// the filter.
#[test]
fn a_malformed_filter_file_is_left_alone() {
    let dir = scratch("malformed");
    let path = dir.join("a11y_screen_filter.ron");
    std::fs::write(&path, "(inverted: maybe)").expect("a malformed file");
    let mut run = Running::start(None);
    run.state.load_screen_filter(path.clone());
    assert_eq!(
        run.state.a11y.screen,
        ScreenFilter::default(),
        "nothing changes"
    );
    run.state.zoom_step(true);
    assert_eq!(
        std::fs::read_to_string(&path).expect("the file"),
        "(inverted: maybe)",
        "not written"
    );
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager(&mut bar, &mut run);
    manager.set_screen_filter(ActiveState::Enabled, Filter::Unknown);
    bar.roundtrip(&mut run);
    assert_eq!(
        parse_filter(&std::fs::read_to_string(&path).expect("the file")).expect("readable"),
        ScreenFilter {
            inverted: true,
            filter: None,
        },
        "written once the user changes it"
    );
    run.stop();
}

/// A slow or bounce keys delay above 2000 ms is the protocol error invalid_value; 2000 is not.
#[test]
fn a_delay_above_two_seconds_is_a_protocol_error() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager(&mut bar, &mut run);
    manager.set_slow_keys(ActiveState::Enabled, 2000);
    manager.set_bounce_keys(ActiveState::Enabled, 2000);
    bar.roundtrip(&mut run);
    assert!(bar.connection.protocol_error().is_none(), "2000 is valid");
    manager.set_slow_keys(ActiveState::Disabled, 0);
    manager.set_bounce_keys(ActiveState::Disabled, 0);
    bar.roundtrip(&mut run);
    manager.set_bounce_keys(ActiveState::Enabled, 2001);
    bar.connection.flush().expect("flush");
    let started = Instant::now();
    let error = loop {
        if let Some(error) = bar.connection.protocol_error() {
            break error;
        }
        assert!(started.elapsed() < TIMEOUT, "the error: not in time");
        if let Some(guard) = bar.queue.prepare_read() {
            drop(guard.read());
        }
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
    };
    assert_eq!(error.object_interface, MANAGER);
    assert_eq!(
        error.code,
        athanor_a11y_manager_v1::Error::InvalidValue as u32
    );
    for _ in 0..2 {
        key(&mut run.state, KEY_A, true);
        key(&mut run.state, KEY_A, false);
    }
    assert_eq!(run.state.aids.sent, [], "the request refused turned nothing on");
    run.stop();
}

/// The requests reach the aids and the aids' events reach the manager, as the description
/// numbers them: a modifier latched and let go, a key each of slow and bounce keys rejected, a
/// gesture only once allowed, and sticky keys turned off by two-key-off.
#[test]
fn ax11_the_manager_sets_the_aids_and_is_told_what_they_do() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager(&mut bar, &mut run);
    taken(&log);
    let tap = |run: &mut Running, code| {
        key(&mut run.state, code, true);
        key(&mut run.state, code, false);
    };

    manager.set_sticky_keys(ActiveState::Enabled, ActiveState::Disabled);
    bar.roundtrip(&mut run);
    tap(&mut run, KEY_LEFTSHIFT);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Modifiers(1, 0)], "Shift latched");
    manager.set_sticky_keys(ActiveState::Disabled, ActiveState::Disabled);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Modifiers(0, 0)], "and let go");

    manager.set_slow_keys(ActiveState::Enabled, 200);
    bar.roundtrip(&mut run);
    tap(&mut run, KEY_A);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Rejected(1)], "slow keys");
    manager.set_slow_keys(ActiveState::Disabled, 200);
    manager.set_bounce_keys(ActiveState::Enabled, 200);
    bar.roundtrip(&mut run);
    tap(&mut run, KEY_A);
    tap(&mut run, KEY_A);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Rejected(2)], "bounce keys");
    manager.set_bounce_keys(ActiveState::Disabled, 0);

    bar.roundtrip(&mut run);
    for _ in 0..5 {
        tap(&mut run, KEY_LEFTSHIFT);
    }
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [], "no gesture until the client allows it");
    manager.set_aid_gestures(ActiveState::Enabled);
    bar.roundtrip(&mut run);
    for _ in 0..5 {
        tap(&mut run, KEY_LEFTSHIFT);
    }
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Gesture(0)], "the five presses");

    manager.set_sticky_keys(ActiveState::Enabled, ActiveState::Enabled);
    bar.roundtrip(&mut run);
    chord(&mut run.state, &[KEY_LEFTCTRL, KEY_A]);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::AidOff(0)], "two-key-off");
    run.stop();
}

/// What a client set outlives it, and a manager bound later is told the modifiers held.
#[test]
fn ax11_a_new_manager_is_told_the_modifiers_held() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager(&mut bar, &mut run);
    manager.set_sticky_keys(ActiveState::Enabled, ActiveState::Disabled);
    bar.roundtrip(&mut run);
    key(&mut run.state, KEY_LEFTSHIFT, true);
    key(&mut run.state, KEY_LEFTSHIFT, false);
    manager.destroy();
    bar.roundtrip(&mut run);
    let mut next = Local::connect(&mut run, None);
    let (_manager, log) = self::manager(&mut next, &mut run);
    assert_eq!(
        taken(&log),
        [AT_BIND[0], AT_BIND[1], Seen::Modifiers(1, 0)],
        "the latch of the sticky keys the first client set"
    );
    run.stop();
}

/// A manager bound while the session is locked is told the modifiers when it unlocks.
#[test]
fn ax11_a_manager_bound_while_locked_is_told_at_the_unlock() {
    let mut run = Running::start(None);
    run.state.set_sticky_keys(true, false);
    key(&mut run.state, KEY_LEFTSHIFT, true);
    key(&mut run.state, KEY_LEFTSHIFT, false);
    let (mut locker, lock) = lock_session(&mut run);
    let mut bar = Local::connect(&mut run, None);
    let (_manager, log) = manager(&mut bar, &mut run);
    assert_eq!(taken(&log), AT_BIND[..2], "nothing of the modifiers yet");
    lock.unlock_and_destroy();
    locker.pump(&mut run, "the session is unlocked", |_, state| {
        state.lock.is_none()
    });
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::Modifiers(1, 0)], "and at the unlock");
    run.stop();
}

/// A manager bound while the session is locked is not sent the modifiers.
#[test]
fn no_modifiers_are_sent_while_locked() {
    let mut run = Running::start(None);
    let (_locker, _lock) = lock_session(&mut run);
    let mut bar = Local::connect(&mut run, None);
    let (_manager, log) = manager(&mut bar, &mut run);
    assert_eq!(
        taken(&log),
        AT_BIND[..2],
        "the magnifier and the filter only"
    );
    run.stop();
}

/// The reduced-motion request of version 2 (AX9) is the only source of the bell's state: a bar
/// that sends it makes the next bell widen the outline instead of hiding it, and one that
/// sends it disabled makes the bell blink again.
#[test]
fn the_reduced_motion_request_stops_the_bell_blinking() {
    let mut run = Running::start(None);
    let (mut local, _toplevel) = belled(&mut run);
    let (manager, _log) = manager_at(&mut local, &mut run, 2);
    assert!(!run.state.bell.reduced_motion, "false until a client sends it");
    manager.set_reduced_motion(ActiveState::Enabled);
    local.roundtrip(&mut run);
    assert!(run.state.bell.reduced_motion);
    ring(&mut run, &mut local, true);
    let shown = super::marks::frame(&mut run);
    assert!(outlined(&shown) && widened(&shown), "twice as wide, never hidden");
    settled(&mut run, "back to its width", |shown| {
        assert!(outlined(shown), "never hidden");
        !widened(shown)
    });
    manager.set_reduced_motion(ActiveState::Disabled);
    local.roundtrip(&mut run);
    let rung = run.state.bell.rung.expect("an honoured bell");
    run.state.bell.rung = Some(rung.checked_sub(crate::bell::GAP).expect("an earlier instant"));
    ring(&mut run, &mut local, true);
    assert!(hidden(&super::marks::frame(&mut run)), "blinks again");
    run.stop();
}

/// Night light (decision 37): a manager of version 3 is told 6500 K at its bind; a temperature
/// set is told to every manager of version 3 and none of an older one, and drawn over the outputs'
/// frames, under reduced motion at once; an output added later is drawn with it too; 6500 K
/// removes the pass and its offscreen frame.
#[test]
fn night_light_is_told_and_drawn_on_every_output() {
    use crate::a11y::{Affine, NEUTRAL};
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager_at(&mut bar, &mut run, 3);
    let (_old, old) = manager_at(&mut bar, &mut run, 2);
    assert!(taken(&log).contains(&Seen::NightLight(NEUTRAL)), "told at its bind");
    taken(&old);
    manager.set_reduced_motion(ActiveState::Enabled);
    manager.set_night_light(3000);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::NightLight(3000)]);
    assert_eq!(taken(&old), [], "version 2 has no such event");

    let middle = window_middle(&run);
    let w = OUTPUTS[0].width;
    let blue = (middle.x, middle.y + HEIGHT / 4);
    let expected = Affine::warmed(&ScreenFilter::default(), 3000.0)
        .expect("a pass")
        .apply(BLUE);
    assert!(expected[2] < 200, "blue lowered: {expected:?}");
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(pixel(&frame, w, blue.0, blue.1), expected, "drawn at once");
    run.state.capture(1).expect("frame of output 1");
    let held = |run: &Running| {
        let mut outputs = run.state.space.outputs();
        outputs.any(holds_pass::<PixmanRenderer>)
    };
    assert!(held(&run), "the pass is drawn");

    let later = crate::state::build_output(
        "later",
        &crate::state::placeholder_identity("later"),
        (640, 480).into(),
        60_000,
        smithay::utils::Transform::Normal,
        1.0,
    );
    let look = run.state.a11y.look(&later, None, None);
    assert_eq!(
        look.filter,
        Affine::warmed(&ScreenFilter::default(), 3000.0),
        "an output added later is drawn warm"
    );

    manager.set_night_light(NEUTRAL);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::NightLight(NEUTRAL)]);
    assert!(!held(&run), "off, the offscreen frame goes");
    let frame = run.state.capture(0).expect("frame of output 0");
    assert_eq!(pixel(&frame, w, blue.0, blue.1), BLUE, "off");
    run.stop();
}

/// Without reduced motion a change is drawn over a second: the temperature set is told at once,
/// and what is drawn moves to it.
#[test]
fn night_light_moves_to_the_temperature_set() {
    use crate::a11y::NEUTRAL;
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager_at(&mut bar, &mut run, 3);
    taken(&log);
    manager.set_night_light(2500);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::NightLight(2500)], "told at once");
    let night = run.state.a11y.night;
    let (from, since) = night.ramp.expect("a ramp, motion not being reduced");
    assert_eq!(from, NEUTRAL as f32, "from what was drawn");
    let half = night.shown(since + Duration::from_millis(500));
    assert!((half - 4500.0).abs() < 1.0, "half way at half the ramp: {half}");
    assert_eq!(night.shown(since + Duration::from_secs(2)), 2500.0);
    run.stop();
}

/// The transform stays while the session is locked, so the lock screen does not turn white at
/// night (decision 37): a white lock surface is drawn warm.
#[test]
fn night_light_stays_while_locked() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager_at(&mut bar, &mut run, 3);
    manager.set_reduced_motion(ActiveState::Enabled);
    manager.set_night_light(3000);
    bar.roundtrip(&mut run);
    let (mut locker, _lock, _surface) = lock_session_in(&mut run, [255; 4]);
    // Its buffer committed.
    locker.roundtrip(&mut run);
    assert!(run.state.lock.is_some(), "locked");
    let white = [255; 4];
    let warm = crate::a11y::Affine::warmed(&ScreenFilter::default(), 3000.0)
        .expect("a pass")
        .apply(white);
    // The output the lock surface was given; the other shows no surface while locked.
    let middles: Vec<[u8; 4]> = (0..OUTPUTS.len())
        .map(|index| {
            let frame = run.state.capture(index).expect("a frame");
            let (w, h) = (OUTPUTS[index].width, OUTPUTS[index].height);
            pixel(&frame, w, w / 2, h / 2)
        })
        .collect();
    assert!(middles.contains(&warm), "the lock surface, warm: {middles:?}");
    assert!(!middles.contains(&white), "and nowhere white: {middles:?}");
    run.stop();
}

/// A capture is taken before the transform, as before the filters: with night light on, a
/// capture of the output holds the window's blue unchanged while the output shows it warm.
#[test]
fn night_light_is_not_in_a_capture() {
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager_at(&mut bar, &mut run, 3);
    manager.set_reduced_motion(ActiveState::Enabled);
    manager.set_night_light(3000);
    bar.roundtrip(&mut run);
    let middle = window_middle(&run);
    let shm: wl_shm::WlShm = bar.bind(1);
    let copy: ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1 = bar.bind(1);
    let (_source, session) = output_session(
        &mut bar,
        &mut run,
        &copy,
        0,
        ext_image_copy_capture_manager_v1::Options::empty(),
    );
    let (w, h) = (OUTPUTS[0].width, OUTPUTS[0].height);
    let (buffer, file) = bar.buffer(&shm, w, h, [0x55; 4]);
    let frame = session.create_frame(&bar.queue.handle(), ());
    frame.attach_buffer(&buffer);
    frame.damage_buffer(0, 0, w, h);
    frame.capture();
    bar.pump(&mut run, "the frame is captured", |client, _| {
        client.captured.is_some()
    });
    assert_eq!(bar.client.captured, Some(Ok(())), "the frame is ready");
    let captured = contents(&file, (w * h * 4) as usize);
    let blue = (middle.x, middle.y + HEIGHT / 4);
    let [b, g, r, a] = pixel(&captured, w, blue.0, blue.1);
    assert_eq!([r, g, b, a], BLUE, "not warmed");
    let shown = run.state.capture(0).expect("frame of output 0");
    assert_ne!(pixel(&shown, w, blue.0, blue.1), BLUE, "the output itself is");
    run.stop();
}

/// A temperature outside 2500 to 6500 K is `invalid_value`, and changes nothing.
#[test]
fn night_light_outside_its_bounds_is_a_protocol_error() {
    use crate::a11y::NEUTRAL;
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, _log) = manager_at(&mut bar, &mut run, 3);
    manager.set_night_light(2499);
    bar.connection.flush().expect("flush");
    let started = Instant::now();
    let error = loop {
        if let Some(error) = bar.connection.protocol_error() {
            break error;
        }
        assert!(started.elapsed() < TIMEOUT, "the error: not in time");
        if let Some(guard) = bar.queue.prepare_read() {
            drop(guard.read());
        }
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
    };
    assert_eq!(error.object_interface, MANAGER);
    assert_eq!(
        error.code,
        athanor_a11y_manager_v1::Error::InvalidValue as u32
    );
    assert_eq!(run.state.a11y.night.kelvin, NEUTRAL, "nothing changed");
    run.stop();
}

/// With no colour pass the compositor stores no temperature and tells every manager 6500 K, so
/// that the bar shows night light off.
#[test]
fn night_light_without_a_pass_is_told_off() {
    use crate::a11y::NEUTRAL;
    let mut run = Running::start(None);
    let mut bar = Local::connect(&mut run, None);
    let (manager, log) = manager_at(&mut bar, &mut run, 3);
    manager.set_reduced_motion(ActiveState::Enabled);
    manager.set_night_light(3000);
    bar.roundtrip(&mut run);
    taken(&log);
    run.state.no_filter_pass();
    bar.roundtrip(&mut run);
    assert!(taken(&log).contains(&Seen::NightLight(NEUTRAL)), "told it is off");
    manager.set_night_light(2500);
    bar.roundtrip(&mut run);
    assert_eq!(taken(&log), [Seen::NightLight(NEUTRAL)], "asked for one");
    assert_eq!(run.state.a11y.night.kelvin, 3000, "what cannot be shown is not stored");
    run.stop();
}

/// A client bound at version 1 works as before and leaves the state false, so the bell blinks.
#[test]
fn a_version_1_client_leaves_the_bell_blinking() {
    let mut run = Running::start(None);
    let (mut local, _toplevel) = belled(&mut run);
    let (manager, log) = manager_at(&mut local, &mut run, 1);
    assert_eq!(manager.version(), 1);
    assert_eq!(taken(&log), AT_BIND.to_vec(), "the events of version 1");
    manager.set_magnifier(ActiveState::Enabled);
    local.roundtrip(&mut run);
    assert!(!run.state.bell.reduced_motion);
    ring(&mut run, &mut local, true);
    assert!(hidden(&super::marks::frame(&mut run)), "hidden: it blinks");
    run.stop();
}
