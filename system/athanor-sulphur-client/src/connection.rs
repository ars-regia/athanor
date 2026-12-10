//! The connection: GTK's own `wl_display` (doc_shell.md, P4), or a plain Wayland connection
//! for a surface drawn without GTK, a private event queue on it, and the protocol events
//! turned into our own types.
//!
//! The queue is read from the GLib main loop by a source of its own, libwayland's pattern for
//! a second queue on a shared display. The socket has other readers: GDK's source, the EGL
//! and Vulkan WSI dispatching their own queues while they swap, GDK's roundtrips. Each read
//! also moves the events for our queue into it and can leave the socket empty, so a watch on
//! the descriptor alone would sleep on them. The source looks at the queue before every poll
//! and after it, and waits on the descriptor only while the queue is empty.

use std::cell::{Cell, Ref, RefCell};
use std::collections::HashMap;
use std::fs::File;
use std::io::ErrorKind;
use std::net::Shutdown;
use std::ops::RangeInclusive;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use athanor_layout::placement::Output;
#[cfg(feature = "gtk")]
use gdk4_wayland::prelude::*;
#[cfg(feature = "gtk")]
use gtk4::gdk;
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::globals::{registry_queue_init, GlobalList, GlobalListContents};
#[cfg(feature = "capture")]
use wayland_client::protocol::wl_shm;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_registry, wl_seat};
use wayland_client::{
    event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
    ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};

use crate::keymap::{self, MAX_KEYMAP};
use crate::model::{
    Accessibility, Change, Event, KeyboardAids, ScreenFilter, Table, Tiling, Window, WindowId,
    WindowState, Workspace, WorkspaceCapabilities, WorkspaceId,
};
use crate::protocols::keyboard_layout::client::{
    zcosmic_keyboard_layout_manager_v1::ZcosmicKeyboardLayoutManagerV1,
    zcosmic_keyboard_layout_v1::{self, ZcosmicKeyboardLayoutV1},
};
use crate::protocols::toplevel_info::client::{
    zcosmic_toplevel_handle_v1::{self, ZcosmicToplevelHandleV1},
    zcosmic_toplevel_info_v1::{self, ZcosmicToplevelInfoV1},
};
use crate::protocols::toplevel_management::client::zcosmic_toplevel_manager_v1::ZcosmicToplevelManagerV1;
use crate::protocols::toplevel_state::client::{
    athanor_toplevel_state_v1::{self, AthanorToplevelStateV1},
};
use crate::protocols::workspace_v2::client::{
    zcosmic_workspace_handle_v2::{self, TilingState, ZcosmicWorkspaceHandleV2},
    zcosmic_workspace_manager_v2::ZcosmicWorkspaceManagerV2,
};

