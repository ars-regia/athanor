//! How a client ties a surface to another: a popup placed by its positioner's numbers, a popup's
//! parent and an imported parent. Whatever the numbers and the links, the compositor answers.

use super::devices::protocol_error;
use super::popup_grab::debug_capture;
use super::*;
use crate::handlers::{CLIENT_POPUPS, CLIENT_SURFACES, POPUP_LEVELS};
use wayland_client::protocol::wl_surface::WlSurface as ClientSurface;
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2,
};
use xdg_positioner::{Anchor, ConstraintAdjustment, Gravity, XdgPositioner};

/// How long the compositor may take over one test's requests: a request it never finishes fails
/// the test instead of holding the run.
const ANSWERED_WITHIN: Duration = Duration::from_secs(60);

/// Runs `body` on a thread of its own and fails when it has not finished in `ANSWERED_WITHIN`.
fn answered(body: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        body();
        done.send(()).expect("the test waits");
    });
    assert_ne!(
        finished.recv_timeout(ANSWERED_WITHIN),
        Err(mpsc::RecvTimeoutError::Timeout),
        "the compositor did not answer in time"
    );
    if let Err(panicked) = thread.join() {
        std::panic::resume_unwind(panicked);
    }
}

/// What a client makes popups with.
struct Maker {
    compositor: wl_compositor::WlCompositor,
    wm_base: xdg_wm_base::XdgWmBase,
    qh: QueueHandle<Client>,
}

/// A popup on the client's side, or the surface of one to come.
struct Tied {
    surface: ClientSurface,
    xdg: xdg_surface::XdgSurface,
}

impl Maker {
    fn new(local: &Local) -> Self {
        Self {
            compositor: local.bind(4),
            wm_base: local.bind(3),
            qh: local.queue.handle(),
        }
    }

    /// A positioner of the fixture's size at the parent's top left corner.
    fn positioner(&self) -> XdgPositioner {
        let positioner = self.wm_base.create_positioner(&self.qh, ());
        positioner.set_size(WIDTH, HEIGHT);
        positioner.set_anchor_rect(0, 0, 1, 1);
        positioner
    }

    /// A surface with an xdg_surface and no role.
    fn bare(&self) -> Tied {
        let surface = self.compositor.create_surface(&self.qh, ());
        let xdg = self.wm_base.get_xdg_surface(&surface, &self.qh, ());
        Tied { surface, xdg }
    }

    /// Makes `tied` a popup of `parent`.
    fn popup(&self, tied: &Tied, parent: Option<&xdg_surface::XdgSurface>) -> xdg_popup::XdgPopup {
        tied.xdg.get_popup(parent, &self.positioner(), &self.qh, ())
    }
}

/// Commits the new popup `tied`, answers its configure and draws it.
fn show(local: &mut Local, run: &mut Running, tied: &Tied) {
    tied.surface.commit();
    let serial = local.first_configure(run, &tied.xdg);
    tied.xdg.ack_configure(serial);
    let shm: wl_shm::WlShm = local.bind(1);
    let (buffer, _) = local.buffer(&shm, WIDTH, HEIGHT, [0, 0, 0, 255]);
    tied.surface.attach(Some(&buffer), 0, 0);
    tied.surface.commit();
    local.roundtrip(run);
}

/// How many popups the compositor shows on `root`, at any depth.
fn popups_on(root: &WlSurface) -> usize {
    smithay::desktop::PopupManager::popups_for_surface(root).count()
}

/// The numbers a positioner is given.
#[derive(Clone, Copy, Debug)]
struct Numbers {
    size: i32,
    rect_at: i32,
    rect_size: i32,
    offset: i32,
}

const ORDINARY: Numbers = Numbers {
    size: 100,
    rect_at: 0,
    rect_size: 1,
    offset: 0,
};

/// A popup opened and one repositioned with each of `cases`, for every anchor, every gravity, and
/// with no and every adjustment: the compositor places them all, and the client stays connected.
fn places(cases: impl IntoIterator<Item = Numbers> + Send + 'static) {
    answered(move || {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        let window = local.another(&mut run, "parent");
        let maker = Maker::new(&local);
        for case in cases {
            for anchor in (0..=8).filter_map(|value| Anchor::try_from(value).ok()) {
                for gravity in (0..=8).filter_map(|value| Gravity::try_from(value).ok()) {
                    for adjustment in [ConstraintAdjustment::empty(), ConstraintAdjustment::all()] {
                        let asked = maker.wm_base.create_positioner(&maker.qh, ());
                        asked.set_size(case.size, case.size);
                        asked.set_anchor_rect(
                            case.rect_at,
                            case.rect_at,
                            case.rect_size,
                            case.rect_size,
                        );
                        asked.set_offset(case.offset, case.offset);
                        asked.set_parent_size(case.size, case.size);
                        asked.set_anchor(anchor);
                        asked.set_gravity(gravity);
                        asked.set_constraint_adjustment(adjustment);
                        let opened = maker.bare();
                        let popup = opened
                            .xdg
                            .get_popup(Some(&window.xdg), &asked, &maker.qh, ());
                        popup.destroy();
                        let moved = maker.bare();
                        let popup = maker.popup(&moved, Some(&window.xdg));
                        popup.reposition(&asked, 1);
                        popup.destroy();
                        for tied in [opened, moved] {
                            tied.xdg.destroy();
                            tied.surface.destroy();
                        }
                        asked.destroy();
                    }
                }
                local.roundtrip(&mut run);
            }
            let error = local.connection.protocol_error();
            assert!(error.is_none(), "{case:?}: {error:?}");
        }
        run.stop();
    });
}

