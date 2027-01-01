//! The compositor's state: the protocol globals, the space of windows and its outputs, the seat
//! and the backend that draws them.

use crate::a11y::Look;
use crate::background_effect::Blurs;
use crate::cursor::Cursor;
use crate::grabs::Step;
use crate::handlers::{shown, HeldCommit};
use crate::headless::{FrameStats, Headless};
use crate::identity::{AllowList, Identity, Peer, Privilege, Proc, Process};
use crate::input_method::PlacedPopup;
use crate::keyboard_group::protocol::athanor_keyboard_group_v1::AthanorKeyboardGroupV1;
use crate::lock::Lock;
use crate::look::{FilterElement, Filters};
use crate::marks::{Marks, Stacked};
use crate::output_management::OutputManagement;
use crate::output_power::OutputPower;
use crate::space::Space;
use crate::toplevel_state::protocol::athanor_toplevel_state_v1::AthanorToplevelStateV1;
use crate::udev::Drm;
use crate::winit::Nested;
use crate::workspace::{Bound, Strip, WorkspaceId};
use crate::workspace_tiling::protocol::athanor_workspace_tiling_v1::AthanorWorkspaceTilingV1;
use crate::Error;
use smithay::backend::allocator::dmabuf::Dmabuf;
use smithay::backend::input::InputTime;
use smithay::backend::renderer::damage::{
    Error as DamageError, OutputDamageTracker, RenderOutputResult,
};
use smithay::backend::renderer::element::{
    default_primary_scanout_output_compare, Kind, RenderElement, RenderElementStates,
};
use smithay::backend::renderer::utils::RendererSurfaceStateUserData;
use smithay::backend::renderer::{ImportDma, Texture};
use smithay::desktop::utils::{
    send_frames_surface_tree, surface_presentation_feedback_flags_from_states,
    surface_primary_scanout_output, update_surface_primary_scanout_output,
    with_surfaces_surface_tree, OutputPresentationFeedback,
};
use smithay::desktop::{
    layer_map_for_output, LayerSurface, PopupGrab, PopupManager, Window, WindowSurfaceType,
};
use smithay::input::keyboard::Keycode;
use smithay::input::pointer::CursorImageStatus;
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel, WeakOutput};
use smithay::reexports::calloop::channel::{self, Channel};
use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::calloop::{EventLoop, Interest, LoopHandle, LoopSignal, PostAction};
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback;
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
use smithay::reexports::wayland_server::backend::{
    ClientData, ClientId, DisconnectReason, GlobalId, ObjectId,
};
use smithay::reexports::wayland_server::protocol::wl_output::WlOutput;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle};
use smithay::utils::{
    Clock, IsAlive, Logical, Monotonic, Physical, Point, Rectangle, Serial, Size, Time, Transform,
};
use smithay::wayland::compositor::{
    send_surface_state, CompositorClientState, CompositorState, SurfaceAttributes, SurfaceData,
};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::dmabuf::DmabufState;
use smithay::wayland::drm_syncobj::DrmSyncobjState;
use smithay::wayland::foreign_toplevel_list::{ForeignToplevelHandle, ForeignToplevelListState};
use smithay::wayland::fractional_scale::{with_fractional_scale, FractionalScaleManagerState};
use smithay::wayland::idle_inhibit::IdleInhibitManagerState;
use smithay::wayland::idle_notify::IdleNotifierState;
use smithay::wayland::image_capture_source::{
    OutputCaptureSourceState, ToplevelCaptureSourceState,
};
use smithay::wayland::image_copy_capture::{Frame, ImageCopyCaptureState, Session, SessionRef};
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::presentation::{PresentationState, Refresh};
use smithay::wayland::security_context::{SecurityContext, SecurityContextState};
use smithay::wayland::selection::data_device::DataDeviceState;
use smithay::wayland::session_lock::SessionLockManagerState;
use smithay::wayland::shell::wlr_layer::{Layer, WlrLayerShellState};
use smithay::wayland::shell::xdg::{ToplevelSurface, XdgShellState};
use smithay::wayland::shm::ShmState;
use smithay::wayland::single_pixel_buffer::SinglePixelBufferState;
use smithay::wayland::socket::ListeningSocketSource;
use smithay::wayland::viewporter::ViewporterState;
use smithay::wayland::virtual_keyboard::{VirtualKeyboardDevice, VirtualKeyboardManagerState};
use smithay::wayland::virtual_pointer::{VirtualPointerDevice, VirtualPointerManagerState};
use smithay::wayland::xdg_activation::XdgActivationState;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{error::TrySendError, Sender};

/// A surface on no output, or shown on another one, still gets a frame callback this often.
pub const FRAME_THROTTLE: Duration = Duration::from_secs(1);

/// How long a withdrawn `wl_output` global keeps its name before it is destroyed, as wlroots'
/// `wlr_global_destroy_safe` does: a client that sent `bind` before it read `global_remove` is
/// still answered by the global it meant.
pub const OUTPUT_GRACE: Duration = Duration::from_secs(5);

/// What the outputs show where no surface is: cosmic-comp's clear colour, srgb(39,41,42), so
/// that the shell's surfaces match the cosmic-comp goldens (OS19, item 1; #736). cosmic-bg
/// covers it with the wallpaper in both sessions.
pub const BACKGROUND: [f32; 4] = [39.0 / 255.0, 41.0 / 255.0, 42.0 / 255.0, 1.0];

/// The keyboard's repeat: the delay before a held key repeats, in milliseconds, and the
/// repeats per second.
pub const REPEAT_DELAY: i32 = 200;
pub const REPEAT_RATE: i32 = 25;

/// What draws the outputs.
pub enum Backend {
    /// A window of a parent compositor.
    Nested(Box<Nested>),
    /// Virtual outputs drawn off screen.
    Headless(Box<Headless>),
    /// The monitors of a GPU, through DRM and KMS, in a session of the seat (C1 task 8).
    Drm(Box<Drm>),
}

pub struct State {
    pub display_handle: DisplayHandle,
    pub loop_handle: LoopHandle<'static, State>,
    /// `OUTPUT_GRACE`, a field so that a test need not wait for it.
    pub output_grace: Duration,
    pub loop_signal: LoopSignal,
    pub clock: Clock<Monotonic>,

    pub space: Space,
    pub popups: PopupManager,
    /// The last popup grab: a popup destroyed under it hands the keyboard, if the grab took it,
    /// to the grab's current popup (`popup_destroyed`), and the compositor closes its popups
    /// where it ends the grab itself (`close_grabbed_popups`).
    pub popup_grab: Option<PopupGrab<Self>>,
    pub seat: Seat<Self>,
    /// Whether a window went while the clients' requests are served: the pointer is given to what
    /// is under it once they are (`settle_gone`), however many windows went.
    pub repoint_due: bool,
    /// The tiled workspaces a window went from, laid out at the same time.
    pub layouts_due: Vec<WorkspaceId>,
    /// How many times `State::under` looked for what is under a point; the fixture reads it.
    #[cfg(test)]
    pub looked_under: Cell<usize>,
    /// How many times `State::focus` gave a window the keyboard; the fixture reads it.
    #[cfg(test)]
    pub focused: usize,
    /// How many times `State::workspaces_changed` ran; the fixture reads it.
    #[cfg(test)]
    pub workspace_changes: usize,
    /// How many times a workspace's tiles were laid out; the fixture reads it.
    #[cfg(test)]
    pub layouts: usize,
    /// The serial of the newest key or button event sent to a client.
    pub last_input_serial: Option<Serial>,
    /// The keys whose press the compositor kept for itself: their release is kept as well.
    pub kept_keys: Vec<Keycode>,
    /// The actions of the bound keys pressed, in order (`State::fire`); the fixture reads them.
    #[cfg(test)]
    pub fired: Vec<crate::bindings::Action>,
    /// The LEDs shown on the keyboards, in order (`State::show_leds`); the fixture reads them.
    #[cfg(test)]
    pub leds_shown: Vec<smithay::reexports::input::Led>,
    /// The press of Super, alone, whose release shows the launcher unless another key, a
    /// button, an axis or a gesture comes first (plan D4).
    pub super_tap: Option<Keycode>,
    /// The key of the reveal key's press while it is held: every window then shows the name
    /// its security context gives (OS4, `reveal.rs`).
    pub reveal: Option<Keycode>,
    /// The toplevels exported by xdg-foreign (`foreign.rs`).
    pub foreign: crate::foreign::Foreign,
    /// The touchpad gesture in progress (`gestures.rs`).
    pub gesture: Option<crate::gestures::Kind>,
    /// The windows owed an answer to a decoration request (`decoration.rs`).
    pub decoration_owed: Vec<WlSurface>,
    /// KDE's server-decoration global, which answers client-side to every request.
    pub kde_decoration: smithay::wayland::shell::kde::decoration::KdeDecorationState,
    /// The surfaces whose current content has a FIFO barrier not yet cleared (`pacing.rs`).
    pub fifo_surfaces: HashMap<ObjectId, WlSurface>,
    /// How many rectangles each region has been sent (`handlers::region_refused`).
    pub region_rects: HashMap<ObjectId, usize>,
    /// The touch points the seat was told of (`touch.rs`).
    pub touches: crate::touch::Touches,
    /// The barrel buttons each tablet tool holds pressed, as the seat knows them (`tablet.rs`).
    pub tool_pressed:
        std::collections::HashMap<smithay::backend::input::TabletToolDescriptor, Vec<u32>>,
    /// Counts the locks taken: a request for the session bus carries the epoch it was asked
    /// in, and the worker drops one asked before a lock (`session_calls`).
    pub lock_epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// The session-bus worker of the key bindings; none headless.
    pub session_calls: Option<crate::session_calls::SessionCalls>,
    /// Orca's keyboard monitor: who watches and grabs keys (`keyboard_monitor.rs`).
    pub keyboard_monitor: crate::keyboard_monitor::Monitor,
    /// The EIS contexts of the portal backend's sessions (`eis.rs`).
    pub(crate) eis: crate::eis::Eis,
    /// The keyboard aids of AX11, their settings and the keys they hold (`aids.rs`).
    pub aids: crate::aids::Aids,
    /// The modifiers each virtual keyboard last set, applied to its own keys only
    /// (`with_keymap_of`).
    pub virtual_modifiers: HashMap<VirtualKeyboardDevice, [u32; 4]>,
    /// The keys each virtual keyboard holds that went past the input method's grab, whose
    /// release goes past it too. Only evdev's key codes are kept, each once, so an entry holds
    /// at most 768.
    pub past_grab_keys: HashMap<VirtualKeyboardDevice, HashSet<Keycode>>,
    /// The virtual keyboard whose keymap the seat has, the keyboard that sent the last key;
    /// none while the seat has its own (`with_keymap_of`).
    pub virtual_keymap: Option<crate::input::VirtualKeymap>,
    /// The text inputs and the input method (`input_method.rs`).
    pub composing: crate::input_method::Composing,
    /// The buttons each virtual pointer holds, whose release goes on while the session is
    /// locked; a pointer's entry goes with it. Only evdev's button codes are counted, so an entry
    /// holds at most 512.
    pub virtual_buttons: HashMap<VirtualPointerDevice, Vec<u32>>,
    /// The identities (executable and unit, as the grants go) whose exclusive layer surface
    /// held the keyboard when the user pressed Super+Escape: their exclusive layer surfaces,
    /// on any connection, hold it again only after a click on one of their surfaces
    /// (`escape_exclusive`).
    pub escaped: Vec<Identity>,
    /// The layer surfaces open at that press of an identity marked `trusted-prompt`, which is
    /// not in `escaped`: they alone hold the keyboard again only after a click on one of its
    /// surfaces, and a surface it opens later is not among them (`escape_exclusive`).
    pub escaped_prompts: Vec<WlSurface>,
    /// The locks the user asked for with Super+Escape (`request_lock`).
    pub lock_requests: u64,
    /// Why the compositor must end with an error: set by `fail`, read by `main` once the loop
    /// has stopped.
    pub fatal: Option<String>,
    /// The cursor a client set last and that client, or the default and no client: shown only
    /// while that client holds the pointer's focus (`shown_cursor`).
    pub cursor_status: (CursorImageStatus, Option<ClientId>),
    /// The cursor theme the pointer is drawn with, on a monitor and in a capture that asks for it.
    pub cursor: Cursor,
    pub grab_serials: GrabSerials,
    pub backend: Backend,

    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub layer_shell_state: WlrLayerShellState,
    pub shm_state: ShmState,
    pub seat_state: SeatState<Self>,
    pub dmabuf_state: DmabufState,
    pub xdg_activation_state: XdgActivationState,
    pub data_device_state: DataDeviceState,
    /// The icons of the drags in progress (`dnd.rs`).
    pub drag_icons: Vec<crate::dnd::DragIcon>,
    /// The toplevels attached to drags (`toplevel_drag.rs`).
    pub toplevel_drags: crate::toplevel_drag::ToplevelDrags,
    /// Primary selection and data control (`clipboard`).
    pub clipboard: crate::clipboard::Clipboard,
    /// linux-drm-syncobj-v1, offered only on a render node that can wait on a syncobj.
    pub syncobj_state: Option<DrmSyncobjState>,
    /// The clients' frame times and the outputs' draw times.
    pub frame_stats: Option<FrameStats>,
    /// The commits waiting on a fence, each with the event source that waits on it.
    pub held: Vec<HeldCommit>,
    /// The windows `place` cascaded, or placed first, in that order (`cascaded`).
    pub spawned: Vec<Window>,
    /// The sequence number of the next held commit.
    pub next_held: u64,
    /// Given to each client's `ClientState`, which sends its id on disconnection.
    pub client_gone: channel::Sender<ClientId>,

