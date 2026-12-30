//! The fixture's tests of a dialog with a parent (`follow_parent`): a toplevel whose parent is
//! set through xdg-foreign or `xdg_toplevel.set_parent` is stacked above the parent, and takes
//! the keyboard when the parent's client holds it. A click on a parent with a modal dialog of
//! xdg-dialog-v1 gives the keyboard to the dialog (decision 33, `focus_clicked`).

use super::*;
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1, xdg_wm_dialog_v1};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2,
};

delegate_noop!(Client: xdg_wm_dialog_v1::XdgWmDialogV1);
delegate_noop!(Client: xdg_dialog_v1::XdgDialogV1);

/// A toplevel of `Local::create`.
pub(super) struct Created {
    pub(super) surface: wl_surface::WlSurface,
    pub(super) toplevel: xdg_toplevel::XdgToplevel,
    _xdg: xdg_surface::XdgSurface,
}

impl Local {
    /// A toplevel with its first configure acknowledged and no buffer yet, so that a parent can
    /// be set before the compositor places it.
    pub(super) fn create(&mut self, run: &mut Running) -> Created {
        let compositor: wl_compositor::WlCompositor = self.bind(4);
        let wm_base: xdg_wm_base::XdgWmBase = self.bind(1);
        let qh = self.queue.handle();
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg.get_toplevel(&qh, ());
        surface.commit();
        let serial = self.first_configure(run, &xdg);
        self.client.configure = None;
        xdg.ack_configure(serial);
        Created {
            surface,
            toplevel,
            _xdg: xdg,
        }
    }

    /// Draws the first buffer of `created`: `place` decides its place and focus.
    pub(super) fn map(&mut self, run: &mut Running, created: &Created) -> smithay::desktop::Window {
        let shm: wl_shm::WlShm = self.bind(1);
        let (buffer, _) = self.buffer(&shm, WIDTH, HEIGHT, [0, 0, 0, 255]);
        created.surface.attach(Some(&buffer), 0, 0);
        created.surface.commit();
        self.roundtrip(run);
        self.client.configure = None;
        self.server_window(run, &created.surface)
    }

    /// The handle of the exported toplevel `surface`.
    pub(super) fn export(&mut self, run: &mut Running, surface: &wl_surface::WlSurface) -> String {
        let exporter: zxdg_exporter_v2::ZxdgExporterV2 = self.bind(1);
        self.client.devices.handle = None;
        let _exported = exporter.export_toplevel(surface, &self.queue.handle(), ());
        self.pump(run, "a handle", |client, _| client.devices.handle.is_some());
        self.client.devices.handle.clone().expect("a handle")
    }

    /// Makes the exported toplevel `handle` the parent of `child`.
    pub(super) fn import_parent(
        &mut self,
        run: &mut Running,
        handle: String,
        child: &wl_surface::WlSurface,
    ) -> zxdg_imported_v2::ZxdgImportedV2 {
        let importer: zxdg_importer_v2::ZxdgImporterV2 = self.bind(1);
        let imported = importer.import_toplevel(handle, &self.queue.handle(), ());
        imported.set_parent_of(child);
        self.roundtrip(run);
        imported
    }
}

/// The place of `window` in the stack, from the bottom.
fn level(run: &Running, window: &smithay::desktop::Window) -> usize {
    stack(run)
        .iter()
        .position(|kept| kept == window)
        .expect("in the stack")
}

/// A client with a window that holds the keyboard, that window and its surface, and a second
/// client with no window.
fn scene(
    run: &mut Running,
) -> (
    Local,
    xdg_toplevel::XdgToplevel,
    wl_surface::WlSurface,
    smithay::desktop::Window,
    Local,
) {
    let mut owner = Local::connect(run, None);
    let toplevel = owner.toplevel(run);
    let surface = owner.window.as_ref().expect("the window").0.clone();
    let parent = owner.server_window(run, &surface);
    assert!(keyboard_on(run, &parent), "the parent holds the keyboard");
    let dialog = Local::connect(run, None);
    (owner, toplevel, surface, parent, dialog)
}