/// A popup of any size is placed.
#[test]
fn a_popup_of_any_size_is_placed() {
    places([Numbers {
        size: i32::MAX,
        ..ORDINARY
    }]);
}

/// A popup is placed from an anchor rectangle anywhere and of any size.
#[test]
fn a_popup_is_placed_from_any_anchor_rectangle() {
    places([i32::MIN, 0, i32::MAX].into_iter().flat_map(|rect_at| {
        [1, i32::MAX].map(|rect_size| Numbers {
            rect_at,
            rect_size,
            ..ORDINARY
        })
    }));
}

/// A popup is placed at any offset.
#[test]
fn a_popup_is_placed_at_any_offset() {
    places([i32::MIN, i32::MAX].map(|offset| Numbers { offset, ..ORDINARY }));
}

/// The numbers of a positioner are placed together too.
#[test]
fn a_popup_is_placed_whatever_all_its_numbers_are() {
    places([i32::MIN, i32::MAX].into_iter().flat_map(|rect_at| {
        [i32::MIN, i32::MAX].map(|offset| Numbers {
            size: i32::MAX,
            rect_at,
            rect_size: i32::MAX,
            offset,
        })
    }));
}

/// A size below the protocol's least is `invalid_input`, whichever it is.
#[test]
fn a_positioner_size_below_the_least_is_a_protocol_error() {
    let mut run = Running::start(None);
    let asks: [fn(&XdgPositioner); 3] = [
        |positioner| positioner.set_size(i32::MIN, 1),
        |positioner| positioner.set_anchor_rect(0, 0, 1, i32::MIN),
        |positioner| positioner.set_parent_size(i32::MIN, 1),
    ];
    for ask in asks {
        let mut local = Local::connect(&mut run, None);
        let positioner = Maker::new(&local).positioner();
        ask(&positioner);
        let error = protocol_error(&mut run, &mut local);
        assert_eq!(error.object_interface, "xdg_positioner");
        assert_eq!(error.code, xdg_positioner::Error::InvalidInput as u32);
    }
    run.stop();
}

/// Popups opened one on the other, each as far from its parent as a positioner reaches, are
/// placed, whichever way they go, though their places add up to more than an `i32` holds.
#[test]
fn popups_far_from_their_parents_are_placed() {
    answered(|| {
        let mut run = Running::start(None);
        for (far, corner, gravity) in [
            (i32::MIN, Anchor::TopLeft, Gravity::TopLeft),
            (i32::MAX, Anchor::BottomRight, Gravity::BottomRight),
        ] {
            let mut local = Local::connect(&mut run, None);
            let window = local.another(&mut run, "parent");
            let root = local.server_window(&run, &window.surface);
            let root = root.toplevel().expect("a toplevel").wl_surface().clone();
            let maker = Maker::new(&local);
            let mut parent = window.xdg.clone();
            for _ in 0..POPUP_LEVELS {
                let positioner = maker.wm_base.create_positioner(&maker.qh, ());
                positioner.set_size(i32::MAX, i32::MAX);
                positioner.set_anchor_rect(far, far, i32::MAX, i32::MAX);
                positioner.set_offset(far, far);
                positioner.set_anchor(corner);
                positioner.set_gravity(gravity);
                let tied = maker.bare();
                tied.xdg
                    .get_popup(Some(&parent), &positioner, &maker.qh, ());
                show(&mut local, &mut run, &tied);
                parent = tied.xdg;
            }
            local.frames(&mut run, 3);
            assert_eq!(popups_on(&root), POPUP_LEVELS);
        }
        run.stop();
    });
}

/// Popups opened one on the other, the first on `parent`, with their surfaces.
fn nested(
    maker: &Maker,
    parent: &xdg_surface::XdgSurface,
    count: usize,
) -> Vec<(Tied, xdg_popup::XdgPopup)> {
    let mut chain: Vec<(Tied, xdg_popup::XdgPopup)> = Vec::new();
    for _ in 0..count {
        let tied = maker.bare();
        let parent = chain.last().map_or(parent, |(tied, _)| &tied.xdg);
        let popup = maker.popup(&tied, Some(parent));
        chain.push((tied, popup));
    }
    chain
}

/// The protocol ids of the popups `local` was told are dismissed.
fn dismissed(local: &Local) -> Vec<u32> {
    let log = local.client.menu_log.iter();
    log.filter(|(what, _)| *what == "done")
        .map(|(_, popup)| *popup)
        .collect()
}