    pub foreign_toplevel_state: ForeignToplevelListState,
    pub toplevel_capture_state: ToplevelCaptureSourceState,
    pub output_capture_state: OutputCaptureSourceState,
    pub image_copy_capture_state: ImageCopyCaptureState,
    /// The capture sessions in progress; dropping one stops it.
    pub capture_sessions: Vec<Session>,
    /// The frames asked for, answered at the next frame of the outputs (`serve_captures`).
    pub captures: Vec<(SessionRef, Frame)>,
    pub lock_state: SessionLockManagerState,
    /// The session's lock, while it is locked.
    pub lock: Option<Lock>,
    /// The DRM leases granted (decision 36); only the udev backend grants one.
    pub leases: crate::drm_lease::Leases<crate::drm_lease::Lease>,
    pub idle_notifier_state: IdleNotifierState<Self>,
    /// The surfaces that hold idle inhibitors, with how many each holds (`idle_inhibit`).
    pub inhibitors: HashMap<WlSurface, usize>,
    /// The keyboard-shortcuts inhibitors and the clients Ctrl+Alt+Tab suspended (`constraints`).
    pub input_hold: crate::constraints::Held,
    /// xdg_system_bell_v1's bells, shown on the focus outline (decision 33).
    pub bell: crate::bell::Bell,
    /// The surfaces that set an ext-background-effect-v1 blur region (decision 35).
    pub blurred: crate::background_effect::Regions,
    /// What the clients of ext-workspace-v1 were sent.
    pub workspace_clients: Vec<Bound>,
    /// The workspaces of each output (`workspace`).
    pub workspaces: Vec<Strip>,
    /// The workspaces of the outputs that left, by monitor, for when it comes back
    /// (`workspace::away`, #2156).
    pub away: Vec<crate::workspace::away::Away>,
    /// The workspaces that wait for an output, while none is left (`workspace::away`).
    pub waiting: Vec<crate::workspace::WorkspaceId>,
    /// The number the last workspace made was given.
    pub next_workspace: u64,
    /// The windows of the inactive workspaces, out of the space, each with its location.
    pub parked: Vec<(Window, Point<i32, Logical>)>,
    /// The tree of each tiled workspace (OS12); a workspace without one floats.
    pub tilings: Vec<(WorkspaceId, crate::tiling::Tree<Window>)>,
    /// The window that held the keyboard last, a popup's window for the popup, or that `focus`
    /// gave it to while a layer surface holds it: `restack` keeps it on top while a layer
    /// surface, or nothing, holds the keyboard.
    pub lifted: Option<Window>,
    /// The output the user acted on last: the output under the pointer at its last press, or
    /// under the finger at its last touch-down, on any surface, or the output of the window the user activated through
    /// `athanor_toplevel_actions_v1`. A client mapping or activating its own window never sets
    /// it. `active_output` reads it first (maintainer decision, 2026-12-15).
    pub last_output: Option<WeakOutput>,
    /// The live objects of athanor-workspace-tiling-v1, those of a workspace gone excepted.
    pub workspace_tilings: Vec<AthanorWorkspaceTilingV1>,
    /// How many windows each workspace holds: counted by `workspaces_changed`, which every change
    /// of a window's workspace ends with, and lowered by `left_workspace`.
    pub workspace_windows_held: HashMap<WorkspaceId, usize>,
    /// The workspaces pinned through athanor-workspace-v1, kept when they empty for the
    /// session (decision 32).
    pub pinned: Vec<WorkspaceId>,
    /// The live workspace objects of athanor-workspace-v1, those of a workspace gone excepted.
    pub workspace_objects: Vec<crate::workspace_manager::Workspace>,
    /// The live window objects of athanor-workspace-v1, an inert one excepted.
    pub workspace_windows: Vec<crate::workspace_manager::WorkspaceWindow>,
    /// The live objects of athanor-dock-overlap-v1 (decision 35).
    pub dock_overlaps: Vec<crate::dock_overlap::Overlap>,
    /// Each output's material tier and the objects that follow it (`material.rs`).
    pub materials: crate::material::Materials,
    /// The live state objects of athanor-toplevel-state-v1, an inert one excepted.
    pub toplevel_states: Vec<AthanorToplevelStateV1>,
    /// The live objects of athanor-keyboard-group-v1, an inert one excepted.
    pub keyboard_groups: Vec<AthanorKeyboardGroupV1>,
    /// The group the live objects were last sent (`State::send_keyboard_group`).
    pub sent_group: u32,
    /// Whether the touchpad key has turned the touchpads off, for the session (D16).
    pub touchpads_off: bool,
    /// The live objects of athanor-touchpad-v1 (doc_osd.md K2).
    pub touchpad_switches:
        Vec<crate::touchpad_switch::protocol::athanor_touchpad_switch_v1::AthanorTouchpadSwitchV1>,
    /// The magnifier and the colour filters, and the managers of athanor-a11y-v1.
    pub a11y: crate::a11y::A11y,
    pub focus_theme: crate::focus_theme::FocusTheme,
    /// The bitmaps of the windows' and the popups' shadows (`shadow.rs`).
    pub shadows: crate::shadow::Shadows,
    /// The key bindings of `bindings.toml` with the defaults (`user_bindings.rs`).
    pub user_bindings: crate::user_bindings::UserBindings,
    /// The keyboard's repeat, rate then delay as `repeat_info` takes them: `REPEAT_RATE` and
    /// `REPEAT_DELAY` until `keyboard.toml` sets it.
    pub repeat: (i32, i32),
    /// The minimised windows, out of the space, each with the location it is restored at.
    pub minimised: Vec<(Window, Point<i32, Logical>)>,
    /// The heads sent to the clients of wlr-output-management, and their configurations.
    pub output_management: OutputManagement,
    /// The outputs turned off, and the clients of wlr-output-power-management.
    pub output_power: OutputPower,

    /// Which client is granted which privileged global (OS4), read when the compositor starts.
    pub allow_list: AllowList,
    /// Where a connecting client's executable and cgroup are read.
    pub process: Box<dyn Process>,
    /// The queue of the origin check (`origin.rs`), once the binary has started it: without
    /// it, as in the fixture, a client is granted its transient lines alone.
    pub origin: Option<Sender<crate::origin::Job>>,
    /// The X11 display xwayland-satellite serves, when the compositor holds one.
    pub x11: Option<crate::xwayland::X11>,
    /// The greeter's mode, when the compositor runs in it (doc_own_stack.md OS21): it admits
    /// its clients (`State::greeter_connect`).
    pub greeter: Option<crate::greeter_mode::Greeter>,
}

/// The serials a popup grab may name, as mutter takes them, each with the client it was sent
/// to: the last button press, sent to the client under the pointer, and the last key press and
/// release, sent to the focused client; a window grab may also name the last touch-down, sent to
/// the client under the finger. Serials come from one counter and can be guessed; the client is
/// what keeps one client from naming another's.
#[derive(Debug, Default)]
pub struct GrabSerials {
    pub button: Option<(Serial, ClientId)>,
    /// The last button press and its button, until that button is released: a drag or a window
    /// grab names a press still held (`dnd.rs`, `window_grab`).
    pub held_button: Option<(Serial, u32)>,
    pub touch: Option<(Serial, ClientId)>,
    pub key_press: Option<(Serial, ClientId)>,
    pub key_release: Option<(Serial, ClientId)>,
    /// The last press of any kind, a key, a button, a finger or a pen, whether a client or the
    /// compositor took it: a click grants a token only while it is the last (`token_created`).
    pub press: Option<Serial>,
    /// A serial taken at the last change of the keyboard focus, to a surface or to none: a
    /// click older than it grants no token (`token_created`).
    pub focus: Option<Serial>,
}

impl GrabSerials {
    /// Whether `serial` is the last button press, and was sent to `client`.
    pub fn clicked(&self, serial: Serial, client: &ClientId) -> bool {
        sent(self.button.as_ref(), serial, client)
    }

    /// Whether `serial` is the last touch-down, and was sent to `client`.
    pub fn touched(&self, serial: Serial, client: &ClientId) -> bool {
        sent(self.touch.as_ref(), serial, client)
    }

    /// Whether `serial` is the last key press or release, and was sent to `client`.
    pub fn typed(&self, serial: Serial, client: &ClientId) -> bool {
        sent(self.key_press.as_ref(), serial, client)
            || sent(self.key_release.as_ref(), serial, client)
    }
}

fn sent(event: Option<&(Serial, ClientId)>, serial: Serial, client: &ClientId) -> bool {
    event.is_some_and(|(sent, to)| *sent == serial && to == client)
}

impl State {
    /// The globals that do not depend on the backend, the seat and the dispatch of the clients'
    /// requests. The backend adds its outputs, linux-dmabuf and linux-drm-syncobj.
    pub fn new(
        event_loop: &mut EventLoop<'static, Self>,
        display: Display<Self>,
        backend: Backend,
    ) -> Result<Self, Error> {
        let dh = display.handle();
        let clock = Clock::new();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        // A confined client does not see it, since a surface of its own would stand unmarked
        // (`doc_own_stack.md` decision 31). Of the others, only a client granted `TopLayers`
        // keeps a surface on the top or overlay layer (`layer_commit`). The escape key takes the
        // keyboard back from the exclusive surface of a granted client (`escape_exclusive`).
        let layer_shell_state = WlrLayerShellState::new_with_filter::<Self, _>(&dh, unconfined);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        // The globals below keep no state the compositor reads back.
        OutputManagerState::new_with_xdg_output::<Self>(&dh);
        ViewporterState::new::<Self>(&dh);
        // cosmic-idle's fade to black (doc_own_stack.md OS17); Smithay draws such a buffer as
        // a solid colour on every renderer.
        SinglePixelBufferState::new::<Self>(&dh);
        IdleInhibitManagerState::new::<Self>(&dh);
        let input_hold = crate::constraints::Held::new(&dh);
        FractionalScaleManagerState::new::<Self>(&dh);
        PresentationState::new::<Self>(&dh, clock.id() as u32);
        CursorShapeManagerState::new::<Self>(&dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(&dh);
        // GDK will not open a display without wl_data_device_manager.
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let clipboard = crate::clipboard::Clipboard::new(&dh);
        // The privileged globals of OS4, each to the clients the allow-list grants it.
        let foreign_toplevel_state = ForeignToplevelListState::new_with_filter::<Self>(&dh, |c| {
            granted(c, Privilege::ToplevelList)
        });
        let toplevel_capture_state =
            ToplevelCaptureSourceState::new_with_filter::<Self, _>(&dh, |c| {
                granted(c, Privilege::ToplevelCaptureSource)
            });
        let output_capture_state = OutputCaptureSourceState::new_with_filter::<Self, _>(&dh, |c| {
            granted(c, Privilege::OutputCaptureSource)
        });
        let image_copy_capture_state =
            ImageCopyCaptureState::new_with_filter::<Self, _>(&dh, |c| {
                granted(c, Privilege::ImageCopyCapture)
            });
        let lock_state =
            SessionLockManagerState::new::<Self, _>(&dh, |c| granted(c, Privilege::SessionLock));
        crate::workspace::global(&dh);
        crate::toplevel_state::global(&dh);
        crate::keyboard_group::global(&dh);
        crate::touchpad_switch::global(&dh);
        crate::workspace_tiling::global(&dh);
        crate::workspace_manager::global(&dh);
        crate::dock_overlap::global(&dh);
        crate::material::global(&dh);
        crate::a11y::global(&dh);
        crate::output_management::global(&dh);
        crate::output_power::global(&dh);
        // Synthetic input, which takes the hardware's path (`input.rs`).
        VirtualKeyboardManagerState::new::<Self, _>(&dh, |c| {
            granted(c, Privilege::VirtualKeyboard)
        });
        VirtualPointerManagerState::new::<Self, _>(&dh, |c| granted(c, Privilege::VirtualPointer));
        // Composed text (OS9 item 3): the input method by grant, text input outside a sandbox.
        crate::input_method::globals(&dh);
        crate::gestures::global(&dh);
        crate::tablet::global(&dh);
        crate::decoration::global(&dh);
        let kde_decoration = crate::decoration::kde_global(&dh);
        crate::foreign::global(&dh);
        // Decision 33, wave 2a. Smithay applies a surface's alpha multiplier to that surface's
        // own elements, never to the marks of decision 31 drawn around its window (`marks.rs`).
        smithay::wayland::fixes::FixesState::new::<Self>(&dh);
        smithay::wayland::alpha_modifier::AlphaModifierState::new::<Self>(&dh);
        crate::pacing::globals(&dh);
        crate::toplevel_icon::global(&dh);
        smithay::wayland::shell::xdg::dialog::XdgDialogState::new::<Self>(&dh);
        crate::bell::global(&dh);
        // Decision 35.
        crate::background_effect::global(&dh);
        // Decision 36. A surface's content type and a toplevel's tag are kept, applied with the
        // commit; nothing reads the type at 1.0, and the tag grants nothing.
        smithay::wayland::content_type::ContentTypeState::new::<Self>(&dh);
        crate::toplevel_tag::global(&dh);
        // Decision 37. A toplevel attached to its client's drag follows it (`toplevel_drag.rs`).
        crate::toplevel_drag::global(&dh);
        // Decision 33, wave 2b. A surface's presentation hint is kept, applied with the commit;
        // the DRM backend presents every frame with vsync (`tearing.rs`).
        crate::tearing::global(&dh);
        // A client inside a security context cannot make another (spike Q4), as Smithay asks.
        SecurityContextState::new::<Self, _>(&dh, offered_unconfined);
        let idle_notifier_state = IdleNotifierState::new(&dh, event_loop.handle());

        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "seat0");
        seat.add_keyboard(Default::default(), REPEAT_DELAY, REPEAT_RATE)?;
        seat.add_pointer();
        // wl_touch (decision 33); each finger goes to its own surface (`touch.rs`).
        seat.add_touch();

        dispatch_clients(event_loop, display)?;
        let (client_gone, gone) = channel::channel();
        release_held_on_disconnection(event_loop, gone)?;

        Ok(Self {
            display_handle: dh,
            loop_handle: event_loop.handle(),
            output_grace: OUTPUT_GRACE,
            loop_signal: event_loop.get_signal(),
            clock,
            space: Space::default(),
            popups: PopupManager::default(),
            popup_grab: None,
            seat,
            repoint_due: false,
            layouts_due: Vec::new(),
            #[cfg(test)]
            looked_under: Cell::default(),
            #[cfg(test)]
            focused: 0,
            #[cfg(test)]
            workspace_changes: 0,
            #[cfg(test)]
            layouts: 0,
            last_input_serial: None,
            kept_keys: Vec::new(),
            #[cfg(test)]
            fired: Vec::new(),
            #[cfg(test)]
            leds_shown: Vec::new(),
            super_tap: None,
            reveal: None,
            foreign: Default::default(),
            gesture: None,
            decoration_owed: Vec::new(),
            kde_decoration,
            fifo_surfaces: HashMap::new(),
            region_rects: HashMap::new(),
            touches: Default::default(),
            tool_pressed: Default::default(),
            lock_epoch: std::sync::Arc::default(),
            session_calls: None,
            keyboard_monitor: crate::keyboard_monitor::Monitor::default(),
            eis: Default::default(),
            aids: Default::default(),
            virtual_modifiers: HashMap::new(),
            past_grab_keys: HashMap::new(),
            virtual_keymap: None,
            composing: Default::default(),
            virtual_buttons: HashMap::new(),
            escaped: Vec::new(),
            escaped_prompts: Vec::new(),
            lock_requests: 0,
            fatal: None,
            cursor_status: (CursorImageStatus::default_named(), None),
            cursor: Cursor::from_env(),
            grab_serials: GrabSerials::default(),
            backend,
            compositor_state,
            xdg_shell_state,
            layer_shell_state,
            shm_state,
            seat_state,
            dmabuf_state: DmabufState::new(),
            xdg_activation_state,
            data_device_state,
            drag_icons: Vec::new(),
            toplevel_drags: Default::default(),
            clipboard,
            syncobj_state: None,
            frame_stats: None,
            held: Vec::new(),
            spawned: Vec::new(),
            next_held: 0,
            client_gone,
            foreign_toplevel_state,
            toplevel_capture_state,
            output_capture_state,
            image_copy_capture_state,
            capture_sessions: Vec::new(),
            captures: Vec::new(),
            lock_state,
            lock: None,
            leases: Default::default(),
            idle_notifier_state,
            inhibitors: HashMap::new(),
            input_hold,
            bell: crate::bell::Bell::default(),
            blurred: Default::default(),
            workspace_clients: Vec::new(),
            workspaces: Vec::new(),
            away: Vec::new(),
            waiting: Vec::new(),
            next_workspace: 0,
            parked: Vec::new(),
            tilings: Vec::new(),
            lifted: None,
            last_output: None,
            workspace_tilings: Vec::new(),
            workspace_windows_held: HashMap::new(),
            pinned: Vec::new(),
            workspace_objects: Vec::new(),
            workspace_windows: Vec::new(),
            dock_overlaps: Vec::new(),
            materials: Default::default(),
            toplevel_states: Vec::new(),
            keyboard_groups: Vec::new(),
            sent_group: 0,
            touchpads_off: false,
            touchpad_switches: Vec::new(),
            a11y: crate::a11y::A11y::default(),
            focus_theme: crate::focus_theme::FocusTheme::default(),
            shadows: crate::shadow::Shadows::default(),
            user_bindings: crate::user_bindings::UserBindings::default(),
            repeat: (REPEAT_RATE, REPEAT_DELAY),
            minimised: Vec::new(),
            output_management: OutputManagement::default(),
            output_power: OutputPower::default(),
            // `run` loads the shipped list, outside the greeter's mode.
            allow_list: AllowList::default(),
            process: Box::new(Proc),
            origin: None,
            x11: None,
            greeter: None,
        })
    }

