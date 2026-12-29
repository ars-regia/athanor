//! How a client ties a surface to another: a popup placed by its positioner's numbers, a popup's
//! parent and an imported parent. Whatever the numbers and the links, the compositor answers.

use super::devices::protocol_error;
use super::*;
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
            for _ in 0..50 {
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
            assert_eq!(popups_on(&root), 50);
        }
        run.stop();
    });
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

/// A popup's parent is not one of the popups opened on it.
#[test]
fn a_popup_is_not_a_child_of_its_own_popup() {
    refuses_the_parent(|run, local, maker| {
        let window = local.another(run, "parent");
        let [menu, submenu] = [maker.bare(), maker.bare()];
        maker.popup(&menu, Some(&window.xdg));
        maker.popup(&submenu, Some(&menu.xdg));
        maker.popup(&menu, Some(&submenu.xdg));
    });
}

/// The same for a surface whose popup is gone and that is made a popup again.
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
