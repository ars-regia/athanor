//! Smithay's handler traits: what the compositor does when a client commits, maps a window,
//! opens a popup, imports a dmabuf or asks for activation.

use crate::background_effect::pieces_of;
use crate::grabs::{kept_reachable, MoveGrab, ResizeGrab};
use crate::layer::mapped;
use crate::marks::FAR;
use crate::state::{is_full_screen, unconfined, ClientState, Program, State};
use crate::workspace::WorkspaceId;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::renderer::utils::on_commit_buffer_handler;
use smithay::desktop::{
    find_popup_root_surface, get_popup_toplevel_coords, layer_map_for_output, PopupGrab,
    PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy, Window, WindowSurfaceType,
};
use smithay::input::dnd::GrabType;
use smithay::input::keyboard::{KeyboardHandle, Keysym, LedState};
use smithay::input::pointer::{CursorImageStatus, Focus, GrabStartData, PointerHandle};
use smithay::input::touch::{GrabStartData as TouchGrabStartData, TouchGrab, TouchHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventSource, Interest, RegistrationToken};
use smithay::reexports::wayland_protocols::xdg::shell::server::{
    xdg_popup::XdgPopup,
    xdg_positioner, xdg_surface, xdg_toplevel,
    xdg_wm_base::{self, XdgWmBase},
};
use smithay::reexports::wayland_server::backend::protocol::ProtocolError;
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::{
    wl_buffer, wl_output::WlOutput, wl_region, wl_seat, wl_subcompositor, wl_surface::WlSurface,
};
use smithay::reexports::wayland_server::{Client, DisplayHandle, Resource, Weak};
use smithay::utils::{IsAlive, Logical, Point, Rectangle, Serial, Size, SERIAL_COUNTER};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{
    add_blocker, add_destruction_hook, add_pre_commit_hook, get_children, get_parent, get_role,
    is_sync_subsurface, with_states, Barrier, Blocker, BlockerState, BufferAssignment,
    CompositorClientState, CompositorHandler, CompositorState, Damage, RectangleKind,
    RegionAttributes, SurfaceAttributes,
};
use smithay::wayland::dmabuf::{
    get_dmabuf, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
};
use smithay::wayland::drm_syncobj::{DrmSyncobjCachedState, DrmSyncobjHandler, DrmSyncobjState};
use smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle;
use smithay::wayland::fractional_scale::{with_fractional_scale, FractionalScaleHandler};
use smithay::wayland::idle_notify::{IdleNotifierHandler, IdleNotifierState};
use smithay::wayland::output::OutputHandler;
use smithay::wayland::security_context::{
    SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
};
use smithay::wayland::selection::data_device::{
    set_data_device_focus, DataDeviceHandler, DataDeviceState,
};
use smithay::wayland::selection::primary_selection::set_primary_focus;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::shell::wlr_layer::LAYER_SURFACE_ROLE;
use smithay::wayland::shell::xdg::dialog::{ToplevelDialogHint, XdgDialogHandler};
use smithay::wayland::shell::xdg::{
    Configure, PopupSurface, PositionerState, SurfaceCachedState, ToplevelSurface,
    XdgPopupSurfaceData, XdgShellHandler, XdgShellState, XdgShellSurfaceUserData,
    XdgToplevelSurfaceData, XDG_POPUP_ROLE, XDG_TOPLEVEL_ROLE,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::wayland::viewporter::ViewportCachedState;
use smithay::wayland::xdg_activation::{
    XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
};
use std::any::Any;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// How long an activation token stays good.
const ACTIVATION_TOKEN_LIFETIME: Duration = Duration::from_secs(10);

/// How many commits one client may have waiting to be applied, whatever they wait on: a fence, a
/// `wp_commit_timer_v1` timestamp, a FIFO barrier or an earlier commit of the same surface that
/// waits. Smithay queues them per client without a bound and walks the whole queue at each
/// commit; a held commit also takes an event source, a fence's with a file descriptor, and pins
/// its buffer. A client keeps a few frames in flight per surface, and one that queues more is
/// flooding the compositor, which disconnects it rather than run out of memory, file
/// descriptors or main-thread time (`queue_commit`, `hold_slot`). The same number bounds, per
/// surface, the commits a synchronised subsurface keeps for its parent's next commit (`Retained`).
pub const MAX_HELD_COMMITS: usize = 64;

/// How many commits all of one client's synchronised subsurfaces may keep together, each a copy of
/// its surface's state held until its parent's next commit (`Retained`). The per-surface bound
/// alone multiplies by a number of surfaces nothing bounds: a client creating subsurfaces by the
/// thousand and committing each 64 times would have the compositor keep millions of copies from a
/// few megabytes of requests. A client commits its synchronised subsurfaces, then their parent,
/// once a frame, so each keeps one or two commits at a time: 1024 lets sixteen subsurfaces reach
/// `MAX_HELD_COMMITS` at once, or several hundred keep a frame or two each, while it holds the
/// copies a flooding client makes to about a thousand, a few megabytes at most.
pub const MAX_RETAINED_COMMITS: usize = 1024;

/// How many rectangles one `wl_region` may be sent, added or subtracted, the empty ones aside:
/// Smithay keeps them all, and copies them to each surface the region is set on. A shaped window
/// has about one for each row of the screen, so this is several for each row of the tallest, at
/// some 320 KB a region.
pub const REGION_RECTS: usize = 16384;

/// How many levels of subsurfaces a surface may have under it: a request that would make one more
/// ends its client (`subsurface_refused`). GTK 4, Chromium, Firefox and mpv nest one or two; Qt
/// nests its native child windows, one level each.
pub const SUBSURFACE_DEPTH: usize = 32;

/// How many surfaces a surface and all the subsurfaces under it may be, however they are nested:
/// a request past it ends its client, too. As many as the commits `MAX_RETAINED_COMMITS` keeps.
pub const TREE_SURFACES: usize = 1024;

/// At how many levels over its window or layer surface a popup may be made: one past them is
/// dismissed as it is made (`new_popup`). Its client stays connected, since the X11 applications
/// share a connection.
pub const POPUP_LEVELS: usize = 32;

/// How many surfaces a client may have at a time: one more disconnects it. The X11 applications
/// are one client, whose windows and menus have a surface each. As many windows and layer surfaces,
/// counted apart: mpv destroys its surface before its window.
pub const CLIENT_SURFACES: usize = 4096;

/// How many popups a client may have at a time, in the same way.
pub const CLIENT_POPUPS: usize = 1024;

/// The last popup made on a surface and its level, kept with the surface: 1 on a window or a layer
/// surface, and at least one more than its parent's on a popup. Its place in Smithay's tree is no
/// deeper, since it has one parent for as long as it is there (`new_popup`).
#[derive(Default)]
struct LastPopup {
    level: usize,
    popup: Option<Weak<XdgPopup>>,
}

/// `wl_display.error.no_memory`, the reason recorded for a client closed for holding too many
/// commits, surfaces or popups. wayland-server sends no `wl_display.error` on `Client::kill`, and
/// `post_error` reads the code against the interface of the object it is posted on, which for
/// `wl_surface` defines no such error: the client sees its socket close, and the reason reaches
/// `disconnected`.
const NO_MEMORY: u32 = 2;

/// A commit held on a fence or a timestamp: its client and surface, the event source that
/// waits, and whether it waits on a timestamp.
pub struct HeldCommit {
    client: Client,
    surface: ObjectId,
    seq: u64,
    token: RegistrationToken,
    timed: bool,
}

/// Counts one commit in its client's `ClientState::queued` from the moment it is committed until
/// Smithay applies it or drops it: a blocker that never blocks, put on each commit that goes to
/// the client's queue, and dropped with the transaction that carries it.
struct Queued(Arc<AtomicUsize>);

/// The same for a commit of a synchronised subsurface, counted in the surface's `Retained`.
struct Kept(Arc<Retained>);

/// How many commits a synchronised subsurface keeps, each with its own copy of the surface's
/// state, until a commit of its parent takes them (Smithay 62ec78d, `PrivateSurfaceData::commit`
/// and `CachedState::commit`). They are the surface's, not the client's queue: they stay after a
/// `set_desync` until the surface's next commit, and with a destroyed `wl_subsurface`, which
/// leaves the surface synchronised and without a parent, until the surface has a parent again or
/// is destroyed. They count per surface against `MAX_HELD_COMMITS`, and with every other
/// synchronised subsurface's of their client against `MAX_RETAINED_COMMITS`; a destroyed surface
/// takes them out of the client's count at once, whatever still holds it. Both are only changed on
/// the compositor's thread, where Smithay drops blockers and calls destruction hooks.
struct Retained {
    /// The commits the surface keeps.
    kept: AtomicUsize,
    /// Its client's `ClientState::retained`.
    client: Arc<AtomicUsize>,
    /// Whether the surface is destroyed, its commits out of `client`.
    destroyed: AtomicBool,
}

impl Retained {
    /// Counts one more commit kept, and returns how many the surface and its client keep.
    fn keep(&self) -> (usize, usize) {
        let kept = self.kept.fetch_add(1, Ordering::Relaxed) + 1;
        if self.destroyed.load(Ordering::Relaxed) {
            return (kept, 0);
        }
        (kept, self.client.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// Counts one commit applied or dropped.
    fn release(&self) {
        self.kept.fetch_sub(1, Ordering::Relaxed);
        if !self.destroyed.load(Ordering::Relaxed) {
            self.client.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Takes the surface's commits out of its client's count, once, when the surface is
    /// destroyed.
    fn destroy(&self) {
        if !self.destroyed.swap(true, Ordering::Relaxed) {
            self.client
                .fetch_sub(self.kept.load(Ordering::Relaxed), Ordering::Relaxed);
        }
    }
}

impl Blocker for Queued {
    fn state(&self) -> BlockerState {
        BlockerState::Released
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Blocker for Kept {
    fn state(&self) -> BlockerState {
        BlockerState::Released
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Marks a window the compositor has placed: placement happens once, at its first sized commit.
struct Placed;

/// Marks a window the user has moved, resized, maximised, minimised or made full screen since it
/// was placed, or that went to another workspace or took a tile: the cascade no longer follows
/// it. A destroyed window ends the cascade too, at the next window `spawn` places.
struct Moved;

/// Takes `window` out of the cascade, as cosmic-comp does when the window leaves its place.
pub(crate) fn moved(window: &Window) {
    window.user_data().insert_if_missing(|| Moved);
}

/// Whether the user can see `window` in the space: placed, and still drawing something, since a
/// client can unmap a placed window by committing a null buffer.
pub(crate) fn shown(window: &Window) -> bool {
    let size = window.geometry().size;
    window.user_data().get::<Placed>().is_some() && size.w > 0 && size.h > 0
}

/// Whether `window` floats on a tiled workspace (D5, cosmic-comp's `layout::is_dialog`): it has
/// a parent, or a minimum and a maximum size that are set and the same; or, not in the reference,
/// it draws 1 by 1 in all, as the window wl-copy opens for the keyboard does. The modal hint of
/// xdg-dialog-v1, the reference's third case, is not read here: decision 33 gives it the click of
/// `focus_clicked` only.
pub(crate) fn floats(window: &Window) -> bool {
    let Some(toplevel) = window.toplevel() else {
        return false;
    };
    let (min, max) = size_limits(toplevel);
    toplevel.parent().is_some() || (min != Size::default() && min == max) || one_pixel(window)
}

/// Whether `window` draws 1 by 1 in all, its subsurfaces included.
pub(crate) fn one_pixel(window: &Window) -> bool {
    window.bbox().size == Size::from((1, 1))
}

/// A minimum and a maximum size; 0 on an axis is no limit.
pub(crate) type SizeLimits = (Size<i32, Logical>, Size<i32, Logical>);

/// The size limits `toplevel` committed last.
pub(crate) fn size_limits(toplevel: &ToplevelSurface) -> SizeLimits {
    with_states(toplevel.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<SurfaceCachedState>();
        let limits = cached.current();
        (limits.min_size, limits.max_size)
    })
}

/// The size limits a window committed last, so that a commit that changes them is seen (D5).
#[derive(Default)]
struct Limits(Cell<Option<SizeLimits>>);

/// Whether this commit of `window` changed its size limits; its first commit does.
fn limits_changed(window: &Window) -> bool {
    let Some(toplevel) = window.toplevel() else {
        return false;
    };
    let limits = Some(size_limits(toplevel));
    let kept = window.user_data().get_or_insert(Limits::default);
    kept.0.replace(limits) != limits
}

/// Keeps what `surface` is about to commit within what Smithay works out without overflow, and
/// in a time that does not grow with the square of its opaque region.
fn bound_pending(surface: &WlSurface) {
    with_states(surface, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let pending = attributes.pending();
        // Past any output; a buffer under 65536 pixels a side loses none of it to overflow.
        let usual = Rectangle::from_size((32768, 32768).into());
        for damage in &mut pending.damage {
            if matches!(damage, Damage::Surface(rect) if !usual.contains_rect(*rect)) {
                *damage = Damage::Buffer(Rectangle::from_size((i32::MAX, i32::MAX).into()));
            }
        }
        // Only a hint, so none when in too many pieces; Smithay moves one that starts outside in.
        pending.opaque_region = pending
            .opaque_region
            .take()
            .and_then(|region| pieces_of(&region))
            .map(|pieces| RegionAttributes {
                rects: pieces
                    .into_iter()
                    .filter_map(|piece| piece.intersection(usual))
                    .map(|piece| (RectangleKind::Add, piece))
                    .collect(),
            });
        // No output shows more of a surface than this.
        let mut viewport = states.cached_state.get::<ViewportCachedState>();
        let viewport = viewport.pending();
        viewport.dst = viewport.dst.map(|dst| dst.clamp((1, 1), usual.size));
    });
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // Every client connects through `listen`, which gives it a ClientState. A client
        // without one cannot exist; were it to, it would share this state rather than end the
        // compositor.
        static UNKNOWN: LazyLock<CompositorClientState> = LazyLock::new(Default::default);
        match client.get_data::<ClientState>() {
            Some(data) => &data.compositor_state,
            None => &UNKNOWN,
        }
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        add_pre_commit_hook::<Self, _>(surface, |state, dh, surface| {
            bound_pending(surface);
            if state.queue_commit(surface) {
                state.wait_for_fence(dh, surface);
                state.pace(surface);
            }
        });
        add_destruction_hook::<Self, _>(surface, |state, surface| {
            if let Some(retained) = with_states(surface, |states| {
                states.data_map.get::<Arc<Retained>>().cloned()
            }) {
                retained.destroy();
            }
            state.release_held_of(surface);
            state.fifo_surfaces.remove(&surface.id());
            uncount(surface, |client| &client.surfaces);
        });
        self.count(
            surface,
            |client| &client.surfaces,
            CLIENT_SURFACES,
            "surfaces",
        );
    }

    fn commit(&mut self, surface: &WlSurface) {
        // Also reached outside a dispatch of the clients, when a held commit's fence signals.
        self.request_redraw();
        self.fifo_committed(surface);
        on_commit_buffer_handler::<Self>(surface);
        self.drag_icon_committed(surface);
        if !is_sync_subsurface(surface) {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            if let Some(window) = self.window_or_minimised(&root) {
                window.on_commit();
                if limits_changed(&window) || one_pixel(&window) {
                    self.float_tile(&window);
                }
                // Only a null buffer takes a placed window back to before its initial configure,
                // and the end of this function sends a new one.
                let unmapped = window.user_data().get::<Placed>().is_some()
                    && window
                        .toplevel()
                        .is_some_and(|toplevel| !toplevel.is_initial_configure_sent());
                if unmapped {
                    self.forget_requests(&window);
                    self.hide_tile(&window);
                    self.detach_unmapped(&window);
                }
                // A minimised window, or one on an inactive workspace, is placed and moved when
                // it comes back (`unminimise`, `activate_workspace`).
                if !self.is_minimised(&window) && !self.is_parked(&window) {
                    self.place(&window);
                    // A tile that hid takes a tile again at its next draw.
                    self.tile_shown(&window);
                    let landed = self.relocated(&window);
                    self.anchor_resized(&window);
                    // A toplevel attached to a drag before its map goes to the drag's point.
                    self.follow_drags();
                    // Also what a full-screen window's answer lifts (`marks::lifted`), which an
                    // answer to an earlier configure does as well.
                    if landed {
                        self.repoint_moved(&window);
                    } else if unmapped || is_full_screen(&window) {
                        self.repoint();
                    }
                }
            }
        }
        self.layer_commit(surface);

        // The first commit of a toplevel or a popup gets its initial configure; on a tiled
        // workspace, with the tile the window will take.
        if let Some(window) = self.window_or_minimised(surface) {
            if let Some(toplevel) = window
                .toplevel()
                .filter(|toplevel| !toplevel.is_initial_configure_sent())
            {
                self.preview_tile(&window);
                toplevel.send_configure();
            }
        }
        if last_popup(surface).0 <= POPUP_LEVELS {
            self.popups.commit(surface);
        }
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface) {
            if !popup.is_initial_configure_sent() {
                if let Err(error) = popup.send_configure() {
                    tracing::warn!(%error, "a popup's initial configure failed");
                }
            }
        }
    }
}

impl State {
    /// Holds a commit with a new buffer until the buffer is ready: until its acquire point of
    /// linux-drm-syncobj-v1 signals or, without one, its dmabuf's implicit fence; as anvil does.
    /// It also counts the commit in the frame statistics.
    fn wait_for_fence(&mut self, dh: &DisplayHandle, surface: &WlSurface) {
        let (buffer, acquire) = with_states(surface, |states| {
            let acquire = states
                .cached_state
                .get::<DrmSyncobjCachedState>()
                .pending()
                .acquire_point
                .clone();
            let buffer = match &states
                .cached_state
                .get::<SurfaceAttributes>()
                .pending()
                .buffer
            {
                Some(BufferAssignment::NewBuffer(buffer)) => Some(get_dmabuf(buffer).cloned().ok()),
                _ => None,
            };
            (buffer, acquire)
        });
        let Some(dmabuf) = buffer else {
            return;
        };
        if let Some(stats) = &mut self.frame_stats {
            let pid = surface
                .client()
                .and_then(|client| client.get_credentials(dh).ok())
                .map(|peer| peer.pid);
            // The refresh of the output that last showed the surface, as `udev.rs` computes it.
            let period = with_states(surface, |states| {
                smithay::desktop::utils::surface_primary_scanout_output(surface, states)
            })
            .and_then(|output| output.current_mode())
            .map(|mode| Duration::from_secs_f64(1_000.0 / f64::from(mode.refresh.max(1))));
            stats.commit(
                surface.id(),
                pid,
                dmabuf.is_some(),
                acquire.is_some(),
                period,
            );
        }
        if let Some(point) = acquire {
            match point.generate_blocker() {
                Ok((blocker, source)) => self.hold_commit(surface, blocker, source),
                Err(error) => tracing::warn!(%error, "an acquire point cannot be waited on"),
            }
        } else if let Some(dmabuf) = dmabuf {
            // An error means the fence has already signalled: nothing to wait for.
            if let Ok((blocker, source)) = dmabuf.generate_blocker(Interest::READ) {
                self.hold_commit(surface, blocker, source);
            }
        }
    }

    /// Holds the pending commit of `surface` on `blocker` until `source` fires, as anvil does.
    /// A client past `MAX_HELD_COMMITS` is disconnected instead (`NO_MEMORY` says how); a
    /// client's held commits are dropped when it disconnects (`release_held`).
    pub fn hold_commit<B, S>(&mut self, surface: &WlSurface, blocker: B, source: S)
    where
        B: Blocker + Send + 'static,
        S: EventSource<Event = (), Ret = std::io::Result<()>> + 'static,
    {
        let Some((client, seq)) = self.hold_slot(surface) else {
            return;
        };
        let owner = client.clone();
        let unblock = move |_, _: &mut S::Metadata, state: &mut State| {
            state.unhold(&client, seq);
            Ok(())
        };
        let token = self.loop_handle.insert_source(source, unblock);
        let token = token.map_err(|error| error.error);
        self.held_on(surface, blocker, owner, seq, token, false);
    }

    /// Holds the pending commit of `surface`, which carries a `wp_commit_timer_v1` timestamp,
    /// on the barrier `register` makes until `wait` has passed, under the bound of
    /// `hold_commit`: the barrier is made only once the commit has its place. Every barrier of
    /// the surface due by then is signalled (`pacing.rs`).
    pub fn hold_until(
        &mut self,
        surface: &WlSurface,
        wait: Duration,
        register: impl FnOnce() -> Option<Barrier>,
    ) {
        let Some((client, seq)) = self.hold_slot(surface) else {
            return;
        };
        let Some(barrier) = register() else {
            return;
        };
        let owner = client.clone();
        let weak = surface.downgrade();
        let unblock = move |_, _: &mut (), state: &mut State| {
            if let Ok(surface) = weak.upgrade() {
                crate::pacing::timestamps_due(&surface, state.clock.now());
            }
            state.unhold(&client, seq);
            TimeoutAction::Drop
        };
        let token = self
            .loop_handle
            .insert_source(Timer::from_duration(wait), unblock);
        let token = token.map_err(|error| error.error);
        self.held_on(surface, barrier, owner, seq, token, true);
    }

    /// Counts the commit `surface` is making, until it is applied or dropped, and whether it goes
    /// on: past `MAX_HELD_COMMITS` its client is disconnected instead. A synchronised
    /// subsurface's commit counts in the subsurface's `Retained`, and its client is also
    /// disconnected past `MAX_RETAINED_COMMITS` of them; any other counts in its client's queued
    /// commits. The commits of a surface destroyed since stay in the queue until Smithay next
    /// looks at it and drops them, so a client at the bound has its queue looked at before it is
    /// judged.
    fn queue_commit(&mut self, surface: &WlSurface) -> bool {
        let Some(client) = surface.client() else {
            return true;
        };
        let Some((queued, retained_by_client)) = client
            .get_data::<ClientState>()
            .map(|data| (data.queued.clone(), data.retained.clone()))
        else {
            return true;
        };
        if is_sync_subsurface(surface) {
            let retained = with_states(surface, |states| {
                states
                    .data_map
                    .get_or_insert_threadsafe(|| {
                        Arc::new(Retained {
                            kept: AtomicUsize::new(0),
                            client: retained_by_client,
                            destroyed: AtomicBool::new(false),
                        })
                    })
                    .clone()
            });
            let (kept, kept_by_client) = retained.keep();
            add_blocker(surface, Kept(retained));
            if kept > MAX_HELD_COMMITS || kept_by_client > MAX_RETAINED_COMMITS {
                self.flooded(&client, "kept by synchronised subsurfaces");
                return false;
            }
            return true;
        }
        let mut waiting = queued.fetch_add(1, Ordering::Relaxed) + 1;
        add_blocker(surface, Queued(queued.clone()));
        if waiting > MAX_HELD_COMMITS {
            let dh = self.display_handle.clone();
            self.client_compositor_state(&client)
                .blocker_cleared(self, &dh);
            waiting = queued.load(Ordering::Relaxed);
        }
        if waiting > MAX_HELD_COMMITS {
            self.flooded(&client, "queued");
            return false;
        }
        true
    }

    /// Disconnects `client`, which has more than its bound of commits `how`.
    fn flooded(&self, client: &Client, how: &str) {
        let id = client.id();
        tracing::warn!(
            ?id,
            how,
            "a client has too many commits waiting: disconnected"
        );
        self.out_of_memory(
            client,
            format!("more than {MAX_HELD_COMMITS} commits are {how}"),
        );
    }

    /// Disconnects `client` for `NO_MEMORY`.
    fn out_of_memory(&self, client: &Client, message: String) {
        client.kill(
            &self.display_handle,
            ProtocolError {
                code: NO_MEMORY,
                object_id: 1,
                object_interface: "wl_display".into(),
                message,
            },
        );
    }

    /// Counts one more of `held` for the client of `surface`, until `uncount`, and whether it may
    /// have it: past `most` of them it is disconnected instead.
    fn count(&self, surface: &WlSurface, held: Held, most: usize, what: &str) -> bool {
        let Some(client) = surface.client() else {
            return true;
        };
        let Some(data) = client.get_data::<ClientState>() else {
            return true;
        };
        if held(data).fetch_add(1, Ordering::Relaxed) < most {
            return true;
        }
        self.too_many(&client, most, what);
        false
    }

    /// Disconnects `client`, which asked for more than `most` of `what`.
    pub(crate) fn too_many(&self, client: &Client, most: usize, what: &str) {
        let id = client.id();
        tracing::warn!(?id, most, what, "a client has too many: disconnected");
        self.out_of_memory(client, format!("more than {most} {what}"));
    }

    /// `count` for the window or the layer surface made on `surface`, until `uncount_shell`.
    pub(crate) fn count_shell(&self, surface: &WlSurface) -> bool {
        self.count(
            surface,
            |client| &client.shells,
            CLIENT_SURFACES,
            "windows and layer surfaces",
        )
    }

    /// The client of `surface` and a sequence number for one more held commit, or nothing,
    /// when the surface has no client or its client is disconnected for holding too many.
    fn hold_slot(&mut self, surface: &WlSurface) -> Option<(Client, u64)> {
        let client = surface.client()?;
        let id = client.id();
        let held = self.held.iter().filter(|held| held.client.id() == id);
        if held.count() >= MAX_HELD_COMMITS {
            self.flooded(&client, "held");
            return None;
        }
        let seq = self.next_held;
        self.next_held += 1;
        Some((client, seq))
    }

    /// Records the held commit `seq` once its event source is in the loop, and blocks it.
    fn held_on<B: Blocker + Send + 'static>(
        &mut self,
        surface: &WlSurface,
        blocker: B,
        client: Client,
        seq: u64,
        token: Result<RegistrationToken, smithay::reexports::calloop::Error>,
        timed: bool,
    ) {
        match token {
            Ok(token) => {
                self.held.push(HeldCommit {
                    client,
                    surface: surface.id(),
                    seq,
                    token,
                    timed,
                });
                add_blocker(surface, blocker);
            }
            Err(error) => tracing::warn!(%error, "a held commit cannot be waited on"),
        }
    }

    /// The held commit `seq` of `client` is released: its client's blocked commits are tried.
    fn unhold(&mut self, client: &Client, seq: u64) {
        self.held.retain(|held| held.seq != seq);
        let dh = self.display_handle.clone();
        self.client_compositor_state(client)
            .blocker_cleared(self, &dh);
    }

    /// Drops the commits `client` holds on fences and timestamps, with their event sources.
    pub fn release_held(&mut self, client: &ClientId) {
        let loop_handle = &self.loop_handle;
        self.held.retain(|held| {
            let keep = held.client.id() != *client;
            if !keep {
                loop_handle.remove(held.token);
            }
            keep
        });
    }

    /// When `surface` is destroyed: signals at once the timestamps its held commits wait on,
    /// frees their timers and places, and tries its client's commits once the destruction is
    /// over. A synchronised subsurface's timed commit waits inside its parent's commit, which
    /// stays while the parent lives: a timer dropped unsignalled would hold that commit, and the
    /// parent's after it, until the client goes. A commit held on a fence keeps its event source,
    /// which releases it when the fence signals, and goes with its client.
    fn release_held_of(&mut self, surface: &WlSurface) {
        let id = surface.id();
        let mut client = None;
        let loop_handle = &self.loop_handle;
        self.held.retain(|held| {
            let keep = !held.timed || held.surface != id;
            if !keep {
                loop_handle.remove(held.token);
                client = Some(held.client.clone());
            }
            keep
        });
        let Some(client) = client else {
            return;
        };
        crate::pacing::timestamps_due(surface, self.clock.now() + crate::pacing::MAX_TIMED_WAIT);
        self.loop_handle.insert_idle(move |state| {
            let dh = state.display_handle.clone();
            state
                .client_compositor_state(&client)
                .blocker_cleared(state, &dh);
        });
    }

    /// Places a window, at its first commit with a size, in what the layer surfaces' exclusive
    /// zones leave of the output, as cosmic-comp places the first (`state::placed`) and cascades
    /// the windows after it (`spawn`). It takes the keyboard
    /// only when no live surface holds it or its own application does, through the same client
    /// or another of the same security context's instance (`Program`): mapping a window
    /// is not the user's input, so a client cannot take the focus from another application by
    /// opening one. A command run in a terminal is the terminal's own, so wl-copy's window,
    /// which waits for the keyboard to set the selection, gets it from the terminal; so does
    /// any other process sharing the terminal's socket, which stays inside that one
    /// application. A window with a parent follows it (`follow_parent`).
    fn place(&mut self, window: &Window) {
        let geometry = window.geometry();
        if geometry.size.w <= 0 || geometry.size.h <= 0 {
            return;
        }
        // Chosen once: `focus` below changes what `active_output` answers (`placement_output`).
        let Some(output) = self.placement_output(window) else {
            return;
        };
        let Some(area) = self.placement_area_on(&output) else {
            return;
        };
        if !window.user_data().insert_if_missing(|| Placed) {
            return;
        }
        window
            .user_data()
            .insert_if_missing(|| crate::workspace::PlacedOn(output.downgrade()));
        if let Some(toplevel) = window.toplevel() {
            let (title, app_id) = names(toplevel);
            let handle = self
                .foreign_toplevel_state
                .new_toplevel::<Self>(title, app_id);
            window.user_data().insert_if_missing(|| handle);
        }
        let (x, y) = self.spawn(window, area, geometry).into();
        let holder = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus())
            .and_then(|surface| surface.client());
        let own = window.toplevel().and_then(|t| t.wl_surface().client());
        let takes = match (&holder, &own) {
            (None, _) => true,
            (Some(holder), Some(own)) => Program::of(holder) == Program::of(own),
            (Some(_), None) => false,
        };
        if takes {
            self.space.map_element(window.clone(), (x, y), true);
            self.focus(window);
        } else {
            // Placed where it stays: at the bottom, under the window being typed into.
            self.space.relocate_element(window, (x, y));
        }
        self.place_on_workspace(window);
        self.tile_placed(window, takes);
        self.follow_parent(window, true);
    }

    /// Where `window`, at its first sized commit, goes on its `placement_workspace`:
    /// cascaded from the windows placed there before it (`cascaded`), or as the first
    /// (`placed`). The cascade starts again after the first of them that is gone or that the
    /// user moved (`Moved`), as cosmic-comp's does; a window with a parent follows the parent
    /// and is left out of it, and so is one maximised or full screen before its first commit,
    /// and one on a tiled workspace, which takes a tile (`tile_placed`) or, one D5 floats, goes
    /// where the first window of the cascade goes, and is sent nothing here. A window too tall
    /// for where it lands is sent the height that fits.
    fn spawn(
        &mut self,
        window: &Window,
        area: Rectangle<i32, Logical>,
        geometry: Rectangle<i32, Logical>,
    ) -> Point<i32, Logical> {
        let first = crate::state::placed(area, geometry);
        let Some(output) = self.placement_output(window) else {
            return first;
        };
        if self.parent_window(window).is_some() || window.user_data().get::<Moved>().is_some() {
            return first;
        }
        let workspace = self.placement_workspace(window);
        if workspace.is_some_and(|id| self.is_tiled(id)) {
            return first;
        }
        let here: Vec<Window> = self
            .spawned
            .iter()
            .filter(|spawned| self.workspace_of(spawned) == workspace)
            .cloned()
            .collect();
        let gone =
            |spawned: &Window| !spawned.alive() || spawned.user_data().get::<Moved>().is_some();
        if let Some(cut) = here.iter().position(gone) {
            let dropped = &here[cut..];
            self.spawned.retain(|spawned| !dropped.contains(spawned));
        }
        let on = |spawned: &Window| {
            let at = self.space.element_location(spawned)?;
            Some(Rectangle::new(at, spawned.geometry().size))
        };
        let kept = here.iter().take_while(|spawned| !gone(spawned));
        let last = kept.clone().last().map(on);
        let geometries: Vec<_> = kept.filter_map(on).collect();
        self.spawned.push(window.clone());
        // The last one hidden, as when minimised: the window is placed as the first.
        let (Some(Some(_)), Some(origin)) =
            (last, self.space.output_geometry(&output).map(|o| o.loc))
        else {
            return first;
        };
        let min_height = window
            .toplevel()
            .map(|toplevel| {
                with_states(toplevel.wl_surface(), |states| {
                    let mut cached = states
                        .cached_state
                        .get::<smithay::wayland::shell::xdg::SurfaceCachedState>();
                    cached.current().min_size
                })
            })
            .filter(|size| size.w != 0 || size.h != 0)
            .map_or(240, |size| size.h);
        let Some((at, height)) =
            crate::state::cascaded(origin, area, &geometries, geometry.size, min_height)
        else {
            return first;
        };
        if height < geometry.size.h {
            if let Some(toplevel) = window.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.size = Some((geometry.size.w, height).into());
                });
                toplevel.send_pending_configure();
            }
        }
        at
    }

    /// A window with a parent is stacked above it and above the parent's other dialogs, on the
    /// parent's workspace. With `grant`, which only `place` passes, it also takes the keyboard
    /// when the parent's own surface holds it, as a dialog does: the user is typing into the
    /// parent, so the dialog opened for it is where the typing goes on. The surface is compared,
    /// not the client, so a handle for one window does not take the keyboard from a prompt of
    /// the same client; a client's own dialogs are covered by the rule of `place`. A re-parent
    /// of a placed window moves and stacks it and never takes the keyboard.
    ///
    /// What this accepts: an exported handle is the exporter's grant, so its holder may keep a
    /// dialog above the exporter's window for as long as the handle lives, and a new window
    /// parented through it takes the keyboard from the parent's surface at its first placement,
    /// which is what a portal's file chooser needs. A holder that opens new windows repeatedly
    /// can therefore take the keyboard from the exporter's window each time one is placed; that
    /// is not closed here. A parent on an inactive workspace is hidden: the window follows it
    /// there, is hidden with it, and takes no keyboard; one that is minimised leaves the window
    /// where it is, beneath, with none.
    fn follow_parent(&mut self, window: &Window, grant: bool) {
        let Some(parent) = self.parent_window(window) else {
            return;
        };
        if let Some(id) = self.workspace_of(&parent) {
            self.move_window_to(window, id);
        }
        if self.space.element_location(&parent).is_none()
            || self.space.element_location(window).is_none()
        {
            return;
        }
        let held = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        if held.as_ref() == window.toplevel().map(|t| t.wl_surface()) {
            return;
        }
        if grant && held.as_ref() == parent.toplevel().map(|t| t.wl_surface()) {
            let before = self.focused_program();
            self.focus(window);
            self.drop_tokens_of_loser(before.as_ref());
            return;
        }
        // Just above the parent and its dialogs, under what is above them now; the window's
        // own dialogs go with it.
        let order: Vec<Window> = self.space.elements().cloned().collect();
        let children = self.children();
        let surface = |kept: &Window| kept.toplevel().map(|t| t.wl_surface().clone());
        let (Some(window_surface), Some(parent_surface)) = (surface(window), surface(&parent))
        else {
            return;
        };
        let own = Self::descendants(&children, &window_surface);
        let family = Self::descendants(&children, &parent_surface);
        let is_own = |kept: &Window| surface(kept).is_some_and(|s| own.contains(&s));
        let anchor = order.iter().rposition(|kept| {
            kept != window
                && !is_own(kept)
                && (*kept == parent || surface(kept).is_some_and(|s| family.contains(&s)))
        });
        let (Some(anchor), Some(at_window)) =
            (anchor, order.iter().position(|kept| kept == window))
        else {
            return;
        };
        if at_window < anchor {
            self.space.raise_element(window, false);
            for kept in order.iter().filter(|kept| is_own(kept)) {
                self.space.raise_element(kept, false);
            }
            for above in order
                .iter()
                .skip(anchor + 1)
                .filter(|kept| *kept != window && !is_own(kept))
            {
                self.space.raise_element(above, false);
            }
        }
    }

    /// A click on `window`: it is raised with its dialogs, and the keyboard goes to its modal
    /// dialog, if one is shown, else to it (decision 33). The dialog was above it, and stays.
    pub(crate) fn focus_clicked(&mut self, window: &Window) {
        let Some(dialog) = self.modal_of(window) else {
            return self.focus(window);
        };
        self.space.raise_element(window, false);
        for kept in self.subtree(window) {
            self.space.raise_element(&kept, false);
        }
        self.focus(&dialog);
    }

    /// The topmost shown child of `window` with xdg-dialog-v1's modal hint, and down the chain
    /// that one's own; none when `window` has no modal child shown.
    fn modal_of(&self, window: &Window) -> Option<Window> {
        let mut found = None;
        let mut at = window.clone();
        // A loop of parents ends: each step takes another window.
        for _ in 0..self.space.elements().count() {
            let Some(parent) = at.toplevel().map(|t| t.wl_surface().clone()) else {
                break;
            };
            let child = self.space.elements().rev().find(|kept| {
                shown(kept)
                    && kept.toplevel().is_some_and(|t| {
                        t.parent().as_ref() == Some(&parent)
                            && dialog_hint(t) == ToplevelDialogHint::Modal
                    })
            });
            let Some(child) = child.cloned() else {
                break;
            };
            found = Some(child.clone());
            at = child;
        }
        found
    }

    /// The window of `window`'s parent, mapped, minimised or on an inactive workspace.
    fn parent_window(&self, window: &Window) -> Option<Window> {
        let parent = window.toplevel()?.parent()?;
        self.window_or_minimised(&parent)
    }

    /// The children of each toplevel surface, in one pass over the windows; empty when no
    /// window has a parent, the common case.
    fn children(&self) -> HashMap<WlSurface, Vec<WlSurface>> {
        let mut children: HashMap<WlSurface, Vec<WlSurface>> = HashMap::new();
        for toplevel in self.windows().filter_map(|window| window.toplevel()) {
            if let Some(parent) = toplevel.parent() {
                children
                    .entry(parent)
                    .or_default()
                    .push(toplevel.wl_surface().clone());
            }
        }
        children
    }

    /// The surfaces that descend from `root` through `children`, each visited once, so that a
    /// chain of any length costs one pass and a loop ends.
    fn descendants(
        children: &HashMap<WlSurface, Vec<WlSurface>>,
        root: &WlSurface,
    ) -> HashSet<WlSurface> {
        let mut found = HashSet::new();
        let mut pending = vec![root];
        while let Some(at) = pending.pop() {
            for child in children.get(at).into_iter().flatten() {
                if found.insert(child.clone()) {
                    pending.push(child);
                }
            }
        }
        found
    }

    /// The mapped windows that descend from `root`, bottom to top.
    fn subtree(&self, root: &Window) -> Vec<Window> {
        let children = self.children();
        let Some(root) = root.toplevel().map(|t| t.wl_surface()) else {
            return Vec::new();
        };
        if children.is_empty() {
            return Vec::new();
        }
        let found = Self::descendants(&children, root);
        self.space
            .elements()
            .filter(|kept| {
                kept.toplevel()
                    .is_some_and(|t| found.contains(t.wl_surface()))
            })
            .cloned()
            .collect()
    }

    /// The device, the start of its grab and the window, when the client of `surface` may
    /// start a window grab with `serial`: the session is not locked, and `serial` is the last
    /// button press or touch-down, sent to that client and still held. A client cannot take the
    /// pointer or a finger when it likes, as the popup grab checks.
    fn window_grab(
        &self,
        surface: &ToplevelSurface,
        seat: &wl_seat::WlSeat,
        serial: Serial,
    ) -> Option<(Grabbed, Window)> {
        if self.lock.is_some() {
            return None;
        }
        let seat = Seat::<Self>::from_resource(seat)?;
        let client = surface.wl_surface().client()?.id();
        let pointer = seat.get_pointer().filter(|pointer| {
            self.grab_serials.clicked(serial, &client)
                && pointer.has_grab(serial)
                && self.held(serial, GrabType::Pointer)
        });
        let touch = seat.get_touch().filter(|touch| {
            self.grab_serials.touched(serial, &client)
                && touch.has_grab(serial)
                && self.held(serial, GrabType::Touch)
        });
        let grabbed = match (pointer, touch) {
            (Some(pointer), _) => {
                let mut start = pointer.grab_start_data()?;
                // A menu's grab does not hold where its press was: Smithay starts it at (0, 0).
                if pointer.with_grab(|_, grab| grab.is::<PopupPointerGrab<Self>>()) == Some(true) {
                    start.location = pointer.current_location();
                }
                Grabbed::Pointer(pointer, start)
            }
            (None, Some(touch)) => {
                let start = touch.grab_start_data()?;
                Grabbed::Touch(touch, start)
            }
            (None, None) => return None,
        };
        // A full-screen window has no place to be dragged from.
        let window = self
            .window_for(surface.wl_surface())
            .filter(|window| !is_full_screen(window))?;
        Some((grabbed, window))
    }

    /// Orders the windows of the workspace `id`, when it is tiled, in layers, each window keeping
    /// its place among those of its layer: the tiles; the windows D5 floats, and any other that
    /// holds no tile; the full-screen windows (D6); and the float that holds the keyboard, or
    /// whose popup does, and while a layer surface or nothing holds it the float that held it
    /// last (`lifted`). While a tile holds the keyboard, the full-screen windows go down with the
    /// tiles, so that the tile, raised last, stands above them under the floats (D5). A window's
    /// dialogs stand
    /// just above it, in its layer, but those of a tile float above the tiles as windows of their
    /// own. The windows of the other workspaces keep their places. Every change of state that
    /// moves a window between layers ends here, so that the order is one rule, not a raise on
    /// each path.
    pub(crate) fn restack(&mut self, id: Option<WorkspaceId>) {
        let Some(id) = id.filter(|id| self.is_tiled(*id)) else {
            return;
        };
        if let Some(window) = self.focused_window() {
            self.lifted = Some(window);
        }
        let order: Vec<Window> = self.space.elements().cloned().collect();
        let here: Vec<Window> = order
            .iter()
            .filter(|kept| self.workspace_of(kept) == Some(id))
            .cloned()
            .collect();
        let index: HashMap<WlSurface, usize> = here
            .iter()
            .enumerate()
            .filter_map(|(at, kept)| Some((kept.toplevel()?.wl_surface().clone(), at)))
            .collect();
        let parent: Vec<Option<usize>> = here
            .iter()
            .map(|kept| index.get(&kept.toplevel()?.parent()?).copied())
            .collect();
        let full: Vec<bool> = here.iter().map(is_full_screen).collect();
        let tree = self.tilings.iter().find(|(kept, _)| *kept == id);
        let tiles: HashSet<usize> = tree
            .iter()
            .flat_map(|(_, tree)| tree.windows())
            .filter_map(|kept| index.get(kept.toplevel()?.wl_surface()).copied())
            .collect();
        let tile: Vec<bool> = full
            .iter()
            .enumerate()
            .map(|(at, full)| !full && tiles.contains(&at))
            .collect();
        // The window each one stands with: itself when it is full screen, has no parent here, or
        // its parent is a tile; else its parent's. A loop of parents ends after one pass.
        let root = |mut at: usize| {
            for _ in 0..here.len() {
                match parent[at] {
                    Some(up) if !full[at] && !tile[up] => at = up,
                    _ => break,
                }
            }
            at
        };
        let roots: Vec<usize> = (0..here.len()).map(root).collect();
        let focused = self
            .lifted
            .as_ref()
            .and_then(|lifted| here.iter().position(|kept| kept == lifted));
        // A tile with the keyboard stands above the full-screen windows: they go down with the
        // tiles, where it is the last raised.
        let tile_holds = focused.is_some_and(|f| tile[roots[f]]);
        let layer = |at: usize| {
            if full[at] && !tile_holds {
                2
            } else if tile[at] || full[at] {
                0
            } else if focused.is_some_and(|f| roots[f] == at) {
                3
            } else {
                1
            }
        };
        // Each root with the windows that stand with it, in their order, under the key of its
        // layer and its topmost window's place: raising any of them raises them all.
        let mut with: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (at, head) in roots.iter().enumerate() {
            with.entry(*head).or_default().push(at);
        }
        let mut groups: Vec<(u8, usize, Vec<usize>)> = with
            .into_iter()
            .map(|(head, mut members)| {
                members.sort_by_key(|at| *at != head);
                let top = members.iter().copied().max().unwrap_or(head);
                (layer(head), top, members)
            })
            .collect();
        groups.sort_by_key(|(layer, top, _)| (*layer, *top));
        let mut sorted = groups
            .into_iter()
            .flat_map(|(_, _, members)| members)
            .map(|at| here[at].clone());
        let wanted: Vec<Window> = order
            .iter()
            .map(|kept| {
                if self.workspace_of(kept) == Some(id) {
                    sorted.next().unwrap_or_else(|| kept.clone())
                } else {
                    kept.clone()
                }
            })
            .collect();
        // Those in their place at the bottom stay: each raise is a walk of the windows.
        let in_place = |(one, other): &(&Window, &Window)| one == other;
        let kept = wanted.iter().zip(&order).take_while(in_place).count();
        for window in wanted.iter().skip(kept) {
            self.space.raise_element(window, false);
        }
    }

    /// Raises `window`, activates it and gives it the keyboard, unless a layer surface holds
    /// the keyboard exclusively; the others are deactivated. Its workspace's tree, if it is
    /// tiled, splits it next (D2).
    pub fn focus(&mut self, window: &Window) {
        #[cfg(test)]
        {
            self.focused += 1;
        }
        self.lifted = Some(window.clone());
        self.space.raise_element(window, true);
        self.focus_tile(window);
        // The window's own dialogs stay above it.
        for dialog in self.subtree(window) {
            self.space.raise_element(&dialog, false);
        }
        for other in self.space.elements() {
            other.set_activated(other == window);
            if let Some(toplevel) = other.toplevel() {
                toplevel.send_pending_configure();
            }
        }
        let target = self
            .exclusive_layer()
            .or_else(|| window.toplevel().map(|t| t.wl_surface().clone()));
        if target.is_some() {
            self.set_keyboard_focus(target);
        }
        self.restack(self.workspace_of(window));
    }

    /// The program with the keyboard.
    fn focused_program(&self) -> Option<Program> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        focus.client().as_ref().map(Program::of)
    }

    /// `keep_tokens_of` for a press sent to `surface`. One sent to none, on the empty desktop or
    /// in a move, moves no focus and drops nothing.
    pub(crate) fn press_sent_to(&mut self, surface: Option<&WlSurface>) {
        if let Some(client) = surface.and_then(|surface| surface.client()) {
            self.keep_tokens_of(Some(&Program::of(&client)));
        }
    }

    /// Drops the activation tokens `program` did not make, all of them for `None`: the user turned
    /// to that program, with a press it was sent, or moved the focus. A focus that moves on its
    /// own, as when a launcher closes, does not come here.
    pub(crate) fn keep_tokens_of(&mut self, program: Option<&Program>) {
        self.xdg_activation_state
            .retain_tokens(|_, token| program.is_some() && maker(token) == program);
    }

    /// Drops the activation tokens `before` made, when it had the keyboard and another program
    /// took it by its own act, with a token or a dialog: it keeps none to take the keyboard back
    /// with, unasked. The other tokens hold: a program still starting is the user's choice too.
    fn drop_tokens_of_loser(&mut self, before: Option<&Program>) {
        if before.is_some() && before != self.focused_program().as_ref() {
            self.xdg_activation_state
                .retain_tokens(|_, token| maker(token) != before);
        }
    }

    /// `keep_tokens_of` for the press of a key, `syms` its symbols, sent to the client with the
    /// keyboard. With none it is sent to nobody, and drops nothing; nor does a modifier, which
    /// alone does nothing in that client: Super before Super+Space.
    pub(crate) fn key_pressed_in_focus(&mut self, syms: &[Keysym]) {
        if syms.iter().any(|sym| sym.is_modifier_key()) {
            return;
        }
        let focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        self.press_sent_to(focus.as_ref());
    }

    /// The window of `gone` ends: nothing keeps it. Its toplevel was destroyed, or its surface went
    /// before the toplevel did and the space is about to drop it (`refresh_space`); in the second
    /// case the toplevel, when it goes, finds the window ended already.
    pub(crate) fn window_gone(&mut self, gone: &WlSurface) {
        if let Some(window) = self.window_or_minimised(gone) {
            if let Some(handle) = window.user_data().get::<ForeignToplevelHandle>() {
                self.foreign_toplevel_state.remove_toplevel(handle);
            }
            self.drop_tile(&window);
            self.space.unmap_elem(&window);
            self.minimised.retain(|(kept, _)| *kept != window);
            self.parked.retain(|(kept, _)| *kept != window);
            self.left_workspace(&window);
        }
        self.foreign_toplevel_destroyed(gone);
        // The keyboard does not leave a destroyed window by itself, nor does the pointer. What is
        // under the pointer takes a walk of every window: one for all those a client leaves.
        self.refocus(gone);
        self.repoint_due = true;
    }

    /// When `gone`, a destroyed window or a layer surface that gave the keyboard up, held the
    /// keyboard, the keyboard goes to the surface that holds it exclusively, else to the top
    /// window left that the user can see, so that the next window a client maps does not find
    /// it free (`place`): placed, and still drawing something, since a client can unmap a
    /// placed window by committing a null buffer.
    pub fn refocus(&mut self, gone: &WlSurface) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if keyboard
            .current_focus()
            .is_some_and(|focus| focus.is_alive() && &focus != gone)
        {
            return;
        }
        self.focus_top();
    }

    /// Gives the keyboard to the surface that holds it exclusively, else to the top window the
    /// user can see, else to nothing. The windows of a client that left are in the space until each
    /// is destroyed, and are passed over.
    pub fn focus_top(&mut self) {
        if let Some(surface) = self.exclusive_layer() {
            self.focus_exclusive(surface);
            return;
        }
        // No window has the keyboard while locked: the unlock comes here for the one that will.
        if self.lock.is_some() {
            self.set_keyboard_focus(None);
            return;
        }
        let alive = |window: &Window| {
            let toplevel = window.toplevel();
            toplevel.is_some_and(|toplevel| toplevel.wl_surface().is_alive())
        };
        let top = |state: &Self| {
            let mut windows = state.space.elements().rev();
            windows
                .find(|window| alive(window) && shown(window))
                .cloned()
        };
        // The top is read from the order the workspaces due a layout (`settle_gone`) will have.
        if top(self).is_some() {
            for id in self.layouts_due.clone() {
                self.restack(Some(id));
            }
        }
        match top(self) {
            Some(window) => self.focus(&window),
            None => self.set_keyboard_focus(None),
        }
    }

    /// Closes the popups of the last popup grab and forgets them, whatever their client does.
    /// `unset_grab` and `set_grab` do neither: a popup left open would stay the seat's topmost
    /// one, and Smithay ends with a protocol error the client whose popup then asks for a grab.
    /// The focus is the caller's to move.
    pub(crate) fn close_grabbed_popups(&mut self) {
        if let Some(grab) = self.popup_grab.as_mut() {
            grab.ungrab(PopupUngrabStrategy::All);
        }
    }

    /// Ends the keyboard's grab, closing the popups it is of. Popups that hold the pointer alone
    /// stay open. The keyboard leaves a popup before it closes: a client told of the close first
    /// takes the keyboard to be back at the popup's parent, and shows the focus there.
    pub(crate) fn end_keyboard_grab(&mut self, keyboard: &KeyboardHandle<Self>) {
        let popups =
            keyboard.with_grab(|_, grab| grab.is::<PopupKeyboardGrab<State>>()) == Some(true);
        if keyboard.is_grabbed() {
            keyboard.unset_grab(self);
        }
        if popups {
            self.set_keyboard_focus(None);
            self.close_grabbed_popups();
        }
    }

    /// Keeps a popup inside the output its root, a window or a layer surface, is shown on.
    pub fn unconstrain_popup(&self, popup: &PopupSurface) {
        let Some(root) = popup_root(&PopupKind::Xdg(popup.clone())) else {
            return;
        };
        let Some((origin, output)) = self.popup_root_place(&root) else {
            return;
        };
        // Relative to the popup's parent.
        let mut target = output;
        target.loc -= get_popup_toplevel_coords(&PopupKind::Xdg(popup.clone()));
        target.loc -= origin;
        // A layer surface's margins and the popups in between reach as far as an `i32` does.
        target.loc = Point::from((target.loc.x.clamp(-FAR, FAR), target.loc.y.clamp(-FAR, FAR)));
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }

    /// The origin in the space of a popup's root, a window or a layer surface, and the area of
    /// the output it is shown on: a window's is the output nearest to its centre
    /// (`output_nearest`), the one it is shown on whether it is settled or being moved.
    fn popup_root_place(
        &self,
        root: &WlSurface,
    ) -> Option<(Point<i32, Logical>, Rectangle<i32, Logical>)> {
        if let Some(window) = self.window_for(root) {
            let geometry = self.space.element_geometry(&window)?;
            let centre = (geometry.loc + geometry.size.downscale(2)).to_f64();
            let output = self.output_nearest(centre)?;
            return Some((geometry.loc, self.space.output_geometry(output)?));
        }
        self.space.outputs().find_map(|output| {
            let area = self.space.output_geometry(output)?;
            let map = layer_map_for_output(output);
            let layer = map.layer_for_surface(root, WindowSurfaceType::TOPLEVEL)?;
            Some((map.layer_geometry(layer)?.loc + area.loc, area))
        })
    }

    /// Whether `root`, a popup's root, can keep the keyboard a closing popup hands back: its
    /// interactivity takes it, it shows a buffer, it has a place in the space, and no other
    /// surface holds the keyboard exclusively. A window drawing nothing shows no buffer; a
    /// minimised or parked window, which leaves the space, has no place.
    fn keeps_keyboard(&self, root: &WlSurface) -> bool {
        self.takes_keyboard(root)
            && mapped(root)
            && self.popup_root_place(root).is_some()
            && self
                .exclusive_layer()
                .is_none_or(|surface| &surface == root)
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _buffer: &wl_buffer::WlBuffer) {}
}

impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn ack_configure(&mut self, surface: WlSurface, _configure: Configure) {
        self.decoration_acked(&surface);
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        self.foreign_parent_set_natively(&surface);
        // Before its first placement `place` stacks the window; a re-parent never gives it the keyboard.
        if let Some(window) = self.window_for(surface.wl_surface()) {
            if window.user_data().get::<Placed>().is_some() {
                self.float_tile(&window);
                self.follow_parent(&window, false);
            }
        }
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        if !self.count_shell(surface.wl_surface()) {
            return;
        }
        // Smithay lists the new one before it calls this.
        let toplevels = self.xdg_shell_state.toplevel_surfaces().iter();
        let mut on_surface = toplevels.filter(|known| known.wl_surface() == surface.wl_surface());
        if on_surface.nth(1).is_some() {
            already_constructed(surface.xdg_toplevel().data(), "window");
            return;
        }
        // Mapped now at the bottom of the stack, placed at its first sized commit.
        let window = Window::new_wayland_window(surface);
        self.space.map_element(window.clone(), (0, 0), false);
        self.space.lower_element(&window);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        uncount_shell(surface.wl_surface());
        self.window_gone(surface.wl_surface());
    }

    /// The window follows the pointer until every button is up, or the finger until it is
    /// lifted. A maximised window is restored first, its top edge where it was and its centre
    /// under the pointer or the finger.
    fn move_request(&mut self, surface: ToplevelSurface, seat: wl_seat::WlSeat, serial: Serial) {
        let Some((grabbed, window)) = self.window_grab(&surface, &seat, serial) else {
            return;
        };
        let Some(mut from) = self.space.element_geometry(&window).map(|g| g.loc) else {
            return;
        };
        let at = grabbed.location();
        if let Some(kept) = self.restore(&window) {
            from.x = at.to_i32_round::<i32>().x.saturating_sub(kept.size.w / 2);
            if let Some(area) = self.window_area_at(at) {
                self.move_window(&window, kept_reachable(area, from, kept.size));
            }
        }
        match grabbed {
            Grabbed::Pointer(pointer, start) => {
                let grab = MoveGrab::new(start, at, window, from);
                self.close_grabbed_popups();
                pointer.set_grab(self, grab, serial, Focus::Clear);
            }
            Grabbed::Touch(touch, start) => {
                touch.set_grab(self, MoveGrab::new(start, at, window, from), serial);
            }
        }
    }

    /// The window's `edges` follow the pointer until every button is up. A maximised window
    /// keeps its size.
    fn resize_request(
        &mut self,
        surface: ToplevelSurface,
        seat: wl_seat::WlSeat,
        serial: Serial,
        edges: xdg_toplevel::ResizeEdge,
    ) {
        let maximised = surface
            .with_pending_state(|state| state.states.contains(xdg_toplevel::State::Maximized));
        if edges == xdg_toplevel::ResizeEdge::None || maximised {
            return;
        }
        let Some((grabbed, window)) = self.window_grab(&surface, &seat, serial) else {
            return;
        };
        let Some(from) = self.space.element_geometry(&window) else {
            return;
        };
        moved(&window);
        let at = grabbed.location();
        match grabbed {
            Grabbed::Pointer(pointer, start) => {
                let grab = ResizeGrab::new(start, at, window, edges, from);
                self.close_grabbed_popups();
                pointer.set_grab(self, grab, serial, Focus::Clear);
            }
            Grabbed::Touch(touch, start) => {
                touch.set_grab(
                    self,
                    ResizeGrab::new(start, at, window, edges, from),
                    serial,
                );
            }
        }
    }

    /// A full-screen window keeps its output, and is told what it has.
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for(surface.wl_surface()) {
            if is_full_screen(&window) {
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
                return;
            }
            self.end_window_grab(&window);
            self.maximise(&window);
        }
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for(surface.wl_surface()) {
            if is_full_screen(&window) {
                self.forget_maximised(&window);
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
                return;
            }
            self.restore(&window);
        }
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, output: Option<WlOutput>) {
        if let Some(window) = self.window_or_minimised(surface.wl_surface()) {
            self.end_window_grab(&window);
            let output = output.as_ref().and_then(|output| self.shown_output(output));
            self.full_screen(&window, output);
            self.repoint();
        }
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_or_minimised(surface.wl_surface()) {
            if !is_full_screen(&window) {
                if surface.is_initial_configure_sent() {
                    surface.send_configure();
                }
                return;
            }
            self.leave_full_screen(&window);
            self.repoint();
        }
    }

    /// Refused for a window the user cannot see, one that has not drawn yet included.
    fn minimize_request(&mut self, surface: ToplevelSurface) {
        if let Some(window) = self.window_for(surface.wl_surface()) {
            self.minimise(&window);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.rename(&surface);
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.rename(&surface);
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        if !self.count(
            surface.wl_surface(),
            |client| &client.popups,
            CLIENT_POPUPS,
            "popups",
        ) {
            // As every popup refused here: it leaves nothing on the way up from another.
            set_popup_parent(surface.wl_surface(), None);
            return;
        }
        let (last, open) = last_popup(surface.wl_surface());
        if open {
            // The two would share the surface's one parent, and move the popups open on the first.
            set_popup_parent(surface.wl_surface(), None);
            already_constructed(surface.xdg_popup().data(), "popup");
            return;
        }
        let Some((levels, top)) = popup_above(surface.wl_surface()) else {
            self.refuse_popup_parent(&surface);
            return;
        };
        let above = popup_parent(surface.wl_surface()).map_or(0, |parent| last_popup(&parent).0);
        let level = above.saturating_add(1).max(levels);
        if last > 0 {
            // The surface's closed popup leaves the tree before the new one enters it.
            self.popups.cleanup();
        }
        with_states(surface.wl_surface(), |states| {
            let last = states
                .data_map
                .get_or_insert_threadsafe(Mutex::<LastPopup>::default);
            *last.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = LastPopup {
                level,
                popup: Some(surface.xdg_popup().downgrade()),
            };
        });
        if level > POPUP_LEVELS {
            tracing::debug!(
                level,
                "a popup is dismissed: too many are open one on the other"
            );
            // Put on the topmost of its parents: the popups made on it add nothing to the way up.
            set_popup_parent(surface.wl_surface(), top);
            surface.send_popup_done();
            return;
        }
        self.unconstrain_popup(&surface);
        if let Err(error) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::warn!(%error, "a popup could not be tracked");
        }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        self.unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }

    /// A popup that holds the keyboard hands it back as it is destroyed, at once (decision 30,
    /// amended on 2026-11-17): to its parent when the parent is a popup that still holds a grab,
    /// the popup grab's current popup, and otherwise to the popups' root surface. A parent
    /// destroyed first resets its popup data, which cuts the chain `popup_root`
    /// walks, so the root is then the grab's. A root that is gone or can no longer keep the
    /// keyboard (`keeps_keyboard`) is not given it: the popup's grab, which would hold the
    /// keyboard on the popup, ends, and the focus is chosen again as when the focused window
    /// closes. Smithay's grab moves the keyboard only at the next key, which leaves it on the
    /// popup's bare surface until then, so that a toolkit waiting for an `enter` to give the
    /// focus back to the control that opened the popup would have none (#1217). The grab lets
    /// the change through: its current popup, or anything once it has ended.
    fn popup_destroyed(&mut self, surface: PopupSurface) {
        uncount(surface.wl_surface(), |client| &client.popups);
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        if keyboard.current_focus().as_ref() != Some(surface.wl_surface()) {
            return;
        }
        let grabbed =
            keyboard.with_grab(|_, current| current.is::<PopupKeyboardGrab<State>>()) == Some(true);
        let grab = self.popup_grab.as_ref().filter(|_| grabbed);
        let root = popup_root(&PopupKind::Xdg(surface.clone()))
            .or_else(|| grab.and_then(|grab| grab.keyboard_grab_start_data().focus.clone()));
        let current = grab
            .filter(|grab| !grab.has_ended())
            .and_then(PopupGrab::current_grab);
        let parent = surface
            .get_parent_surface()
            .filter(|parent| Some(parent) != root.as_ref() && Some(parent) == current.as_ref());
        let target = parent.or_else(|| root.filter(|root| self.keeps_keyboard(root)));
        match target.filter(|target| target.is_alive()) {
            Some(target) => self.set_keyboard_focus(Some(target)),
            None => {
                if grabbed {
                    keyboard.unset_grab(self);
                }
                self.refocus(surface.wl_surface());
            }
        }
    }

    /// A popup grab takes the keyboard and the pointer until the popups close, as anvil's
    /// does. Only a client the user is with gets one, and only for an input event the user
    /// made: it names the serial of the last button press sent to it, while it holds the
    /// pointer, or of the last key press or release sent to it, while it holds the keyboard
    /// (`GrabSerials`, as mutter checks them). A client cannot take the keyboard from another
    /// by opening a popup. The grab's end hands the keyboard to the popups' root, so the grab
    /// takes the keyboard only when that root can keep it: never for a layer surface whose
    /// interactivity is `none`, a bar, nor for one that waits for a click since Super+Escape,
    /// and while a layer surface holds the keyboard exclusively only for its own popups; any
    /// other grab takes the pointer only. A grab
    /// refused leaves the popup shown without it, as a popover a client opens at start is,
    /// except one of a window the user cannot see, minimised, on an inactive workspace, not
    /// placed yet or drawing nothing, whose popup is dismissed.
    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        // Each refusal is logged at debug, with its reason, the client's pid and the popup.
        let (pid, id) = (
            client_pid(&self.display_handle, surface.wl_surface()),
            surface.wl_surface().id(),
        );
        // While locked, the keyboard and the pointer stay with the lock surfaces.
        if self.lock.is_some() {
            tracing::debug!(reason = "the session is locked", ?pid, %id, "a popup's grab is refused");
            return;
        }
        if last_popup(surface.wl_surface()).0 > POPUP_LEVELS {
            tracing::debug!(reason = "the popup was dismissed as it was made", ?pid, %id, "a popup's grab is refused");
            return;
        }
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            tracing::debug!(reason = "the seat is unknown", ?pid, %id, "a popup's grab is refused");
            return;
        };
        let popup = PopupKind::Xdg(surface);
        let Some(root) = popup_root(&popup) else {
            tracing::debug!(reason = "the popup has no root", ?pid, %id, "a popup's grab is refused");
            return;
        };
        // A popup of a window the user cannot see, minimised, on an inactive workspace, not
        // placed yet or drawing nothing, takes neither the keyboard nor the pointer: it is
        // dismissed.
        if self.popup_root_place(&root).is_none()
            || self.window_for(&root).is_some_and(|window| !shown(&window))
        {
            if let PopupKind::Xdg(surface) = &popup {
                surface.send_popup_done();
            }
            tracing::debug!(reason = "its window is not placed or not shown: dismissed", ?pid, %id, "a popup's grab is refused");
            return;
        }
        let (keyboard, pointer) = (seat.get_keyboard(), seat.get_pointer());
        let Some(client) = root.client().map(|client| client.id()) else {
            tracing::debug!(reason = "the root has no client", ?pid, %id, "a popup's grab is refused");
            return;
        };
        let held = |focus: Option<WlSurface>| {
            focus
                .and_then(|surface| surface.client())
                .is_some_and(|holder| holder.id() == client)
        };
        let clicked = self.grab_serials.clicked(serial, &client)
            && pointer.as_ref().is_some_and(|p| held(p.current_focus()));
        let typed = self.grab_serials.typed(serial, &client)
            && keyboard.as_ref().is_some_and(|k| held(k.current_focus()));
        if !(clicked || typed) {
            tracing::debug!(
                reason = "the serial is not the client's last press or key while it holds the pointer or the keyboard",
                ?pid,
                %id,
                "a popup's grab is refused"
            );
            return;
        }
        // The grab's end hands the keyboard to the popups' root: the grab takes it only when the
        // root can keep it, and while a surface holds it exclusively only when that surface is
        // the root, so that it comes back to a surface that keeps it.
        let takes_keyboard = self.takes_keyboard(&root)
            && !self
                .exclusive_layer()
                .is_some_and(|surface| surface != root);
        let Ok(mut grab) = self.popups.grab_popup(root, popup, &seat, serial) else {
            tracing::debug!(reason = "the popup manager refused it", ?pid, %id, "a popup's grab is refused");
            return;
        };
        if let Some(keyboard) = keyboard.filter(|_| takes_keyboard) {
            let previous = grab.previous_serial().unwrap_or(serial);
            if keyboard.is_grabbed()
                && !(keyboard.has_grab(serial)
                    || keyboard.has_grab(previous)
                    || self.input_method_grabbed())
            {
                grab.ungrab(PopupUngrabStrategy::All);
                tracing::debug!(reason = "another grab holds the keyboard", ?pid, %id, "a popup's grab is refused");
                return;
            }
            self.eis_focusing(grab.current_grab().as_ref());
            keyboard.set_focus(self, grab.current_grab(), serial);
            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        }
        self.popup_grab = Some(grab.clone());
        if let Some(pointer) = pointer {
            let previous = grab.previous_serial().unwrap_or_else(|| grab.serial());
            if pointer.is_grabbed() && !(pointer.has_grab(serial) || pointer.has_grab(previous)) {
                grab.ungrab(PopupUngrabStrategy::All);
                tracing::debug!(reason = "another grab holds the pointer", ?pid, %id, "a popup's grab is refused");
                return;
            }
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
    }
}