    /// Input from the user: the idle timers start again.
    pub fn activity(&mut self) {
        let seat = self.seat.clone();
        self.idle_notifier_state.notify_activity(&seat);
    }

    /// What `identify` reads of the client at the other end of `stream`, or `None`, logged,
    /// when its identity cannot be read: then it is granted no privileged global.
    fn peer(&self, stream: &UnixStream) -> Option<Peer> {
        match crate::identity::identify(stream.as_fd(), self.process.as_ref(), &self.allow_list) {
            Ok(peer) => {
                tracing::debug!(identity = ?peer.identity, grants = ?peer.grants, "a client connected");
                Some(peer)
            }
            Err(error) => {
                tracing::warn!(%error, "a client's identity cannot be read: no privileged global");
                None
            }
        }
    }

    /// What the compositor keeps for a client that connects now on `stream`, through
    /// `context`'s listener or through the compositor's own socket without one, with no origin
    /// check: inside a security context it is granted nothing, outside one the transient lines
    /// of the allow-list its identity names, and nothing when its identity cannot be read. A
    /// client of the compositor's socket goes through `connect` instead.
    pub fn client_state(
        &self,
        stream: &UnixStream,
        context: Option<SecurityContext>,
    ) -> Arc<ClientState> {
        let peer = match &context {
            Some(_) => None,
            None => self.peer(stream),
        };
        let (identity, grants) = match peer {
            Some(peer) => (Some(peer.identity), peer.grants.exempt),
            None => (None, Vec::new()),
        };
        self.new_client_state(identity, grants, context)
    }

    /// `client_state`, as if the origin check had admitted the client: the fixture's fake
    /// process stands for the main process of its unit.
    #[cfg(test)]
    pub fn admitted_state(
        &self,
        stream: &UnixStream,
        context: Option<SecurityContext>,
    ) -> Arc<ClientState> {
        let peer = match &context {
            Some(_) => None,
            None => self.peer(stream),
        };
        let (identity, grants) = match peer {
            Some(peer) => (Some(peer.identity), peer.grants.all()),
            None => (None, Vec::new()),
        };
        self.new_client_state(identity, grants, context)
    }

    /// A client of the compositor's own socket: inserted at once when none of its lines needs
    /// the origin check, otherwise handed to the check, which never makes the loop wait
    /// (`origin.rs`). A queue that is full or gone inserts it with its transient lines alone.
    pub fn connect(&mut self, stream: UnixStream) {
        if self.greeter.is_some() {
            self.greeter_connect(stream);
            return;
        }
        let Some(peer) = self.peer(&stream) else {
            let data = self.new_client_state(None, Vec::new(), None);
            self.insert(stream, data);
            return;
        };
        if peer.grants.by_origin.is_empty() {
            let data = self.new_client_state(Some(peer.identity), peer.grants.exempt, None);
            self.insert(stream, data);
            return;
        }
        let job = crate::origin::Job {
            stream,
            peer,
            connected: Instant::now(),
        };
        let (job, why) = match &self.origin {
            Some(queue) => match queue.try_send(job) {
                Ok(()) => return,
                Err(TrySendError::Full(job)) => (job, "the origin check's queue is full"),
                Err(TrySendError::Closed(job)) => (job, "the origin check has stopped"),
            },
            None => (job, "the origin check is not running"),
        };
        self.checked(crate::origin::Verdict {
            job,
            admitted: Err(why.into()),
        });
    }

    /// Inserts a client the origin check answered for: granted every line it names when it was
    /// admitted, its transient lines alone when it was not.
    pub fn checked(&mut self, verdict: crate::origin::Verdict) {
        let crate::origin::Job { stream, peer, .. } = verdict.job;
        let mut grants = peer.grants.exempt;
        match verdict.admitted {
            Ok(()) => grants.extend(peer.grants.by_origin),
            Err(reason) => tracing::warn!(
                identity = ?peer.identity,
                refused = ?peer.grants.by_origin,
                %reason,
                "the origin check did not admit a client of the allow-list: its lines outside the transient ones are not granted"
            ),
        }
        let data = self.new_client_state(Some(peer.identity), grants, None);
        self.insert(stream, data);
    }

    fn insert(&mut self, stream: UnixStream, data: Arc<ClientState>) {
        if let Err(error) = self.display_handle.insert_client(stream, data) {
            tracing::warn!(%error, "a client could not connect");
        }
    }

    /// What the compositor keeps for a client of `identity`, granted `grants`, through
    /// `context`'s listener if any.
    fn new_client_state(
        &self,
        identity: Option<Identity>,
        grants: Vec<Privilege>,
        context: Option<SecurityContext>,
    ) -> Arc<ClientState> {
        let instance = context.as_ref().and_then(|context| {
            let id = context.instance_id.clone()?;
            Some((context.creator_client_id.clone(), id))
        });
        let app_id = context
            .as_ref()
            .and_then(|context| context.app_id.as_deref());
        let name = app_id.and_then(crate::reveal::bounded);
        if let Some(app_id) = app_id.filter(|id| name.as_deref() != Some(*id)) {
            crate::reveal::log_changed(app_id, name.as_deref());
        }
        Arc::new(ClientState {
            compositor_state: CompositorClientState::default(),
            queued: Arc::default(),
            retained: Arc::default(),
            surfaces: AtomicUsize::default(),
            popups: AtomicUsize::default(),
            shells: AtomicUsize::default(),
            gone: self.client_gone.clone(),
            confined: context.is_some(),
            greeter: false,
            grants,
            identity,
            instance,
            name,
        })
    }

    /// What the compositor keeps for the greeter, admitted in the greeter's mode: the top
    /// layers, and no global of the `unconfined` class (doc_own_stack.md OS21).
    pub fn greeter_state(&self, identity: Option<Identity>) -> Arc<ClientState> {
        Arc::new(ClientState {
            compositor_state: CompositorClientState::default(),
            queued: Arc::default(),
            retained: Arc::default(),
            surfaces: AtomicUsize::default(),
            popups: AtomicUsize::default(),
            shells: AtomicUsize::default(),
            gone: self.client_gone.clone(),
            confined: false,
            greeter: true,
            grants: vec![Privilege::TopLayers],
            identity,
            instance: None,
            name: None,
        })
    }

    /// What the compositor keeps for a client of xwayland-satellite's socket: confined as a
    /// security context's client is, so granted nothing whatever its identity (OS4).
    pub fn satellite_state(&self) -> Arc<ClientState> {
        Arc::new(ClientState {
            compositor_state: CompositorClientState::default(),
            queued: Arc::default(),
            retained: Arc::default(),
            surfaces: AtomicUsize::default(),
            popups: AtomicUsize::default(),
            shells: AtomicUsize::default(),
            gone: self.client_gone.clone(),
            confined: true,
            greeter: false,
            grants: Vec::new(),
            identity: None,
            instance: None,
            name: None,
        })
    }

    /// Maps `output` to the right of the outputs already in the space, or at the origin when
    /// that would take it past `REACH`, the farthest a configuration may place an output; there
    /// it overlaps what is there, as outputs a configuration places may.
    pub fn map_output(&mut self, output: &Output) {
        self.remember_outputs();
        let x = self
            .space
            .outputs()
            .filter_map(|o| self.space.output_geometry(o))
            .map(|area| area.loc.x.saturating_add(area.size.w))
            .max()
            .unwrap_or(0);
        self.place_output(output, (x, 0).into());
        let reach = crate::output_management::REACH;
        let area = self.space.output_geometry(output);
        if area.is_some_and(|area| area.loc.x.saturating_add(area.size.w) > reach) {
            self.place_output(output, (0, 0).into());
        }
        if let Some(shown) = self.space.output_geometry(output) {
            let known = output.user_data().get_or_insert(KnownArea::default);
            known.0.set(shown);
        }
        self.output_heads_changed();
        self.workspaces_changed();
    }

    /// The output `wl_output` names, while it is shown: a client may still name one disabled
    /// or unplugged, whose global is gone, and none is then given.
    pub fn shown_output(&self, wl_output: &WlOutput) -> Option<Output> {
        Output::from_resource(wl_output).filter(|output| self.space.outputs().any(|o| o == output))
    }

    /// An output that goes: its layer surfaces are closed, its lock surface is forgotten, so
    /// that it shows only the background if it comes back while locked, its workspaces join the
    /// first output's, unshown, until its monitor comes back (`workspace::away`), and the outputs
    /// right of it close the gap it leaves (`close_gap`).
    pub fn remove_output(&mut self, output: &Output) {
        self.forget_output_power(output);
        self.close_layers(output);
        if let Some(lock) = &mut self.lock {
            lock.forget_output(output);
            // The keyboard leaves a lock surface the output took with it.
            self.set_keyboard_focus(None);
        }
        self.remember_outputs();
        self.send_workspaces_away(output);
        let gone = self.space.output_geometry(output);
        self.space.unmap_output(output);
        if let Some(gone) = gone {
            self.close_gap(gone);
        }
        self.fit_to_outputs();
        self.workspaces_changed();
        // Its tiles re-homed, or the trees of its workspaces gone, after the fit.
        self.fit_tiles();
    }

