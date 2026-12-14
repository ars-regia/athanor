//! xdg-foreign (`zxdg_exporter_v2`, `zxdg_importer_v2`, doc_settings.md SL9): a window's
//! handle for another client, [`super::Shell::export_window`], and a dialog parented to another
//! client's window by its handle, [`super::Shell::open_foreign_dialog`], as a portal's dialog
//! sits over the application that asked for it (doc_portal.md PT4). Both are optional: without
//! the exporter no handle is given, and without the importer, or for a handle the compositor
//! does not know, the dialog opens unparented.

use super::{App, Error, Shell, Shown, SurfaceId};
use crate::widget::Ui;
use smithay_client_toolkit::dispatch2::Dispatch2;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::reexports::protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2::{self, ZxdgExportedV2},
    zxdg_exporter_v2::{self, ZxdgExporterV2},
    zxdg_imported_v2,
    zxdg_importer_v2::{self, ZxdgImporterV2},
};
pub(super) use smithay_client_toolkit::reexports::protocols::xdg::foreign::zv2::client::zxdg_imported_v2::ZxdgImportedV2;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, QueueHandle};

/// The longest handle [`super::Shell::open_foreign_dialog`] takes, in bytes: athanor-sulphur's
/// are 32, KWin's and Mutter's UUIDs or shorter.
pub(super) const MAX_HANDLE: usize = 256;

/// Whether `handle` is one the importer is given: 1 to [`MAX_HANDLE`] bytes of printable ASCII,
/// so that no NUL reaches the request's C string and no oversized message ends the connection.
pub(super) fn valid_handle(handle: &str) -> bool {
    (1..=MAX_HANDLE).contains(&handle.len()) && handle.bytes().all(|b| b.is_ascii_graphic())
}

/// The compositor's xdg-foreign globals, each when it offers it.
pub(super) struct Foreign {
    exporter: Option<ZxdgExporterV2>,
    importer: Option<ZxdgImporterV2>,
}

impl Foreign {
    pub(super) fn bind(globals: &GlobalList, qh: &QueueHandle<App>) -> Self {
        Self {
            exporter: globals.bind(qh, 1..=1, ForeignData).ok(),
            importer: globals.bind(qh, 1..=1, ForeignData).ok(),
        }
    }

    /// Exports the toplevel of `surface`, the window `id`: `None` without the exporter.
    pub(super) fn export(
        &self,
        surface: &WlSurface,
        id: SurfaceId,
        qh: &QueueHandle<App>,
    ) -> Option<ZxdgExportedV2> {
        Some(
            self.exporter
                .as_ref()?
                .export_toplevel(surface, qh, Exported(id)),
        )
    }

    /// Imports `handle` and makes it the parent of `surface`, the window `id`, before its first
    /// commit: `None`, and no parent, without the importer.
    pub(super) fn import_parent(
        &self,
        handle: &str,
        surface: &WlSurface,
        id: SurfaceId,
        qh: &QueueHandle<App>,
    ) -> Option<ZxdgImportedV2> {
        let imported = self
            .importer
            .as_ref()?
            .import_toplevel(handle.to_owned(), qh, Imported(id));
        imported.set_parent_of(surface);
        Some(imported)
    }
}

/// A window's export: the handle once the compositor gives it, and the requests of
/// [`super::Shell::export_window`] waiting for it.
pub(super) struct Export {
    pub(super) exported: ZxdgExportedV2,
    pub(super) handle: Option<String>,
    pub(super) waiting: Vec<u64>,
}