/// The popups past the bound are dismissed as they are made and take no grab, whatever their
/// client then asks of them, and it stays connected with the others shown.
#[test]
fn a_popup_past_the_bound_is_dismissed_and_its_client_served() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let id = local.id.clone().expect("an id");
    let root = window_of(&run, &id);
    let root = root.toplevel().expect("a toplevel").wl_surface().clone();
    let (_, window) = local.window.clone().expect("a window");
    let seat = local.seat.clone().expect("a seat");
    let at = location_of(&run, &id).to_f64() + Point::from((20.0, 10.0));
    press(&mut run, at);
    local.pump(&mut run, "the press", |client, _| client.button.is_some());
    let serial = local.client.button.expect("a press");

    let maker = Maker::new(&local);
    let chain = nested(&maker, &window, POPUP_LEVELS + 2);
    let past = &chain[POPUP_LEVELS..];
    for (tied, popup) in past {
        popup.grab(&seat, serial);
        tied.surface.commit();
        popup.reposition(&maker.positioner(), 1);
    }
    local.roundtrip(&mut run);
    let ids: Vec<_> = past
        .iter()
        .map(|(_, popup)| popup.id().protocol_id())
        .collect();
    assert_eq!(dismissed(&local), ids);
    assert!(run.state.popup_grab.is_none(), "a grab is taken");
    assert_eq!(popups_on(&root), POPUP_LEVELS);
    // The client puts them away, as it is told to, and opens another on the window.
    for (tied, popup) in past.iter().rev() {
        popup.destroy();
        tied.xdg.destroy();
        tied.surface.destroy();
    }
    local.client.configures.clear();
    let other = maker.bare();
    maker.popup(&other, Some(&window));
    show(&mut local, &mut run, &other);
    assert_eq!(popups_on(&root), POPUP_LEVELS + 1);
    run.stop();
}

/// How many popups `surface`, one of them, stands on by its parents, itself included.
fn levels_of(surface: &WlSurface) -> usize {
    let above = |surface: &WlSurface| {
        smithay::wayland::compositor::with_states(surface, |states| {
            let role = states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgPopupSurfaceData>()?;
            role.lock().expect("the popup's role").parent.clone()
        })
    };
    std::iter::successors(above(surface), above).count()
}

/// However many popups a client opens one on the other, none stands on more than the bound, and
/// the client goes on using the ones dismissed until it puts them away.
#[test]
fn a_dismissed_popup_adds_no_level() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let window = local.another(&mut run, "parent");
    let maker = Maker::new(&local);
    let chain = nested(&maker, &window.xdg, POPUP_LEVELS * 2);
    for (tied, popup) in &chain[POPUP_LEVELS..] {
        popup.reposition(&maker.positioner(), 1);
        tied.surface.commit();
    }
    local.roundtrip(&mut run);
    let popups = run.state.xdg_shell_state.popup_surfaces();
    let levels = popups.iter().map(|popup| levels_of(popup.wl_surface()));
    assert_eq!(levels.max(), Some(POPUP_LEVELS));
    assert_eq!(popups.len(), chain.len());
    run.stop();
}

/// A surface is one popup at a time: making it another while its popup is there is xdg-shell's
/// `already_constructed`, with or without a parent, and on a second xdg_surface too.
#[test]
fn a_surface_is_one_popup_at_a_time() {
    let mut run = Running::start(None);
    for (parented, anew) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut local = Local::connect(&mut run, None);
        let window = local.another(&mut run, "parent");
        let maker = Maker::new(&local);
        let mut tied = maker.bare();
        maker.popup(&tied, parented.then_some(&window.xdg));
        if anew {
            tied.xdg = maker.wm_base.get_xdg_surface(&tied.surface, &maker.qh, ());
        }
        maker.popup(&tied, Some(&window.xdg));
        tied.surface.commit();
        let error = protocol_error(&mut run, &mut local);
        assert_eq!(error.object_interface, "xdg_surface");
        assert_eq!(
            error.code,
            xdg_surface::Error::AlreadyConstructed as u32,
            "{error:?}"
        );
    }
    Local::connect(&mut run, None).roundtrip(&mut run);
    run.stop();
}

/// A surface is one window at a time, in the same way.
#[test]
fn a_surface_is_one_window_at_a_time() {
    let mut run = Running::start(None);
    for anew in [false, true] {
        let mut local = Local::connect(&mut run, None);
        let mut window = local.another(&mut run, "window");
        let maker = Maker::new(&local);
        if anew {
            window.xdg = maker
                .wm_base
                .get_xdg_surface(&window.surface, &maker.qh, ());
        }
        window.xdg.get_toplevel(&maker.qh, ());
        let error = protocol_error(&mut run, &mut local);
        assert_eq!(error.object_interface, "xdg_surface");
        assert_eq!(
            error.code,
            xdg_surface::Error::AlreadyConstructed as u32,
            "{error:?}"
        );
    }
    Local::connect(&mut run, None).roundtrip(&mut run);
    run.stop();
}