    /// Closes the gap the output that showed `gone` leaves in its row: each output at or right of
    /// its right edge whose height overlaps its own moves left by its width, at its height, with
    /// each output right of that edge that hangs from one that moves, unless one would then cover
    /// an output that stays, and then nothing moves. Not while a configuration is
    /// applied, which places the outputs it names and leaves the others where they are (OS14); a
    /// record of the set left, applied after, places them as it says (`restore_outputs`).
    fn close_gap(&mut self, gone: Rectangle<i32, Logical>) {
        if self.output_management.applying {
            return;
        }
        let edge = gone.loc.x.saturating_add(gone.size.w);
        let bottom = gone.loc.y.saturating_add(gone.size.h);
        // Only the outputs of the removed one's row move: one above or below it keeps its place.
        let in_row = |area: &Rectangle<i32, Logical>| {
            area.loc.x >= edge
                && area.loc.y < bottom
                && gone.loc.y < area.loc.y.saturating_add(area.size.h)
        };
        let (mut moving, mut staying): (Vec<_>, Vec<_>) = self
            .space
            .outputs()
            .filter_map(|output| Some((output.clone(), self.space.output_geometry(output)?)))
            .partition(|(_, area)| in_row(area));
        // Whether `a` and `b` share a stretch of an edge, not a corner only.
        let touch = |a: &Rectangle<i32, Logical>, b: &Rectangle<i32, Logical>| {
            let a_right = a.loc.x.saturating_add(a.size.w);
            let a_bottom = a.loc.y.saturating_add(a.size.h);
            let b_right = b.loc.x.saturating_add(b.size.w);
            let b_bottom = b.loc.y.saturating_add(b.size.h);
            let across = a.loc.y < b_bottom && b.loc.y < a_bottom;
            let along = a.loc.x < b_right && b.loc.x < a_right;
            (across && (a_right == b.loc.x || b_right == a.loc.x))
                || (along && (a_bottom == b.loc.y || b_bottom == a.loc.y))
        };
        // An output right of the gap that hangs from one that moves goes with it, so that it is
        // not left touching the row at a corner only.
        loop {
            let (hanging, rest): (Vec<_>, Vec<_>) = staying.into_iter().partition(|(_, area)| {
                area.loc.x >= edge && moving.iter().any(|(_, mover)| touch(mover, area))
            });
            staying = rest;
            if hanging.is_empty() {
                break;
            }
            moving.extend(hanging);
        }
        let moved: Vec<(Output, Rectangle<i32, Logical>)> = moving
            .into_iter()
            .map(|(output, mut area)| {
                area.loc.x = area.loc.x.saturating_sub(gone.size.w);
                (output, area)
            })
            .collect();
        // A row that cannot close without covering another output keeps its gap.
        if moved
            .iter()
            .any(|(_, area)| staying.iter().any(|(_, kept)| area.overlaps(*kept)))
        {
            return;
        }
        for (output, area) in moved {
            self.place_output(&output, area.loc);
        }
    }

    /// After the outputs changed (one went, or took another size): the windows their home output
    /// (`State::home_output`) no longer shows are centred on it, a window that lay whole on its
    /// home output follows that output and stays whole (`stays_whole`), the maximised ones are
    /// fitted to it again, the pointer is brought back onto the outputs and the lock surfaces take
    /// the size of their output.
    pub fn fit_to_outputs(&mut self) {
        let outputs: Vec<Rectangle<i32, Logical>> = self
            .space
            .outputs()
            .filter_map(|output| self.space.output_geometry(output))
            .collect();
        let changed = self.changed_outputs();
        let mut moved = !changed.is_empty();
        let windows: Vec<Window> = self.space.elements().cloned().collect();
        for window in &windows {
            let (Some(area), Some(shown)) =
                (self.home_area(window), self.space.element_geometry(window))
            else {
                continue;
            };
            let place = Rectangle::new(self.stays_whole(window, shown, &changed), shown.size);
            let at = if self.shown_at_home(window, place) {
                place.loc
            } else {
                centred(area, shown.size)
            };
            moved |= at != shown.loc;
            self.space.relocate_element(window, at);
        }
        self.fit_kept_places(&changed);
        for window in &windows {
            if let Some(at) = self.space.element_location(window) {
                self.fit_moving(window, at);
            }
        }
        self.fit_maximised();
        // Last: the layout, not the fit, gives a tile its place.
        self.fit_tiles();
        self.refresh_space();
        if let Some(pointer) = self.seat.get_pointer() {
            let at = pointer.current_location();
            let carried = changed.iter().find_map(|(output, was)| {
                let shown = self.space.output_geometry(output)?;
                let by = (
                    f64::from(shown.loc.x.saturating_sub(was.loc.x)),
                    f64::from(shown.loc.y.saturating_sub(was.loc.y)),
                );
                let wanted = Point::from((at.x + by.0, at.y + by.1));
                let on = was.to_f64().contains(at);
                on.then(|| crate::input::confine(&[shown], at, wanted))
                    .flatten()
            });
            let to = carried.or_else(|| crate::input::confine(&outputs, at, at));
            if let Some(to) = to.filter(|to| *to != at) {
                self.pointer_to(to, InputTime::now());
            } else if moved {
                self.refresh_pointer();
            }
        }
        if let Some(lock) = &self.lock {
            lock.resize(&self.space);
        }
        self.output_heads_changed();
    }

    /// The outputs that took another size or place since this was last asked, each with where
    /// it was before.
    fn changed_outputs(&self) -> Vec<(Output, Rectangle<i32, Logical>)> {
        let changed = self.space.outputs().filter_map(|output| {
            let shown = self.space.output_geometry(output)?;
            let known = output.user_data().get_or_insert(KnownArea::default);
            let was = known.0.replace(shown);
            (was != shown).then(|| (output.clone(), was))
        });
        changed.collect()
    }

    /// Where the place `kept` of `window` goes after `changed`: if it lay on its home output it
    /// follows that output. If it lay whole there it stays whole: along a side the output's new
    /// edges cut, it goes inside what the output leaves, and along the other it stays where the
    /// user left it. Otherwise it stays over the edge, where a user may leave a window
    /// (`grabs::kept_reachable`).
    fn stays_whole(
        &self,
        window: &Window,
        kept: Rectangle<i32, Logical>,
        changed: &[(Output, Rectangle<i32, Logical>)],
    ) -> Point<i32, Logical> {
        let moved = self.home_output(window).and_then(|home| {
            let (_, was) = changed.iter().find(|(output, _)| *output == home)?;
            let shown = self.space.output_geometry(&home)?;
            let by = Point::from((
                shown.loc.x.saturating_sub(was.loc.x),
                shown.loc.y.saturating_sub(was.loc.y),
            ));
            let moved = Rectangle::new(crate::dnd::moved(kept.loc, by), kept.size);
            was.overlaps(kept)
                .then_some((shown, moved, was.contains_rect(kept)))
        });
        match (moved, self.home_area(window)) {
            (Some((shown, moved, true)), Some(area)) if !shown.contains_rect(moved) => {
                // In i64, where the sum of two i32 is exact.
                let fits = |at: i32, size: i32, from: i32, room: i32| {
                    let end = |at: i32, size: i32| i64::from(at).saturating_add(i64::from(size));
                    at >= from && end(at, size) <= end(from, room)
                };
                let kept = inside(area, moved);
                let x = fits(moved.loc.x, moved.size.w, shown.loc.x, shown.size.w);
                let y = fits(moved.loc.y, moved.size.h, shown.loc.y, shown.size.h);
                let x = if x { moved.loc.x } else { kept.x };
                let y = if y { moved.loc.y } else { kept.y };
                (x, y).into()
            }
            (Some((_, moved, _)), _) => moved.loc,
            _ => kept.loc,
        }
    }

    /// `stays_whole` for the places a window comes back to, or is on its way to.
    fn fit_kept_places(&mut self, changed: &[(Output, Rectangle<i32, Logical>)]) {
        let away = self
            .parked
            .iter()
            .chain(&self.minimised)
            .map(|(window, _)| window);
        let windows: Vec<Window> = self.space.elements().chain(away).cloned().collect();
        for window in windows {
            let data = window.user_data();
            let maximised = data.get::<Maximised>().map(|maximised| &maximised.0);
            let full = data.get::<FullScreen>().map(|full| &full.0);
            for slot in [maximised, full].into_iter().flatten() {
                if let Some(mut kept) = slot.get() {
                    kept.before.loc = self.stays_whole(&window, kept.before, changed);
                    slot.set(Some(kept));
                }
            }
            if let Some(relocate) = data.get::<Relocate>() {
                if let Some(mut moving @ Destination { to: Some(to), .. }) = relocate.0.get() {
                    let asked = window
                        .toplevel()
                        .and_then(|toplevel| toplevel.with_pending_state(|state| state.size));
                    let size = asked.unwrap_or_else(|| window.geometry().size);
                    let place = Rectangle::new(to, size);
                    moving.to = Some(self.stays_whole(&window, place, changed));
                    relocate.0.set(Some(moving));
                }
            }
        }
        let stays = |(window, at): &(Window, Point<i32, Logical>)| {
            let kept = Rectangle::new(*at, window.geometry().size);
            self.stays_whole(window, kept, changed)
        };
        let parked: Vec<_> = self.parked.iter().map(stays).collect();
        let minimised: Vec<_> = self.minimised.iter().map(stays).collect();
        for ((_, at), to) in self.parked.iter_mut().zip(parked) {
            *at = to;
        }
        for ((_, at), to) in self.minimised.iter_mut().zip(minimised) {
            *at = to;
        }
    }

    /// Whether a mapped surface still waits for a frame callback: one shown on no output, whose
    /// callbacks are sent at the throttle of `frame_done`.
    pub fn frame_callbacks_waiting(&self) -> bool {
        let mut waiting = false;
        let mut check = |_: &WlSurface, states: &SurfaceData| {
            let mapped = states
                .data_map
                .get::<RendererSurfaceStateUserData>()
                .is_some_and(|data| data.lock().is_ok_and(|data| data.buffer().is_some()));
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            waiting |= mapped && !attributes.current().frame_callbacks.is_empty();
        };
        for window in self.space.elements() {
            window.with_surfaces(&mut check);
        }
        for output in self.space.outputs() {
            for layer in layer_map_for_output(output).layers() {
                layer.with_surfaces(&mut check);
            }
        }
        if let Some(lock) = &self.lock {
            for output in self.space.outputs() {
                if let Some(surface) = lock.surface_on(output) {
                    with_surfaces_surface_tree(surface, &mut check);
                }
            }
        }
        waiting
    }

    /// What the layer surfaces' exclusive zones leave of the first output (`window_area_on`):
    /// where the fixture's windows are kept, maximised and restored.
    #[cfg(test)]
    pub fn window_area(&self) -> Option<Rectangle<i32, Logical>> {
        self.window_area_on(self.space.outputs().next()?)
    }

    /// The active output's (`active_output`) `window_area` at the size the layer map lays the
    /// output out, its logical size rounded rather than the space's ceiling (853 and not 854 for
    /// 1280 px at 1.5): the non-exclusive zone cosmic-comp places a new window in (`placed`).
    #[cfg(test)]
    pub fn placement_area(&self) -> Option<Rectangle<i32, Logical>> {
        self.placement_area_on(&self.active_output()?)
    }

    /// `placement_area` on `output`.
    pub fn placement_area_on(&self, output: &Output) -> Option<Rectangle<i32, Logical>> {
        let area = self.space.output_geometry(output)?;
        let laid_out = laid_out(output)?;
        let zone = layer_map_for_output(output).non_exclusive_zone();
        Some(inset(Rectangle::new(area.loc, laid_out), laid_out, zone))
    }

    /// What the zones leave of the output nearest to `point` (`output_nearest`): where a window
    /// being moved is kept.
    pub fn window_area_at(&self, point: Point<f64, Logical>) -> Option<Rectangle<i32, Logical>> {
        self.window_area_on(self.output_nearest(point)?)
    }