/// A parent imported before the dialog is placed: the dialog is above it and has the keyboard.
#[test]
fn a_dialog_parented_through_xdg_foreign_takes_the_keyboard_of_its_parent() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert!(keyboard_on(&run, &window), "the dialog has the keyboard");
    assert!(
        level(&run, &window) > level(&run, &parent),
        "above the parent"
    );
    run.stop();
}

/// A parent imported after the dialog is placed stacks it above the parent and never gives it the
/// keyboard, however often the client imports the handle again: only `place` grants it.
#[test]
fn a_reparent_stacks_a_placed_dialog_and_never_gives_it_the_keyboard() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let window = dialog.map(&mut run, &created);
    assert!(!keyboard_on(&run, &window), "no parent, no keyboard");
    assert!(
        level(&run, &window) < level(&run, &parent),
        "beneath the parent"
    );
    for round in 0..3 {
        let imported = dialog.import_parent(&mut run, handle.clone(), &created.surface);
        assert!(
            keyboard_on(&run, &parent),
            "the parent keeps the keyboard, round {round}"
        );
        assert!(
            level(&run, &window) > level(&run, &parent),
            "above the parent"
        );
        // The user clicks the parent again; the client takes the parent off and sets it anew.
        run.state.focus(&parent);
        imported.destroy();
        dialog.roundtrip(&mut run);
        assert!(
            keyboard_on(&run, &parent),
            "still the parent's, round {round}"
        );
    }
    run.stop();
}

/// A window without a parent keeps the rule: mapping does not take the keyboard from another client.
#[test]
fn a_window_without_a_parent_stays_beneath() {
    let mut run = Running::start(None);
    let (_owner, _toplevel, _surface, parent, mut dialog) = scene(&mut run);
    let created = dialog.create(&mut run);
    let window = dialog.map(&mut run, &created);
    assert!(keyboard_on(&run, &parent), "the parent keeps the keyboard");
    assert!(
        level(&run, &window) < level(&run, &parent),
        "beneath the parent"
    );
    run.stop();
}

/// The parent's client does not hold the keyboard: the dialog is just above the parent, under
/// the window that holds the keyboard, and has no keyboard.
#[test]
fn a_dialog_does_not_take_a_keyboard_the_parents_client_does_not_hold() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let (_typing, typed) = focused_window(&mut run);
    assert!(
        keyboard_on(&run, &typed),
        "another client holds the keyboard"
    );
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert!(keyboard_on(&run, &typed), "the keyboard stays");
    assert!(
        level(&run, &parent) < level(&run, &window) && level(&run, &window) < level(&run, &typed),
        "just above the parent, under the window typed into"
    );
    run.stop();
}

/// `xdg_toplevel.set_parent` stacks the same way: just above the parent, and no keyboard that
/// the parent's client does not hold.
#[test]
fn a_native_child_is_above_its_parent() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _dialog) = scene(&mut run);
    let (_typing, typed) = focused_window(&mut run);
    let created = owner.create(&mut run);
    created.toplevel.set_parent(Some(&toplevel));
    let window = owner.map(&mut run, &created);
    assert!(keyboard_on(&run, &typed), "the keyboard stays");
    assert!(
        level(&run, &parent) < level(&run, &window) && level(&run, &window) < level(&run, &typed),
        "just above the parent, under the window typed into"
    );
    run.stop();
}

/// A parent that is minimised is not shown: its client holds the keyboard through another
/// window, and the dialog neither takes it nor leaves the bottom.
#[test]
fn a_dialog_of_a_minimised_parent_takes_nothing() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let other = owner.another(&mut run, "other");
    let other = owner.server_window(&run, &other.surface);
    assert!(
        keyboard_on(&run, &other),
        "the client's other window has the keyboard"
    );
    assert!(run.state.minimise(&parent), "minimised");
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert!(keyboard_on(&run, &other), "the keyboard stays");
    assert_eq!(level(&run, &window), 0, "beneath everything");
    run.stop();
}