/// The sandbox engine of every context the shell creates (doc_bar.md, BR2).
pub(crate) const ENGINE: &str = "os.athanor.shell";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the display is not a Wayland display")]
    NotWayland,
    #[error("the Wayland connection failed: {0}")]
    Connection(String),
    #[error("the compositor does not offer {0}")]
    Unavailable(&'static str),
    #[error("no such window")]
    NoWindow,
    #[error("no such workspace")]
    NoWorkspace,
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    #[error("the display was closed")]
    Closed,
    #[error("the picture was not taken: {0}")]
    Capture(&'static str),
    #[error("the workspace does not allow {0}")]
    NotAllowed(&'static str),
}

/// Ids are handed out in creation order across every client of the process, so an id is
/// never reused. The protocol's object ids are, which is why they are not ours.
pub(crate) fn fresh() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The shell's view of the compositor. Every call happens on the thread that runs GLib's
/// default main context: GTK's main thread, or the thread of a calloop loop that runs it.
/// One per Wayland connection: athanor-sulphur allows a connection one state object of
/// each window, and ends a connection that makes a second (`already_made`).
pub struct Client {
    pub(crate) inner: Rc<Inner>,
}

type Handler = Box<dyn FnMut(&Client, &Event)>;
type OutputsHandler = Box<dyn Fn(Vec<Output>)>;

/// GDK's display, for a client connected through it, and its `closed` handler.
#[cfg(feature = "gtk")]
struct Gdk {
    display: gdk::Display,
    closed_handler: glib::SignalHandlerId,
}

pub(crate) struct Inner {
    #[cfg(feature = "gtk")]
    gdk: RefCell<Option<Gdk>>,
    connection: Connection,
    pub(crate) qh: QueueHandle<State>,
    /// The compositor's globals, for those bound only when a call needs them: the windows, the
    /// capture globals and the window actions, which a client that never watches the windows,
    /// captures or acts never binds.
    pub(crate) registry: GlobalList,
    queue: RefCell<EventQueue<State>>,
    pub(crate) state: RefCell<State>,
    handler: RefCell<Option<Handler>>,
    delivering: Cell<bool>,
    outputs_handler: RefCell<Option<OutputsHandler>>,
    /// The outputs the outputs handler last received.
    last_outputs: RefCell<Vec<Output>>,
    /// A failure met while looking at the queue outside `pump`, reported by the next `pump`.
    failure: RefCell<Option<Error>>,
    /// Set for good when the display closes or reading from the compositor fails: every
    /// later call returns [`Error::Closed`].
    closed: Cell<bool>,
    source: glib::Source,
    /// The watch of LN9's store, under cosmic-comp from the first `watch_keyboard_group`,
    /// held for its callback: dropping it ends it.
    pub(crate) store: RefCell<Option<gio::FileMonitor>>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Idempotent: the source may have removed itself after a failure or a close.
        self.source.destroy();
        #[cfg(feature = "gtk")]
        if let Some(gdk) = self.gdk.get_mut().take() {
            gdk.display.disconnect(gdk.closed_handler);
        }
    }
}

impl Client {
    /// Binds what the compositor offers and reads the initial state; the windows wait for
    /// [`Client::watch_windows`], the capture globals for the first [`Client::capture`]. A
    /// global the compositor does not offer is not an error: its part of the API stays empty,
    /// and its actions return [`Error::Unavailable`].
    #[cfg(feature = "gtk")]
    pub fn connect(display: &gdk::Display) -> Result<Client, Error> {
        let wayland = display
            .downcast_ref::<gdk4_wayland::WaylandDisplay>()
            .ok_or(Error::NotWayland)?;
        let wl_display = wayland.wl_display().ok_or(Error::NotWayland)?;
        let backend = wl_display
            .backend()
            .upgrade()
            .ok_or_else(|| Error::Connection("the display has no live backend".into()))?;
        let client = Self::attach(Connection::from_backend(backend), true)?;
        let closing = Rc::downgrade(&client.inner);
        let closed_handler = display.connect_closed(move |_, _| {
            if let Some(inner) = closing.upgrade() {
                inner.close();
            }
        });
        client.inner.gdk.replace(Some(Gdk {
            display: display.clone(),
            closed_handler,
        }));
        Ok(client)
    }

    /// As [`Client::connect`], on a Wayland connection the caller made, for a surface drawn
    /// without GTK. The queue is still read from GLib's default main context: a calloop loop
    /// runs that context through `glib_loop::GlibSource`. Such a connection has no
    /// `closed` signal; a failure of the socket ends the reading, as with GDK.
    pub fn connect_wayland(connection: &Connection) -> Result<Client, Error> {
        Self::attach(connection.clone(), true)
    }

    /// As [`Client::connect_wayland`], without the workspaces: the client never binds the
    /// workspace manager, so [`Client::workspaces`] stays empty and [`Client::set_tiling`]
    /// reports it unavailable under cosmic-comp. For a client with no use for them, as the
    /// portal's Screenshot backend, whose line of the compositor's allow-list grants only the
    /// capture globals (least privilege, `workspaces.rs`).
    pub fn connect_without_workspaces(connection: &Connection) -> Result<Client, Error> {
        Self::attach(connection.clone(), false)
    }

    /// As [`Client::connect_without_workspaces`], without blocking the calling thread: the
    /// compositor's answers are awaited on a worker thread for at most `timeout`, while the
    /// main loop runs. A compositor that does not answer in time fails the connection and its
    /// socket is shut down, which ends the worker's wait: `connection` is then of no use.
    pub async fn connect_without_workspaces_async(
        connection: &Connection,
        timeout: Duration,
    ) -> Result<Client, Error> {
        let worker = connection.clone();
        let read = gio::spawn_blocking(move || read_initial(&worker, false));
        match glib::future_with_timeout(timeout, read).await {
            Ok(Ok(initial)) => Self::finish(connection.clone(), initial?),
            Ok(Err(_)) => Err(Error::Connection("the connection's worker panicked".into())),
            Err(_) => {
                shut_down(connection);
                Err(Error::Connection(format!(
                    "the compositor did not answer within {timeout:?}"
                )))
            }
        }
    }

    fn attach(connection: Connection, workspaces: bool) -> Result<Client, Error> {
        let initial = read_initial(&connection, workspaces)?;
        Self::finish(connection, initial)
    }

    /// Attaches the queue's source to the default main context, which must be this thread's.
    fn finish(connection: Connection, initial: Initial) -> Result<Client, Error> {
        let (globals, queue, state) = initial;
        let qh = queue.handle();

        // The source holds a `Weak<Inner>`, which must stay on this thread: refuse a default
        // main context that another thread owns, as glib's own `*_local` sources do.
        let context = glib::MainContext::default();
        let _owner = context
            .acquire()
            .map_err(|err| Error::Connection(err.to_string()))?;
        let fd = connection.backend().poll_fd().as_raw_fd();
        let inner = Rc::new_cyclic(|weak: &std::rc::Weak<Inner>| Inner {
            #[cfg(feature = "gtk")]
            gdk: RefCell::new(None),
            connection,
            qh,
            registry: globals,
            queue: RefCell::new(queue),
            state: RefCell::new(state),
            handler: RefCell::new(None),
            delivering: Cell::new(false),
            outputs_handler: RefCell::new(None),
            last_outputs: RefCell::new(Vec::new()),
            failure: RefCell::new(None),
            closed: Cell::new(false),
            source: queue_source::attach(weak.clone(), fd, &context),
            store: RefCell::new(None),
        });
        Ok(Client { inner })
    }

    /// The handler receives every change after the compositor finished describing it. It
    /// may call any method of the client, actions included. Connecting again replaces it.
    pub fn connect_events(&self, handler: impl FnMut(&Client, &Event) + 'static) {
        self.inner.handler.replace(Some(Box::new(handler)));
    }

    /// The outputs as `wl_output` describes them, in the order the compositor announced
    /// them, in logical pixels: the current mode, turned by the output's transform and
    /// divided by its integer scale. Under a fractional scale the size is the one of the
    /// next integer scale; its shape, and whether it is sized, are exact.
    pub fn outputs(&self) -> Vec<Output> {
        self.inner.state.borrow().outputs()
    }

    /// The handler receives every output each time one is added or removed, or changes
    /// size, rotation, scale or connector, as `outputs::watch` does for GDK's monitors.
    /// Connecting again replaces it.
    pub fn connect_outputs(&self, handler: impl Fn(Vec<Output>) + 'static) {
        self.inner.last_outputs.replace(self.outputs());
        self.inner.outputs_handler.replace(Some(Box::new(handler)));
    }

    pub fn windows(&self) -> Vec<Window> {
        self.inner
            .state
            .borrow()
            .windows
            .values()
            .cloned()
            .collect()
    }

    /// In the compositor's order per output: by output, then by ext-workspace-v1's
    /// `coordinates`, else in the order of creation (doc_overview.md OV3).
    pub fn workspaces(&self) -> Vec<Workspace> {
        let mut workspaces: Vec<Workspace> =
            self.inner.state.borrow().workspaces.values().cloned().collect();
        // Stable: workspaces without coordinates keep the order of creation.
        workspaces.sort_by(|a, b| (&a.output, &a.coordinates).cmp(&(&b.output, &b.coordinates)));
        workspaces
    }

    /// Activates `workspace` through ext-workspace-v1 and commits it. A workspace whose
    /// capabilities do not allow it is refused here.
    pub fn activate_workspace(&self, workspace: WorkspaceId) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        let manager = crate::workspaces::manager(&state)?;
        state.allows(workspace, |can| can.activate, "activate")?;
        let handles = state
            .workspace_handles
            .get(&workspace)
            .ok_or(Error::NoWorkspace)?;
        handles.ext.activate();
        manager.commit();
        drop(state);
        self.flush()
    }

    /// The configured layouts in group order: under cosmic-comp those of LN9's store once there
    /// is one and `watch_keyboard_group` was called, under athanor-sulphur those of its `layouts` event, else those of the XKB keymap.
    pub fn keyboard_layouts(&self) -> Vec<String> {
        self.inner.state.borrow().keyboard_layouts.clone()
    }

    /// Reads LN9's store once and follows it, whose layouts reach the handler as they change;
    /// without a store the keymap's names stay. Only a client that watches the keyboard group
    /// reads it, as a client binds only the globals it uses. Without a user store there is
    /// nothing to watch, and each call reads the system's again.
    pub(crate) fn follow_store(&self, store: crate::keyboard::Store) {
        if self.inner.store.borrow().is_some() {
            return;
        }
        let store = Rc::new(store);
        let inner = Rc::downgrade(&self.inner);
        let changed = move |store: &crate::keyboard::Store| {
            if let Some(inner) = inner.upgrade().filter(|inner| !inner.closed.get()) {
                let names = store.names();
                inner.state.borrow_mut().store_layouts(names);
                inner.deliver();
            }
        };
        // The watch first, so that a change written while the store is read is not missed.
        match store.clone().follow(changed) {
            Ok(Some(monitor)) => *self.inner.store.borrow_mut() = Some(monitor),
            Ok(None) => tracing::info!("no user configuration: the keyboard layouts are not followed"),
            Err(err) => tracing::warn!("the keyboard layouts are not followed: {err}"),
        }
        let names = store.names();
        self.inner.state.borrow_mut().store_layouts(names);
        self.inner.deliver();
    }

    pub fn keyboard_group(&self) -> u32 {
        self.inner.state.borrow().keyboard_group
    }

    /// Whether the compositor is athanor-sulphur: it offers its toplevel manager, which only it
    /// offers and only to the shell (doc_own_stack.md, decision 28), watched or not.
    pub fn own_compositor(&self) -> bool {
        self.inner.state.borrow().own_compositor()
    }

    /// `None` when the compositor offers no accessibility protocol.
    pub fn accessibility(&self) -> Option<Accessibility> {
        let state = self.inner.state.borrow();
        state.globals.a11y.as_ref().map(|_| state.accessibility)
    }

    /// Through cosmic-comp's workspace extension, else athanor-sulphur's tiling manager
    /// after `watch_tiling`.
    pub fn set_tiling(&self, workspace: WorkspaceId, tiling: Tiling) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        if state.own_compositor() {
            crate::workspace_tiling::set_state(&state, workspace, tiling)?;
        } else {
            let manager = crate::workspaces::manager(&state)?;
            let handles = state
                .workspace_handles
                .get(&workspace)
                .ok_or(Error::NoWorkspace)?;
            let cosmic = handles
                .cosmic
                .as_ref()
                .ok_or(Error::Unavailable("zcosmic_workspace_manager_v2"))?;
            cosmic.set_tiling_state(match tiling {
                Tiling::Floating => TilingState::FloatingOnly,
                Tiling::Tiled => TilingState::TilingEnabled,
            });
            manager.commit();
        }
        drop(state);
        self.flush()
    }

    /// Through cosmic-comp's manager, else athanor-sulphur's after `watch_keyboard_group`.
    /// The compositor ignores a group beyond the configured layouts.
    pub fn set_keyboard_group(&self, group: u32) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        match &state.keyboard_layout {
            Some(layout) => layout.set_group(group),
            None => crate::keyboard_group::set_group(&state, group)?,
        }
        drop(state);
        self.flush()
    }

    pub fn set_magnifier(&self, enabled: bool) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        state.a11y()?.set_magnifier(enabled);
        drop(state);
        self.flush()
    }

    pub fn set_screen_filter(&self, inverted: bool, filter: ScreenFilter) -> Result<(), Error> {
        if filter == ScreenFilter::Unknown {
            return Err(Error::InvalidArgument(
                "an unknown screen filter cannot be set",
            ));
        }
        let state = self.inner.live_state()?;
        state.a11y()?.set_screen_filter(inverted, filter);
        drop(state);
        self.flush()
    }

    /// The user's reduced-motion setting (doc_accessibility.md AX9), which only athanor-sulphur
    /// version 2 takes: [`Error::Unavailable`] under cosmic-comp and under version 1.
    pub fn set_reduced_motion(&self, reduced: bool) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        state.a11y()?.set_reduced_motion(reduced)?;
        drop(state);
        self.flush()
    }

    /// The keyboard aids (doc_accessibility.md AX11), which only athanor-sulphur has.
    pub fn set_keyboard_aids(&self, aids: KeyboardAids) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        state.a11y()?.set_keyboard_aids(aids)?;
        drop(state);
        self.flush()
    }

    /// Creates a security context listening on `listen`, alive until `close` is readable
    /// (wp_security_context_v1). The compositor holds its own copies once this returns.
    pub(crate) fn create_context(
        &self,
        listen: BorrowedFd<'_>,
        close: BorrowedFd<'_>,
        app_id: &str,
        instance_id: &str,
    ) -> Result<(), Error> {
        let state = self.inner.live_state()?;
        let manager = state
            .globals
            .security_context
            .as_ref()
            .ok_or(Error::Unavailable("wp_security_context_manager_v1"))?;
        let context = manager.create_listener(listen, close, &self.inner.qh, ());
        context.set_sandbox_engine(ENGINE.into());
        context.set_app_id(app_id.into());
        context.set_instance_id(instance_id.into());
        context.commit();
        context.destroy();
        drop(state);
        self.flush()
    }

    /// An `xdg_activation_v1` token from the surface that received the last input event,
    /// so the window it starts takes the focus. GDK waits for the token on its own queue;
    /// what it read for ours meanwhile is dispatched here. A client on a plain connection
    /// has none: the token needs the last input event's serial, which the application
    /// that owns the surfaces holds.
    pub fn activation_token(&self, app: Option<&gio::AppInfo>) -> Option<String> {
        if self.inner.closed.get() {
            return None;
        }
        let token = self.inner.startup_notify_id(app);
        if let Err(err) = self.pump() {
            tracing::warn!("reading from the compositor after the activation token failed: {err}");
        }
        token
    }

    /// Dispatches what GDK read for this queue outside the main loop's own reading, such
    /// as during the roundtrip of an activation token. Flushes through `Inner::flush`, so
    /// a full socket is not a failure.
    pub(crate) fn pump(&self) -> Result<(), Error> {
        self.inner.pump()
    }

    /// Whether the client stopped for good: the display closed, or reading from the
    /// compositor failed, after which no event comes. An application on its own
    /// connection (`connect_wayland`) has no other sign of it.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.get()
    }

    /// [`Error::Closed`] once the display closed.
    pub(crate) fn live(&self) -> Result<(), Error> {
        self.inner.live()
    }

    /// The compositor's socket as `WAYLAND_DISPLAY` names it for a client the shell starts:
    /// the path this connection is connected to. A connection inherited through
    /// `WAYLAND_SOCKET` has no path; GDK's name for the display is then the only one, and a
    /// plain connection has none.
    pub(crate) fn display_name(&self) -> Result<String, Error> {
        self.inner.live()?;
        let fd = self
            .inner
            .connection
            .backend()
            .poll_fd()
            .try_clone_to_owned()
            .map_err(|err| Error::Connection(err.to_string()))?;
        let peer = UnixStream::from(fd)
            .peer_addr()
            .map_err(|err| Error::Connection(err.to_string()))?;
        peer.as_pathname()
            .and_then(|path| path.to_str())
            .map(str::to_owned)
            .or_else(|| self.inner.display_name())
            .ok_or_else(|| Error::Connection("the connection has no socket path".into()))
    }

    pub(crate) fn flush(&self) -> Result<(), Error> {
        self.inner.flush()
    }

    /// Reads the announcement and the initial state of objects bound after the connection, as
    /// the connection read its own.
    pub(crate) fn announce(&self) -> Result<(), Error> {
        let mut queue = self.inner.queue.borrow_mut();
        let mut state = self.inner.state.borrow_mut();
        announce(&mut queue, &mut state)
    }
}

