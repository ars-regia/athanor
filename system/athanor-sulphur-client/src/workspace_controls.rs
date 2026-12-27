//! athanor-sulphur's control of the workspaces and of their windows, the overview's
//! (doc_own_stack.md decision 32; doc_overview.md OV3 as amended on 2026-10-31): one
//! `athanor_workspace_v1` per workspace of ext-workspace-v1, one `athanor_workspace_window_v1`
//! per window of the toplevel list, and the capture source of a workspace (OV32). This crate
//! binds the manager at `Client::workspace_controls`, so a client that never calls it never binds
//! it, and its windows' workspaces and places, the pin and the capabilities `pin` and `reorder`
//! stay empty or false. Every name of it in this crate is in this file.

#[cfg(feature = "capture")]
use std::cell::Cell;
use std::collections::HashMap;

use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1;
use wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1::ExtWorkspaceHandleV1;

#[cfg(feature = "capture")]
use crate::capture::Picture;
use crate::connection::{bind, Client, Error, State};
use crate::model::{Rect, WindowId, WorkspaceId};
use crate::protocols::workspace_controls::client::{
    athanor_workspace_manager_v1::AthanorWorkspaceManagerV1,
    athanor_workspace_v1::{self, AthanorWorkspaceV1},
    athanor_workspace_window_v1::{self, AthanorWorkspaceWindowV1},
};

const MANAGER: &str = "athanor_workspace_manager_v1";

/// athanor-sulphur's manager, bound at the first `Client::workspace_controls`, and the object of
/// each workspace and of each window.
#[derive(Default)]
pub(crate) struct Globals {
    manager: Option<AthanorWorkspaceManagerV1>,
    workspaces: HashMap<WorkspaceId, AthanorWorkspaceV1>,
    windows: HashMap<WindowId, AthanorWorkspaceWindowV1>,
}

/// The overview's actions on the workspaces and on their windows (`Client::workspace_controls`).
/// One per opening of the overview: a workspace capture that falls back to its windows' is
/// logged once per value.
pub struct WorkspaceControls<'a> {
    client: &'a Client,
    #[cfg(feature = "capture")]
    fell_back: Cell<bool>,
}

/// A workspace's miniature (doc_overview.md OV32).
#[cfg(feature = "capture")]
#[derive(Clone, Debug)]
pub enum WorkspacePicture {
    /// The workspace's own capture: its windows as its output draws them, no layer surface and no
    /// pointer, transparent behind them, at the size of its output in pixels.
    Workspace(Picture),
    /// The capture of each of its windows that could be taken, for a workspace whose own capture
    /// failed or was refused, in the order of `Client::windows`. A window left out is drawn
    /// schematically (decision 2).
    Windows(Vec<(WindowId, Picture)>),
}

impl Client {
    /// The control of the workspaces and of their windows. The first call binds the manager,
    /// makes the object of every workspace and of every window the client knows, and of each
    /// that comes later, and reads their state: from then on `Window::workspaces`,
    /// `Window::geometry`, `Workspace::pinned` and the capabilities `pin` and `reorder` are the
    /// compositor's. [`Error::Unavailable`] where the compositor does not grant the manager, which
    /// is looked for again at the next call.
    pub fn workspace_controls(&self) -> Result<WorkspaceControls<'_>, Error> {
        self.live()?;
        let bound_now = {
            let mut state = self.inner.state.borrow_mut();
            let state = &mut *state;
            let qh = &self.inner.qh;
            if state.globals.workspace_controls.manager.is_some() {
                false
            } else {
                state.globals.workspace_controls.manager = bind(&self.inner.registry, qh, 1..=1);
                if state.globals.workspace_controls.manager.is_none() {
                    return Err(Error::Unavailable(MANAGER));
                }
                for (id, workspace) in state.ext_workspaces() {
                    watch_workspace(state, id, &workspace, qh);
                }
                let toplevels: Vec<_> = state
                    .toplevels
                    .iter()
                    .map(|(id, toplevel)| (*id, toplevel.ext.clone()))
                    .collect();
                for (id, toplevel) in toplevels {
                    watch_window(state, id, &toplevel, qh);
                }
                true
            }
        };
        if bound_now {
            // Two blocking roundtrips with no bound on the wait, as `connect` and `watch_windows`
            // make: the overview calls this once, when it starts.
            self.announce()?;
        }
        Ok(WorkspaceControls {
            client: self,
            #[cfg(feature = "capture")]
            fell_back: Cell::new(false),
        })
    }
}