/// A surface whose window closed is made a window again, and is shown, whether or not the
/// compositor answered in between.
#[test]
fn a_surface_whose_window_closed_is_a_window_again() {
    let mut run = Running::start(None);
    for answered in [true, false] {
        let mut local = Local::connect(&mut run, None);
        let Other {
            surface,
            xdg,
            toplevel,
        } = local.another(&mut run, "window");
        let maker = Maker::new(&local);
        let first = local.server_window(&run, &surface);
        local.client.configures.clear();
        toplevel.destroy();
        surface.attach(None, 0, 0);
        surface.commit();
        if answered {
            local.roundtrip(&mut run);
            local.client.configures.clear();
        }
        xdg.get_toplevel(&maker.qh, ());
        let again = Tied { surface, xdg };
        show(&mut local, &mut run, &again);
        let id = local.id.clone().expect("an id");
        let windows = run.state.space.elements();
        let windows: Vec<_> = windows.filter(|window| owned_by(window, &id)).collect();
        assert_eq!(windows.len(), 1);
        assert!(*windows[0] != first && crate::handlers::shown(windows[0]));
    }
    run.stop();
}

/// A surface is one layer surface at a time, and one again once the first is closed.
#[test]
fn a_surface_is_one_layer_surface_at_a_time() {
    use zwlr_layer_shell_v1::Layer;
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let (_, layer, surface) = local.layer_kept(&mut run, Layer::Top);
    let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = local.bind(4);
    let qh = local.queue.handle();
    layer.destroy();
    let layer = shell.get_layer_surface(&surface, None, Layer::Top, "again".into(), &qh, ());
    layer.set_size(100, 100);
    assert!(local.answer(&mut run, &surface), "again");
    shell.get_layer_surface(&surface, None, Layer::Top, "second".into(), &qh, ());
    let error = protocol_error(&mut run, &mut local);
    assert_eq!(error.object_interface, "zwlr_layer_shell_v1");
    assert_eq!(
        error.code,
        zwlr_layer_shell_v1::Error::Role as u32,
        "{error:?}"
    );
    Local::connect(&mut run, None).roundtrip(&mut run);
    run.stop();
}

/// A surface is one popup of the input method at a time, and one again once the first is gone.
#[test]
fn a_surface_is_one_popup_of_the_input_method_at_a_time() {
    let mut run = Running::start(None);
    let (_window, _field, mut ime, method) = composing(&mut run);
    let (surface, popup) = method.popup(&mut ime, &mut run);
    let again = || {
        method.method.create(
            "get_input_popup_surface",
            vec![
                Argument::NewId(ObjectId::null()),
                Argument::Object(surface.id()),
            ],
            &ZWP_INPUT_POPUP_SURFACE_V2_INTERFACE,
        )
    };
    popup.send("destroy", Vec::new());
    let _popup = again();
    ime.roundtrip(&mut run);
    again();
    let error = protocol_error(&mut run, &mut ime);
    assert_eq!(error.object_interface, "zwp_input_method_v2");
    Local::connect(&mut run, None).roundtrip(&mut run);
    run.stop();
}

/// The bound is of the popup a surface is now, not of one it was.
#[test]
fn a_reused_surface_has_the_level_of_its_new_popup() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let window = local.another(&mut run, "parent");
    let root = local.server_window(&run, &window.surface);
    let root = root.toplevel().expect("a toplevel").wl_surface().clone();
    let maker = Maker::new(&local);
    let mut chain = nested(&maker, &window.xdg, POPUP_LEVELS);
    local.roundtrip(&mut run);
    for (_, popup) in chain.iter().rev() {
        popup.destroy();
    }
    let (last, _) = chain.pop().expect("a popup");
    maker.popup(&last, Some(&window.xdg));
    nested(&maker, &last.xdg, POPUP_LEVELS - 1);
    local.roundtrip(&mut run);
    assert_eq!(popups_on(&root), POPUP_LEVELS);
    run.stop();
}

/// The popups left on one that closed do not go on under the next popup of its surface: closing a
/// popup that is not the topmost one ends the client, as soon as the surface is a popup again.
#[test]
fn a_reused_surface_does_not_keep_the_popups_of_the_one_that_closed() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let window = local.another(&mut run, "parent");
    let maker = Maker::new(&local);
    let chain = nested(&maker, &window.xdg, 2);
    local.frames(&mut run, 3);
    let (menu, popup) = &chain[0];
    popup.destroy();
    maker.popup(menu, Some(&window.xdg));
    local.connection.flush().expect("flush");
    run.event_loop
        .dispatch(Some(Duration::ZERO), &mut run.state)
        .expect("dispatch");
    let clients = run.state.display_handle.backend_handle();
    let id = local.id.clone().expect("an id");
    assert!(clients.get_client_data(id).is_err(), "still connected");
    let error = protocol_error(&mut run, &mut local);
    assert_eq!(error.object_interface, "wl_surface");
    assert_eq!(
        error.code,
        xdg_wm_base::Error::NotTheTopmostPopup as u32,
        "{error:?}"
    );
    run.stop();
}

/// The error a popup's refused parent ends its client with; the compositor serves the others.
fn refuses_the_parent(tie: impl FnOnce(&mut Running, &mut Local, &Maker) + Send + 'static) {
    answered(|| {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        let maker = Maker::new(&local);
        tie(&mut run, &mut local, &maker);
        let error = protocol_error(&mut run, &mut local);
        assert_eq!(error.object_interface, "xdg_wm_base");
        assert_eq!(
            error.code,
            xdg_wm_base::Error::InvalidPopupParent as u32,
            "{error:?}"
        );
        Local::connect(&mut run, None).roundtrip(&mut run);
        run.stop();
    });
}