/// The pid of `surface`'s client: the log names a client by it, as the frame times do.
fn client_pid(dh: &DisplayHandle, surface: &WlSurface) -> Option<i32> {
    surface
        .client()
        .and_then(|client| client.get_credentials(dh).ok())
        .map(|peer| peer.pid)
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    /// A key changed a lock, or a new keymap lit other LEDs: every keyboard shows them.
    fn led_state_changed(&mut self, _seat: &Seat<Self>, led_state: LedState) {
        self.show_leds(led_state);
    }

    /// A client set the cursor with `wl_pointer.set_cursor` or `wp_cursor_shape_v1`, or Smithay
    /// reset it to the default when the pointer's focus changed. Its owner is the client of the
    /// cursor surface, else the client the pointer is over.
    fn cursor_image(&mut self, seat: &Seat<Self>, image: CursorImageStatus) {
        let owner = match &image {
            CursorImageStatus::Surface(surface) => surface.client(),
            // Smithay resets from inside the pointer's motion, which holds the pointer: asking
            // it for its focus there deadlocks, and the default needs no owner.
            _ if image == CursorImageStatus::default_named() => None,
            _ => seat
                .get_pointer()
                .and_then(|pointer| pointer.current_focus())
                .and_then(|surface| surface.client()),
        };
        self.cursor_status = (image, owner.map(|client| client.id()));
        self.request_redraw();
    }

    /// The clipboard and the primary selection follow the keyboard: the client that gains the
    /// focus is sent an offer of each selection, and no other client is sent one. An offer a client already holds stays
    /// readable after it loses the focus, for as long as the selection's source answers:
    /// Smithay checks no focus on `wl_data_offer.receive` and keeps the offer's object data to
    /// itself, so the compositor cannot withdraw it.
    ///
    /// The text inputs follow the keyboard too, except while the session is locked
    /// (`input_method.rs`).
    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        // Smithay calls this for every new focus but none; `set_keyboard_focus` marks that.
        self.grab_serials.focus = Some(SERIAL_COUNTER.next_serial());
        // The focus outline moves.
        self.request_redraw();
        let client = focused.and_then(|surface| surface.client());
        self.aids_focus_changed(focused);
        set_primary_focus(&self.display_handle, seat, client.clone());
        set_data_device_focus(&self.display_handle, seat, client);
        self.text_input_focus(focused.cloned());
        // A lock or a confinement follows the keyboard (decision 30), a trusted prompt focused
        // or left starts or ends the aids' quiet (AX11), and the magnifier follows the keyboard
        // unless the pointer moved it: the view then stays with the pointer. Once the dispatch
        // is done: a popup's grab moves the keyboard while it holds the pointer, whose location
        // the first and the last read, and Smithay calls this holding the keyboard, which the
        // aids read.
        self.loop_handle.insert_idle(|state| {
            // The focus is one of what decides what stands above the top layer (`marks::lifted`).
            if state.space.elements().any(is_full_screen) {
                state.repoint();
            }
            state.refresh_constraint();
            state.aids_quiet_changed();
        });
        if let Some(surface) = focused.cloned().filter(|_| !self.a11y.pointing) {
            self.loop_handle
                .insert_idle(move |state| state.zoom_to_focus(&surface));
        }
    }

    /// Each finger goes to the surface under it (`touch.rs`).
    /// Smithay asks once the first finger is sent.
    fn touch_down_grab(&mut self, start_data: TouchGrabStartData<Self>) -> impl TouchGrab<Self> {
        self.press_sent_to(start_data.focus.as_ref().map(|(surface, _)| surface));
        crate::touch::Fingers::new(start_data)
    }
}