    /// The output under `point`, or the output nearest to it when `point` is on none, in a gap
    /// between outputs of different sizes.
    pub fn output_nearest(&self, point: Point<f64, Logical>) -> Option<&Output> {
        let distance = |output: &Output| {
            let shown = self.space.output_geometry(output)?.to_f64();
            let x = point.x.clamp(shown.loc.x, shown.loc.x + shown.size.w);
            let y = point.y.clamp(shown.loc.y, shown.loc.y + shown.size.h);
            Some((x - point.x).powi(2) + (y - point.y).powi(2))
        };
        self.space.output_under(point).next().or_else(|| {
            self.space
                .outputs()
                .filter_map(|output| Some((distance(output)?, output)))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, output)| output)
        })
    }

    /// What the layer surfaces' exclusive zones leave of `output`.
    pub fn window_area_on(&self, output: &Output) -> Option<Rectangle<i32, Logical>> {
        let area = self.space.output_geometry(output)?;
        // The layer map lays the output out at its logical size rounded, the space at its
        // ceiling (853 and 854 for 1280 px at 1.5): the zones are taken as insets, so that a
        // fractional scale with no zone places windows as the whole output does.
        let laid_out = laid_out(output)?;
        let zone = layer_map_for_output(output).non_exclusive_zone();
        Some(inset(area, laid_out, zone))
    }

    /// Maximises `window` to `home_area`, or fits a maximised one to it again: a configure
    /// with the `maximized` state and the area's size, and the window moves into the area at
    /// the commit that answers it. The geometry it had before is kept for `restore`.
    pub fn maximise(&mut self, window: &Window) {
        let (Some(toplevel), Some(area)) = (window.toplevel(), self.home_area(window)) else {
            return;
        };
        crate::handlers::moved(window);
        let maximised = window.user_data().get_or_insert(Maximised::default);
        let before = match maximised.0.get() {
            Some(kept) => kept.before,
            None => self.settled_geometry(window),
        };
        maximised.0.set(Some(Kept { before, area }));
        toplevel.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Maximized);
            state.size = Some(area.size);
        });
        // Before its first commit the initial configure carries the state.
        let serial = toplevel
            .is_initial_configure_sent()
            .then(|| toplevel.send_configure());
        relocate(window, area.loc, serial);
    }

    /// Restores a maximised `window`: a configure without the `maximized` state and with the
    /// size it had, and the window moves back at the commit that answers it, centred in its
    /// `home_area` when its home output no longer shows that place. The geometry it had, or
    /// `None` when it is not maximised. A window maximised before it had a size picks its own
    /// and is placed as a new window is.
    pub fn restore(&mut self, window: &Window) -> Option<Rectangle<i32, Logical>> {
        let toplevel = window.toplevel()?;
        let kept = window.user_data().get::<Maximised>()?.0.take()?.before;
        toplevel.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Maximized);
        });
        self.back_to(window, kept);
        self.back_to_tile(window);
        Some(kept)
    }

    /// A full-screen window no longer maximised leaves full-screen for the place it had before
    /// it was.
    pub fn forget_maximised(&self, window: &Window) {
        let data = window.user_data();
        let kept = data.get::<Maximised>().and_then(|kept| kept.0.take());
        if let (Some(Kept { before, .. }), Some(full)) = (kept, data.get::<FullScreen>()) {
            full.0.set(full.0.get().map(|kept| Kept { before, ..kept }));
        }
        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                state.states.unset(xdg_toplevel::State::Maximized);
            });
        }
    }

    /// A configure with the size `kept` had, and the window moves back at the commit that
    /// answers it, centred in its `home_area` when its home output no longer shows that place.
    /// A window drawn with no earlier place is placed at that commit, as a new window is.
    fn back_to(&mut self, window: &Window, kept: Rectangle<i32, Logical>) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        toplevel.with_pending_state(|state| {
            state.size = (!kept.is_empty()).then_some(kept.size);
        });
        let serial = toplevel
            .is_initial_configure_sent()
            .then(|| toplevel.send_configure());
        if !kept.is_empty() {
            relocate(window, self.kept_place(window, kept), serial);
        } else if crate::handlers::shown(window) {
            place_again(window, serial);
        } else if let Some(moving) = window.user_data().get::<Relocate>() {
            // Asked before the window was placed: nothing to go back to, and `place` places it.
            moving.0.set(None);
        }
    }

    /// Where a window goes back to `kept`: there, or the middle of its `home_area` when its home
    /// output no longer shows that place.
    pub(crate) fn kept_place(
        &self,
        window: &Window,
        kept: Rectangle<i32, Logical>,
    ) -> Point<i32, Logical> {
        match self
            .home_area(window)
            .filter(|_| !self.shown_at_home(window, kept))
        {
            Some(area) => centred(area, kept.size),
            None => kept.loc,
        }
    }

    /// A window that unmapped has asked for nothing (`xdg_toplevel`): it is neither full-screen
    /// nor maximised any more, and it draws again at the place it had.
    pub fn forget_requests(&self, window: &Window) {
        let data = window.user_data();
        let maximised = data.get::<Maximised>().and_then(|kept| kept.0.take());
        let full = data.get::<FullScreen>().and_then(|kept| kept.0.take());
        match maximised.or(full) {
            Some(Kept { before, .. }) if before.is_empty() => place_again(window, None),
            Some(Kept { before, .. }) => relocate(window, self.kept_place(window, before), None),
            None => {}
        }
    }

    /// Gives `window` the `output` the client named, or its home output, whole: a configure
    /// with the `fullscreen` state and the output's size, and the window moves there at the
    /// commit that answers it. The geometry it had before is kept for `leave_full_screen`. A
    /// maximised window stays so, and returns to that. A window on an inactive workspace or
    /// minimised stays there, whichever output it names: only the user brings it to the one they
    /// see.
    pub fn full_screen(&mut self, window: &Window, output: Option<Output>) {
        crate::handlers::moved(window);
        let visible = self.on_active_workspace(window) && !self.is_minimised(window);
        let named = output.filter(|_| visible);
        if let Some(id) = named.and_then(|output| self.active_workspace(&output)) {
            // Before its first commit a window has no workspace yet.
            self.place_on_workspace(window);
            self.move_window_to(window, id);
        }
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        let Some(area) = self.home_output_area(window) else {
            if toplevel.is_initial_configure_sent() {
                toplevel.send_configure();
            }
            return;
        };
        let before = self.settled_geometry(window);
        let full = window.user_data().get_or_insert(FullScreen::default);
        let before = full.0.get().map_or(before, |kept| kept.before);
        full.0.set(Some(Kept { before, area }));
        toplevel.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Fullscreen);
            state.size = Some(area.size);
        });
        // Before its first commit the initial configure carries the state.
        let serial = toplevel
            .is_initial_configure_sent()
            .then(|| toplevel.send_configure());
        relocate(window, area.loc, serial);
        self.restack(self.workspace_of(window));
    }

    /// Where `window` stands, or will once a move on its way lands, at the size that move
    /// asked; out of the space, where it comes back; empty on its way to where `placed` puts it.
    pub(crate) fn settled_geometry(&self, window: &Window) -> Rectangle<i32, Logical> {
        let size = window.geometry().size;
        let moving = window
            .user_data()
            .get::<Relocate>()
            .and_then(|relocate| relocate.0.get());
        if let Some(Destination { to: None, .. }) = moving {
            return Rectangle::default();
        }
        if let Some(Destination { to: Some(to), .. }) = moving {
            let asked = window
                .toplevel()
                .and_then(|toplevel| toplevel.with_pending_state(|state| state.size));
            return Rectangle::new(to, asked.unwrap_or(size));
        }
        self.space.element_geometry(window).unwrap_or_else(|| {
            self.minimised
                .iter()
                .chain(self.parked.iter())
                .find(|(kept, _)| kept == window)
                .map(|(_, at)| Rectangle::new(*at, size))
                .unwrap_or_default()
        })
    }

    /// Ends `full_screen`: the window returns to where it was, or to its maximised size.
    pub fn leave_full_screen(&mut self, window: &Window) {
        let Some(toplevel) = window.toplevel() else {
            return;
        };
        let Some(kept) = window
            .user_data()
            .get::<FullScreen>()
            .and_then(|full| full.0.take())
        else {
            return;
        };
        toplevel.with_pending_state(|state| {
            state.states.unset(xdg_toplevel::State::Fullscreen);
        });
        let maximised = window
            .user_data()
            .get::<Maximised>()
            .is_some_and(|maximised| maximised.0.get().is_some());
        if maximised {
            self.maximise(window);
        } else {
            self.back_to(window, kept.before);
            self.back_to_tile(window);
        }
        self.restack(self.workspace_of(window));
    }

    /// Minimises `window`: it leaves the space, keeping its location, its popups are dismissed,
    /// and the keyboard and the pointer go to what is under it; it keeps committing until
    /// `unminimise`. A window the user cannot see, one that has not drawn yet included, is
    /// refused: false.
    pub fn minimise(&mut self, window: &Window) -> bool {
        let Some(at) = self
            .space
            .element_location(window)
            .filter(|_| shown(window))
        else {
            return false;
        };
        crate::handlers::moved(window);
        self.end_window_grab(window);
        self.dismiss_popups(window);
        window.set_activated(false);
        // D9: a tile leaves its tree; the configure that deactivates it gives its floating size.
        self.leave_tile(window);
        if let Some(toplevel) = window.toplevel() {
            toplevel.send_pending_configure();
        }
        self.space.unmap_elem(window);
        self.minimised.push((window.clone(), at));
        if let Some(toplevel) = window.toplevel() {
            self.refocus(toplevel.wl_surface());
        }
        // A button goes to the pointer's focus: a click without a motion must miss the window.
        self.refresh_pointer();
        self.request_redraw();
        true
    }

    /// Restores a minimised `window` where it was, or centred in its `home_area` when its output
    /// no longer shows that place, on top and with the keyboard, its workspace activated first.
    /// False when it is not minimised, or draws nothing (it committed a null buffer, as an app
    /// hiding into the tray does): it stays minimised.
    pub fn unminimise(&mut self, window: &Window) -> bool {
        if !self.is_minimised(window) || !shown(window) {
            return false;
        }
        if let Some(id) = self.workspace_of(window) {
            self.activate_workspace(id);
        }
        let Some(index) = self.minimised.iter().position(|(kept, _)| kept == window) else {
            return false;
        };
        let (window, at) = self.minimised.remove(index);
        let at = self.reachable(&window, at);
        self.space.map_element(window.clone(), at, true);
        // A move answered while it was minimised applies now, and a maximised window takes the
        // area of now.
        self.fit_moving(&window, at);
        self.relocated(&window);
        self.fit_maximised();
        self.focus(&window);
        // Focused first: it splits the tile focused last before it (D2, D9).
        self.tile_shown(&window);
        self.refresh_pointer();
        self.request_redraw();
        true
    }

    /// Maps `output` at `at` in the space, and tells its clients the new position through
    /// `wl_output.geometry` and `xdg_output.logical_position`, which mapping it in the space
    /// alone does not: without it every client sees each output at the origin.
    pub fn place_output(&mut self, output: &Output, at: Point<i32, Logical>) {
        self.space.map_output(output, at);
        if output.current_location() != at {
            output.change_current_state(None, None, None, Some(at));
        }
    }

    /// Fits the maximised windows to their `home_area` again, and the full-screen ones to their
    /// output, after the layer surfaces' exclusive zones or the outputs changed it.
    pub fn fit_maximised(&mut self) {
        let stale: Vec<Window> = self
            .space
            .elements()
            .filter(|window| {
                let full = window.user_data().get::<FullScreen>();
                if let Some(kept) = full.and_then(|full| full.0.get()) {
                    return self.home_output_area(window) != Some(kept.area);
                }
                window
                    .user_data()
                    .get::<Maximised>()
                    .and_then(|maximised| maximised.0.get())
                    .zip(self.home_area(window))
                    .is_some_and(|(kept, area)| kept.area != area)
            })
            .cloned()
            .collect();
        for window in &stale {
            if is_full_screen(window) {
                self.full_screen(window, None);
            } else {
                self.maximise(window);
            }
        }
    }

    /// Moves `window`'s geometry to `to`: now, or, while the window waits for a configure that
    /// changes its size, at the commit that answers it.
    pub fn move_window(&mut self, window: &Window, to: Point<i32, Logical>) {
        let serial = window
            .user_data()
            .get::<Relocate>()
            .and_then(|relocate| relocate.0.get())
            .and_then(|destination| destination.serial);
        relocate(window, to, serial);
        self.relocated(window);
    }

    /// `window` stands at `at` on its home output: a move on its way that this output does not
    /// show, where it lands or where a step of the resize keys began, lands in the middle of its
    /// `home_area` (`recentre`).
    pub(crate) fn fit_moving(&self, window: &Window, at: Point<i32, Logical>) {
        let to = self.settled_geometry(window);
        let began = step_of(window).map_or(to, |step| step.start(to.loc));
        // Empty while the window draws nothing: it has no middle yet, and lands where it was going.
        if to.is_empty() || [to, began].iter().all(|at| self.shown_at_home(window, *at)) {
            return;
        }
        if let Some(area) = self.home_area(window) {
            recentre(window, area, at);
        }
    }

    /// Moves `window` where its `Relocate` asks, at a commit that answers the configure it
    /// waits for, so that the window moves with its new size, not before, and says whether it
    /// did. A full-screen window then keeps to the middle of its output, at every call.
    pub fn relocated(&mut self, window: &Window) -> bool {
        let mut landed = false;
        let relocate = window.user_data().get::<Relocate>();
        if let Some(Destination { to, serial, step }) =
            relocate.and_then(|relocate| relocate.0.get())
        {
            if let (Some(serial), Some(toplevel)) = (serial, window.toplevel()) {
                if !answered(toplevel, serial) {
                    return false;
                }
            }
            let to = to.or_else(|| {
                let area = self.home_area(window)?;
                crate::handlers::shown(window).then(|| placed(area, window.geometry()))
            });
            if let (Some(relocate), Some(to)) = (relocate, to) {
                relocate.0.set(None);
                let to = step.map_or(to, |step| {
                    self.landing(window, step, to, window.geometry().size)
                });
                self.space.relocate_element(window, to);
                landed = true;
            }
        }
        // A client smaller than its output stands in the middle of it, as
        // `xdg_toplevel.set_fullscreen` says.
        if let Some(area) = full_screen_area(window) {
            let to = centred(area, window.geometry().size);
            landed |= self.space.element_location(window) != Some(to);
            self.space.relocate_element(window, to);
        }
        landed
    }

    /// Imports a client's dmabuf into the renderer, which refuses one it cannot sample.
    pub fn import_dmabuf(&mut self, dmabuf: &Dmabuf) -> Result<(), Error> {
        match &mut self.backend {
            Backend::Nested(nested) => {
                nested.backend.renderer().import_dmabuf(dmabuf, None)?;
            }
            Backend::Headless(headless) => headless.import_dmabuf(dmabuf)?,
            Backend::Drm(drm) => drm.import_dmabuf(dmabuf)?,
        }
        Ok(())
    }

    /// After a frame of `output`: the output each surface is shown on, and the scale of that
    /// output as the surface's preferred one, presentation feedback when the frame changed, and
    /// the frame callbacks. The scale is sent here, whatever changed it: a surface hears of a new
    /// scale at the first frame of its output that shows it.
    pub fn frame_done(
        &mut self,
        output: &Output,
        states: &RenderElementStates,
        damaged: bool,
        frame_target: Time<Monotonic>,
        period: Duration,
    ) {
        // Collected: the output's layer map is not held while the surfaces are visited.
        let layers: Vec<LayerSurface> = layer_map_for_output(output).layers().cloned().collect();
        let scale = output.current_scale();
        let transform = output.current_transform();
        let shown: Vec<Output> = self.space.outputs().cloned().collect();
        let scanout = |surface: &WlSurface, surface_states: &SurfaceData| {
            let primary = update_surface_primary_scanout_output(
                surface,
                output,
                surface_states,
                None,
                states,
                // An output that went draws no more, yet lives while anything holds it: it never
                // keeps a surface from the output that shows it now.
                |current, current_state, next, next_state| {
                    if shown.contains(current) {
                        default_primary_scanout_output_compare(
                            current,
                            current_state,
                            next,
                            next_state,
                        )
                    } else {
                        next
                    }
                },
            );
            // Both send only what changed since they last sent it.
            if primary.as_ref() == Some(output) {
                with_fractional_scale(surface_states, |fractional| {
                    fractional.set_preferred_scale(scale.fractional_scale())
                });
                send_surface_state(surface, surface_states, scale.integer_scale(), transform);
            }
        };
        for window in self.space.elements() {
            window.with_surfaces(scanout);
        }
        for layer in &layers {
            layer.with_surfaces(scanout);
        }
        let locked = self
            .lock
            .as_ref()
            .and_then(|lock| lock.surface_on(output))
            .cloned();
        if let Some(surface) = &locked {
            with_surfaces_surface_tree(surface, scanout);
        }
        let popups = self.composing.popups_on(&self.space, output);
        for (surface, _) in &popups {
            with_surfaces_surface_tree(surface, scanout);
        }
        self.fifo_frame_done(output);
        if damaged {
            self.presentation_feedback(output, states).presented(
                frame_target,
                Refresh::fixed(period),
                0,
                wp_presentation_feedback::Kind::Vsync,
            );
        }
        let throttle = Some(FRAME_THROTTLE);
        for window in self.space.elements() {
            window.send_frame(
                output,
                frame_target,
                throttle,
                surface_primary_scanout_output,
            );
        }
        for layer in &layers {
            layer.send_frame(
                output,
                frame_target,
                throttle,
                surface_primary_scanout_output,
            );
        }
        // ponytail: no presentation feedback for the input method's popups, which ask for none
        // yet; take theirs in `presentation_feedback` when one does.
        for surface in locked
            .iter()
            .chain(popups.iter().map(|(surface, _)| surface))
        {
            send_frames_surface_tree(
                surface,
                output,
                frame_target,
                throttle,
                surface_primary_scanout_output,
            );
        }
        // The cursor surface is not among the space's elements: its frames go to the output
        // the pointer is over.
        if let CursorImageStatus::Surface(surface) = self.shown_cursor() {
            let over = self.seat.get_pointer().is_some_and(|pointer| {
                self.space
                    .output_under(pointer.current_location())
                    .any(|under| under == output)
            });
            if over {
                send_frames_surface_tree(&surface, output, frame_target, throttle, |_, _| {
                    Some(output.clone())
                });
            }
        }
        // Nor are the drag icons: their frames go to the output under the pointer or the touch
        // point each follows.
        for (icon, at) in self.drag_icons() {
            if self.space.output_under(at).any(|under| under == output) {
                send_frames_surface_tree(&icon, output, frame_target, throttle, |_, _| {
                    Some(output.clone())
                });
            }
        }
    }

    /// The presentation feedback the surfaces shown on `output` asked for, to be answered when
    /// the frame drawn with `states` is presented; after `frame_done`, which says where each
    /// surface is shown.
    pub fn presentation_feedback(
        &self,
        output: &Output,
        states: &RenderElementStates,
    ) -> OutputPresentationFeedback {
        let mut feedback = OutputPresentationFeedback::new(output);
        let flags = |surface: &WlSurface, _: &SurfaceData| {
            surface_presentation_feedback_flags_from_states(surface, None, states)
        };
        for window in self.space.elements() {
            window.take_presentation_feedback(&mut feedback, surface_primary_scanout_output, flags);
        }
        // Collected, as in `frame_done`.
        let layers: Vec<LayerSurface> = layer_map_for_output(output).layers().cloned().collect();
        for layer in &layers {
            layer.take_presentation_feedback(&mut feedback, surface_primary_scanout_output, flags);
        }
        feedback
    }

    /// What is under `pos`, with its origin in the space, in the order the outputs are drawn
    /// from the top: the overlay and top layers, the windows, the bottom and background layers.
    /// Nothing while the session is locked.
    pub fn under(&self, pos: Point<f64, Logical>) -> Option<(Under, Point<i32, Logical>)> {
        if self.lock.is_some() {
            return None;
        }
        #[cfg(test)]
        self.looked_under.set(self.looked_under.get() + 1);
        let output = self.space.output_under(pos).next()?;
        let shown = self.space.output_geometry(output)?;
        let origin = shown.loc;
        let map = layer_map_for_output(output);
        let focused = self.focused_window();
        // A window a drag carries is left out, here and below (decision 37).
        let carried = self.carried_windows();
        let lifted = crate::marks::lifted(focused.as_ref(), &self.space, output)
            .filter(|window| !carried.contains(window));
        let above_top = lifted.and_then(|window| {
            let location = self.space.element_location(window)? - window.geometry().loc;
            crate::marks::surface_under(window, pos - location.to_f64())?;
            Some((Under::Window(window.clone()), location))
        });
        // The top surface of `layer` with input at `pos`: one whose input region leaves `pos`
        // out lets the click through to what is below.
        let on = |layer| {
            map.layers_on(layer).rev().find_map(|surface| {
                let location = map.layer_geometry(surface)?.loc + origin;
                surface.surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)?;
                Some((Under::Layer(surface.clone()), location))
            })
        };
        let front = on(Layer::Overlay).or(above_top);
        // The black around a smaller client hides what is below as well.
        if lifted.is_some() {
            return front;
        }
        let above = front.or_else(|| on(Layer::Top));
        if above.is_some() {
            return above;
        }
        // `Space::element_under`.
        let window = self
            .space
            .elements()
            .rev()
            .filter(|window| !carried.contains(window))
            .find_map(|window| {
                let bbox = self.space.element_bbox(window)?;
                let (at, offset) = (self.space.element_location(window)?, window.geometry().loc);
                let location =
                    Point::from((at.x.checked_sub(offset.x)?, at.y.checked_sub(offset.y)?));
                let relative =
                    Point::from((pos.x - f64::from(location.x), pos.y - f64::from(location.y)));
                let inside = bbox.to_f64().contains(pos)
                    && crate::marks::surface_under(window, relative).is_some();
                inside.then_some((window, location))
            });
        let black = self
            .space
            .elements()
            .rev()
            .filter(|above| !carried.contains(above))
            .take_while(|above| window.as_ref().is_none_or(|(window, _)| above != window))
            .any(|above| crate::marks::whole_on(above, shown));
        if black {
            return None;
        }
        window
            .map(|(window, location)| (Under::Window(window.clone()), location))
            .or_else(|| on(Layer::Bottom))
            .or_else(|| on(Layer::Background))
    }

    /// The surface under `pos`, with its origin in the space.
    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if let Some(lock) = &self.lock {
            // While locked, only the lock surface of the output under `pos`, which fills it.
            let output = self.space.output_under(pos).next()?;
            let origin = self.space.output_geometry(output)?.loc.to_f64();
            return lock
                .surface_on(output)
                .map(|surface| (surface.clone(), origin));
        }
        let (under, origin) = self.under(pos)?;
        let local = pos - origin.to_f64();
        let found = match &under {
            Under::Layer(layer) => layer.surface_under(local, WindowSurfaceType::ALL),
            Under::Window(window) => crate::marks::surface_under(window, local),
        };
        found.map(|(surface, at)| (surface, (at + origin).to_f64()))
    }

    /// The mapped window whose toplevel is `surface`.
    pub fn window_for(&self, surface: &WlSurface) -> Option<Window> {
        self.space
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
    }

    /// The window whose toplevel is `surface`, mapped or minimised.
    pub fn window_or_minimised(&self, surface: &WlSurface) -> Option<Window> {
        self.windows()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .cloned()
    }

    /// The window the foreign toplevel list names by `handle`, mapped or minimised.
    pub fn window_by_handle(&self, handle: &ForeignToplevelHandle) -> Option<Window> {
        self.windows()
            .find(|w| {
                w.user_data()
                    .get::<ForeignToplevelHandle>()
                    .is_some_and(|own| own.matches(handle))
            })
            .cloned()
    }

    /// Whether `window` is minimised.
    pub fn is_minimised(&self, window: &Window) -> bool {
        self.minimised.iter().any(|(kept, _)| kept == window)
    }

    /// The mapped windows, then the minimised ones, then those of the inactive workspaces.
    pub(crate) fn windows(&self) -> impl Iterator<Item = &Window> {
        self.space
            .elements()
            .chain(self.minimised.iter().map(|(window, _)| window))
            .chain(self.parked.iter().map(|(window, _)| window))
    }

    /// Refreshes the space. It drops the windows whose surface is gone, whose toplevels may still
    /// be there or not have been seen to go: each is ended first, as `toplevel_destroyed` would
    /// not find it any more.
    pub(crate) fn refresh_space(&mut self) {
        let gone: Vec<WlSurface> = self
            .windows()
            .filter(|window| !window.alive())
            .filter_map(|window| Some(window.toplevel()?.wl_surface().clone()))
            .collect();
        for surface in &gone {
            self.window_gone(surface);
        }
        self.settle_gone();
        self.space.refresh();
    }
}