/// A popup is not its own parent.
#[test]
fn a_popup_is_not_its_own_parent() {
    refuses_the_parent(|_, _, maker| {
        let tied = maker.bare();
        maker.popup(&tied, Some(&tied.xdg));
    });
}

/// A popup whose way up to `window` became longer than the bound after it was made.
fn far_from(maker: &Maker, window: &xdg_surface::XdgSurface) -> (Tied, xdg_popup::XdgPopup) {
    let menu = maker.bare();
    let popup = maker.popup(&menu, None);
    let last = nested(maker, &menu.xdg, 2).pop().expect("a popup");
    popup.destroy();
    let chain = nested(maker, window, POPUP_LEVELS - 1);
    let (above, _) = chain.last().expect("a popup");
    maker.popup(&menu, Some(&above.xdg));
    last
}

/// A popup too far from its window is no parent.
#[test]
fn a_popup_too_far_from_its_window_is_no_parent() {
    refuses_the_parent(|run, local, maker| {
        let window = local.another(run, "parent");
        let (last, _) = far_from(maker, &window.xdg);
        maker.popup(&maker.bare(), Some(&last.xdg));
    });
}

/// A popup too far from its window is left where its client asks and takes no grab, and the
/// client stays connected.
#[test]
fn a_popup_too_far_from_its_window_is_not_kept_in_the_output_and_takes_no_grab() {
    let log = Errors::default();
    let _capture = debug_capture(&log);
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    local.toplevel(&mut run);
    let id = local.id.clone().expect("an id");
    let (_, window) = local.window.clone().expect("a window");
    let seat = local.seat.clone().expect("a seat");
    let at = location_of(&run, &id).to_f64() + Point::from((20.0, 10.0));
    press(&mut run, at);
    local.pump(&mut run, "the press", |client, _| client.button.is_some());
    let serial = local.client.button.expect("a press");

    let maker = Maker::new(&local);
    let (last, popup) = far_from(&maker, &window);
    let away = maker.positioner();
    away.set_offset(100_000, 0);
    away.set_constraint_adjustment(ConstraintAdjustment::all());
    popup.reposition(&away, 1);
    popup.grab(&seat, serial);
    last.surface.commit();
    local.roundtrip(&mut run);
    let mut served = run.state.xdg_shell_state.popup_surfaces().iter();
    let served = served
        .find(|served| served.xdg_popup().id().protocol_id() == popup.id().protocol_id())
        .expect("the popup");
    let (placed, asked) =
        served.with_pending_state(|state| (state.geometry, state.positioner.get_geometry()));
    assert_eq!(placed, asked);
    assert!(run.state.popup_grab.is_none(), "a grab is taken");
    let said = log.text();
    let mut refused = said.lines().filter(|line| line.contains("grab is refused"));
    let refused = refused.next().expect("a refusal");
    assert!(refused.contains("the popup has no root"), "{refused}");
    run.stop();
}

/// A menu of a dock that holds the keyboard, and whose way up became longer than the bound after
/// it was opened. The dock's client has a window too.
struct Astray {
    dock: Local,
    dock_surface: WlSurface,
    layer: zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
    dock_wl: ClientSurface,
    window: smithay::desktop::Window,
    popup: xdg_popup::XdgPopup,
    served: WlSurface,
}

/// The `Astray` whose way up now ends at the client's window, or at the dock.
fn astray(run: &mut Running, at_window: bool) -> Astray {
    let (_, mut dock, dock_surface, layer, dock_wl) = keyboard_dock(run);
    let window = dock.another(run, "window");
    let maker = Maker::new(&dock);
    let [menu, between] = [maker.bare(), maker.bare()];
    let first = maker.popup(&menu, None);
    maker.popup(&between, Some(&menu.xdg));
    layer.get_popup(&first);
    let key = dock_key(run, &dock_surface);
    let parent = PopupParent::Popup(&between.xdg);
    let (popup, _, _) = open_popup(run, &mut dock, parent, Some(key));
    let served = keyboard_focus(run).expect("a focus");
    assert!(
        run.state.popups.find_popup(&served).is_some(),
        "the menu has the keyboard"
    );

    first.destroy();
    let bottom = maker.bare();
    let opened = maker.popup(&bottom, at_window.then_some(&window.xdg));
    if !at_window {
        layer.get_popup(&opened);
    }
    let chain = nested(&maker, &bottom.xdg, POPUP_LEVELS - 2);
    let (above, _) = chain.last().expect("a popup");
    maker.popup(&menu, Some(&above.xdg));
    dock.roundtrip(run);
    assert_eq!(keyboard_focus(run).as_ref(), Some(&served));
    let window = dock.server_window(run, &window.surface);
    Astray {
        dock,
        dock_surface,
        layer,
        dock_wl,
        window,
        popup,
        served,
    }
}

/// A popup too far from a window is not one of that window's.
#[test]
fn a_popup_too_far_from_a_window_is_not_over_it() {
    let mut run = Running::start(None);
    let menu = astray(&mut run, true);
    assert!(run.state.window_over(&menu.served).is_none());
    run.stop();
}