impl Shell {
    /// Opens `ui` as a dialog over another client's window, the one whose xdg-foreign `handle`
    /// that client exported, as a portal opens its dialog over the application that asked
    /// (doc_portal.md PT4): the handle is imported (`zxdg_importer_v2`) and made the dialog's
    /// parent before its first commit, and the dialog is modal to it through `xdg_wm_dialog_v1`
    /// when `modal` and the compositor offers it. Its root reads as a dialog, its title bar has
    /// only Close, and Escape, its Close button and the compositor's request to close it reach
    /// the application as [`crate::Event::Window`] with [`crate::WindowButton::Close`]. Without
    /// the importer, or for a handle the compositor does not know, it opens without a parent;
    /// when the compositor ends the parent, it stays open without one
    /// ([`super::Application::unparented`]).
    /// A handle that is empty, longer than 256 bytes or holds a byte that is not printable
    /// ASCII is refused, and nothing opens. It is drawn at its first configure.
    pub fn open_foreign_dialog(
        &mut self,
        handle: &str,
        mut ui: Ui,
        modal: bool,
    ) -> Result<SurfaceId, Error> {
        if !valid_handle(handle) {
            return Err(format!(
                "a foreign parent's handle of {} bytes, not 1 to {} of printable ASCII",
                handle.len(),
                MAX_HANDLE
            )
            .into());
        }
        ui.set_dialog();
        let (wl, fractional) = self.new_surface();
        let window = self.window(wl, &ui, "")?;
        // Before the first commit, so that the compositor places the dialog over its parent;
        // under the id `adopt` gives the surface next.
        let id = SurfaceId(self.next);
        let import = self
            .foreign
            .import_parent(handle, window.wl_surface(), id, &self.qh);
        let adopted = match self.adopt(ui, Shown::Window(window), fractional, None, (false, false))
        {
            Ok(adopted) => adopted,
            Err(error) => {
                if let Some(import) = import {
                    import.destroy();
                }
                return Err(error);
            }
        };
        self.dialogs.opened_foreign(adopted);
        if let Some(surface) = self.surfaces.iter_mut().find(|s| s.id == adopted) {
            surface.import = import;
            if let (true, Shown::Window(window)) = (modal, &surface.shown) {
                surface.modal = self.dialogs.set_modal(window.xdg_toplevel(), &self.qh);
            }
        }
        Ok(adopted)
    }

    /// Exports the window `surface` for another client (`zxdg_exporter_v2`): the handle comes to
    /// [`super::Application::exported`] with the number this returns, once the compositor gives
    /// it. A window exported already answers with the handle it has, which stays valid until the
    /// window closes. `None` without the global, or when `surface` is not an open window.
    pub fn export_window(&mut self, surface: SurfaceId) -> Option<u64> {
        let qh = self.qh.clone();
        let request = self.next_export;
        let open = self.surfaces.iter_mut().find(|s| s.id == surface)?;
        let Shown::Window(window) = &open.shown else {
            return None;
        };
        let export = match &mut open.export {
            Some(export) => export,
            None => open.export.insert(Export {
                exported: self.foreign.export(window.wl_surface(), surface, &qh)?,
                handle: None,
                waiting: Vec::new(),
            }),
        };
        match &export.handle {
            Some(handle) => self.handles.push((request, handle.clone())),
            None => export.waiting.push(request),
        }
        self.next_export = request.saturating_add(1);
        Some(request)
    }

    /// The compositor gave the handle of window `id`'s export: each request waiting for it is
    /// answered at the next turn.
    fn handle_given(&mut self, id: SurfaceId, handle: String) {
        let Some(export) = self
            .surfaces
            .iter_mut()
            .find(|s| s.id == id)
            .and_then(|s| s.export.as_mut())
        else {
            return;
        };
        for request in export.waiting.drain(..) {
            self.handles.push((request, handle.clone()));
        }
        export.handle = Some(handle);
    }

    /// The compositor ended the imported parent of dialog `id`: the import is destroyed and the
    /// dialog stays open. Whether `id` had one.
    fn unparent(&mut self, id: SurfaceId) -> bool {
        let import = self.get_mut(id).and_then(|surface| surface.import.take());
        import.map(|import| import.destroy()).is_some()
    }
}

impl App {
    /// Hands [`super::Application::exported`] the handles the compositor gave since the last
    /// turn, and those a window exported already answered with.
    pub(super) fn deliver_handles(&mut self) {
        for (request, handle) in std::mem::take(&mut self.shell.handles) {
            self.application.exported(&mut self.shell, request, handle);
        }
    }
}

/// The user data of the globals, which send no events.
struct ForeignData;