impl WorkspaceControls<'_> {
    /// Moves `window` to `workspace`, on that workspace's own output: it leaves every other
    /// workspace it was on.
    pub fn move_to_workspace(&self, window: WindowId, workspace: WorkspaceId) -> Result<(), Error> {
        self.client.live()?;
        {
            let state = self.client.inner.state.borrow();
            let object = state
                .globals
                .workspace_controls
                .windows
                .get(&window)
                .ok_or(Error::NoWindow)?;
            let handles = state
                .workspace_handles
                .get(&workspace)
                .ok_or(Error::NoWorkspace)?;
            let output = state
                .workspace_output(workspace)
                .ok_or(Error::InvalidArgument("the workspace has no output"))?;
            object.move_to_workspace(&handles.ext, &output);
        }
        self.client.flush()
    }

    /// Places `workspace` just before `other`, among its output's workspaces.
    pub fn move_workspace_before(
        &self,
        workspace: WorkspaceId,
        other: WorkspaceId,
    ) -> Result<(), Error> {
        self.reorder(workspace, other, true)
    }

    /// Places `workspace` just after `other`, among its output's workspaces.
    pub fn move_workspace_after(
        &self,
        workspace: WorkspaceId,
        other: WorkspaceId,
    ) -> Result<(), Error> {
        self.reorder(workspace, other, false)
    }

    /// Keeps `workspace` when its last window leaves it, for the session, or lets it go.
    pub fn set_pinned(&self, workspace: WorkspaceId, pinned: bool) -> Result<(), Error> {
        self.client.live()?;
        {
            let state = self.client.inner.state.borrow();
            state.allows(workspace, |can| can.pin, "pin")?;
            let object = object_of(&state, workspace)?;
            if pinned {
                object.pin();
            } else {
                object.unpin();
            }
        }
        self.client.flush()
    }

    fn reorder(
        &self,
        workspace: WorkspaceId,
        other: WorkspaceId,
        before: bool,
    ) -> Result<(), Error> {
        self.client.live()?;
        {
            let state = self.client.inner.state.borrow();
            state.allows(workspace, |can| can.reorder, "reorder")?;
            let object = object_of(&state, workspace)?;
            let other = &state
                .workspace_handles
                .get(&other)
                .ok_or(Error::NoWorkspace)?
                .ext;
            if before {
                object.move_before(other);
            } else {
                object.move_after(other);
            }
        }
        self.client.flush()
    }

    /// The miniature of `workspace`: its own capture, else its windows' (doc_overview.md OV32).
    /// The first fallback of this value is logged at debug. Only a workspace that is gone, or a
    /// client that closed, is an error.
    #[cfg(feature = "capture")]
    pub async fn capture_workspace(
        &self,
        workspace: WorkspaceId,
    ) -> Result<WorkspacePicture, Error> {
        match self.capture_whole(workspace).await {
            Ok(picture) => return Ok(WorkspacePicture::Workspace(picture)),
            Err(err @ (Error::NoWorkspace | Error::Closed)) => return Err(err),
            Err(err) => {
                if !self.fell_back.replace(true) {
                    tracing::debug!("a workspace is drawn from its windows' captures: {err}");
                }
            }
        }
        let windows: Vec<WindowId> = self
            .client
            .windows()
            .into_iter()
            .filter(|window| window.workspaces.contains(&workspace))
            .map(|window| window.id)
            .collect();
        let mut pictures = Vec::new();
        for window in windows {
            match self.client.capture_pixels(window).await {
                Ok(picture) => pictures.push((window, picture)),
                Err(err) => {
                    tracing::debug!("a window of the workspace is drawn without its capture: {err}")
                }
            }
        }
        Ok(WorkspacePicture::Windows(pictures))
    }

    #[cfg(feature = "capture")]
    async fn capture_whole(&self, workspace: WorkspaceId) -> Result<Picture, Error> {
        self.client.live()?;
        let (source, manager) = {
            let mut state = self.client.inner.state.borrow_mut();
            let state = &mut *state;
            let handle = state
                .workspace_handles
                .get(&workspace)
                .ok_or(Error::NoWorkspace)?
                .ext
                .clone();
            let sources = state
                .globals
                .workspace_controls
                .manager
                .clone()
                .ok_or(Error::Unavailable(MANAGER))?;
            let (registry, qh) = (&self.client.inner.registry, &self.client.inner.qh);
            let manager = crate::capture::copy_manager(state, registry, qh)?;
            (sources.get_capture_source(&handle, qh, ()), manager)
        };
        self.client.capture_from(None, source, &manager).await
    }
}

/// The object of `workspace`, once the manager is bound.
fn object_of(state: &State, workspace: WorkspaceId) -> Result<&AthanorWorkspaceV1, Error> {
    let globals = &state.globals.workspace_controls;
    if globals.manager.is_none() {
        return Err(Error::Unavailable(MANAGER));
    }
    globals.workspaces.get(&workspace).ok_or(Error::NoWorkspace)
}

/// Asks for the object of `workspace` when the manager is bound: at the first call, or when the
/// workspace comes after it.
pub(crate) fn watch_workspace(
    state: &mut State,
    id: WorkspaceId,
    workspace: &ExtWorkspaceHandleV1,
    qh: &QueueHandle<State>,
) {
    let globals = &mut state.globals.workspace_controls;
    if let Some(manager) = &globals.manager {
        // One object per workspace: a second is the manager's already_made error.
        globals
            .workspaces
            .entry(id)
            .or_insert_with(|| manager.get_workspace(workspace, qh, id));
    }
}