/// The keyboard on another window of the parent's client is not the parent's: a handle for one
/// window does not take it from a prompt of the same client.
#[test]
fn a_dialog_does_not_take_the_keyboard_from_another_window_of_the_parents_client() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let prompt = owner.another(&mut run, "prompt");
    let prompt = owner.server_window(&run, &prompt.surface);
    assert!(keyboard_on(&run, &prompt), "the prompt has the keyboard");
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert!(
        keyboard_on(&run, &prompt),
        "the keyboard stays on the prompt"
    );
    assert!(
        level(&run, &window) > level(&run, &parent),
        "above its parent"
    );
    run.stop();
}

/// A window with a parent that has no size at a commit is not placed, so it takes no keyboard
/// then; its first sized commit places it, and the parent's keyboard is still there to take.
#[test]
fn a_window_with_a_parent_and_no_size_is_not_placed() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    created.surface.attach(None, 0, 0);
    created.surface.commit();
    dialog.roundtrip(&mut run);
    let window = dialog.server_window(&run, &created.surface);
    assert!(keyboard_on(&run, &parent), "the parent keeps the keyboard");
    assert!(
        !keyboard_on(&run, &window),
        "no size, not placed, no keyboard"
    );
    let window = dialog.map(&mut run, &created);
    assert!(
        keyboard_on(&run, &window),
        "placed at its first sized commit"
    );
    run.stop();
}

/// A long chain of dialogs, each the parent of the next, is stacked in order above the parent and
/// under the window typed into, and focusing the first raises them all in order.
#[test]
fn a_long_chain_of_dialogs_is_stacked_in_order() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _dialog) = scene(&mut run);
    let (_typing, typed) = focused_window(&mut run);
    let mut chain = vec![parent.clone()];
    let mut parents = vec![toplevel];
    for _ in 0..40 {
        let created = owner.create(&mut run);
        created.toplevel.set_parent(parents.last());
        chain.push(owner.map(&mut run, &created));
        parents.push(created.toplevel);
    }
    let levels: Vec<usize> = chain.iter().map(|window| level(&run, window)).collect();
    assert!(
        levels.windows(2).all(|pair| pair[0] < pair[1]),
        "in order above the parent"
    );
    assert!(
        level(&run, &chain[40]) < level(&run, &typed),
        "under the window typed into"
    );
    run.state.focus(&parent);
    let levels: Vec<usize> = chain.iter().map(|window| level(&run, window)).collect();
    assert!(
        levels.windows(2).all(|pair| pair[0] < pair[1]),
        "still in order"
    );
    assert!(
        level(&run, &typed) < levels[0],
        "all above the window typed into"
    );
    run.stop();
}

/// A newer dialog of a parent is above the older ones, not beneath them.
#[test]
fn a_newer_dialog_is_above_the_older_dialogs_of_its_parent() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let (_typing, typed) = focused_window(&mut run);
    let handle = owner.export(&mut run, &surface);
    let first = dialog.create(&mut run);
    let _one = dialog.import_parent(&mut run, handle.clone(), &first.surface);
    let first = dialog.map(&mut run, &first);
    let second = dialog.create(&mut run);
    let _two = dialog.import_parent(&mut run, handle, &second.surface);
    let second = dialog.map(&mut run, &second);
    assert!(
        level(&run, &parent) < level(&run, &first)
            && level(&run, &first) < level(&run, &second)
            && level(&run, &second) < level(&run, &typed),
        "parent, older dialog, newer dialog, then the window typed into"
    );
    run.stop();
}

/// Raising a window raises its dialogs with it.
#[test]
fn raising_a_window_keeps_its_dialogs_above_it() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let (_typing, typed) = focused_window(&mut run);
    let handle = owner.export(&mut run, &surface);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert!(
        level(&run, &window) < level(&run, &typed),
        "under the window typed into"
    );
    run.state.focus(&parent);
    assert!(
        level(&run, &typed) < level(&run, &parent) && level(&run, &parent) < level(&run, &window),
        "the parent is on top with its dialog above it"
    );
    run.stop();
}

