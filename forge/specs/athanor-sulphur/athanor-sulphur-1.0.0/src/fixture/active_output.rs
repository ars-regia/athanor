//! A layer surface opened without an output goes to the active output (maintainer decision,
//! 2026-12-03; `State::active_output`), on the fixture's two outputs.

use super::full_screen::window;
use super::marks::lock_the_session;
use super::*;
use smithay::output::Output;
use zwlr_layer_surface_v1::KeyboardInteractivity;

/// Opens a layer surface named `namespace` on the top layer without an output, mapped with
/// `keyboard`: the output it was placed on.
fn open(
    run: &mut Running,
    local: &mut Local,
    namespace: &str,
    keyboard: KeyboardInteractivity,
) -> Option<Output> {
    let compositor: wl_compositor::WlCompositor = local.bind(4);
    let shm: wl_shm::WlShm = local.bind(1);
    let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = local.bind(4);
    let qh = local.queue.handle();
    let surface = compositor.create_surface(&qh, ());
    let layer = shell.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Top,
        namespace.into(),
        &qh,
        (),
    );
    layer.set_size(100, 100);
    layer.set_keyboard_interactivity(keyboard);
    assert!(local.answer(run, &surface), "{namespace} is configured");
    let (serial, width, height) = local.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let (buffer, _) = local.buffer(&shm, width as i32, height as i32, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    local.roundtrip(run);
    run.state
        .space
        .outputs()
        .find(|output| {
            layer_map_for_output(output)
                .layers()
                .any(|layer| layer.namespace() == namespace)
        })
        .cloned()
}

/// The middle of output `index`.
fn middle(run: &Running, index: usize) -> Point<f64, Logical> {
    let area = run
        .state
        .space
        .output_geometry(&output_at(run, index))
        .expect("placed");
    let (x, y) = (area.loc.x + area.size.w / 2, area.loc.y + area.size.h / 2);
    Point::from((x, y)).to_f64()
}

/// The focused window's workspace decides over the pointer, and over the outputs the window
/// covers: a window across both outputs, mostly on the second, stays on the first's workspace.
#[test]
fn a_layer_surface_without_an_output_goes_to_the_focused_windows_output() {
    let mut run = Running::start(None);
    let (_app, _toplevel, window) = window(&mut run);
    let there = workspaces_of(&run, 1)[0];
    assert!(run.state.move_window_to(&window, there), "the window moves");
    assert_eq!(
        run.state.focused_window(),
        Some(window.clone()),
        "with the keyboard"
    );
    let pointer = middle(&run, 0);
    run.state.pointer_to(pointer, InputTime::now());
    let mut shell = Local::connect(&mut run, None);
    let placed = open(
        &mut run,
        &mut shell,
        "on-the-window",
        KeyboardInteractivity::None,
    );
    assert_eq!(placed, Some(output_at(&run, 1)), "the window's output");

    let home = workspaces_of(&run, 0)[0];
    assert!(
        run.state.move_window_to(&window, home),
        "the window comes back"
    );
    let first = run
        .state
        .space
        .output_geometry(&output_at(&run, 0))
        .expect("placed");
    let across = Point::from((first.loc.x + first.size.w - 20, first.loc.y));
    run.state.space.relocate_element(&window, across);
    // The outputs an element covers are cached, and updated by a refresh.
    run.state.space.refresh();
    let covered = run.state.space.outputs_for_element(&window);
    assert_eq!(covered.len(), 2, "the window is across both outputs");
    run.state.pointer_to(middle(&run, 1), InputTime::now());
    assert_eq!(
        run.state.focused_window(),
        Some(window.clone()),
        "still focused"
    );
    let placed = open(&mut run, &mut shell, "across", KeyboardInteractivity::None);
    assert_eq!(placed, Some(output_at(&run, 0)), "its workspace's output");
    run.stop();
}