/// The compositor's globals, the queue, and the state bound from them with its initial events
/// read, before the queue has a source.
type Initial = (GlobalList, EventQueue<State>, State);

/// Binds what the compositor offers and reads the initial state, in blocking roundtrips on
/// the calling thread.
fn read_initial(connection: &Connection, workspaces: bool) -> Result<Initial, Error> {
    let (globals, mut queue) = registry_queue_init::<State>(connection)
        .map_err(|err| Error::Connection(err.to_string()))?;
    let qh = queue.handle();
    let mut state = State::bind(&globals, &qh, workspaces);
    announce(&mut queue, &mut state)?;
    state.events.clear();
    Ok((globals, queue, state))
}

/// Shuts the socket down under every clone of the connection, so that a thread blocked
/// reading it wakes to a closed socket.
fn shut_down(connection: &Connection) {
    let shut = connection
        .backend()
        .poll_fd()
        .try_clone_to_owned()
        .and_then(|fd| UnixStream::from(fd).shutdown(Shutdown::Both));
    if let Err(err) = shut {
        tracing::warn!("the compositor's socket was not shut down: {err}");
    }
}

/// The first roundtrip announces the objects, the second their initial state.
fn announce(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), Error> {
    for _ in 0..2 {
        queue
            .roundtrip(state)
            .map_err(|err| Error::Connection(err.to_string()))?;
    }
    Ok(())
}

/// A full socket is not a failure: what could not be written stays in the shared
/// `wl_display` buffer, which GDK flushes on every main-loop iteration and our source before
/// every poll; a read with nothing to read is not one either.
fn tolerate_would_block(result: Result<(), WaylandError>) -> Result<(), WaylandError> {
    match result {
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => Ok(()),
        other => other,
    }
}

impl Inner {
    /// Closes the client as a failure of the display would, for a test.
    #[cfg(test)]
    pub(crate) fn set_closed(&self) {
        self.closed.set(true);
    }

    fn live(&self) -> Result<(), Error> {
        if self.closed.get() {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }

    /// The state, to send a request through its proxies: refused once the display closed.
    fn live_state(&self) -> Result<Ref<'_, State>, Error> {
        self.live()?;
        Ok(self.state.borrow())
    }

    #[cfg(feature = "gtk")]
    fn startup_notify_id(&self, app: Option<&gio::AppInfo>) -> Option<String> {
        self.gdk.borrow().as_ref().and_then(|gdk| {
            gdk.display
                .app_launch_context()
                .startup_notify_id(app, &[])
                .map(String::from)
        })
    }

    #[cfg(not(feature = "gtk"))]
    fn startup_notify_id(&self, _: Option<&gio::AppInfo>) -> Option<String> {
        None
    }

