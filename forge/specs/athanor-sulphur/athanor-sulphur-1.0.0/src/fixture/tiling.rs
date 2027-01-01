//! OS12: the automatic tiling of a workspace, from the toggle to the windows' places
//! (`docs/superpowers/plans/2026-10-31-compositor-tiling.md`).

use super::client_bounds::leaves;
use super::output_return::{plug_second, unplug};
use super::*;
use crate::workspace::WorkspaceId;
use smithay::desktop::Window;
use smithay::output::Output;
use smithay::utils::Rectangle;

/// The whole first output as one tile, and its two halves, the gaps taken off (D4).
const WHOLE: (i32, i32, i32, i32) = (8, 8, 1264, 784);
const LEFT: (i32, i32, i32, i32) = (8, 8, 628, 784);
const RIGHT: (i32, i32, i32, i32) = (644, 8, 628, 784);

fn rect((x, y, w, h): (i32, i32, i32, i32)) -> Rectangle<i32, Logical> {
    Rectangle::new((x, y).into(), (w, h).into())
}

/// The tiled states `window` was last sent (D8), read in the compositor: the fixture binds
/// `xdg_wm_base` at version 1, to which Smithay sends none of them.
fn tiled_states(window: &Window) -> usize {
    let toplevel = window.toplevel().expect("a toplevel");
    let states = toplevel.with_pending_state(|state| state.states.clone());
    crate::workspace::TILED
        .iter()
        .filter(|tiled| states.contains(**tiled))
        .count()
}

/// Minimises the fixture's window, which never answers a configure, so that the tests' windows
/// are the only ones of the first output's workspace.
fn without_the_fixture(run: &mut Running) {
    let (window, _) = fixture_window(run);
    assert!(
        run.state.minimise(&window),
        "the fixture's window is minimised"
    );
}

/// A window of a new client, on top with the keyboard.
fn window(run: &mut Running) -> (Local, xdg_toplevel::XdgToplevel, Window) {
    let mut local = Local::connect(run, None);
    let toplevel = local.toplevel(run);
    let window = window_of(run, local.id.as_ref().expect("an id"));
    (local, toplevel, window)
}

/// The active workspace of the first output.
fn first_workspace(run: &Running) -> WorkspaceId {
    let output = run.state.space.outputs().next().expect("an output");
    run.state.active_workspace(output).expect("a workspace")
}

/// Runs `change`, then each of `locals` answers the configure it brings: their configures.
fn answer_all(
    run: &mut Running,
    locals: &mut [&mut Local],
    change: impl FnOnce(&mut Running),
) -> Vec<(i32, i32, Vec<u32>)> {
    for local in locals.iter_mut() {
        local.roundtrip(run);
        local.client.configure = None;
    }
    change(run);
    locals.iter_mut().map(|local| local.redraw(run)).collect()
}

fn geometry(run: &Running, window: &Window) -> Rectangle<i32, Logical> {
    run.state
        .space
        .element_geometry(window)
        .expect("the window is mapped")
}

/// The toggle tiles the windows of the workspace: the topmost takes the whole area, the next
/// splits it, side by side on an output wider than high (D2, D7), each with the tiled states.
#[test]
fn two_windows_share_an_output() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut lower, _, below) = window(&mut run);
    let (mut upper, _, above) = window(&mut run);
    let id = first_workspace(&run);

    let answers = answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        run.state.set_tiling(id, true)
    });

    assert!(run.state.is_tiled(id));
    assert_eq!((answers[0].0, answers[0].1), (LEFT.2, LEFT.3));
    assert_eq!((answers[1].0, answers[1].1), (RIGHT.2, RIGHT.3));
    assert_eq!((tiled_states(&above), tiled_states(&below)), (4, 4));
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert_eq!(geometry(&run, &below), rect(RIGHT));
    run.stop();
}

/// The toggle turned off gives each window back the place and the size it had floating, without
/// the tiled states (D7, D8).
#[test]
fn turning_tiling_off_returns_each_window_to_its_place() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut lower, _, below) = window(&mut run);
    let (mut upper, _, above) = window(&mut run);
    run.state.move_window(&below, (100, 300).into());
    let before = [geometry(&run, &above), geometry(&run, &below)];
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        run.state.set_tiling(id, true)
    });

    let answers = answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        run.state.set_tiling(id, false)
    });

    assert!(!run.state.is_tiled(id));
    for ((width, height, _), was) in answers.iter().zip(before) {
        assert_eq!((*width, *height), (was.size.w, was.size.h));
    }
    assert_eq!((tiled_states(&above), tiled_states(&below)), (0, 0));
    assert_eq!([geometry(&run, &above), geometry(&run, &below)], before);
    run.stop();
}

/// No workspace is tiled until the toggle says so, and a new window floats where it is placed.
#[test]
fn a_workspace_is_floating_by_default() {
    let mut run = Running::start(None);
    let outputs: Vec<_> = run.state.space.outputs().cloned().collect();
    for output in &outputs {
        for id in run.state.workspaces(output) {
            assert!(!run.state.is_tiled(*id));
        }
    }
    // Placed as the first window, as the fixture's is, not cascaded from it (#941).
    run.state.spawned.clear();
    let (_local, _, window) = window(&mut run);
    assert_eq!(tiled_states(&window), 0);
    let (fixture, _) = fixture_window(&run);
    assert_eq!(geometry(&run, &window).loc, geometry(&run, &fixture).loc);
    run.stop();
}

/// Tiling is a workspace's own: a window on the next workspace keeps its place and its size, and
/// comes back to them.
#[test]
fn tiling_on_one_workspace_leaves_the_next_alone() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (_kept_client, _, kept) = window(&mut run);
    let (mut tiled_client, _, tile) = window(&mut run);
    let output = run
        .state
        .space
        .outputs()
        .next()
        .cloned()
        .expect("an output");
    let id = first_workspace(&run);
    let next = run.state.workspaces(&output)[1];
    let before = geometry(&run, &kept);
    assert!(run.state.move_window_to(&kept, next));

    answer_all(&mut run, &mut [&mut tiled_client], |run| {
        run.state.set_tiling(id, true)
    });

    assert_eq!(geometry(&run, &tile), rect(WHOLE));
    assert!(!run.state.is_tiled(next));
    assert_eq!(tiled_states(&kept), 0);
    assert!(run.state.activate_workspace(next));
    assert_eq!(geometry(&run, &kept), before);
    run.stop();
}

impl Local {
    /// A tiling object of the workspace handle `handle`, from a new manager, its first state
    /// heard.
    fn tiling(
        &mut self,
        run: &mut Running,
        handle: &ext_workspace_handle_v1::ExtWorkspaceHandleV1,
    ) -> athanor_workspace_tiling::athanor_workspace_tiling_v1::AthanorWorkspaceTilingV1 {
        let manager: athanor_workspace_tiling::athanor_workspace_tiling_manager_v1::AthanorWorkspaceTilingManagerV1 =
            self.bind(1);
        let qh = self.queue.handle();
        let object = manager.get_tiling(handle, &qh, ());
        self.roundtrip(run);
        object
    }

    /// The events the tiling object `object` was sent, in order: a state, or `None` for
    /// `removed`.
    fn tilings_of(
        &self,
        object: &athanor_workspace_tiling::athanor_workspace_tiling_v1::AthanorWorkspaceTilingV1,
    ) -> Vec<Option<u32>> {
        self.client
            .tilings
            .iter()
            .filter(|(id, _)| *id == object.id())
            .map(|(_, state)| *state)
            .collect()
    }
}

const FLOATING: Option<u32> = Some(0);
const TILED: Option<u32> = Some(1);

/// `athanor_workspace_tiling_manager_v1` is privileged (OS4, D12): the fixture's bar, granted
/// it, sees it; the bar's identity inside a security context, the control center and a client
/// with no line do not.
#[test]
fn os4_only_the_bar_is_granted_tiling() {
    const MANAGER: &str = "athanor_workspace_tiling_manager_v1";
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

/// A tiling object is sent its workspace's state at once and at every change, whoever made
/// it; its `set_state` applies at once, and an object of another workspace hears nothing.
#[test]
fn the_tiling_state_follows_the_toggle() {
    let mut run = Running::start(None);
    let (mut local, _manager) = workspace_client(&mut run);
    let order = heard(&local.client, 0);
    let (first, second) = (
        workspace_handle(&local.client, &order[0].0),
        workspace_handle(&local.client, &order[1].0),
    );
    let object = local.tiling(&mut run, &first);
    let other = local.tiling(&mut run, &second);
    assert_eq!(local.tilings_of(&object), [FLOATING], "sent at once");
    let id = first_workspace(&run);

    object.set_state(athanor_workspace_tiling::athanor_workspace_tiling_v1::State::Tiled);
    local.roundtrip(&mut run);
    assert!(run.state.is_tiled(id), "applied at once");
    assert_eq!(local.tilings_of(&object), [FLOATING, TILED]);

    run.state.set_tiling(id, false);
    local.roundtrip(&mut run);
    assert_eq!(
        local.tilings_of(&object),
        [FLOATING, TILED, FLOATING],
        "whoever changes it"
    );
    assert_eq!(
        local.tilings_of(&other),
        [FLOATING],
        "another workspace hears nothing"
    );
    run.stop();
}

/// A workspace removed ends its tiling objects with `removed`, and a `set_state` on them
/// afterwards tiles nothing, as for any workspace that is gone.
#[test]
fn a_workspace_gone_ends_its_tiling_object() {
    let mut run = Running::start(None);
    let (mut watcher, _manager) = workspace_client(&mut run);
    let mut app = Local::connect(&mut run, None);
    let other = app.another(&mut run, "moved");
    let window = app.server_window(&run, &other.surface);
    let list = workspaces_of(&run, 0);
    assert!(run.state.move_window_to(&window, list[1]));
    watcher.roundtrip(&mut run);
    let order = heard(&watcher.client, 0);
    let second = workspace_handle(&watcher.client, &order[1].0);
    let object = watcher.tiling(&mut run, &second);
    assert_eq!(watcher.tilings_of(&object), [FLOATING]);

    assert!(run.state.move_window_to(&window, list[0]));
    watcher.roundtrip(&mut run);
    assert_eq!(watcher.tilings_of(&object), [FLOATING, None], "removed");

    object.set_state(athanor_workspace_tiling::athanor_workspace_tiling_v1::State::Tiled);
    watcher.roundtrip(&mut run);
    assert!(!run.state.is_tiled(list[1]), "inert");
    assert_eq!(watcher.tilings_of(&object), [FLOATING, None]);
    let late = watcher.tiling(&mut run, &second);
    assert_eq!(
        watcher.tilings_of(&late),
        [None],
        "made for a workspace already gone"
    );
    run.stop();
}

/// A second tiling object of one workspace from one client is the `already_made` error, which
/// bounds what each change walks; another client makes its own.
#[test]
fn a_second_tiling_object_of_a_workspace_is_an_error() {
    let mut run = Running::start(None);
    let (mut other, _other_manager) = workspace_client(&mut run);
    let (mut local, _manager) = workspace_client(&mut run);
    let first = workspace_handle(&local.client, &heard(&local.client, 0)[0].0);
    let object = local.tiling(&mut run, &first);
    let theirs = workspace_handle(&other.client, &heard(&other.client, 0)[0].0);
    let their_object = other.tiling(&mut run, &theirs);
    assert_eq!(
        other.tilings_of(&their_object),
        [FLOATING],
        "another client's own"
    );
    assert_eq!(local.tilings_of(&object), [FLOATING]);
    assert_eq!(run.state.workspace_tilings.len(), 2);

    let manager: athanor_workspace_tiling::athanor_workspace_tiling_manager_v1::AthanorWorkspaceTilingManagerV1 =
        local.bind(1);
    let qh = local.queue.handle();
    let _second = manager.get_tiling(&first, &qh, ());
    local.connection.flush().expect("flush");
    run.until("the client is disconnected", |state| {
        state.workspace_tilings.len() == 1
    });
    let started = Instant::now();
    let error = loop {
        if let Some(error) = local.connection.protocol_error() {
            break error;
        }
        assert!(started.elapsed() < TIMEOUT, "the error: not in time");
        if let Some(guard) = local.queue.prepare_read() {
            drop(guard.read());
        }
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
    };
    assert_eq!(
        error.object_interface,
        "athanor_workspace_tiling_manager_v1"
    );
    assert_eq!(
        error.code,
        athanor_workspace_tiling::athanor_workspace_tiling_manager_v1::Error::AlreadyMade as u32
    );
    run.stop();
}

/// The halves of the first output's left tile, one above the other (D2: it is higher than wide).
const LEFT_TOP: (i32, i32, i32, i32) = (8, 8, 628, 388);
const LEFT_BOTTOM: (i32, i32, i32, i32) = (8, 404, 628, 388);
/// The halves of the first output under a bar 30 high (`Local::bar`).
const LEFT_UNDER_BAR: (i32, i32, i32, i32) = (8, 38, 628, 754);
const RIGHT_UNDER_BAR: (i32, i32, i32, i32) = (644, 38, 628, 754);
/// The whole first output, where a window is maximised or full screen.
const OUTPUT: (i32, i32, i32, i32) = (0, 0, 1280, 800);

/// Two windows tiled side by side on the first output's workspace, each answered.
struct Pair {
    lower: Local,
    upper: Local,
    upper_toplevel: xdg_toplevel::XdgToplevel,
    below: Window,
    above: Window,
    id: WorkspaceId,
}

fn tiled_pair(run: &mut Running) -> Pair {
    without_the_fixture(run);
    let (mut lower, _, below) = window(run);
    let (mut upper, upper_toplevel, above) = window(run);
    let id = first_workspace(run);
    answer_all(run, &mut [&mut upper, &mut lower], |run| {
        run.state.set_tiling(id, true)
    });
    assert_eq!(geometry(run, &above), rect(LEFT));
    assert_eq!(geometry(run, &below), rect(RIGHT));
    Pair {
        lower,
        upper,
        upper_toplevel,
        below,
        above,
        id,
    }
}

/// How many windows the tree of `id` holds.
fn tiles(run: &Running, id: WorkspaceId) -> usize {
    run.state
        .tilings
        .iter()
        .find(|(kept, _)| *kept == id)
        .map_or(0, |(_, tree)| tree.windows().len())
}

/// The rectangle the tree of `id` gives `window` in its workspace's area.
fn tile_of(run: &Running, id: WorkspaceId, window: &Window) -> Rectangle<i32, Logical> {
    let area = run
        .state
        .output_of_workspace(id)
        .and_then(|output| run.state.window_area_on(&output))
        .expect("an area");
    let (_, tree) = run
        .state
        .tilings
        .iter()
        .find(|(kept, _)| *kept == id)
        .expect("a tree");
    tree.layout(area)
        .into_iter()
        .find(|(kept, _)| *kept == window)
        .map(|(_, tile)| tile)
        .expect("a tile")
}

/// Whether `local` was sent a configure since it last answered one, after a roundtrip.
fn configured(run: &mut Running, local: &mut Local) -> bool {
    local.roundtrip(run);
    local.client.configure.is_some()
}

/// Where `placed` puts a window of the fixture's size on its home output.
fn placed_new(run: &Running, window: &Window) -> Rectangle<i32, Logical> {
    let area = run.state.home_area(window).expect("an area");
    let size = (WIDTH, HEIGHT).into();
    let at = crate::state::placed(area, Rectangle::new((0, 0).into(), size));
    Rectangle::new(at, size)
}

impl Local {
    /// A toplevel of a new surface, before its first commit; `redraw` maps it at the size of its
    /// initial configure.
    fn unborn(&mut self) -> (wl_surface::WlSurface, xdg_toplevel::XdgToplevel) {
        let compositor: wl_compositor::WlCompositor = self.bind(4);
        let wm_base: xdg_wm_base::XdgWmBase = self.bind(1);
        let seat: wl_seat::WlSeat = self.bind(1);
        let qh = self.queue.handle();
        self.pointer = Some(seat.get_pointer(&qh, ()));
        self.seat = Some(seat);
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        self.client.configure = None;
        self.window = Some((surface.clone(), xdg));
        (surface, toplevel)
    }

    /// Answers the next configure with a buffer of `width` by `height`, whatever it asked.
    fn draw_at(&mut self, run: &mut Running, width: i32, height: i32) {
        self.pump(run, "the window is configured", |client, _| {
            client.configure.is_some()
        });
        let (_, xdg) = self.window.clone().expect("a window");
        xdg.ack_configure(self.client.configure.take().expect("a configure"));
        self.client.toplevel_configure = None;
        self.draw_unasked(run, width, height);
    }

    /// Draws a buffer of `width` by `height`, answering no configure.
    fn draw_unasked(&mut self, run: &mut Running, width: i32, height: i32) {
        let (surface, _) = self.window.clone().expect("a window");
        let shm: wl_shm::WlShm = self.bind(1);
        let (buffer, _) = self.buffer(&shm, width, height, [0, 0, 0, 255]);
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
        self.roundtrip(run);
    }

    /// Commits a null buffer: the window hides.
    fn hide(&mut self, run: &mut Running) {
        let (surface, _) = self.window.clone().expect("a window");
        surface.attach(None, 0, 0);
        surface.commit();
        self.roundtrip(run);
    }

    /// Presses the left button at `at`, over this client's window: the serial it was sent.
    fn press_at(&mut self, run: &mut Running, at: Point<f64, Logical>) -> u32 {
        self.client.button = None;
        press(run, at);
        self.pump(run, "the press", |client, _| client.button.is_some());
        self.client.button.take().expect("a press")
    }
}

/// A move of `toplevel`, granted for its client's press at `at`.
fn move_tile(
    run: &mut Running,
    local: &mut Local,
    toplevel: &xdg_toplevel::XdgToplevel,
    at: Point<f64, Logical>,
) {
    let serial = local.press_at(run, at);
    let seat = local.seat.clone().expect("a seat");
    toplevel._move(&seat, serial);
    local.roundtrip(run);
    assert!(moving(run), "the move is granted");
}

/// A resize of `toplevel` by its bottom right corner, granted for its client's press at `at`.
fn resize_tile(
    run: &mut Running,
    local: &mut Local,
    toplevel: &xdg_toplevel::XdgToplevel,
    at: Point<f64, Logical>,
) {
    let serial = local.press_at(run, at);
    let seat = local.seat.clone().expect("a seat");
    toplevel.resize(&seat, serial, xdg_toplevel::ResizeEdge::BottomRight);
    local.roundtrip(run);
}

fn maximised(window: &Window) -> bool {
    crate::state::is_maximised(window)
}

/// A window born on a tiled workspace, then floating when the toggle turns off, is placed as a
/// new window is, at the size it answers with (D7).
#[test]
fn a_window_born_tiled_is_placed_when_tiling_ends() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut upper, _, _) = window(&mut run);
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, true)
    });
    let mut born = Local::connect(&mut run, None);
    let (surface, _) = born.unborn();
    surface.commit();
    born.redraw(&mut run);
    let window = born.server_window(&run, &surface);
    assert!(run.state.is_tile(&window), "born tiled");
    upper.redraw(&mut run);

    let answers = answer_all(&mut run, &mut [&mut born, &mut upper], |run| {
        run.state.set_tiling(id, false)
    });

    assert_eq!((answers[0].0, answers[0].1), (0, 0), "its own size");
    assert_eq!(tiled_states(&window), 0);
    assert_eq!(geometry(&run, &window), placed_new(&run, &window));
    run.stop();
}