/// What an output shows: the space with the input method's popups on top, or while the session
/// is locked only the lock surface the locker gave it, if any, on the background.
pub enum View<'a> {
    Space(&'a Space, &'a [PlacedPopup], &'a Marks),
    Locked(Option<&'a WlSurface>),
}

impl<'a> View<'a> {
    pub fn of(
        space: &'a Space,
        lock: Option<&'a Lock>,
        popups: &'a [PlacedPopup],
        marks: &'a Marks,
        output: &Output,
    ) -> Self {
        match lock {
            Some(lock) => View::Locked(lock.surface_on(output)),
            None => View::Space(space, popups, marks),
        }
    }
}

/// Draws `view` on `output` into `framebuffer`, with `pointer` above it, `age` frames after its
/// previous contents, as `look` says of the magnifier and the colour filters.
#[allow(clippy::too_many_arguments)]
pub fn draw_view<'d, R>(
    renderer: &mut R,
    framebuffer: &mut R::Framebuffer<'_>,
    output: &Output,
    age: usize,
    view: View<'_>,
    pointer: Vec<Stacked<R>>,
    damage_tracker: &'d mut OutputDamageTracker,
    look: Look,
) -> Result<RenderOutputResult<'d>, DamageError<R::Error>>
where
    R: Filters + Blurs,
    R::TextureId: Send + Clone + Texture + 'static,
    FilterElement<R::TextureId>: RenderElement<R>,
{
    let scale = output.current_scale().fractional_scale();
    let surface = |renderer: &mut R, surface: &WlSurface, at: Point<i32, Physical>| {
        crate::marks::surface_elements::<_, Stacked<R>>(
            renderer,
            surface,
            at,
            scale,
            1.0,
            Kind::Unspecified,
        )
    };
    // The pointer above all; the popups and the lock surface are surfaces as the space's are,
    // above them.
    let mut elements: Vec<Stacked<R>> = pointer;
    // No region is blurred on the lock screen.
    let mut blurred = None;
    match view {
        View::Space(space, popups, marks) => {
            for (popup, at) in popups {
                let at = at.to_physical_precise_round(scale);
                elements.extend(surface(renderer, popup, at));
            }
            elements.extend(crate::marks::stack(renderer, space, output, marks));
            blurred = Some(&*marks.blurred);
        }
        View::Locked(Some(lock)) => elements.extend(surface(renderer, lock, Point::default())),
        View::Locked(None) => {}
    }
    let elements = crate::background_effect::behind(output, blurred, elements);
    crate::look::draw(
        renderer,
        framebuffer,
        output,
        age,
        elements,
        damage_tracker,
        look,
    )
}

/// What the pointer can find under it.
pub enum Under {
    Layer(LayerSurface),
    Window(Window),
}

/// A new output with its global: `size` in pixels, refreshed at `refresh` mHz.
pub fn new_output(
    dh: &DisplayHandle,
    name: &str,
    model: &str,
    size: Size<i32, Physical>,
    refresh: i32,
    transform: Transform,
    scale: f64,
) -> Output {
    let identity = placeholder_identity(model);
    let output = build_output(name, &identity, size, refresh, transform, scale);
    publish_output(dh, &output);
    output
}

/// What an output with no readable EDID reports: make "Athanor", the given model, no serial.
pub fn placeholder_identity(model: &str) -> athanor_edid::Identity {
    athanor_edid::Identity {
        make: "Athanor".into(),
        model: model.into(),
        serial: String::new(),
    }
}

/// An output with no global yet (`publish_output`): for a backend that learns whether the
/// monitor works only after it has the output. `identity` is what `wl_output` reports as make
/// and model, and wlr-output-management as make, model and serial.
pub fn build_output(
    name: &str,
    identity: &athanor_edid::Identity,
    size: Size<i32, Physical>,
    refresh: i32,
    transform: Transform,
    scale: f64,
) -> Output {
    let output = Output::new(
        name.into(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: identity.make.clone(),
            model: identity.model.clone(),
            serial_number: identity.serial.clone(),
        },
    );
    let mode = Mode { size, refresh };
    output.change_current_state(
        Some(mode),
        Some(transform),
        Some(Scale::Fractional(scale)),
        None,
    );
    output.set_preferred(mode);
    output
}

/// Offers `output` to the clients; the global is kept in its user data. One it had still is
/// destroyed first, so that no client sees two globals for one output.
pub fn publish_output(dh: &DisplayHandle, output: &Output) {
    let slot = output.user_data().get_or_insert(OutputGlobal::default);
    if let Some(old) = take_global(output) {
        tracing::warn!(output = output.name(), "an output was offered twice");
        output.leave_all();
        dh.remove_global::<State>(old);
    }
    let global = output.create_global::<State>(dh);
    *slot.0.borrow_mut() = Some(global);
}

/// Withdraws the global of `output`, which clients bound to it see go; an output disabled by a
/// configuration gets a new one when it is enabled again (`publish_output`). The global is
/// disabled now and destroyed after `State::output_grace`: `wayland-backend` hands the lowest
/// free name to the next global, and a client that has not yet read `global_remove` may send
/// `bind` for the old name, which must not reach another output (or another interface).
pub fn withdraw_output(state: &State, output: &Output) {
    output.leave_all();
    let Some(global) = take_global(output) else {
        return;
    };
    let dh = &state.display_handle;
    dh.disable_global::<State>(global.clone());
    let doomed = global.clone();
    let timer = Timer::from_duration(state.output_grace);
    if let Err(error) = state.loop_handle.insert_source(timer, move |_, _, state| {
        state.display_handle.remove_global::<State>(doomed.clone());
        TimeoutAction::Drop
    }) {
        tracing::warn!(%error, "no timer for the grace of a withdrawn output; destroying it now");
        dh.remove_global::<State>(global);
    }
}

fn take_global(output: &Output) -> Option<GlobalId> {
    output
        .user_data()
        .get::<OutputGlobal>()
        .and_then(|slot| slot.0.borrow_mut().take())
}

/// The global of an output, kept in its user data while the output is offered.
#[derive(Default)]
pub struct OutputGlobal(RefCell<Option<GlobalId>>);