/// A native parent whose surface holds the keyboard gives it to the child.
#[test]
fn a_native_child_takes_the_keyboard_of_its_parent() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _dialog) = scene(&mut run);
    let created = owner.create(&mut run);
    created.toplevel.set_parent(Some(&toplevel));
    let window = owner.map(&mut run, &created);
    assert!(keyboard_on(&run, &window), "the child has the keyboard");
    assert!(
        level(&run, &window) > level(&run, &parent),
        "above the parent"
    );
    run.stop();
}

/// A parent on an inactive workspace: the dialog follows it there, hidden, with no keyboard.
#[test]
fn a_dialog_follows_a_parent_on_an_inactive_workspace() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let handle = owner.export(&mut run, &surface);
    let list = workspaces_of(&run, 0);
    assert!(
        run.state.move_window_to(&parent, list[1]),
        "the parent leaves"
    );
    assert!(run.state.is_parked(&parent), "hidden");
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert_eq!(
        run.state.workspace_of(&window),
        Some(list[1]),
        "on the parent's workspace"
    );
    assert!(run.state.is_parked(&window), "hidden with it");
    assert!(!keyboard_on(&run, &window), "no keyboard");
    run.stop();
}

/// A parent on the second output: the dialog is placed there.
#[test]
fn a_dialog_follows_a_parent_on_another_output() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let handle = owner.export(&mut run, &surface);
    let there = workspaces_of(&run, 1)[0];
    assert!(run.state.move_window_to(&parent, there), "the parent moves");
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert_eq!(
        run.state.workspace_of(&window),
        Some(there),
        "on the parent's workspace"
    );
    assert_eq!(
        run.state.output_of_workspace(there),
        Some(output_at(&run, 1)),
        "on the second output"
    );
    run.stop();
}

/// A handle whose exported toplevel is gone sets no parent.
#[test]
fn a_revoked_handle_sets_no_parent() {
    let mut run = Running::start(None);
    let (mut owner, _toplevel, surface, parent, mut dialog) = scene(&mut run);
    let exporter: zxdg_exporter_v2::ZxdgExporterV2 = owner.bind(1);
    let exported = exporter.export_toplevel(&surface, &owner.queue.handle(), ());
    owner.pump(&mut run, "a handle", |client, _| {
        client.devices.handle.is_some()
    });
    let handle = owner.client.devices.handle.clone().expect("a handle");
    exported.destroy();
    owner.roundtrip(&mut run);
    let created = dialog.create(&mut run);
    let _imported = dialog.import_parent(&mut run, handle, &created.surface);
    let window = dialog.map(&mut run, &created);
    assert_eq!(
        window.toplevel().and_then(|t| t.parent()),
        None,
        "no parent"
    );
    assert!(keyboard_on(&run, &parent), "the parent keeps the keyboard");
    assert!(level(&run, &window) < level(&run, &parent), "beneath it");
    run.stop();
}

/// A child of `parent`, with the dialog object of xdg-dialog-v1, modal when `modal`.
pub(super) fn dialog_of(
    run: &mut Running,
    owner: &mut Local,
    parent: &xdg_toplevel::XdgToplevel,
    modal: bool,
) -> (
    Created,
    xdg_dialog_v1::XdgDialogV1,
    smithay::desktop::Window,
) {
    let dialogs: xdg_wm_dialog_v1::XdgWmDialogV1 = owner.bind(1);
    let created = owner.create(run);
    created.toplevel.set_parent(Some(parent));
    let dialog = dialogs.get_xdg_dialog(&created.toplevel, &owner.queue.handle(), ());
    if modal {
        dialog.set_modal();
    }
    let window = owner.map(run, &created);
    (created, dialog, window)
}