/// A bar's frame lays the tiles out, and a tile whose size did not change is sent nothing, nor
/// is one whose client answered with another size.
#[test]
fn a_bar_frame_sends_no_configure() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        ..
    } = tiled_pair(&mut run);
    let mut shell = Local::connect(&mut run, None);
    upper.roundtrip(&mut run);
    lower.roundtrip(&mut run);
    upper.client.configure = None;
    lower.client.configure = None;
    let bar = shell.bar(&mut run, 30);
    upper.redraw(&mut run);
    lower.draw_at(&mut run, 600, 700);

    bar.commit();
    shell.roundtrip(&mut run);

    assert!(!configured(&mut run, &mut upper), "the same size");
    assert!(!configured(&mut run, &mut lower), "another size answered");
    run.stop();
}

/// A bar's exclusive zone takes its height off the tiles, and gives it back when it goes.
#[test]
fn a_bar_zone_narrows_the_tiles() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        below,
        above,
        ..
    } = tiled_pair(&mut run);
    let mut shell = Local::connect(&mut run, None);
    let mut bar = None;

    let answers = answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        bar = Some(shell.bar(run, 30));
    });
    assert_eq!(
        (answers[0].0, answers[0].1),
        (LEFT_UNDER_BAR.2, LEFT_UNDER_BAR.3)
    );
    assert_eq!(geometry(&run, &above), rect(LEFT_UNDER_BAR));
    assert_eq!(geometry(&run, &below), rect(RIGHT_UNDER_BAR));

    // The bar's client goes, and its layer surface with it (`layer_destroyed`).
    answer_all(&mut run, &mut [&mut upper, &mut lower], move |_| {
        drop((bar, shell));
    });
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert_eq!(geometry(&run, &below), rect(RIGHT));
    run.stop();
}

/// An output that takes another size lays its tiles out again.
#[test]
fn a_tile_fits_a_changed_output() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        below,
        above,
        ..
    } = tiled_pair(&mut run);

    let answers = answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        resize_first(run, 1000, 800)
    });

    assert_eq!((answers[0].0, answers[1].0), (488, 488));
    assert_eq!(geometry(&run, &above), rect((8, 8, 488, 784)));
    assert_eq!(geometry(&run, &below), rect((504, 8, 488, 784)));
    run.stop();
}

/// A client that does not answer its tile's configure stays where it stood, and goes to the
/// tile when it answers: a layout never waits on a client (Review Focus 2).
#[test]
fn a_client_slow_to_answer_keeps_its_place() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut lower, _, below) = window(&mut run);
    let (mut upper, _, above) = window(&mut run);
    let id = first_workspace(&run);
    let before = geometry(&run, &below);
    lower.roundtrip(&mut run);
    lower.client.configure = None;

    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, true)
    });
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert_eq!(geometry(&run, &below), before, "not answered yet");
    run.state.fit_tiles();
    assert_eq!(
        geometry(&run, &below),
        before,
        "a second layout does not move it"
    );

    lower.redraw(&mut run);
    assert_eq!(geometry(&run, &below), rect(RIGHT));
    run.stop();
}

/// A new window on a tiled workspace is sent its tile's size in its initial configure and maps
/// at its tile, with no second configure; the window it splits takes the other half. The
/// output is wide enough that the tile it splits is narrow and its halves side by side, so a
/// cascade from that tile would send the new window a lower height (`spawn`); a whole tile is
/// too wide to cascade from.
#[test]
fn a_new_window_first_shows_at_its_tile() {
    // The halves of the first output 2560 wide, and those of its left half, the inner one
    // wider by the half gap its edge keeps (`gapped`).
    const LEFT: (i32, i32, i32, i32) = (8, 8, 1268, 784);
    const RIGHT: (i32, i32, i32, i32) = (1284, 8, 1268, 784);
    const LEFT_LEFT: (i32, i32, i32, i32) = (8, 8, 628, 784);
    const LEFT_RIGHT: (i32, i32, i32, i32) = (644, 8, 632, 784);
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    resize_first(&mut run, 2560, 800);
    // `placement_area` reads the zones the layer map leaves, laid out again for the new size.
    smithay::desktop::layer_map_for_output(run.state.space.outputs().next().expect("an output"))
        .arrange();
    let (mut lower, _, below) = window(&mut run);
    let (mut upper, _, above) = window(&mut run);
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        run.state.set_tiling(id, true)
    });
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert_eq!(geometry(&run, &below), rect(RIGHT));
    let mut new = Local::connect(&mut run, None);
    let (surface, _) = new.unborn();
    surface.commit();

    let (width, height, _) = new.redraw(&mut run);

    assert_eq!(
        (width, height),
        (LEFT_RIGHT.2, LEFT_RIGHT.3),
        "the initial configure"
    );
    let window = new.server_window(&run, &surface);
    assert_eq!(tiled_states(&window), 4);
    assert_eq!(
        geometry(&run, &window),
        rect(LEFT_RIGHT),
        "at its first commit"
    );
    assert!(!configured(&mut run, &mut new), "no second configure");
    let (width, _, _) = upper.redraw(&mut run);
    assert_eq!(width, LEFT_LEFT.2);
    assert_eq!(geometry(&run, &above), rect(LEFT_LEFT));
    assert_eq!(geometry(&run, &below), rect(RIGHT));
    run.stop();
}

/// A window taken into a tile leaves the cascade, as one the user moved does: once the
/// workspace floats again, the next new window is placed as the first, not cascaded from a
/// window that held a tile (`spawn`).
#[test]
fn a_tiling_ends_the_cascade() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        id,
        ..
    } = tiled_pair(&mut run);
    answer_all(&mut run, &mut [&mut upper, &mut lower], |run| {
        run.state.set_tiling(id, false)
    });

    let (_, _, window) = window(&mut run);
    assert_eq!(geometry(&run, &window), placed_new(&run, &window));
    run.stop();
}

/// A window that commits without ever drawing takes no tile: the tiles stay as they are.
#[test]
fn a_window_that_never_draws_holds_no_tile() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut new = Local::connect(&mut run, None);
    let (surface, _) = new.unborn();
    surface.commit();
    new.pump(&mut run, "the initial configure", |client, _| {
        client.configure.is_some()
    });

    assert_eq!(tiles(&run, pair.id), 2);
    assert!(!configured(&mut run, &mut pair.upper));
    assert!(!configured(&mut run, &mut pair.lower));
    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    assert_eq!(geometry(&run, &pair.below), rect(RIGHT));
    run.stop();
}

/// The end of a client lays its workspace out once, not once for each tile the client had there,
/// and the tiles left share the area again.
#[test]
fn the_end_of_a_client_lays_its_tiles_out_once() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut leaving = Local::connect(&mut run, None);
    for _ in 0..16 {
        leaving.another(&mut run, "leaving");
    }
    assert_eq!(tiles(&run, pair.id), 18);
    run.state.layouts = 0;
    leaves(&mut run, leaving);
    assert!(run.state.layouts <= 2, "{} layouts", run.state.layouts);
    assert_eq!(tiles(&run, pair.id), 2);
    pair.upper.roundtrip(&mut run);
    pair.upper.redraw(&mut run);
    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    assert_eq!(geometry(&run, &pair.below), rect(RIGHT));
    run.stop();
}

/// The end of a tile that held the keyboard above a full-screen window gives it to that window,
/// which stands above the tiles again, not to the tile that was just below.
#[test]
fn the_end_of_the_tile_with_the_keyboard_gives_it_to_the_full_screen_window() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (mut other, _, full) = window(&mut run);
    answer_all(&mut run, &mut [&mut other], |run| {
        run.state.full_screen(&full, None)
    });
    run.state.focus(&pair.below);
    run.state.focus(&pair.above);
    assert!(level(&run, &pair.below) > level(&run, &full));
    pair.upper_toplevel.destroy();
    pair.upper.roundtrip(&mut run);
    assert_eq!(keyboard_focus(&run), Some(surface_of(&full)));
    run.stop();
}

/// So it does when a popup of the tile holds the keyboard and closes after the tile, while the
/// same requests are served.
#[test]
fn a_popup_that_closes_after_its_tile_gives_the_keyboard_to_the_full_screen_window() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (mut other, _, full) = window(&mut run);
    answer_all(&mut run, &mut [&mut other], |run| {
        run.state.full_screen(&full, None)
    });
    run.state.focus(&pair.below);
    run.state.focus(&pair.above);
    let (_, xdg) = pair.upper.window.clone().expect("the tile");
    let (popup, surface) = grabbing_popup(&mut pair.upper, &mut run, &xdg);
    let held = keyboard_focus(&run).expect("a keyboard focus");
    assert!(run.state.popups.find_popup(&held).is_some());
    pair.upper_toplevel.destroy();
    popup.destroy();
    surface.destroy();
    pair.upper.roundtrip(&mut run);
    assert_eq!(keyboard_focus(&run), Some(surface_of(&full)));
    run.stop();
}

/// A client may destroy the surface of its window before the toplevel, with frames in between: the
/// window leaves its tile, its workspace's count and the list of windows as it leaves the screen.
#[test]
fn a_surface_destroyed_before_its_toplevel_ends_its_window() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut watcher = Local::connect(&mut run, None);
    let _list: ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1 = watcher.bind(1);
    watcher.roundtrip(&mut run);
    let closed = |watcher: &Local| watcher.client.listed.iter().filter(|l| l.closed).count();
    assert_eq!(closed(&watcher), 0);
    pair.lower.roundtrip(&mut run);
    pair.lower.client.configure = None;

    let (surface, xdg) = pair.upper.window.clone().expect("a window");
    surface.destroy();
    pair.upper.roundtrip(&mut run);
    watcher.pump(&mut run, "the window leaves the screen", |_, state| {
        !state.space.elements().any(|window| *window == pair.above)
    });
    assert_eq!(tiles(&run, pair.id), 1);
    assert_eq!(run.state.workspace_windows_held, run.state.count_windows());
    let (width, height, _) = pair.lower.redraw(&mut run);
    assert_eq!((width, height), (WHOLE.2, WHOLE.3));
    assert_eq!(geometry(&run, &pair.below), rect(WHOLE));
    watcher.roundtrip(&mut run);
    assert_eq!(closed(&watcher), 1);

    pair.upper_toplevel.destroy();
    xdg.destroy();
    pair.upper.roundtrip(&mut run);
    assert_eq!(tiles(&run, pair.id), 1);
    assert_eq!(keyboard_focus(&run), Some(surface_of(&pair.below)));
    run.stop();
}