/// The device a window grab follows, with the start of its own grab.
enum Grabbed {
    Pointer(PointerHandle<State>, GrabStartData<State>),
    Touch(TouchHandle<State>, TouchGrabStartData<State>),
}

impl Grabbed {
    /// Where the press or the touch was, or the pointer at the request, for a menu's press.
    fn location(&self) -> Point<f64, Logical> {
        match self {
            Self::Pointer(_, start) => start.location,
            Self::Touch(_, start) => start.location,
        }
    }
}

impl SelectionHandler for State {
    type SelectionUserData = ();
}

impl DataDeviceHandler for State {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl OutputHandler for State {
    fn output_bound(&mut self, output: Output, wl_output: WlOutput) {
        self.workspace_output_bound(&output, &wl_output);
        // A state object made before its client bound the output is sent it now.
        self.send_toplevel_states();
    }
}

impl SecurityContextHandler for State {
    /// Clients connecting through the context's listener carry it: they are granted none of the
    /// privileged globals, whatever their identity (OS4).
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        let inserted = self
            .loop_handle
            .insert_source(source, move |stream, _, state| {
                let data = state.client_state(&stream, Some(context.clone()));
                if let Err(error) = state.display_handle.insert_client(stream, data) {
                    tracing::warn!(%error, "a sandboxed client could not be added");
                }
            });
        if let Err(error) = inserted {
            tracing::warn!(error = %error.error, "a security context cannot be listened on");
        }
    }
}