/// Asks for the object of `window` when the manager is bound, as `watch_workspace`.
pub(crate) fn watch_window(
    state: &mut State,
    id: WindowId,
    toplevel: &ExtForeignToplevelHandleV1,
    qh: &QueueHandle<State>,
) {
    let globals = &mut state.globals.workspace_controls;
    if let Some(manager) = &globals.manager {
        globals
            .windows
            .entry(id)
            .or_insert_with(|| manager.get_workspace_window(toplevel, qh, id));
    }
}

/// Destroys the workspace's object, when its workspace is removed.
pub(crate) fn forget_workspace(state: &mut State, id: &WorkspaceId) {
    if let Some(object) = state.globals.workspace_controls.workspaces.remove(id) {
        object.destroy();
    }
}

/// Destroys the window's object, when its window closes.
pub(crate) fn forget_window(state: &mut State, id: &WindowId) {
    if let Some(object) = state.globals.workspace_controls.windows.remove(id) {
        object.destroy();
    }
}

impl Dispatch<AthanorWorkspaceV1, WorkspaceId> for State {
    fn event(
        state: &mut Self,
        _: &AthanorWorkspaceV1,
        event: athanor_workspace_v1::Event,
        id: &WorkspaceId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            athanor_workspace_v1::Event::State { state: flags } => {
                let pinned = u32::from(flags) & athanor_workspace_v1::State::Pinned.bits() != 0;
                state.amend_workspace(*id, |workspace| workspace.pinned = pinned);
            }
            athanor_workspace_v1::Event::Capabilities { capabilities } => {
                let bits = u32::from(capabilities);
                let pin = bits & athanor_workspace_v1::Capabilities::Pin.bits() != 0;
                let reorder = bits & athanor_workspace_v1::Capabilities::Move.bits() != 0;
                state.amend_workspace(*id, |workspace| {
                    workspace.capabilities.pin = pin;
                    workspace.capabilities.reorder = reorder;
                });
            }
            // The workspace's own `removed` follows; the object sends nothing more.
            athanor_workspace_v1::Event::Removed => forget_workspace(state, id),
        }
    }
}

impl Dispatch<AthanorWorkspaceWindowV1, WindowId> for State {
    fn event(
        state: &mut Self,
        _: &AthanorWorkspaceWindowV1,
        event: athanor_workspace_window_v1::Event,
        id: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            athanor_workspace_window_v1::Event::WorkspaceEnter { workspace } => {
                let (Some(&entered), Some(window)) =
                    (workspace.data::<WorkspaceId>(), state.windows.pending(id))
                else {
                    return;
                };
                if !window.workspaces.contains(&entered) {
                    window.workspaces.push(entered);
                }
            }
            athanor_workspace_window_v1::Event::WorkspaceLeave { workspace } => {
                let (Some(left), Some(window)) =
                    (workspace.data::<WorkspaceId>(), state.windows.pending(id))
                else {
                    return;
                };
                window.workspaces.retain(|on| on != left);
            }
            athanor_workspace_window_v1::Event::Geometry {
                output,
                x,
                y,
                width,
                height,
            } => {
                // An output bound by another reader of the connection has no name this client read.
                let Some(name) = state.output_name(&output).cloned() else {
                    return;
                };
                let Some(window) = state.windows.pending(id) else {
                    return;
                };
                window.geometry.retain(|(on, _)| *on != name);
                if width > 0 && height > 0 {
                    window.geometry.push((
                        name,
                        Rect {
                            x,
                            y,
                            width,
                            height,
                        },
                    ));
                }
            }
            athanor_workspace_window_v1::Event::Done => {
                if let Some(change) = state.windows.commit(id) {
                    state.push_window(change);
                }
            }
        }
    }
}