/// So it ends while the session is locked: the keyboard stays on the lock surface, and the unlock
/// gives it to the window that is left.
#[test]
fn a_surface_destroyed_before_its_toplevel_ends_its_window_while_locked() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (mut locker, lock) = lock_session(&mut run);
    let held = keyboard_focus(&run);
    let (surface, xdg) = pair.upper.window.clone().expect("a window");
    surface.destroy();
    pair.upper.roundtrip(&mut run);
    locker.pump(&mut run, "the window leaves the space", |_, state| {
        !state.space.elements().any(|window| *window == pair.above)
    });
    assert_eq!(tiles(&run, pair.id), 1);
    assert_eq!(keyboard_focus(&run), held);
    pair.upper_toplevel.destroy();
    xdg.destroy();
    pair.upper.roundtrip(&mut run);
    assert_eq!(keyboard_focus(&run), held);

    lock.unlock_and_destroy();
    locker.roundtrip(&mut run);
    assert_eq!(keyboard_focus(&run), Some(surface_of(&pair.below)));
    run.stop();
}

/// So it ends when its output is unplugged between the two and plugged in again: nothing of it
/// is left on either output.
#[test]
fn a_surface_destroyed_before_its_toplevel_ends_its_window_across_an_unplug() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let second = output_at(&run, 1);
    let id = run.state.workspaces(&second)[0];
    run.state.set_tiling(id, true);
    assert!(run.state.move_window_to(&pair.above, id));
    assert_eq!((tiles(&run, id), tiles(&run, pair.id)), (1, 1));

    let (surface, xdg) = pair.upper.window.clone().expect("a window");
    surface.destroy();
    pair.upper.roundtrip(&mut run);
    unplug(&mut run, &second);
    assert!(!run.state.windows().any(|window| *window == pair.above));
    plug_second(&mut run);
    assert_eq!((tiles(&run, id), tiles(&run, pair.id)), (0, 1));
    pair.upper_toplevel.destroy();
    xdg.destroy();
    pair.upper.roundtrip(&mut run);
    assert_eq!((tiles(&run, id), tiles(&run, pair.id)), (0, 1));
    assert_eq!(keyboard_focus(&run), Some(surface_of(&pair.below)));
    run.stop();
}

/// Every way a window's place on a workspace ends takes it out of the tree: its destruction, a
/// null buffer, a minimise, a move to another workspace, a drop on another output, and the end
/// of its workspace's tiling, which the removal of its output no longer ends: the workspace
/// keeps its tree on the first output (Review Focus 1, #2156).
#[test]
fn no_end_leaves_a_tile_behind() {
    let mut run = Running::start(None);
    let pair = tiled_pair(&mut run);
    let id = pair.id;
    let output = output_at(&run, 0);
    let next = run.state.workspaces(&output)[1];

    let (mut destroyed, toplevel, gone) = window(&mut run);
    assert_eq!(tiles(&run, id), 3, "a new window enters");
    toplevel.destroy();
    destroyed.roundtrip(&mut run);
    assert_eq!(tiles(&run, id), 2, "destroyed");
    assert!(!run.state.is_tile(&gone));

    let (mut hidden, _, hiding) = window(&mut run);
    hidden.hide(&mut run);
    assert!(!run.state.is_tile(&hiding), "a null buffer");

    let (_minimised, _, minimising) = window(&mut run);
    assert!(run.state.minimise(&minimising));
    assert!(!run.state.is_tile(&minimising), "minimised");

    let (_moved, _, moving_on) = window(&mut run);
    assert!(run.state.move_window_to(&moving_on, next));
    assert!(!run.state.is_tile(&moving_on), "moved to another workspace");

    let (_dropped, _, dropping) = window(&mut run);
    let second = output_at(&run, 1);
    let shown = run.state.space.output_geometry(&second).expect("placed");
    run.state
        .space
        .relocate_element(&dropping, shown.loc + Point::from((10, 10)));
    run.state.settle(&dropping);
    let there = run.state.active_workspace(&second).expect("a workspace");
    assert_eq!(run.state.workspace_of(&dropping), Some(there));
    assert!(!run.state.is_tile(&dropping), "dropped on another output");
    assert_eq!(tiles(&run, id), 2);

    run.state.set_tiling(there, true);
    assert!(run.state.is_tile(&dropping));
    run.state.set_tiling(id, false);
    run.state.remove_output(&second);
    assert!(run.state.is_tile(&dropping), "its workspace keeps its tree");
    run.state.set_tiling(there, false);
    assert!(
        !run.state.is_tile(&dropping),
        "its workspace's tiling ended"
    );
    assert_eq!(tiled_states(&dropping), 0);
    assert!(run.state.tilings.is_empty());
    run.stop();
}

/// A tile that hides with a null buffer gives its space to its sibling, and takes a tile again
/// at its next draw.
#[test]
fn a_hidden_tile_gives_up_its_place() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        below,
        above,
        id,
        ..
    } = tiled_pair(&mut run);
    upper.client.configure = None;

    lower.hide(&mut run);
    let (width, _, _) = upper.redraw(&mut run);

    assert_eq!(width, WHOLE.2);
    assert_eq!(geometry(&run, &above), rect(WHOLE));
    assert_eq!(tiles(&run, id), 1);
    let (width, _, _) = lower.redraw(&mut run);
    assert_eq!(width, RIGHT.2, "its initial configure again, with its tile");
    assert!(run.state.is_tile(&below));
    upper.redraw(&mut run);
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert_eq!(geometry(&run, &below), rect(RIGHT));
    run.stop();
}

/// A full-screen tile keeps its tile, its neighbour does not change, and it returns to the tile
/// when it leaves full screen (D6, R4).
#[test]
fn a_full_screen_tile_returns_to_its_tile() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        below,
        above,
        ..
    } = tiled_pair(&mut run);

    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.full_screen(&above, None)
    });
    assert_eq!(geometry(&run, &above), rect(OUTPUT));
    assert!(run.state.is_tile(&above));
    assert!(
        !configured(&mut run, &mut lower),
        "the neighbour does not change"
    );
    assert_eq!(geometry(&run, &below), rect(RIGHT));

    let answers = answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.leave_full_screen(&above)
    });
    assert_eq!((answers[0].0, answers[0].1), (LEFT.2, LEFT.3));
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert_eq!(tiled_states(&above), 4);
    run.stop();
}

/// A new tile restores a maximised window of its workspace, which takes its tile (D6).
#[test]
fn a_new_tile_restores_a_maximised_window() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut upper, _, above) = window(&mut run);
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, true)
    });
    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.maximise(&above)
    });
    assert_eq!(geometry(&run, &above), rect(OUTPUT));
    upper.client.configure = None;

    let (_new, _, window) = window(&mut run);
    let (width, _, _) = upper.redraw(&mut run);

    assert_eq!(width, LEFT.2);
    assert!(!maximised(&above));
    assert_eq!(geometry(&run, &above), rect(LEFT));
    assert!(run.state.is_tile(&window));
    run.stop();
}

/// A window maximised before its first commit keeps that size and takes a tile behind it, and
/// goes to that tile when restored; one maximised while a layout's move waits goes to the tile
/// that move was for when restored (D6).
#[test]
fn a_window_maximised_before_its_first_commit_keeps_that_size() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut upper, upper_toplevel, above) = window(&mut run);
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, true)
    });
    let mut new = Local::connect(&mut run, None);
    let (surface, toplevel) = new.unborn();
    toplevel.set_maximized();
    surface.commit();

    let (width, height, _) = new.redraw(&mut run);

    assert_eq!((width, height), (OUTPUT.2, OUTPUT.3), "the maximised size");
    let window = new.server_window(&run, &surface);
    assert_eq!(geometry(&run, &window), rect(OUTPUT));
    assert!(run.state.is_tile(&window));
    upper.redraw(&mut run);
    assert_eq!(geometry(&run, &above), rect(LEFT));
    let answers = answer_all(&mut run, &mut [&mut new], |run| {
        run.state.restore(&window);
    });
    assert_eq!((answers[0].0, answers[0].1), (RIGHT.2, RIGHT.3));
    assert_eq!(geometry(&run, &window), rect(RIGHT));

    // The upper window's end gives the new one the whole area, and it is maximised before it
    // answers that move.
    new.roundtrip(&mut run);
    new.client.configure = None;
    upper_toplevel.destroy();
    upper.roundtrip(&mut run);
    run.state.maximise(&window);
    // Both configures in, so that the maximise's is the one answered.
    new.roundtrip(&mut run);
    new.redraw(&mut run);
    assert_eq!(geometry(&run, &window), rect(OUTPUT));
    let answers = answer_all(&mut run, &mut [&mut new], |run| {
        run.state.restore(&window);
    });
    assert_eq!((answers[0].0, answers[0].1), (WHOLE.2, WHOLE.3));
    assert_eq!(geometry(&run, &window), rect(WHOLE));
    run.stop();
}

/// A window moved to a tiled workspace not shown splits the tile focused last there, and takes
/// its tile when the workspace is shown (D2, D9).
#[test]
fn a_move_to_a_workspace_not_shown_splits_its_last_focused_tile() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let output = output_at(&run, 0);
    let (_first, _, x) = window(&mut run);
    let (mut second, _, y) = window(&mut run);
    let (mut third, _, w) = window(&mut run);
    let next = run.state.workspaces(&output)[1];
    assert!(run.state.move_window_to(&x, next));
    assert!(run.state.move_window_to(&y, next));
    second.roundtrip(&mut run);
    second.client.configure = None;
    run.state.set_tiling(next, true);
    second.redraw(&mut run);

    answer_all(&mut run, &mut [&mut third, &mut second], |run| {
        assert!(run.state.move_window_to(&w, next));
        assert!(run.state.activate_workspace(next));
    });

    assert_eq!(geometry(&run, &y), rect(LEFT_TOP));
    assert_eq!(geometry(&run, &w), rect(LEFT_BOTTOM));
    assert_eq!(tiles(&run, next), 3);
    run.stop();
}

/// A tile dragged and dropped on its own output goes back to its tile.
#[test]
fn a_dropped_tile_goes_back_to_the_layout() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((28.0, 18.0));
    move_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((100.0, 50.0)), InputTime::now());
    assert_eq!(
        geometry(&run, &pair.above).loc,
        (108, 58).into(),
        "it follows"
    );

    release(&mut run);
    pair.upper.roundtrip(&mut run);

    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    run.stop();
}

/// A drop that moves the tiles at once gives the pointer to the client under it once they
/// moved: on the other tile, the dragged one, which takes that tile's place (D11).
#[test]
fn a_dropped_tile_reaches_the_client_under_the_pointer() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((28.0, 18.0));
    move_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((700.0, 0.0)), InputTime::now());
    pair.upper.roundtrip(&mut run);
    pair.upper.client.pointer_enter = None;

    release(&mut run);

    pair.upper.pump(
        &mut run,
        "the pointer enters the dropped tile",
        |client, _| client.pointer_enter.is_some(),
    );
    assert_eq!(geometry(&run, &pair.above), rect(RIGHT));
    run.stop();
}

/// The lock ends a move: the tile goes back to its tile.
#[test]
fn a_grab_replaced_by_the_lock_leaves_no_tile_astray() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((28.0, 18.0));
    move_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((100.0, 50.0)), InputTime::now());

    let (_locker, _lock) = lock_session(&mut run);

    assert!(!moving(&run));
    assert!(!crate::grabs::is_held(&pair.above));
    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    run.stop();
}

/// A move replaced by another of the same tile keeps it out of the layout until the last ends.
#[test]
fn a_second_grab_keeps_the_tile_out_of_the_layout() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((28.0, 18.0));
    let serial = pair.upper.press_at(&mut run, at);
    let seat = pair.upper.seat.clone().expect("a seat");
    pair.upper_toplevel._move(&seat, serial);
    pair.upper.roundtrip(&mut run);
    pair.upper_toplevel._move(&seat, serial);
    pair.upper.roundtrip(&mut run);
    assert!(moving(&run));
    run.state
        .pointer_to(at + Point::from((100.0, 50.0)), InputTime::now());

    run.state.tile_layout(pair.id);

    assert!(crate::grabs::is_held(&pair.above));
    assert_eq!(geometry(&run, &pair.above).loc, (108, 58).into(), "held");
    release(&mut run);
    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    run.stop();
}

/// A tile resized by its client ends at its tile when the resize ends.
#[test]
fn a_resized_tile_ends_at_its_tile() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((600.0, 700.0));
    resize_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((30.0, -100.0)), InputTime::now());
    let (width, height, _) = pair.upper.redraw(&mut run);
    assert_eq!((width, height), (LEFT.2 + 30, LEFT.3 - 100), "resized");

    release(&mut run);
    let (width, height, _) = pair.upper.redraw(&mut run);

    let tile = tile_of(&run, pair.id, &pair.above);
    assert_eq!((width, height), (tile.size.w, tile.size.h));
    assert_eq!(geometry(&run, &pair.above), tile);
    run.stop();
}

/// A bar's frame during a resize leaves the resized tile alone.
#[test]
fn a_bar_frame_leaves_a_resize_alone() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut shell = Local::connect(&mut run, None);
    let mut bar = None;
    answer_all(&mut run, &mut [&mut pair.upper, &mut pair.lower], |run| {
        bar = Some(shell.bar(run, 30));
    });
    let at = Point::from((600.0, 700.0));
    resize_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((30.0, -100.0)), InputTime::now());
    pair.upper.redraw(&mut run);
    let resized = geometry(&run, &pair.above);

    bar.as_ref().expect("a bar").commit();
    shell.roundtrip(&mut run);

    assert!(!configured(&mut run, &mut pair.upper));
    assert_eq!(geometry(&run, &pair.above), resized);
    release(&mut run);
    run.stop();
}

/// A window hidden by a null buffer takes no tile at the toggle (D7).
#[test]
fn a_hidden_window_takes_no_tile_at_the_toggle() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut lower, _, below) = window(&mut run);
    let (mut upper, _, above) = window(&mut run);
    lower.hide(&mut run);
    let id = first_workspace(&run);

    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, true)
    });

    assert_eq!(geometry(&run, &above), rect(WHOLE));
    assert!(!run.state.is_tile(&below));
    assert_eq!(tiles(&run, id), 1);
    run.stop();
}