impl IdleNotifierHandler for State {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        match self.import_dmabuf(&dmabuf) {
            Ok(()) => {
                if let Err(error) = notifier.successful::<Self>() {
                    tracing::warn!(%error, "an imported dmabuf has no buffer");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "a dmabuf could not be imported");
                notifier.failed();
            }
        }
    }
}

impl DrmSyncobjHandler for State {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.syncobj_state.as_mut()
    }
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        // The first output's scale until a frame shows the surface: `frame_done` then sends the
        // scale of the output it is shown on, and every later change of it.
        let scale = self
            .space
            .outputs()
            .next()
            .map_or(1.0, |output| output.current_scale().fractional_scale());
        with_states(&surface, |states| {
            with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
        });
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    /// A token is good when its serial is the user's input to the client that asks for it, on
    /// this seat, in one of two ways.
    ///
    /// The serial is the last button press, and this compositor delivered it to a surface of
    /// that client: a bar, or a notification's popup, that never takes the keyboard gets its
    /// token from the click (doc_bar.md, BR4), as KWin and mutter take a recent input serial.
    /// The press must be the latest input: a later press of any kind, a key, a button, a finger
    /// or a pen, to whichever client, or a later change of the keyboard focus, to a surface or
    /// to none, supersedes it; its release does not. A client behind a security context gets no
    /// token this way.
    ///
    /// Otherwise the client holds the keyboard focus of this seat, which it gets from the
    /// user's click or from mapping a window while nothing else holds it (`place`), and the
    /// serial is one this compositor sent since that focus; the focused client always holds its
    /// own enter serial, so the range only keeps out serials never sent, and the focus check is
    /// what keeps other clients out.
    ///
    /// No client gets a token while the session is locked: the lock surfaces hold the input
    /// (L14).
    ///
    /// A token ends after `ACTIVATION_TOKEN_LIFETIME`, or when the user turns elsewhere
    /// (`keep_tokens_of`).
    fn token_created(&mut self, _token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        self.xdg_activation_state
            .retain_tokens(|_, token| token.timestamp.elapsed() < ACTIVATION_TOKEN_LIFETIME);
        if self.lock.is_some() {
            return false;
        }
        let (Some((serial, seat)), Some(client)) = (data.serial, data.client_id) else {
            return false;
        };
        if Seat::from_resource(&seat).as_ref() != Some(&self.seat) {
            return false;
        }
        // The seat named is a resource of the client that asks.
        let Some(asking) = seat.client() else {
            return false;
        };
        data.user_data
            .insert_if_missing_threadsafe(|| Program::of(&asking));
        let outside = unconfined(&asking);
        let latest = self.grab_serials.press == Some(serial)
            && self
                .grab_serials
                .focus
                .is_none_or(|focus| serial.is_no_older_than(&focus));
        if outside && latest && self.grab_serials.clicked(serial, &client) {
            return true;
        }
        let Some(keyboard) = self.seat.get_keyboard() else {
            return false;
        };
        let Some(enter) = keyboard.last_enter() else {
            return false;
        };
        let focused = keyboard
            .current_focus()
            .and_then(|surface| surface.client())
            .map(|focused| focused.id());
        focused == Some(client) && serial_since_focus(serial, enter, self.last_input_serial)
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // A token activates once.
        self.xdg_activation_state.remove_token(&token);
        if data.timestamp.elapsed() < ACTIVATION_TOKEN_LIFETIME {
            // While the session is locked a token restores, raises and focuses nothing (L14),
            // as a popup grab takes nothing: the unlock gives the keyboard to the window on top
            // before the lock.
            if self.lock.is_none() {
                // Read first: restoring a window focuses it.
                let before = self.focused_program();
                // A token switches no workspace: a window on an inactive one stays there.
                if let Some(window) = self
                    .window_or_minimised(&surface)
                    .filter(|window| self.on_active_workspace(window))
                {
                    self.unminimise(&window);
                }
                if let Some(window) = self.window_for(&surface) {
                    self.focus(&window);
                }
                if before.as_ref() != maker(&data) {
                    self.drop_tokens_of_loser(before.as_ref());
                }
            }
        }
    }
}