/// With no window focused, the output under the pointer.
#[test]
fn without_a_focused_window_the_pointers_output() {
    let mut run = Running::start(None);
    run.state.set_keyboard_focus(None);
    assert_eq!(
        run.state.focused_window(),
        None,
        "no window has the keyboard"
    );
    run.state.pointer_to(middle(&run, 1), InputTime::now());
    let mut shell = Local::connect(&mut run, None);
    let placed = open(&mut run, &mut shell, "pointer", KeyboardInteractivity::None);
    assert_eq!(placed, Some(output_at(&run, 1)), "the pointer's output");
    run.stop();
}

/// A layer surface with the keyboard is no window: the pointer decides.
#[test]
fn a_focused_layer_surface_leaves_it_to_the_pointer() {
    let mut run = Running::start(None);
    let (_app, _toplevel, _window) = window(&mut run);
    run.state.pointer_to(middle(&run, 1), InputTime::now());
    let mut shell = Local::connect(&mut run, None);
    let placed = open(
        &mut run,
        &mut shell,
        "exclusive",
        KeyboardInteractivity::Exclusive,
    );
    assert_eq!(placed, Some(output_at(&run, 0)), "the window's output");
    assert!(
        run.state.exclusive_layer().is_some(),
        "it holds the keyboard"
    );
    assert_eq!(run.state.focused_window(), None, "no window has it");
    let placed = open(&mut run, &mut shell, "after", KeyboardInteractivity::None);
    assert_eq!(placed, Some(output_at(&run, 1)), "the pointer's output");
    run.stop();
}

/// While locked, the lock surface has the keyboard, which is no window: the pointer decides.
#[test]
fn while_locked_the_pointers_output() {
    let mut run = Running::start(None);
    let (_app, _toplevel, _window) = window(&mut run);
    run.state.pointer_to(middle(&run, 1), InputTime::now());
    let _locker = lock_the_session(&mut run);
    assert!(run.state.lock.is_some(), "the session is locked");
    let mut shell = Local::connect(&mut run, None);
    let placed = open(&mut run, &mut shell, "locked", KeyboardInteractivity::None);
    assert_eq!(placed, Some(output_at(&run, 1)), "the pointer's output");
    run.stop();
}

/// An output turned off is passed over while another is on; with both off, the active output.
#[test]
fn an_output_that_is_off_is_passed_over() {
    let mut run = Running::start(None);
    let (_app, _toplevel, window) = window(&mut run);
    let there = workspaces_of(&run, 1)[0];
    assert!(run.state.move_window_to(&window, there), "the window moves");
    run.state.pointer_to(middle(&run, 1), InputTime::now());
    let (first, second) = (output_at(&run, 0), output_at(&run, 1));
    run.state.set_output_power(&second, false);
    let mut shell = Local::connect(&mut run, None);
    let placed = open(&mut run, &mut shell, "one-off", KeyboardInteractivity::None);
    assert_eq!(placed, Some(first.clone()), "the output that is on");
    run.state.set_output_power(&first, false);
    let placed = open(
        &mut run,
        &mut shell,
        "both-off",
        KeyboardInteractivity::None,
    );
    assert_eq!(placed, Some(second), "the window's output");
    run.stop();
}

/// A focused window whose workspace's output the space no longer shows gives no candidate: the
/// pointer's output decides, not the output that is gone.
#[test]
fn a_focused_windows_output_the_space_does_not_show_is_passed_over() {
    let mut run = Running::start(None);
    let (_app, _toplevel, window) = window(&mut run);
    let there = workspaces_of(&run, 1)[0];
    assert!(run.state.move_window_to(&window, there), "the window moves");
    run.state.pointer_to(middle(&run, 0), InputTime::now());
    let (first, second) = (output_at(&run, 0), output_at(&run, 1));
    run.state.space.unmap_output(&second);
    assert_eq!(
        run.state.focused_window(),
        Some(window.clone()),
        "still focused"
    );
    assert_eq!(
        run.state.output_of_workspace(there),
        Some(second),
        "its workspace's output"
    );
    let mut shell = Local::connect(&mut run, None);
    let placed = open(&mut run, &mut shell, "gone", KeyboardInteractivity::None);
    assert_eq!(placed, Some(first), "the pointer's output");
    run.stop();
}