/// A tile on a workspace not shown that hides leaves the tree, and the workspace is laid out
/// without it when it is shown.
#[test]
fn a_parked_tile_that_hides_leaves_the_tree() {
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        below,
        above,
        id,
        ..
    } = tiled_pair(&mut run);
    let output = output_at(&run, 0);
    let next = run.state.workspaces(&output)[1];
    assert!(run.state.activate_workspace(next));
    assert!(run.state.is_parked(&below));
    upper.roundtrip(&mut run);
    upper.client.configure = None;

    lower.hide(&mut run);

    assert!(!run.state.is_tile(&below));
    assert_eq!(tiles(&run, id), 1);
    assert!(run.state.activate_workspace(id));
    upper.redraw(&mut run);
    assert_eq!(geometry(&run, &above), rect(WHOLE));
    run.stop();
}

/// A window sent its tile in its initial configure floats when the toggle turns off before its
/// first buffer: a configure without the tiled states, at its own size, and it is placed then.
#[test]
fn a_window_sent_a_tile_floats_when_the_toggle_beats_its_buffer() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut upper, _, _) = window(&mut run);
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, true)
    });
    let mut new = Local::connect(&mut run, None);
    let (surface, _) = new.unborn();
    surface.commit();
    new.pump(&mut run, "the initial configure", |client, _| {
        client.configure.is_some()
    });
    answer_all(&mut run, &mut [&mut upper], |run| {
        run.state.set_tiling(id, false)
    });

    let (width, _, _) = new.redraw(&mut run);
    assert_eq!(width, RIGHT.2, "the tile it was sent");
    let window = new.server_window(&run, &surface);
    assert_eq!(tiled_states(&window), 0);
    let (width, height, _) = new.redraw(&mut run);

    assert_eq!((width, height), (0, 0), "its own size");
    assert_eq!(geometry(&run, &window), placed_new(&run, &window));
    assert!(!run.state.is_tile(&window));
    run.stop();
}

/// A request served before a window's first commit moves it to a tiled workspace without
/// entering its tree, and sends no configure early.
#[test]
fn a_request_before_the_first_commit_enters_no_tree() {
    let mut run = Running::start(None);
    let second = output_at(&run, 1);
    let there = run.state.active_workspace(&second).expect("a workspace");
    run.state.set_tiling(there, true);
    let mut new = Local::connect(&mut run, None);
    let (_surface, toplevel) = new.unborn();
    let output = new.output(1);
    new.roundtrip(&mut run);

    toplevel.set_fullscreen(Some(&output));
    new.roundtrip(&mut run);

    assert_eq!(tiles(&run, there), 0);
    assert!(
        new.client.configure.is_none(),
        "no configure before the first commit"
    );
    run.stop();
}

/// The toggle keeps the order of the stack: the next window splits the topmost tile (D7).
#[test]
fn the_toggle_keeps_the_order_of_the_stack() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (_a, _, _) = window(&mut run);
    let (_b, _, _) = window(&mut run);
    let (mut c, _, top) = window(&mut run);
    let id = first_workspace(&run);
    answer_all(&mut run, &mut [&mut c], |run| {
        run.state.set_tiling(id, true)
    });
    assert_eq!(geometry(&run, &top), rect(LEFT));

    let mut new = Local::connect(&mut run, None);
    let (surface, _) = new.unborn();
    surface.commit();
    new.redraw(&mut run);
    c.redraw(&mut run);

    let window = new.server_window(&run, &surface);
    assert_eq!(geometry(&run, &top), rect(LEFT_TOP));
    assert_eq!(geometry(&run, &window), rect(LEFT_BOTTOM));
    run.stop();
}

/// The place of `window` in the stack, from the bottom.
fn level(run: &Running, window: &Window) -> usize {
    stack(run)
        .iter()
        .position(|kept| kept == window)
        .expect("in the stack")
}

/// A dialog takes no tile and stands above its parent, whose tile stays as it was, and stays
/// above it when the parent is clicked (D5).
#[test]
fn a_dialog_floats_above_its_parent() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (surface, toplevel) = pair.upper.unborn();
    toplevel.set_parent(Some(&pair.upper_toplevel));
    surface.commit();

    let (width, height, _) = pair.upper.redraw(&mut run);

    assert_eq!((width, height), (0, 0), "no tile in the initial configure");
    let dialog = pair.upper.server_window(&run, &surface);
    assert_eq!(tiles(&run, pair.id), 2);
    assert_eq!(tiled_states(&dialog), 0);
    assert!(!configured(&mut run, &mut pair.lower));
    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    assert_eq!(geometry(&run, &pair.below), rect(RIGHT));
    assert!(
        level(&run, &dialog) > level(&run, &pair.above),
        "above its parent"
    );
    run.state.focus(&pair.above);
    assert!(
        level(&run, &dialog) > level(&run, &pair.above),
        "still above its parent once the parent is clicked"
    );
    run.stop();
}

/// A dialog the toggle tiled keeps its tile as it draws: D5 is for new windows (D7).
#[test]
fn a_dialog_the_toggle_tiled_keeps_its_tile() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (surface, toplevel) = pair.upper.unborn();
    toplevel.set_parent(Some(&pair.upper_toplevel));
    surface.commit();
    pair.upper.redraw(&mut run);
    let dialog = pair.upper.server_window(&run, &surface);
    run.state.set_tiling(pair.id, false);
    run.state.set_tiling(pair.id, true);
    assert!(run.state.is_tile(&dialog), "tiled by the toggle");

    pair.upper.draw_unasked(&mut run, 300, 200);

    assert!(run.state.is_tile(&dialog), "still a tile once it drew");
    run.stop();
}

/// A dialog stays above the tiles when another tile is clicked: a tile never covers a window D5
/// floats.
#[test]
fn a_click_on_another_tile_leaves_a_dialog_on_top() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (surface, toplevel) = pair.upper.unborn();
    toplevel.set_parent(Some(&pair.upper_toplevel));
    surface.commit();
    pair.upper.redraw(&mut run);
    let dialog = pair.upper.server_window(&run, &surface);

    press(&mut run, Point::from((1200.0, 700.0)));
    release(&mut run);
    pair.lower.roundtrip(&mut run);

    assert_eq!(stack(&run).last(), Some(&dialog), "the dialog is on top");
    assert!(
        level(&run, &pair.below) > level(&run, &pair.above),
        "the click raised the tile"
    );
    run.stop();
}

/// A window whose minimum and maximum size are one size takes no tile, and stands above the
/// tiles though it did not take the keyboard (D5).
#[test]
fn a_window_of_one_size_floats() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut new = Local::connect(&mut run, None);
    let (surface, toplevel) = new.unborn();
    toplevel.set_min_size(WIDTH, HEIGHT);
    toplevel.set_max_size(WIDTH, HEIGHT);
    surface.commit();

    let (width, height, _) = new.redraw(&mut run);

    assert_eq!((width, height), (0, 0), "no tile in the initial configure");
    let window = new.server_window(&run, &surface);
    assert_eq!(tiles(&run, pair.id), 2);
    assert_eq!(tiled_states(&window), 0);
    assert_eq!(geometry(&run, &window), placed_new(&run, &window));
    let tiles_top = level(&run, &pair.above).max(level(&run, &pair.below));
    assert!(level(&run, &window) > tiles_top, "above the tiles");
    assert!(!configured(&mut run, &mut pair.upper));
    assert!(!configured(&mut run, &mut pair.lower));
    run.stop();
}

/// A tile of a new client, beneath the upper one, then `change`, which D5 floats: it leaves its
/// tile with the floating configure of a window born tiled, is placed at the size it answers
/// with, above the tiles, and the upper tile takes its space back.
fn leaves_its_tile(
    change: impl FnOnce(&mut Running, &mut Local, &xdg_toplevel::XdgToplevel, &wl_surface::WlSurface),
) {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut new = Local::connect(&mut run, None);
    let (surface, toplevel) = new.unborn();
    surface.commit();
    new.redraw(&mut run);
    pair.upper.redraw(&mut run);
    let window = new.server_window(&run, &surface);
    assert_eq!(geometry(&run, &window), rect(LEFT_BOTTOM));

    change(&mut run, &mut new, &toplevel, &surface);
    new.roundtrip(&mut run);

    assert_eq!(tiles(&run, pair.id), 2, "it left its tile");
    let (width, height, _) = new.redraw(&mut run);
    assert_eq!(
        (width, height),
        (0, 0),
        "no floating size: it was born tiled"
    );
    assert_eq!(tiled_states(&window), 0);
    assert_eq!(geometry(&run, &window), placed_new(&run, &window));
    let tiles_top = level(&run, &pair.above).max(level(&run, &pair.below));
    assert!(level(&run, &window) > tiles_top, "above the tiles");
    let (width, height, _) = pair.upper.redraw(&mut run);
    assert_eq!((width, height), (LEFT.2, LEFT.3));
    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    run.stop();
}

/// A tile given a parent leaves its tile (D5). The parent is a toplevel the client has not
/// mapped, so that the client answers the configures of one window.
#[test]
fn a_window_that_gains_a_parent_leaves_its_tile() {
    leaves_its_tile(|_, new, toplevel, _| {
        let compositor: wl_compositor::WlCompositor = new.bind(4);
        let wm_base: xdg_wm_base::XdgWmBase = new.bind(1);
        let qh = new.queue.handle();
        let parent_surface = compositor.create_surface(&qh, ());
        let parent_xdg = wm_base.get_xdg_surface(&parent_surface, &qh, ());
        let parent = parent_xdg.get_toplevel(&qh, ());
        toplevel.set_parent(Some(&parent));
    });
}

/// A tile that commits a minimum and a maximum of one size leaves its tile (D5).
#[test]
fn a_tile_that_takes_one_size_leaves_its_tile() {
    leaves_its_tile(|_, _, toplevel, surface| {
        toplevel.set_min_size(WIDTH, HEIGHT);
        toplevel.set_max_size(WIDTH, HEIGHT);
        surface.commit();
    });
}

/// A tile dropped on the other tile swaps places with it (D11); of one size, both move at once.
#[test]
fn dropping_a_tile_on_a_tile_swaps_them() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((28.0, 18.0));
    move_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((700.0, 0.0)), InputTime::now());

    release(&mut run);
    pair.upper.roundtrip(&mut run);

    assert_eq!(geometry(&run, &pair.above), rect(RIGHT));
    assert_eq!(geometry(&run, &pair.below), rect(LEFT));
    assert_eq!(tile_of(&run, pair.id, &pair.above), rect(RIGHT));
    assert_eq!(tile_of(&run, pair.id, &pair.below), rect(LEFT));
    run.stop();
}

/// A tile dropped on no tile, here in the gap between the two, goes back to its own (D11).
#[test]
fn a_drop_elsewhere_puts_a_tile_back() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((28.0, 18.0));
    move_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(Point::from((640.0, 400.0)), InputTime::now());

    release(&mut run);
    pair.upper.roundtrip(&mut run);

    assert_eq!(geometry(&run, &pair.above), rect(LEFT));
    assert_eq!(geometry(&run, &pair.below), rect(RIGHT));
    assert!(!configured(&mut run, &mut pair.lower));
    run.stop();
}

/// A tile resized by its client moves the split by its right edge, and the tile beside it gives
/// up what it took; its bottom edge, at the area's, has no split to move (D11).
#[test]
fn resizing_a_tile_moves_its_split() {
    const WIDER: (i32, i32, i32, i32) = (8, 8, 658, 784);
    const NARROWER: (i32, i32, i32, i32) = (674, 8, 598, 784);
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let at = Point::from((600.0, 700.0));
    resize_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((30.0, -100.0)), InputTime::now());
    pair.upper.redraw(&mut run);

    let answers = answer_all(&mut run, &mut [&mut pair.upper, &mut pair.lower], release);

    assert_eq!((answers[0].0, answers[0].1), (WIDER.2, WIDER.3));
    assert_eq!((answers[1].0, answers[1].1), (NARROWER.2, NARROWER.3));
    assert_eq!(tile_of(&run, pair.id, &pair.above), rect(WIDER));
    assert_eq!(geometry(&run, &pair.above), rect(WIDER));
    assert_eq!(geometry(&run, &pair.below), rect(NARROWER));
    run.stop();
}

/// A tile whose client takes a minimum size of `i32::MAX` and is resized moves its split no
/// further than the area: every tile stays inside it, and the compositor goes on.
#[test]
fn a_resize_to_any_size_keeps_the_tiles_in_the_area() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (surface, _) = pair.upper.window.clone().expect("a window");
    pair.upper_toplevel.set_min_size(i32::MAX, i32::MAX);
    surface.commit();
    pair.upper.roundtrip(&mut run);
    let at = Point::from((600.0, 700.0));
    resize_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((30.0, -100.0)), InputTime::now());
    pair.upper.roundtrip(&mut run);

    release(&mut run);
    pair.upper.roundtrip(&mut run);
    pair.lower.roundtrip(&mut run);

    let area = run
        .state
        .output_of_workspace(pair.id)
        .and_then(|output| run.state.window_area_on(&output))
        .expect("an area");
    for window in [&pair.above, &pair.below] {
        let tile = tile_of(&run, pair.id, window);
        assert!(area.contains_rect(tile), "{tile:?} inside {area:?}");
    }
    assert_eq!(tiles(&run, pair.id), 2);
    run.stop();
}

/// A full-screen tile, focused, stays above a window D5 floats on its workspace (D6).
#[test]
fn a_focused_full_screen_tile_stays_above_a_float() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut new = Local::connect(&mut run, None);
    let (surface, toplevel) = new.unborn();
    toplevel.set_min_size(WIDTH, HEIGHT);
    toplevel.set_max_size(WIDTH, HEIGHT);
    surface.commit();
    new.redraw(&mut run);
    let window = new.server_window(&run, &surface);
    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });

    run.state.focus(&pair.above);

    assert_eq!(
        stack(&run).last(),
        Some(&pair.above),
        "the full-screen tile is on top"
    );
    assert!(
        level(&run, &window) > level(&run, &pair.below),
        "above the other tile"
    );
    run.stop();
}

/// A window sent a tile in its initial configure that D5 floats by its first buffer is sent
/// D8's floating configure: no tiled states, and a size of its own choosing.
#[test]
fn a_window_that_floats_by_its_first_buffer_is_sent_no_tile() {
    let mut run = Running::start(None);
    let pair = tiled_pair(&mut run);
    let mut new = Local::connect(&mut run, None);
    let (surface, toplevel) = new.unborn();
    surface.commit();
    toplevel.set_min_size(WIDTH, HEIGHT);
    toplevel.set_max_size(WIDTH, HEIGHT);
    let (width, height, _) = new.redraw(&mut run);
    assert!(width > 0 && height > 0, "a tile in the initial configure");

    let (width, height, _) = new.redraw(&mut run);

    assert_eq!((width, height), (0, 0), "the floating configure");
    let window = new.server_window(&run, &surface);
    assert_eq!(tiled_states(&window), 0);
    assert_eq!(tiles(&run, pair.id), 2);
    assert_eq!(geometry(&run, &window).size, (WIDTH, HEIGHT).into());
    run.stop();
}