/// The program that made `token` (`token_created`).
fn maker(token: &XdgActivationTokenData) -> Option<&Program> {
    token.user_data.get()
}

/// The hint xdg-dialog-v1 gives `toplevel`; `Unknown` without one.
fn dialog_hint(toplevel: &ToplevelSurface) -> ToplevelDialogHint {
    with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok())
            .map(|role| role.dialog_hint)
            .unwrap_or_default()
    })
}

/// xdg_wm_dialog_v1 (decision 33, standard): the modal hint is read at a click
/// (`State::focus_clicked`); a window with a parent stays above it whatever its hint.
impl XdgDialogHandler for State {}

/// The title and the app id `toplevel` has set, empty when it has set none.
fn names(toplevel: &ToplevelSurface) -> (String, String) {
    with_states(toplevel.wl_surface(), |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok())
            .map(|role| {
                (
                    role.title.clone().unwrap_or_default(),
                    role.app_id.clone().unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    })
}

/// One of the counts of what a client has.
type Held = fn(&ClientState) -> &AtomicUsize;

/// Ends what `State::count` began, as the object goes. The counts of a client that went are gone.
fn uncount(surface: &WlSurface, held: Held) {
    let client = surface.client();
    if let Some(data) = client.as_ref().and_then(Client::get_data::<ClientState>) {
        held(data).fetch_sub(1, Ordering::Relaxed);
    }
}

/// Ends what `State::count_shell` began.
pub(crate) fn uncount_shell(surface: &WlSurface) {
    uncount(surface, |client| &client.shells);
}

/// The parent a popup's surface has in its role's data, or `None` for any other surface.
fn popup_parent(surface: &WlSurface) -> Option<WlSurface> {
    with_states(surface, |states| {
        let data = states.data_map.get::<XdgPopupSurfaceData>()?;
        let role = data.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        role.parent.clone()
    })
}

/// Puts the popup on `surface` on `parent`.
fn set_popup_parent(surface: &WlSurface, parent: Option<WlSurface>) {
    with_states(surface, |states| {
        if let Some(data) = states.data_map.get::<XdgPopupSurfaceData>() {
            let mut role = data.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            role.parent = parent;
        }
    });
}

/// The level of the last popup made on `surface`, 0 when none was, and whether it is still there.
fn last_popup(surface: &WlSurface) -> (usize, bool) {
    let last = with_states(surface, |states| {
        let last = states.data_map.get::<Mutex<LastPopup>>()?;
        let last = last.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Some((last.level, last.popup.clone()))
    });
    last.map_or((0, false), |(level, popup)| {
        (level, popup.is_some_and(|popup| popup.is_alive()))
    })
}

/// How many levels the popup on `surface` stands at by its parents, and the topmost of them: a
/// window, a layer surface, or a popup with no parent (a layer surface takes a popup after it is
/// made). `None` when that is another surface, or when the way up is longer than a popup's may be
/// or comes back to `surface`: the surface of a popup that closed can be made a popup again while
/// its own popups remain.
fn popup_above(surface: &WlSurface) -> Option<(usize, Option<WlSurface>)> {
    let mut top = None;
    let mut next = popup_parent(surface);
    for level in 1..=POPUP_LEVELS + 1 {
        let Some(parent) = next else {
            return Some((level, top));
        };
        match get_role(&parent) {
            Some(XDG_POPUP_ROLE) if parent != *surface => next = popup_parent(&parent),
            Some(XDG_TOPLEVEL_ROLE | LAYER_SURFACE_ROLE) => return Some((level, Some(parent))),
            _ => return None,
        }
        top = Some(parent);
    }
    None
}

/// The window or layer surface `popup` is opened over, if its way up is one `popup_above` takes:
/// Smithay's own walk goes on to the end of any.
pub(crate) fn popup_root(popup: &PopupKind) -> Option<WlSurface> {
    popup_above(popup.wl_surface())?;
    find_popup_root_surface(popup).ok()
}

/// Ends the client of a surface made a second window or popup, whose data is `data`, while its
/// first is still there, with xdg-shell's error for it: Smithay takes both, and the bound on a
/// client's surfaces would bound neither.
fn already_constructed(data: Option<&XdgShellSurfaceUserData>, what: &str) {
    match data {
        Some(data) => data.xdg_surface().post_error(
            xdg_surface::Error::AlreadyConstructed,
            format!("the surface's {what} is still there"),
        ),
        None => tracing::warn!(
            what,
            "a second one of a surface is refused, and has no data"
        ),
    }
}

impl State {
    /// Ends the client of `popup`, made with a parent it cannot have, with xdg-shell's error for
    /// it, and leaves the popup without a parent.
    fn refuse_popup_parent(&self, popup: &PopupSurface) {
        set_popup_parent(popup.wl_surface(), None);
        // The error is the shell's, which Smithay does not give here. A client that destroys its
        // shell before its popups is already ended.
        let mut shell = None;
        if let Some(client) = popup.wl_surface().client() {
            let objects = self.display_handle.backend_handle();
            let found = objects.with_all_objects_for(client.id(), |id| {
                if id.interface().name == XdgWmBase::interface().name {
                    shell = Some(id);
                }
            });
            if let Err(error) = found {
                tracing::debug!(%error, "the client of a refused popup is gone");
            }
        }
        let shell = shell.and_then(|id| XdgWmBase::from_id(&self.display_handle, id).ok());
        match shell {
            Some(shell) => shell.post_error(
                xdg_wm_base::Error::InvalidPopupParent,
                "a popup's parent is a window, a layer surface or a popup, and not one opened on it",
            ),
            None => tracing::warn!("a popup's parent is refused, and its client has no shell"),
        }
    }

    /// Sends the foreign toplevel list `toplevel`'s new title and app id.
    fn rename(&mut self, toplevel: &ToplevelSurface) {
        let Some(window) = self.window_or_minimised(toplevel.wl_surface()) else {
            return;
        };
        if let Some(handle) = window.user_data().get::<ForeignToplevelHandle>() {
            let (title, app_id) = names(toplevel);
            handle.send_title(&title);
            handle.send_app_id(&app_id);
            handle.send_done();
        }
    }
}

/// Whether `serial` is one this compositor has sent since the keyboard entered the focused
/// surface at `enter`: no older than `enter`, and no newer than the last key or button event.
/// Serials wrap, so "older" is the wrapping order Smithay's `Serial` compares in.
fn serial_since_focus(serial: Serial, enter: Serial, last_input: Option<Serial>) -> bool {
    let newest = last_input
        .filter(|last| last.is_no_older_than(&enter))
        .unwrap_or(enter);
    serial.is_no_older_than(&enter) && newest.is_no_older_than(&serial)
}

/// xdg-toplevel-icon (doc_own_stack.md decision 33, standard): the compositor answers the
/// manager (`toplevel_icon.rs`); each icon passes its requests on to Smithay's, whose checks
/// need this handler.
impl smithay::wayland::xdg_toplevel_icon::XdgToplevelIconHandler for State {}

/// Whether `request` takes `region` past `REGION_RECTS`: it is ignored, so the region stays as it
/// was at the bound, and its window may take or miss clicks in the wrong places. The client is
/// not closed for it: every X11 program is on the one connection of xwayland-satellite.
fn region_refused<I: Resource>(state: &mut State, region: &I, request: &dyn Any) -> bool {
    use wl_region::Request::{Add, Subtract};
    let Some(Add { width, height, .. } | Subtract { width, height, .. }) = request.downcast_ref()
    else {
        return false;
    };
    // Smithay keeps no empty one.
    if *width <= 0 || *height <= 0 {
        return false;
    }
    let sent = state.region_rects.entry(region.id()).or_default();
    if *sent < REGION_RECTS {
        *sent = sent.saturating_add(1);
        return false;
    }
    // One past the bound is a region already said to be there.
    if *sent == REGION_RECTS {
        *sent = sent.saturating_add(1);
        tracing::warn!(
            region = ?region.id(),
            "a region has too many rectangles: the rest are ignored"
        );
    }
    true
}

/// How many levels of subsurfaces are under `surface`, and how many surfaces those are with it.
fn tree_under(surface: &WlSurface) -> (usize, usize) {
    let (mut levels, mut surfaces) = (0_usize, 1_usize);
    let mut level = get_children(surface);
    while !level.is_empty() {
        levels = levels.saturating_add(1);
        surfaces = surfaces.saturating_add(level.len());
        level = level.iter().flat_map(get_children).collect();
    }
    (levels, surfaces)
}

/// Whether `request` would make a tree of subsurfaces deeper than `SUBSURFACE_DEPTH` or larger
/// than `TREE_SURFACES`, the subsurfaces its surface already has included: its client is ended with
/// `wl_subcompositor.bad_parent` before Smithay joins the two trees. Both are within the bounds, as
/// every tree is made here, so looking at them is short. The request makes an object, so it cannot
/// be ignored as `region_refused` does. No X11 program can bring this on xwayland-satellite's
/// connection: the satellite makes one subsurface a window, its own title bar.
fn subsurface_refused<I: Resource>(subcompositor: &I, request: &dyn Any) -> bool {
    let Some(wl_subcompositor::Request::GetSubsurface {
        surface, parent, ..
    }) = request.downcast_ref()
    else {
        return false;
    };
    let (mut root, mut depth) = (parent.clone(), 1_usize);
    while let Some(above) = get_parent(&root) {
        root = above;
        depth = depth.saturating_add(1);
    }
    let (levels, joining) = tree_under(surface);
    let (_, present) = tree_under(&root);
    if depth.saturating_add(levels) <= SUBSURFACE_DEPTH
        && present.saturating_add(joining) <= TREE_SURFACES
    {
        return false;
    }
    subcompositor.post_error(
        wl_subcompositor::Error::BadParent,
        format!(
            "subsurfaces are at most {SUBSURFACE_DEPTH} levels and {TREE_SURFACES} surfaces a tree"
        ),
    );
    true
}

/// Keeps the numbers of a popup's positioner within `FAR`, which Smithay places the popup with, in
/// plain `i32` sums. The anchor point is then within 2 `FAR`, the popup's corners within 5, and the
/// distances to an output's edges, whose place `unconstrain_popup` bounds too, and the sums made
/// with them within 16: 2^28. A number is bounded, not refused: ignoring the request would place
/// the popup with the numbers before it, or with none, and closing the client would close every X11
/// program, all on the one connection of xwayland-satellite. A size below the least stays below it,
/// for Smithay to refuse.
fn bound_positioner(request: &mut dyn Any) {
    use xdg_positioner::Request::{SetAnchorRect, SetOffset, SetParentSize, SetSize};
    let bound = |numbers: [&mut i32; 2]| {
        for number in numbers {
            *number = (*number).clamp(-FAR, FAR);
        }
    };
    match request.downcast_mut() {
        Some(
            SetSize {
                width: a,
                height: b,
            }
            | SetOffset { x: a, y: b }
            | SetParentSize {
                parent_width: a,
                parent_height: b,
            },
        ) => bound([a, b]),
        Some(SetAnchorRect {
            x,
            y,
            width,
            height,
        }) => {
            bound([x, y]);
            bound([width, height]);
        }
        _ => {}
    }
}

/// What `smithay::delegate_dispatch2!(State)` writes, with one step before Smithay's handler: a
/// request `crate::layer::refused`, `crate::layer::second_refused`,
/// `crate::toplevel_drag::refused_selection` or `subsurface_refused` refuses ends its client and
/// never reaches that handler, and neither does one `region_refused` ignores; a positioner's
/// reaches it as `bound_positioner` leaves it.
impl<I, U> smithay::reexports::wayland_server::Dispatch<I, U> for State
where
    I: Resource,
    I::Request: 'static,
    U: smithay::wayland::Dispatch2<I, State>,
{
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &I,
        mut request: I::Request,
        data: &U,
        dhandle: &DisplayHandle,
        data_init: &mut smithay::reexports::wayland_server::DataInit<'_, Self>,
    ) {
        if crate::layer::refused(resource, &request)
            || crate::layer::second_refused(state, resource, &request)
            || crate::toplevel_drag::refused_selection(state, &request)
            || region_refused(state, resource, &request)
            || subsurface_refused(resource, &request)
        {
            return;
        }
        bound_positioner(&mut request);
        data.request(state, client, resource, request, dhandle, data_init);
    }

    fn destroyed(state: &mut Self, client: ClientId, resource: &I, data: &U) {
        state.region_rects.remove(&resource.id());
        data.destroyed(state, client, resource);
    }
}