    #[cfg(feature = "gtk")]
    fn display_name(&self) -> Option<String> {
        self.gdk
            .borrow()
            .as_ref()
            .map(|gdk| gdk.display.name().to_string())
    }

    #[cfg(not(feature = "gtk"))]
    fn display_name(&self) -> Option<String> {
        None
    }

    /// GDK closes the display: libwayland's connection goes with it, so the source stops
    /// polling its descriptor and nothing touches the connection again.
    #[cfg(feature = "gtk")]
    fn close(&self) {
        self.closed.set(true);
        self.source.destroy();
        // wayland-backend destroys its proxies and its queue through libwayland when the
        // last reference to the connection drops, which now would be freed memory. That
        // reference is kept for the rest of the process.
        std::mem::forget(self.connection.clone());
        tracing::warn!("the display closed: the compositor client stops");
    }

    fn flush(&self) -> Result<(), Error> {
        self.live()?;
        tolerate_would_block(self.connection.flush())
            .map_err(|err| Error::Connection(err.to_string()))
    }

    /// Dispatches what other readers of the socket moved into our queue. True when there
    /// was something to deliver, or a failure for the next `pump` to report.
    fn collect(&self) -> bool {
        let (Ok(mut queue), Ok(mut state)) =
            (self.queue.try_borrow_mut(), self.state.try_borrow_mut())
        else {
            return false;
        };
        match queue.dispatch_pending(&mut state) {
            Ok(dispatched) => dispatched > 0,
            Err(err) => {
                self.failure
                    .replace(Some(Error::Connection(err.to_string())));
                true
            }
        }
    }

    fn pump(self: &Rc<Self>) -> Result<(), Error> {
        self.live()?;
        if let Some(err) = self.failure.take() {
            return Err(err);
        }
        {
            let mut queue = self.queue.borrow_mut();
            let mut state = self.state.borrow_mut();
            let failed = |err: &dyn std::fmt::Display| Error::Connection(err.to_string());
            queue
                .dispatch_pending(&mut state)
                .map_err(|err| failed(&err))?;
            if let Some(guard) = queue.prepare_read() {
                tolerate_would_block(guard.read().map(drop)).map_err(|err| failed(&err))?;
            }
            queue
                .dispatch_pending(&mut state)
                .map_err(|err| failed(&err))?;
        }
        self.flush()?;
        self.deliver();
        self.deliver_outputs();
        Ok(())
    }

    /// Hands the outputs to their handler when they differ from what it last received, with
    /// no borrow held. A nested call finds the handler taken and leaves the change to the
    /// outer one.
    fn deliver_outputs(&self) {
        let Some(handler) = self.outputs_handler.take() else {
            return;
        };
        let outputs = self.state.borrow().outputs();
        if *self.last_outputs.borrow() != outputs {
            self.last_outputs.replace(outputs.clone());
            handler(outputs);
        }
        let mut slot = self.outputs_handler.borrow_mut();
        if slot.is_none() {
            *slot = Some(handler);
        }
    }

    /// Hands the collected events to the handler with no borrow held, so the handler may
    /// call back into the client. Events a nested call collects are delivered by the
    /// outermost call, in order.
    fn deliver(self: &Rc<Self>) {
        if self.delivering.get() {
            return;
        }
        let Some(mut handler) = self.handler.take() else {
            self.state.borrow_mut().events.clear();
            return;
        };
        self.delivering.set(true);
        let client = Client {
            inner: Rc::clone(self),
        };
        loop {
            let events = std::mem::take(&mut self.state.borrow_mut().events);
            if events.is_empty() {
                break;
            }
            for event in &events {
                handler(&client, event);
            }
        }
        self.delivering.set(false);
        // A handler that connected a new handler keeps the new one.
        let mut slot = self.handler.borrow_mut();
        if slot.is_none() {
            *slot = Some(handler);
        }
    }
}

/// The GLib source of the queue: glib 0.22 offers no safe way to write one, so this is the
/// only module of the crate that speaks to glib's C interface.
mod queue_source {
    #![allow(unsafe_code)]

    use std::os::raw::c_int;
    use std::ptr;
    use std::rc::{Rc, Weak};

    use glib::ffi::{
        g_source_add_unix_fd, g_source_new, g_source_query_unix_fd, gboolean, gpointer, GSource,
        GSourceFunc, GSourceFuncs, G_IO_ERR, G_IO_HUP, G_IO_IN, G_SOURCE_CONTINUE, G_SOURCE_REMOVE,
    };
    use glib::translate::{from_glib_full, IntoGlib};

    use super::Inner;

    /// The block `g_source_new` allocates for a size of `size_of::<Block>()`: glib's header,
    /// then our fields, zeroed. No Rust reference ever covers the header, which glib mutates.
    #[repr(C)]
    struct Block {
        header: GSource,
        fields: Fields,
    }

    /// Valid when zero.
    struct Fields {
        inner: Option<Box<Weak<Inner>>>,
        /// The tag `g_source_add_unix_fd` returned for the display's descriptor.
        fd: gpointer,
    }

    impl Fields {
        fn client(&self) -> Option<Rc<Inner>> {
            self.inner.as_deref().and_then(Weak::upgrade)
        }
    }

    /// Our fields in a source's block, reached without a reference to the header.
    fn fields_of(source: *mut GSource) -> *mut Fields {
        source
            .wrapping_byte_add(std::mem::offset_of!(Block, fields))
            .cast()
    }

    static FUNCS: GSourceFuncs = GSourceFuncs {
        prepare: Some(prepare),
        check: Some(check),
        dispatch: Some(dispatch),
        finalize: Some(finalize),
        closure_callback: None,
        closure_marshal: None,
    };

    /// Creates the source and attaches it to `context`. It lives until `Inner` drops or the
    /// display closes, either of which destroys it, or until a failure makes it remove itself.
    pub(super) fn attach(
        inner: Weak<Inner>,
        fd: c_int,
        context: &glib::MainContext,
    ) -> glib::Source {
        let size = std::mem::size_of::<Block>() as u32;
        // SAFETY: glib never writes through the table, and a static outlives every source.
        let raw = unsafe { g_source_new(ptr::addr_of!(FUNCS).cast_mut(), size) };
        // SAFETY: `raw` is a live source; the descriptor stays open while the connection
        // lives, and the source is destroyed before the connection closes.
        let tag = unsafe { g_source_add_unix_fd(raw, fd, G_IO_IN | G_IO_ERR | G_IO_HUP) };
        // SAFETY: `raw` points to a block of `size` bytes whose fields are zeroed, a valid
        // `Fields`; nothing else reads them while this reference lives.
        let fields = unsafe { &mut *fields_of(raw) };
        fields.inner = Some(Box::new(inner));
        fields.fd = tag;
        // SAFETY: `raw` carries the one reference `g_source_new` returned, handed over here.
        let source: glib::Source = unsafe { from_glib_full(raw) };
        source.attach(Some(context));
        source
    }

    /// # Safety
    /// `source` is a live source created by `attach`, as glib passes to our functions.
    unsafe fn fields<'a>(source: *mut GSource) -> &'a Fields {
        // SAFETY: the caller's contract; glib holds a reference for the duration of the call,
        // and only `finalize` writes the fields again.
        unsafe { &*fields_of(source) }
    }

    /// Before the poll: ready at once when other readers left events in the queue; otherwise
    /// sends what is buffered and waits on the descriptor.
    unsafe extern "C" fn prepare(source: *mut GSource, timeout: *mut c_int) -> gboolean {
        // SAFETY: glib calls this with a source of ours.
        let fields = unsafe { fields(source) };
        let ready = fields
            .client()
            .is_some_and(|inner| inner.collect() || inner.flush().is_err());
        // SAFETY: glib passes a valid pointer to this source's poll timeout.
        unsafe { *timeout = if ready { 0 } else { -1 } };
        ready.into_glib()
    }