/// A window that draws 1 by 1 in all takes no tile and the tiles stay as they were; it takes one
/// once it grows (D5). One of 2 by 2 takes a tile at once.
#[test]
fn a_window_of_one_pixel_floats_until_it_grows() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let mut new = Local::connect(&mut run, None);
    let (surface, _toplevel) = new.unborn();
    surface.commit();

    new.draw_at(&mut run, 1, 1);

    let window = new.server_window(&run, &surface);
    assert_eq!(tiles(&run, pair.id), 2, "no tile at 1 by 1");
    assert_eq!(tiled_states(&window), 0);
    let tiles_top = level(&run, &pair.above).max(level(&run, &pair.below));
    assert!(level(&run, &window) > tiles_top, "above the tiles");
    assert!(!configured(&mut run, &mut pair.upper));
    assert!(!configured(&mut run, &mut pair.lower));

    new.draw_at(&mut run, 2, 1);

    assert_eq!(tiles(&run, pair.id), 3, "a tile once it grew");
    assert_eq!(tile_of(&run, pair.id, &window), rect(LEFT_BOTTOM));
    let (width, height, _) = pair.upper.redraw(&mut run);
    assert_eq!((width, height), (LEFT_TOP.2, LEFT_TOP.3));
    let (width, height, _) = new.redraw(&mut run);
    assert_eq!((width, height), (LEFT_BOTTOM.2, LEFT_BOTTOM.3));
    assert_eq!(geometry(&run, &window), rect(LEFT_BOTTOM));

    let mut small = Local::connect(&mut run, None);
    let (surface, _toplevel) = small.unborn();
    surface.commit();
    small.draw_at(&mut run, 2, 2);
    assert_eq!(tiles(&run, pair.id), 4, "a tile at 2 by 2");
    run.stop();
}

/// The tile a window of one pixel takes as it grows is a new tile: the maximised window of the
/// workspace is restored (D6), the next tile splits the one with the keyboard (D2), and the
/// window is placed as a new one when the tiling ends (D7).
#[test]
fn a_window_that_grew_from_one_pixel_is_a_new_tile() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    run.state.maximise(&pair.below);
    pair.lower.redraw(&mut run);
    run.state.focus(&pair.above);
    let mut new = Local::connect(&mut run, None);
    let (surface, _toplevel) = new.unborn();
    surface.commit();
    new.draw_at(&mut run, 1, 1);
    new.draw_at(&mut run, 1, 1);
    assert!(maximised(&pair.below), "no tile, so no restore");
    assert!(keyboard_on(&run, &pair.above));

    new.draw_unasked(&mut run, 300, 200);

    let window = new.server_window(&run, &surface);
    assert_eq!(tile_of(&run, pair.id, &window), rect(LEFT_BOTTOM));
    assert!(!maximised(&pair.below), "restored by the new tile");
    new.redraw(&mut run);
    let mut next = Local::connect(&mut run, None);
    let (surface, _toplevel) = next.unborn();
    surface.commit();
    next.redraw(&mut run);
    assert_eq!(tiles(&run, pair.id), 4);
    assert_eq!(
        tile_of(&run, pair.id, &window),
        rect(LEFT_BOTTOM),
        "the next tile splits the one with the keyboard"
    );

    let id = pair.id;
    let answers = answer_all(&mut run, &mut [&mut new], |run| {
        run.state.set_tiling(id, false)
    });

    assert_eq!((answers[0].0, answers[0].1), (0, 0), "its own size");
    assert_eq!(geometry(&run, &window), placed_new(&run, &window));
    run.stop();
}

/// A tile that shrinks to one pixel leaves its tile, so that no window D5 floats holds one, and
/// takes one again as it grows.
#[test]
fn a_tile_that_shrinks_to_one_pixel_leaves_its_tile() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);

    pair.upper.draw_unasked(&mut run, 1, 1);

    assert_eq!(tiles(&run, pair.id), 1);
    assert_eq!(tiled_states(&pair.above), 0);
    assert_eq!(tile_of(&run, pair.id, &pair.below), rect(WHOLE));

    pair.upper.draw_unasked(&mut run, 300, 200);

    assert_eq!(tiles(&run, pair.id), 2);
    assert_eq!(tiled_states(&pair.above), 4);

    // Answered at 1 by 1 before it grows, so that 1 by 1 is where it stood floating.
    pair.upper.draw_unasked(&mut run, 1, 1);
    pair.upper.draw_at(&mut run, 1, 1);
    pair.upper.draw_unasked(&mut run, 300, 200);
    assert_eq!(tiles(&run, pair.id), 2);
    let id = pair.id;
    let answers = answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.set_tiling(id, false)
    });

    assert_eq!((answers[0].0, answers[0].1), (0, 0), "its own size");
    assert_eq!(geometry(&run, &pair.above), placed_new(&run, &pair.above));
    run.stop();
}

/// The toggle gives no tile to a window of one pixel, which would leave it at its next draw; it
/// takes one as it grows.
#[test]
fn the_toggle_leaves_a_window_of_one_pixel_floating() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (_large, _, _) = window(&mut run);
    let id = first_workspace(&run);
    let mut small = Local::connect(&mut run, None);
    let (surface, _toplevel) = small.unborn();
    surface.commit();
    small.draw_at(&mut run, 1, 1);
    let window = small.server_window(&run, &surface);

    run.state.set_tiling(id, true);

    assert_eq!(tiles(&run, id), 1);
    assert_eq!(tiled_states(&window), 0);

    small.draw_unasked(&mut run, 300, 200);

    assert_eq!(tiles(&run, id), 2);
    run.stop();
}

/// The real wl-copy and wl-paste, run in a terminal on a workspace `tiled` or not, the terminal
/// `full` screen or not: the window they open for the keyboard takes no tile (D5), the terminal
/// keeps its size throughout, and has the keyboard back at the end.
fn wl_clipboard_beside_a_terminal(tiled: bool, full: bool) {
    let mut run = Running::start(None);
    let (_, launcher) = fixture_window(&run);
    let context = SecurityContext {
        sandbox_engine: Some("os.athanor".into()),
        app_id: Some("org.gnome.Ptyxis".into()),
        instance_id: Some("78560abb".into()),
        creator_client_id: launcher,
    };
    without_the_fixture(&mut run);
    let (mut terminal, typed) = focused_window_in(&mut run, Some(context.clone()));
    let id = first_workspace(&run);
    run.state.set_tiling(id, tiled);
    if full {
        run.state.full_screen(&typed, None);
    }
    terminal.roundtrip(&mut run);
    let sent = |window: &Window| {
        let toplevel = window.toplevel().expect("a toplevel");
        toplevel.with_pending_state(|state| state.size)
    };
    let before = sent(&typed);
    match (tiled, full) {
        (_, true) => assert_eq!(before, Some(rect(OUTPUT).size)),
        (true, false) => assert_eq!(before, Some(rect(WHOLE).size)),
        (false, false) => {}
    }

    for (program, argument) in [("wl-copy", "text"), ("wl-paste", "--no-newline")] {
        let (server_end, client_end) = UnixStream::pair().expect("socket pair");
        let data = run.state.admitted_state(&server_end, Some(context.clone()));
        run.state
            .display_handle
            .insert_client(server_end, data)
            .expect("client");
        // The connection is the program's descriptor 3: std hands a child its first three only.
        let mut child = std::process::Command::new("sh")
            .args(["-c", "exec 3<&0 0</dev/null; exec \"$@\"", "sh"])
            .args([program, argument])
            .env("WAYLAND_SOCKET", "3")
            .stdin(std::os::fd::OwnedFd::from(client_end))
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("the program starts");
        let opened = std::cell::Cell::new(false);
        terminal.pump(&mut run, program, |_, state| {
            let new = state
                .space
                .elements()
                .find(|window| **window != typed && crate::handlers::shown(window));
            opened.set(opened.get() || new.is_some());
            assert!(
                !new.is_some_and(|window| state.is_tile(window)),
                "{program}'s window took a tile"
            );
            assert_eq!(sent(&typed), before, "the terminal under {program}");
            opened.get() && new.is_none()
        });
        assert!(child.wait().expect("status").success(), "{program} failed");
        assert!(keyboard_on(&run, &typed), "the terminal has it back");
    }
    assert_eq!(crate::state::is_full_screen(&typed), full);
    assert_eq!(tiles(&run, id), usize::from(tiled));
    run.stop();
}

#[test]
fn wl_clipboard_leaves_the_tile_of_the_terminal() {
    wl_clipboard_beside_a_terminal(true, false);
}

#[test]
fn wl_clipboard_leaves_a_floating_terminal() {
    wl_clipboard_beside_a_terminal(false, false);
}

#[test]
fn wl_clipboard_leaves_a_full_screen_terminal() {
    for tiled in [false, true] {
        wl_clipboard_beside_a_terminal(tiled, true);
    }
}

/// A tile whose client draws smaller than its tile is resized from its tile: its right edge
/// moves the split by what the pointer moved, not by the edge the client drew (D11).
#[test]
fn a_tile_drawn_smaller_is_resized_from_its_tile() {
    const WIDER: (i32, i32, i32, i32) = (8, 8, 658, 784);
    const NARROWER: (i32, i32, i32, i32) = (674, 8, 598, 784);
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (surface, _) = pair.upper.window.clone().expect("a window");
    let shm: wl_shm::WlShm = pair.upper.bind(1);
    let (buffer, _) = pair.upper.buffer(&shm, 600, 700, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    pair.upper.roundtrip(&mut run);
    let at = Point::from((590.0, 690.0));
    resize_tile(&mut run, &mut pair.upper, &pair.upper_toplevel, at);
    run.state
        .pointer_to(at + Point::from((30.0, -100.0)), InputTime::now());
    pair.upper.redraw(&mut run);

    answer_all(&mut run, &mut [&mut pair.upper, &mut pair.lower], release);

    assert_eq!(tile_of(&run, pair.id, &pair.above), rect(WIDER));
    assert_eq!(tile_of(&run, pair.id, &pair.below), rect(NARROWER));
    run.stop();
}

/// A client of one size, floating above the tiles of `pair`'s workspace (D5).
fn one_size(run: &mut Running) -> (Local, Window) {
    let mut new = Local::connect(run, None);
    let (surface, toplevel) = new.unborn();
    toplevel.set_min_size(WIDTH, HEIGHT);
    toplevel.set_max_size(WIDTH, HEIGHT);
    surface.commit();
    new.redraw(run);
    let window = new.server_window(&*run, &surface);
    (new, window)
}

/// A tile that goes full screen stands above a window D5 floats on its workspace (D6).
#[test]
fn a_tile_gone_full_screen_stands_above_a_float() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (_new, float) = one_size(&mut run);
    assert_eq!(stack(&run).last(), Some(&float));

    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });

    assert_eq!(
        stack(&run).last(),
        Some(&pair.above),
        "the full-screen tile is on top"
    );
    run.stop();
}

/// A tile that leaves full screen goes back under a window D5 floats on its workspace.
#[test]
fn a_tile_leaving_full_screen_goes_under_a_float() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (_new, float) = one_size(&mut run);
    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });
    run.state.focus(&pair.above);
    assert_eq!(stack(&run).last(), Some(&pair.above));

    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.leave_full_screen(&pair.above)
    });

    assert_eq!(
        stack(&run).last(),
        Some(&float),
        "the float is on top again"
    );
    run.stop();
}

/// A window that floats on a workspace with a full-screen tile, placed without the keyboard,
/// stays under the full-screen tile (D6).
#[test]
fn a_float_placed_under_a_full_screen_tile_stays_under_it() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });
    run.state.focus(&pair.above);

    let (_new, float) = one_size(&mut run);

    assert_eq!(
        stack(&run).last(),
        Some(&pair.above),
        "the full-screen tile is on top"
    );
    assert!(
        level(&run, &float) > level(&run, &pair.below),
        "above the other tile"
    );
    run.stop();
}

/// Asserts that the stack holds each of `layers`' windows in the order of their layers: the
/// tiles 0, the windows D5 floats 1, the full-screen windows 2 (D6), a float with the keyboard 3.
fn layered(run: &Running, step: &str, layers: &[(&Window, u8)]) {
    let order: Vec<u8> = stack(run)
        .iter()
        .filter_map(|kept| layers.iter().find(|(window, _)| *window == kept))
        .map(|(_, layer)| *layer)
        .collect();
    assert_eq!(
        order.len(),
        layers.len(),
        "{step}: every window is in the stack"
    );
    assert!(
        order.windows(2).all(|pair| pair[0] <= pair[1]),
        "{step}: the layers, bottom to top, are {order:?}"
    );
}

/// The windows of a tiled workspace keep their layers through every change of state: the
/// tiles under the windows D5 floats, those under a full-screen window and its dialogs, and a
/// float the user focuses on top.
#[test]
fn a_tiled_workspace_keeps_its_layers() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    let (below, above) = (pair.below.clone(), pair.above.clone());
    layered(&run, "tiles", &[(&below, 0), (&above, 0)]);

    let (surface, toplevel) = pair.upper.unborn();
    toplevel.set_parent(Some(&pair.upper_toplevel));
    surface.commit();
    pair.upper.redraw(&mut run);
    let dialog = pair.upper.server_window(&run, &surface);
    let (_new, float) = one_size(&mut run);
    let floating = [(&below, 0), (&above, 0), (&dialog, 1), (&float, 1)];
    layered(&run, "a dialog and a float", &floating);

    run.state.full_screen(&above, None);
    let full = [(&below, 0), (&float, 1), (&above, 2), (&dialog, 2)];
    layered(&run, "full screen", &full);
    assert_eq!(
        level(&run, &dialog),
        level(&run, &above) + 1,
        "its dialog just above it"
    );

    assert!(run.state.minimise(&below));
    assert!(run.state.unminimise(&below));
    // The tile unminimised takes the keyboard: the full-screen tile and its dialog go down with
    // the tiles, under it, and the float stays above every tile.
    let under = [(&above, 0), (&dialog, 0), (&below, 0), (&float, 1)];
    layered(&run, "unminimised", &under);
    assert!(
        level(&run, &below) > level(&run, &dialog),
        "the tile with the keyboard above"
    );
    run.state.focus(&above);
    layered(&run, "the full-screen tile focused again", &full);

    let output = output_at(&run, 0);
    let next = run.state.workspaces(&output)[1];
    assert!(run.state.activate_workspace(next));
    assert!(run.state.activate_workspace(pair.id));
    layered(&run, "parked and back", &full);
    assert_eq!(
        level(&run, &dialog),
        level(&run, &above) + 1,
        "its dialog just above it"
    );

    run.state.maximise(&below);
    layered(&run, "maximised", &full);
    run.state.restore(&below);
    layered(&run, "restored", &full);

    run.state.leave_full_screen(&above);
    layered(&run, "left full screen", &floating);

    run.state.focus(&float);
    assert_eq!(stack(&run).last(), Some(&float), "the focused float on top");
    layered(&run, "a float focused", &floating);
    run.stop();
}