delegate_noop!(State: AthanorWorkspaceManagerV1);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::windows::tests::{message, string};
    use crate::{Workspace, WorkspaceCapabilities};
    use std::collections::HashSet;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::{Arc, Mutex};
    use wayland_client::Connection;

    // The compositor numbers its objects from 0xff000000 without a gap, in the order it makes
    // them: the group and the workspaces when the client connects, the window when it watches.
    const GROUP: u32 = 0xff00_0000;
    /// The workspaces in the compositor's first order; the last is the empty one an output keeps
    /// last, which cannot move.
    const WORKSPACES: [u32; 3] = [0xff00_0001, 0xff00_0002, 0xff00_0003];
    const TOPLEVEL: u32 = 0xff00_0004;
    const WINDOW_GLOBALS: [&str; 2] = [
        "ext_foreign_toplevel_list_v1",
        "athanor_toplevel_manager_v1",
    ];
    const WORKSPACE_GLOBALS: [&str; 3] = ["wl_output", "ext_workspace_manager_v1", MANAGER];

    fn uint(value: u32) -> [u8; 4] {
        value.to_ne_bytes()
    }

    /// A compositor speaking the wire protocol of ext-workspace-v1 and athanor-workspace-v1 as
    /// athanor-sulphur does, on one output with three workspaces and one window: what it was
    /// asked, by interface and opcode, and what it answers. A capture session gives a 4x4 frame,
    /// or, with `refuse_workspaces`, is stopped when its source is a workspace's.
    #[derive(Default)]
    struct Compositor {
        offered: Vec<&'static str>,
        asked: Arc<Mutex<Vec<(&'static str, u32)>>>,
        bound: Arc<Mutex<Vec<String>>>,
        objects: HashMap<u32, &'static str>,
        registry: Option<u32>,
        output: Option<u32>,
        manager: Option<u32>,
        /// The workspace of each athanor_workspace_v1 object.
        workspace_of: HashMap<u32, u32>,
        window_object: Option<u32>,
        order: Vec<u32>,
        active: u32,
        activating: Option<u32>,
        pinned: HashSet<u32>,
        window_on: Vec<u32>,
        refuse_workspaces: bool,
        workspace_sources: HashSet<u32>,
    }

    impl Compositor {
        fn new(offered: &[&'static str], sticky: bool) -> Self {
            Self {
                offered: offered.to_vec(),
                order: WORKSPACES.to_vec(),
                active: WORKSPACES[0],
                window_on: if sticky {
                    WORKSPACES[..2].to_vec()
                } else {
                    vec![WORKSPACES[0]]
                },
                objects: WORKSPACES
                    .iter()
                    .map(|w| (*w, "ext_workspace_handle_v1"))
                    .chain([
                        (TOPLEVEL, "ext_foreign_toplevel_handle_v1"),
                        (GROUP, "ext_workspace_group_handle_v1"),
                    ])
                    .collect(),
                ..Self::default()
            }
        }

        fn serve(mut self, mut stream: UnixStream) {
            let mut header = [0; 8];
            while stream.read_exact(&mut header).is_ok() {
                let word = |bytes: &[u8], at: usize| {
                    u32::from_ne_bytes(bytes[at..at + 4].try_into().expect("word"))
                };
                let (object, size_opcode) = (word(&header, 0), word(&header, 4));
                let mut body = vec![0; (size_opcode >> 16) as usize - 8];
                stream.read_exact(&mut body).expect("body");
                let args: Vec<u32> = (0..body.len() / 4).map(|i| word(&body, i * 4)).collect();
                let reply = self.answer(object, size_opcode & 0xffff, &body, &args);
                stream.write_all(&reply).expect("reply");
            }
        }

        /// The coordinates, the state and the capabilities of every workspace, and `done`.
        fn workspaces(&self) -> Vec<u8> {
            let mut out = Vec::new();
            for (at, workspace) in (0u32..).zip(&self.order) {
                out.extend(message(*workspace, 2, &[uint(4), uint(at)].concat()));
                out.extend(message(
                    *workspace,
                    3,
                    &uint(u32::from(*workspace == self.active)),
                ));
                out.extend(message(*workspace, 4, &uint(1)));
            }
            out.extend(message(self.manager.expect("the manager"), 2, &[]));
            out
        }

        /// An athanor_workspace_v1's state and capabilities: every workspace can be pinned, and
        /// all but the last move.
        fn workspace_object(&self, object: u32, workspace: u32) -> Vec<u8> {
            let last = self.order.last() == Some(&workspace);
            let mut out = message(
                object,
                0,
                &uint(u32::from(self.pinned.contains(&workspace))),
            );
            out.extend(message(object, 1, &uint(if last { 1 } else { 3 })));
            out
        }

        fn answer(&mut self, object: u32, opcode: u32, body: &[u8], args: &[u32]) -> Vec<u8> {
            let mut reply = Vec::new();
            let interface = self.objects.get(&object).copied();
            if let Some(interface) = interface {
                self.asked.lock().expect("lock").push((interface, opcode));
            }
            match (object, opcode, interface) {
                (1, 1, _) => {
                    let registry = args[0];
                    self.registry = Some(registry);
                    for (name, interface) in (1u32..).zip(&self.offered) {
                        let version = if *interface == "wl_output" { 4 } else { 1 };
                        let global = [&uint(name)[..], &string(interface), &uint(version)].concat();
                        reply.extend(message(registry, 0, &global));
                    }
                }
                (1, 0, _) => {
                    reply.extend(message(args[0], 0, &uint(0)));
                    reply.extend(message(1, 1, &uint(args[0])));
                }
                (id, 0, _) if Some(id) == self.registry => {
                    let length = args[1] as usize;
                    let interface = String::from_utf8_lossy(&body[8..8 + length - 1]).into_owned();
                    let new = args[(8 + length.next_multiple_of(4)) / 4 + 1];
                    let known = self.offered.iter().find(|i| **i == interface).copied();
                    if let Some(known) = known {
                        self.objects.insert(new, known);
                    }
                    match interface.as_str() {
                        "wl_output" => {
                            self.output = Some(new);
                            reply.extend(message(new, 4, &string("DP-1")));
                            reply.extend(message(new, 2, &[]));
                        }
                        "ext_foreign_toplevel_list_v1" => {
                            reply.extend(message(new, 0, &uint(TOPLEVEL)));
                            reply.extend(message(TOPLEVEL, 1, &[]));
                        }
                        "ext_workspace_manager_v1" => {
                            self.manager = Some(new);
                            reply.extend(message(new, 0, &uint(GROUP)));
                            for workspace in &self.order {
                                reply.extend(message(new, 1, &uint(*workspace)));
                            }
                            if let Some(output) = self.output {
                                reply.extend(message(GROUP, 1, &uint(output)));
                            }
                            for workspace in &self.order {
                                reply.extend(message(GROUP, 3, &uint(*workspace)));
                            }
                            reply.extend(self.workspaces());
                        }
                        _ => {}
                    }
                    self.bound.lock().expect("lock").push(interface);
                }
                (_, 1, Some(MANAGER)) => {
                    self.objects.insert(args[0], "athanor_workspace_v1");
                    self.workspace_of.insert(args[0], args[1]);
                    reply.extend(self.workspace_object(args[0], args[1]));
                }
                (_, 2, Some(MANAGER)) => {
                    self.objects.insert(args[0], "athanor_workspace_window_v1");
                    self.window_object = Some(args[0]);
                    for workspace in &self.window_on {
                        reply.extend(message(args[0], 0, &uint(*workspace)));
                    }
                    if let Some(output) = self.output {
                        let place = [output, 10, 20, 300, 200].map(uint).concat();
                        reply.extend(message(args[0], 2, &place));
                    }
                    reply.extend(message(args[0], 3, &[]));
                }
                (_, 3, Some(MANAGER)) => {
                    self.objects.insert(args[0], "ext_image_capture_source_v1");
                    self.workspace_sources.insert(args[0]);
                }
                (_, 0, Some("ext_foreign_toplevel_image_capture_source_manager_v1")) => {
                    self.objects.insert(args[0], "ext_image_capture_source_v1");
                }
                (_, 0, Some("ext_image_copy_capture_manager_v1")) => {
                    let session = args[0];
                    self.objects
                        .insert(session, "ext_image_copy_capture_session_v1");
                    if self.refuse_workspaces && self.workspace_sources.contains(&args[1]) {
                        reply.extend(message(session, 5, &[]));
                    } else {
                        reply.extend(message(session, 0, &[uint(4), uint(4)].concat()));
                        reply.extend(message(session, 1, &uint(0)));
                        reply.extend(message(session, 4, &[]));
                    }
                }
                (_, 0, Some("ext_image_copy_capture_session_v1")) => {
                    self.objects
                        .insert(args[0], "ext_image_copy_capture_frame_v1");
                }
                (_, 3, Some("ext_image_copy_capture_frame_v1")) => {
                    reply.extend(message(object, 3, &[]));
                }
                (_, 0 | 1, Some("athanor_workspace_v1")) => {
                    let workspace = self.workspace_of[&object];
                    if opcode == 0 {
                        self.pinned.insert(workspace);
                    } else {
                        self.pinned.remove(&workspace);
                    }
                    reply.extend(self.workspace_object(object, workspace));
                }
                (_, 2 | 3, Some("athanor_workspace_v1")) => {
                    let workspace = self.workspace_of[&object];
                    self.order.retain(|w| *w != workspace);
                    let at = self
                        .order
                        .iter()
                        .position(|w| *w == args[0])
                        .expect("other");
                    self.order.insert(at + usize::from(opcode == 3), workspace);
                    reply.extend(self.workspaces());
                }
                (_, 0, Some("athanor_workspace_window_v1")) if Some(args[1]) == self.output => {
                    for workspace in std::mem::take(&mut self.window_on) {
                        reply.extend(message(object, 1, &uint(workspace)));
                    }
                    self.window_on = vec![args[0]];
                    reply.extend(message(object, 0, &uint(args[0])));
                    reply.extend(message(object, 3, &[]));
                }
                (_, 1, Some("ext_workspace_handle_v1")) => self.activating = Some(object),
                (_, 0, Some("ext_workspace_manager_v1")) => {
                    if let Some(next) = self.activating.take() {
                        self.active = next;
                    }
                    reply.extend(self.workspaces());
                }
                _ => {}
            }
            reply
        }
    }

    struct Harness {
        _connection: Connection,
        client: Client,
        asked: Arc<Mutex<Vec<(&'static str, u32)>>>,
        bound: Arc<Mutex<Vec<String>>>,
        /// The compositor's end, to send an event the client did not ask for.
        events: UnixStream,
    }

    impl Harness {
        fn new(offered: &[&'static str], sticky: bool) -> Self {
            Self::with(Compositor::new(offered, sticky))
        }

        fn with(compositor: Compositor) -> Self {
            let (ours, theirs) = UnixStream::pair().expect("socket pair");
            let (asked, bound) = (compositor.asked.clone(), compositor.bound.clone());
            let events = theirs.try_clone().expect("clone");
            std::thread::spawn(move || compositor.serve(theirs));
            let connection = Connection::from_socket(ours).expect("connection");
            let client = Client::connect_wayland(&connection).expect("client");
            Self {
                _connection: connection,
                client,
                asked,
                bound,
                events,
            }
        }

        /// Every workspace, in the compositor's order.
        fn workspaces(&self) -> Vec<Workspace> {
            self.client.workspaces()
        }

        fn ids(&self) -> Vec<WorkspaceId> {
            self.workspaces().iter().map(|w| w.id).collect()
        }

        fn asked(&self, interface: &str, opcode: u32) -> usize {
            let asked = self.asked.lock().expect("lock");
            asked
                .iter()
                .filter(|(i, o)| *i == interface && *o == opcode)
                .count()
        }

        /// The client reads what the compositor sent.
        fn settle(&self) {
            self.client.announce().expect("roundtrip");
        }

        fn send(&self, events: &[u8]) {
            (&self.events).write_all(events).expect("send");
            self.settle();
        }
    }

    fn context() -> std::sync::MutexGuard<'static, ()> {
        crate::MAIN_CONTEXT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn every_global() -> Vec<&'static str> {
        WORKSPACE_GLOBALS
            .iter()
            .chain(&WINDOW_GLOBALS)
            .copied()
            .collect()
    }

    /// OV3 through ext-workspace-v1: `activate` and a commit; the workspace activated is the one
    /// active, every other is not, and nothing else of them changes.
    #[test]
    fn activating_a_workspace_changes_only_which_is_active() {
        let _context = context();
        let harness = Harness::new(&WORKSPACE_GLOBALS, false);
        let before = harness.workspaces();
        assert_eq!(
            before.iter().map(|w| w.active).collect::<Vec<_>>(),
            [true, false, false]
        );
        harness
            .client
            .activate_workspace(before[1].id)
            .expect("activate");
        harness.settle();
        assert_eq!(harness.asked("ext_workspace_handle_v1", 1), 1, "activate");
        assert_eq!(harness.asked("ext_workspace_manager_v1", 0), 1, "commit");
        let after = harness.workspaces();
        assert_eq!(
            after.iter().map(|w| w.active).collect::<Vec<_>>(),
            [false, true, false]
        );
        for (was, is) in before.iter().zip(&after) {
            assert_eq!(
                Workspace {
                    active: was.active,
                    ..is.clone()
                },
                *was
            );
        }
    }

    /// A window made known after the first `workspace_controls` gets its object too; it is on
    /// both workspaces a sticky window is on, at its place on the output, and moved, it is on the
    /// target alone.
    #[test]
    fn moving_a_window_leaves_it_in_the_target_alone_and_a_sticky_window_holds_several() {
        let _context = context();
        let harness = Harness::new(&every_global(), true);
        let controls = harness.client.workspace_controls().expect("granted");
        harness.client.watch_windows().expect("watch the windows");
        harness.settle();
        let ids = harness.ids();
        let window = harness.client.windows().pop().expect("a window");
        assert_eq!(window.workspaces, ids[..2], "sticky");
        assert_eq!(
            window.geometry,
            [(
                "DP-1".to_owned(),
                Rect {
                    x: 10,
                    y: 20,
                    width: 300,
                    height: 200
                }
            )]
        );
        controls.move_to_workspace(window.id, ids[2]).expect("move");
        harness.settle();
        assert_eq!(harness.asked("athanor_workspace_window_v1", 0), 1);
        let moved = harness.client.windows().pop().expect("a window");
        assert_eq!(moved.workspaces, [ids[2]], "the target alone");
    }

    /// `move_after` and `move_before` reorder the workspaces as the group's coordinates then say,
    /// which `Client::workspaces` follows; the pin is sent and read back.
    #[test]
    fn moving_a_workspace_matches_the_group_order_and_the_pin_round_trips() {
        let _context = context();
        let harness = Harness::new(&WORKSPACE_GLOBALS, false);
        let controls = harness.client.workspace_controls().expect("granted");
        let ids = harness.ids();
        controls
            .move_workspace_after(ids[0], ids[1])
            .expect("after");
        harness.settle();
        assert_eq!(harness.ids(), [ids[1], ids[0], ids[2]]);
        assert_eq!(
            harness
                .workspaces()
                .iter()
                .map(|w| w.coordinates.clone())
                .collect::<Vec<_>>(),
            [[0], [1], [2]]
        );
        controls
            .move_workspace_before(ids[0], ids[1])
            .expect("before");
        harness.settle();
        assert_eq!(harness.ids(), ids);

        for pinned in [true, false] {
            controls.set_pinned(ids[1], pinned).expect("pin");
            harness.settle();
            assert_eq!(harness.workspaces()[1].pinned, pinned);
        }
        assert_eq!(harness.asked("athanor_workspace_v1", 0), 1, "pin");
        assert_eq!(harness.asked("athanor_workspace_v1", 1), 1, "unpin");
    }

    /// The capabilities are the compositor's: before the controls, no pin and no move; after,
    /// every workspace pins and all but the one kept last move. An action a workspace does not
    /// allow is refused here and never sent.
    #[test]
    fn capabilities_mirror_the_grants_and_refuse_what_they_hide() {
        let _context = context();
        let harness = Harness::new(&WORKSPACE_GLOBALS, false);
        let none = WorkspaceCapabilities {
            activate: true,
            pin: false,
            reorder: false,
        };
        assert!(harness.workspaces().iter().all(|w| w.capabilities == none));
        let controls = harness.client.workspace_controls().expect("granted");
        let all = WorkspaceCapabilities {
            activate: true,
            pin: true,
            reorder: true,
        };
        let last = WorkspaceCapabilities {
            reorder: false,
            ..all
        };
        let capabilities: Vec<_> = harness
            .workspaces()
            .iter()
            .map(|w| w.capabilities)
            .collect();
        assert_eq!(capabilities, [all, all, last]);
        let ids = harness.ids();
        assert!(matches!(
            controls.move_workspace_before(ids[2], ids[0]),
            Err(Error::NotAllowed("reorder"))
        ));
        assert_eq!(harness.asked("athanor_workspace_v1", 2), 0);
    }

    /// Least privilege: a client the compositor does not grant the manager has no controls, binds
    /// nothing for them, and its workspaces neither pin nor move.
    #[test]
    fn an_ungranted_client_gets_no_controls() {
        let _context = context();
        let harness = Harness::new(&WORKSPACE_GLOBALS[..2], false);
        assert!(matches!(
            harness.client.workspace_controls(),
            Err(Error::Unavailable(MANAGER))
        ));
        assert!(!harness
            .bound
            .lock()
            .expect("lock")
            .iter()
            .any(|i| i == MANAGER));
        assert!(harness
            .workspaces()
            .iter()
            .all(|w| !w.capabilities.pin && !w.capabilities.reorder));
    }

    /// Without `wl_shm` a workspace's capture fails before its source is asked for, and the
    /// workspace is drawn from its windows' captures: the windows on it are captured, which binds
    /// their capture globals, and the failure is noted once per value of the controls, a new value
    /// for each opening.
    #[cfg(feature = "capture")]
    #[test]
    fn a_capture_without_wl_shm_falls_back_to_window_captures_noted_once_per_opening() {
        let _context = context();
        let mut offered = every_global();
        offered.extend([
            "ext_foreign_toplevel_image_capture_source_manager_v1",
            "ext_image_copy_capture_manager_v1",
        ]);
        let harness = Harness::new(&offered, false);
        harness.client.watch_windows().expect("watch the windows");
        let ids = harness.ids();
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let mut capture = |controls: &WorkspaceControls, workspace| {
            let mut capture = std::pin::pin!(controls.capture_workspace(workspace));
            match std::future::Future::poll(capture.as_mut(), &mut context) {
                std::task::Poll::Ready(answer) => answer,
                std::task::Poll::Pending => panic!("without wl_shm no capture waits"),
            }
        };
        let sources = |harness: &Harness| {
            harness.settle();
            let bound = harness.bound.lock().expect("lock");
            bound
                .iter()
                .filter(|i| *i == "ext_foreign_toplevel_image_capture_source_manager_v1")
                .count()
        };

        let opening = harness.client.workspace_controls().expect("granted");
        assert!(
            matches!(capture(&opening, ids[2]), Ok(WorkspacePicture::Windows(w)) if w.is_empty())
        );
        assert!(opening.fell_back.get(), "noted");
        assert_eq!(sources(&harness), 0, "no window on that workspace");
        assert!(
            matches!(capture(&opening, ids[0]), Ok(WorkspacePicture::Windows(w)) if w.is_empty())
        );
        assert_eq!(sources(&harness), 1, "its window's capture was tried");
        assert_eq!(
            harness.asked(MANAGER, 3),
            0,
            "no workspace source without a buffer"
        );

        let next = harness.client.workspace_controls().expect("granted");
        assert!(!next.fell_back.get(), "a new opening notes it again");
    }

    /// The globals a capture needs, `wl_shm` among them, beside every other.
    #[cfg(feature = "capture")]
    fn capturing() -> Vec<&'static str> {
        let mut offered = every_global();
        offered.extend([
            "wl_shm",
            "ext_foreign_toplevel_image_capture_source_manager_v1",
            "ext_image_copy_capture_manager_v1",
        ]);
        offered
    }

    /// The capture of `workspace`, the main context run until it ends.
    #[cfg(feature = "capture")]
    fn captured(
        controls: &WorkspaceControls,
        workspace: WorkspaceId,
    ) -> Result<WorkspacePicture, Error> {
        glib::MainContext::default().block_on(controls.capture_workspace(workspace))
    }

    /// A workspace whose source gives a frame is drawn from it: the workspace's own picture, at
    /// the size the session gave, through athanor-workspace-v1's source and no window's.
    #[cfg(feature = "capture")]
    #[test]
    fn a_workspace_capture_gives_the_workspace_s_own_picture() {
        let _context = context();
        let harness = Harness::new(&capturing(), false);
        harness.client.set_capture_dir(std::env::temp_dir());
        harness.client.watch_windows().expect("watch the windows");
        let ids = harness.ids();
        let opening = harness.client.workspace_controls().expect("granted");
        match captured(&opening, ids[0]) {
            Ok(WorkspacePicture::Workspace(picture)) => {
                assert_eq!((picture.width, picture.height), (4, 4));
                assert_eq!(picture.format, crate::PixelFormat::Argb8888);
            }
            other => panic!("not the workspace's own picture: {other:?}"),
        }
        assert_eq!(harness.asked(MANAGER, 3), 1, "the workspace's source");
        assert_eq!(
            harness.asked("ext_foreign_toplevel_image_capture_source_manager_v1", 0),
            0,
            "no window's"
        );
        assert!(!opening.fell_back.get(), "nothing to note");
    }

    /// A workspace whose session the compositor stops, as it does while the session is locked,
    /// is drawn from its windows' captures, which succeed; the fallback is noted once per value of
    /// the controls, a new value for each opening.
    #[cfg(feature = "capture")]
    #[test]
    fn a_stopped_workspace_capture_falls_back_to_window_captures_noted_once_per_opening() {
        let _context = context();
        let harness = Harness::with(Compositor {
            refuse_workspaces: true,
            ..Compositor::new(&capturing(), false)
        });
        harness.client.set_capture_dir(std::env::temp_dir());
        harness.client.watch_windows().expect("watch the windows");
        let ids = harness.ids();
        let window = harness.client.windows().pop().expect("a window").id;
        let opening = harness.client.workspace_controls().expect("granted");
        for _ in 0..2 {
            match captured(&opening, ids[0]) {
                Ok(WorkspacePicture::Windows(pictures)) => {
                    let windows: Vec<WindowId> = pictures.iter().map(|(id, _)| *id).collect();
                    assert_eq!(windows, [window], "the window on that workspace");
                }
                other => panic!("not the windows' pictures: {other:?}"),
            }
            assert!(opening.fell_back.get(), "noted");
        }
        assert_eq!(
            harness.asked(MANAGER, 3),
            2,
            "the workspace's source, each time"
        );
        let next = harness.client.workspace_controls().expect("granted");
        assert!(!next.fell_back.get(), "a new opening notes it again");
    }

    /// Every call on a window that has just closed or on a workspace just removed is refused
    /// here, sends nothing, and leaves the connection working.
    #[test]
    fn a_request_for_a_just_closed_window_or_workspace_is_harmless() {
        let _context = context();
        let harness = Harness::new(&every_global(), false);
        harness.client.watch_windows().expect("watch the windows");
        let controls = harness.client.workspace_controls().expect("granted");
        let ids = harness.ids();
        let window = harness.client.windows().pop().expect("a window").id;

        harness.send(&message(TOPLEVEL, 0, &[]));
        assert!(harness.client.windows().is_empty());
        assert!(matches!(
            controls.move_to_workspace(window, ids[0]),
            Err(Error::NoWindow)
        ));

        // A workspace's `removed` applies at once, with no `done`.
        harness.send(
            &[
                message(GROUP, 4, &uint(WORKSPACES[1])),
                message(WORKSPACES[1], 5, &[]),
            ]
            .concat(),
        );
        assert_eq!(harness.workspaces().len(), 2);
        let gone = ids[1];
        assert!(matches!(
            harness.client.activate_workspace(gone),
            Err(Error::NoWorkspace)
        ));
        assert!(matches!(
            controls.set_pinned(gone, true),
            Err(Error::NoWorkspace)
        ));
        assert!(matches!(
            controls.move_workspace_before(gone, ids[0]),
            Err(Error::NoWorkspace)
        ));
        assert!(matches!(
            controls.move_workspace_after(ids[0], gone),
            Err(Error::NoWorkspace)
        ));
        #[cfg(feature = "capture")]
        {
            let mut context = std::task::Context::from_waker(std::task::Waker::noop());
            let mut capture = std::pin::pin!(controls.capture_workspace(gone));
            assert!(matches!(
                std::future::Future::poll(capture.as_mut(), &mut context),
                std::task::Poll::Ready(Err(Error::NoWorkspace))
            ));
        }
        for (interface, opcode) in [
            ("ext_workspace_handle_v1", 1),
            ("athanor_workspace_v1", 0),
            ("athanor_workspace_v1", 2),
            ("athanor_workspace_v1", 3),
            ("athanor_workspace_window_v1", 0),
        ] {
            assert_eq!(harness.asked(interface, opcode), 0, "{interface} {opcode}");
        }
        harness.settle();
        assert!(!harness.client.is_closed());
    }
}