    /// After the poll: ready when the descriptor is readable or reports an error, or when a
    /// reader in another source's `check` filled the queue.
    unsafe extern "C" fn check(source: *mut GSource) -> gboolean {
        // SAFETY: glib calls this with a source of ours.
        let fields = unsafe { fields(source) };
        // SAFETY: `fields.fd` is the tag `g_source_add_unix_fd` returned for this source.
        let revents = unsafe { g_source_query_unix_fd(source, fields.fd) };
        let ready = revents != 0 || fields.client().is_some_and(|inner| inner.collect());
        ready.into_glib()
    }

    unsafe extern "C" fn dispatch(source: *mut GSource, _: GSourceFunc, _: gpointer) -> gboolean {
        // SAFETY: glib calls this with a source of ours.
        let Some(inner) = unsafe { fields(source) }.client() else {
            return G_SOURCE_REMOVE;
        };
        match inner.pump() {
            Ok(()) => G_SOURCE_CONTINUE,
            Err(err) => {
                tracing::error!("reading from the compositor failed, no further events: {err}");
                inner.closed.set(true);
                G_SOURCE_REMOVE
            }
        }
    }

    unsafe extern "C" fn finalize(source: *mut GSource) {
        // SAFETY: glib calls this once, when the last reference is gone, and never again
        // reads the block afterwards.
        let fields = unsafe { &mut *fields_of(source) };
        fields.inner.take();
    }
}


#[derive(Default)]
pub(crate) struct Globals {
    /// The toplevel list and the window state, bound at the first watch of the windows.
    pub(crate) windows: crate::windows::Globals,
    /// The compositor offers athanor-sulphur's toplevel manager (`Client::own_compositor`).
    own_compositor: bool,
    pub(crate) toplevel_manager: Option<ZcosmicToplevelManagerV1>,
    /// athanor-sulphur's window actions, bound at the first action (plan D2).
    pub(crate) actions: crate::actions::Globals,
    /// athanor-sulphur's keyboard group, bound at the first watch.
    pub(crate) keyboard_group: crate::keyboard_group::Globals,
    /// athanor-sulphur's touchpad switch, bound at the first watch.
    pub(crate) touchpad: crate::touchpad::Globals,
    /// athanor-sulphur's tiling of the workspaces, bound at the first watch.
    pub(crate) workspace_tiling: crate::workspace_tiling::Globals,
    /// athanor-sulphur's control of the workspaces, bound at `Client::workspace_controls`.
    pub(crate) workspace_controls: crate::workspace_controls::Globals,
    /// The workspaces, bound at connect unless the client connects without them.
    pub(crate) workspace_manager: Option<crate::workspaces::Manager>,
    pub(crate) cosmic_workspaces: Option<ZcosmicWorkspaceManagerV2>,
    seat: Option<wl_seat::WlSeat>,
    pub(crate) keyboard_layouts: Option<ZcosmicKeyboardLayoutManagerV1>,
    pub(crate) a11y: Option<crate::a11y::Manager>,
    security_context: Option<WpSecurityContextManagerV1>,
    /// The window pictures: bound only with the `capture` feature, the capture globals at the
    /// first capture.
    #[cfg(feature = "capture")]
    pub(crate) shm: Option<wl_shm::WlShm>,
    #[cfg(feature = "capture")]
    pub(crate) capture: crate::capture::Globals,
}

pub(crate) struct Toplevel {
    pub(crate) ext: ExtForeignToplevelHandleV1,
    pub(crate) cosmic: Option<ZcosmicToplevelHandleV1>,
    pub(crate) athanor: Option<AthanorToplevelStateV1>,
}

pub(crate) struct WorkspaceHandles {
    pub(crate) ext: ExtWorkspaceHandleV1,
    pub(crate) cosmic: Option<ZcosmicWorkspaceHandleV2>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) globals: Globals,
    pub(crate) windows: Table<WindowId, Window>,
    pub(crate) toplevels: HashMap<WindowId, Toplevel>,
    pub(crate) workspaces: Table<WorkspaceId, Workspace>,
    pub(crate) workspace_handles: HashMap<WorkspaceId, WorkspaceHandles>,
    /// Each group's outputs, in the order they entered, GDK's objects included.
    pub(crate) groups: HashMap<ObjectId, Vec<ObjectId>>,
    group_of: HashMap<WorkspaceId, ObjectId>,
    /// Output globals by registry name, their connector names, and their modes.
    outputs: HashMap<u32, wl_output::WlOutput>,
    output_names: HashMap<ObjectId, String>,
    output_modes: HashMap<ObjectId, OutputMode>,
    pub(crate) keyboard: Option<wl_keyboard::WlKeyboard>,
    keyboard_layout: Option<ZcosmicKeyboardLayoutV1>,
    pub(crate) keyboard_layouts: Vec<String>,
    /// LN9's store names the layouts, under cosmic-comp (`keyboard.rs`).
    pub(crate) layouts_from_store: bool,
    /// The last keymap's names, the layouts' once no store or event names them.
    pub(crate) keymap_names: Vec<String>,
    pub(crate) keyboard_group: u32,
    pub(crate) accessibility: Accessibility,
    pub(crate) events: Vec<Event>,
    /// The window pictures in flight, by call.
    #[cfg(feature = "capture")]
    pub(crate) captures: HashMap<u64, crate::capture::Pending>,
}

pub(crate) fn bind<I>(
    globals: &GlobalList,
    qh: &QueueHandle<State>,
    versions: RangeInclusive<u32>,
) -> Option<I>
where
    I: Proxy + 'static,
    State: Dispatch<I, ()>,
{
    match globals.bind(qh, versions, ()) {
        Ok(proxy) => Some(proxy),
        Err(err) => {
            tracing::info!(interface = I::interface().name, "not bound: {err}");
            None
        }
    }
}

impl State {
    fn bind(globals: &GlobalList, qh: &QueueHandle<State>, workspaces: bool) -> State {
        let mut state = State::default();
        // Outputs first: the workspace manager announces a group's outputs only through
        // the `wl_output` objects the client holds when it binds the manager.
        for global in globals.contents().clone_list() {
            if global.interface == wl_output::WlOutput::interface().name {
                state.bind_output(globals.registry(), qh, global.name, global.version);
            }
        }
        state.globals = Globals {
            windows: crate::windows::Globals::default(),
            own_compositor: crate::windows::own_compositor(globals),
            toplevel_manager: bind(globals, qh, 1..=4),
            actions: crate::actions::Globals::default(),
            keyboard_group: crate::keyboard_group::Globals::default(),
            touchpad: crate::touchpad::Globals::default(),
            workspace_tiling: crate::workspace_tiling::Globals::default(),
            workspace_controls: crate::workspace_controls::Globals::default(),
            cosmic_workspaces: bind(globals, qh, 2..=2),
            keyboard_layouts: bind(globals, qh, 1..=1),
            a11y: crate::a11y::bind_cosmic(globals, qh),
            security_context: bind(globals, qh, 1..=1),
            #[cfg(feature = "capture")]
            shm: bind(globals, qh, 1..=1),
            #[cfg(feature = "capture")]
            capture: crate::capture::Globals::default(),
            seat: bind(globals, qh, 1..=7),
            workspace_manager: if workspaces {
                bind(globals, qh, 1..=1)
            } else {
                None
            },
        };
        state
    }

    fn bind_output(
        &mut self,
        registry: &wl_registry::WlRegistry,
        qh: &QueueHandle<State>,
        name: u32,
        version: u32,
    ) {
        let output = registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
        self.outputs.insert(name, output);
    }