/// Dispatches the clients' requests. The callback owns the display: it dispatches without the
/// unsafe access a source holding it would need.
fn dispatch_clients(
    event_loop: &mut EventLoop<'static, State>,
    mut display: Display<State>,
) -> Result<(), Error> {
    let fd = display.backend().poll_fd().try_clone_to_owned()?;
    event_loop
        .handle()
        .insert_source(
            Generic::new(fd, Interest::READ, smithay::reexports::calloop::Mode::Level),
            move |_, _, state| {
                display.dispatch_clients(state)?;
                state.settle_gone();
                // A request may change what is on screen: a surface destroyed, a lock taken.
                state.request_redraw();
                if let Err(error) = state.display_handle.flush_clients() {
                    tracing::warn!(%error, "the clients could not be flushed");
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| e.error)?;
    Ok(())
}

/// Drops the held commits of each client that disconnects, with their event sources: a client
/// gone with a fence that never signals would otherwise keep them, and its buffers, for ever.
fn release_held_on_disconnection(
    event_loop: &mut EventLoop<'static, State>,
    gone: Channel<ClientId>,
) -> Result<(), Error> {
    event_loop
        .handle()
        .insert_source(gone, |event, _, state| {
            if let channel::Event::Msg(client) = event {
                state.release_held(&client);
            }
        })
        .map_err(|e| e.error)?;
    Ok(())
}

/// Listens on the next free `wayland-N` socket and returns its name.
pub fn listen(handle: &LoopHandle<'static, State>) -> Result<OsString, Error> {
    let socket = ListeningSocketSource::new_auto()?;
    let name = socket.socket_name().to_os_string();
    handle
        .insert_source(socket, |stream, _, state| state.connect(stream))
        .map_err(|e| e.error)?;
    Ok(name)
}

/// What the compositor keeps per client.
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// How many of its commits are queued and not yet applied (`State::queue_commit`).
    pub queued: Arc<AtomicUsize>,
    /// How many commits its synchronised subsurfaces keep, all together (`State::queue_commit`).
    pub retained: Arc<AtomicUsize>,
    /// How many of its surfaces are there (`handlers::CLIENT_SURFACES`).
    pub surfaces: AtomicUsize,
    /// How many of its popups are there (`handlers::CLIENT_POPUPS`).
    pub popups: AtomicUsize,
    /// How many of its windows and layer surfaces are there, their surfaces or not
    /// (`handlers::CLIENT_SURFACES`).
    pub shells: AtomicUsize,
    gone: channel::Sender<ClientId>,
    /// Whether it is confined: it connected through a security context, as a sandboxed
    /// application does, or through xwayland-satellite's socket.
    confined: bool,
    /// Whether it is the greeter, in the greeter's mode, which offers it no global of the
    /// `unconfined` class (doc_own_stack.md OS21).
    greeter: bool,
    /// The privileged globals granted when it connected.
    grants: Vec<Privilege>,
    /// What the grants were decided on, when the process could be read.
    identity: Option<Identity>,
    /// The application instance its security context names: the context's creator and its
    /// instance id. The clients that share it are one application, as a terminal and the
    /// commands it runs are (`Program`).
    instance: Option<(ClientId, String)>,
    /// The name of its application as its security context gives it, bounded for the reveal
    /// key's plate (`reveal::bounded`): never the client's own title.
    name: Option<String>,
}

/// The identity `client` connected with, when it could be read.
pub fn identity_of(client: &Client) -> Option<Identity> {
    client
        .get_data::<ClientState>()
        .and_then(|data| data.identity.clone())
}

/// The name `client`'s security context gives its application, as the reveal key shows it;
/// `None` outside a context, xwayland-satellite's socket included, or when the context names
/// none.
pub fn context_name(client: &Client) -> Option<String> {
    client
        .get_data::<ClientState>()
        .and_then(|data| data.name.clone())
}

/// Whether `client` has no identity though it could have one: it connected outside a security
/// context and its process could not be read, or it has no client state. A confined client has
/// none by design.
pub fn unidentified(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .is_none_or(|data| !data.confined && data.identity.is_none())
}

/// The program a client is of, which stays known once the client is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Program {
    /// The application instance its security context names: the context's creator, which is the
    /// launcher, and the instance id. Every connection made through that context is of it.
    Instance(ClientId, String),
    /// The connection alone. A client outside a context names no instance, nor does a context
    /// without an instance id or xwayland-satellite's socket.
    Connection(ClientId),
}

impl Program {
    /// The program of `client`.
    pub fn of(client: &Client) -> Self {
        client
            .get_data::<ClientState>()
            .and_then(|data| data.instance.clone())
            .map_or_else(
                || Self::Connection(client.id()),
                |(creator, instance)| Self::Instance(creator, instance),
            )
    }
}

/// Whether `client` was granted `privilege` when it connected.
pub fn granted(client: &Client, privilege: Privilege) -> bool {
    client
        .get_data::<ClientState>()
        .is_some_and(|data| data.grants.contains(&privilege))
}

/// Whether `client` connected outside a security context: only such a client sees the security
/// context manager.
pub fn unconfined(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .is_some_and(|data| !data.confined)
}

/// Whether `client` is offered the globals of the `unconfined` class of `data/globals`: outside
/// a security context, and never in the greeter's mode, which offers none (doc_own_stack.md
/// OS21).
pub fn offered_unconfined(client: &Client) -> bool {
    client
        .get_data::<ClientState>()
        .is_some_and(|data| !data.confined && !data.greeter)
}

impl State {
    /// What a frame's marks are drawn from (`doc_own_stack.md` decision 31), with the bell of
    /// decision 33 on the focused window's outline.
    pub fn marks(&self) -> Marks {
        let focused = self.focused_window();
        let outline = self.focus_theme.outline();
        let outline = match &focused {
            Some(window) => self.bell.outline(window, outline),
            None => outline,
        };
        Marks {
            focused,
            outline,
            edge: self.focus_theme.edge(),
            shadows: self.shadows.frame(self.focus_theme.dark()),
            blurred: self.blurred.clone(),
            drag: self.drawn_drag_icons(),
            slides: self.slides(),
            reveal: self.reveal.is_some(),
        }
    }
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        if let DisconnectReason::ProtocolError(error) = &reason {
            tracing::info!(?client_id, %error, "a client was disconnected");
        }
        // The receiver lives as long as the event loop: an error means the compositor is ending.
        if let Err(error) = self.gone.send(client_id) {
            tracing::warn!(%error, "a client's disconnection reached no event loop");
        }
    }
}

/// Where a window's geometry goes (its top left, the space's location of the element: the
/// space draws the buffer at it less the geometry's offset, so that offset is never added or
/// taken off here), at the commit that answers the configure of the serial, or
/// at its next commit without one (`State::relocated`).
#[derive(Default)]
pub struct Relocate(Cell<Option<Destination>>);

#[derive(Clone, Copy)]
struct Destination {
    /// `None` is where `placed` puts the window at the size it then has.
    to: Option<Point<i32, Logical>>,
    serial: Option<Serial>,
    /// The step of the resize keys that asked for the move, if one did.
    step: Option<Step>,
}

/// Whether the state `toplevel` committed answers the configure of `serial`, or a later one.
pub fn answered(toplevel: &ToplevelSurface, serial: Serial) -> bool {
    toplevel
        .with_cached_state(|state| state.last_acked.as_ref().map(|configure| configure.serial))
        .is_some_and(|acked| acked >= serial)
}

/// Asks for `window` to move its geometry to `to` at the commit that answers `serial`.
pub fn relocate(window: &Window, to: Point<i32, Logical>, serial: Option<Serial>) {
    window
        .user_data()
        .get_or_insert(Relocate::default)
        .0
        .set(Some(Destination {
            to: Some(to),
            serial,
            step: None,
        }));
}

/// `relocate` for a `step` of the resize keys: the window lands by what its client then drew of
/// it (`State::landing`).
pub(crate) fn relocate_step(window: &Window, step: Step, serial: Serial) {
    window
        .user_data()
        .get_or_insert(Relocate::default)
        .0
        .set(Some(Destination {
            to: Some(step.to.loc),
            serial: Some(serial),
            step: Some(step),
        }));
}

/// The step of the resize keys `window` has not answered, if any.
pub(crate) fn step_of(window: &Window) -> Option<Step> {
    window.user_data().get::<Relocate>()?.0.get()?.step
}

/// `window`, out of the space, was carried `by` onto another output: a move on its way goes as far.
pub(crate) fn carry(window: &Window, by: Point<i32, Logical>) {
    if let Some(relocate) = window.user_data().get::<Relocate>() {
        if let Some(moving @ Destination { to: Some(to), .. }) = relocate.0.get() {
            relocate.0.set(Some(Destination {
                to: Some(crate::dnd::moved(to, by)),
                ..moving
            }));
        }
    }
}

/// `window` was put at `at`, on the output of `area`, which does not show where a move on its way
/// goes: that move, a step of the resize keys or a window restored, lands in the middle of `area`,
/// at the size it asked for.
pub(crate) fn recentre(window: &Window, area: Rectangle<i32, Logical>, at: Point<i32, Logical>) {
    let (Some(relocate), Some(toplevel)) =
        (window.user_data().get::<Relocate>(), window.toplevel())
    else {
        return;
    };
    let Some(moving @ Destination { to: Some(_), .. }) = relocate.0.get() else {
        return;
    };
    let drawn = window.geometry().size;
    let asked = toplevel.with_pending_state(|state| state.size);
    let asked = asked.unwrap_or(drawn);
    let to = centred(area, asked);
    relocate.0.set(Some(Destination {
        to: Some(to),
        step: moving.step.map(|_| Step {
            from: Rectangle::new(at, drawn),
            to: Rectangle::new(to, asked),
        }),
        ..moving
    }));
}

/// `relocate` to where `placed` puts the window at the size it then has.
pub(crate) fn place_again(window: &Window, serial: Option<Serial>) {
    window
        .user_data()
        .get_or_insert(Relocate::default)
        .0
        .set(Some(Destination {
            to: None,
            serial,
            step: None,
        }));
}

/// A maximised window's geometry before it was maximised, and the area it was maximised to.
#[derive(Default)]
struct Maximised(Cell<Option<Kept>>);

/// As `Maximised`, for a full-screen window and its output.
#[derive(Default)]
struct FullScreen(Cell<Option<Kept>>);

/// The output `window` has whole, from the request to the request that ends it
/// (`State::full_screen`).
pub fn full_screen_area(window: &Window) -> Option<Rectangle<i32, Logical>> {
    let full = window.user_data().get::<FullScreen>()?;
    Some(full.0.get()?.area)
}

pub fn is_full_screen(window: &Window) -> bool {
    full_screen_area(window).is_some()
}

/// Whether `window` is maximised, with a geometry kept for `restore`.
pub(crate) fn is_maximised(window: &Window) -> bool {
    window
        .user_data()
        .get::<Maximised>()
        .is_some_and(|maximised| maximised.0.get().is_some())
}

/// The geometry a maximised or full-screen `window` returns to; none while it is neither. Of a
/// window that is both, the one it had before it was maximised (`forget_maximised`).
pub(crate) fn kept_before(window: &Window) -> Option<Rectangle<i32, Logical>> {
    let data = window.user_data();
    let maximised = data.get::<Maximised>().and_then(|kept| kept.0.get());
    let full = data.get::<FullScreen>().and_then(|kept| kept.0.get());
    maximised.or(full).map(|kept| kept.before)
}

/// Gives a maximised or full-screen `window` `before` to return to, in each record it has.
pub(crate) fn set_kept_before(window: &Window, before: Rectangle<i32, Logical>) {
    let data = window.user_data();
    let maximised = data.get::<Maximised>().map(|kept| &kept.0);
    let full = data.get::<FullScreen>().map(|kept| &kept.0);
    for slot in [maximised, full].into_iter().flatten() {
        slot.set(slot.get().map(|kept| Kept { before, ..kept }));
    }
}

/// Where an output was when `map_output` or `changed_outputs` last saw it.
#[derive(Default)]
struct KnownArea(Cell<Rectangle<i32, Logical>>);

#[derive(Clone, Copy)]
struct Kept {
    before: Rectangle<i32, Logical>,
    area: Rectangle<i32, Logical>,
}

/// Where `window` lies inside `area`, moved no further than that takes; its top left stays in
/// `area` when it does not fit.
fn inside(area: Rectangle<i32, Logical>, window: Rectangle<i32, Logical>) -> Point<i32, Logical> {
    let end = |at: i32, size: i32, less: i32| at.saturating_add(size).saturating_sub(less);
    let right = end(area.loc.x, area.size.w, window.size.w);
    let bottom = end(area.loc.y, area.size.h, window.size.h);
    let x = window.loc.x.min(right).max(area.loc.x);
    let y = window.loc.y.min(bottom).max(area.loc.y);
    (x, y).into()
}

/// Where the geometry's top left goes for a window of `size` to be centred in `area`: a space
/// location, to which the geometry's offset in the buffer does not belong.
pub fn centred(area: Rectangle<i32, Logical>, size: Size<i32, Logical>) -> Point<i32, Logical> {
    let half = |room: i32, size: i32| (room.saturating_sub(size) / 2).max(0);
    let x = area.loc.x.saturating_add(half(area.size.w, size.w));
    let y = area.loc.y.saturating_add(half(area.size.h, size.h));
    (x, y).into()
}

/// `output`'s logical size rounded, at which the layer map lays it out.
pub(crate) fn laid_out(output: &Output) -> Option<Size<i32, Logical>> {
    output.current_mode().map(|mode| {
        let size = mode
            .size
            .to_f64()
            .to_logical(output.current_scale().fractional_scale());
        output
            .current_transform()
            .transform_size(size.to_i32_round())
    })
}