/// A full-screen application's own float that takes the keyboard stands above it: the float
/// with the keyboard is on top, whichever client it belongs to.
#[test]
fn a_full_screen_apps_own_float_with_the_keyboard_is_on_top() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });
    run.state.focus(&pair.above);

    let (surface, toplevel) = pair.upper.unborn();
    toplevel.set_min_size(WIDTH, HEIGHT);
    toplevel.set_max_size(WIDTH, HEIGHT);
    surface.commit();
    pair.upper.redraw(&mut run);
    let float = pair.upper.server_window(&run, &surface);

    assert_eq!(
        stack(&run).last(),
        Some(&float),
        "the float with the keyboard is on top"
    );
    assert!(
        level(&run, &pair.above) > level(&run, &pair.below),
        "over the other tile"
    );
    run.stop();
}

/// A full-screen application's float with the keyboard, its own on its workspace.
fn float_of_full_screen_app(run: &mut Running) -> (Pair, Window) {
    let mut pair = tiled_pair(run);
    answer_all(run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });
    run.state.focus(&pair.above);
    let (surface, toplevel) = pair.upper.unborn();
    toplevel.set_min_size(WIDTH, HEIGHT);
    toplevel.set_max_size(WIDTH, HEIGHT);
    surface.commit();
    pair.upper.redraw(run);
    let float = pair.upper.server_window(&*run, &surface);
    assert_eq!(
        stack(run).last(),
        Some(&float),
        "the float with the keyboard is on top"
    );
    (pair, float)
}

/// A popup of the float with the keyboard that grabs it keeps the float on top through the
/// layout a layer commit asks for (`fit_tiles`): the popup's window holds the keyboard.
#[test]
fn a_float_whose_popup_holds_the_keyboard_stays_on_top() {
    let mut run = Running::start(None);
    let (mut pair, float) = float_of_full_screen_app(&mut run);
    let (_, xdg) = pair.upper.window.clone().expect("the float");
    let (_popup, _menu) = grabbing_popup(&mut pair.upper, &mut run, &xdg);
    let focus = keyboard_focus(&run).expect("a keyboard focus");
    assert!(
        run.state.popups.find_popup(&focus).is_some(),
        "the popup holds the keyboard"
    );

    run.state.fit_tiles();

    assert_eq!(stack(&run).last(), Some(&float), "the float stays on top");
    run.stop();
}

/// An exclusive layer surface of a new client, which records its keys, mapped and with the
/// keyboard.
fn launcher(run: &mut Running) -> (Local, wl_surface::WlSurface) {
    let mut shell = Local::connect(run, None);
    let compositor: wl_compositor::WlCompositor = shell.bind(4);
    let shm: wl_shm::WlShm = shell.bind(1);
    let seat: wl_seat::WlSeat = shell.bind(1);
    let layer_shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = shell.bind(4);
    let qh = shell.queue.handle();
    let _keyboard = seat.get_keyboard(&qh, ());
    let surface = compositor.create_surface(&qh, ());
    let layer = layer_shell.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Top,
        "launcher".into(),
        &qh,
        (),
    );
    layer.set_size(100, 100);
    layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    assert!(shell.answer(run, &surface), "the surface is configured");
    let (serial, width, height) = shell.client.layer_configure.expect("a configure");
    layer.ack_configure(serial);
    let (buffer, _) = shell.buffer(&shm, width as i32, height as i32, [0, 0, 0, 255]);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    shell.roundtrip(run);
    assert!(run.state.exclusive_layer().is_some(), "the layer is mapped");
    assert_eq!(
        keyboard_focus(run),
        run.state.exclusive_layer(),
        "and holds the keyboard"
    );
    (shell, surface)
}

/// An exclusive layer surface that takes the keyboard from the float on top and gives it back
/// leaves the float on top, with the keyboard.
#[test]
fn a_float_stays_on_top_while_a_layer_surface_holds_the_keyboard() {
    let mut run = Running::start(None);
    let (_pair, float) = float_of_full_screen_app(&mut run);

    let (mut shell, surface) = launcher(&mut run);
    assert_eq!(stack(&run).last(), Some(&float), "the float stays on top");

    surface.attach(None, 0, 0);
    surface.commit();
    shell.roundtrip(&mut run);

    assert!(
        run.state.exclusive_layer().is_none(),
        "the layer is unmapped"
    );
    assert_eq!(
        stack(&run).last(),
        Some(&float),
        "the float is still on top"
    );
    assert_eq!(
        keyboard_focus(&run),
        float
            .toplevel()
            .map(|toplevel| toplevel.wl_surface().clone()),
        "with the keyboard"
    );
    run.stop();
}

/// A maximised tile with the keyboard that goes full screen and leaves it is maximised again,
/// back under the windows D5 floats (D6).
#[test]
fn a_maximised_tile_leaving_full_screen_goes_under_a_float() {
    let mut run = Running::start(None);
    let pair = tiled_pair(&mut run);
    let (_new, float) = one_size(&mut run);
    run.state.focus(&pair.above);
    run.state.maximise(&pair.above);
    run.state.full_screen(&pair.above, None);
    assert_eq!(
        stack(&run).last(),
        Some(&pair.above),
        "the full-screen tile is on top"
    );

    run.state.leave_full_screen(&pair.above);

    let maximised = pair.above.toplevel().expect("a toplevel").with_pending_state(|state| {
        state.states.contains(
            smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Maximized,
        )
    });
    assert!(maximised, "maximised again");
    assert!(
        level(&run, &float) > level(&run, &pair.above),
        "the float above it again"
    );
    run.stop();
}

/// A tile activated while another is full screen stands above it, with the keyboard.
#[test]
fn a_tile_activated_under_a_full_screen_tile_comes_above_it() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    answer_all(&mut run, &mut [&mut pair.upper], |run| {
        run.state.full_screen(&pair.above, None)
    });
    run.state.focus(&pair.above);

    run.state.focus(&pair.below);

    assert!(
        level(&run, &pair.below) > level(&run, &pair.above),
        "above the full-screen tile"
    );
    run.stop();
}

const KEY_R: u32 = 19;
const KEY_O: u32 = 24;
const KEY_G: u32 = 34;

/// `tiled_pair` and a third window, which splits the tile of the one above: that one at
/// `LEFT_TOP`, the third at `LEFT_BOTTOM` with the keyboard, the one below at `RIGHT`.
fn tiled_three(run: &mut Running) -> (Pair, Local, Window) {
    let pair = tiled_pair(run);
    let (third, _, new) = window(run);
    assert_eq!(tile_of(run, pair.id, &pair.above), rect(LEFT_TOP));
    assert_eq!(tile_of(run, pair.id, &new), rect(LEFT_BOTTOM));
    assert_eq!(tile_of(run, pair.id, &pair.below), rect(RIGHT));
    (pair, third, new)
}

/// Super with Left, Right, Up, Down or h, l, k, j gives the focus to the nearest tile that way
/// that shares part of the focused tile's other side, of two the one focused last; at an edge
/// the focus stays; while locked the keys reach the lock surface (issue #1419).
#[test]
fn super_and_a_direction_focuses_the_neighbouring_tile() {
    use crate::bindings::Action;
    use crate::tiling::Direction;
    let mut run = Running::start(None);
    let (pair, _third, new) = tiled_three(&mut run);
    let (above, below) = (pair.above.clone(), pair.below.clone());
    for (key, to, from, reached) in [
        (KEY_UP, Direction::Up, &new, &above),
        (KEY_K, Direction::Up, &new, &above),
        (KEY_DOWN, Direction::Down, &above, &new),
        (KEY_J, Direction::Down, &above, &new),
        (KEY_RIGHT, Direction::Right, &new, &below),
        (KEY_L, Direction::Right, &above, &below),
        (KEY_LEFT, Direction::Left, &above, &above),
        (KEY_H, Direction::Left, &new, &new),
        (KEY_UP, Direction::Up, &above, &above),
        (KEY_RIGHT, Direction::Right, &below, &below),
        (KEY_DOWN, Direction::Down, &below, &below),
    ] {
        run.state.focus(from);
        assert_eq!(
            fires(&mut run, &[KEY_LEFTMETA, key]),
            [Action::FocusToward(to)],
            "key {key}"
        );
        assert_eq!(
            run.state.focused_window().as_ref(),
            Some(reached),
            "key {key} {to:?}"
        );
    }
    run.state.focus(&new);
    run.state.focus(&below);
    fires(&mut run, &[KEY_LEFTMETA, KEY_LEFT]);
    assert_eq!(
        run.state.focused_window(),
        Some(new.clone()),
        "the one focused last"
    );
    run.state.focus(&above);
    run.state.focus(&below);
    fires(&mut run, &[KEY_LEFTMETA, KEY_H]);
    assert_eq!(
        run.state.focused_window(),
        Some(above.clone()),
        "the one focused last"
    );

    let (mut locker, _lock) = lock_session(&mut run);
    reaches(
        &mut locker,
        &mut run,
        &[KEY_LEFTMETA, KEY_RIGHT],
        "Super+Right",
    );
    run.stop();
}

/// Super+Shift with a direction key trades the tiles of the focused window and its neighbour
/// that way, which keeps the keyboard; at an edge nothing changes; while locked the keys reach
/// the lock surface.
#[test]
fn super_shift_and_a_direction_swaps_with_the_neighbouring_tile() {
    use crate::bindings::Action;
    use crate::tiling::Direction;
    let mut run = Running::start(None);
    let (pair, _third, new) = tiled_three(&mut run);
    let id = pair.id;
    run.state.focus(&new);

    assert_eq!(
        fires(&mut run, &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_K]),
        [Action::SwapToward(Direction::Up)]
    );
    assert_eq!(tile_of(&run, id, &new), rect(LEFT_TOP));
    assert_eq!(tile_of(&run, id, &pair.above), rect(LEFT_BOTTOM));
    assert_eq!(tile_of(&run, id, &pair.below), rect(RIGHT));
    assert_eq!(run.state.focused_window(), Some(new.clone()));

    assert_eq!(
        fires(&mut run, &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_RIGHT]),
        [Action::SwapToward(Direction::Right)]
    );
    assert_eq!(tile_of(&run, id, &new), rect(RIGHT));
    assert_eq!(tile_of(&run, id, &pair.below), rect(LEFT_TOP));
    assert_eq!(tile_of(&run, id, &pair.above), rect(LEFT_BOTTOM));

    for key in [KEY_RIGHT, KEY_L, KEY_UP, KEY_DOWN] {
        fires(&mut run, &[KEY_LEFTMETA, KEY_LEFTSHIFT, key]);
        assert_eq!(tile_of(&run, id, &new), rect(RIGHT), "key {key}: an edge");
    }
    run.state.focus(&pair.below);
    run.state.focus(&new);
    assert_eq!(
        fires(&mut run, &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_H]),
        [Action::SwapToward(Direction::Left)]
    );
    assert_eq!(
        tile_of(&run, id, &new),
        rect(LEFT_TOP),
        "of two, the one focused last"
    );
    assert_eq!(tile_of(&run, id, &pair.below), rect(RIGHT));

    let (mut locker, _lock) = lock_session(&mut run);
    reaches(
        &mut locker,
        &mut run,
        &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_RIGHT],
        "Super+Shift+Right",
    );
    assert_eq!(tile_of(&run, id, &new), rect(LEFT_TOP));
    run.stop();
}

/// Super+O turns the split of the focused tile to divide the other side, each part keeping its
/// share, and again turns it back; while locked the key reaches the lock surface.
#[test]
fn super_o_turns_the_split_of_the_focused_tile() {
    use crate::bindings::Action;
    let mut run = Running::start(None);
    let pair = tiled_pair(&mut run);
    let id = pair.id;
    run.state.focus(&pair.above);

    assert_eq!(fires(&mut run, &[KEY_LEFTMETA, KEY_O]), [Action::TurnSplit]);
    assert_eq!(tile_of(&run, id, &pair.above), rect((8, 8, 1264, 388)));
    assert_eq!(tile_of(&run, id, &pair.below), rect((8, 404, 1264, 388)));

    fires(&mut run, &[KEY_LEFTMETA, KEY_O]);
    assert_eq!(tile_of(&run, id, &pair.above), rect(LEFT));
    fires(&mut run, &[KEY_LEFTMETA, KEY_R]);
    let grown = tile_of(&run, id, &pair.above);
    fires(&mut run, &[KEY_LEFTMETA, KEY_O]);
    fires(&mut run, &[KEY_LEFTMETA, KEY_O]);
    assert_eq!(tile_of(&run, id, &pair.above), grown, "the share is kept");

    let (mut locker, _lock) = lock_session(&mut run);
    reaches(&mut locker, &mut run, &[KEY_LEFTMETA, KEY_O], "Super+O");
    assert_eq!(tile_of(&run, id, &pair.above), grown);
    run.stop();
}

/// Super+R moves each side of the focused tile that borders another tile 12 pixels out, and
/// Super+Shift+R 12 in (cosmic-comp's first step); a side on the edge of the area stays, and
/// each part keeps room for a tile; while locked the keys reach the lock surface.
#[test]
fn super_r_resizes_the_focused_tile_by_a_step() {
    use crate::bindings::Action;
    let mut run = Running::start(None);
    let (pair, _third, new) = tiled_three(&mut run);
    let id = pair.id;
    run.state.focus(&new);

    assert_eq!(fires(&mut run, &[KEY_LEFTMETA, KEY_R]), [Action::GrowTile]);
    assert_eq!(tile_of(&run, id, &new), rect((8, 392, 640, 400)));
    assert_eq!(tile_of(&run, id, &pair.above), rect((8, 8, 640, 376)));
    assert_eq!(tile_of(&run, id, &pair.below), rect((656, 8, 616, 784)));

    assert_eq!(
        fires(&mut run, &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_R]),
        [Action::ShrinkTile]
    );
    assert_eq!(tile_of(&run, id, &new), rect(LEFT_BOTTOM));
    assert_eq!(tile_of(&run, id, &pair.above), rect(LEFT_TOP));
    assert_eq!(tile_of(&run, id, &pair.below), rect(RIGHT));

    for _ in 0..80 {
        run.state.fire(Action::GrowTile);
    }
    let largest = tile_of(&run, id, &new);
    fires(&mut run, &[KEY_LEFTMETA, KEY_R]);
    assert_eq!(tile_of(&run, id, &new), largest, "at its bound");
    assert_eq!(
        (largest.loc.x, largest.loc.y + largest.size.h),
        (8, 792),
        "the edges stay"
    );
    assert!(tile_of(&run, id, &pair.above).size.h > 0);
    assert!(tile_of(&run, id, &pair.below).size.w > 0);

    for _ in 0..160 {
        run.state.fire(Action::ShrinkTile);
    }
    let smallest = tile_of(&run, id, &new);
    fires(&mut run, &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_R]);
    assert_eq!(tile_of(&run, id, &new), smallest, "at its bound");
    assert!(smallest.size.w > 0 && smallest.size.h > 0);
    assert_eq!(
        (smallest.loc.x, smallest.loc.y + smallest.size.h),
        (8, 792),
        "the edges stay"
    );

    let (mut locker, _lock) = lock_session(&mut run);
    reaches(&mut locker, &mut run, &[KEY_LEFTMETA, KEY_R], "Super+R");
    assert_eq!(tile_of(&run, id, &new), smallest);
    run.stop();
}