    /// The `wl_output` objects, in the order of their registry names.
    #[cfg(feature = "capture")]
    pub(crate) fn wl_outputs(&self) -> Vec<wl_output::WlOutput> {
        let mut names: Vec<_> = self.outputs.keys().copied().collect();
        names.sort_unstable();
        names.iter().filter_map(|name| self.outputs.get(name)).cloned().collect()
    }

    fn outputs(&self) -> Vec<Output> {
        let mut names: Vec<_> = self.outputs.keys().copied().collect();
        names.sort_unstable();
        names
            .iter()
            .filter_map(|name| self.outputs.get(name))
            .map(|output| {
                let (width, height) = self
                    .output_modes
                    .get(&output.id())
                    .copied()
                    .unwrap_or_default()
                    .logical();
                Output {
                    connector: self.output_names.get(&output.id()).cloned(),
                    width,
                    height,
                }
            })
            .collect()
    }

    pub(crate) fn seat(&self) -> Result<&wl_seat::WlSeat, Error> {
        self.globals
            .seat
            .as_ref()
            .ok_or(Error::Unavailable("wl_seat"))
    }

    pub(crate) fn cosmic_toplevel(
        &self,
        window: WindowId,
    ) -> Result<&ZcosmicToplevelHandleV1, Error> {
        self.toplevels
            .get(&window)
            .ok_or(Error::NoWindow)?
            .cosmic
            .as_ref()
            .ok_or(Error::Unavailable("zcosmic_toplevel_info_v1"))
    }

    fn a11y(&self) -> Result<&crate::a11y::Manager, Error> {
        self.globals
            .a11y
            .as_ref()
            .ok_or(Error::Unavailable("an accessibility manager"))
    }

    // The compositor names an output in reply to its bind, before it can report a toplevel
    // on it.
    fn output_enter(&mut self, id: &WindowId, output: &wl_output::WlOutput) {
        let name = self.output_names.get(&output.id());
        if let (Some(window), Some(name)) = (self.windows.pending(id), name) {
            if !window.outputs.contains(name) {
                window.outputs.push(name.clone());
            }
        }
    }

    fn output_leave(&mut self, id: &WindowId, output: &wl_output::WlOutput) {
        let name = self.output_names.get(&output.id());
        if let (Some(window), Some(name)) = (self.windows.pending(id), name) {
            window.outputs.retain(|entered| entered != name);
        }
    }

    pub(crate) fn push_window(&mut self, change: Change<Window>) {
        self.events.push(match change {
            Change::Added(window) => Event::WindowAdded(window),
            Change::Changed(window) => Event::WindowChanged(window),
        });
    }

    pub(crate) fn commit_workspaces(&mut self) {
        for workspace in self.workspaces.pending_values() {
            workspace.output = self
                .group_of
                .get(&workspace.id)
                .and_then(|group| self.groups.get(group))
                // The group enters every `wl_output` of this connection, GDK's too; only
                // ours carry a name this client has read.
                .and_then(|outputs| {
                    outputs
                        .iter()
                        .find_map(|output| self.output_names.get(output))
                })
                .cloned();
        }
        for change in self.workspaces.commit_all() {
            self.events.push(match change {
                Change::Added(workspace) => Event::WorkspaceAdded(workspace),
                Change::Changed(workspace) => Event::WorkspaceChanged(workspace),
            });
        }
    }

    /// `Client::own_compositor`, for the modules that bind at the first call.
    pub(crate) fn own_compositor(&self) -> bool {
        self.globals.own_compositor
    }

    pub(crate) fn ext_workspaces(&self) -> Vec<(WorkspaceId, ExtWorkspaceHandleV1)> {
        self.workspace_handles
            .iter()
            .map(|(id, handles)| (*id, handles.ext.clone()))
            .collect()
    }

    /// athanor_workspace_tiling_v1 has no `done`: the state goes into both copies of the
    /// workspace, and a reader that has seen it gets that value alone at once. What else is
    /// pending still waits for the manager's `done`; a workspace no reader has seen waits whole.
    pub(crate) fn set_workspace_tiling(&mut self, id: WorkspaceId, tiling: Option<Tiling>) {
        self.amend_workspace(id, |workspace| workspace.tiling = tiling);
    }

    /// As `set_workspace_tiling`, for every value that comes with no `done`: athanor_workspace_v1's
    /// pin and capabilities too.
    pub(crate) fn amend_workspace(&mut self, id: WorkspaceId, change: impl Fn(&mut Workspace)) {
        let Some(workspace) = self.workspaces.pending(&id) else {
            return;
        };
        change(workspace);
        if let Some(seen) = self.workspaces.committed(&id) {
            let before = seen.clone();
            change(seen);
            if *seen != before {
                let seen = seen.clone();
                self.events.push(Event::WorkspaceChanged(seen));
            }
        }
    }

    /// `Ok` when the workspace, as a reader has seen it, allows `action`, which `can` reads from
    /// its capabilities.
    pub(crate) fn allows(
        &self,
        id: WorkspaceId,
        can: fn(&WorkspaceCapabilities) -> bool,
        action: &'static str,
    ) -> Result<(), Error> {
        let workspace = self
            .workspaces
            .values()
            .find(|workspace| workspace.id == id)
            .ok_or(Error::NoWorkspace)?;
        if can(&workspace.capabilities) {
            Ok(())
        } else {
            Err(Error::NotAllowed(action))
        }
    }

    /// The name this client read for `output`, as `Window::outputs` holds it.
    pub(crate) fn output_name(&self, output: &wl_output::WlOutput) -> Option<&String> {
        self.output_names.get(&output.id())
    }

    /// The `wl_output` of the workspace's group that this client named: the workspace's own.
    pub(crate) fn workspace_output(&self, id: WorkspaceId) -> Option<wl_output::WlOutput> {
        let outputs = self.groups.get(self.group_of.get(&id)?)?;
        self.outputs
            .values()
            .find(|output| {
                outputs.contains(&output.id()) && self.output_names.contains_key(&output.id())
            })
            .cloned()
    }

    pub(crate) fn set_accessibility(&mut self, next: Accessibility) {
        if next != self.accessibility {
            self.accessibility = next;
            self.events.push(Event::Accessibility(next));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == wl_output::WlOutput::interface().name => {
                state.bind_output(registry, qh, name, version);
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(output) = state.outputs.remove(&name) {
                    state.output_names.remove(&output.id());
                    state.output_modes.remove(&output.id());
                    if output.version() >= 3 {
                        output.release();
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mode = state.output_modes.entry(output.id()).or_default();
        match event {
            wl_output::Event::Name { name } => {
                state.output_names.insert(output.id(), name);
            }
            wl_output::Event::Mode {
                flags: WEnum::Value(flags),
                width,
                height,
                ..
            } if flags.contains(wl_output::Mode::Current) => mode.size = (width, height),
            wl_output::Event::Scale { factor } => mode.scale = factor,
            wl_output::Event::Geometry {
                transform: WEnum::Value(transform),
                ..
            } => mode.transform = Some(transform),
            _ => {}
        }
    }
}

/// What `wl_output` says of an output's size: its current mode, scale and transform.
#[derive(Clone, Copy, Debug, Default)]
struct OutputMode {
    size: (i32, i32),
    scale: i32,
    transform: Option<wl_output::Transform>,
}

impl OutputMode {
    /// The logical size: the mode turned by the transform, divided by the scale.
    fn logical(self) -> (i32, i32) {
        use wl_output::Transform;
        let (width, height) = self.size;
        let (width, height) = match self.transform {
            Some(Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270) => {
                (height, width)
            }
            _ => (width, height),
        };
        let scale = self.scale.max(1);
        (width / scale, height / scale)
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(capabilities),
        } = event
        else {
            return;
        };
        if capabilities.contains(wl_seat::Capability::Keyboard) && state.keyboard.is_none() {
            let keyboard = seat.get_keyboard(qh, ());
            if let Some(manager) = &state.globals.keyboard_layouts {
                state.keyboard_layout = Some(manager.get_keyboard_layout(&keyboard, qh, ()));
            }
            crate::keyboard_group::watch(state, &keyboard, qh);
            state.keyboard = Some(keyboard);
        }
    }
}

fn read_keymap(fd: OwnedFd, size: u32) -> std::io::Result<String> {
    if size > MAX_KEYMAP {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!("a keymap of {size} bytes is beyond the limit of {MAX_KEYMAP}"),
        ));
    }
    let mut bytes = vec![0; size as usize];
    File::from(fd).read_exact_at(&mut bytes, 0)?;
    let text = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    Ok(String::from_utf8_lossy(text).into_owned())
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_keyboard::Event::Keymap { format, fd, size } = event else {
            return;
        };
        if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
            return;
        }
        match read_keymap(fd, size) {
            Ok(text) => state.keymap_layouts(keymap::layout_names(&text)),
            Err(err) => tracing::warn!("the keymap could not be read: {err}"),
        }
    }
}