/// A window that moves does not send the pointer again to a popup too far from it.
#[test]
fn a_window_that_moves_leaves_the_pointer_on_a_popup_too_far_from_it() {
    let mut run = Running::start(None);
    let mut menu = astray(&mut run, true);
    let seat: wl_seat::WlSeat = menu.dock.bind(1);
    seat.get_pointer(&menu.dock.queue.handle(), ());
    menu.dock.roundtrip(&mut run);
    let output = output_at(&run, 0);
    let area = run.state.space.output_geometry(&output).expect("an output");
    let places = (0..area.size.w)
        .step_by(10)
        .flat_map(|x| (0..area.size.h).step_by(10).map(move |y| (x, y)));
    let at = places
        .map(|place| (area.loc + Point::from(place)).to_f64())
        .find(|at| {
            let under = run.state.pointer_target(*at);
            under.is_some_and(|(surface, _)| surface == menu.served)
        })
        .expect("the menu is shown");
    run.state.pointer_to(at, InputTime::now());
    menu.dock.roundtrip(&mut run);
    let pointer = run.state.seat.get_pointer().expect("a pointer");
    assert_eq!(pointer.current_focus().as_ref(), Some(&menu.served));
    let before = menu.dock.client.pointer_motions;
    run.state.repoint_moved(&menu.window);
    menu.dock.roundtrip(&mut run);
    assert_eq!(menu.dock.client.pointer_motions, before);
    run.stop();
}

/// A popup too far from a window gives the keyboard back to the surface it was opened over.
#[test]
fn a_popup_too_far_from_a_window_gives_the_keyboard_back_to_its_dock() {
    let mut run = Running::start(None);
    let mut menu = astray(&mut run, true);
    menu.popup.destroy();
    menu.dock.roundtrip(&mut run);
    assert_eq!(keyboard_focus(&run), Some(menu.dock_surface));
    run.stop();
}

/// The keyboard's cycle goes from a popup too far from its dock to the dock, the first of the
/// cycle.
#[test]
fn the_cycle_from_a_popup_too_far_from_its_dock_begins_again() {
    let mut run = Running::start(None);
    let menu = astray(&mut run, false);
    chord(&mut run.state, &[KEY_LEFTCTRL, KEY_LEFTALT, KEY_TAB]);
    assert_eq!(keyboard_focus(&run), Some(menu.dock_surface));
    run.stop();
}

/// A dock that asks for the keyboard alone takes it from a popup too far from it.
#[test]
fn a_dock_takes_the_keyboard_from_a_popup_too_far_from_it() {
    let mut run = Running::start(None);
    let mut menu = astray(&mut run, false);
    menu.layer
        .set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);
    menu.dock_wl.commit();
    menu.dock.roundtrip(&mut run);
    assert_eq!(keyboard_focus(&run), Some(menu.dock_surface));
    run.stop();
}

/// A popup's parent is not one opened on it, before the surface's last popup closed.
#[test]
fn a_reused_surface_is_not_a_child_of_its_own_popup() {
    refuses_the_parent(|run, local, maker| {
        let window = local.another(run, "parent");
        let [menu, submenu] = [maker.bare(), maker.bare()];
        let popup = maker.popup(&menu, Some(&window.xdg));
        maker.popup(&submenu, Some(&menu.xdg));
        popup.destroy();
        maker.popup(&menu, Some(&submenu.xdg));
    });
}

/// A popup's parent is a window, a layer surface or a popup, not a surface that is nothing yet.
#[test]
fn a_popups_parent_has_a_role() {
    refuses_the_parent(|_, _, maker| {
        let [parent, tied] = [maker.bare(), maker.bare()];
        maker.popup(&tied, Some(&parent.xdg));
    });
}

/// A menu of a window, its submenu, and a menu again on the surface of one that closed.
#[test]
fn a_menu_its_submenu_and_a_reused_surface_are_shown() {
    let mut run = Running::start(None);
    let mut local = Local::connect(&mut run, None);
    let window = local.another(&mut run, "parent");
    let root = local.server_window(&run, &window.surface);
    let root = root.toplevel().expect("a toplevel").wl_surface().clone();
    let maker = Maker::new(&local);
    let [menu, submenu] = [maker.bare(), maker.bare()];
    let popup = maker.popup(&menu, Some(&window.xdg));
    show(&mut local, &mut run, &menu);
    let nested = maker.popup(&submenu, Some(&menu.xdg));
    show(&mut local, &mut run, &submenu);
    assert_eq!(popups_on(&root), 2);
    nested.destroy();
    popup.destroy();
    menu.surface.attach(None, 0, 0);
    menu.surface.commit();
    local.roundtrip(&mut run);
    assert_eq!(popups_on(&root), 0);
    local.client.configures.clear();
    maker.popup(&menu, Some(&window.xdg));
    show(&mut local, &mut run, &menu);
    assert_eq!(popups_on(&root), 1);
    run.stop();
}