pub(super) const GROW: &[u32] = &[KEY_LEFTMETA, KEY_R];
const SHRINK: &[u32] = &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_R];
/// Where the tests of the resize keys put a floating window, and where a step outwards takes it.
const FLOAT: (i32, i32, i32, i32) = (200, 200, 300, 200);
const GROWN: (i32, i32, i32, i32) = (188, 188, 324, 224);

/// Draws `window` at the size of `place` and moves it there.
fn put(run: &mut Running, local: &mut Local, window: &Window, place: (i32, i32, i32, i32)) {
    local.draw_unasked(run, place.2, place.3);
    run.state.move_window(window, (place.0, place.1).into());
    assert_eq!(geometry(run, window), rect(place));
}

/// A window of a new client put at `place` on a workspace not tiled, with the keyboard.
fn floating_at(
    run: &mut Running,
    place: (i32, i32, i32, i32),
) -> (Local, xdg_toplevel::XdgToplevel, Window) {
    let (mut local, toplevel, window) = window(run);
    put(run, &mut local, &window, place);
    (local, toplevel, window)
}

/// Where `window` stands once its client answered the chord `codes`.
fn stepped(
    run: &mut Running,
    local: &mut Local,
    window: &Window,
    codes: &[u32],
) -> Rectangle<i32, Logical> {
    answer_all(run, &mut [local], |run| {
        fires(run, codes);
    });
    geometry(run, window)
}

/// The chord `codes` is the compositor's, and neither moves nor configures `window`.
fn stays(run: &mut Running, local: &mut Local, window: &Window, codes: &[u32], what: &str) {
    local.roundtrip(run);
    local.client.configure = None;
    let before = geometry(run, window);
    assert_eq!(fires(run, codes).len(), 1, "{what}: the key is bound");
    assert!(!configured(run, local), "{what}: no size is asked");
    assert_eq!(geometry(run, window), before, "{what}: it stays");
}

/// Super+R moves each side of a floating window 12 pixels out and Super+Shift+R 12 in, on a
/// workspace not tiled, at the commit that answers; a press before the answer adds its step.
/// With no window focused, or the session locked, the keys are not the compositor's (OS13).
#[test]
fn super_r_resizes_a_floating_window_by_a_step() {
    use crate::bindings::Action;
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    assert!(fires(&mut run, GROW).is_empty(), "no window to resize");
    let (mut local, _, window) = floating_at(&mut run, FLOAT);
    local.roundtrip(&mut run);
    local.client.configure = None;

    assert_eq!(fires(&mut run, GROW), [Action::GrowTile]);
    assert_eq!(
        geometry(&run, &window),
        rect(FLOAT),
        "it waits for the client"
    );
    let (width, height, _) = local.redraw(&mut run);
    assert_eq!((width, height), (324, 224));
    assert_eq!(geometry(&run, &window), rect(GROWN));

    local.client.configure = None;
    assert_eq!(fires(&mut run, SHRINK), [Action::ShrinkTile]);
    local.redraw(&mut run);
    assert_eq!(geometry(&run, &window), rect(FLOAT));

    let twice = answer_all(&mut run, &mut [&mut local], |run| {
        fires(run, GROW);
        fires(run, GROW);
    });
    assert_eq!((twice[0].0, twice[0].1), (348, 248));
    assert_eq!(geometry(&run, &window), rect((176, 176, 348, 248)));

    let (mut locker, _lock) = lock_session(&mut run);
    reaches(&mut locker, &mut run, GROW, "Super+R");
    reaches(&mut locker, &mut run, SHRINK, "Super+Shift+R");
    assert!(!configured(&mut run, &mut local), "nothing while locked");
    run.stop();
}

/// On a tiled workspace the keys resize the focused window that floats, and no tile.
#[test]
fn super_r_resizes_a_floating_window_over_the_tiles() {
    let mut run = Running::start(None);
    let mut pair = tiled_pair(&mut run);
    run.state.focus(&pair.above);
    answer_all(&mut run, &mut [&mut pair.lower, &mut pair.upper], |run| {
        fires(run, &[KEY_LEFTMETA, KEY_G]);
    });
    put(&mut run, &mut pair.upper, &pair.above, FLOAT);

    let grown = stepped(&mut run, &mut pair.upper, &pair.above, GROW);
    assert_eq!(grown, rect(GROWN));
    assert_eq!(tile_of(&run, pair.id, &pair.below), rect(WHOLE));
    let back = stepped(&mut run, &mut pair.upper, &pair.above, SHRINK);
    assert_eq!(back, rect(FLOAT));
    run.stop();
}

/// Where a size limit leaves an axis less than its two steps, its sides share what is left, the
/// odd pixel going to the right or the bottom one; an axis whose size the client fixes stays.
#[test]
fn a_floating_window_keeps_its_size_limits_under_the_resize_keys() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, toplevel, window) = floating_at(&mut run, FLOAT);
    // The least and the most sizes, 0 for no limit; where a step out and one in take `FLOAT`.
    for (min, max, out, inward) in [
        (
            (0, 0),
            (310, 211),
            (195, 195, 310, 211),
            (212, 212, 276, 176),
        ),
        (
            (289, 190),
            (0, 0),
            (188, 188, 324, 224),
            (205, 205, 289, 190),
        ),
        (
            (300, 0),
            (300, 0),
            (200, 188, 300, 224),
            (200, 212, 300, 176),
        ),
        (
            (0, 400),
            (0, 400),
            (188, 200, 324, 200),
            (212, 200, 276, 200),
        ),
    ] {
        toplevel.set_min_size(min.0, min.1);
        toplevel.set_max_size(max.0, max.1);
        for (codes, to) in [(GROW, out), (SHRINK, inward)] {
            put(&mut run, &mut local, &window, FLOAT);
            let stands = stepped(&mut run, &mut local, &window, codes);
            assert_eq!(stands, rect(to), "limits {min:?} to {max:?}");
        }
    }

    toplevel.set_min_size(0, 0);
    toplevel.set_max_size(300, 200);
    put(&mut run, &mut local, &window, FLOAT);
    stays(&mut run, &mut local, &window, GROW, "at its largest");
    toplevel.set_max_size(0, 0);
    toplevel.set_min_size(300, 200);
    put(&mut run, &mut local, &window, FLOAT);
    stays(&mut run, &mut local, &window, SHRINK, "at its smallest");
    toplevel.set_min_size(0, 0);
    put(&mut run, &mut local, &window, (200, 200, 8, 3));
    let least = stepped(&mut run, &mut local, &window, SHRINK);
    assert_eq!(least, rect((203, 201, 1, 1)), "no side crosses the other");
    run.stop();
}

/// Outwards each side stops by itself at the edge of the window area, the other taking no more
/// than its share, and one already past the edge stays where it is.
#[test]
fn a_floating_window_grows_to_the_edges_of_the_window_area() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, toplevel, window) = floating_at(&mut run, FLOAT);
    for (from, to, what) in [
        ((5, 200, 300, 200), (0, 188, 317, 224), "one side short"),
        ((4, 200, 1270, 200), (0, 188, 1280, 224), "two sides short"),
        ((0, 200, 300, 200), (0, 188, 312, 224), "at the edge"),
        ((-50, 200, 300, 200), (-50, 188, 312, 224), "past the left"),
        (
            (1200, 300, 200, 100),
            (1188, 288, 212, 124),
            "over two outputs",
        ),
        (
            (200, 700, 300, 200),
            (188, 688, 324, 212),
            "past the bottom",
        ),
    ] {
        put(&mut run, &mut local, &window, from);
        let stands = stepped(&mut run, &mut local, &window, GROW);
        assert_eq!(stands, rect(to), "{what}");
    }

    put(&mut run, &mut local, &window, (-50, 200, 300, 200));
    let inward = stepped(&mut run, &mut local, &window, SHRINK);
    assert_eq!(inward, rect((-38, 212, 276, 176)), "inwards no edge counts");

    put(&mut run, &mut local, &window, OUTPUT);
    stays(&mut run, &mut local, &window, GROW, "no side free");

    toplevel.set_max_size(310, 0);
    put(&mut run, &mut local, &window, (2, 200, 300, 200));
    let shared = stepped(&mut run, &mut local, &window, GROW);
    assert_eq!(shared, rect((0, 188, 307, 224)), "a share is not passed on");
    toplevel.set_max_size(0, 0);

    let mut bar = Local::connect(&mut run, None);
    bar.bar(&mut run, 30);
    put(&mut run, &mut local, &window, (200, 35, 300, 200));
    let under = stepped(&mut run, &mut local, &window, GROW);
    assert_eq!(
        under,
        rect((188, 30, 324, 217)),
        "the bar's zone is no area"
    );
    run.stop();
}

/// The area is that of the output the window would be maximised on, its workspace's.
#[test]
fn a_floating_window_grows_to_the_edges_of_its_own_output() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, _, window) = floating_at(&mut run, FLOAT);
    let second = output_at(&run, 1);
    let area = run.state.window_area_on(&second).expect("an area");
    let id = run.state.active_workspace(&second).expect("a workspace");
    assert!(run.state.move_window_to(&window, id));
    run.state.focus(&window);
    let (x, y) = (area.loc.x, area.loc.y);
    put(&mut run, &mut local, &window, (x + 5, y + 50, 200, 100));

    let left = stepped(&mut run, &mut local, &window, GROW);
    assert_eq!(left, rect((x, y + 38, 217, 124)));
    let right = x + area.size.w;
    put(
        &mut run,
        &mut local,
        &window,
        (right - 203, y + 50, 200, 100),
    );
    let stands = stepped(&mut run, &mut local, &window, GROW);
    assert_eq!(stands, rect((right - 215, y + 38, 215, 124)));
    run.stop();
}

/// A maximised or full-screen window keeps its size, answered or not, and its place to go back
/// to; one on its way back takes the step from there.
#[test]
fn the_resize_keys_leave_a_maximised_or_full_screen_window() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, toplevel, window) = floating_at(&mut run, FLOAT);
    for full in [false, true] {
        let ask = |on: bool| match (full, on) {
            (false, true) => toplevel.set_maximized(),
            (false, false) => toplevel.unset_maximized(),
            (true, true) => toplevel.set_fullscreen(None),
            (true, false) => toplevel.unset_fullscreen(),
        };
        local.roundtrip(&mut run);
        local.client.configure = None;
        ask(true);
        local.roundtrip(&mut run);
        // Inwards last: outwards the output's edges alone would hold the window.
        assert_eq!(fires(&mut run, GROW).len(), 1);
        assert_eq!(fires(&mut run, SHRINK).len(), 1);
        // So that `redraw` answers what the keys sent, if anything.
        local.roundtrip(&mut run);
        let (width, height, _) = local.redraw(&mut run);
        assert_eq!((width, height), (OUTPUT.2, OUTPUT.3), "asked, not answered");
        for codes in [GROW, SHRINK] {
            stays(&mut run, &mut local, &window, codes, "it has the output");
        }
        ask(false);
        local.roundtrip(&mut run);
        // The way back is left unanswered: `redraw` waits for the configure of the key.
        local.client.configure = None;
        fires(&mut run, GROW);
        local.redraw(&mut run);
        assert_eq!(geometry(&run, &window), rect(GROWN), "from its place");
        assert_eq!(
            stepped(&mut run, &mut local, &window, SHRINK),
            rect(FLOAT),
            "and back"
        );
    }
    run.stop();
}

/// Each side gives up its share of a step the client does not take whole: a window that keeps
/// its size keeps its place, however often the key is pressed. One that took another size by
/// itself is asked again for a size it was asked for before.
#[test]
fn a_floating_window_moves_by_what_its_client_draws() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, _, window) = floating_at(&mut run, FLOAT);
    for _ in 0..3 {
        local.roundtrip(&mut run);
        local.client.configure = None;
        fires(&mut run, GROW);
        local.draw_at(&mut run, 300, 200);
        assert_eq!(geometry(&run, &window), rect(FLOAT), "it did not grow");
    }
    fires(&mut run, GROW);
    local.draw_at(&mut run, 320, 210);
    assert_eq!(geometry(&run, &window), rect((190, 195, 320, 210)));

    put(&mut run, &mut local, &window, FLOAT);
    assert_eq!(
        stepped(&mut run, &mut local, &window, GROW),
        rect(GROWN),
        "asked for the same size again"
    );
    run.stop();
}

/// However many presses one answer answers, a window that keeps its size keeps its place, at an
/// edge and after a step back too, and one that takes the size goes where the steps lead.
#[test]
fn presses_before_one_answer_move_a_window_by_what_its_client_draws() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, _, window) = floating_at(&mut run, FLOAT);
    let edge = (0, 200, 300, 200);
    let six = [GROW, GROW, GROW, GROW, GROW, SHRINK];
    // Its width comes back to the one it has, and its left side does not.
    let three = [GROW, GROW, SHRINK];
    let mut answered = |presses: &[&[u32]], from: (i32, i32, i32, i32), takes: bool| {
        put(&mut run, &mut local, &window, from);
        local.roundtrip(&mut run);
        local.client.configure = None;
        for codes in presses {
            fires(&mut run, codes);
        }
        if takes {
            local.redraw(&mut run);
        } else {
            local.draw_at(&mut run, from.2, from.3);
        }
        geometry(&run, &window)
    };
    assert_eq!(answered(&six, edge, false), rect(edge), "at the edge");
    assert_eq!(answered(&three, edge, false), rect(edge), "and back");
    assert_eq!(answered(&six, FLOAT, false), rect(FLOAT), "off the edges");
    assert_eq!(answered(&six, edge, true), rect((12, 152, 336, 296)));
    run.stop();
}