/// Puts the parent, its dialog and the window typed into apart, the dialog over part of the
/// parent, so that a click can land on the parent alone; the point it lands on.
fn apart(
    run: &mut Running,
    parent: &smithay::desktop::Window,
    dialog: &smithay::desktop::Window,
    typed: &smithay::desktop::Window,
) -> Point<f64, Logical> {
    run.state.space.relocate_element(parent, (100, 300));
    run.state.space.relocate_element(dialog, (200, 350));
    run.state.space.relocate_element(typed, (700, 300));
    let at = Point::from((110.0, 310.0));
    let parent_surface = parent.toplevel().map(|t| t.wl_surface().clone());
    assert_eq!(
        run.state.surface_under(at).map(|(surface, _)| surface),
        parent_surface,
        "the point is on the parent"
    );
    at
}

/// A click on the parent of a modal dialog raises the parent with the dialog above it and
/// gives the keyboard to the dialog; a focus of the parent by other means keeps it above.
#[test]
fn a_click_on_the_parent_gives_the_keyboard_to_its_modal_dialog() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _other) = scene(&mut run);
    let (_created, _dialog, window) = dialog_of(&mut run, &mut owner, &toplevel, true);
    let (_typing, typed) = focused_window(&mut run);
    let at = apart(&mut run, &parent, &window, &typed);
    press(&mut run, at);
    release(&mut run);
    assert!(keyboard_on(&run, &window), "the dialog has the keyboard");
    assert!(
        level(&run, &typed) < level(&run, &parent) && level(&run, &parent) < level(&run, &window),
        "the parent is raised, its dialog above it"
    );
    run.state.focus(&typed);
    run.state.focus(&parent);
    assert!(
        level(&run, &parent) < level(&run, &window),
        "still above the parent"
    );
    run.stop();
}

/// A click on the parent of a dialog that is not modal gives the keyboard to the parent, and
/// the dialog stays above it.
#[test]
fn a_click_on_the_parent_of_a_dialog_that_is_not_modal_keeps_the_keyboard() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _other) = scene(&mut run);
    let (_created, _dialog, window) = dialog_of(&mut run, &mut owner, &toplevel, false);
    let (_typing, typed) = focused_window(&mut run);
    let at = apart(&mut run, &parent, &window, &typed);
    press(&mut run, at);
    release(&mut run);
    assert!(keyboard_on(&run, &parent), "the parent has the keyboard");
    assert!(
        level(&run, &parent) < level(&run, &window),
        "the dialog above it"
    );
    run.stop();
}

/// A dialog whose modal hint is taken back is a dialog like any other: the click gives the
/// keyboard to the parent.
#[test]
fn a_dialog_no_longer_modal_leaves_the_keyboard_to_its_parent() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _other) = scene(&mut run);
    let (_created, dialog, window) = dialog_of(&mut run, &mut owner, &toplevel, true);
    dialog.unset_modal();
    owner.roundtrip(&mut run);
    let (_typing, typed) = focused_window(&mut run);
    let at = apart(&mut run, &parent, &window, &typed);
    press(&mut run, at);
    release(&mut run);
    assert!(keyboard_on(&run, &parent), "the parent has the keyboard");
    run.stop();
}

/// A modal dialog of a modal dialog: the click on the first parent gives the keyboard to the
/// last of the chain.
#[test]
fn a_click_goes_down_a_chain_of_modal_dialogs() {
    let mut run = Running::start(None);
    let (mut owner, toplevel, _surface, parent, _other) = scene(&mut run);
    let (first, _one, window) = dialog_of(&mut run, &mut owner, &toplevel, true);
    let (_second, _two, last) = dialog_of(&mut run, &mut owner, &first.toplevel, true);
    let (_typing, typed) = focused_window(&mut run);
    let at = apart(&mut run, &parent, &window, &typed);
    run.state.space.relocate_element(&last, (300, 400));
    press(&mut run, at);
    release(&mut run);
    assert!(keyboard_on(&run, &last), "the last dialog has the keyboard");
    assert!(
        level(&run, &parent) < level(&run, &window) && level(&run, &window) < level(&run, &last),
        "in order above the parent"
    );
    run.stop();
}