/// A popup with no parent of its own that a layer surface takes, and its submenu, are shown,
/// wherever the layer surface's margins put it.
#[test]
fn a_layer_surfaces_popup_and_its_submenu_are_shown() {
    answered(|| {
        let mut run = Running::start(None);
        for margin in [0, i32::MIN, i32::MAX] {
            let mut local = Local::connect(&mut run, None);
            let maker = Maker::new(&local);
            let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = local.bind(4);
            let shm: wl_shm::WlShm = local.bind(1);
            let surface = maker.compositor.create_surface(&maker.qh, ());
            let layer = shell.get_layer_surface(
                &surface,
                None,
                zwlr_layer_shell_v1::Layer::Top,
                "menu".into(),
                &maker.qh,
                (),
            );
            layer.set_anchor(
                zwlr_layer_surface_v1::Anchor::Top | zwlr_layer_surface_v1::Anchor::Left,
            );
            layer.set_size(100, 100);
            layer.set_margin(margin, 0, 0, margin);
            assert!(local.answer(&mut run, &surface), "configured");
            let (serial, ..) = local.client.layer_configure.expect("a configure");
            layer.ack_configure(serial);
            let (buffer, _) = local.buffer(&shm, 100, 100, [0, 0, 0, 255]);
            surface.attach(Some(&buffer), 0, 0);
            surface.commit();
            let [menu, submenu] = [maker.bare(), maker.bare()];
            let popup = maker.popup(&menu, None);
            layer.get_popup(&popup);
            show(&mut local, &mut run, &menu);
            maker.popup(&submenu, Some(&menu.xdg));
            show(&mut local, &mut run, &submenu);
            let id = local.id.clone().expect("an id");
            let root = run
                .state
                .space
                .outputs()
                .find_map(|output| {
                    let map = smithay::desktop::layer_map_for_output(output);
                    let found = map.layers().find(|layer| {
                        layer.wl_surface().client().map(|client| client.id()) == Some(id.clone())
                    });
                    found.map(|layer| layer.wl_surface().clone())
                })
                .expect("the layer surface");
            local.frames(&mut run, 3);
            assert_eq!(popups_on(&root), 2, "margin {margin}");
        }
        run.stop();
    });
}

/// A client with a window makes twice `most` of a kind and puts each away, then keeps `most` with
/// the `had` it has and is served, and is disconnected by one more, while another client goes on.
/// `make` says how to put away what it makes. The reason recorded is `wl_display.no_memory`, and
/// names `what` there are too many of.
fn keeps_at_most(
    most: usize,
    what: &str,
    had: usize,
    make: impl Fn(&Maker, &xdg_surface::XdgSurface) -> Box<dyn FnOnce()>,
) {
    let log = Errors::default();
    let _capture = debug_capture(&log);
    let mut run = Running::start(None);
    let mut other = Local::connect(&mut run, None);
    let mut local = Local::connect(&mut run, None);
    let window = local.another(&mut run, "window");
    let maker = Maker::new(&local);
    let turns = (0..most * 2).map(|_| true);
    for (n, goes) in turns.chain((had..most).map(|_| false)).enumerate() {
        let put_away = make(&maker, &window.xdg);
        if goes {
            put_away();
        }
        if n % 64 == 63 {
            local.roundtrip(&mut run);
        }
    }
    local.roundtrip(&mut run);

    drop(make(&maker, &window.xdg));
    disconnected(&mut run, &local, &log, most, what);
    other.another(&mut run, "other");
    other.roundtrip(&mut run);
    run.stop();
}

/// `local` is disconnected for its request past `most` of `what`: the reason recorded is
/// `wl_display.no_memory`.
fn disconnected(run: &mut Running, local: &Local, log: &Errors, most: usize, what: &str) {
    let id = local.id.clone().expect("an id");
    let clients = run.state.display_handle.backend_handle();
    local.connection.flush().expect("flush");
    let started = Instant::now();
    while clients.get_client_data(id.clone()).is_ok() {
        assert!(started.elapsed() < TIMEOUT, "still connected");
        run.event_loop
            .dispatch(Some(Duration::from_millis(5)), &mut run.state)
            .expect("dispatch");
    }
    let reason = format!("Protocol error 2 on object wl_display@1: more than {most} {what}");
    assert!(log.text().contains(&reason), "{reason}");
}