/// A window sent to another output with a step, or its way back from its maximised size, not
/// answered yet lands in the middle of that output, not where it stood on the one it left.
#[test]
fn a_window_waiting_for_its_size_lands_on_the_output_it_was_sent_to() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, toplevel, window) = floating_at(&mut run, FLOAT);
    let area = |run: &Running, index: usize| {
        let output = output_at(run, index);
        run.state.window_area_on(&output).expect("an area")
    };
    let send = |run: &mut Running, index: usize| {
        let output = output_at(run, index);
        let id = run.state.active_workspace(&output).expect("a workspace");
        assert!(run.state.move_window_to(&window, id));
        run.state.focus(&window);
    };
    let middle = |area: Rectangle<i32, Logical>, size: (i32, i32)| {
        Rectangle::new(crate::state::centred(area, size.into()), size.into())
    };

    local.roundtrip(&mut run);
    local.client.configure = None;
    fires(&mut run, GROW);
    send(&mut run, 1);
    local.redraw(&mut run);
    let there = area(&run, 1);
    assert_eq!(geometry(&run, &window), middle(there, (324, 224)));

    // At the left edge, where the step moves the other side alone.
    put(
        &mut run,
        &mut local,
        &window,
        (there.loc.x, there.loc.y + 100, 200, 100),
    );
    local.client.configure = None;
    fires(&mut run, GROW);
    send(&mut run, 0);
    local.draw_at(&mut run, 200, 100);
    let here = area(&run, 0);
    assert_eq!(
        geometry(&run, &window),
        middle(here, (200, 100)),
        "it kept its size"
    );

    put(&mut run, &mut local, &window, FLOAT);
    local.client.configure = None;
    toplevel.set_maximized();
    local.redraw(&mut run);
    run.state.restore(&window);
    send(&mut run, 1);
    local.redraw(&mut run);
    assert_eq!(geometry(&run, &window), middle(there, (300, 200)));
    run.stop();
}

/// Asks the floating `window` for a size its client is yet to answer: a restore from maximised, or
/// a step of the resize keys. Where it goes, at that size.
fn asks_a_size(
    run: &mut Running,
    local: &mut Local,
    window: &Window,
    restored: bool,
) -> Rectangle<i32, Logical> {
    local.roundtrip(run);
    local.client.configure = None;
    if restored {
        run.state.maximise(window);
        local.redraw(run);
        run.state.restore(window);
    } else {
        run.state.focus(window);
        fires(run, GROW);
    }
    let to = run.state.settled_geometry(window);
    assert_ne!(geometry(run, window), to, "it waits for its client");
    to
}

/// `local` answers the last configure it was sent, at the size it gives.
fn answers(run: &mut Running, local: &mut Local) {
    local.roundtrip(run);
    local.redraw(run);
}

/// A window waiting for its size when its output leaves lands at the same place on the output its
/// workspace went to, and where it was going on the monitor that comes back, whether its client
/// answers before the window is shown again or after, minimised or not.
#[test]
fn a_window_waiting_for_its_size_goes_with_its_workspace() {
    for case in 0..16 {
        let [restored, minimised, returns, late] = [1, 2, 4, 8].map(|bit| case & bit != 0);
        let mut run = Running::start(None);
        without_the_fixture(&mut run);
        let (mut local, _, window) = floating_at(&mut run, FLOAT);
        let second = output_at(&run, 1);
        let origin = |run: &Running, output: &Output| {
            let area = run.state.space.output_geometry(output);
            area.expect("placed").loc
        };
        let was = origin(&run, &second);
        let place = (was.x + 100, was.y + 150, 200, 100);
        put(&mut run, &mut local, &window, place);
        run.state.settle(&window);
        let id = run.state.workspace_of(&window).expect("on a workspace");
        assert_eq!(run.state.output_of_workspace(id), Some(second.clone()));
        let to = asks_a_size(&mut run, &mut local, &window, restored);
        if minimised {
            assert!(run.state.minimise(&window));
        }

        unplug(&mut run, &second);
        if !late {
            answers(&mut run, &mut local);
        }
        let output = if returns {
            plug_second(&mut run)
        } else {
            output_at(&run, 0)
        };
        assert!(run.state.activate_workspace(id));
        assert_eq!(run.state.unminimise(&window), minimised);
        if late {
            answers(&mut run, &mut local);
        }
        let lands = Rectangle::new(to.loc - was + origin(&run, &output), to.size);
        assert_eq!(
            geometry(&run, &window),
            lands,
            "restored {restored}, minimised {minimised}, returns {returns}, late {late}"
        );
        run.stop();
    }
}

/// A window waiting for its size lands in the middle of its output when that output shows no
/// more where it was going, or where a step of the resize keys began.
#[test]
fn a_window_waiting_for_its_size_lands_where_its_output_shows_it() {
    // On the first output, which leaves its workspace to the smaller second.
    for (x, y) in [(900, 500), (540, 100)] {
        for (restored, minimised) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut run = Running::start(None);
            without_the_fixture(&mut run);
            let (mut local, _, window) = floating_at(&mut run, (x, y, 200, 100));
            let id = run.state.workspace_of(&window).expect("on a workspace");
            let to = asks_a_size(&mut run, &mut local, &window, restored);
            if minimised {
                assert!(run.state.minimise(&window));
            }
            let first = output_at(&run, 0);
            unplug(&mut run, &first);
            assert!(run.state.activate_workspace(id));
            assert_eq!(run.state.unminimise(&window), minimised);
            answers(&mut run, &mut local);
            let area = run.state.home_area(&window).expect("an area");
            let middle = Rectangle::new(crate::state::centred(area, to.size), to.size);
            let stands = geometry(&run, &window);
            assert_eq!(
                stands, middle,
                "at {x}, {y}, restored {restored}, minimised {minimised}"
            );
            run.stop();
        }
    }

    // Of the first output's workspace, seen on the second, which leaves.
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, _, window) = floating_at(&mut run, (1380, 150, 200, 100));
    let to = asks_a_size(&mut run, &mut local, &window, false);
    let second = output_at(&run, 1);
    unplug(&mut run, &second);
    answers(&mut run, &mut local);
    let area = run.state.home_area(&window).expect("an area");
    let middle = Rectangle::new(crate::state::centred(area, to.size), to.size);
    assert_eq!(geometry(&run, &window), middle, "seen on the second");
    run.stop();
}

/// A maximised window that hid on a workspace not shown draws again where it was, at the edge of
/// its output, though its workspace was shown again before that.
#[test]
fn a_window_that_hid_waits_for_its_size_to_be_placed() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let place = (0, 200, 300, 200);
    let (mut local, _, window) = floating_at(&mut run, place);
    local.roundtrip(&mut run);
    local.client.configure = None;
    run.state.maximise(&window);
    local.redraw(&mut run);
    let list = workspaces_of(&run, 0);
    assert!(run.state.activate_workspace(list[1]));
    local.hide(&mut run);
    assert!(run.state.activate_workspace(list[0]));
    local.draw_at(&mut run, place.2, place.3);
    assert_eq!(geometry(&run, &window), rect(place));
    run.stop();
}

/// Inwards a side of a window across two outputs, one above the other, moves by a step and stops
/// at the edge of its workspace's output, though the middle of the window is on the other.
#[test]
fn a_window_across_stacked_outputs_shrinks_by_a_step() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let second = output_at(&run, 1);
    run.state.place_output(&second, (0, 800).into());
    run.state.fit_to_outputs();
    let (mut local, _, window) = floating_at(&mut run, (100, 780, 300, 300));
    for place in [(112, 792, 276, 276), (124, 799, 252, 252)] {
        let stands = stepped(&mut run, &mut local, &window, SHRINK);
        assert_eq!(stands, rect(place));
    }
    run.stop();
}

/// Inwards a side stops where less than 32 pixels of the window, or not its top edge, would
/// stay in the window area it is shown on, whatever size its client draws.
#[test]
fn a_window_made_smaller_stays_reachable() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, _, window) = floating_at(&mut run, FLOAT);
    for (from, to, what) in [
        (
            (-968, 200, 1000, 200),
            (-944, 212, 976, 176),
            "off the left",
        ),
        ((200, 799, 300, 200), (212, 799, 276, 176), "off the bottom"),
        // Its workspace is the first output's, and it is seen on the second.
        (
            (1300, 100, 1000, 200),
            (1312, 112, 976, 176),
            "on the second",
        ),
        (
            (1782, 100, 1000, 200),
            (1782, 112, 976, 176),
            "off the right of the second",
        ),
    ] {
        put(&mut run, &mut local, &window, from);
        let stands = stepped(&mut run, &mut local, &window, SHRINK);
        assert_eq!(stands, rect(to), "{what}");
    }

    // A terminal draws whole columns, fewer than it is asked for.
    put(&mut run, &mut local, &window, (-968, 200, 1000, 600));
    for _ in 0..8 {
        local.roundtrip(&mut run);
        local.client.configure = None;
        fires(&mut run, SHRINK);
        local.pump(&mut run, "the step", |client, _| client.configure.is_some());
        let (width, height, _) = local.client.toplevel_configure.clone().expect("a size");
        local.draw_at(&mut run, width / 10 * 10, height);
        let stands = geometry(&run, &window);
        assert_eq!(stands.loc.x + stands.size.w, 32, "its right side stays");
    }
    run.stop();
}

/// While a layer surface has the keyboard the resize keys are its own, whatever window is on top.
#[test]
fn the_resize_keys_reach_a_layer_surface_with_the_keyboard() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, _, window) = floating_at(&mut run, FLOAT);
    let (mut shell, _surface) = launcher(&mut run);
    local.roundtrip(&mut run);
    local.client.configure = None;
    reaches(&mut shell, &mut run, GROW, "Super+R");
    reaches(&mut shell, &mut run, SHRINK, "Super+Shift+R");
    assert!(!configured(&mut run, &mut local), "the window is not asked");
    assert_eq!(geometry(&run, &window), rect(FLOAT));
    run.stop();
}

/// While the pointer resizes a window the keys leave it alone; after the release they take
/// their step from the size and the place the pointer left it, answered or not.
#[test]
fn the_resize_keys_wait_for_a_resize_with_the_pointer() {
    let mut run = Running::start(None);
    without_the_fixture(&mut run);
    let (mut local, toplevel, window) = floating_at(&mut run, FLOAT);
    let at = Point::from((210.0, 210.0));
    let serial = local.press_at(&mut run, at);
    let seat = local.seat.clone().expect("a seat");
    toplevel.resize(&seat, serial, xdg_toplevel::ResizeEdge::TopLeft);
    local.roundtrip(&mut run);
    stays(&mut run, &mut local, &window, GROW, "held");

    run.state
        .pointer_to(at - Point::from((50.0, 20.0)), InputTime::now());
    release(&mut run);
    fires(&mut run, GROW);
    let (width, height, states) = local.redraw(&mut run);
    assert_eq!((width, height), (374, 244));
    assert!(!states.contains(&(xdg_toplevel::State::Resizing as u32)));
    assert_eq!(geometry(&run, &window), rect((138, 168, 374, 244)));
    // The record of the pointer's resize is gone: a later draw moves nothing.
    local.draw_unasked(&mut run, 300, 200);
    assert_eq!(geometry(&run, &window), rect((138, 168, 300, 200)));
    run.stop();
}

/// Super+G takes the focused tile out of the tree, its neighbour taking the space, and it stays
/// out when it draws again; Super+G again puts it back as a new window is placed, and the
/// tiling of its workspace toggled off and on takes it as any window; while locked the key
/// reaches the lock surface.
#[test]
fn super_g_floats_the_focused_tile_and_tiles_it_again() {
    use crate::bindings::Action;
    let mut run = Running::start(None);
    let Pair {
        mut lower,
        mut upper,
        below,
        above,
        id,
        ..
    } = tiled_pair(&mut run);
    run.state.focus(&above);

    let fired = std::cell::RefCell::new(Vec::new());
    answer_all(&mut run, &mut [&mut lower, &mut upper], |run| {
        fired.replace(fires(run, &[KEY_LEFTMETA, KEY_G]));
    });
    assert_eq!(fired.take(), [Action::ToggleFloating]);
    // Its answer to the configure is a draw, which would give it a tile (`tile_shown`).
    assert!(!run.state.is_tile(&above), "a draw does not tile it again");
    assert_eq!(tiled_states(&above), 0);
    assert_eq!(tiles(&run, id), 1);
    assert_eq!(geometry(&run, &below), rect(WHOLE));

    answer_all(&mut run, &mut [&mut lower, &mut upper], |run| {
        fires(run, &[KEY_LEFTMETA, KEY_G]);
    });
    assert!(run.state.is_tile(&above));
    assert_eq!(geometry(&run, &below), rect(LEFT));
    assert_eq!(geometry(&run, &above), rect(RIGHT));

    fires(&mut run, &[KEY_LEFTMETA, KEY_G]);
    assert!(!run.state.is_tile(&above));
    run.state.set_tiling(id, false);
    run.state.set_tiling(id, true);
    assert!(run.state.is_tile(&above), "the toggle takes every window");
    upper.hide(&mut run);
    upper.redraw(&mut run);
    assert!(
        run.state.is_tile(&above),
        "and it takes a tile again when it draws"
    );

    let (mut locker, _lock) = lock_session(&mut run);
    reaches(&mut locker, &mut run, &[KEY_LEFTMETA, KEY_G], "Super+G");
    assert!(run.state.is_tile(&above));
    run.stop();
}

/// On a workspace not tiled the tiling keys, but the two that resize, are no binding: each
/// reaches the focused window whole, and the compositor does nothing with it (OS13, issue #1419).
#[test]
fn the_tiling_keys_reach_a_window_on_a_floating_workspace() {
    let mut run = Running::start(None);
    let (mut local, window) = focused_window(&mut run);
    local.pump(&mut run, "the window is placed", |_, state| {
        state.workspace_of(&window).is_some()
    });
    let id = run.state.workspace_of(&window).expect("a workspace");
    assert!(!run.state.is_tiled(id));
    for (codes, what) in [
        (&[KEY_LEFTMETA, KEY_LEFT][..], "Super+Left"),
        (&[KEY_LEFTMETA, KEY_L], "Super+L"),
        (
            &[KEY_LEFTMETA, KEY_LEFTSHIFT, KEY_RIGHT],
            "Super+Shift+Right",
        ),
        (&[KEY_LEFTMETA, KEY_O], "Super+O"),
        (&[KEY_LEFTMETA, KEY_G], "Super+G"),
    ] {
        reaches(&mut local, &mut run, codes, what);
    }
    assert!(!run.state.is_tiled(id), "Super+G tiles nothing");
    run.stop();
}