impl Dispatch<ZcosmicKeyboardLayoutV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZcosmicKeyboardLayoutV1,
        event: zcosmic_keyboard_layout_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let zcosmic_keyboard_layout_v1::Event::Group { group } = event;
        state.set_group(group);
    }
}

impl Dispatch<ExtForeignToplevelHandleV1, WindowId> for State {
    fn event(
        state: &mut Self,
        _: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        id: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(window) = state.windows.pending(id) {
                    window.title = title;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(window) = state.windows.pending(id) {
                    window.app_id = app_id;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(change) = state.windows.commit(id) {
                    state.push_window(change);
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                // A capture ends before the handle it was made from does.
                #[cfg(feature = "capture")]
                state.captures.retain(|_, capture| {
                    if capture.window != Some(*id) {
                        return true;
                    }
                    capture.wake();
                    false
                });
                crate::workspace_controls::forget_window(state, id);
                if let Some(toplevel) = state.toplevels.remove(id) {
                    if let Some(cosmic) = toplevel.cosmic {
                        cosmic.destroy();
                    }
                    if let Some(athanor) = toplevel.athanor {
                        athanor.destroy();
                    }
                    toplevel.ext.destroy();
                }
                if state.windows.remove(id) {
                    state.events.push(Event::WindowRemoved(*id));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicToplevelInfoV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZcosmicToplevelInfoV1,
        event: zcosmic_toplevel_info_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zcosmic_toplevel_info_v1::Event::Done = event {
            for change in state.windows.commit_all() {
                state.push_window(change);
            }
        }
    }

    // Version 1 announced toplevels itself; a client binding version 2 never receives it.
    event_created_child!(State, ZcosmicToplevelInfoV1, [
        zcosmic_toplevel_info_v1::EVT_TOPLEVEL_OPCODE => (ZcosmicToplevelHandleV1, WindowId(fresh()))
    ]);
}

impl Dispatch<ZcosmicToplevelHandleV1, WindowId> for State {
    fn event(
        state: &mut Self,
        _: &ZcosmicToplevelHandleV1,
        event: zcosmic_toplevel_handle_v1::Event,
        id: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zcosmic_toplevel_handle_v1::Event::State { state: array } => {
                if let Some(window) = state.windows.pending(id) {
                    window.state = WindowState::from_cosmic(&array);
                }
            }
            zcosmic_toplevel_handle_v1::Event::OutputEnter { output } => {
                state.output_enter(id, &output);
            }
            zcosmic_toplevel_handle_v1::Event::OutputLeave { output } => {
                state.output_leave(id, &output);
            }
            _ => {}
        }
    }
}

impl Dispatch<AthanorToplevelStateV1, WindowId> for State {
    fn event(
        state: &mut Self,
        _: &AthanorToplevelStateV1,
        event: athanor_toplevel_state_v1::Event,
        id: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            athanor_toplevel_state_v1::Event::State { state: flags } => {
                let flags = match flags {
                    WEnum::Value(flags) => flags.bits(),
                    WEnum::Unknown(flags) => flags,
                };
                if let Some(window) = state.windows.pending(id) {
                    window.state = WindowState::from_athanor(flags);
                }
            }
            athanor_toplevel_state_v1::Event::OutputEnter { output } => {
                state.output_enter(id, &output);
            }
            athanor_toplevel_state_v1::Event::OutputLeave { output } => {
                state.output_leave(id, &output);
            }
            athanor_toplevel_state_v1::Event::Done => {
                if let Some(change) = state.windows.commit(id) {
                    state.push_window(change);
                }
            }
        }
    }
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        group: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_group_handle_v1::Event::OutputEnter { output } => {
                if let Some(outputs) = state.groups.get_mut(&group.id()) {
                    outputs.push(output.id());
                }
            }
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => {
                if let Some(outputs) = state.groups.get_mut(&group.id()) {
                    outputs.retain(|entered| *entered != output.id());
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => {
                if let Some(&id) = workspace.data::<WorkspaceId>() {
                    state.group_of.insert(id, group.id());
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                if let Some(id) = workspace.data::<WorkspaceId>() {
                    if state.group_of.get(id) == Some(&group.id()) {
                        state.group_of.remove(id);
                    }
                }
            }
            ext_workspace_group_handle_v1::Event::Removed => {
                state.groups.remove(&group.id());
                group.destroy();
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, WorkspaceId> for State {
    fn event(
        state: &mut Self,
        _: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        id: &WorkspaceId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_handle_v1::Event::Name { name } => {
                if let Some(workspace) = state.workspaces.pending(id) {
                    workspace.name = name;
                }
            }
            ext_workspace_handle_v1::Event::State { state: bits } => {
                if let Some(workspace) = state.workspaces.pending(id) {
                    workspace.active =
                        u32::from(bits) & ext_workspace_handle_v1::State::Active.bits() != 0;
                }
            }
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                if let Some(workspace) = state.workspaces.pending(id) {
                    workspace.coordinates = coordinates
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|chunk| u32::from_ne_bytes(*chunk))
                        .collect();
                }
            }
            ext_workspace_handle_v1::Event::Capabilities { capabilities } => {
                if let Some(workspace) = state.workspaces.pending(id) {
                    workspace.capabilities.activate = u32::from(capabilities)
                        & ext_workspace_handle_v1::WorkspaceCapabilities::Activate.bits()
                        != 0;
                }
            }
            ext_workspace_handle_v1::Event::Removed => {
                crate::workspace_tiling::forget(state, id);
                crate::workspace_controls::forget_workspace(state, id);
                if let Some(handles) = state.workspace_handles.remove(id) {
                    if let Some(cosmic) = handles.cosmic {
                        cosmic.destroy();
                    }
                    handles.ext.destroy();
                }
                state.group_of.remove(id);
                if state.workspaces.remove(id) {
                    state.events.push(Event::WorkspaceRemoved(*id));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZcosmicWorkspaceHandleV2, WorkspaceId> for State {
    fn event(
        state: &mut Self,
        _: &ZcosmicWorkspaceHandleV2,
        event: zcosmic_workspace_handle_v2::Event,
        id: &WorkspaceId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zcosmic_workspace_handle_v2::Event::TilingState { state: tiling } = event {
            if let Some(workspace) = state.workspaces.pending(id) {
                workspace.tiling = match tiling {
                    WEnum::Value(TilingState::FloatingOnly) => Some(Tiling::Floating),
                    WEnum::Value(TilingState::TilingEnabled) => Some(Tiling::Tiled),
                    WEnum::Unknown(_) => None,
                };
            }
        }
    }
}

/// Globals and objects whose events this client does not read.
macro_rules! ignore_events {
    ($($proxy:ty),* $(,)?) => {$(
        impl Dispatch<$proxy, ()> for State {
            fn event(
                _: &mut Self,
                _: &$proxy,
                _: <$proxy as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    )*};
}

ignore_events!(
    ZcosmicToplevelManagerV1,
    ZcosmicWorkspaceManagerV2,
    ZcosmicKeyboardLayoutManagerV1,
    WpSecurityContextManagerV1,
    WpSecurityContextV1,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_full_socket_is_tolerated() {
        let io = |kind| Err(WaylandError::Io(std::io::Error::from(kind)));
        assert!(tolerate_would_block(Ok(())).is_ok());
        assert!(tolerate_would_block(io(ErrorKind::WouldBlock)).is_ok());
        assert!(tolerate_would_block(io(ErrorKind::BrokenPipe)).is_err());
        assert!(tolerate_would_block(io(ErrorKind::ConnectionReset)).is_err());
    }

    #[test]
    fn the_logical_size_turns_with_the_transform_and_divides_by_the_scale() {
        use wl_output::Transform;
        let mode = |transform, scale| OutputMode {
            size: (2560, 1600),
            scale,
            transform,
        };
        assert_eq!(mode(None, 0).logical(), (2560, 1600));
        assert_eq!(mode(Some(Transform::Normal), 2).logical(), (1280, 800));
        assert_eq!(mode(Some(Transform::_90), 2).logical(), (800, 1280));
        assert_eq!(mode(Some(Transform::Flipped270), 1).logical(), (1600, 2560));
        assert_eq!(mode(Some(Transform::_180), 1).logical(), (2560, 1600));
        assert_eq!(OutputMode::default().logical(), (0, 0));
    }

    /// athanor-sulphur's tiling comes with no `done`: a change is current, and news, at once.
    #[test]
    fn a_tiling_state_is_a_workspace_change_at_once() {
        let id = WorkspaceId(1);
        let mut state = State::default();
        state.workspaces.insert(
            id,
            Workspace {
                id,
                name: "1".to_owned(),
                active: true,
                tiling: None,
                output: Some("DP-1".to_owned()),
                coordinates: Vec::new(),
                pinned: false,
                capabilities: WorkspaceCapabilities::default(),
            },
        );
        state.workspaces.commit_all();
        // A workspace no reader has seen yet: its state waits for the workspace's `done`.
        let unseen = WorkspaceId(2);
        state.workspaces.insert(
            unseen,
            Workspace {
                id: unseen,
                name: "2".to_owned(),
                active: false,
                tiling: None,
                output: None,
                coordinates: Vec::new(),
                pinned: false,
                capabilities: WorkspaceCapabilities::default(),
            },
        );
        state.set_workspace_tiling(id, Some(Tiling::Tiled));
        state.set_workspace_tiling(id, Some(Tiling::Tiled));
        state.set_workspace_tiling(unseen, Some(Tiling::Floating));
        state.set_workspace_tiling(WorkspaceId(3), Some(Tiling::Floating));
        let tilings: Vec<_> = state
            .events
            .iter()
            .map(|event| match event {
                Event::WorkspaceChanged(workspace) => (workspace.id, workspace.tiling),
                other => panic!("not a workspace change: {other:?}"),
            })
            .collect();
        assert_eq!(tilings, [(id, Some(Tiling::Tiled))]);
        let seen = state.workspaces.values().find(|w| w.id == id);
        assert_eq!(seen.and_then(|w| w.output.as_deref()), Some("DP-1"));
        let added: Vec<_> = state
            .workspaces
            .commit_all()
            .into_iter()
            .map(|change| match change {
                Change::Added(workspace) => (workspace.id, workspace.tiling),
                Change::Changed(workspace) => panic!("not new: {workspace:?}"),
            })
            .collect();
        assert_eq!(added, [(unseen, Some(Tiling::Floating))]);
    }

    #[test]
    fn a_tiling_state_does_not_commit_what_waits_for_done() {
        let id = WorkspaceId(1);
        let mut state = State::default();
        state.workspaces.insert(
            id,
            Workspace {
                id,
                name: "1".to_owned(),
                active: true,
                tiling: None,
                output: None,
                coordinates: Vec::new(),
                pinned: false,
                capabilities: WorkspaceCapabilities::default(),
            },
        );
        state.workspaces.commit_all();
        // ext-workspace-v1 renames it; the manager's `done` has not come yet.
        if let Some(workspace) = state.workspaces.pending(&id) {
            workspace.name = "one".to_owned();
        }
        state.set_workspace_tiling(id, Some(Tiling::Tiled));
        let seen: Vec<_> = state
            .events
            .iter()
            .map(|event| match event {
                Event::WorkspaceChanged(workspace) => (workspace.name.as_str(), workspace.tiling),
                other => panic!("not a workspace change: {other:?}"),
            })
            .collect();
        assert_eq!(seen, [("1", Some(Tiling::Tiled))]);
        let done: Vec<_> = state
            .workspaces
            .commit_all()
            .into_iter()
            .map(|change| match change {
                Change::Changed(workspace) => (workspace.name, workspace.tiling),
                Change::Added(workspace) => panic!("not seen: {workspace:?}"),
            })
            .collect();
        assert_eq!(done, [("one".to_owned(), Some(Tiling::Tiled))]);
    }

    fn connect_async(connection: &Connection) -> Result<Client, Error> {
        glib::MainContext::default().block_on(Client::connect_without_workspaces_async(
            connection,
            Duration::from_secs(5),
        ))
    }

    /// A compositor that answers: the asynchronous connection reads its globals as the
    /// blocking one does, and binds no window global.
    #[test]
    fn an_answering_compositor_connects_without_blocking() {
        let _context = crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let offered = &[
            crate::windows::tests::TOPLEVEL_LIST,
            "athanor_toplevel_manager_v1",
        ];
        let (_connection, client, bound) =
            crate::windows::tests::connect_with(offered, connect_async);
        assert!(
            client.own_compositor(),
            "athanor_toplevel_manager_v1 is offered"
        );
        assert!(!client.is_closed());
        let bound = bound.lock().expect("lock").clone();
        assert!(
            !bound
                .iter()
                .any(|i| i == crate::windows::tests::TOPLEVEL_LIST),
            "{bound:?}"
        );
    }

    /// A compositor that accepts the connection and never answers (#1562): the asynchronous
    /// connection fails within its deadline while the main loop runs a timer, and shuts the
    /// socket down, which ends the worker's wait.
    #[test]
    fn a_silent_compositor_fails_the_connection_in_time_while_the_loop_runs() {
        use std::io::Read;
        use std::time::Instant;

        let _context = crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (ours, mut theirs) = UnixStream::pair().expect("socket pair");
        let connection = Connection::from_socket(ours).expect("connection");
        let ticks = Rc::new(Cell::new(0u32));
        let counted = ticks.clone();
        let timer = glib::timeout_add_local(Duration::from_millis(10), move || {
            counted.set(counted.get() + 1);
            glib::ControlFlow::Continue
        });
        let start = Instant::now();
        let connected = glib::MainContext::default().block_on(
            Client::connect_without_workspaces_async(&connection, Duration::from_millis(300)),
        );
        let elapsed = start.elapsed();
        timer.remove();
        match connected {
            Err(Error::Connection(why)) => assert!(why.contains("did not answer"), "{why}"),
            Err(other) => panic!("not a timeout: {other}"),
            Ok(_) => panic!("a silent compositor connected"),
        }
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
        assert!(
            ticks.get() > 0,
            "the main loop ran no timer while connecting"
        );
        // The socket is shut down while `connection` still lives: past the requests the client
        // sent, the compositor's end reads the end of the stream.
        theirs
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("read timeout");
        let mut sent = Vec::new();
        theirs
            .read_to_end(&mut sent)
            .expect("the socket is shut down");
        assert!(!sent.is_empty(), "the client asked for the registry");
        drop(connection);
    }
}