/// A client has at most `CLIENT_SURFACES` windows and layer surfaces at a time, each counted until
/// it goes itself, before its surface or after it, and leaves nothing behind.
#[test]
fn a_client_past_its_bound_of_windows_and_layer_surfaces_is_disconnected() {
    use crate::state::ClientState;
    use std::sync::atomic::Ordering;
    use zwlr_layer_shell_v1::Layer;
    let log = Errors::default();
    let _capture = debug_capture(&log);
    let mut run = Running::start(None);
    let output = output_at(&run, 0);
    let layers = || smithay::desktop::layer_map_for_output(&output).len();
    for on_layer in [false, true] {
        let mut local = Local::connect(&mut run, None);
        let maker = Maker::new(&local);
        let shell: zwlr_layer_shell_v1::ZwlrLayerShellV1 = local.bind(4);
        let id = local.id.clone().expect("an id");
        let clients = run.state.display_handle.backend_handle();
        let data = clients.get_client_data(id).expect("a client");
        let shells = &data.downcast_ref::<ClientState>().expect("its data").shells;
        // Its surface goes at once; the window or the layer surface when told to.
        let make = || -> Box<dyn FnOnce()> {
            let surface = maker.compositor.create_surface(&maker.qh, ());
            if on_layer {
                let name = "kept".into();
                let layer =
                    shell.get_layer_surface(&surface, None, Layer::Top, name, &maker.qh, ());
                surface.destroy();
                Box::new(move || layer.destroy())
            } else {
                let xdg = maker.wm_base.get_xdg_surface(&surface, &maker.qh, ());
                let toplevel = xdg.get_toplevel(&maker.qh, ());
                surface.destroy();
                Box::new(move || toplevel.destroy())
            }
        };
        let (windows, mapped) = (run.state.space.elements().count(), layers());
        let kept: Vec<_> = (0..8).map(|_| make()).collect();
        local.roundtrip(&mut run);
        assert_eq!(shells.load(Ordering::Relaxed), 8);
        for put_away in kept {
            put_away();
        }
        local.roundtrip(&mut run);
        assert_eq!(shells.load(Ordering::Relaxed), 0);
        assert_eq!(run.state.space.elements().count(), windows);
        assert_eq!(layers(), mapped);

        // As with all but one of them there.
        shells.store(CLIENT_SURFACES - 1, Ordering::Relaxed);
        drop(make());
        local.roundtrip(&mut run);
        drop(make());
        let what = "windows and layer surfaces";
        disconnected(&mut run, &local, &log, CLIENT_SURFACES, what);
        assert_eq!(run.state.space.elements().count(), windows);
        assert_eq!(layers(), mapped);
    }
    Local::connect(&mut run, None).roundtrip(&mut run);
    run.stop();
}

/// An input method has at most `CLIENT_POPUPS` popups at a time, their surfaces there or not.
#[test]
fn an_input_method_past_its_bound_of_popups_is_disconnected() {
    let log = Errors::default();
    let _capture = debug_capture(&log);
    let mut run = Running::start(None);
    let (_window, _field, mut ime, method) = composing(&mut run);
    let (surface, first) = method.popup(&mut ime, &mut run);
    surface.destroy();
    first.send("destroy", Vec::new());
    for _ in 0..CLIENT_POPUPS {
        let (surface, _popup) = method.popup(&mut ime, &mut run);
        surface.destroy();
    }
    ime.roundtrip(&mut run);
    let compositor: wl_compositor::WlCompositor = ime.bind(4);
    let surface = compositor.create_surface(&ime.queue.handle(), ());
    method.method.create(
        "get_input_popup_surface",
        vec![
            Argument::NewId(ObjectId::null()),
            Argument::Object(surface.id()),
        ],
        &ZWP_INPUT_POPUP_SURFACE_V2_INTERFACE,
    );
    let what = "popups of the input method";
    disconnected(&mut run, &ime, &log, CLIENT_POPUPS, what);
    Local::connect(&mut run, None).roundtrip(&mut run);
    run.stop();
}

/// A client has at most `CLIENT_SURFACES` surfaces at a time.
#[test]
fn a_client_past_its_bound_of_surfaces_is_disconnected() {
    keeps_at_most(CLIENT_SURFACES, "surfaces", 1, |maker, _| {
        let surface = maker.compositor.create_surface(&maker.qh, ());
        Box::new(move || surface.destroy())
    });
}

/// A client has at most `CLIENT_POPUPS` popups at a time, whichever of a popup and its surface
/// goes first.
#[test]
fn a_client_past_its_bound_of_popups_is_disconnected() {
    keeps_at_most(CLIENT_POPUPS, "popups", 0, |maker, window| {
        let tied = maker.bare();
        let popup = maker.popup(&tied, Some(window));
        let surface_first = popup.id().protocol_id() % 2 == 0;
        Box::new(move || {
            if surface_first {
                tied.surface.destroy();
            }
            popup.destroy();
            tied.xdg.destroy();
            if !surface_first {
                tied.surface.destroy();
            }
        })
    });
}

/// A window that imports itself is not its own parent.
#[test]
fn a_window_is_not_its_own_imported_parent() {
    answered(|| {
        let mut run = Running::start(None);
        let mut local = Local::connect(&mut run, None);
        let window = local.another(&mut run, "window");
        let qh = local.queue.handle();
        let exporter: zxdg_exporter_v2::ZxdgExporterV2 = local.bind(1);
        let _exported = exporter.export_toplevel(&window.surface, &qh, ());
        local.pump(&mut run, "a handle", |client, _| {
            client.devices.handle.is_some()
        });
        let handle = local.client.devices.handle.clone().expect("a handle");
        let importer: zxdg_importer_v2::ZxdgImporterV2 = local.bind(1);
        let imported = importer.import_toplevel(handle, &qh, ());
        imported.set_parent_of(&window.surface);
        let error = protocol_error(&mut run, &mut local);
        assert_eq!(error.object_interface, "zxdg_imported_v2");
        assert_eq!(error.code, zxdg_imported_v2::Error::InvalidSurface as u32);
        Local::connect(&mut run, None).roundtrip(&mut run);
        run.stop();
    });
}