impl Dispatch2<ZxdgExporterV2, App> for ForeignData {
    fn event(
        &self,
        _: &mut App,
        _: &ZxdgExporterV2,
        _: zxdg_exporter_v2::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<ZxdgImporterV2, App> for ForeignData {
    fn event(
        &self,
        _: &mut App,
        _: &ZxdgImporterV2,
        _: zxdg_importer_v2::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

/// The user data of a window's `zxdg_exported_v2`: the window.
struct Exported(SurfaceId);

impl Dispatch2<ZxdgExportedV2, App> for Exported {
    fn event(
        &self,
        app: &mut App,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        let zxdg_exported_v2::Event::Handle { handle } = event else {
            return;
        };
        app.shell.handle_given(self.0, handle);
    }
}

/// The user data of a dialog's `zxdg_imported_v2`: the dialog.
struct Imported(SurfaceId);

impl Dispatch2<ZxdgImportedV2, App> for Imported {
    fn event(
        &self,
        app: &mut App,
        _: &ZxdgImportedV2,
        event: zxdg_imported_v2::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let zxdg_imported_v2::Event::Destroyed = event {
            if app.shell.unparent(self.0) {
                app.application.unparented(&mut app.shell, self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{compositor, word, Request};
    use super::super::*;
    use super::{valid_handle, MAX_HANDLE};
    use std::os::unix::net::UnixStream;

    #[test]
    fn an_empty_overlong_or_non_ascii_handle_is_refused() {
        assert!(!valid_handle(""));
        assert!(!valid_handle(&"a".repeat(MAX_HANDLE + 1)));
        assert!(valid_handle(&"a".repeat(MAX_HANDLE)));
        for refused in ["a\0b", "a\nb", "a b", "caf\u{e9}", "\u{7f}"] {
            assert!(!valid_handle(refused), "{refused:?}");
        }
        assert!(valid_handle("0123456789abcdef0123456789abcdef"));
        assert!(valid_handle("{3f2504e0-4f89-11d3-9a0c-0305e82c3301}"));
    }

    /// What a [`Parented`] application was handed: `exported <request> <handle>` and
    /// `unparented`, in order.
    type Seen = std::rc::Rc<std::cell::RefCell<Vec<String>>>;

    /// An application that records the handles of its exports and the dialogs unparented.
    struct Parented(Seen);

    impl Application for Parented {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, event: Event) {
            if event == Event::Window(WindowButton::Close) {
                self.0.borrow_mut().push("close".into());
            }
        }

        fn exported(&mut self, _: &mut Shell, request: u64, handle: String) {
            self.0
                .borrow_mut()
                .push(format!("exported {request} {handle}"));
        }

        fn unparented(&mut self, _: &mut Shell, _: SurfaceId) {
            self.0.borrow_mut().push("unparented".into());
        }
    }

    /// A window's globals, and xdg-foreign's.
    const FOREIGN: &[(&str, u32)] = &[
        ("wl_compositor", 4),
        ("wl_shm", 1),
        ("xdg_wm_base", 1),
        ("zxdg_exporter_v2", 1),
        ("zxdg_importer_v2", 1),
    ];

    /// What [`parented_on`] reads: what the application was handed, the requests, and the
    /// surfaces still open.
    type Outcome = (Vec<String>, Vec<Request>, Vec<SurfaceId>);

    /// Runs `act` on the driver's state and its queue, on a [`compositor`] that offers `offered`,
    /// with a [`Parented`] application; then reads what the compositor sent, and hands the
    /// handles over as a turn does: an [`Outcome`].
    fn parented_on(
        offered: &'static [(&'static str, u32)],
        act: impl FnOnce(&mut App) -> Result<(), Error>,
    ) -> Result<Outcome, Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let seen = Seen::default();
        let mut app = new_app(
            Box::new(Parented(std::rc::Rc::clone(&seen))),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        act(&mut app)?;
        queue.roundtrip(&mut app)?;
        app.deliver_handles();
        let open = app.shell.surfaces.iter().map(|s| s.id).collect();
        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        let requests = thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok((seen.take(), requests, open))
    }

    /// The id the client bound `interface` with, from its wl_registry.bind, if it did.
    fn bound(requests: &[Request], interface: &str) -> Option<u32> {
        let name = format!("{interface}\0");
        requests
            .iter()
            .find(|(object, opcode, args)| {
                *object == 2 && *opcode == 0 && args.get(8..8 + name.len()) == Some(name.as_bytes())
            })
            .and_then(|(_, _, args)| word(args, args.len().checked_sub(4)?))
    }

    fn dialog() -> Ui {
        Ui::new("Allow?", Theme::default(), false)
    }

    /// SL9: without zxdg_importer_v2 a foreign dialog still opens, as a window without a parent.
    #[test]
    fn a_missing_importer_opens_an_unparented_window() -> Result<(), Error> {
        let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 1)];
        let (seen, requests, _) = parented_on(offered, |app| {
            let id = app
                .shell
                .open_foreign_dialog("0123456789abcdef", dialog(), true)?;
            let surface = app.shell.surfaces.iter().find(|s| s.id == id);
            assert!(
                surface.is_some_and(|s| s.import.is_none()),
                "open, without a parent"
            );
            Ok(())
        })?;
        assert!(seen.is_empty());
        assert_eq!(bound(&requests, "zxdg_importer_v2"), None);
        Ok(())
    }

    /// SL9: the dialog imports its parent and sets it before its first commit; when the
    /// compositor ends the import, the import is destroyed, the application is told, and the
    /// dialog stays open.
    #[test]
    fn a_destroyed_import_unparents_and_keeps_the_dialog() -> Result<(), Error> {
        let mut opened = None;
        let (seen, requests, open) = parented_on(FOREIGN, |app| {
            opened = Some(
                app.shell
                    .open_foreign_dialog("handle-of-another", dialog(), true)?,
            );
            Ok(())
        })?;
        assert_eq!(seen, ["unparented"]);
        let importer = bound(&requests, "zxdg_importer_v2").ok_or("the importer bound")?;
        let import = requests
            .iter()
            .find(|(object, opcode, _)| *object == importer && *opcode == 1)
            .ok_or("an import")?;
        assert_eq!(
            import.2.get(8..26),
            Some(&b"handle-of-another\0"[..]),
            "the handle"
        );
        let imported = word(&import.2, 0).ok_or("its id")?;
        let at = |object: u32, opcode: u16| {
            requests
                .iter()
                .position(|(o, op, _)| *o == object && *op == opcode)
        };
        // set_parent_of, then destroy once the compositor ended it.
        let parent = at(imported, 1).ok_or("set_parent_of")?;
        let destroyed = at(imported, 0).ok_or("destroyed")?;
        assert!(parent < destroyed);
        assert_eq!(
            open,
            opened.into_iter().collect::<Vec<_>>(),
            "the dialog stays open"
        );
        Ok(())
    }

    /// SL9: a foreign dialog's Close, its button or the compositor's request, reaches the
    /// application as a dialog's does and leaves the run going, under the default
    /// `close_ends_run`: a portal backend's run outlives the dialogs it opens.
    #[test]
    fn a_foreign_dialogs_close_reaches_the_application_and_the_run_goes_on() -> Result<(), Error> {
        let (seen, _, _) = parented_on(FOREIGN, |app| {
            let id = app
                .shell
                .open_foreign_dialog("handle-of-another", dialog(), true)?;
            assert!(matches!(
                app.shell.dialogs.close_request(id),
                dialog::CloseRequest::Dialog
            ));
            app.update(id, Some(Event::Window(WindowButton::Close)));
            assert!(!app.shell.exit, "the run goes on");
            Ok(())
        })?;
        assert_eq!(seen, ["close", "unparented"]);
        Ok(())
    }

    /// An application that exports its window, and, once the handle came, exports it again
    /// from a turn: the second answer, cached, comes without another event.
    struct Twice {
        seen: Seen,
        window: Option<SurfaceId>,
    }

    impl Application for Twice {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}

        fn turn(&mut self, shell: &mut Shell) {
            let Some(window) = self.window else {
                match shell.open_window(dialog(), "parent") {
                    Ok(id) => {
                        self.window = Some(id);
                        shell.export_window(id);
                    }
                    Err(error) => shell.fail(error),
                }
                return;
            };
            if self.seen.borrow().len() == 1 {
                self.seen.borrow_mut().push("asked again".into());
                shell.export_window(window);
            }
        }

        fn exported(&mut self, shell: &mut Shell, request: u64, handle: String) {
            self.seen
                .borrow_mut()
                .push(format!("exported {request} {handle}"));
            if request == 1 {
                shell.quit();
            }
        }
    }

    /// SL9, D-2: a second export of a window, asked for from a turn, is answered at the next
    /// turn of the run's loop, which does not wait for an event first; a timer five seconds
    /// away is the only other event, and it must not be what ends the run.
    #[test]
    fn a_second_export_from_a_turn_is_answered_without_waiting_for_an_event() -> Result<(), Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, FOREIGN);
        let conn = Connection::from_socket(client)?;
        let (globals, queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        WaylandSource::new(conn.clone(), queue)
            .insert(event_loop.handle())
            .map_err(|e| e.error.to_string())?;
        let seen = Seen::default();
        let timed_out = std::rc::Rc::clone(&seen);
        event_loop
            .handle()
            .insert_source(
                Timer::from_duration(Duration::from_secs(5)),
                move |_, _, app: &mut App| {
                    timed_out.borrow_mut().push("timed out".into());
                    app.shell.quit();
                    TimeoutAction::Drop
                },
            )
            .map_err(|e| e.error.to_string())?;
        let (actions, receiver) = channel::channel();
        let app = new_app(
            Box::new(Twice {
                seen: std::rc::Rc::clone(&seen),
                window: None,
            }),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        run_turns(app, event_loop, &conn)?;
        drop((receiver, qh, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        assert_eq!(
            seen.take(),
            ["exported 0 handle-0", "asked again", "exported 1 handle-0"]
        );
        Ok(())
    }

    /// SL9: a handle that is empty, too long or not printable ASCII opens nothing.
    #[test]
    fn a_refused_handle_opens_nothing() -> Result<(), Error> {
        let (seen, requests, _) = parented_on(FOREIGN, |app| {
            for handle in ["", "a\0b", &"a".repeat(257)] {
                assert!(app
                    .shell
                    .open_foreign_dialog(handle, dialog(), false)
                    .is_err());
            }
            assert!(app.shell.surfaces.is_empty());
            Ok(())
        })?;
        assert!(seen.is_empty());
        let importer = bound(&requests, "zxdg_importer_v2").ok_or("the importer bound")?;
        assert!(!requests.iter().any(|(object, _, _)| *object == importer));
        Ok(())
    }

    /// SL9: a window's handle comes to the application under its request's number, and a
    /// second request answers with the same handle without exporting again.
    #[test]
    fn an_exported_window_gives_its_handle_once_exported() -> Result<(), Error> {
        let (seen, requests, _) = parented_on(FOREIGN, |app| {
            let id = app.shell.open_window(dialog(), "parent")?;
            assert_eq!(app.shell.export_window(id), Some(0));
            Ok(())
        })?;
        assert_eq!(seen, ["exported 0 handle-0"]);
        let exporter = bound(&requests, "zxdg_exporter_v2").ok_or("the exporter bound")?;
        let exports = |requests: &[Request]| {
            requests
                .iter()
                .filter(|(o, op, _)| *o == exporter && *op == 1)
                .count()
        };
        assert_eq!(exports(&requests), 1);
        let (seen, requests, _) = parented_on(FOREIGN, |app| {
            let id = app.shell.open_window(dialog(), "parent")?;
            app.shell.export_window(id);
            app.shell.export_window(id);
            Ok(())
        })?;
        // Both wait for the one handle.
        assert_eq!(seen, ["exported 0 handle-0", "exported 1 handle-0"]);
        assert_eq!(exports(&requests), 1);
        Ok(())
    }

    /// SL9: without zxdg_exporter_v2 no handle is asked for.
    #[test]
    fn export_without_the_global_is_none() -> Result<(), Error> {
        let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 1)];
        let (seen, _, _) = parented_on(offered, |app| {
            let id = app.shell.open_window(dialog(), "parent")?;
            assert_eq!(app.shell.export_window(id), None);
            Ok(())
        })?;
        assert!(seen.is_empty());
        Ok(())
    }

    /// SL9: a surface that is not an open window has no handle: one never opened, or closed.
    #[test]
    fn export_of_a_surface_that_is_not_an_open_window_is_none() -> Result<(), Error> {
        let (seen, _, _) = parented_on(FOREIGN, |app| {
            assert_eq!(app.shell.export_window(SurfaceId(7)), None);
            let id = app.shell.open_window(dialog(), "parent")?;
            app.shell.close(id);
            assert_eq!(app.shell.export_window(id), None);
            Ok(())
        })?;
        assert!(seen.is_empty());
        Ok(())
    }
}