impl<I, U> smithay::reexports::wayland_server::GlobalDispatch<I, U> for State
where
    I: Resource,
    U: smithay::wayland::GlobalDispatch2<I, State>,
{
    fn bind(
        state: &mut Self,
        dhandle: &DisplayHandle,
        client: &Client,
        resource: smithay::reexports::wayland_server::New<I>,
        data: &U,
        data_init: &mut smithay::reexports::wayland_server::DataInit<'_, Self>,
    ) {
        data.bind(state, dhandle, client, resource, data_init);
    }

    fn can_view(client: Client, data: &U) -> bool {
        data.can_view(&client)
    }
}

#[cfg(test)]
mod tests {
    use super::serial_since_focus;
    use smithay::utils::Serial;

    #[test]
    fn only_a_serial_sent_since_the_focus_is_accepted() {
        let s = Serial::from;
        // Focus entered at 10; the last key or button event carried 14.
        assert!(serial_since_focus(s(10), s(10), Some(s(14))));
        assert!(serial_since_focus(s(12), s(10), Some(s(14))));
        assert!(serial_since_focus(s(14), s(10), Some(s(14))));
        // Before the focus, or never sent.
        assert!(!serial_since_focus(s(9), s(10), Some(s(14))));
        assert!(!serial_since_focus(s(15), s(10), Some(s(14))));
        assert!(!serial_since_focus(s(0x4000_0000), s(7), Some(s(14))));
        // No input since the focus: only the focus serial itself.
        assert!(serial_since_focus(s(10), s(10), Some(s(4))));
        assert!(!serial_since_focus(s(11), s(10), None));
        // Across the wrap of the counter.
        assert!(serial_since_focus(s(2), s(u32::MAX - 1), Some(s(3))));
        assert!(!serial_since_focus(s(4), s(u32::MAX - 1), Some(s(3))));
    }
}