/// Where a new window of `geometry` is mapped in `area`, `State::placement_area`, as cosmic-comp
/// places the first floating window it maps with no place of its own
/// (`src/shell/layout/floating/mod.rs`, `map_internal`): each half floored on its own, the
/// window's middle at the area's across, and its top half the area's height less half the
/// window's below the area's top, but no lower than an eighth of that height. Its top left is
/// kept inside, where cosmic-comp would shrink a window larger than the area, and every step
/// saturates, so a client's geometry, however large, cannot overflow. The point is the
/// geometry's top left: the space draws the buffer at it less the geometry's offset in the
/// buffer (smithay's `render_location`), so that offset, a client's shadow, is not taken off.
pub fn placed(
    area: Rectangle<i32, Logical>,
    geometry: Rectangle<i32, Logical>,
) -> Point<i32, Logical> {
    let half = |of: i32, window: i32| (of / 2).saturating_sub(window / 2).max(0);
    let across = half(area.size.w, geometry.size.w);
    let down = half(area.size.h, geometry.size.h).min(area.size.h / 8);
    (
        area.loc.x.saturating_add(across),
        area.loc.y.saturating_add(down),
    )
        .into()
}

/// Where a window of `size` goes when windows were placed before it on its workspace, as
/// cosmic-comp cascades a floating window with no place of its own (`map_internal` at
/// epoch-1.11.0): `spawned` are their geometries in the order they were placed, the last one
/// last, and `origin` is the output's top left, from which cosmic-comp counts. None when the
/// window, or the last one, is three quarters of `area`'s width or more (and at least 360), or
/// the last one is not wholly in `area`: the window is then placed as the first (`placed`).
///
/// The window goes 48 below the last one; beside it, its right edge 96 left of the last one's
/// when the narrow windows before it are even in number, or 48 right of it when they are odd,
/// as long as `min_height` still fits 16 above `area`'s bottom and the left edge stays on the
/// output. Otherwise it opens a column: 16 above the highest of the narrow windows and 144 left
/// of the last one, or, past the output's left edge, at `area`'s right less the last one's
/// width and 16. It keeps 16 from `area`'s left and top, and the height returned is what fits
/// 16 above the bottom. Every step saturates, so a client's geometry cannot overflow.
pub fn cascaded(
    origin: Point<i32, Logical>,
    area: Rectangle<i32, Logical>,
    spawned: &[Rectangle<i32, Logical>],
    size: Size<i32, Logical>,
    min_height: i32,
) -> Option<(Point<i32, Logical>, i32)> {
    let wide = (area.size.w / 4).saturating_mul(3).max(360);
    let last = *spawned.last()?;
    if last.size.w >= wide || size.w >= wide || !area.contains_rect(last) {
        return None;
    }
    let narrow = || spawned.iter().filter(|geometry| geometry.size.w < wide);
    // In the output's own coordinates, where cosmic-comp keeps its windows.
    let (left, top) = (
        area.loc.x.saturating_sub(origin.x),
        area.loc.y.saturating_sub(origin.y),
    );
    let bottom = top.saturating_add(area.size.h).saturating_sub(16);
    let (last_x, last_y) = (
        last.loc.x.saturating_sub(origin.x),
        last.loc.y.saturating_sub(origin.y),
    );
    let last_right = last_x.saturating_add(last.size.w);
    let mut y = last_y.saturating_add(48);
    let beside = (y.saturating_add(min_height) <= bottom)
        .then(|| {
            if narrow().count() % 2 == 0 {
                last_right.saturating_sub(96).saturating_sub(size.w)
            } else {
                last_right.saturating_sub(size.w.saturating_sub(48).max(0))
            }
        })
        .filter(|x| *x >= 0);
    let x = beside.unwrap_or_else(|| {
        let highest = narrow()
            .map(|geometry| geometry.loc.y.saturating_sub(origin.y))
            .min();
        y = highest.unwrap_or(last_y).saturating_sub(16).max(0);
        match last_x.saturating_sub(144) {
            x if x >= 0 => x,
            _ => left
                .saturating_add(area.size.w)
                .saturating_sub(last.size.w)
                .saturating_sub(16)
                .max(0),
        }
    });
    let (x, y) = (
        x.max(left.saturating_add(16)),
        y.max(top.saturating_add(16)),
    );
    let height = if y.saturating_add(size.h) > bottom {
        bottom.saturating_sub(y).max(1)
    } else {
        size.h
    };
    let at = (origin.x.saturating_add(x), origin.y.saturating_add(y));
    Some((at.into(), height))
}

/// `area`, the output's rectangle in the space, less the insets the layer map's `zone` leaves of
/// the output laid out at `laid_out`. Each inset is kept inside the output, so that a client's
/// exclusive zone, however large, cannot place windows outside it or overflow; zones that leave
/// no room at all are ignored, and windows take the whole output.
pub(crate) fn inset(
    area: Rectangle<i32, Logical>,
    laid_out: Size<i32, Logical>,
    zone: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    let near = |at: i32, max: i32| at.clamp(0, max);
    let far = |at: i32, size: i32, laid: i32, max: i32| {
        laid.saturating_sub(at.saturating_add(size)).clamp(0, max)
    };
    let (left, top) = (near(zone.loc.x, area.size.w), near(zone.loc.y, area.size.h));
    let (wide, high) = (
        area.size.w.saturating_sub(left),
        area.size.h.saturating_sub(top),
    );
    let right = far(zone.loc.x, zone.size.w, laid_out.w, wide);
    let bottom = far(zone.loc.y, zone.size.h, laid_out.h, high);
    let size = Size::from((wide.saturating_sub(right), high.saturating_sub(bottom)));
    if size.w <= 0 || size.h <= 0 {
        return area;
    }
    Rectangle::new(crate::dnd::moved(area.loc, Point::from((left, top))), size)
}

#[cfg(test)]
mod tests {
    use super::{cascaded, inset, placed, GrabSerials};
    use smithay::reexports::wayland_server::backend::{ClientData, ClientId};
    use smithay::reexports::wayland_server::Display;
    use smithay::utils::{Logical, Rectangle, Serial};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_window_after_others_cascades_as_cosmic_comp_places_it() {
        let (origin, output) = ((0, 0).into(), rect(0, 0, 1280, 800));
        let size = (200, 100).into();
        let first = rect(540, 100, 200, 100);
        let cascade = |spawned: &[_]| cascaded(origin, output, spawned, size, 240);
        assert_eq!(
            cascade(&[]),
            None,
            "the first is placed as `placed` places it"
        );
        // One narrow window before: odd, so 48 right of its right edge less the width.
        assert_eq!(cascade(&[first]), Some(((588, 148).into(), 100)));
        let second = rect(588, 148, 200, 100);
        // Two: even, so 96 left of the last one's right edge.
        assert_eq!(cascade(&[first, second]), Some(((492, 196).into(), 100)));
        let third = rect(492, 196, 200, 100);
        assert_eq!(
            cascade(&[first, second, third]),
            Some(((540, 244).into(), 100))
        );
        // Counted from the output's top left, wherever the output is in the space.
        assert_eq!(
            cascaded(
                (1280, 0).into(),
                rect(1280, 0, 1280, 800),
                &[rect(1820, 100, 200, 100)],
                size,
                240
            ),
            Some(((1868, 148).into(), 100))
        );
    }

    #[test]
    fn a_cascade_opens_a_column_and_fits_the_height() {
        let (origin, output) = ((0, 0).into(), rect(0, 0, 1280, 800));
        let size = (200, 100).into();
        // No room 48 lower for the minimum height: a column 144 to the left, 16 above the
        // highest.
        let low = [rect(540, 100, 200, 100), rect(588, 500, 200, 100)];
        assert_eq!(
            cascaded(origin, output, &low, size, 240),
            Some(((444, 84).into(), 100))
        );
        // Past the output's left edge, the column goes to the right.
        let left = [rect(100, 100, 200, 100), rect(100, 600, 200, 100)];
        assert_eq!(
            cascaded(origin, output, &left, size, 240),
            Some(((1064, 84).into(), 100))
        );
        // Beside the last one would cross the left edge: a column, on the right.
        let edge = [rect(540, 100, 200, 100), rect(50, 148, 200, 100)];
        assert_eq!(
            cascaded(origin, output, &edge, size, 240),
            Some(((1064, 84).into(), 100))
        );
        // Too tall for what is left: sent the height 16 above the bottom.
        let first = [rect(540, 100, 200, 100)];
        let tall = (200, 700).into();
        assert_eq!(
            cascaded(origin, output, &first, tall, 240),
            Some(((588, 148).into(), 636))
        );
        // A client's size, however large, does not overflow.
        let huge = (200, i32::MAX).into();
        assert_eq!(
            cascaded(origin, output, &first, huge, i32::MAX),
            Some(((396, 84).into(), 700))
        );
    }

    #[test]
    fn a_wide_window_or_one_after_a_wide_one_does_not_cascade() {
        let (origin, output) = ((0, 0).into(), rect(0, 0, 1280, 800));
        let narrow = rect(540, 100, 200, 100);
        assert_eq!(
            cascaded(origin, output, &[narrow], (960, 100).into(), 240),
            None
        );
        assert_eq!(
            cascaded(
                origin,
                output,
                &[rect(0, 0, 960, 100)],
                (200, 100).into(),
                240
            ),
            None
        );
        // The last one not wholly on the area, as one dragged half off it.
        assert_eq!(
            cascaded(
                origin,
                output,
                &[rect(1200, 100, 200, 100)],
                (200, 100).into(),
                240
            ),
            None
        );
        assert_eq!(
            cascaded(origin, output, &[narrow], (i32::MAX, 100).into(), 240),
            None
        );
    }

    #[test]
    fn exclusive_zones_are_kept_inside_the_output() {
        let output = rect(1280, 0, 854, 534);
        let laid_out = (853, 533).into();
        // No zone: the whole output, also where the layer map rounds the size down.
        assert_eq!(inset(output, laid_out, rect(0, 0, 853, 533)), output);
        // A bar of 32 at the top and a dock of 64 at the bottom.
        assert_eq!(
            inset(output, laid_out, rect(0, 32, 853, 437)),
            rect(1280, 32, 854, 438)
        );
        // The layer map saturates and keeps the zone's size at zero or more; its location can
        // still be anywhere. A top zone of 100000 leaves no room: ignored, rather than windows
        // off the output.
        assert_eq!(inset(output, laid_out, rect(0, 100_000, 853, 0)), output);
        // A bottom zone of 100000 leaves only the row the layer map's rounding drops: windows
        // are placed from the output's top edge, still on it.
        assert_eq!(
            inset(output, laid_out, rect(0, 0, 853, 0)),
            rect(1280, 0, 854, 1)
        );
        // Values at the ends of i32 do not overflow.
        assert_eq!(inset(output, laid_out, rect(0, i32::MAX, 853, 0)), output);
        assert_eq!(
            inset(
                output,
                laid_out,
                rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX)
            ),
            output
        );
    }

    /// A new window is placed as cosmic-comp places it: centred across, and no lower than an
    /// eighth of the area's height below its top (#738).
    #[test]
    fn a_new_window_is_placed_as_cosmic_comp_places_it() {
        let output = rect(0, 0, 1280, 800);
        // Short: an eighth down, 100, where centring would put it at 350.
        assert_eq!(placed(output, rect(0, 0, 200, 100)), (540, 100).into());
        // Tall: centred, 50, above an eighth.
        assert_eq!(placed(output, rect(0, 0, 200, 700)), (540, 50).into());
        // Below a bar of 32; the geometry's offset in its buffer is not taken off.
        assert_eq!(
            placed(rect(0, 32, 1280, 768), rect(10, 20, 200, 100)),
            (540, 128).into()
        );
        // Larger than the area: its top left kept inside.
        assert_eq!(placed(output, rect(0, 0, 1400, 900)), (0, 0).into());
        // Each half floored on its own: 640 - 100 and 400 - 350, where halving the difference
        // gives 539 and 49.
        assert_eq!(placed(output, rect(0, 0, 201, 701)), (540, 50).into());
        // The layer map's 853 by 533 of 1280 by 800 px at 1.5: the chooser's 420 at 216, as on
        // cosmic-comp's golden chooser-light-1.5-en (324 px), where the space's 854 gives 217.
        assert_eq!(
            placed(rect(0, 0, 853, 533), rect(0, 0, 420, 100)),
            (216, 66).into()
        );
        // An area or a geometry at the ends of i32 does not overflow.
        assert_eq!(
            placed(rect(i32::MAX, i32::MAX, 1280, 800), rect(0, 0, 200, 100)),
            (i32::MAX, i32::MAX).into()
        );
        assert_eq!(
            placed(output, rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX)),
            (0, 0).into()
        );
    }

    struct Data;
    impl ClientData for Data {}

    /// A client grabbing a popup with the serial of a press or key sent to another client is
    /// refused, however well it guesses it.
    #[test]
    fn a_serial_is_good_only_for_the_client_it_was_sent_to() {
        let display = Display::<()>::new().expect("display");
        let mut handle = display.handle();
        let mut client = || -> ClientId {
            let (stream, _peer) = UnixStream::pair().expect("socket pair");
            handle
                .insert_client(stream, Arc::new(Data))
                .expect("client")
                .id()
        };
        let (b, m) = (client(), client());
        let s = Serial::from;
        let serials = GrabSerials {
            button: Some((s(7), b.clone())),
            held_button: None,
            key_press: Some((s(8), b.clone())),
            key_release: Some((s(9), m.clone())),
            touch: Some((s(10), b.clone())),
            press: Some(s(10)),
            focus: None,
        };
        assert!(serials.clicked(s(7), &b));
        assert!(!serials.clicked(s(7), &m), "B's press named by M");
        assert!(!serials.clicked(s(6), &b), "an older press");
        assert!(!serials.clicked(s(8), &b), "a key is not a click");
        assert!(serials.typed(s(8), &b) && serials.typed(s(9), &m));
        assert!(!serials.typed(s(8), &m), "B's key named by M");
        assert!(!serials.typed(s(7), &b), "a click is not a key");
        assert!(serials.touched(s(10), &b));
        assert!(!serials.touched(s(10), &m), "B's touch named by M");
        assert!(!serials.touched(s(7), &b), "a click is not a touch");
        assert!(!serials.clicked(s(10), &b), "a touch is not a click");
    }
}
