//! The Wayland driver on smithay-client-toolkit: xdg-toplevel windows, wlr-layer-shell surfaces
//! and their xdg-popups (a menu, or a tooltip), the lock surfaces of ext-session-lock-v1, several
//! in one process, each drawn in shared memory by vello_cpu or through wgpu by
//! vello_gpu at the compositor's fractional scale, the keyboard and the pointer, the input method
//! through text-input-v3, the clipboard and the primary selection, and one AccessKit adapter on
//! AT-SPI per surface.

mod clipboard;
mod dialog;
mod foreign;
mod layout;
mod modifiers;

pub use modifiers::{KeyModifiers, ModifierState};

use crate::a11y::{leave, node_id, rejoining, tree_update, tree_updates, widget_of};
use crate::focus;
use crate::motion::{Motion, Pose, Running};
#[cfg(feature = "gpu")]
use crate::gpu::Gpu;
use crate::popup::{
    focused_window, keyboard_after_closed, keyboard_after_leave, Dismiss, GrabSerial, OpenPopup, Tooltip,
    TOOLTIP_PADDING,
};
use crate::render::{layout, Error};
use crate::theme::Theme;
use crate::widget::{
    Event, Held, Key, Kind, PointerButton, Published, Rect, Ui, WidgetId, WindowButton,
};
use dialog::CloseRequest;
use accesskit::{
    ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, NodeId, TreeUpdate,
};
use smithay_client_toolkit::reexports::calloop::channel::{self, Sender};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{EventLoop, EventSource, LoopHandle};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::{
    Shape, WpCursorShapeDeviceV1,
};
use smithay_client_toolkit::reexports::protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use smithay_client_toolkit::reexports::protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_positioner::{
    Anchor as Edge, ConstraintAdjustment, Gravity,
};
use smithay_client_toolkit::reexports::protocols::wp::viewporter::client::{
    wp_viewport::{self, WpViewport},
    wp_viewporter::{self, WpViewporter},
};
pub use smithay_client_toolkit::{
    output::OutputInfo,
    shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer},
};
use smithay_client_toolkit::{
    activation::{ActivationHandler as TokenHandler, ActivationState, RequestData},
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    dispatch2::Dispatch2,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState, SimpleGlobal},
    registry_handlers,
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    seat::{
        keyboard::{
            KeyEvent, KeyboardData, KeyboardHandler, Keymap, Keysym, Modifiers, RawModifiers,
        },
        pointer::{
            cursor_shape::CursorShapeManager, AxisScroll, PointerEvent, PointerEventKind,
            PointerHandler, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT,
        },
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{
            LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure, SurfaceKind,
        },
        xdg::{
            popup::{Popup, PopupConfigure, PopupHandler},
            window::{DecorationMode, Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgPositioner, XdgShell, XdgSurface,
        },
        WaylandSurface,
    },
    shm::{Shm, ShmHandler},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::{
    backend::WaylandError,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm, wl_surface},
    Connection, Proxy, QueueHandle,
};

/// What a single window does with each event; it may change the widgets. See [`run_window`].
pub type Handler = Box<dyn FnMut(&mut Ui, Event)>;

/// The variable that picks the renderer: `cpu` (the default) or `gpu`, which only a build with
/// the `gpu` feature takes. Popups draw on the CPU either way.
pub const RENDERER: &str = "ATHANOR_SAL_RENDERER";

/// The name [`RENDERER`] had before the toolkit became Sal (ADR-0134), still read, with a
/// warning, until the 1.0 cut.
const OLD_RENDERER: &str = "ATHANOR_TOOLKIT_RENDERER";

/// What [`RENDERER`] holds, falling back to [`OLD_RENDERER`]: the value, a warning to print and
/// the name of the variable the value came from. The new name wins when both are set.
fn renderer_value(
    new: Option<std::ffi::OsString>,
    old: Option<std::ffi::OsString>,
) -> (Option<std::ffi::OsString>, Option<String>, &'static str) {
    match (new, old) {
        (None, Some(old)) => (
            Some(old),
            Some(format!("{OLD_RENDERER} is deprecated; set {RENDERER}")),
            OLD_RENDERER,
        ),
        (new, Some(_)) => (
            new,
            Some(format!(
                "{OLD_RENDERER} is ignored because {RENDERER} is set"
            )),
            RENDERER,
        ),
        (new, None) => (new, None, RENDERER),
    }
}

/// Whether the value of the variable `name` asks for the GPU. Anything but `cpu`, `gpu` or unset
/// is refused.
fn wants_gpu(value: Option<std::ffi::OsString>, name: &str) -> Result<bool, Error> {
    match value.as_deref().map(|v| v.to_str()) {
        None | Some(Some("cpu")) => Ok(false),
        Some(Some("gpu")) if cfg!(feature = "gpu") => Ok(true),
        Some(Some("gpu")) => Err(format!("{name} is gpu; this build has no gpu feature").into()),
        Some(Some(other)) => Err(format!("{name} is {other:?}; it takes cpu or gpu").into()),
        Some(None) => Err(format!("{name} is not valid UTF-8; it takes cpu or gpu").into()),
    }
}

/// A surface of the application, for as long as it is open. Never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SurfaceId(u64);

/// How a surface is shown: the same widgets, in a window or on a layer of the shell. New roles
/// are added over time: match with a `_` arm.
#[non_exhaustive]
pub enum Role {
    /// An xdg-toplevel, which draws its own title bar.
    Window {
        /// The application id the compositor groups the window under, as the name of its
        /// `.desktop` file.
        app_id: String,
    },
    /// A wlr-layer-shell surface on the output the compositor picks; [`Shell::open_layer`]
    /// opens one on a chosen output.
    Layer(LayerOptions),
}

/// A `zwlr_layer_surface_v1`'s state. The surface takes the size of its widgets, and along an
/// axis anchored on both edges at least the size the compositor configures: a surface anchored
/// on all four whose widgets are a [`crate::Kind::Picture`] takes exactly the configured size.
/// New fields are added over time: start from [`LayerOptions::new`] and set the fields that
/// differ.
#[non_exhaustive]
pub struct LayerOptions {
    /// The layer of the shell the surface sits on.
    pub layer: Layer,
    /// What the surface is for, as the compositor's configuration names it.
    pub namespace: String,
    /// The edges of the output the surface is attached to.
    pub anchor: Anchor,
    /// Top, right, bottom, left, in logical pixels.
    pub margin: [i32; 4],
    /// How far the surface pushes other surfaces away from its edge; `-1` ignores their zones.
    pub exclusive_zone: i32,
    /// Whether and when the surface takes the keyboard.
    pub keyboard: KeyboardInteractivity,
    /// The part of the surface that takes the pointer, in logical pixels; `None` is all of it.
    pub input_region: Option<Vec<Rect>>,
}

impl LayerOptions {
    /// A surface on `layer`, with the protocol's defaults where it has them: no anchor, no
    /// margin, an exclusive zone of 0, no keyboard and the pointer on the whole surface. The
    /// namespace is empty. The layer has no default: the compositor grants the top and overlay
    /// layers only to the clients of its allow-list, so each client names the one it asks for.
    pub fn new(layer: Layer) -> Self {
        Self {
            layer,
            namespace: String::new(),
            anchor: Anchor::empty(),
            margin: [0; 4],
            exclusive_zone: 0,
            keyboard: KeyboardInteractivity::None,
            input_region: None,
        }
    }
}

/// The side of its widget a popup opens on, as GTK's `GtkPositionType`; left and right are the
/// physical sides. The compositor flips the popup to the opposite side, and slides it along, to
/// keep it on the output, as GTK's popovers ask. New sides may be added: match with a `_` arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Side {
    /// Above the widget: from a dock along the bottom edge.
    Top,
    /// Below the widget: from a bar along the top edge.
    Bottom,
    /// To the left of the widget.
    Left,
    /// To the right of the widget.
    Right,
}

/// What runs on the driver: the surfaces it opens after the registry's roundtrip, and their events.
pub trait Application {
    /// The surfaces to open at start, before any output is known: a window, say.
    fn start(&mut self) -> Vec<(Ui, Role)> {
        Vec::new()
    }

    /// Whether closing a window that is not a dialog ends the run: its Close button, or the
    /// compositor's request to close it. The default, `true`, ends it whatever else is open.
    /// `false` hands that Close to the application as a dialog's: [`Event::Window`] with
    /// [`WindowButton::Close`] reaches [`Application::event`], and the application answers it,
    /// with [`Shell::close`], say. The run then outlives its last window, for a resident process
    /// that opens the next one with [`Shell::open_window`], until [`Shell::quit`]. Read at each
    /// Close.
    fn close_ends_run(&self) -> bool {
        true
    }

    /// The layer surface for `output`, asked when the output is announced, and when it changes
    /// while it has none; `None` leaves it without one. The driver keeps at most one on each
    /// output and closes it when the output leaves, and asks again for an output that comes
    /// back. One the compositor or [`Shell::close`] closed is not asked for again on that output
    /// until the output leaves and comes back: a compositor that refused it would refuse it again.
    /// More surfaces on an output open through [`Shell::open_layer`].
    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        None
    }

    /// The output of the application's `surface`, right after the surface opened on it and each
    /// time it changes: its scale, mode or position. The surface follows the scale by itself.
    fn output_changed(&mut self, _shell: &mut Shell, _surface: SurfaceId, _output: &OutputInfo) {}

    /// `output` left: the compositor withdrew its global. [`Shell::outputs`] no longer holds it,
    /// and its surfaces are still open: each comes to [`Application::closed`] right after, but
    /// one the compositor closed before withdrawing the output came there already, while the
    /// output was still announced. An application that moves such a surface to another output
    /// tells the departed output apart here, not by `OutputInfo::id` alone: a compositor may
    /// give the next output the same global name.
    fn output_left(&mut self, _shell: &mut Shell, _output: &OutputInfo) {}

    /// An event of the widgets of `surface`. The application may change the widgets of any
    /// surface through `shell`.
    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event);

    /// The pointer entered (`inside`) or left `surface`, a popup included.
    fn pointer(&mut self, _shell: &mut Shell, _surface: SurfaceId, _inside: bool) {}

    /// The keyboard entered (`focused`) or left `surface`, a popup included.
    fn keyboard(&mut self, _shell: &mut Shell, _surface: SurfaceId, _focused: bool) {}

    /// The keyboard's modifiers while `surface`, a popup included, has the keyboard: each
    /// `wl_keyboard.modifiers` event, by how each modifier is held. The first comes right after
    /// [`Application::keyboard`] tells that the keyboard entered, as the protocol sends one after
    /// every `enter`, even when no modifier changed; until it comes, what the keyboard enters
    /// with is not known. A modifier released while the surface has the keyboard comes as the
    /// next event without it (doc_overview.md OV27, item 2).
    fn modifiers(&mut self, _shell: &mut Shell, _surface: SurfaceId, _state: ModifierState) {}

    /// The primary button was pressed on `surface` at `at`, in logical pixels, after its widgets
    /// took the press: where a surface closes when the user presses beside its content, as the
    /// launcher's panel over its whole output does (doc_launcher.md, LA5), comparing `at` with
    /// [`crate::Ui::island_fill`] or a widget's `rect`. A press that closes a popup comes here
    /// for no surface, nor does one that moves a window by its title bar.
    fn pressed(&mut self, _shell: &mut Shell, _surface: SurfaceId, _at: (f32, f32)) {}

    /// A key pressed, or repeated, on `surface`, before its widgets see it, a focused field
    /// included: `true` takes it, and the widgets never see it. Where an application gives keys
    /// a meaning of its own while the focus stays in a field: the arrows that move a list of
    /// results, say, or Ctrl+Enter, which [`Key::Enter`] with `modifiers.ctrl` tells from Enter.
    /// The keys of an open menu come to the menu's surface. Escape on a popup that Escape
    /// dismisses closes it first, without this call. The default takes no key.
    ///
    /// Only the keys a [`Key`] names come here: Tab and Shift+Tab, the arrows, Home, End,
    /// Page Up, Page Down, Enter, Backspace, Delete, Escape, Menu and Shift+F10, Ctrl+A, Ctrl+C,
    /// Ctrl+X, Ctrl+V, Ctrl+Z and Ctrl+Shift+Z, and a key that types text, which comes as
    /// [`Key::Text`] whatever the modifiers held, Alt or Super included. Shift with Left or
    /// Right comes as [`Key::SelectLeft`] or [`Key::SelectRight`]; Ctrl with an arrow, Home, End,
    /// Backspace or Delete comes as that key, with `modifiers.ctrl`, and Shift with Home or End
    /// as that key, with `modifiers.shift`: only a calendar and a field read them apart. The
    /// other keys reach neither this call nor the widgets: the function keys but Shift+F10, Ctrl
    /// with any other letter, and the other keys that type nothing, such as Insert. A shortcut
    /// capture that records ([`crate::Ui::shortcut_capture`]) takes every key, these included,
    /// before this call.
    fn key(
        &mut self,
        _shell: &mut Shell,
        _surface: SurfaceId,
        _key: &Key,
        _modifiers: KeyModifiers,
    ) -> bool {
        false
    }

    /// A key pressed with Alt or Super held, on the surface the key goes to: an open menu's,
    /// whichever surface the compositor sends it to, else the one the compositor focused, or
    /// the topmost dialog that blocks it, as for [`Application::key`]. Named as compositors
    /// name the keys of their bindings: by the character it gives at the first level of the
    /// first layout where that is a printable ASCII one, so that a shortcut on a letter works
    /// whichever layout is active, as Super+Alt+A on the key that types `ф` in a Russian layout
    /// after a US one, and a dead key that types nothing on its press is named too. Called
    /// before [`Application::key`]; `true` takes the key,
    /// which then reaches neither [`Application::key`] nor the widgets. Called once per press,
    /// never for the repeats of a key held down, so that a shortcut held does not act again at
    /// the repeat rate; a repeat goes to [`Application::key`] alone. Not called for a key no
    /// layout gives such a character for, nor before the seat's keymap. The default takes none.
    fn shortcut(
        &mut self,
        _shell: &mut Shell,
        _surface: SurfaceId,
        _key: char,
        _modifiers: KeyModifiers,
    ) -> bool {
        false
    }

    /// Runs after each turn of the event loop, once its events are handled: where the
    /// application applies what its own source (see [`run_with`]) changed since.
    fn turn(&mut self, _shell: &mut Shell) {}

    /// The first frame of `surface` was committed, or the first after
    /// [`Shell::report_next_frame`]: called in the turn of the event loop that drew it, after
    /// [`Application::turn`], so that nothing waits on a frame callback the compositor may
    /// withhold from a surface it does not show. Where a `Type=notify` service tells systemd it
    /// is ready, and a surface kept open and shown again times its showing. Not called for a
    /// surface closed by then.
    fn drawn(&mut self, _shell: &mut Shell, _surface: SurfaceId) {}

    /// The motion of `surface` ([`Shell::animate`]) reached its end pose, which the surface keeps:
    /// called in the turn of the event loop that drew it, after [`Application::turn`]. Not
    /// called for a motion a later one replaced, nor for a surface closed by then.
    fn settled(&mut self, _shell: &mut Shell, _surface: SurfaceId) {}

    /// The layer surface or lock surface `surface` closed without the application asking: the
    /// compositor closed a layer surface (`zwlr_layer_surface_v1.closed`), or the output it was
    /// opened on left. It is no longer open, and the driver opens nothing in its place.
    fn closed(&mut self, _shell: &mut Shell, _surface: SurfaceId) {}

    /// The lock surface for `output` while the session lock of [`Shell::lock`] is asked for or
    /// held: asked for each output announced when the lock is asked for, at the end of that turn,
    /// then for each output announced while it holds. The surface takes the size its first
    /// configure gives and each later one, as ext-session-lock-v1 requires: it hears each as
    /// [`Event::Resized`] before it is drawn at it, and widgets that lay out larger are cut at its
    /// far edges. `None` leaves the output without one, which the compositor then
    /// blanks; it is asked again only when the output leaves and comes back, or at the next lock.
    /// [`Application::output_changed`] follows the output of each lock surface.
    fn lock_surface(&mut self, _output: &OutputInfo) -> Option<Ui> {
        None
    }

    /// The compositor confirmed the session lock of [`Shell::lock`]
    /// (`ext_session_lock_v1.locked`): the outputs show nothing but the lock surfaces, until
    /// [`Shell::unlock`].
    fn locked(&mut self, _shell: &mut Shell) {}

    /// The compositor refused the session lock of [`Shell::lock`], or ended it
    /// (`ext_session_lock_v1.finished`). The driver has answered as the protocol asks, with
    /// `unlock_and_destroy` for a lock it had confirmed and `destroy` otherwise, and closed the
    /// lock surfaces; [`Shell::lock`] may ask again.
    fn finished(&mut self, _shell: &mut Shell) {}

    /// The compositor's token for the request [`Shell::request_activation_token`] numbered
    /// `request`. A token asked for by [`Shell::with_activation_token`] goes to its own closure
    /// instead, and one that comes after its wait ran out comes here, under a number this
    /// application was never given.
    fn activation_token(&mut self, _shell: &mut Shell, _request: u64, _token: String) {}

    /// The handle of the window [`Shell::export_window`] exported for the request numbered
    /// `request`, once the compositor gives it: another client parents its own window to this
    /// one with it, as a portal's dialog takes `wayland:<handle>` for its parent window. It is
    /// valid until the window closes.
    fn exported(&mut self, _shell: &mut Shell, _request: u64, _handle: String) {}

    /// The compositor ended the parent of the dialog `surface` of [`Shell::open_foreign_dialog`]
    /// (`zxdg_imported_v2.destroyed`): the other client's window closed, or its handle was
    /// revoked. The dialog stays open, without a parent.
    fn unparented(&mut self, _shell: &mut Shell, _surface: SurfaceId) {}

    /// [`Shell::keyboard_layout`] changed: the compositor switched the layout group, or sent a
    /// keymap that names the active group otherwise.
    fn layout_changed(&mut self, _shell: &mut Shell) {}
}

/// Opens `ui` in a window and runs until the user closes it.
pub fn run_window(ui: Ui, app_id: &str, on_event: Handler) -> Result<(), Error> {
    struct Single {
        window: Option<(Ui, Role)>,
        on_event: Handler,
    }
    impl Application for Single {
        fn start(&mut self) -> Vec<(Ui, Role)> {
            self.window.take().into_iter().collect()
        }
        fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
            if let Some(ui) = shell.ui_mut(surface) {
                (self.on_event)(ui, event);
            }
        }
    }
    let role = Role::Window {
        app_id: app_id.to_owned(),
    };
    run(Single {
        window: Some((ui, role)),
        on_event,
    })
}

/// The driver's state on `conn`, its globals read into `globals`, before any surface opens.
fn new_app(
    application: Box<dyn Application>,
    conn: &Connection,
    globals: &wayland_client::globals::GlobalList,
    qh: &QueueHandle<App>,
    loop_handle: LoopHandle<'static, App>,
    gpu: bool,
    actions: Sender<FromBus>,
) -> Result<App, Error> {
    // Without the gpu feature the shell has no field for it: read it here, under no cfg.
    let _ = gpu;
    let shm = Shm::bind(globals, qh)?;
    let shell = Shell {
        conn: conn.clone(),
        registry: globals.registry().clone(),
        #[cfg(feature = "gpu")]
        gpu,
        qh: qh.clone(),
        shm: SimpleGlobal::from_bound(shm.wl_shm().clone()),
        compositor: CompositorState::bind(globals, qh)?,
        // Each is required only by the surfaces of its role, and refused when one is opened.
        xdg_shell: XdgShell::bind(globals, qh).ok(),
        layer_shell: LayerShell::bind(globals, qh).ok(),
        // Optional: without them, the integer scale of wl_surface.
        fractional_scale: globals.bind(qh, 1..=1, Scaling).ok(),
        viewporter: globals.bind(qh, 1..=1, Scaling).ok(),
        actions,
        next: 0,
        surfaces: Vec::new(),
        popup: None,
        seat: None,
        grab: GrabSerial::default(),
        exit: false,
        failure: None,
        first_frames: Vec::new(),
        outputs: Vec::new(),
        closing: Vec::new(),
        closed_popups: Vec::new(),
        reduced_motion: false,
        space_code: None,
        layouts: layout::Layouts::default(),
        settled: Vec::new(),
        // Bound as the others; where the compositor withholds it, as athanor-sulphur does from a
        // client its allow-list does not name, Shell::lock is refused.
        session_lock_state: SessionLockState::new(globals, qh),
        session_lock: None,
        lock_asked: Vec::new(),
        dialogs: dialog::Dialogs::bind(globals, qh),
        foreign: foreign::Foreign::bind(globals, qh),
        handles: Vec::new(),
        next_export: 0,
        solids: solid::Solids::bind(globals, qh),
        blocking: Vec::new(),
        // Optional: without it, an application this one starts gets no token.
        activation: ActivationState::bind(globals, qh).ok(),
        next_token: 0,
        waiting: Vec::new(),
        loop_handle: loop_handle.clone(),
        input_surface: None,
        keyboard: None,
        lock_keys: None,
    };
    Ok(App {
        application,
        shell,
        outputs: PerOutput::default(),
        registry: RegistryState::new(globals),
        seat: SeatState::new(globals, qh),
        output: OutputState::new(globals, qh),
        shm,
        keyboard_focus: None,
        entering: None,
        window_focus: None,
        pointer: None,
        // Optional: without it, the pointer keeps the compositor's cursor.
        cursor_shape: CursorShapeManager::bind(globals, qh).ok(),
        cursor_shape_device: None,
        pointer_seat: None,
        released_keyboards: Vec::new(),
        // Optional: without it, text comes from the keyboard alone.
        text_input_manager: globals.bind(qh, 1..=1, TextInput).ok(),
        text_input: None,
        ime: Ime::default(),
        loop_handle,
        modifiers: Modifiers::default(),
        // Optional: without them, a field copies and pastes nothing.
        clipboards: clipboard::Clipboards::bind(globals, qh),
        own_menu: None,
        pressed_at: None,
        tooltip: Tooltip::default(),
        error: None,
    })
}

/// Runs `application` until a window closes ([`Application::close_ends_run`]), until
/// [`Shell::quit`], or until an error.
pub fn run(application: impl Application + 'static) -> Result<(), Error> {
    run_on(application, |_| Ok(()))
}

/// Runs `application` as [`run`] does, with `source` in the same event loop: GLib's main
/// context, say, for an application that awaits GIO. [`Application::turn`] follows each turn.
pub fn run_with<S>(application: impl Application + 'static, source: S) -> Result<(), Error>
where
    S: EventSource<Event = (), Metadata = (), Ret = ()> + 'static,
{
    run_on(application, |handle| insert(handle, source))
}

/// Runs `application` as [`run_with`] does, with two sources in the event loop, each inserted
/// on its own: GLib's main context and `athanor-style`'s appearance watch, say.
pub fn run_with_both<S, T>(
    application: impl Application + 'static,
    first: S,
    second: T,
) -> Result<(), Error>
where
    S: EventSource<Event = (), Metadata = (), Ret = ()> + 'static,
    T: EventSource<Event = (), Metadata = (), Ret = ()> + 'static,
{
    run_on(application, |handle| {
        insert(handle, first)?;
        insert(handle, second)
    })
}

/// Inserts `source`, whose events need no callback: the application reads what it left in
/// [`Application::turn`].
fn insert<D, S>(handle: &LoopHandle<'static, D>, source: S) -> Result<(), Error>
where
    S: EventSource<Event = (), Metadata = (), Ret = ()> + 'static,
{
    handle
        .insert_source(source, |_, _, _| {})
        .map(drop)
        .map_err(|e| e.error.to_string().into())
}

fn run_on(
    application: impl Application + 'static,
    insert: impl FnOnce(&LoopHandle<'static, App>) -> Result<(), Error>,
) -> Result<(), Error> {
    let (value, warning, name) =
        renderer_value(std::env::var_os(RENDERER), std::env::var_os(OLD_RENDERER));
    if let Some(warning) = warning {
        eprintln!("athanor-sal: {warning}");
    }
    let gpu = wants_gpu(value, name)?;
    let conn = Connection::connect_to_env()?;
    let (globals, queue) = registry_queue_init(&conn)?;
    let qh = queue.handle();
    let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| e.error.to_string())?;
    insert(&event_loop.handle())?;
    #[cfg(not(feature = "gpu"))]
    debug_assert!(!gpu, "wants_gpu refuses gpu without the feature");

    // The adapters call their handlers on their own thread: actions, and the activations an
    // announcement waits for, travel to the event loop.
    let (actions, receiver) = channel::channel();
    event_loop
        .handle()
        .insert_source(receiver, |event, _, app: &mut App| match event {
            channel::Event::Msg(FromBus::Action(id, request)) => {
                if app.shell.dialogs.blocked(id) {
                    return;
                }
                let event = app
                    .shell
                    .get_mut(id)
                    .and_then(|surface| surface.ui.do_action(&request));
                app.changed(id, event);
            }
            channel::Event::Msg(FromBus::Activated(id)) => {
                if let Some(surface) = app.shell.get_mut(id) {
                    surface.activated();
                }
            }
            channel::Event::Closed => {}
        })
        .map_err(|e| e.error.to_string())?;

    let mut app = new_app(
        Box::new(application),
        &conn,
        &globals,
        &qh,
        event_loop.handle(),
        gpu,
        actions,
    )?;
    for (ui, role) in app.application.start() {
        app.shell.open(ui, role, None)?;
    }
    run_turns(app, event_loop, &conn)
}

/// The run's turns on `event_loop`, until the application or an error ends it.
fn run_turns(
    mut app: App,
    mut event_loop: EventLoop<'static, App>,
    conn: &Connection,
) -> Result<(), Error> {
    while !app.shell.exit {
        // A handle a turn asked for again is answered at once, not after the next event.
        let pending = !app.shell.settled.is_empty() || !app.shell.handles.is_empty();
        dispatch(
            &mut event_loop,
            conn,
            wait(pending),
            SESSION_STOP_GRACE,
            &mut app,
        )?;
        app.deliver_handles();
        app.application.turn(&mut app.shell);
        // A lock asked for in this turn has its surfaces before anything is drawn.
        app.open_lock_surfaces();
        app.draw_dirty();
        // A surface closed since its first frame, by the compositor, with its output or by an
        // earlier `drawn`, is not reported drawn.
        let first_frames = std::mem::take(&mut app.shell.first_frames);
        each_open(
            &mut app,
            first_frames,
            |app, surface| app.shell.ui(surface).is_some(),
            |app, surface| app.application.drawn(&mut app.shell, surface),
        );
        // A surface that an earlier `settled` of this batch moved again is not reported settled
        // here: a running motion settles later, and an instantaneous one is queued anew for the
        // next turn.
        let settled = std::mem::take(&mut app.shell.settled);
        settle_each(
            &mut app,
            settled,
            |app| &app.shell.settled,
            |app, surface| {
                app.shell
                    .surfaces
                    .iter()
                    .any(|s| s.id == surface && s.motion.is_none())
            },
            |app, surface| app.application.settled(&mut app.shell, surface),
        );
        // What the application asked of the clipboards outside an input handler is served now,
        // a copy refused, and never at a later key or click.
        app.clips_outside_input();
        app.closed_by_application();
        app.blocked_by_dialogs();
        app.sync_window_focus();
        if let Some(error) = app.error.take().or_else(|| app.shell.failure.take()) {
            return Err(error);
        }
    }
    Ok(())
}

/// Why a popup cannot be had without xdg-shell.
const NO_XDG_SHELL: &str = "no popup: the compositor does not offer xdg_wm_base";

/// The layer shell, or why a layer surface cannot be had: the check doc_shell.md SH4 asks of
/// every layer surface. The driver speaks the protocol itself, so a surface it opens on this
/// global is a layer surface; without the global there is none, and nothing degrades to a window.
fn require_layer_shell(layer_shell: Option<&LayerShell>) -> Result<&LayerShell, Error> {
    layer_shell.ok_or_else(|| {
        "not a layer surface: the compositor does not offer zwlr_layer_shell_v1".into()
    })
}

/// Which surface the application has on which output: at most one on each (the class of defect
/// of #600), or none since its surface closed. Generic, so that its tests feed it without a
/// compositor.
struct PerOutput<O, S>(Vec<(O, Option<S>)>);

impl<O, S> Default for PerOutput<O, S> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<O: PartialEq, S: Copy + PartialEq> PerOutput<O, S> {
    /// An output announced or changed: its surface, the one it had or the one `open` gave it,
    /// if any. `open` is asked only when it never had one, or `open` gave it none.
    fn seen(
        &mut self,
        output: O,
        open: impl FnOnce(&O) -> Result<Option<S>, Error>,
    ) -> Result<Option<S>, Error> {
        if let Some((_, surface)) = self.0.iter().find(|(o, _)| *o == output) {
            return Ok(*surface);
        }
        let opened = open(&output)?;
        if let Some(surface) = opened {
            self.0.push((output, Some(surface)));
        }
        Ok(opened)
    }

    /// An output left: its surface, if it still has one, for the driver to close. An output that
    /// comes back is asked again.
    fn left(&mut self, output: &O) -> Option<S> {
        let at = self.0.iter().position(|(o, _)| o == output)?;
        self.0.remove(at).1
    }

    /// `surface` closed, by the compositor or the application: its output has none, and is not
    /// asked again, until it leaves.
    fn closed(&mut self, surface: S) {
        for (_, s) in &mut self.0 {
            if *s == Some(surface) {
                *s = None;
            }
        }
    }
}

/// The surfaces open, and what opening one takes. The application reaches the widgets of each
/// through it.
pub struct Shell {
    pub(super) conn: Connection,
    pub(super) registry: wl_registry::WlRegistry,
    /// [`RENDERER`] asks for vello_gpu.
    #[cfg(feature = "gpu")]
    gpu: bool,
    qh: QueueHandle<App>,
    shm: SimpleGlobal<wl_shm::WlShm, 1>,
    compositor: CompositorState,
    xdg_shell: Option<XdgShell>,
    layer_shell: Option<LayerShell>,
    fractional_scale: Option<WpFractionalScaleManagerV1>,
    viewporter: Option<WpViewporter>,
    actions: Sender<FromBus>,
    next: u64,
    surfaces: Vec<Surface>,
    /// The popup open, at most one.
    popup: Option<OpenPopup<SurfaceId>>,
    /// The seat, and the serial of the input under way, which a menu's grab names.
    seat: Option<wl_seat::WlSeat>,
    grab: GrabSerial,
    /// A window was closed: [`run`] returns.
    exit: bool,
    /// Why the application stopped the run: [`run`] returns it.
    failure: Option<Error>,
    /// The surfaces whose first frame was committed since [`Application::drawn`] last ran.
    first_frames: Vec<SurfaceId>,
    /// The outputs announced, as they last changed.
    outputs: Vec<(wl_output::WlOutput, OutputInfo)>,
    /// The surfaces [`Shell::close`] closed since the driver last ended what they held.
    closing: Vec<SurfaceId>,
    /// The popups [`Shell::remove`] closed since the driver last handed their keyboard back.
    closed_popups: Vec<OpenPopup<SurfaceId>>,
    /// Whether motions only fade ([`Shell::set_reduced_motion`]).
    reduced_motion: bool,
    /// The keycode of the Space press that holds a widget, whose release activates it
    /// ([`Ui::release_key`]): matched by keycode, so that a layout level such as AltGr's
    /// `nobreakspace` at the release does not matter.
    space_code: Option<u32>,
    /// The keymap's layout names and the effective group ([`Shell::keyboard_layout`]).
    layouts: layout::Layouts,
    /// The surfaces whose motion ended since [`Application::settled`] last ran.
    settled: Vec<SurfaceId>,
    /// ext_session_lock_manager_v1, of which [`Shell::lock`] asks a lock.
    session_lock_state: SessionLockState,
    /// The session lock asked for or held, until [`Shell::unlock`] or `finished` ends it.
    session_lock: Option<SessionLock>,
    /// The outputs [`Application::lock_surface`] was asked about since the lock was asked for.
    lock_asked: Vec<wl_output::WlOutput>,
    /// The modal dialogs open, each on its window.
    dialogs: dialog::Dialogs,
    /// xdg-foreign's exporter and importer, each when the compositor offers it.
    foreign: foreign::Foreign,
    /// The handles [`Application::exported`] is handed at the start of the next turn, each with
    /// its request's number, and the number of the next request.
    handles: Vec<(u64, String)>,
    next_export: u64,
    /// The solid layer surfaces open ([`Shell::open_solid_layer`]).
    solids: solid::Solids,
    /// The windows a dialog opened on since the driver last ended the pointer's press and hover
    /// on them.
    blocking: Vec<SurfaceId>,
    /// xdg_activation_v1, and the number of the next token asked for.
    activation: Option<ActivationState>,
    next_token: u64,
    /// The requests of [`Shell::with_activation_token`] the compositor has not answered yet,
    /// each with what runs with its token.
    waiting: Vec<(u64, TokenThen)>,
    /// The driver's event loop, which ends the wait of [`Shell::with_activation_token`].
    loop_handle: LoopHandle<'static, App>,
    /// The surface of the last press of a button or a key, whose serial `grab` keeps.
    input_surface: Option<SurfaceId>,
    /// The seat's keyboard, while the seat has one ([`Shell::wl_keyboard`]).
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// The lock surface that takes the keys of every one ([`Shell::send_lock_keys_to`]).
    lock_keys: Option<SurfaceId>,
}

/// What [`Shell::with_activation_token`] runs with the token the compositor gives.
type TokenThen = Box<dyn FnOnce(Option<String>)>;

/// How long [`Shell::with_activation_token`] waits for the compositor's token. A compositor
/// answers at once; one that has not by then is taken never to.
const TOKEN_WAIT: Duration = Duration::from_secs(1);

impl Shell {
    /// The surface and the serial of the last press of a button or a key, after it ended too:
    /// what [`Shell::request_activation_token`] names for an action the input started. `None`
    /// before any press, or once its surface closed.
    pub fn last_input(&self) -> Option<(SurfaceId, u32)> {
        let surface = self
            .input_surface
            .filter(|&id| self.surfaces.iter().any(|s| s.id == id))?;
        Some((surface, self.grab.last()?))
    }

    /// Asks the compositor for an xdg-activation-v1 token that lets an application this one
    /// starts or calls raise its window, naming `surface` and the input's `serial` with the seat,
    /// either left out when `None`. The token comes to [`Application::activation_token`] with
    /// the number this returns, once the compositor answers; a compositor that does not grant it
    /// still answers, and the token then activates nothing. `None` without the global: the
    /// caller goes on without a token.
    pub fn request_activation_token(
        &mut self,
        surface: Option<SurfaceId>,
        serial: Option<u32>,
    ) -> Option<u64> {
        let activation = self.activation.as_ref()?;
        let request = self.next_token;
        self.next_token += 1;
        let surface = surface.and_then(|id| {
            self.surfaces
                .iter()
                .find(|s| s.id == id)
                .map(|s| s.wl_surface().clone())
        });
        activation.request_token(
            &self.qh,
            RequestData {
                app_id: None,
                seat_and_serial: self.seat.clone().zip(serial),
                surface,
                udata: request,
            },
        );
        Some(request)
    }

    /// Asks the compositor for an xdg-activation-v1 token naming the surface and the serial of
    /// the last press ([`Shell::last_input`]), and runs `then` with it once the compositor
    /// answers: the token a launch that the press started hands the application it starts, so
    /// that its window takes the focus (doc_bar.md BR2). Without the global, `then` runs at
    /// once with `None`, and with `None` too after a second without an answer, so that the
    /// action still happens, its window without the focus. The compositor decides whether the
    /// token activates anything.
    pub fn with_activation_token(&mut self, then: impl FnOnce(Option<String>) + 'static) {
        let input = self.last_input();
        let surface = input.map(|(surface, _)| surface);
        let Some(request) = self.request_activation_token(surface, input.map(|(_, s)| s)) else {
            return then(None);
        };
        self.waiting.push((request, Box::new(then)));
        let timer = Timer::from_duration(TOKEN_WAIT);
        let inserted = self
            .loop_handle
            .insert_source(timer, move |_, _, app: &mut App| {
                if let Some(then) = app.shell.take_waiting(request) {
                    then(None);
                }
                TimeoutAction::Drop
            });
        if let Err(error) = inserted {
            self.fail(error.error.to_string().into());
        }
    }

    /// What waits for the token of `request`, which no longer waits.
    fn take_waiting(&mut self, request: u64) -> Option<TokenThen> {
        let at = self
            .waiting
            .iter()
            .position(|(asked, _)| *asked == request)?;
        Some(self.waiting.remove(at).1)
    }

    /// The surfaces open, in the order they were opened.
    pub fn surfaces(&self) -> impl Iterator<Item = SurfaceId> + '_ {
        self.surfaces.iter().map(|s| s.id)
    }

    /// The widgets of an open surface, or `None` once it is closed.
    pub fn ui(&self, id: SurfaceId) -> Option<&Ui> {
        self.surfaces.iter().find(|s| s.id == id).map(|s| &s.ui)
    }

    /// Whether `id` committed a frame since its first configure: what GTK's `map` signal tells,
    /// and a dock's Type=notify waits for. `false` once it is closed, and for a solid layer surface.
    pub fn drawn(&self, id: SurfaceId) -> bool {
        self.surfaces.iter().any(|s| s.id == id && s.drawn)
    }

    /// Reports the next frame `id` commits through [`Application::drawn`], as its first frame
    /// is: for a surface kept open and shown again, whose showing is timed to the frame that
    /// shows it. A surface closed by then is not reported; nothing for an `id` not open.
    pub fn report_next_frame(&mut self, id: SurfaceId) {
        if let Some(surface) = self.get_mut(id) {
            surface.report = true;
        }
    }

    /// Lets go of a Space held on any surface: its release activates nothing. Where the keys
    /// may go elsewhere before the release: a key but a modifier or a button pressed, a dialog
    /// or a menu opened, the release itself.
    fn drop_space_holds(&mut self) {
        self.space_code = None;
        for surface in &mut self.surfaces {
            surface.ui.space_held = None;
        }
    }

    /// The widgets of `id`, which the driver draws again after the event. Another [`Ui`] put in
    /// their place starts afresh, but for the accessible objects of the items it still has
    /// ([`Ui::set_key`]); [`Shell::replace_ui`] keeps what the user was doing too.
    pub fn ui_mut(&mut self, id: SurfaceId) -> Option<&mut Ui> {
        let surface = self.get_mut(id)?;
        surface.dirty = true;
        Some(surface.hand_out())
    }

    /// Puts `ui` in place of the widgets of `id`: the same view drawn again. What the user was
    /// doing stays on the item it was on, as [`Ui::carry`] says, with a menu open from it. The
    /// widgets as they are now, to set the focus on another, say; `None`, and nothing changes,
    /// when `id` is not open. Another view takes the place of this one through
    /// [`Shell::ui_mut`], and starts afresh.
    pub fn replace_ui(&mut self, id: SurfaceId, mut ui: Ui) -> Option<&mut Ui> {
        let popup = self.popup.filter(|open| open.menu && open.parent == id);
        let surface = self.caught_up(id)?;
        ui.carry(&surface.ui);
        ui.carry_offer(&surface.ui);
        // The driver's own widgets of the surface are found by their nodes, which `carry` handed
        // on. A menu whose widget went closes on none, rather than on the one in its slot.
        if let Some(anchor) = popup.and_then(|open| open.anchor_in(&ui)) {
            ui.set_expanded(anchor, true);
        }
        let paste = surface
            .paste
            .filter(|&field| surface.ui.own(field).is_some());
        surface.paste = paste.and_then(|field| Some(ui.hold(ui.held(field)?)));
        surface.ui = ui;
        surface.dirty = true;
        Some(&mut surface.ui)
    }

    /// The widgets of `id`, for a change that assistive technologies alone see, as an
    /// accessible name or a tooltip: after the event the driver publishes the accessibility
    /// tree, on the layout of the last frame, and commits no frame. A change that moves or
    /// shows anything goes through [`Shell::ui_mut`].
    pub fn ui_unseen_mut(&mut self, id: SurfaceId) -> Option<&mut Ui> {
        let surface = self.get_mut(id)?;
        surface.unseen = true;
        Some(surface.hand_out())
    }

    /// Sets the part of a layer surface that takes the pointer, in logical pixels; `None` is all
    /// of it. Takes effect with the next frame.
    pub fn set_input_region(&mut self, id: SurfaceId, rects: Option<&[Rect]>) -> Result<(), Error> {
        let region = Self::region(&self.compositor, rects)?;
        let surface = self
            .get_mut(id)
            .ok_or_else(|| format!("no open surface {id:?}"))?;
        surface
            .wl_surface()
            .set_input_region(region.as_ref().map(Region::wl_region));
        surface.dirty = true;
        Ok(())
    }

    /// A `wl_region` of `rects`, in logical pixels; `None` for all of the surface.
    fn region(
        compositor: &CompositorState,
        rects: Option<&[Rect]>,
    ) -> Result<Option<Region>, Error> {
        let Some(rects) = rects else {
            return Ok(None);
        };
        let region = Region::new(compositor)?;
        for r in rects {
            // Whole pixels that cover the widget: the origin down, the far edge up.
            let (x, y) = (r.x.floor(), r.y.floor());
            let (w, h) = ((r.x + r.w).ceil() - x, (r.y + r.h).ceil() - y);
            region.add(x as i32, y as i32, w as i32, h as i32);
        }
        Ok(Some(region))
    }

    /// Changes a layer surface's layer, anchor, margin, exclusive zone, keyboard and input
    /// region to `options`'. The layer changes in place, through
    /// `zwlr_layer_surface_v1.set_layer`: the surface is not created again. Refused, with nothing
    /// changed and no request sent, for another namespace, which the protocol fixes when the
    /// surface is created, for another layer on a layer shell older than version 2, which has no
    /// `set_layer`: close the surface and open another; and for widgets that cannot be laid out
    /// at the surface's scale. Takes effect at once: the driver commits the new state, with
    /// the size of the widgets, without waiting for a frame, which the compositor may hold back
    /// from a covered surface. The widgets are drawn again at the next frame, or, along an axis
    /// newly stretched, once the compositor has given its length.
    pub fn set_layer(&mut self, id: SurfaceId, options: &LayerOptions) -> Result<(), Error> {
        // What can refuse comes before any request, the region's included: a request sent stays
        // pending, and the next commit, of this call or not, would apply it.
        let compositor = &self.compositor;
        let surface = self
            .surfaces
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("no open surface {id:?}"))?;
        let (Shown::Layer(layer), Some(placed)) = (&surface.shown, &mut surface.layer) else {
            return Err(format!("{id:?} is not a layer surface").into());
        };
        let version = match layer.kind() {
            SurfaceKind::Wlr(wlr) => wlr.version(),
            _ => 0,
        };
        let new = layer_change(placed, options, version)?;
        let stretch = stretched(options.anchor);
        let was = (surface.ui.min_width, surface.ui.min_height);
        // An axis still stretched keeps the length configured, whatever widgets are in place; one
        // no longer stretched takes its widgets' size again.
        let kept = spanned(was, surface.span);
        let shrink = (
            surface.stretch.0 && !stretch.0,
            surface.stretch.1 && !stretch.1,
        );
        let min = (
            if shrink.0 { 0.0 } else { kept.0 },
            if shrink.1 { 0.0 } else { kept.1 },
        );
        layout_at_min(&mut surface.ui, surface.scale, min)?;
        let region = match Self::region(compositor, options.input_region.as_deref()) {
            Ok(region) => region,
            Err(error) => {
                put_back(&mut surface.ui, was);
                return Err(error);
            }
        };
        if let Some(new) = new {
            layer.set_layer(new);
            placed.0 = new;
        }
        layer.set_anchor(options.anchor);
        let [top, right, bottom, left] = options.margin;
        layer.set_margin(top, right, bottom, left);
        layer.set_exclusive_zone(options.exclusive_zone);
        layer.set_keyboard_interactivity(options.keyboard);
        // Along an axis newly stretched the length is the compositor's to give: until its
        // configure, a draw would show the widgets at their own size in the output's corner.
        // shortcut: a surface that already has the very length it is stretched to may get no
        // configure and would wait for ever; no caller does it. Compare the lengths when one can.
        let waits = (stretch.0 && !surface.stretch.0) || (stretch.1 && !surface.stretch.1);
        surface.configured &= !waits;
        surface.stretch = stretch;
        surface.span = span_after(surface.span, stretch, (0, 0));
        surface.request_size();
        surface
            .wl_surface()
            .set_input_region(region.as_ref().map(Region::wl_region));
        surface.dirty = true;
        // A commit with no new buffer applies the layer surface's state and keeps the buffer
        // attached; the frame callback of a draw under way is untouched.
        surface.wl_surface().commit();
        Ok(())
    }

    /// Whether the surface `id` is in the accessibility tree, as it is when it opens. A surface
    /// kept mapped while it shows nothing (`doc_launcher.md` LA8) leaves the tree, as a hidden
    /// GTK window does: its window leaves the application's children on AT-SPI, and comes back
    /// with its widgets as they are, the next frame publishing them again. Out of the tree, the
    /// surface announces nothing ([`Ui::announce`]). Refused for a surface that is not open.
    pub fn set_accessible(&mut self, id: SurfaceId, accessible: bool) -> Result<(), Error> {
        let actions = self.actions.clone();
        let surface = self
            .get_mut(id)
            .ok_or_else(|| format!("no open surface {id:?}"))?;
        match (surface.a11y.is_some(), accessible) {
            (true, false) => surface.withdraw(),
            (false, true) => {
                let tree = rejoining(&mut surface.ui, f64::from(surface.scale));
                if let Ok(mut initial) = surface.initial.lock() {
                    *initial = Some(tree);
                }
                let (mut a11y, hold) = adapter(id, &surface.initial, &actions);
                a11y.update_window_focus_state(surface.window_focused);
                surface.a11y = Some(a11y);
                surface.hold = hold;
                surface.dirty = true;
            }
            _ => {}
        }
        Ok(())
    }

    /// Moves the surface `id` from `motion.from` to `motion.to`, its widgets with it, one step per
    /// frame callback of the surface: no timer, so a surface the compositor does not show does
    /// not move until it shows it. The first pose is drawn at once, and the motion's time starts
    /// at the surface's next frame callback; at the end the surface keeps `to` and the
    /// application is told through [`Application::settled`]. A motion asked while another is
    /// under way replaces it, from wherever `from` says: [`Shell::pose`] gives the current pose,
    /// so that an interrupted motion does not jump. With reduced motion only the opacity moves,
    /// over `motion.reduced`. The offset moves what is drawn inside the surface, which keeps its
    /// size: leave it room. Refused for a surface that is not open.
    pub fn animate(&mut self, id: SurfaceId, motion: Motion) -> Result<(), Error> {
        let reduced = self.reduced_motion;
        let surface = self
            .get_mut(id)
            .ok_or_else(|| format!("no open surface {id:?}"))?;
        surface.ui.pose = motion.at(Duration::ZERO, reduced);
        surface.dirty = true;
        let ended = motion.ended(Duration::ZERO, reduced);
        surface.motion = (!ended).then(|| Running::new(motion));
        requeue(&mut self.settled, id, ended);
        Ok(())
    }

    /// How the surface `id` is drawn now: [`Pose::REST`] unless a motion moved it.
    pub fn pose(&self, id: SurfaceId) -> Option<Pose> {
        self.ui(id).map(|ui| ui.pose)
    }

    /// Reduced motion, as the application reads it from the session (GNOME's
    /// `enable-animations` off, doc_visual_language.md VL9): every motion, those under way
    /// included from their next frame, then moves only its opacity, over its `reduced` time.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.reduced_motion = reduced;
    }

    /// Whether reduced motion is on: off until [`Shell::set_reduced_motion`] turns it on.
    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    /// The keyboard's effective layout group and the name the compositor's keymap gives it, as
    /// "English (US)": what a surface that takes a password names (doc_lock_and_prompts.md, LP14).
    /// `None` before the compositor sent a keymap, or for a group the keymap names not.
    /// [`Application::layout_changed`] tells when it changes.
    pub fn keyboard_layout(&self) -> Option<(u32, String)> {
        self.layouts.active()
    }

    /// The surface the open menu was opened from, if a menu is open.
    pub fn popup_parent(&self) -> Option<SurfaceId> {
        self.popup.filter(|p| p.menu).map(|p| p.parent)
    }

    /// The outputs the compositor announced, in that order, as they last changed.
    pub fn outputs(&self) -> impl Iterator<Item = &OutputInfo> + '_ {
        self.outputs.iter().map(|(_, info)| info)
    }

    /// Opens `ui` as a layer surface on the output named `output`, as [`OutputInfo::name`]
    /// gives it (`DP-1`), or, for `None`, on the output the compositor picks: cosmic-comp's
    /// and athanor-sulphur's active one. The application may keep several on one output; it is
    /// not told of their output's changes, which their scale follows by itself. It is drawn at
    /// its first configure. An output not announced, or announced without a name, is refused.
    pub fn open_layer(
        &mut self,
        ui: Ui,
        options: LayerOptions,
        output: Option<&str>,
    ) -> Result<SurfaceId, Error> {
        let output = self.output_named(output)?;
        self.open(ui, Role::Layer(options), output.as_ref())
    }

    /// The output announced with the name `output`; `None` for `None`.
    fn output_named(&self, output: Option<&str>) -> Result<Option<wl_output::WlOutput>, Error> {
        let Some(name) = output else {
            return Ok(None);
        };
        let outputs = self.outputs.iter().map(|(o, i)| (o, i.name.as_deref()));
        let output = named(outputs, name).ok_or_else(|| format!("no output named {name:?}"))?;
        Ok(Some(output.clone()))
    }

    /// Opens `ui` in a window, as [`Application::start`] opens one, at any time of the run, with
    /// the application id of [`Role::Window`]. It is drawn at its first configure.
    pub fn open_window(&mut self, ui: Ui, app_id: &str) -> Result<SurfaceId, Error> {
        let app_id = app_id.to_owned();
        self.open(ui, Role::Window { app_id }, None)
    }

    /// Closes the surface `id`, and the popup open from it first; the application is not told
    /// through [`Application::closed`]. A surface of [`Application::output`] closed so is not
    /// asked for again on that output until the output leaves and comes back. Closing a window
    /// does not end the run.
    pub fn close(&mut self, id: SurfaceId) {
        self.solids.close(id);
        if self.surfaces.iter().any(|s| s.id == id) {
            self.remove(id);
            self.closing.push(id);
        }
    }

    /// Asks the compositor to lock the session (ext-session-lock-v1), with the request sent
    /// before it returns. Each output announced, and each one announced while the lock holds,
    /// gets the surface [`Application::lock_surface`] makes for it; the compositor answers with
    /// [`Application::locked`] or [`Application::finished`]. Refused while a lock is asked for or
    /// held, and where the compositor offers no `ext_session_lock_manager_v1`.
    pub fn lock(&mut self) -> Result<(), Error> {
        if self.session_lock.is_some() {
            return Err("the session lock is already asked for or held".into());
        }
        let lock = self
            .session_lock_state
            .lock(&self.qh)
            .map_err(|e| format!("no session lock: {e}"))?;
        self.session_lock = Some(lock);
        self.lock_asked.clear();
        self.lock_keys = None;
        // Sent now, whatever the application does before the loop's next turn, which sends what a
        // full socket left and ends the run on a connection that failed.
        if let Err(error) = self.conn.flush() {
            eprintln!("athanor-sal: the lock's request is not sent yet: {error}");
        }
        Ok(())
    }

    /// Hands every key the compositor sends to a surface of the lock to lock surface `id`, as an
    /// open menu takes them whichever surface has the keyboard (doc_lock_and_prompts.md, LP6 and
    /// D44): the lock's field takes the typing on the output it is shown on, and the compositor
    /// keeps the keyboard where it put it. The keys of no other surface go there. Until it is
    /// called for a lock, and once `id` has closed, they go to the surface the compositor focused.
    pub fn send_lock_keys_to(&mut self, id: SurfaceId) {
        let before = self.lock_keys.replace(id).filter(|&before| before != id);
        if let Some(surface) = before.and_then(|before| self.get_mut(before)) {
            // As when the keyboard leaves it: a trusted field hides its characters.
            surface.dirty |= surface.ui.keyboard_left();
            self.drop_space_holds();
        }
    }

    /// The surface that takes the keys the compositor sends to `id`: the one
    /// [`Shell::send_lock_keys_to`] named while it is open and `id` is a lock surface, else `id`.
    fn keys_of(&self, id: SurfaceId) -> SurfaceId {
        let is_lock = |id: SurfaceId| {
            let surface = self.surfaces.iter().find(|s| s.id == id);
            surface.is_some_and(|s| matches!(s.shown, Shown::Lock(_)))
        };
        let named = self
            .lock_keys
            .filter(|&named| is_lock(named) && is_lock(id));
        named.unwrap_or(id)
    }

    /// Ends the session lock that [`Application::locked`] confirmed, with `unlock_and_destroy`,
    /// and closes the lock surfaces after it, so that the compositor never falls back to a plain
    /// colour on an output in between. Refused without a lock, and for a lock the compositor has
    /// not answered yet, which the protocol forbids withdrawing until then.
    pub fn unlock(&mut self) -> Result<(), Error> {
        match self.session_lock.take() {
            Some(lock) if lock.is_locked() => {
                lock.unlock();
                self.close_lock_surfaces();
                Ok(())
            }
            Some(lock) => {
                self.session_lock = Some(lock);
                Err("the session lock is not answered yet: wait for locked or finished".into())
            }
            None => Err("no session lock to end".into()),
        }
    }

    /// Opens `ui` as the lock surface of `output` under the lock asked for. The compositor
    /// configures it at once, and it is committed only then, with its first buffer, as
    /// ext-session-lock-v1 requires.
    fn open_lock(&mut self, ui: Ui, output: &wl_output::WlOutput) -> Result<SurfaceId, Error> {
        let lock = self.session_lock.as_ref().ok_or("no session lock")?;
        let (wl, fractional) = self.new_surface();
        let surface = lock.create_lock_surface(wl, output, &self.qh);
        let id = self.adopt(ui, Shown::Lock(surface), fractional, None, (true, true))?;
        if let Some(surface) = self.get_mut(id) {
            surface.output = Some(output.clone());
        }
        Ok(id)
    }

    /// Closes every lock surface.
    fn close_lock_surfaces(&mut self) {
        let locks: Vec<SurfaceId> = self
            .surfaces
            .iter()
            .filter(|s| matches!(s.shown, Shown::Lock(_)))
            .map(|s| s.id)
            .collect();
        for id in locks {
            self.close(id);
        }
    }

    /// Opens `ui` as a modal dialog of the window `parent`, as GTK's modal windows: a window of
    /// the parent's application id, its child, modal through `xdg_wm_dialog_v1` when the
    /// compositor offers it. Its root reads as a modal dialog (an alert dialog keeps its role),
    /// its title bar has only Close, and while it is open the parent takes no input: neither the
    /// pointer, nor the keyboard, nor the input method, nor an assistive technology's action.
    /// Escape, its Close button and the compositor's request to close it reach the application
    /// as [`Event::Window`] with [`WindowButton::Close`], which closes the run for any other
    /// window by default ([`Application::close_ends_run`]): the application answers it, at least
    /// with [`Shell::close`]. It closes with its parent. It is drawn at its first configure; a
    /// parent that is not an open window is refused.
    pub fn open_dialog(&mut self, parent: SurfaceId, mut ui: Ui) -> Result<SurfaceId, Error> {
        let Some(Surface {
            shown: Shown::Window(parent_window),
            app_id,
            ..
        }) = self.surfaces.iter().find(|s| s.id == parent)
        else {
            return Err(format!("no window {parent:?} to open a dialog on").into());
        };
        let (parent_window, app_id) = (parent_window.clone(), app_id.clone());
        ui.set_dialog();
        let (wl, fractional) = self.new_surface();
        let window = self.window(wl, &ui, &app_id)?;
        window.set_parent(Some(&parent_window));
        let id = self.adopt(ui, Shown::Window(window), fractional, None, (false, false))?;
        // Made once the surface is taken, so that no refusal leaves it behind its toplevel:
        // the surface destroys it before the toplevel when it closes.
        if let Some(surface) = self.surfaces.iter_mut().find(|s| s.id == id) {
            surface.app_id = app_id;
            if let Shown::Window(window) = &surface.shown {
                surface.modal = self.dialogs.set_modal(window.xdg_toplevel(), &self.qh);
            }
        }
        self.dialogs.opened(id, parent);
        self.drop_space_holds();
        // The parent's menu or tooltip closes, since the parent takes no input, and the
        // pointer's press and hover on it end at the end of the turn.
        if self.popup.is_some_and(|p| p.parent == parent) {
            self.close_popup();
        }
        self.blocking.push(parent);
        Ok(id)
    }

    /// An xdg-toplevel for `ui`, which draws its own title bar, as GTK does, so that assistive
    /// technologies find the title and the window's buttons in its tree; a compositor that
    /// insists on drawing them says so in the first configure.
    fn window(&self, wl: wl_surface::WlSurface, ui: &Ui, app_id: &str) -> Result<Window, Error> {
        let xdg_shell = self
            .xdg_shell
            .as_ref()
            .ok_or("the compositor does not offer xdg_wm_base")?;
        let window = xdg_shell.create_window(wl, WindowDecorations::RequestClient, &self.qh);
        window.set_title(ui.title.as_str());
        window.set_app_id(app_id);
        Ok(window)
    }

    fn get_mut(&mut self, id: SurfaceId) -> Option<&mut Surface> {
        self.surfaces.iter_mut().find(|s| s.id == id)
    }

    /// [`Shell::get_mut`], to find in its widgets one the driver remembers by its node.
    fn caught_up(&mut self, id: SurfaceId) -> Option<&mut Surface> {
        let surface = self.get_mut(id)?;
        surface.catch_up();
        Some(surface)
    }

    fn find(&mut self, wl: &wl_surface::WlSurface) -> Option<&mut Surface> {
        self.surfaces.iter_mut().find(|s| s.wl_surface() == wl)
    }

    /// Opens `ui` as a menu in a popup of the surface `parent`, on `side` of its widget `anchor`,
    /// and closes the popup open before: one is open at a time, as GTK's popovers, so `parent`
    /// is a window or a layer surface, never a popup. A menu that replaces one of `parent` which
    /// grabbed the input takes its place in the same popup, with its [`SurfaceId`] and its grab.
    /// A refused request leaves the open popup open. The menu takes the pointer and the keyboard,
    /// and its first item the focus; while it is open, `anchor` reads as expanded if it has a
    /// popup ([`Ui::set_has_popup`]). It closes at Escape, at a press outside it, when the
    /// compositor dismisses it or at [`Shell::close_popup`], and the focus then returns to
    /// `anchor`. It is drawn at its first configure.
    pub fn open_popup(
        &mut self,
        parent: SurfaceId,
        anchor: WidgetId,
        ui: Ui,
        side: Side,
    ) -> Result<SurfaceId, Error> {
        let held = self
            .popup
            .filter(|open| open.grabs)
            .map(|open| open.surface);
        let asks = self.seat.is_some() && self.grab.serial().is_some();
        let id = self.show_popup(parent, anchor, None, ui, side, true)?;
        if let Some(open) = &mut self.popup {
            open.grabs = asks || held == Some(id);
        }
        Ok(id)
    }

    /// Ends the run with `error`, which [`run`] returns once the turn is over.
    pub fn fail(&mut self, error: Error) {
        self.failure.get_or_insert(error);
        self.exit = true;
    }

    /// Ends the run once the turn is over, and [`run`] returns `Ok`.
    pub fn quit(&mut self) {
        self.exit = true;
    }

    /// Closes the popup open, a menu or a tooltip, if any.
    pub fn close_popup(&mut self) {
        if let Some(open) = self.popup {
            self.remove(open.surface);
        }
    }

    /// Opens a menu, or a tooltip, which takes neither the input nor the focus and keeps
    /// [`TOOLTIP_PADDING`] away from its widget. A menu opened `at` a point of the parent is
    /// placed against that point, not its widget's bounds.
    fn show_popup(
        &mut self,
        parent: SurfaceId,
        anchor: WidgetId,
        at: Option<(f32, f32)>,
        mut ui: Ui,
        side: Side,
        menu: bool,
    ) -> Result<SurfaceId, Error> {
        // The widget of the open menu, which this one may replace, is looked for below.
        self.caught_up(parent);
        // Everything that can refuse the request is checked before the open popup closes: a
        // refused request leaves it open.
        let xdg_shell = self.xdg_shell.as_ref().ok_or(NO_XDG_SHELL)?;
        let from = self
            .surfaces
            .iter()
            .find(|s| s.id == parent)
            .ok_or_else(|| format!("no open surface {parent:?}"))?;
        if matches!(from.shown, Shown::Popup(_)) {
            return Err(format!("no popup of the popup {parent:?}: one is open at a time").into());
        }
        // ext-session-lock-v1 gives a lock surface no popup, and the compositor shows nothing
        // else while locked.
        if matches!(from.shown, Shown::Lock(_)) {
            return Err(format!("no popup of the lock surface {parent:?}").into());
        }
        if self.dialogs.blocked(parent) {
            return Err(format!("no popup of {parent:?}: a dialog blocks it").into());
        }
        if !from.ui.contains(anchor) {
            return Err(format!("no widget {anchor:?} on {parent:?}").into());
        }
        let r = at.map_or(from.ui.widget(anchor).rect, |(x, y)| Rect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        });
        // A menu opened again from its widget is most often the same one, drawn again.
        let reopened = self.popup.filter(|open| {
            open.menu && open.parent == parent && open.anchor_in(&from.ui) == Some(anchor)
        });
        let again = reopened.filter(|_| menu && at.is_none());
        if let Some(old) = again.and_then(|open| self.ui(open.surface)) {
            ui.carry_menu(old);
        }
        layout(&mut ui, 1.0)?;
        let (w, h) = logical_size(&ui);
        let positioner = XdgPositioner::new(xdg_shell)?;
        // A menu replaced by another from the same button gives the button the focus back only
        // to open again: its ring stays hidden when no key showed one, with no focus on the
        // surface or a quiet one on the button (AX8, #2128). A ring a key showed stays shown.
        let ringless = match from.ui.focus() {
            None => true,
            Some(focus) => focus == anchor && from.ui.quiet_focus == Some(anchor),
        };
        let reopened_quietly = ringless && reopened.is_some();
        // A menu that grabbed the input keeps its popup and takes the new widgets: the grab goes
        // with the popup, and a menu rebuilt once the click is over has no press to grab with
        // again (#2169). xdg_popup.reposition is for a mapped popup, one drawn.
        // shortcut: a compositor whose xdg_wm_base is older than version 3 cannot move a popup:
        // the menu opens anew there, and grabs only while an input is under way. Drop the check
        // when none is that old.
        let kept = self.popup.filter(|open| {
            let movable = |s: &Surface| match &s.shown {
                Shown::Popup(popup) => {
                    s.id == open.surface && s.drawn && popup.xdg_popup().version() >= 3
                }
                _ => false,
            };
            menu && open.grabs && open.parent == parent && self.surfaces.iter().any(movable)
        });
        match kept {
            Some(open) => {
                self.popup = None;
                if let Some(from) = self.get_mut(parent) {
                    open.closed(&mut from.ui);
                }
            }
            None => self.close_popup(),
        }
        if reopened_quietly {
            // An anchor that takes no focus, as a bar's line, got none back: nothing to hide.
            if let Some(from) = self
                .get_mut(parent)
                .filter(|s| s.ui.focus() == Some(anchor))
            {
                from.ui.focus_quietly(anchor);
            }
        }
        positioner.set_size(w as i32, h as i32);
        // The widget's bounds in whole pixels of its surface, grown for a tooltip.
        let pad = if menu { 0.0 } else { TOOLTIP_PADDING };
        let (x, y) = ((r.x - pad).floor(), (r.y - pad).floor());
        let (right, bottom) = ((r.x + r.w + pad).ceil(), (r.y + r.h + pad).ceil());
        positioner.set_anchor_rect(
            x as i32,
            y as i32,
            ((right - x) as i32).max(1),
            ((bottom - y) as i32).max(1),
        );
        // A menu also slides along its axis, so that one as high as the output stays on it.
        let along_x = ConstraintAdjustment::FlipY
            | ConstraintAdjustment::SlideX
            | if menu {
                ConstraintAdjustment::SlideY
            } else {
                ConstraintAdjustment::empty()
            };
        let along_y = ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideY;
        let (edge, gravity, adjust) = match side {
            Side::Top => (Edge::Top, Gravity::Top, along_x),
            Side::Bottom => (Edge::Bottom, Gravity::Bottom, along_x),
            Side::Left => (Edge::Left, Gravity::Left, along_y),
            Side::Right => (Edge::Right, Gravity::Right, along_y),
        };
        positioner.set_anchor(edge);
        positioner.set_gravity(gravity);
        positioner.set_constraint_adjustment(adjust);
        let new = match kept {
            Some(_) => None,
            None => Some(self.new_popup(parent, &positioner, menu)?),
        };
        let id = kept.map_or(SurfaceId(self.next), |open| open.surface);
        let from = self
            .get_mut(parent)
            .ok_or_else(|| format!("no open surface {parent:?}"))?;
        if let Some(arrow) = ui.arrow.as_mut() {
            arrow.side = Some(side);
        }
        let open = OpenPopup::opened(parent, anchor, id, &mut from.ui, &mut ui, menu);
        from.dirty = true;
        // A menu a click opens shows no ring on its focus, one a key opens does (AX8's
        // `:focus-visible`, #2008).
        if menu && self.grab.by_pointer() {
            if let Some(focus) = ui.focus() {
                ui.focus_quietly(focus);
            }
        }
        let shown = match new {
            Some((popup, fractional)) => {
                // A tooltip takes no pointer: it never stands between the pointer and its widget.
                let input = (!menu).then(Vec::new);
                self.adopt(ui, Shown::Popup(popup), fractional, input, (false, false))
            }
            None => self.refill(id, ui, &positioner),
        };
        match shown {
            Ok(id) => {
                self.popup = Some(open);
                // A menu takes the keys: a Space held elsewhere activates nothing at its release.
                if menu {
                    self.drop_space_holds();
                }
                Ok(id)
            }
            Err(error) => {
                if let Some(from) = self.get_mut(parent) {
                    open.closed(&mut from.ui);
                }
                Err(error)
            }
        }
    }

    /// Puts `ui` in the open popup `id` in place of its widgets, and asks the compositor to
    /// place it by `positioner`: the popup stays, with its grab and its accessible window. It
    /// draws the new widgets once the compositor has answered with its place.
    fn refill(
        &mut self,
        id: SurfaceId,
        mut ui: Ui,
        positioner: &XdgPositioner,
    ) -> Result<SurfaceId, Error> {
        let surface = self
            .get_mut(id)
            .ok_or_else(|| format!("no open surface {id:?}"))?;
        let Shown::Popup(popup) = &surface.shown else {
            return Err(format!("{id:?} is no popup").into());
        };
        popup.reposition(positioner, 0);
        surface.size = logical_size(&ui);
        ui.carry_offer(&surface.ui);
        surface.ui = ui;
        // Which menu this one goes on from, if any, was decided before: `Ui::carry_menu`.
        surface.before = None;
        surface.motion = None;
        surface.configured = false;
        Ok(id)
    }

    /// A new popup of the surface `parent`, placed by `positioner`, with its fractional scale. A
    /// menu grabs the input, when one is under way.
    fn new_popup(
        &self,
        parent: SurfaceId,
        positioner: &XdgPositioner,
        menu: bool,
    ) -> Result<(Popup, Option<(WpFractionalScaleV1, WpViewport)>), Error> {
        let xdg_shell = self.xdg_shell.as_ref().ok_or(NO_XDG_SHELL)?;
        let from = self
            .surfaces
            .iter()
            .find(|s| s.id == parent)
            .ok_or_else(|| format!("no open surface {parent:?}"))?;
        let (wl, fractional) = self.new_surface();
        let of = match &from.shown {
            Shown::Window(window) => Some(window.xdg_surface()),
            _ => None,
        };
        let popup = Popup::from_surface(of, positioner, &self.qh, wl, xdg_shell)?;
        if let Shown::Layer(layer) = &from.shown {
            layer.get_popup(popup.xdg_popup());
        }
        // A menu grabs the input with the press or the key that opened it, before its first
        // commit: the compositor then dismisses it at a press in another client. A menu opened
        // with no input under way, as by an assistive technology, grabs nothing.
        if menu {
            if let (Some(seat), Some(serial)) = (&self.seat, self.grab.serial()) {
                popup.xdg_popup().grab(seat, serial);
            }
        }
        Ok((popup, fractional))
    }

    /// A new wl_surface, with its fractional scale and viewport when the compositor offers both.
    fn new_surface(
        &self,
    ) -> (
        wl_surface::WlSurface,
        Option<(WpFractionalScaleV1, WpViewport)>,
    ) {
        let qh = &self.qh;
        let wl = self.compositor.create_surface(qh);
        // Fractional scale needs the viewport, which maps the buffer onto the logical size.
        let fractional = match (&self.fractional_scale, &self.viewporter) {
            (Some(scale), Some(viewporter)) => Some((
                scale.get_fractional_scale(&wl, qh, Scaling),
                viewporter.get_viewport(&wl, qh, Scaling),
            )),
            _ => None,
        };
        (wl, fractional)
    }

    /// Opens `ui` as `role`, on `output` for a layer surface. It is drawn at its first configure.
    fn open(
        &mut self,
        ui: Ui,
        role: Role,
        output: Option<&wl_output::WlOutput>,
    ) -> Result<SurfaceId, Error> {
        let (wl, fractional) = self.new_surface();
        let qh = &self.qh;
        let mut input_region = None;
        let mut stretch = (false, false);
        let mut placed = None;
        let mut window_app_id = String::new();
        let shown = match role {
            Role::Window { app_id } => {
                let window = self.window(wl, &ui, &app_id)?;
                window_app_id = app_id;
                Shown::Window(window)
            }
            Role::Layer(options) => {
                let layer_shell = require_layer_shell(self.layer_shell.as_ref())?;
                let surface = layer_shell.create_layer_surface(
                    qh,
                    wl,
                    options.layer,
                    Some(options.namespace.clone()),
                    output,
                );
                placed = Some((options.layer, options.namespace));
                surface.set_anchor(options.anchor);
                let [top, right, bottom, left] = options.margin;
                surface.set_margin(top, right, bottom, left);
                surface.set_exclusive_zone(options.exclusive_zone);
                surface.set_keyboard_interactivity(options.keyboard);
                input_region = options.input_region;
                stretch = stretched(options.anchor);
                Shown::Layer(surface)
            }
        };
        let id = self.adopt(ui, shown, fractional, input_region, stretch)?;
        if let Some(surface) = self.get_mut(id) {
            surface.layer = placed;
            surface.output = output.cloned();
            surface.app_id = window_app_id;
        }
        Ok(id)
    }

    /// Takes a surface just given its role: its renderer, its accessibility adapter, its size and
    /// input region, then its first commit.
    fn adopt(
        &mut self,
        mut ui: Ui,
        shown: Shown,
        fractional: Option<(WpFractionalScaleV1, WpViewport)>,
        input_region: Option<Vec<Rect>>,
        stretch: (bool, bool),
    ) -> Result<SurfaceId, Error> {
        let id = SurfaceId(self.next);
        // ponytail: a popup draws on vello_cpu: a wgpu device of its own would cost every tooltip
        // and menu a new instance, adapter, device and renderer in the event loop. Sharing the
        // window's needs `Gpu` split into one device and a surface per wl_surface.
        // A lock surface too: a present wgpu drops leaves a commit without a buffer, which
        // ext-session-lock-v1 makes a protocol error.
        #[cfg(feature = "gpu")]
        let gpu = if self.gpu && !matches!(shown, Shown::Popup(_) | Shown::Lock(_)) {
            // SAFETY: the surface owns the wgpu surface and drops it before its wl_surface, by
            // the order of Surface's fields.
            #[allow(unsafe_code)]
            let gpu = unsafe { Gpu::new(&self.conn, shown.wl_surface()) }
                .map_err(|e| format!("{RENDERER}=gpu: {e}"))?;
            eprintln!("athanor-sal: vello_gpu on {}", gpu.adapter);
            Some(gpu)
        } else {
            None
        };
        // The first tree comes from the last update drawn.
        let initial = Arc::new(Mutex::new(Some(tree_update(&ui, 1.0))));
        let (a11y, hold) = adapter(id, &initial, &self.actions);
        let a11y = Some(a11y);
        // A layer surface asks for its widgets' size before the first configure.
        let size = match &shown {
            Shown::Layer(surface) => {
                layout(&mut ui, 1.0)?;
                let size = requested(logical_size(&ui), stretch);
                surface.set_size(size.0, size.1);
                size
            }
            Shown::Popup(_) => logical_size(&ui),
            // A lock surface takes the size of its configure.
            Shown::Lock(_) => (0, 0),
            // A window gives its widgets' size as its minimum before the first configure, as
            // GTK does: a compositor that suggests a smaller first size, as cosmic-comp does on
            // a small output, would otherwise place the window for a width it never takes.
            Shown::Window(window) => {
                layout(&mut ui, 1.0)?;
                let size = logical_size(&ui);
                window.set_min_size(Some(size));
                window.set_max_size(max_size(&ui, size));
                size
            }
        };
        self.next += 1;
        self.surfaces.push(Surface {
            #[cfg(feature = "gpu")]
            gpu,
            id,
            fractional,
            shown,
            ui,
            a11y,
            initial,
            hold,
            window_focused: false,
            scale: 1.0,
            size,
            stretch,
            fill: (0.0, 0.0),
            span: (0.0, 0.0),
            layer: None,
            output: None,
            configured: false,
            drawn: false,
            report: false,
            frame_pending: false,
            frames: Frames::default(),
            redraw: false,
            dirty: false,
            unseen: false,
            before: None,
            paste: None,
            motion: None,
            app_id: String::new(),
            modal: None,
            export: None,
            import: None,
        });
        if input_region.is_some() {
            self.set_input_region(id, input_region.as_deref())?;
        }
        // A lock surface is committed only after its first configure, with a buffer.
        let first_commit = self
            .get_mut(id)
            .filter(|surface| !matches!(surface.shown, Shown::Lock(_)));
        if let Some(surface) = first_commit {
            surface.wl_surface().commit();
        }
        Ok(id)
    }

    /// Closes the surface `id`, and the popup open from it first. Closing a menu returns the focus
    /// to its widget.
    fn remove(&mut self, id: SurfaceId) {
        // The dialogs open on it close with it, first, and the application ends what they held.
        let open: Vec<SurfaceId> = self.surfaces.iter().map(|s| s.id).collect();
        for surface in self.dialogs.close(id, &open) {
            if let Some(popup) = self
                .popup
                .filter(|p| p.surface == surface || p.parent == surface)
            {
                self.popup = None;
                self.surfaces.retain(|s| s.id != popup.surface);
                self.closed_popups.push(popup);
                if let Some(from) = self.caught_up(popup.parent) {
                    popup.closed(&mut from.ui);
                    from.dirty = true;
                }
            }
            self.surfaces.retain(|s| s.id != surface);
            if surface != id {
                self.closing.push(surface);
            }
        }
    }

    /// Draws the surfaces whose widgets changed, and publishes the tree of those whose change
    /// shows only in it ([`Shell::ui_unseen_mut`]).
    fn draw_dirty(&mut self) -> Result<(), Error> {
        for surface in &mut self.surfaces {
            if !surface.dirty && std::mem::take(&mut surface.unseen) {
                // Before the first frame there is no tree yet: that frame publishes it.
                if surface.drawn {
                    surface.publish_tree();
                }
            }
            if surface.dirty {
                let (first, was_pending) = (!surface.drawn, surface.frame_pending);
                surface.draw(&self.shm, &self.qh)?;
                let after = (surface.drawn, surface.frame_pending);
                if reported(first, surface.report, was_pending, after) {
                    surface.report = false;
                    self.first_frames.push(surface.id);
                }
            }
        }
        Ok(())
    }
}

/// The pointer moved to (`x`, `y`) on `ui`: the event it raises, and whether the surface must
/// be drawn again, for an event, the hovered widget changing, a field's selection or a dragged
/// output following the pointer.
fn moved(ui: &mut Ui, x: f32, y: f32) -> (Option<Event>, bool) {
    let (before, selecting) = (ui.hovered(), ui.selecting());
    let event = ui.pointer_motion(x, y);
    let redraw = event.is_some() || ui.hovered() != before || selecting || ui.dragging_output();
    (event, redraw)
}

/// The height a drop-down's menu may take, in logical pixels: that of `output`, the output of
/// the drop-down's surface; when it is not known, as for a window or a layer surface the
/// compositor placed, that of the shortest of `outputs`, which the menu fits on whichever it
/// opens on; and without any, the surface's own height `own`. Heights of 0 are not known ones.
fn menu_max_height(output: Option<f32>, outputs: &[f32], own: u32) -> Option<f32> {
    let known = |h: &f32| *h > 0.0;
    output
        .filter(known)
        .or_else(|| outputs.iter().copied().filter(known).reduce(f32::min))
        .or_else(|| (own > 0).then_some(own as f32))
}

/// Takes `output` out of `outputs`: its info, once, for [`Application::output_left`].
fn withdraw<O: PartialEq, I>(outputs: &mut Vec<(O, I)>, output: &O) -> Option<I> {
    let at = outputs.iter().position(|(o, _)| o == output)?;
    Some(outputs.remove(at).1)
}

/// Calls `lost` on the surface `next` finds in `state` until it finds none, so that one `lost`
/// closed along the way is not lost after: `lost` closes the surface it is given.
fn lose_each<T, S>(state: &mut T, next: impl Fn(&T) -> Option<S>, mut lost: impl FnMut(&mut T, S)) {
    while let Some(surface) = next(state) {
        lost(state, surface);
    }
}

/// Whether a draw reports its surface through [`Application::drawn`]: its first frame since its
/// first configure, `drawn` after it, or, while [`Shell::report_next_frame`] asked to `report`,
/// a frame it committed: none was pending before, and one is after. A draw while a frame is
/// pending only lays out; the frame callback marks the surface for the draw that commits.
fn reported(first: bool, report: bool, was_pending: bool, after: (bool, bool)) -> bool {
    let (drawn, pending) = after;
    (first && drawn) || (report && !was_pending && pending)
}

/// Calls `call` on each of `surfaces` that `open` finds open in `state` when its turn comes, so
/// that one closed before, or by an earlier `call`, is skipped.
fn each_open<T, S: Copy>(
    state: &mut T,
    surfaces: Vec<S>,
    open: impl Fn(&T, S) -> bool,
    mut call: impl FnMut(&mut T, S),
) {
    for surface in surfaces {
        if open(state, surface) {
            call(state, surface);
        }
    }
}

/// One turn of `event_loop`, then, if the compositor ended `conn`, an error, after `grace` when it
/// closed the socket, so that the process exits and its unit's `Restart=` applies (#1129).
/// calloop-wayland-source returns an end of file, but only logs a protocol error, and the dead
/// socket then wakes the loop at every turn with nothing to dispatch. The error names the protocol error's code and object, and its
/// message where the backend keeps one: libwayland's keeps none. Every caller of [`run`] logs it
/// before it exits.
fn dispatch<D>(
    event_loop: &mut EventLoop<'static, D>,
    conn: &Connection,
    timeout: Option<Duration>,
    grace: Duration,
    data: &mut D,
) -> Result<(), Error> {
    let turn = event_loop.dispatch(timeout, data);
    if let Some(error) = conn.backend().last_error() {
        // A compositor gone ends the session, whose stop sends this client systemd's SIGTERM, a
        // clean stop, once the units ordered after it have stopped. A protocol error leaves the
        // compositor running, and the client exits at once, for its unit to restart it.
        if matches!(error, WaylandError::Io(_)) {
            std::thread::sleep(grace);
        }
        return Err(format!("the compositor ended the Wayland connection: {error}").into());
    }
    Ok(turn?)
}

/// How long a client outlives a compositor that closed its connection (#2020). The session stops
/// with the compositor, and systemd's SIGTERM reaches the client within this time once the units
/// ordered after it, the applications that may still save their work (doc_session.md SN4, SN5),
/// have stopped. A compositor that is gone without the session stopping sends none, and the
/// client's unit fails at the end of it. Two limits, each for a case no session reaches in its
/// ordinary course. A guard whose compositor goes before it is ready, which only a session's end
/// brings, is ended first by its unit's shorter start timeout: athanor-lock's is 15 s, a failure
/// as before. A compositor that stays and closes a client's socket without a protocol error, which
/// no code of Sulphur's does, restarts that client only at the end of the grace: the lock's screen
/// stays dark and locked for that time.
const SESSION_STOP_GRACE: Duration = Duration::from_secs(30);

/// How long the loop waits for an event: not at all while a surface is queued `pending` for the
/// next turn, which no event is coming to wake, and until one arrives otherwise.
fn wait(pending: bool) -> Option<std::time::Duration> {
    pending.then_some(std::time::Duration::ZERO)
}

/// Calls `call` on each of the `settled` surfaces that is `at_rest` and that `queued` does not
/// find queued anew in `state` when its turn comes: one that an earlier `call` of this batch
/// moved again is reported on the turn it is queued for, not twice.
fn settle_each<T>(
    state: &mut T,
    settled: Vec<SurfaceId>,
    queued: impl Fn(&T) -> &[SurfaceId],
    at_rest: impl Fn(&T, SurfaceId) -> bool,
    call: impl FnMut(&mut T, SurfaceId),
) {
    each_open(
        state,
        settled,
        |state, surface| !queued(state).contains(&surface) && at_rest(state, surface),
        call,
    );
}

/// The output named `name` among `outputs` and their names.
fn named<'a, O: 'a>(
    outputs: impl IntoIterator<Item = (&'a O, Option<&'a str>)>,
    name: &str,
) -> Option<&'a O> {
    outputs
        .into_iter()
        .find(|(_, n)| *n == Some(name))
        .map(|(output, _)| output)
}

/// The layer `set_layer` sends to move a layer surface `placed` on a layer, with a namespace, to
/// `options`'s, if the layer changes, on a layer shell of `version`. Refused for another
/// namespace, which `get_layer_surface` fixes, and for another layer before version 2, which
/// added `set_layer`.
fn layer_change(
    placed: &(Layer, String),
    options: &LayerOptions,
    version: u32,
) -> Result<Option<Layer>, Error> {
    let (layer, namespace) = placed;
    if options.namespace != *namespace {
        return Err(format!(
            "a layer surface keeps the namespace it opened with, {namespace:?}, not {:?}: \
             close it and open another",
            options.namespace
        )
        .into());
    }
    if options.layer == *layer {
        return Ok(None);
    }
    if version < 2 {
        return Err(format!(
            "zwlr_layer_shell_v1 version {version} cannot move a layer surface to {:?}: close it \
             and open another",
            options.layer
        )
        .into());
    }
    Ok(Some(options.layer))
}

/// Lays `ui` out at `scale` with the minimum size `min`. Refused when it cannot be laid out,
/// with the minimum size `ui` had and the geometry it lays out to.
fn layout_at_min(ui: &mut Ui, scale: f32, min: (f32, f32)) -> Result<(), Error> {
    let was = (ui.min_width, ui.min_height);
    (ui.min_width, ui.min_height) = min;
    match layout(ui, scale) {
        Ok(_) => Ok(()),
        Err(error) => {
            put_back(ui, was);
            Err(error)
        }
    }
}

/// Gives `ui` the minimum size `min` again, and the geometry it lays out to: none of a refused
/// layout's stays.
fn put_back(ui: &mut Ui, min: (f32, f32)) {
    (ui.min_width, ui.min_height) = min;
    ui.layout();
}

/// Whether a layer surface anchored at `anchor` spans its output's width, and its height.
fn stretched(anchor: Anchor) -> (bool, bool) {
    (
        anchor.contains(Anchor::LEFT | Anchor::RIGHT),
        anchor.contains(Anchor::TOP | Anchor::BOTTOM),
    )
}

/// A layer surface's widgets' minimum size `min`, with the length configured along each axis it
/// stretches, `span` ([`Surface::span`]), in its place: along such an axis the surface takes the
/// length configured, whatever minimum its widgets have. An axis of `span` at 0, not stretched or
/// not configured yet, keeps `min`.
fn spanned(min: (f32, f32), span: (f32, f32)) -> (f32, f32) {
    let axis = |min: f32, span: f32| if span > 0.0 { span } else { min };
    (axis(min.0, span.0), axis(min.1, span.1))
}

/// A layer surface's [`Surface::span`] after a configure of `new_size`, with `stretch` the axes
/// it stretches: along a stretched axis the length configured, or the one it had for a configure
/// of 0, which leaves the length to the surface; along any other 0. [`Shell::set_layer`] passes
/// a size of 0, which keeps the length of an axis still stretched and drops that of one no
/// longer stretched.
fn span_after(span: (f32, f32), stretch: (bool, bool), new_size: (u32, u32)) -> (f32, f32) {
    let axis = |span: f32, stretch: bool, new: u32| match (stretch, new) {
        (false, _) => 0.0,
        (true, 0) => span,
        (true, new) => new as f32,
    };
    (
        axis(span.0, stretch.0, new_size.0),
        axis(span.1, stretch.1, new_size.1),
    )
}

/// The size a layer surface asks for: its widgets' `size`, and 0 along a `stretch`ed axis,
/// which the compositor then sizes.
fn requested(size: (u32, u32), stretch: (bool, bool)) -> (u32, u32) {
    (
        if stretch.0 { 0 } else { size.0 },
        if stretch.1 { 0 } else { size.1 },
    )
}

/// The maximum size of a window whose widgets take `size`: that size when the window is not
/// resizable, as GTK sets a fixed window's on Wayland, and none otherwise.
fn max_size(ui: &Ui, size: (u32, u32)) -> Option<(u32, u32)> {
    (!ui.resizable).then_some(size)
}

/// The widgets' size in whole logical pixels, never empty.
fn logical_size(ui: &Ui) -> (u32, u32) {
    whole(ui.size())
}

/// The widgets' size without the size configured ([`Ui::sized_by_compositor`]), in whole
/// logical pixels, never empty: a window's minimum.
fn natural_size(ui: &Ui) -> (u32, u32) {
    whole(ui.natural)
}

/// `(w, h)` rounded up to whole logical pixels, never empty.
fn whole((w, h): (f32, f32)) -> (u32, u32) {
    ((w.ceil() as u32).max(1), (h.ceil() as u32).max(1))
}

/// The size a window fills after a configure of `new_size`, and the [`Event::Resized`] that
/// tells its application when that size is not the one it filled, `was`. It is `new_size`,
/// bounded to what the renderer accepts at `scale` ([`largest_logical`] along an axis, then
/// [`within_pixel_ceiling`] for the frame), and then never less than its widgets' size: where the
/// widgets' size exceeds the bound, it wins. Along an axis the compositor leaves to the window (a
/// configure of 0) the size is the one it has, `was`, and its widgets' size before it has one.
/// Never 0. It is for a resizable window that takes the size
/// configured ([`Ui::sized_by_compositor`]); 0 on both for any other, which hears nothing.
fn fill(
    ui: &Ui,
    was: (f32, f32),
    new_size: (Option<std::num::NonZeroU32>, Option<std::num::NonZeroU32>),
    scale: f32,
) -> ((f32, f32), Option<Event>) {
    if !(ui.sized_by_compositor && ui.resizable) {
        return ((0.0, 0.0), None);
    }
    let (min_w, min_h) = natural_size(ui);
    let max = largest_logical(scale);
    let axis =
        |n: Option<std::num::NonZeroU32>, was: f32| n.map_or(was as u32, |n| n.get()).min(max);
    let (width, height) =
        within_pixel_ceiling((axis(new_size.0, was.0), axis(new_size.1, was.1)), scale);
    let (width, height) = (width.max(min_w), height.max(min_h));
    let fill = (width as f32, height as f32);
    (
        fill,
        (fill != was).then_some(Event::Resized { width, height }),
    )
}

/// The largest logical size along an axis whose physical size at `scale` the renderer accepts:
/// `render::physical` counts in 16 bits.
fn largest_logical(scale: f32) -> u32 {
    // `physical` at the largest 16-bit size: 65535 * 120 + 59, in 120ths of a pixel.
    const LARGEST: u64 = 7_864_259;
    let scale120 = ((scale * 120.0).round() as u64).max(1);
    LARGEST
        .checked_div(scale120)
        .and_then(|n| u32::try_from(n).ok())
        .map_or(u32::MAX, |n| n.max(1))
}

/// The most physical pixels a frame has: 2^26, 256 MB at 4 bytes a pixel, and an 8K square fits.
const PIXEL_CEILING: u64 = 1 << 26;

/// `(w, h)` logical pixels, scaled down, keeping their proportions, to the largest size whose
/// frame at `scale` has at most [`PIXEL_CEILING`] physical pixels, and unchanged when it has
/// that many or fewer. Integer arithmetic in the scale's 120ths, as [`crate::render::physical`]:
/// a side of `n` logical pixels is `(n * scale120 + 60) / 120` physical ones, rounded down. A
/// size over the ceiling is shrunk so that the product of its sides in 120ths, rounding included,
/// is under `PIXEL_CEILING * 120^2`. Sizes are at most [`largest_logical`] along an axis, so no
/// product overflows.
fn within_pixel_ceiling((w, h): (u32, u32), scale: f32) -> (u32, u32) {
    let scale120 = ((scale * 120.0).round() as u64).max(1);
    let side = |n: u32| u64::from(n).saturating_mul(scale120).saturating_add(60);
    let (sw, sh) = (side(w), side(h));
    if (sw / 120).saturating_mul(sh / 120) <= PIXEL_CEILING {
        return (w, h);
    }
    let area = sw.saturating_mul(sh);
    // The geometric mean of the sides, rounded up so the product stays under the ceiling, brought
    // to `sqrt(PIXEL_CEILING)` physical pixels (in 120ths); a side keeps its share of it.
    let mean = area.isqrt().saturating_add(1);
    let target = PIXEL_CEILING.isqrt().saturating_mul(120);
    let shrink = |s: u64| {
        let n = s
            .saturating_mul(target)
            .checked_div(mean)
            .unwrap_or(0)
            .saturating_sub(60);
        u32::try_from(n.checked_div(scale120).unwrap_or(0)).map_or(u32::MAX, |n| n.max(1))
    };
    (shrink(sw), shrink(sh))
}

/// [`fill`] for a configure of a window drawn at `scale`: the size is clamped to the widgets'
/// size as it is after a layout at that size, so that a title bar added by this configure, or a
/// height that follows the width, is in the minimum the size reported is clamped to.
fn settle(
    ui: &mut Ui,
    scale: f32,
    was: (f32, f32),
    new_size: (Option<std::num::NonZeroU32>, Option<std::num::NonZeroU32>),
) -> ((f32, f32), Option<Event>) {
    let (mut size, mut event) = fill(ui, was, new_size, scale);
    // The minimum moves with the width and settles within a few layouts; a layout that fails
    // fails again at the draw, which ends the run through `fail`. A size that has not settled
    // after the last layout is not adopted: the size reported is always one that was laid out.
    for round in 0..4 {
        ui.configured = filled(ui, size);
        if layout(ui, scale).is_err() {
            break;
        }
        let (next, next_event) = fill(ui, was, new_size, scale);
        if next == size || round == 3 {
            break;
        }
        (size, event) = (next, next_event);
    }
    (size, event)
}

/// [`settle`] for a window whose scale changed to `scale`: the size it fills, `was`, bounded
/// again to what the renderer accepts at the new scale. A window that fills nothing, as one not
/// configured yet, stays so and tells its application nothing.
fn resettle(ui: &mut Ui, scale: f32, was: (f32, f32)) -> ((f32, f32), Option<Event>) {
    if was == (0.0, 0.0) {
        return (was, None);
    }
    let axis = |n: f32| std::num::NonZeroU32::new(n as u32);
    settle(ui, scale, was, (axis(was.0), axis(was.1)))
}

/// The size `ui` fills of `fill`, the size its window was last configured: `fill` while it takes
/// the size configured and is resizable, nothing once it no longer does.
fn filled(ui: &Ui, fill: (f32, f32)) -> (f32, f32) {
    if ui.sized_by_compositor && ui.resizable {
        fill
    } else {
        (0.0, 0.0)
    }
}

enum Shown {
    Window(Window),
    Layer(LayerSurface),
    Popup(Popup),
    /// Dropped, it destroys its role, then its wl_surface.
    Lock(SessionLockSurface),
}

impl Shown {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Shown::Window(window) => window.wl_surface(),
            Shown::Layer(surface) => surface.wl_surface(),
            Shown::Popup(popup) => popup.wl_surface(),
            Shown::Lock(surface) => surface.wl_surface(),
        }
    }
}

/// A tooltip's widgets: its text in `parent`'s text and background colours swapped, as
/// libadwaita's tooltips, with libadwaita's 6 pixels of padding.
fn tooltip_ui(parent: &Ui, text: &str) -> Ui {
    let t = &parent.theme;
    let theme = Theme {
        background: t.text,
        text: t.background,
        margin: 6.0,
        ..t.clone()
    };
    let mut ui = Ui::new(text, theme, parent.rtl);
    ui.add(Ui::ROOT, Kind::Tooltip(text.to_owned()));
    ui
}

struct Surface {
    /// Drawing through wgpu when [`RENDERER`] asks for it; first, so that it drops before the
    /// wl_surface it draws on.
    #[cfg(feature = "gpu")]
    gpu: Option<Gpu>,
    id: SurfaceId,
    /// wp_fractional_scale_v1 and the viewport it draws through, when the compositor offers both.
    fractional: Option<(WpFractionalScaleV1, WpViewport)>,
    shown: Shown,
    ui: Ui,
    /// The surface's window on the accessibility bus; `None` while [`Shell::set_accessible`]
    /// keeps it out of the tree.
    a11y: Option<accesskit_unix::Adapter>,
    /// The tree the adapter activates with; `None` once the surface left the tree.
    initial: Arc<Mutex<Option<TreeUpdate>>>,
    /// Whether the adapter activated, which an announcement waits for.
    hold: Hold,
    /// The adapter's window is the focused one, which a new adapter takes over.
    window_focused: bool,
    /// Physical pixels per logical pixel: the preferred fractional scale, else wl_surface's
    /// integer one.
    scale: f32,
    /// The logical size last asked of a layer surface, configured of a lock surface, or given as
    /// a window's minimum.
    size: (u32, u32),
    /// Whether a layer surface is anchored to both ends of its width, and of its height: it then
    /// asks 0 along that axis and takes the size the compositor configures.
    stretch: (bool, bool),
    /// The size the compositor configured a window that takes it ([`Ui::sized_by_compositor`]),
    /// 0 along an axis it leaves to the window: kept here, so that a [`Ui`] the application
    /// puts in its place fills it too.
    fill: (f32, f32),
    /// The length the compositor configured a layer surface along each axis it stretches, 0
    /// along any other and before the first configure: the minimum size its widgets take, kept
    /// here, so that a [`Ui`] the application puts in its place takes it too ([`spanned`]).
    span: (f32, f32),
    /// A layer surface's layer and namespace.
    layer: Option<(Layer, String)>,
    /// The output a layer surface was opened on, when one was named: always for the surfaces of
    /// [`Application::output`]. The driver closes the surface when the output leaves.
    output: Option<wl_output::WlOutput>,
    configured: bool,
    /// A frame was committed since the first configure.
    drawn: bool,
    /// The next frame committed is reported drawn ([`Shell::report_next_frame`]).
    report: bool,
    /// A frame is committed and its callback has not come: the next one waits for it, so that
    /// drawing never runs ahead of the compositor, which throttles a covered surface.
    frame_pending: bool,
    /// The wl_shm buffers vello_cpu draws into, which go with the surface; none for vello_gpu.
    frames: Frames,
    /// The state changed while a frame was pending: the callback draws it.
    redraw: bool,
    /// The widgets changed since the last draw.
    dirty: bool,
    /// The widgets changed only in what the accessibility tree holds since its last publish.
    unseen: bool,
    /// The tree published last, once the application was handed the widgets.
    before: Option<Published>,
    /// The field that the paste being read goes into.
    paste: Option<Held>,
    /// The motion under way, which each frame callback advances.
    motion: Option<Running>,
    /// A window's application id, which its dialogs take.
    app_id: String,
    /// A dialog's `xdg_dialog_v1`, when the compositor offers the global.
    modal: Option<dialog::XdgDialogV1>,
    /// A window's export, once [`Shell::export_window`] asked for one.
    export: Option<foreign::Export>,
    /// The parent a dialog of [`Shell::open_foreign_dialog`] imported, until the compositor
    /// ends it.
    import: Option<foreign::ZxdgImportedV2>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        // Every close drops the surface: at the application's asking, the compositor's, or with
        // its output.
        self.withdraw();
        // Before the toplevel, which the fields drop after this.
        if let Some(modal) = self.modal.take() {
            modal.destroy();
        }
        if let Some(export) = self.export.take() {
            export.exported.destroy();
        }
        if let Some(import) = self.import.take() {
            import.destroy();
        }
        // Before the wl_surface, which the fields drop after this.
        if let Some((scale, viewport)) = self.fractional.take() {
            scale.destroy();
            viewport.destroy();
        }
    }
}

impl Surface {
    fn wl_surface(&self) -> &wl_surface::WlSurface {
        self.shown.wl_surface()
    }

    /// The widgets, for the application to change, or to put others in their place.
    fn hand_out(&mut self) -> &mut Ui {
        self.before.get_or_insert_with(|| self.ui.published());
        &mut self.ui
    }

    /// Gives the widgets the application put in the place of others the nodes of the items that
    /// are still there.
    fn catch_up(&mut self) {
        if let Some(before) = self.before.take() {
            self.ui.follow(&before);
        }
    }

    /// Takes the surface out of the accessibility tree, if it is in it. Dropping the adapter
    /// takes its window off the application's children, and leaves its nodes on the bus: the
    /// window is deactivated and its nodes withdrawn first ([`leave`]).
    fn withdraw(&mut self) {
        let Some(mut a11y) = self.a11y.take() else {
            return;
        };
        // The dropped adapter's alone: a later adapter of the surface starts from a new one.
        let initial = std::mem::take(&mut self.initial);
        let scale = f64::from(self.scale);
        leave(
            &mut a11y,
            &initial,
            &mut self.ui,
            scale,
            self.window_focused,
        );
    }

    fn draw(
        &mut self,
        shm: &SimpleGlobal<wl_shm::WlShm, 1>,
        qh: &QueueHandle<App>,
    ) -> Result<(), Error> {
        // Every way out but an unconfigured surface's publishes the tree; that one has none yet.
        (self.dirty, self.unseen) = (false, false);
        self.ui.configured = filled(&self.ui, self.fill);
        let min = (self.ui.min_width, self.ui.min_height);
        (self.ui.min_width, self.ui.min_height) = spanned(min, self.span);
        self.ui.exact = matches!(self.shown, Shown::Lock(_));
        if !self.configured {
            return Ok(());
        }
        if self.frame_pending {
            // Lay out now, so that the accessibility tree follows the state at once; the
            // pixels follow at the frame callback.
            layout(&mut self.ui, self.scale)?;
            self.publish_tree();
            self.redraw = true;
            return Ok(());
        }
        let size = layout(&mut self.ui, self.scale)?;
        if !self.frames.ready(size) {
            // The compositor holds both buffers of this size: the release of either wakes
            // the loop, which draws the surface, still dirty, then (LP15: no third buffer).
            self.publish_tree();
            self.dirty = true;
            return Ok(());
        }
        self.redraw = false;
        self.frame_pending = true;
        let surface = self.wl_surface().clone();
        // Takes effect with the next commit: vello_gpu's present, or the driver's below.
        surface.frame(qh, FrameCallbackData(surface.clone()));
        #[cfg(feature = "gpu")]
        if self.gpu.is_some() {
            self.place();
            // Presenting commits the surface, with the state placed here.
            if let Some(gpu) = &mut self.gpu {
                gpu.draw(&mut self.ui, self.scale)?;
            }
            // A present wgpu dropped as Outdated or Lost commits nothing and reports nothing:
            // without this commit the frame callback would never come, and the surface would
            // never draw again. After a present that did commit, this one is empty.
            surface.commit();
            self.drawn = true;
            self.publish_tree();
            return Ok(());
        }
        // ext-session-lock-v1 ends the client that commits another size than the configured one,
        // which the layout takes ([`Ui::exact`]) unless the compositor configured none.
        if matches!(self.shown, Shown::Lock(_)) && logical_size(&self.ui) != self.size {
            return Err(format!(
                "a lock surface's widgets lay out to {:?}, not the {:?} configured",
                logical_size(&self.ui),
                self.size
            )
            .into());
        }
        let (w, h) = (i32::from(size.0), i32::from(size.1));
        let (buffer, canvas) = self.frames.free(shm, w, h)?;
        frames::paint(&mut self.ui, self.scale, size, canvas)?;
        surface.damage_buffer(0, 0, w, h);
        buffer.attach_to(&surface)?;
        self.place();
        surface.commit();
        self.drawn = true;
        self.publish_tree();
        Ok(())
    }

    /// Sets, for the next commit, how the buffer drawn at `scale` maps onto the surface, and a
    /// layer surface's size, or a window's minimum size, when its widgets' changed.
    fn place(&mut self) {
        let size = logical_size(&self.ui);
        let min = natural_size(&self.ui);
        match &self.shown {
            Shown::Layer(surface) => {
                let asked = requested(size, self.stretch);
                if asked != self.size {
                    surface.set_size(asked.0, asked.1);
                    self.size = asked;
                }
            }
            Shown::Window(window) if min != self.size => {
                window.set_min_size(Some(min));
                window.set_max_size(max_size(&self.ui, min));
                self.size = min;
            }
            _ => {}
        }
        match &self.fractional {
            Some((_, viewport)) => {
                self.wl_surface().set_buffer_scale(1);
                viewport.set_destination(size.0 as i32, size.1 as i32);
            }
            // The integer scale divides the buffer: `layout` draws whole logical pixels.
            None => self.wl_surface().set_buffer_scale(self.scale as i32),
        }
    }

    /// Asks the compositor for a layer surface's size now: its widgets' size as last laid out, and
    /// 0 along a stretched axis. Sent with the next commit.
    fn request_size(&mut self) {
        if let Shown::Layer(surface) = &self.shown {
            let asked = requested(logical_size(&self.ui), self.stretch);
            surface.set_size(asked.0, asked.1);
            self.size = asked;
        }
    }

    /// The adapter activated: a pending announcement is published, as the next update it hears,
    /// unless [`Hold::activated`] finds it stale; before the first draw, the draw publishes it.
    fn activated(&mut self) {
        if self.drawn && self.hold.activated(&mut self.ui) {
            self.publish_tree();
        }
    }

    /// Hands the tree of the surface just drawn to the accessibility adapter. An adapter that
    /// activates from here on starts from the last update, which holds no announcement: one it
    /// started with would be registered without being spoken ([`tree_update`]). An adapter not
    /// active yet drops the updates: an announcement then stays pending, for [`Hold::LIMIT`],
    /// until the publish after the activation ([`Surface::activated`]).
    fn publish_tree(&mut self) {
        self.catch_up();
        let adapter = self.a11y.is_some();
        let updates = self
            .hold
            .updates(&mut self.ui, f64::from(self.scale), adapter);
        if let (Some(last), Ok(mut initial)) = (updates.last(), self.initial.lock()) {
            *initial = Some(last.clone());
        }
        for update in updates {
            if let Some(a11y) = &mut self.a11y {
                a11y.update_if_active(|| update);
            }
        }
    }
}

/// What an adapter's thread tells the event loop.
enum FromBus {
    /// An assistive technology's action on a widget of the surface.
    Action(SurfaceId, ActionRequest),
    /// The surface's adapter activated: an announcement held for it can be heard.
    Activated(SurfaceId),
}

/// Whether a surface's adapter activated: it does on the bus's thread, and may still be
/// inactive at the surface's first publish, whose updates it drops.
struct Hold {
    active: Arc<AtomicBool>,
    /// The adapter's creation and [`Hold::LIMIT`]: no announcement waits past it.
    until: Instant,
    /// The announcement ([`Ui::announced`]) a publish kept pending, for an adapter not active
    /// yet: one asked for after it replaced it.
    held: Option<u64>,
}

impl Hold {
    /// How long an announcement waits for the adapter: with no assistive technology running,
    /// it never activates, and an announcement older than this one would be stale once one
    /// starts.
    const LIMIT: Duration = Duration::from_secs(1);

    /// Whether an announcement waits for the adapter to activate.
    fn waiting(&self) -> bool {
        !self.active.load(Ordering::Acquire) && Instant::now() < self.until
    }

    /// The updates that publish `ui` to the adapter, or with none (`adapter` false): an
    /// announcement the adapter cannot hear yet stays pending, held, and is taken once heard.
    fn updates(&mut self, ui: &mut Ui, scale: f64, adapter: bool) -> Vec<TreeUpdate> {
        let hears = !adapter || !self.waiting();
        let updates = tree_updates(ui, scale, hears);
        self.held = (!hears && ui.announcement.is_some()).then_some(ui.announced);
        updates
    }

    /// The adapter activated: whether `ui`'s pending announcement is to be published now. One a
    /// publish held past [`Hold::LIMIT`] is stale, and dropped; one asked for since the last
    /// publish, new or replacing the one held, is fresh, however old the surface.
    fn activated(&mut self, ui: &mut Ui) -> bool {
        if ui.announcement.is_none() {
            return false;
        }
        if self.held == Some(ui.announced) && Instant::now() >= self.until {
            ui.announcement = None;
            self.held = None;
            return false;
        }
        true
    }
}

/// The accessibility adapter of surface `id`, whose first tree is `initial`'s and whose actions
/// and activation travel on `actions` to the event loop, with its [`Hold`].
fn adapter(
    id: SurfaceId,
    initial: &Arc<Mutex<Option<TreeUpdate>>>,
    actions: &Sender<FromBus>,
) -> (accesskit_unix::Adapter, Hold) {
    let hold = Hold {
        active: Arc::new(AtomicBool::new(false)),
        until: Instant::now() + Hold::LIMIT,
        held: None,
    };
    let activation = Activation {
        id,
        initial: Arc::clone(initial),
        active: Arc::clone(&hold.active),
        bus: actions.clone(),
    };
    let adapter =
        accesskit_unix::Adapter::new(activation, Actions(id, actions.clone()), Deactivation);
    (adapter, hold)
}

struct Activation {
    id: SurfaceId,
    initial: Arc<Mutex<Option<TreeUpdate>>>,
    active: Arc<AtomicBool>,
    bus: Sender<FromBus>,
}

impl ActivationHandler for Activation {
    /// `None` once the surface left the tree: the adapter then stays pending, registering
    /// nothing, until it is dropped. The first tree given tells the event loop, for an
    /// announcement held until the adapter activates.
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let tree = self.initial.lock().ok().and_then(|tree| tree.clone());
        if tree.is_some() && !self.active.swap(true, Ordering::AcqRel) {
            // As for an action: once the receiver is gone, the driver is ending.
            let _ = self.bus.send(FromBus::Activated(self.id));
        }
        tree
    }
}

struct Actions(SurfaceId, Sender<FromBus>);

impl ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        // The receiver lives as long as the event loop; once it is gone the driver is ending
        // and there is nothing left to act on.
        let _ = self.1.send(FromBus::Action(self.0, request));
    }
}

struct Deactivation;

impl DeactivationHandler for Deactivation {
    fn deactivate_accessibility(&mut self) {}
}

/// The user data of wp_fractional_scale_v1 and wp_viewporter's objects.
struct Scaling;

impl Dispatch2<WpFractionalScaleManagerV1, App> for Scaling {
    fn event(
        &self,
        _: &mut App,
        _: &WpFractionalScaleManagerV1,
        _: wp_fractional_scale_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpFractionalScaleV1, App> for Scaling {
    fn event(
        &self,
        app: &mut App,
        proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let Some(surface) = app
                .shell
                .surfaces
                .iter_mut()
                .find(|s| s.fractional.as_ref().is_some_and(|(f, _)| f == proxy))
            else {
                return;
            };
            // The protocol's unit: 120ths.
            surface.scale = scale as f32 / 120.0;
            surface.dirty = true;
            let resized;
            (surface.fill, resized) = resettle(&mut surface.ui, surface.scale, surface.fill);
            let id = surface.id;
            app.changed(id, resized);
        }
    }
}

impl Dispatch2<WpViewporter, App> for Scaling {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewporter,
        _: wp_viewporter::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<WpViewport, App> for Scaling {
    fn event(
        &self,
        _: &mut App,
        _: &WpViewport,
        _: wp_viewport::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

/// The text-input-v3 state of the seat.
#[derive(Default)]
struct Ime {
    /// The surface the compositor sent `enter` for, and no `leave` since.
    entered: Option<SurfaceId>,
    /// The field we sent `enable` for, and no `disable` since.
    enabled: Option<ImeField>,
    /// The `commit` requests sent so far, which a `done` that answers the latest state names.
    commits: u32,
    pending: Pending,
}

impl Ime {
    /// Takes what a `done` applies, and whether its serial answers the latest state we sent:
    /// text-input-v3 says a `done` with another serial is applied, but must not change the
    /// object's state.
    fn done(&mut self, serial: u32) -> (Pending, bool) {
        (std::mem::take(&mut self.pending), serial == self.commits)
    }

    /// The compositor's `leave`, or the close of the surface it entered: what the input method
    /// sent and no `done` applied goes too. Returns the surface it had entered.
    fn leave(&mut self) -> Option<SurfaceId> {
        self.pending = Pending::default();
        self.entered.take()
    }

    /// Whether the text input is to be enabled for another focused field, or disabled for none:
    /// text-input-v3 asks for `enable` at every change of the focused field, on the same surface
    /// too. Counts the `commit` that sends it.
    fn change(&mut self, field: Option<ImeField>) -> bool {
        if field == self.enabled {
            return false;
        }
        self.enabled = field;
        self.commits = self.commits.wrapping_add(1);
        true
    }
}

/// A focused field the input method writes to: its surface, its widget with its accessibility
/// node, since another view may have another field in the same slot, and its content hint.
type ImeField = (SurfaceId, WidgetId, NodeId, ContentHint);

/// The [`ImeField`] of the surface `surface`, whose widgets are `ui`, and its rectangle.
fn ime_target(surface: SurfaceId, ui: &Ui) -> Option<(ImeField, Rect)> {
    let (id, rect, hint) = ime_field(ui)?;
    Some(((surface, id, node_id(ui, id), hint), rect))
}

/// The focused field of `ui` the input method writes to: its widget, its rectangle, and its
/// content hint, multi-line for a text area.
fn ime_field(ui: &Ui) -> Option<(WidgetId, Rect, ContentHint)> {
    let id = ui.focus().filter(|&id| ui.field_text(id).is_some())?;
    let widget = ui.widget(id);
    let hint = match &widget.kind {
        Kind::TextArea(_) => ContentHint::Multiline,
        // A trusted password field takes only the keyboard: the input method stays disabled.
        Kind::Field(field) if field.is_trusted() => return None,
        // An input method neither shows, learns nor suggests what a password field is given.
        Kind::Field(field) if field.is_password() => {
            ContentHint::HiddenText | ContentHint::SensitiveData
        }
        _ => ContentHint::None,
    };
    Some((id, widget.rect, hint))
}

/// The content type a field asks the input method for: a password's for hidden text.
fn content_type(hint: ContentHint) -> (ContentHint, ContentPurpose) {
    let purpose = if hint.contains(ContentHint::HiddenText) {
        ContentPurpose::Password
    } else {
        ContentPurpose::Normal
    };
    (hint, purpose)
}

/// A preedit and its cursor, a byte range in it. Overwritten when dropped.
type Preedit = (zeroize::Zeroizing<String>, Option<(usize, usize)>);

/// The events of text-input-v3 that take effect together at its next `done`.
#[derive(Default)]
struct Pending {
    /// The preedit and its cursor, a byte range in it. Overwritten when dropped: a password
    /// field never shows it, but the input method sends it all the same.
    preedit: Option<Preedit>,
    /// Overwritten when dropped: it may be a password field's text.
    commit: Option<zeroize::Zeroizing<String>>,
}

/// The preedit without what a single-line field drops from it, the newline included, with its
/// cursor's byte offsets moved to match: a preedit is shown on one line. A cursor that is not
/// on a character boundary of the preedit is dropped.
fn printable_preedit(text: &str, cursor: Option<(usize, usize)>) -> Preedit {
    let kept = |at: usize| {
        text.is_char_boundary(at).then(|| {
            let dropped: usize = text[..at]
                .chars()
                .filter(|&c| !crate::text::keeps(c, false))
                .map(char::len_utf8)
                .sum();
            at - dropped
        })
    };
    let cursor = cursor.and_then(|(begin, end)| kept(begin).zip(kept(end)));
    (crate::text::printable(text, false), cursor)
}

/// Overwrites the text of a key that no field took: it may be a character of a password.
/// `Ui::key` does the same for the keys it takes.
fn forget(key: &mut Key) {
    if let Key::Text(text) = key {
        zeroize::Zeroize::zeroize(text);
    }
}

/// The user data of the text-input-v3 objects.
struct TextInput;

impl Dispatch2<ZwpTextInputManagerV3, App> for TextInput {
    fn event(
        &self,
        _: &mut App,
        _: &ZwpTextInputManagerV3,
        _: zwp_text_input_manager_v3::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
    }
}

impl Dispatch2<ZwpTextInputV3, App> for TextInput {
    fn event(
        &self,
        app: &mut App,
        _: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &Connection,
        _: &QueueHandle<App>,
    ) {
        use zwp_text_input_v3::Event;
        match event {
            Event::Enter { surface } => {
                app.ime.entered = app.shell.find(&surface).map(|s| s.id);
                app.sync_text_input();
            }
            Event::Leave { .. } => app.leave_text_input(),
            Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                let cursor = usize::try_from(cursor_begin)
                    .ok()
                    .zip(usize::try_from(cursor_end).ok());
                app.ime.pending.preedit =
                    Some((zeroize::Zeroizing::new(text.unwrap_or_default()), cursor));
            }
            Event::CommitString { text } => {
                app.ime.pending.commit = text.map(zeroize::Zeroizing::new);
            }
            // ponytail: the field sends no surrounding text, so an input method has none to
            // delete; send it with set_surrounding_text when an engine needs it.
            Event::DeleteSurroundingText { .. } => {}
            Event::Done { serial } => app.text_input_done(serial),
            _ => {}
        }
    }
}

/// Where an event of a surface's widgets goes, other than a window button's.
#[derive(Debug, PartialEq)]
enum Route {
    /// A field opens its own context menu, whose items the driver does.
    FieldMenu(WidgetId),
    /// A drop-down opens its own items, as a menu the driver does too.
    DropDown(WidgetId),
    /// An item of the driver's own menu was activated: a menu item, a check or a radio.
    Chosen(WidgetId),
    /// The driver keeps it: the application never opened its menus, and gets none of their
    /// events, such as a context-menu event of an item at a press of the Menu key, nor the click
    /// of a drop-down with nothing to offer.
    Kept,
    /// The application's.
    Application(Event),
}

/// Where `event` of `ui` goes; `own` when `ui` is a menu the driver opened.
fn route(ui: &Ui, event: Event, own: bool) -> Route {
    let drop_down = |widget: WidgetId| {
        ui.widgets
            .get(widget)
            .is_some_and(|w| matches!(w.kind, Kind::DropDown(_)))
    };
    match event {
        Event::Clicked(item) | Event::Toggled(item) | Event::Selected(item) if own => {
            Route::Chosen(item)
        }
        _ if own => Route::Kept,
        Event::ContextMenu(widget) if ui.field_text(widget).is_some() => Route::FieldMenu(widget),
        Event::Clicked(widget) if drop_down(widget) => match ui.chosen(widget) {
            Some(_) => Route::DropDown(widget),
            None => Route::Kept,
        },
        event => Route::Application(event),
    }
}

/// Whether a Close of a window ends the run: never a dialog's, and a window's unless its
/// application answers it ([`Application::close_ends_run`]).
fn closes_run(dialog: bool, close_ends_run: bool) -> bool {
    !dialog && close_ends_run
}

/// What an item of a menu the driver opened does.
enum Choice {
    /// A field's context menu: the edit of this key.
    Edit(Key),
    /// A trusted password field's context menu: show its characters, or hide them.
    Peek(bool),
    /// A drop-down's items: choose the one at this index.
    Item(usize),
}

struct App {
    application: Box<dyn Application>,
    shell: Shell,
    /// The layer surface the application has on each output.
    outputs: PerOutput<wl_output::WlOutput, SurfaceId>,
    registry: RegistryState,
    seat: SeatState,
    output: OutputState,
    shm: Shm,
    /// The surface that has the keyboard.
    keyboard_focus: Option<SurfaceId>,
    /// The surface the keyboard entered, until the modifiers that follow the enter tell whether
    /// a key moved it there ([`navigates`]).
    entering: Option<SurfaceId>,
    /// The surface whose accessibility adapter is the focused window.
    window_focus: Option<SurfaceId>,
    pointer: Option<wl_pointer::WlPointer>,
    cursor_shape: Option<CursorShapeManager>,
    cursor_shape_device: Option<WpCursorShapeDeviceV1>,
    /// The seat of the pointer, which moving a window by its title bar names.
    pointer_seat: Option<wl_seat::WlSeat>,
    /// The keyboards the seat lost. smithay-client-toolkit's repeat data removes its timer from
    /// the event loop when it is dropped, which panics while the loop reads the compositor's
    /// `delete_id` for the keyboard; held here, it outlives that.
    /// shortcut: grows by one keyboard at each loss, since nothing tells when `delete_id` was
    /// read; goes with the first release after 0.21.1 (Smithay/client-toolkit#553).
    released_keyboards: Vec<wl_keyboard::WlKeyboard>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    ime: Ime,
    /// For the keyboard's repeat timer. The keyboard's data keeps a clone, and the loop owns the
    /// connection that owns that data: the cycle lives until the process ends, as `run` is
    /// called once per process.
    loop_handle: LoopHandle<'static, App>,
    modifiers: Modifiers,
    clipboards: clipboard::Clipboards,
    /// The menu the driver opened, a field's context menu or a drop-down's items: its popup,
    /// and what each of its items does.
    own_menu: Option<(SurfaceId, Vec<(WidgetId, Choice)>)>,
    /// Where a button is being pressed, while its press is handled: a field's context menu
    /// opens there.
    pressed_at: Option<(f32, f32)>,
    /// When the tooltip of the widget under the pointer, or focused, shows.
    tooltip: Tooltip<(SurfaceId, NodeId)>,
    /// An error raised inside a callback, returned by [`run`].
    error: Option<Error>,
}

impl App {
    fn fail(&mut self, error: Error) {
        self.error = Some(error);
        self.shell.exit = true;
    }

    /// Hands an event of `id`'s widgets to the application, then redraws and updates the
    /// accessibility trees, the input method and the clipboards.
    fn changed(&mut self, id: SurfaceId, event: Option<Event>) {
        self.update(id, event);
        if !self.shell.exit {
            self.sync_text_input();
            self.clips(id);
        }
    }

    /// Hands an event of `id`'s widgets to the application, then redraws what changed and
    /// updates the accessibility trees.
    fn update(&mut self, id: SurfaceId, event: Option<Event>) {
        let dialog = self.shell.dialogs.is_dialog(id);
        let Some(surface) = self.shell.get_mut(id) else {
            return;
        };
        // The event came from these widgets, which it changed.
        surface.dirty = true;
        match event {
            Some(Event::Window(WindowButton::Minimize)) => {
                if let Shown::Window(window) = &surface.shown {
                    window.set_minimized();
                }
            }
            // A dialog's Close is the application's to answer, and a window's where it asks.
            Some(Event::Window(WindowButton::Close))
                if closes_run(dialog, self.application.close_ends_run()) =>
            {
                self.shell.exit = true;
                return;
            }
            Some(event) => {
                let own = self.own_menu.as_ref().is_some_and(|m| m.0 == id);
                match route(&surface.ui, event, own) {
                    Route::FieldMenu(widget) => self.open_field_menu(id, widget),
                    Route::DropDown(widget) => self.open_drop_down(id, widget),
                    Route::Chosen(item) => self.menu_chosen(item),
                    Route::Kept => {}
                    Route::Application(event) => self.application.event(&mut self.shell, id, event),
                }
            }
            None => {}
        }
        self.draw_dirty();
    }

    /// Opens the edit menu of field `widget` of `id`, as GTK's entry does: under the pointer for
    /// a press, under the field for a key.
    fn open_field_menu(&mut self, id: SurfaceId, widget: WidgetId) {
        let can_paste = self.can_paste();
        let Some((menu, items, peek)) = self
            .shell
            .ui(id)
            .and_then(|ui| ui.field_menu(widget, can_paste))
        else {
            return;
        };
        // ponytail: a key opens the menu under the whole field, not under its caret; place it
        // at the caret's rectangle if a tall text area needs it.
        match self
            .shell
            .show_popup(id, widget, self.pressed_at, menu, Side::Bottom, true)
        {
            Ok(surface) => {
                let items = items
                    .into_iter()
                    .map(|(item, key)| (item, Choice::Edit(key)));
                let peek = peek.map(|(item, on)| (item, Choice::Peek(on)));
                self.own_menu = Some((surface, items.chain(peek).collect()));
            }
            Err(error) => eprintln!("athanor-sal: no context menu for the field: {error}"),
        }
    }

    /// Opens the items of drop-down `widget` of `id` in a menu under it, with the focus on the
    /// chosen one, as GTK's DropDown does.
    fn open_drop_down(&mut self, id: SurfaceId, widget: WidgetId) {
        let max_height = self
            .shell
            .surfaces
            .iter()
            .find(|s| s.id == id)
            .and_then(|from| {
                let height = |info: &OutputInfo| info.logical_size.map(|(_, h)| h as f32);
                let output = from.output.as_ref().and_then(|output| {
                    let (_, info) = self.shell.outputs.iter().find(|(o, _)| o == output)?;
                    height(info)
                });
                let outputs: Vec<f32> = self
                    .shell
                    .outputs
                    .iter()
                    .filter_map(|(_, i)| height(i))
                    .collect();
                menu_max_height(output, &outputs, from.size.1)
            });
        let Some((menu, items)) = self
            .shell
            .ui(id)
            .and_then(|ui| ui.drop_down_menu(widget, max_height))
        else {
            return;
        };
        let chosen = items
            .iter()
            .find(|&&(item, _)| menu.is_active(item))
            .map(|&(item, _)| item);
        match self
            .shell
            .show_popup(id, widget, None, menu, Side::Bottom, true)
        {
            Ok(surface) => {
                // Opened by a click, the menu shows no ring on its chosen item (AX8).
                let quiet = self.shell.grab.by_pointer();
                if let Some(ui) = self.shell.ui_mut(surface) {
                    match chosen {
                        Some(item) if quiet => ui.focus_quietly(item),
                        _ => ui.set_focus(chosen),
                    }
                }
                let items = items
                    .into_iter()
                    .map(|(item, index)| (item, Choice::Item(index)));
                self.own_menu = Some((surface, items.collect()));
            }
            Err(error) => eprintln!("athanor-sal: no menu for the drop-down: {error}"),
        }
    }

    /// Does what `item` of the driver's open menu says, once the menu has closed and the focus
    /// returned to its widget: edits the field, or chooses in the drop-down.
    fn menu_chosen(&mut self, item: WidgetId) {
        let (Some((surface, items)), Some(open)) = (self.own_menu.take(), self.shell.popup) else {
            return;
        };
        let Some((_, choice)) = items.into_iter().find(|&(i, _)| i == item) else {
            return;
        };
        if open.surface != surface {
            return;
        }
        self.close_popup();
        let event = self.shell.caught_up(open.parent).and_then(|parent| {
            let anchor = open.anchor_in(&parent.ui)?;
            match choice {
                Choice::Edit(key) => parent.ui.field_edit(anchor, key),
                Choice::Peek(on) => {
                    parent.ui.set_peek(anchor, on);
                    None
                }
                Choice::Item(index) => parent.ui.choose(anchor, index),
            }
        });
        self.changed(open.parent, event);
    }

    /// An output announced or changed: one opens for the application if it has none, and the
    /// application learns of the output of its surface.
    fn output_seen(&mut self, output: wl_output::WlOutput) {
        let Some(info) = self.output.info(&output) else {
            return;
        };
        match self.shell.outputs.iter_mut().find(|(o, _)| *o == output) {
            Some((_, known)) => *known = info.clone(),
            None => self.shell.outputs.push((output.clone(), info.clone())),
        }
        // A surface the application closed since is not asked again, nor told of the change.
        self.closed_by_application();
        let App {
            application,
            shell,
            outputs,
            ..
        } = self;
        let seen = outputs.seen(output.clone(), |output| {
            application
                .output(&info)
                .map(|(ui, options)| shell.open(ui, Role::Layer(options), Some(output)))
                .transpose()
        });
        match seen {
            Ok(Some(id)) => {
                self.application.output_changed(&mut self.shell, id, &info);
                self.draw_dirty();
            }
            Ok(None) => {}
            Err(error) => self.fail(error),
        }
        // The lock surface of the output follows its change; one announced while locked gets one.
        let lock = self
            .shell
            .surfaces
            .iter()
            .find(|s| matches!(s.shown, Shown::Lock(_)) && s.output.as_ref() == Some(&output));
        if let Some(id) = lock.map(|s| s.id) {
            self.application.output_changed(&mut self.shell, id, &info);
        }
        self.open_lock_surfaces();
    }

    /// Gives each output announced that the application was not asked about since the lock was
    /// asked for the surface [`Application::lock_surface`] makes for it.
    fn open_lock_surfaces(&mut self) {
        let unasked: Vec<_> = self
            .shell
            .outputs
            .iter()
            .filter(|(output, _)| !self.shell.lock_asked.contains(output))
            .cloned()
            .collect();
        for (output, info) in unasked {
            // The application may end the lock from `output_changed`.
            if self.shell.session_lock.is_none() || self.shell.exit {
                return;
            }
            self.shell.lock_asked.push(output.clone());
            let Some(ui) = self.application.lock_surface(&info) else {
                continue;
            };
            match self.shell.open_lock(ui, &output) {
                Ok(id) => self.application.output_changed(&mut self.shell, id, &info),
                Err(error) => return self.fail(error),
            }
        }
    }

    /// Enables the input method while a surface has it and a field the focus, and disables it
    /// otherwise.
    fn sync_text_input(&mut self) {
        let Some(text_input) = &self.text_input else {
            return;
        };
        let entered = self.ime.entered;
        let surface = entered.and_then(|id| self.shell.caught_up(id));
        let field = surface.and_then(|surface| ime_target(surface.id, &surface.ui));
        if !self.ime.change(field.map(|(field, _)| field)) {
            return;
        }
        if let Some(((_, _, _, hint), r)) = field {
            text_input.enable();
            let (hint, purpose) = content_type(hint);
            text_input.set_content_type(hint, purpose);
            text_input.set_cursor_rectangle(r.x as i32, r.y as i32, r.w as i32, r.h as i32);
        } else {
            text_input.disable();
        }
        text_input.commit();
    }

    /// Text input leaves the surface it entered: the focused field there ends its composition,
    /// as the input method sends no more for it, and the text input is disabled.
    fn leave_text_input(&mut self) {
        if let Some(id) = self.ime.leave() {
            let ended = self
                .shell
                .get_mut(id)
                .is_some_and(|surface| surface.ui.end_composition());
            if ended {
                self.update(id, None);
            }
        }
        self.sync_text_input();
    }

    /// Closes a surface. Text input on it ends as at a `leave`, which the compositor may not
    /// send for a surface that is gone: the next `enter` then sends `enable` again. The primary
    /// selection its fields offered ends with it, and the popups closed with it hand their
    /// keyboard back ([`App::popups_closed`]).
    fn close(&mut self, id: SurfaceId) {
        self.shell.remove(id);
        self.popups_closed();
        self.forget(id);
    }

    /// Hands the keyboard of the popups [`Shell::remove`] closed, by the driver or by the
    /// application, back to the nearest open surface they were opened from, a dialog's window
    /// when the dialog closed with them, without waiting for the compositor's `enter` on it, and
    /// ends what the popups held.
    fn popups_closed(&mut self) {
        let popups = std::mem::take(&mut self.shell.closed_popups);
        let shell = &self.shell;
        self.keyboard_focus = keyboard_after_closed(
            &popups,
            self.keyboard_focus,
            |id| shell.ui(id).is_some(),
            |id| shell.dialogs.parent_of(id),
        );
        for popup in popups {
            self.forget(popup.surface);
        }
    }

    /// Ends the text input and the primary selection of the closed surface `id`; a dialog that
    /// held the keyboard hands it to the surface it was opened on, while that one is open.
    fn forget(&mut self, id: SurfaceId) {
        let parent = self.shell.dialogs.take_parent(id);
        if self.keyboard_focus == Some(id) {
            self.keyboard_focus = parent.filter(|&parent| self.shell.ui(parent).is_some());
        }
        self.unselect(id);
        if self.ime.entered == Some(id) {
            self.leave_text_input();
        }
    }

    /// Ends what the surfaces [`Shell::close`] closed held: their place on their output, their
    /// text input and their primary selection; the popups closed hand their keyboard back first.
    fn closed_by_application(&mut self) {
        self.popups_closed();
        for id in std::mem::take(&mut self.shell.closing) {
            self.outputs.closed(id);
            self.forget(id);
        }
    }

    /// Ends the pointer's press and hover on each window a dialog opened on in this turn and
    /// still blocks, as if the pointer left it: the release it waits for is the dialog's, a drag
    /// under way ends over no widget, and its tooltip, shown or waiting, ends. A paste still
    /// being read into it is dropped: its text would reach a window that takes no input.
    fn blocked_by_dialogs(&mut self) {
        for parent in std::mem::take(&mut self.shell.blocking) {
            if !self.shell.dialogs.blocked(parent) {
                continue;
            }
            if self.tooltip.target().is_some_and(|&(id, _)| id == parent) {
                self.point_tooltip(None);
            }
            self.drop_paste_into(parent);
            let Some(surface) = self.shell.get_mut(parent) else {
                continue;
            };
            // Its keys go to the dialog now, with no leave from the compositor: a trusted
            // field of it hides its characters, as when the keyboard leaves.
            surface.dirty |= surface.ui.hide_peek();
            let event = surface.ui.pointer_leave();
            self.changed(parent, event);
        }
    }

    /// Closes `id`, which the application did not ask to close, and tells it. One the
    /// application closes from Application::closed is closed at its asking, and it is not told
    /// of it. Only layer surfaces are lost today, and dialogs open on windows only: the dialogs
    /// of `id`, told first, each before the surface it was opened on, are for a window lost.
    fn lost(&mut self, id: SurfaceId) {
        let order = self.shell.dialogs.closing_order(id);
        each_open(
            self,
            order,
            |app, surface| app.shell.surfaces.iter().any(|s| s.id == surface),
            |app, surface| {
                app.outputs.closed(surface);
                app.close(surface);
                app.application.closed(&mut app.shell, surface);
            },
        );
    }

    /// Moves the accessibility adapters' window focus to the surface that takes the keys, after
    /// every event: the open menu's while it holds them, though the compositor may keep the
    /// keyboard on its parent, then back to the parent once it closes, and a blocked window's
    /// topmost dialog. An adapter emits its focus events only while its window is focused.
    fn sync_window_focus(&mut self) {
        let focused = focused_window(self.shell.popup, self.key_target());
        if focused == self.window_focus {
            return;
        }
        for (id, is_focused) in [(self.window_focus, false), (focused, true)] {
            if let Some(surface) = id.and_then(|id| self.shell.get_mut(id)) {
                surface.window_focused = is_focused;
                if let Some(a11y) = &mut surface.a11y {
                    a11y.update_window_focus_state(is_focused);
                }
            }
        }
        self.window_focus = focused;
    }

    /// Closes a drop-down's menu whose items the application replaced, as Escape does, then
    /// draws the surfaces whose widgets changed.
    fn draw_dirty(&mut self) {
        // Caps Lock as the keyboard last said, on every surface, one the application built since
        // included: a trusted password field with the focus warns of it (Ui::caps_lock_shown).
        let caps_lock = self.modifiers.caps_lock;
        let keyboard = self.key_target();
        for surface in &mut self.shell.surfaces {
            let has = keyboard == Some(surface.id);
            surface.dirty |= surface.ui.set_caps_lock(caps_lock, has);
        }
        if let Some(open) = self.shell.popup {
            let stale = self
                .shell
                .get_mut(open.parent)
                .is_some_and(|from| std::mem::take(&mut from.ui.stale_popup));
            if stale {
                self.own_menu = None;
                self.close_popup();
            }
        }
        if let Err(error) = self.shell.draw_dirty() {
            self.fail(error);
        }
    }

    /// Closes the popup open, and redraws the surface it was opened from.
    fn close_popup(&mut self) {
        if let Some(open) = self.shell.popup {
            self.close(open.surface);
            self.changed(open.parent, None);
        }
    }

    /// Closes the tooltip shown, if the popup open is one.
    fn close_tooltip(&mut self) {
        if let Some(open) = self.shell.popup.filter(|p| !p.menu) {
            self.close(open.surface);
        }
    }

    /// A press, a key or a scroll hides the tooltip.
    fn hide_tooltip(&mut self) {
        if self.tooltip.hide(Instant::now()) {
            self.close_tooltip();
        }
    }

    /// The widget with a tooltip under the pointer, or newly focused, is now `target`: the
    /// tooltip shown hides, and the target's shows after GTK's delay, if the widget was not
    /// removed since. A view drawn again meanwhile still has it, by its accessibility node.
    fn point_tooltip(&mut self, target: Option<(SurfaceId, WidgetId)>) {
        let target = target.and_then(|(id, widget)| {
            let ui = &self.shell.caught_up(id)?.ui;
            ui.contains(widget).then(|| (id, node_id(ui, widget)))
        });
        let (hide, wait) = self.tooltip.point(target, Instant::now());
        if hide {
            self.close_tooltip();
        }
        let Some((wait, generation)) = wait else {
            return;
        };
        let timer = Timer::from_duration(wait);
        let inserted = self
            .loop_handle
            .insert_source(timer, move |_, _, app: &mut App| {
                app.tooltip_due(generation);
                TimeoutAction::Drop
            });
        if let Err(error) = inserted {
            self.fail(error.error.to_string().into());
        }
    }

    /// The wait of `generation` ran out: the tooltip shows, unless a menu is open, as none shows
    /// over GTK's open popover.
    fn tooltip_due(&mut self, generation: u64) {
        if self.shell.popup.is_some_and(|p| p.menu) {
            return;
        }
        let Some((id, node)) = self.tooltip.due(generation) else {
            return;
        };
        let Some(Surface { ui, .. }) = self.shell.caught_up(id) else {
            return;
        };
        let widget = widget_of(ui, node).filter(|&widget| ui.is_visible(widget));
        let Some((widget, text)) = widget.and_then(|w| Some((w, ui.tooltip(w)?))) else {
            return;
        };
        let tip = tooltip_ui(ui, text);
        // A tooltip that cannot be shown leaves the application running, and says why.
        if let Err(error) = self
            .shell
            .show_popup(id, widget, None, tip, Side::Bottom, false)
        {
            eprintln!("athanor-sal: no tooltip: {error}");
        }
    }

    /// The pointer moved on `id`: the hovered widget follows it, a drag may start or a field's
    /// selection follow it, and the tooltip follows the hovered widget.
    fn pointer_moved(&mut self, id: SurfaceId, x: f32, y: f32) {
        let Some(surface) = self.shell.get_mut(id) else {
            return;
        };
        let (event, redraw) = moved(&mut surface.ui, x, y);
        let target = surface
            .ui
            .hovered()
            .filter(|&w| surface.ui.tooltip(w).is_some());
        if redraw {
            self.changed(id, event);
        }
        self.point_tooltip(target.map(|w| (id, w)));
    }

    /// A button pressed on `id`. A press outside the open menu closes it and goes no further,
    /// as with GTK's popovers, except on another control of a menu bar ([`Ui::menu_bar`]); a
    /// press on a window's title bar outside its buttons moves it.
    fn pointer_pressed(&mut self, id: SurfaceId, (x, y): (f32, f32), button: u32, serial: u32) {
        self.shell.drop_space_holds();
        self.shell.grab.pressed(serial);
        self.shell.input_surface = Some(id);
        self.hide_tooltip();
        if let Some(open) = self
            .shell
            .popup
            .filter(|p| p.dismissed_by(Dismiss::Press(id)))
        {
            let next = open.parent == id
                && self.shell.caught_up(id).is_some_and(|Surface { ui, .. }| {
                    let on = ui.hit(x, y);
                    ui.menu_bar && on.is_some() && on != open.anchor_in(ui)
                });
            self.close_popup();
            if !next {
                return;
            }
        }
        let button = match button {
            BTN_LEFT => PointerButton::Primary,
            BTN_RIGHT => PointerButton::Secondary,
            BTN_MIDDLE => PointerButton::Middle,
            _ => return,
        };
        let Some(surface) = self.shell.get_mut(id) else {
            return;
        };
        if let (Shown::Window(window), PointerButton::Primary) = (&surface.shown, button) {
            if surface.ui.hit(x, y).is_none() && surface.ui.in_title_bar(x, y) {
                if let Some(seat) = &self.pointer_seat {
                    window.move_(seat, serial);
                }
                return;
            }
        }
        let event = surface.ui.pointer_press(x, y, button);
        self.pressed_at = Some((x, y));
        self.changed(id, event);
        if button == PointerButton::Primary && !self.shell.exit {
            self.application.pressed(&mut self.shell, id, (x, y));
            // What the application changed is drawn, and the input method follows the focus.
            self.changed(id, None);
        }
        self.pressed_at = None;
    }

    /// Applies what the input method sent since the last `done`, in the protocol's order: the
    /// committed text replaces the preedit, then the new preedit is shown. A `done` that
    /// answers an older state sends no new state; the next one that answers the latest does.
    fn text_input_done(&mut self, serial: u32) {
        let (Pending { preedit, commit }, current) = self.ime.done(serial);
        let Some(id) = self
            .ime
            .entered
            .filter(|&id| !self.shell.dialogs.blocked(id))
        else {
            return;
        };
        let Some(surface) = self.shell.get_mut(id) else {
            return;
        };
        // The field keeps what it takes of the text: a text area its newlines.
        let event = commit.and_then(|text| surface.ui.commit(&text));
        let (preedit, cursor) = preedit.unwrap_or_default();
        let (preedit, cursor) = printable_preedit(&preedit, cursor);
        surface.ui.compose(&preedit, cursor);
        if current {
            self.changed(id, event);
        } else {
            self.update(id, event);
        }
    }

    /// Tells the application the keyboard entered or left `wl`, one of its surfaces.
    fn keyboard_moved(&mut self, wl: &wl_surface::WlSurface, focused: bool) {
        let Some(id) = self.shell.find(wl).map(|surface| surface.id) else {
            return;
        };
        if !focused {
            self.keyboard_lost(id);
        }
        self.application.keyboard(&mut self.shell, id, focused);
        self.draw_dirty();
    }

    /// A shortcut capture that records stops as its window `id`, or the dialog over it, loses
    /// the keyboard, as when the focus leaves it, and a key held back from repeating is let go.
    fn keyboard_lost(&mut self, id: SurfaceId) {
        for s in [id, self.shell.keys_of(id), self.shell.dialogs.topmost(id)] {
            if let Some(surface) = self.shell.get_mut(s) {
                surface.dirty |= surface.ui.keyboard_left();
            }
        }
    }

    /// The surface that takes the keys the compositor sends: the one it focused, the lock surface
    /// that takes the lock's keys ([`Shell::send_lock_keys_to`]), or the topmost dialog that
    /// blocks it, which the compositor may never focus.
    fn key_target(&self) -> Option<SurfaceId> {
        let id = self.shell.keys_of(self.keyboard_focus?);
        Some(self.shell.dialogs.topmost(id))
    }

    /// The surface a key goes to: an open menu's, whichever of the application's surfaces the
    /// compositor sends it to, or else [`App::key_target`]'s; none while a dialog blocks it.
    fn key_receiver(&self) -> Option<SurfaceId> {
        let target = match self.shell.popup {
            Some(open) if open.menu => Some(open.surface),
            _ => self.key_target(),
        };
        target.filter(|&id| !self.shell.dialogs.blocked(id))
    }

    /// Hands a key pressed or released to a shortcut capture that records on the surface it
    /// goes to, before it is read as a [`Key`]: the function keys and Ctrl with any letter,
    /// which no other widget takes, included (doc_settings.md SL5). The key is the keysym of its
    /// first level in the effective layout, whatever the modifiers made of it. Whether the
    /// capture took it, and neither the application nor the other widgets see it.
    fn record(&mut self, event: &KeyEvent, pressed: bool) -> bool {
        let modifiers = KeyModifiers::from(self.modifiers);
        let keysym = self.shell.layouts.base(event.raw_code, event.keysym);
        let Some(id) = self.key_receiver() else {
            return false;
        };
        let Some(ui) = self.shell.ui_mut(id) else {
            return false;
        };
        let taken = if pressed {
            ui.record_press(event.raw_code, keysym, modifiers)
        } else {
            ui.record_release(event.raw_code, keysym)
        };
        let Some(event) = taken else {
            return false;
        };
        self.changed(id, event);
        true
    }

    /// A key shows the ring (AX8's `:focus-visible`) on the surface `id` it goes to, and on the
    /// surface an open menu there was opened from, where the focus goes back when it closes: a
    /// menu a click opened shows no ring on its button, and the keys that work it show it there
    /// too (#2008).
    fn key_shows_ring(&mut self, id: SurfaceId) {
        let opener = self
            .shell
            .popup
            .filter(|open| open.surface == id)
            .map(|open| open.parent);
        for s in std::iter::once(id).chain(opener) {
            if let Some(surface) = self.shell.get_mut(s) {
                surface.ui.quiet_focus = None;
                surface.dirty = true;
            }
        }
    }

    /// A key held down: as pressed again, with the serial of its press, which the repeat does
    /// not carry, except the keys that act once per press.
    fn repeat(&mut self, event: KeyEvent) {
        // A shortcut capture that records takes no repeat, nor the widgets that of the key that
        // ended its combination.
        let receiver = self.key_receiver().and_then(|id| self.shell.ui(id));
        if receiver.is_some_and(|ui| ui.record_repeat(event.raw_code)) {
            return;
        }
        let focused = self
            .key_target()
            .and_then(|id| self.shell.ui(id))
            .and_then(|ui| Some((ui, ui.focus()?)));
        let in_field = focused.is_some_and(|(ui, id)| ui.field_text(id).is_some());
        let in_area =
            focused.is_some_and(|(ui, id)| matches!(ui.widget(id).kind, Kind::TextArea(_)));
        if !once_per_press(self.named(&event), self.modifiers.ctrl, in_field, in_area) {
            self.shell.grab.repeat();
            self.key(event, true);
            self.shell.grab.key(None);
        }
    }

    /// The keysym that names the key of `event` for a widget ([`named_key`], [`once_per_press`]).
    fn named(&self, event: &KeyEvent) -> Keysym {
        if self.modifiers.ctrl {
            self.shell.layouts.command(event.raw_code, event.keysym)
        } else {
            event.keysym
        }
    }

    /// Space released with `serial`: the surface the keys go to activates the widget it was
    /// pressed on ([`Ui::release_key`]), with the release's serial, the latest of the keyboard,
    /// for a popup the activation opens.
    fn space_released(&mut self, serial: u32) {
        let held = self
            .key_receiver()
            .filter(|&id| self.shell.ui(id).is_some_and(|ui| ui.space_held.is_some()));
        if let Some(id) = held {
            self.shell.grab.key(Some(serial));
            let event = self
                .shell
                .get_mut(id)
                .and_then(|surface| surface.ui.release_key(Key::Text(" ".into())));
            // An activation may raise no event and still change the widgets, as a shortcut
            // capture that starts recording or a submenu that slides in.
            self.changed(id, event);
            self.shell.grab.key(None);
        }
        self.shell.drop_space_holds();
    }

    /// A key pressed, or `repeat`ed as it is held down: a repeat fires no accelerator, which
    /// acts once per press.
    fn key(&mut self, event: KeyEvent, repeat: bool) {
        // Any key pressed but a modifier lets go of a Space held, whoever takes the key; Space
        // holds again below if a widget takes it.
        if lets_go_of_space(event.keysym) {
            self.shell.drop_space_holds();
        }
        let code = event.raw_code;
        if self.record(&event, true) {
            return;
        }
        let modifiers = KeyModifiers::from(self.modifiers);
        let base_keysym = self.shell.layouts.base(event.raw_code, event.keysym);
        let accel = crate::accelerator::key_from_keysym(base_keysym)
            .or_else(|| crate::accelerator::key_from_keysym(event.keysym))
            .map(|k| crate::Accelerator::new(modifiers, k));
        // Alt and Super leave a named key what it is, for a widget when no accelerator takes the
        // chord (`Ui::press_key`).
        let named = self.named(&event);
        let mut key = match named_key(named, self.modifiers.ctrl, self.modifiers.shift) {
            Some(key) => Some(key),
            None => match event.utf8 {
                Some(text) if !self.modifiers.ctrl && !text.chars().any(char::is_control) => {
                    Some(Key::Text(text))
                }
                Some(text) => {
                    forget(&mut Key::Text(text));
                    None
                }
                None => None,
            },
        };
        // Before a key that types nothing is dropped: a dead key, such as `'` of US-Intl, types
        // nothing on its press and is still a shortcut's key. Once per press: a shortcut held
        // does not act again at the repeat rate. The surface is the one the key goes to.
        let latin = (!repeat && (self.modifiers.alt || self.modifiers.logo))
            .then(|| self.shell.layouts.latin(event.raw_code))
            .flatten();
        if let (Some(latin), Some(id)) = (latin, self.key_receiver()) {
            if self.shell.get_mut(id).is_some()
                && self
                    .application
                    .shortcut(&mut self.shell, id, latin, modifiers)
            {
                self.hide_tooltip();
                // A key shows the ring, the application's hook's too (AX8's `:focus-visible`).
                self.key_shows_ring(id);
                self.changed(id, None);
                if let Some(ref mut k) = key {
                    forget(k);
                }
                return;
            }
        }
        if key.is_none() && accel.is_none() {
            return;
        }
        self.hide_tooltip();
        if key == Some(Key::Escape)
            && self
                .shell
                .popup
                .is_some_and(|p| p.dismissed_by(Dismiss::Escape))
        {
            if let Some(open) = self.shell.popup {
                self.key_shows_ring(open.surface);
            }
            self.close_popup();
            return;
        }
        // An open menu takes the keys, whichever of the application's surfaces the compositor
        // sends them to, and a blocked window's topmost dialog takes them from it.
        let Some(id) = self.key_receiver() else {
            if let Some(ref mut k) = key {
                forget(k);
            }
            return;
        };
        // A key shows the ring, the application's hook's too (AX8's `:focus-visible`).
        self.key_shows_ring(id);
        if let Some(ref mut k) = key {
            let plain = k.outside_a_field().or_else(|| k.control_arrow());
            if self.shell.get_mut(id).is_some()
                && self
                    .application
                    .key(&mut self.shell, id, plain.as_ref().unwrap_or(k), modifiers)
            {
                self.changed(id, None);
                return forget(k);
            }
        }
        let Some(surface) = self.shell.get_mut(id) else {
            if let Some(ref mut k) = key {
                forget(k);
            }
            return;
        };
        // A held chord whose press an accelerator took repeats nothing, not the bare key either.
        if repeat
            && accel
                .as_ref()
                .is_some_and(|a| surface.ui.accelerator_takes_first(a))
        {
            if let Some(ref mut k) = key {
                forget(k);
            }
            return;
        }
        let accel = accel.filter(|_| !repeat);
        let before = surface.ui.focus();
        let event = surface.ui.press_key(key, accel);
        let held = surface.ui.space_held.is_some();
        let after = surface.ui.focus();
        let tip = after.filter(|&w| surface.ui.tooltip(w).is_some());
        self.shell.space_code = held.then_some(code);
        self.changed(id, event);
        // The keyboard focus shows its widget's tooltip as the pointer does.
        if after != before {
            self.point_tooltip(tip.map(|w| (id, w)));
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        wl: &wl_surface::WlSurface,
        factor: i32,
    ) {
        let Some(surface) = self.shell.find(wl) else {
            return;
        };
        // The fractional scale, when there is one, is the scale.
        if surface.fractional.is_none() {
            surface.scale = factor.max(1) as f32;
            let resized;
            (surface.fill, resized) = resettle(&mut surface.ui, surface.scale, surface.fill);
            let id = surface.id;
            self.changed(id, resized);
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        wl: &wl_surface::WlSurface,
        time: u32,
    ) {
        let reduced = self.shell.reduced_motion;
        let Some(surface) = self.shell.find(wl) else {
            return;
        };
        surface.frame_pending = false;
        let id = surface.id;
        // The motion under way takes its next step, which this callback's time places.
        let ended = surface.motion.as_mut().is_some_and(|running| {
            let (pose, ended) = running.frame(time, reduced);
            surface.ui.pose = pose;
            surface.redraw = true;
            ended
        });
        if ended {
            surface.motion = None;
        }
        let redraw = surface.redraw;
        if ended {
            self.shell.settled.push(id);
        }
        if redraw {
            self.update(id, None);
        }
    }

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }

    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, output: wl_output::WlOutput) {
        self.output_seen(output);
    }

    fn update_output(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.output_seen(output);
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        let left = withdraw(&mut self.shell.outputs, &output);
        self.shell.lock_asked.retain(|o| *o != output);
        self.outputs.left(&output);
        if let Some(info) = left {
            self.application.output_left(&mut self.shell, &info);
        }
        for id in self.shell.solids.left(&output) {
            self.application.closed(&mut self.shell, id);
        }
        // One at a time: a surface of the output the application closes from
        // Application::closed is closed at its asking, and it is not told of it.
        lose_each(
            self,
            |app| {
                let mut on = app.shell.surfaces.iter();
                on.find(|s| s.output.as_ref() == Some(&output))
                    .map(|s| s.id)
            },
            App::lost,
        );
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(id) = self.shell.solids.closed(layer.wl_surface()) {
            return self.application.closed(&mut self.shell, id);
        }
        let Some(surface) = self.shell.find(layer.wl_surface()) else {
            return;
        };
        let id = surface.id;
        self.lost(id);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        if self
            .shell
            .solids
            .configure(layer.wl_surface(), configure.new_size)
        {
            return;
        }
        let Some(surface) = self.shell.find(layer.wl_surface()) else {
            return;
        };
        // Along a stretched axis the surface takes the size configured; along any other it
        // keeps its widgets' size whatever the compositor suggests. The surface keeps the size,
        // which each draw gives its widgets again: the application may replace them.
        surface.span = span_after(surface.span, surface.stretch, configure.new_size);
        let min = (surface.ui.min_width, surface.ui.min_height);
        (surface.ui.min_width, surface.ui.min_height) = spanned(min, surface.span);
        surface.configured = true;
        let id = surface.id;
        self.changed(id, None);
    }
}

impl SessionLockHandler for App {
    fn locked(&mut self, _: &Connection, _: &QueueHandle<Self>, _: SessionLock) {
        // The outputs show only the lock surfaces now, whether or not the compositor tells the
        // others that the keyboard left: a trusted field on any of them hides its characters.
        for surface in &mut self.shell.surfaces {
            surface.dirty |= surface.ui.hide_peek();
        }
        self.application.locked(&mut self.shell);
    }

    fn finished(&mut self, _: &Connection, _: &QueueHandle<Self>, lock: SessionLock) {
        // The protocol's answer: `unlock_and_destroy` for a lock that was confirmed, `destroy`,
        // as the last clone drops, for one that never was; then the lock surfaces close.
        lock.unlock();
        self.shell.session_lock = None;
        self.shell.close_lock_surfaces();
        self.closed_by_application();
        self.application.finished(&mut self.shell);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        lock_surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        _: u32,
    ) {
        let Some(surface) = self.shell.find(lock_surface.wl_surface()) else {
            return;
        };
        // Exactly the size configured, which smithay-client-toolkit has acknowledged.
        let (width, height) = configure.new_size;
        surface.ui.min_width = width as f32;
        surface.ui.min_height = height as f32;
        // The application lays its widgets out for a new size before the surface is drawn at it.
        let resized = (surface.size != (width, height)).then_some(Event::Resized { width, height });
        surface.size = (width, height);
        surface.configured = true;
        let id = surface.id;
        self.changed(id, resized);
    }
}

impl WindowHandler for App {
    /// As the window's Close button: ends the run, or asks the application
    /// ([`Application::close_ends_run`]), as for a dialog; a window a dialog blocks stays open
    /// with the dialog unanswered, as GTK's.
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        let Some(id) = self.shell.find(window.wl_surface()).map(|s| s.id) else {
            self.shell.exit |= self.application.close_ends_run();
            return;
        };
        match self.shell.dialogs.close_request(id) {
            CloseRequest::Dialog | CloseRequest::Exit => {
                self.update(id, Some(Event::Window(WindowButton::Close)))
            }
            CloseRequest::Ignored => {}
        }
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        window: &Window,
        configure: WindowConfigure,
        _: u32,
    ) {
        let Some(surface) = self.shell.find(window.wl_surface()) else {
            return;
        };
        // ponytail: once drawn, the title bar stays if the compositor later takes the
        // decorations over; no compositor of Athanor's switches modes on a mapped window.
        if configure.decoration_mode == DecorationMode::Client {
            surface.ui.add_title_bar();
        }
        // A window that takes the size configured fills it from its next layout, and its
        // application hears of a new size before the window is drawn at it.
        let resized;
        let scale = surface.scale;
        (surface.fill, resized) = settle(&mut surface.ui, scale, surface.fill, configure.new_size);
        surface.configured = true;
        let id = surface.id;
        self.changed(id, resized);
    }
}

impl PopupHandler for App {
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        popup: &Popup,
        configure: PopupConfigure,
    ) {
        // The popup keeps its widgets' size: the place is the compositor's, at its opening and
        // after each `Shell::refill`.
        let Some(id) = self
            .shell
            .find(popup.wl_surface())
            .map(|surface| surface.id)
        else {
            return;
        };
        // The middle of the widget it opened from, in the popup's own coordinates, for the
        // arrow of its island: the compositor may have slid the popup along the edge.
        let anchor = self
            .shell
            .popup
            .filter(|open| open.surface == id)
            .and_then(|open| {
                let parent = &self.shell.caught_up(open.parent)?.ui;
                Some(parent.widget(open.anchor_in(parent)?).rect)
            });
        let Some(surface) = self.shell.get_mut(id) else {
            return;
        };
        surface.configured = true;
        if let (Some(arrow), Some(r)) = (surface.ui.arrow.as_mut(), anchor) {
            let (x, y) = configure.position;
            arrow.at = match arrow.side {
                Some(Side::Left | Side::Right) => Some(r.y + r.h / 2.0 - y as f32),
                Some(_) => Some(r.center_x() - x as f32),
                None => None,
            };
        }
        self.changed(id, None);
    }

    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        let Some(surface) = self.shell.find(popup.wl_surface()) else {
            return;
        };
        let id = surface.id;
        if self.shell.popup.is_some_and(|p| p.surface == id) {
            self.close_popup();
        } else {
            self.close(id);
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        self.shell.seat = Some(seat.clone());
        self.clipboards.seat(qh, &seat);
        let result: Result<(), Error> = match capability {
            Capability::Keyboard if self.shell.keyboard.is_none() => {
                if let (Some(manager), None) = (&self.text_input_manager, &self.text_input) {
                    self.text_input = Some(manager.get_text_input(&seat, qh, TextInput));
                }
                self.seat
                    .get_keyboard_with_repeat(
                        qh,
                        &seat,
                        None,
                        self.loop_handle.clone(),
                        Box::new(|app: &mut App, keyboard, event| {
                            // The toolkit's timer outlives the keyboard when the seat loses it
                            // with a key held: a lost keyboard types nothing more.
                            if app.shell.keyboard.as_ref() == Some(keyboard) {
                                app.repeat(event);
                            }
                        }),
                    )
                    .map(|k| self.shell.keyboard = Some(k))
                    .map_err(Into::into)
            }
            Capability::Pointer if self.pointer.is_none() => {
                self.pointer_seat = Some(seat.clone());
                self.seat
                    .get_pointer(qh, &seat)
                    .map(|p| {
                        self.cursor_shape_device = self
                            .cursor_shape
                            .as_ref()
                            .map(|manager| manager.get_shape_device(&p, qh));
                        self.pointer = Some(p);
                    })
                    .map_err(Into::into)
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            self.fail(error);
        }
    }

    fn remove_capability(
        &mut self,
        conn: &Connection,
        qh: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Keyboard => {
                if let Some(keyboard) = self.shell.keyboard.take() {
                    keyboard.release();
                    // The leave the compositor no longer sends, for the toolkit alone (`leave`
                    // ignores a lost keyboard): it ends the timer of a key held down.
                    let focused = self.keyboard_focus.and_then(|id| self.shell.get_mut(id));
                    let surface = focused.map(|surface| surface.wl_surface().clone());
                    if let (Some(surface), Some(data)) =
                        (surface, keyboard.data::<KeyboardData<App, ()>>())
                    {
                        let leave = wl_keyboard::Event::Leave { serial: 0, surface };
                        data.event(self, &keyboard, leave, conn, qh);
                    }
                    self.released_keyboards.push(keyboard);
                }
                // No leave follows a released keyboard: the surface that had it loses it here.
                if let Some(id) = self.keyboard_focus {
                    self.keyboard_lost(id);
                    self.draw_dirty();
                }
                if self.shell.layouts.clear() {
                    self.application.layout_changed(&mut self.shell);
                }
            }
            Capability::Pointer => {
                if let Some(device) = self.cursor_shape_device.take() {
                    device.destroy();
                }
                if let Some(pointer) = self.pointer.take() {
                    pointer.release();
                }
            }
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        wl: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        let entered = self.shell.find(wl).map(|surface| surface.id);
        self.keyboard_focus = entered;
        // What the keyboard enters with comes in the modifiers that follow (`update_modifiers`).
        self.entering = entered;
        let takes = entered.map(|id| self.shell.keys_of(id));
        if let Some(ui) = takes.and_then(|id| self.shell.ui_mut(id)) {
            enter_focus(ui, false);
        }
        self.keyboard_moved(wl, true);
    }

    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        keyboard: &wl_keyboard::WlKeyboard,
        wl: &wl_surface::WlSurface,
        _: u32,
    ) {
        // What a lost keyboard leaves is done where it is lost (`remove_capability`).
        if self.shell.keyboard.as_ref() != Some(keyboard) {
            return;
        }
        // A closed popup's leave, which may come after its keyboard was handed back, leaves the
        // focus where it is.
        let left = self.shell.find(wl).map(|surface| surface.id);
        if self.entering == left {
            self.entering = None;
        }
        self.keyboard_focus = keyboard_after_leave(self.keyboard_focus, left);
        self.keyboard_moved(wl, false);
    }

    fn press_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.shell.grab.key(Some(serial));
        self.shell.input_surface = self.keyboard_focus;
        self.key(event, false);
        self.shell.grab.key(None);
    }

    fn repeat_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        event: KeyEvent,
    ) {
        self.repeat(event);
    }

    fn release_key(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        if !self.record(&event, false) && self.shell.space_code == Some(event.raw_code) {
            self.space_released(serial);
        }
    }

    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        modifiers: Modifiers,
        raw: RawModifiers,
        group: u32,
    ) {
        self.modifiers = modifiers;
        // A trusted password field with the focus shows Caps Lock's warning, or hides it.
        self.draw_dirty();
        if self.shell.layouts.group(group) {
            self.application.layout_changed(&mut self.shell);
        }
        if let Some(id) = self.keyboard_focus {
            let state = self
                .shell
                .layouts
                .split([raw.depressed, raw.latched, raw.locked]);
            // The first modifiers after the keyboard's enter tell what it entered with.
            if self.entering.take() == Some(id) {
                let takes = self.shell.keys_of(id);
                if let Some(surface) = self.shell.get_mut(takes) {
                    enter_focus(&mut surface.ui, navigates(&state));
                    surface.dirty = true;
                }
            }
            self.application.modifiers(&mut self.shell, id, state);
            self.draw_dirty();
        }
    }

    fn update_keymap(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        keymap: Keymap<'_>,
    ) {
        if self.shell.layouts.keymap(&keymap.as_string()) {
            self.application.layout_changed(&mut self.shell);
        }
    }
}

impl PointerHandler for App {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            match event.kind {
                PointerEventKind::Enter { serial } => {
                    if let Some(device) = &self.cursor_shape_device {
                        device.set_shape(serial, Shape::Default);
                    }
                }
                PointerEventKind::Leave { .. } => self.point_tooltip(None),
                _ => {}
            }
            // A parent a dialog blocks takes nothing but the pointer leaving it, nor does a menu
            // that waits for its place, whose new widgets are not the ones shown yet.
            let leaving = matches!(event.kind, PointerEventKind::Leave { .. });
            let open = self
                .shell
                .find(&event.surface)
                .map(|s| (s.id, s.configured));
            let blocked = !leaving
                && open.is_some_and(|(id, placed)| !placed || self.shell.dialogs.blocked(id));
            if let Some(surface) = self.shell.find(&event.surface).filter(|_| !blocked) {
                let id = surface.id;
                let at = (event.position.0 as f32, event.position.1 as f32);
                match event.kind {
                    PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                        self.pointer_moved(id, at.0, at.1);
                    }
                    PointerEventKind::Leave { .. } => {
                        let event = surface.ui.pointer_leave();
                        self.changed(id, event);
                    }
                    PointerEventKind::Press { button, serial, .. } => {
                        self.pointer_pressed(id, at, button, serial);
                    }
                    PointerEventKind::Release {
                        button: BTN_LEFT, ..
                    } => {
                        let event = surface
                            .ui
                            .pointer_release(at.0, at.1, PointerButton::Primary);
                        self.changed(id, event);
                    }
                    PointerEventKind::Axis {
                        horizontal,
                        vertical,
                        ..
                    } => {
                        let (changed, event) = axis(&mut surface.ui, at, horizontal, vertical);
                        self.hide_tooltip();
                        if changed {
                            self.changed(id, event);
                        }
                    }
                    _ => {}
                }
            }
            if let PointerEventKind::Enter { .. } | PointerEventKind::Leave { .. } = event.kind {
                if let Some(id) = self.shell.find(&event.surface).map(|s| s.id) {
                    let inside = matches!(event.kind, PointerEventKind::Enter { .. });
                    self.application.pointer(&mut self.shell, id, inside);
                    self.draw_dirty();
                }
            }
            // The press grabs no more once its button is up or the pointer has left, on any
            // surface, one closed since included.
            if matches!(
                event.kind,
                PointerEventKind::Release { .. } | PointerEventKind::Leave { .. }
            ) {
                self.shell.grab.released();
            }
        }
    }
}

/// The wheel or the touchpad turned at `at` on `ui`: the innermost scroll or text area under
/// the pointer takes the vertical axis, whether or not it moves, as GTK's scrolled window does,
/// and the widget under it gets what no scroll took, each axis on its own, as whole steps
/// ([`Ui::pointer_wheel`]). Whether the widgets changed, and the event.
fn axis(
    ui: &mut Ui,
    at: (f32, f32),
    horizontal: AxisScroll,
    vertical: AxisScroll,
) -> (bool, Option<Event>) {
    // wl_pointer's axis values are in surface coordinates: logical pixels.
    let taken = ui.scroll_under(at.0, at.1).is_some();
    let moved = ui.pointer_axis(at.0, at.1, vertical.absolute as f32);
    let steps = crate::widget::wheel::steps;
    let dx = steps(horizontal.value120, horizontal.discrete);
    let dy = if taken {
        0
    } else {
        steps(vertical.value120, vertical.discrete)
    };
    let event = ui.pointer_wheel(at.0, at.1, dx, dy);
    (moved || event.is_some(), event)
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(App);

impl TokenHandler for App {
    type RequestUdata = u64;

    fn new_token(&mut self, token: String, data: &RequestData<u64>) {
        match self.shell.take_waiting(data.udata) {
            Some(then) => then(Some(token)),
            None => self
                .application
                .activation_token(&mut self.shell, data.udata, token),
        }
    }
}

impl Shell {
    /// Asks the compositor to raise the open surface `id` with `token`, an xdg-activation-v1
    /// token another application asked for and gave this one, as
    /// `org.freedesktop.Application.Activate` gives it in `platform_data`. The compositor
    /// decides: a token it did not grant, or no longer honours, raises nothing, and nothing tells
    /// the application. `false` without the global, without an open surface `id`, or for a
    /// token the request cannot carry, one with a NUL or longer than 4079 bytes, the most one
    /// Wayland message holds:
    /// nothing was asked, and the caller goes on without raising it.
    pub fn activate_window(&mut self, id: SurfaceId, token: &str) -> bool {
        let surface = by_id(&self.surfaces, id, |s| s.id).map(Surface::wl_surface);
        activate(self.activation.as_ref(), surface, token)
    }
}

/// The item of `items` whose surface, as `id_of` reads it, is `id`.
fn by_id<T>(items: &[T], id: SurfaceId, id_of: impl Fn(&T) -> SurfaceId) -> Option<&T> {
    items.iter().find(|item| id_of(item) == id)
}

/// The longest token, in bytes, that xdg_activation_v1.activate carries.
// Header 8, length 4, token, NUL and padding to 4, surface 4: at most the 4096 bytes of a message.
pub const MAX_TOKEN_LEN: usize = 4096 - 8 - 4 - 4 - 1;

/// Asks `activation` to raise `surface` with `token`: whether there were both to ask with and
/// a token the request can carry. The request sends the token as a C string, and its
/// conversion panics on a NUL inside it; a token longer than [`MAX_TOKEN_LEN`] makes a message
/// the compositor refuses, and it ends the connection. Neither is ever asked with.
fn activate(
    activation: Option<&ActivationState>,
    surface: Option<&wl_surface::WlSurface>,
    token: &str,
) -> bool {
    let (Some(activation), Some(surface)) = (activation, surface) else {
        return false;
    };
    if token.contains('\0') || token.len() > MAX_TOKEN_LEN {
        return false;
    }
    activation.activate::<App>(surface, token.to_owned());
    true
}

/// The key a named keysym gives the focused widget, whatever Ctrl, Alt and Super add; `None`
/// for one whose text decides.
fn named_key(keysym: Keysym, ctrl: bool, shift: bool) -> Option<Key> {
    Some(match keysym {
        Keysym::Tab if shift => Key::BackTab,
        Keysym::Tab => Key::Tab,
        Keysym::ISO_Left_Tab => Key::BackTab,
        Keysym::Left if ctrl && shift => Key::SelectControlLeft,
        Keysym::Right if ctrl && shift => Key::SelectControlRight,
        Keysym::Home if ctrl && shift => Key::SelectControlHome,
        Keysym::End if ctrl && shift => Key::SelectControlEnd,
        Keysym::z | Keysym::Z if ctrl && shift => Key::Redo,
        Keysym::Left if shift => Key::SelectLeft,
        Keysym::Right if shift => Key::SelectRight,
        Keysym::Home if shift => Key::SelectHome,
        Keysym::End if shift => Key::SelectEnd,
        Keysym::Home if ctrl => Key::ControlHome,
        Keysym::End if ctrl => Key::ControlEnd,
        Keysym::BackSpace if ctrl => Key::ControlBackspace,
        Keysym::Delete if ctrl => Key::ControlDelete,
        Keysym::z | Keysym::Z if ctrl => Key::Undo,
        Keysym::Left if ctrl => Key::ControlLeft,
        Keysym::Right if ctrl => Key::ControlRight,
        Keysym::Up if ctrl => Key::ControlUp,
        Keysym::Down if ctrl => Key::ControlDown,
        Keysym::Left => Key::Left,
        Keysym::Right => Key::Right,
        Keysym::a | Keysym::A if ctrl => Key::SelectAll,
        Keysym::c | Keysym::C if ctrl => Key::Copy,
        Keysym::x | Keysym::X if ctrl => Key::Cut,
        Keysym::v | Keysym::V if ctrl => Key::Paste,
        Keysym::Up => Key::Up,
        Keysym::Down => Key::Down,
        Keysym::Home => Key::Home,
        Keysym::End => Key::End,
        Keysym::Page_Up => Key::PageUp,
        Keysym::Page_Down => Key::PageDown,
        Keysym::Return | Keysym::KP_Enter => Key::Enter,
        Keysym::BackSpace => Key::Backspace,
        Keysym::Delete => Key::Delete,
        Keysym::Escape => Key::Escape,
        Keysym::F10 if shift => Key::Menu,
        Keysym::Menu => Key::Menu,
        _ => return None,
    })
}

/// Whether a key pressed while Space is held cancels Space's activation at its release: any key
/// but a modifier, as GTK has it, so that Shift, Ctrl, Alt, Caps Lock or Super pressed meanwhile
/// leaves the activation armed.
fn lets_go_of_space(keysym: Keysym) -> bool {
    !keysym.is_modifier_key()
}

/// Whether a key held down acts only at its press, not as it repeats: Enter outside a text
/// area and Space outside a field, which activate (Space at its release), Ctrl+C, Ctrl+X and
/// Ctrl+V, which copy, cut and paste once per press, the Menu key and F10, which open a context
/// menu, and Escape, which closes it.
fn once_per_press(keysym: Keysym, ctrl: bool, in_field: bool, in_area: bool) -> bool {
    match keysym {
        Keysym::Return | Keysym::KP_Enter => !in_area,
        Keysym::space => !in_field || ctrl,
        Keysym::c | Keysym::C | Keysym::x | Keysym::X | Keysym::v | Keysym::V => ctrl,
        // The field's menu takes the keys once open: a repeat would reach it as a context-menu
        // event of the item in focus.
        Keysym::Menu | Keysym::F10 => true,
        // A held Escape closes the menu once: a repeat would reach the surface under it as
        // `Event::Escape`, which closes a dialog the user only meant to leave the menu of.
        Keysym::Escape => true,
        _ => false,
    }
}

/// Forgets the settling of a motion of `id` that a new one replaces, so that the application
/// is not told of it during the new one, and queues `id` once if the new motion `ended` at once.
/// Focuses the first control of a surface the keyboard enters (AX7), as GTK's at map. Entered
/// by a key, as Ctrl+Alt+Tab with its keys still held ([`navigates`]), it shows the ring at
/// once, as a bar or dock that holds the keyboard does; entered with no key held, as at map,
/// the ring waits for the first key (AX8's `:focus-visible`).
fn enter_focus(ui: &mut Ui, by_key: bool) {
    if let Some(first) = focus::on_enter(ui) {
        ui.focus_quietly(first);
    }
    if by_key {
        ui.quiet_focus = None;
    }
}

/// Whether the modifiers the keyboard enters a surface with say a key moved it there: Control
/// and Mod1 held, by whichever keys give them (Meta too, under xkb's `altwin:meta_alt`), as
/// Sulphur reads its binding of Ctrl+Alt+Tab, its one default that sends the keyboard to a
/// surface (AX7); it keeps the Tab and forwards the modifiers. Any other key held was pressed on
/// the surface the keyboard left, as the Escape that closed the launcher over the bar, or the
/// Super of Super+A that closed the library, and moved nothing here (#2008). A focus cycle the
/// user binds to another chord, Super+Tab say, reaches the surface as Super+A leaves it: the
/// client cannot tell them apart, and the ring waits for the first key there.
fn navigates(state: &ModifierState) -> bool {
    let held = [state.depressed, state.latched, state.locked];
    held.iter().any(|m| m.ctrl) && held.iter().any(|m| m.alt)
}

fn requeue(settled: &mut Vec<SurfaceId>, id: SurfaceId, ended: bool) {
    settled.retain(|s| *s != id);
    if ended {
        settled.push(id);
    }
}

mod frames;
mod globals;
mod solid;

use frames::Frames;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widget::Priority;

    use smithay_client_toolkit::reexports::calloop::{
        self,
        ping::{make_ping, PingError, PingSource},
    };

    /// A ping that records each dispatch, as a source of `run_with_both` would act on one.
    struct Counted {
        ping: PingSource,
        dispatched: std::rc::Rc<std::cell::Cell<u32>>,
    }

    impl EventSource for Counted {
        type Event = ();
        type Metadata = ();
        type Ret = ();
        type Error = PingError;

        fn process_events<F>(
            &mut self,
            readiness: calloop::Readiness,
            token: calloop::Token,
            _: F,
        ) -> Result<calloop::PostAction, Self::Error>
        where
            F: FnMut((), &mut ()),
        {
            let dispatched = &self.dispatched;
            self.ping.process_events(readiness, token, |(), &mut ()| {
                dispatched.set(dispatched.get() + 1);
            })
        }

        fn register(
            &mut self,
            poll: &mut calloop::Poll,
            factory: &mut calloop::TokenFactory,
        ) -> calloop::Result<()> {
            self.ping.register(poll, factory)
        }

        fn reregister(
            &mut self,
            poll: &mut calloop::Poll,
            factory: &mut calloop::TokenFactory,
        ) -> calloop::Result<()> {
            self.ping.reregister(poll, factory)
        }

        fn unregister(&mut self, poll: &mut calloop::Poll) -> calloop::Result<()> {
            self.ping.unregister(poll)
        }
    }

    /// The two sources of `run_with_both` each reach the loop on their own: a wake-up of either
    /// dispatches it, and the other is left alone.
    #[test]
    fn both_sources_are_dispatched_each_on_its_own() {
        let mut event_loop: EventLoop<'static, ()> = EventLoop::try_new().expect("a loop");
        let mut pings = Vec::new();
        let mut counts = Vec::new();
        for _ in 0..2 {
            let (ping, source) = make_ping().expect("a ping");
            let dispatched = std::rc::Rc::new(std::cell::Cell::new(0));
            insert(
                &event_loop.handle(),
                Counted {
                    ping: source,
                    dispatched: dispatched.clone(),
                },
            )
            .expect("inserted");
            pings.push(ping);
            counts.push(dispatched);
        }
        let turn = |event_loop: &mut EventLoop<'static, ()>| {
            event_loop
                .dispatch(Some(std::time::Duration::from_millis(100)), &mut ())
                .expect("a turn");
        };
        pings[1].ping();
        turn(&mut event_loop);
        assert_eq!(
            (counts[0].get(), counts[1].get()),
            (0, 1),
            "the second alone"
        );
        pings[0].ping();
        turn(&mut event_loop);
        assert_eq!(
            (counts[0].get(), counts[1].get()),
            (1, 1),
            "then the first alone"
        );
    }

    /// A motion during a drag of an output draws the surface again, so that the output follows
    /// the pointer on screen; the drag raises no event until the release (doc_settings.md SL7).
    #[test]
    fn a_motion_during_an_output_drag_redraws() {
        use crate::{ArrangementText, OutputRect, PointerButton};
        let mut ui = Ui::new("Displays", Theme::default(), false);
        let outputs = [("1", 0), ("2", 1920)].map(|(label, x)| OutputRect {
            label: label.to_owned(),
            x,
            y: 0,
            width: 1920,
            height: 1080,
        });
        let Some(id) = ui.output_arrangement(
            Ui::ROOT,
            "Arrangement",
            &outputs,
            &ArrangementText::default(),
        ) else {
            panic!("the arrangement was refused");
        };
        ui.layout();
        let Some(&output) = ui.widget(id).children.get(1) else {
            panic!("no second output");
        };
        let r = ui.widget(output).rect;
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        assert_eq!(ui.pointer_press(x, y, PointerButton::Primary), None);
        assert_eq!(
            moved(&mut ui, x - 30.0, y + 10.0),
            (None, true),
            "past the threshold"
        );
        assert_eq!(moved(&mut ui, x - 40.0, y + 10.0), (None, true), "and on");
    }

    /// An output withdrawn gives its info once, for one `output_left`, and the others stay.
    #[test]
    fn an_output_withdrawn_gives_its_info_once() {
        let mut outputs = vec![(1, "first"), (2, "second")];
        assert_eq!(withdraw(&mut outputs, &1), Some("first"));
        assert_eq!(withdraw(&mut outputs, &1), None, "once");
        assert_eq!(outputs, vec![(2, "second")]);
    }
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use wayland_client::globals::BindError;
    use wayland_client::protocol::wl_registry;
    use wayland_client::EventQueue;

    /// An announcement waits for a surface's adapter while it is not active, which the first
    /// tree it is given marks, and no longer than [`Hold::LIMIT`]: with no assistive technology
    /// running, the adapter never activates (#1267).
    #[test]
    fn an_announcement_waits_for_the_adapter_to_activate_a_bounded_time() {
        let (bus, receiver) = channel::channel();
        let initial = Arc::new(Mutex::new(None));
        let hold = Hold {
            active: Arc::new(AtomicBool::new(false)),
            until: Instant::now() + Hold::LIMIT,
            held: None,
        };
        let mut activation = Activation {
            id: SurfaceId(0),
            initial: Arc::clone(&initial),
            active: Arc::clone(&hold.active),
            bus,
        };
        assert!(hold.waiting());
        assert!(activation.request_initial_tree().is_none());
        assert!(
            hold.waiting(),
            "a surface out of the tree activates nothing"
        );
        let mut ui = Ui::new("Battery", Theme::default(), false);
        ui.layout();
        if let Ok(mut tree) = initial.lock() {
            *tree = Some(tree_update(&ui, 1.0));
        }
        assert!(activation.request_initial_tree().is_some());
        assert!(!hold.waiting(), "active: heard at once");
        assert!(activation.request_initial_tree().is_some());
        let sent: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
        assert!(
            matches!(sent.as_slice(), [FromBus::Activated(SurfaceId(0))]),
            "the event loop hears of the activation once"
        );
        let stale = Hold {
            active: Arc::new(AtomicBool::new(false)),
            until: Instant::now(),
            held: None,
        };
        assert!(!stale.waiting(), "never active: the announcement goes");
    }

    /// An announcement a publish held for an adapter not active yet is published at its
    /// activation within [`Hold::LIMIT`], and dropped past it, stale (#1267).
    #[test]
    fn an_announcement_held_past_the_limit_is_dropped_at_the_activation() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        ui.layout();
        let mut hold = Hold {
            active: Arc::new(AtomicBool::new(false)),
            until: Instant::now() + Hold::LIMIT,
            held: None,
        };
        ui.announce("Charging", Priority::Polite);
        assert_eq!(hold.updates(&mut ui, 1.0, true).len(), 1, "not heard yet");
        assert!(hold.held.is_some() && ui.announcement.is_some());
        hold.active.store(true, Ordering::Release);
        assert!(hold.activated(&mut ui), "within the limit: published");
        hold.until = Instant::now();
        assert!(!hold.activated(&mut ui), "past the limit: stale");
        assert!(ui.announcement.is_none() && hold.held.is_none());
    }

    /// An announcement that replaces one a publish held, asked for past [`Hold::LIMIT`] just
    /// before the adapter activates, was held by no publish: the activation publishes it.
    #[test]
    fn an_announcement_replacing_a_held_one_past_the_limit_is_published_at_the_activation() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        ui.layout();
        let mut hold = Hold {
            active: Arc::new(AtomicBool::new(false)),
            until: Instant::now() + Hold::LIMIT,
            held: None,
        };
        ui.announce("Charging", Priority::Polite);
        assert_eq!(hold.updates(&mut ui, 1.0, true).len(), 1, "not heard yet");
        hold.until = Instant::now();
        ui.announce("Charged", Priority::Polite);
        hold.active.store(true, Ordering::Release);
        assert!(hold.activated(&mut ui), "replaced: published");
        assert_eq!(
            hold.updates(&mut ui, 1.0, true).len(),
            2,
            "added, then removed"
        );
        assert!(ui.announcement.is_none() && hold.held.is_none());
    }

    /// An announcement asked for on a surface older than [`Hold::LIMIT`], just before its
    /// adapter activates, was held by no publish: the activation publishes it, as a live region.
    #[test]
    fn a_fresh_announcement_on_an_old_surface_is_published_at_the_activation() {
        let mut ui = Ui::new("Battery", Theme::default(), false);
        ui.layout();
        let mut hold = Hold {
            active: Arc::new(AtomicBool::new(true)),
            until: Instant::now(),
            held: None,
        };
        ui.announce("Charging", Priority::Polite);
        assert!(hold.activated(&mut ui), "fresh: published");
        assert_eq!(
            hold.updates(&mut ui, 1.0, true).len(),
            2,
            "added, then removed"
        );
        assert!(ui.announcement.is_none() && hold.held.is_none());
    }

    /// An application's key hook reads Ctrl+Up as Up with Ctrl held, as the launcher's results
    /// move with Ctrl+Up and Ctrl+Down: a calendar alone reads Ctrl+arrow apart.
    /// Entered at map, a surface focuses its first control without its ring; entered by a key,
    /// as Ctrl+Alt+Tab, the ring shows at once, on the focus it kept too.
    #[test]
    fn a_surface_entered_by_a_key_shows_its_ring_at_once() {
        let mut ui = Ui::new("Bar", Theme::default(), false);
        let first = ui.add(Ui::ROOT, Kind::Button("Workspaces".into()));
        ui.add(Ui::ROOT, Kind::Button("Clock".into()));
        ui.layout();
        enter_focus(&mut ui, false);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(first), Some(first)));
        enter_focus(&mut ui, true);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(first), None));
        let mut ui = Ui::new("Bar", Theme::default(), false);
        let first = ui.add(Ui::ROOT, Kind::Button("Workspaces".into()));
        ui.layout();
        enter_focus(&mut ui, true);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(first), None));
    }

    /// A click focuses a bar's control without its ring, the one the keyboard's ring was on
    /// too, and the first key afterwards shows it; a field shows its ring however it took the
    /// focus (AX8's `:focus-visible`, #2008).
    #[test]
    fn a_click_focuses_without_the_ring_until_a_key() {
        let mut ui = Ui::new("Bar", Theme::default(), false);
        let first = ui.add(Ui::ROOT, Kind::Button("Applications".into()));
        let clock = ui.add(Ui::ROOT, Kind::Button("Clock".into()));
        let field = ui.field(Ui::ROOT, "Search", "");
        ui.layout();
        let at = |ui: &Ui, id: WidgetId| {
            let r = ui.widget(id).rect;
            (r.x + r.w / 2.0, r.y + r.h / 2.0)
        };
        let (x, y) = at(&ui, first);
        ui.pointer_press(x, y, PointerButton::Primary);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(first), Some(first)));
        ui.press_key(Some(Key::Tab), None);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(clock), None));
        let (x, y) = at(&ui, clock);
        ui.pointer_press(x, y, PointerButton::Primary);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(clock), Some(clock)));
        let (x, y) = at(&ui, field);
        ui.pointer_press(x, y, PointerButton::Primary);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(field), None));
    }

    /// A field the keyboard's enter focused without its ring, as the launcher's at map, shows
    /// it at a click (AX8, #2008).
    #[test]
    fn a_click_on_a_field_focused_quietly_shows_its_ring() {
        let mut ui = Ui::new("Launcher", Theme::default(), false);
        let field = ui.field(Ui::ROOT, "Search", "");
        ui.layout();
        enter_focus(&mut ui, false);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(field), Some(field)));
        let r = ui.widget(field).rect;
        ui.pointer_press(r.x + r.w / 2.0, r.y + r.h / 2.0, PointerButton::Primary);
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(field), None));
    }

    /// Ctrl+Alt+Tab reaches the surface it moves to with Control and Mod1 held, and not the Tab
    /// the compositor took: the ring shows at once, the two locked or latched by sticky keys too.
    /// The Escape that closed the launcher over the bar after a click on it, which holds no
    /// modifier, the Super of Super+A that closed the library, and Alt alone, of Alt+F4, were
    /// pressed there, and show none (#2008).
    #[test]
    fn only_ctrl_and_alt_held_show_the_ring_at_the_keyboards_enter() {
        let mods = |ctrl, alt, logo| KeyModifiers {
            ctrl,
            alt,
            logo,
            ..KeyModifiers::default()
        };
        let held = |ctrl, alt, logo| ModifierState {
            depressed: mods(ctrl, alt, logo),
            ..ModifierState::default()
        };
        assert!(navigates(&held(true, true, false)));
        assert!(navigates(&held(true, true, true)));
        let sticky = ModifierState {
            latched: mods(true, false, false),
            locked: mods(false, true, false),
            ..ModifierState::default()
        };
        assert!(navigates(&sticky), "latched Control, locked Mod1");
        for (ctrl, alt, logo) in [
            (false, false, false),
            (false, false, true),
            (false, true, false),
            (true, false, false),
            (false, true, true),
            (true, false, true),
        ] {
            assert!(!navigates(&held(ctrl, alt, logo)), "{ctrl} {alt} {logo}");
        }
        let mut ui = Ui::new("Bar", Theme::default(), false);
        let first = ui.add(Ui::ROOT, Kind::Button("Applications".into()));
        ui.layout();
        let r = ui.widget(first).rect;
        ui.pointer_press(r.x + r.w / 2.0, r.y + r.h / 2.0, PointerButton::Primary);
        enter_focus(&mut ui, navigates(&held(false, false, false)));
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(first), Some(first)));
        enter_focus(&mut ui, navigates(&held(true, true, false)));
        assert_eq!((ui.focus(), ui.quiet_focus), (Some(first), None));
    }

    #[test]
    fn an_application_reads_ctrl_with_an_arrow_as_the_arrow() {
        let arrows = [
            (Key::ControlLeft, Key::Left),
            (Key::ControlRight, Key::Right),
            (Key::ControlUp, Key::Up),
            (Key::ControlDown, Key::Down),
        ];
        for (held, arrow) in arrows {
            assert_eq!(held.control_arrow(), Some(arrow));
        }
        assert_eq!(Key::Up.control_arrow(), None, "an arrow is itself");
        assert_eq!(Key::Text("a".into()).control_arrow(), None);
    }

    /// The keys a field edits with, and what an application's hook reads in their place: the
    /// keys it read before a field told them apart.
    #[test]
    fn a_field_has_the_editing_keys_and_an_application_reads_the_plain_ones() {
        let keys = [
            (Keysym::Home, false, true, Key::SelectHome, Key::Home),
            (Keysym::End, false, true, Key::SelectEnd, Key::End),
            (Keysym::Home, true, false, Key::ControlHome, Key::Home),
            (Keysym::End, true, false, Key::ControlEnd, Key::End),
            (Keysym::Home, true, true, Key::SelectControlHome, Key::Home),
            (Keysym::End, true, true, Key::SelectControlEnd, Key::End),
            (
                Keysym::Left,
                true,
                true,
                Key::SelectControlLeft,
                Key::SelectLeft,
            ),
            (
                Keysym::Right,
                true,
                true,
                Key::SelectControlRight,
                Key::SelectRight,
            ),
            (
                Keysym::BackSpace,
                true,
                false,
                Key::ControlBackspace,
                Key::Backspace,
            ),
            (Keysym::Delete, true, false, Key::ControlDelete, Key::Delete),
        ];
        for (keysym, ctrl, shift, key, plain) in keys {
            assert_eq!(named_key(keysym, ctrl, shift), Some(key.clone()));
            assert_eq!(key.outside_a_field(), Some(plain), "{key:?}");
        }
        for (keysym, shift, key) in [
            (Keysym::z, false, Key::Undo),
            (Keysym::Z, false, Key::Undo),
            (Keysym::Z, true, Key::Redo),
            (Keysym::z, true, Key::Redo),
        ] {
            assert_eq!(named_key(keysym, true, shift), Some(key));
            assert_eq!(named_key(keysym, false, shift), None, "a letter is typed");
        }
        assert_eq!(named_key(Keysym::Home, false, false), Some(Key::Home));
        assert_eq!(Key::Home.outside_a_field(), None);
        assert_eq!(Key::Undo.outside_a_field(), None);
    }

    #[test]
    fn a_turn_no_scroll_takes_reaches_the_widget_as_whole_steps_and_each_axis_apart() {
        let mut ui = Ui::new("Tray", Theme::default(), false);
        let scroll = ui.scroll(Ui::ROOT, 40.0);
        for n in 0..20 {
            ui.add(scroll, Kind::Button(format!("Line {n}")));
        }
        let item = ui.add(Ui::ROOT, Kind::Button("Item".into()));
        ui.layout();
        let r = ui.widget(item).rect;
        let at = (r.x + 1.0, r.y + 1.0);
        let turn = |value120, absolute| AxisScroll {
            absolute,
            value120,
            ..AxisScroll::default()
        };
        let none = AxisScroll::default();
        // A high resolution wheel sends a quarter of a notch per event.
        for _ in 0..3 {
            assert_eq!(axis(&mut ui, at, none, turn(30, 3.75)), (false, None));
        }
        let step = Event::Wheel {
            widget: item,
            dx: 0,
            dy: 1,
        };
        assert_eq!(axis(&mut ui, at, none, turn(30, 3.75)), (true, Some(step)));
        // The deprecated discrete count, from an older compositor.
        let old = AxisScroll {
            discrete: -1,
            ..turn(0, -15.0)
        };
        let up = Event::Wheel {
            widget: item,
            dx: 0,
            dy: -1,
        };
        assert_eq!(axis(&mut ui, at, none, old), (true, Some(up)));
        // Over the scroll, the scroll takes the vertical axis, and the horizontal one is kept.
        let s = ui.widget(scroll).rect;
        let over = (s.x + 1.0, s.y + 1.0);
        let (moved, event) = axis(&mut ui, over, turn(120, 15.0), turn(120, 15.0));
        assert!(moved, "the scroll follows");
        assert!(
            matches!(event, Some(Event::Wheel { dx: 1, dy: 0, .. })),
            "the vertical turn the scroll took reaches no widget: {event:?}"
        );
    }

    /// A turn of `value120` 120ths of a notch, `absolute` logical pixels.
    fn turn(value120: i32, absolute: f64) -> AxisScroll {
        AxisScroll {
            absolute,
            value120,
            ..AxisScroll::default()
        }
    }

    #[test]
    fn a_scroll_at_its_end_takes_the_vertical_turn() {
        let none = AxisScroll::default();
        // At offset 0, a turn up over a button inside moves nothing and reaches no widget.
        let mut ui = Ui::new("Tray", Theme::default(), false);
        let scroll = ui.scroll(Ui::ROOT, 40.0);
        let first = ui.add(scroll, Kind::Button("Line 0".into()));
        for n in 1..20 {
            ui.add(scroll, Kind::Button(format!("Line {n}")));
        }
        ui.layout();
        let r = ui.widget(first).rect;
        assert_eq!(
            axis(&mut ui, (r.x + 1.0, r.y + 1.0), none, turn(-120, -15.0)),
            (false, None)
        );
    }

    #[test]
    fn a_scroll_whose_content_fits_takes_the_vertical_turn() {
        let none = AxisScroll::default();
        let mut ui = Ui::new("Tray", Theme::default(), false);
        let scroll = ui.scroll(Ui::ROOT, 400.0);
        let only = ui.add(scroll, Kind::Button("Only".into()));
        ui.layout();
        let r = ui.widget(only).rect;
        let at = (r.x + 1.0, r.y + 1.0);
        assert_eq!(axis(&mut ui, at, none, turn(120, 15.0)), (false, None));
        assert_eq!(axis(&mut ui, at, none, turn(-120, -15.0)), (false, None));
    }

    #[test]
    fn a_window_that_is_not_resizable_takes_its_minimum_as_its_maximum() {
        let mut ui = Ui::new("Fixed", crate::Theme::default(), false);
        assert_eq!(
            max_size(&ui, (420, 300)),
            None,
            "a window is resizable by default"
        );
        ui.resizable = false;
        assert_eq!(max_size(&ui, (420, 300)), Some((420, 300)));
    }

    /// A window's Close ends the run by default, as for every application before SL1, and never
    /// a dialog's; an application that answers its windows' Close keeps the run after the last
    /// one (toolkit_window_check.py runs both under a compositor).
    #[test]
    fn a_windows_close_ends_the_run_unless_its_application_answers_it() {
        struct Plain;
        impl Application for Plain {
            fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}
        }
        assert!(Plain.close_ends_run(), "the default is unchanged");
        assert!(closes_run(false, true));
        // A dialog's Close is its application's, and so is a window's of a resident one.
        assert!(!closes_run(true, true));
        assert!(!closes_run(false, false));
        assert!(!closes_run(true, false));
    }

    #[test]
    fn a_drop_down_menu_is_bounded_by_its_output_else_the_shortest_one() {
        assert_eq!(
            menu_max_height(Some(1080.0), &[720.0, 1080.0], 40),
            Some(1080.0),
            "its own"
        );
        assert_eq!(
            menu_max_height(None, &[1440.0, 720.0, 1080.0], 40),
            Some(720.0),
            "a window, or a layer surface the compositor placed"
        );
        assert_eq!(
            menu_max_height(Some(0.0), &[0.0, 900.0], 40),
            Some(900.0),
            "0 is unknown"
        );
        assert_eq!(
            menu_max_height(None, &[], 40),
            Some(40.0),
            "no output: the surface"
        );
        assert_eq!(menu_max_height(None, &[0.0], 0), None, "nothing known");
    }

    /// The path of a choice in a drop-down's menu, as the driver runs it: the item activated in
    /// the menu, its event routed, then the item's index chosen in the drop-down.
    #[test]
    fn an_item_activated_in_a_drop_down_menu_chooses_it_and_a_cancel_chooses_nothing() {
        let mut ui = Ui::new("t", Theme::default(), false);
        let players = ui.drop_down(Ui::ROOT, "Media player", &["Firefox", "Spotify"], 0);
        let empty = ui.drop_down(Ui::ROOT, "Nothing", &[], 0);
        let opened = ui.activate(players).map(|event| route(&ui, event, false));
        assert_eq!(opened, Some(Route::DropDown(players)));
        let kept = ui.activate(empty).map(|event| route(&ui, event, false));
        assert_eq!(kept, Some(Route::Kept), "an empty drop-down opens nothing");
        let Some((mut menu, items)) = ui.drop_down_menu(players, None) else {
            unreachable!("a drop-down with items opens a menu");
        };
        let open = OpenPopup::opened(0, players, 1, &mut ui, &mut menu, true);
        let (spotify, index) = items[1];
        let routed = menu
            .activate(spotify)
            .map(|event| route(&menu, event, true));
        assert_eq!(routed, Some(Route::Chosen(spotify)));
        open.closed(&mut ui);
        assert_eq!(ui.choose(players, index), Some(Event::Changed(players)));
        assert_eq!(ui.chosen(players), Some(1));
        // Escape, or a press outside, closes the menu and chooses nothing.
        let Some((mut menu, _)) = ui.drop_down_menu(players, None) else {
            unreachable!("a drop-down with items opens a menu");
        };
        let open = OpenPopup::opened(0, players, 1, &mut ui, &mut menu, true);
        assert!(open.dismissed_by(Dismiss::Escape) && open.dismissed_by(Dismiss::Press(0)));
        assert!(!open.dismissed_by(Dismiss::Press(1)), "a press in the menu");
        open.closed(&mut ui);
        assert_eq!(ui.chosen(players), Some(1));
        assert_eq!(route(&menu, Event::Escape, true), Route::Kept);
        assert_eq!(
            route(&ui, Event::Escape, false),
            Route::Application(Event::Escape)
        );
    }

    #[test]
    fn a_new_motion_forgets_the_settling_of_the_one_it_replaces() {
        let (a, b) = (SurfaceId(1), SurfaceId(2));
        // A motion of `a` ended this turn; a new one under way replaces it.
        let mut settled = vec![a, b];
        requeue(&mut settled, a, false);
        assert_eq!(settled, [b]);
        // Two motions that end at once: `a` settles once.
        requeue(&mut settled, a, true);
        requeue(&mut settled, a, true);
        assert_eq!(settled, [b, a]);
    }

    #[test]
    fn a_surface_moved_again_within_a_batch_is_reported_once_on_the_next_turn() {
        let (a, b) = (SurfaceId(1), SurfaceId(2));
        // Reporting `a` replaces `b`, settled in the same batch, by an instantaneous motion.
        let mut state = (Vec::new(), Vec::new());
        let turn = |state: &mut (Vec<SurfaceId>, Vec<SurfaceId>), batch| {
            settle_each(
                state,
                batch,
                |s| &s.0,
                |_, _| true,
                |s, id| {
                    s.1.push(id);
                    if id == a {
                        requeue(&mut s.0, b, true);
                    }
                },
            );
        };
        turn(&mut state, vec![a, b]);
        assert_eq!(
            state.1,
            [a],
            "b is not reported with the batch that moved it"
        );
        let next = std::mem::take(&mut state.0);
        turn(&mut state, next);
        assert_eq!(state.1, [a, b], "b is reported once, on the next turn");
        assert!(state.0.is_empty());
    }

    #[test]
    fn the_loop_does_not_block_while_a_surface_is_queued() {
        assert_eq!(wait(true), Some(std::time::Duration::ZERO));
        assert_eq!(wait(false), None);
    }

    #[test]
    fn named_keys_reach_the_widget_whatever_alt_and_super_do() {
        // With Alt or Super held, Tab, Enter and Escape once reached nothing.
        assert_eq!(named_key(Keysym::Tab, false, false), Some(Key::Tab));
        assert_eq!(named_key(Keysym::Tab, false, true), Some(Key::BackTab));
        assert_eq!(named_key(Keysym::Return, false, false), Some(Key::Enter));
        assert_eq!(named_key(Keysym::KP_Enter, false, false), Some(Key::Enter));
        assert_eq!(named_key(Keysym::Escape, false, false), Some(Key::Escape));
        assert_eq!(named_key(Keysym::Left, false, false), Some(Key::Left));
        assert_eq!(named_key(Keysym::a, true, false), Some(Key::SelectAll));
        // Ctrl+Tab moves focus as Tab does, out of a text area too; a letter is its text.
        assert_eq!(named_key(Keysym::Tab, true, false), Some(Key::Tab));
        assert_eq!(
            named_key(Keysym::ISO_Left_Tab, true, true),
            Some(Key::BackTab)
        );
        assert_eq!(named_key(Keysym::f, false, false), None);
    }

    #[test]
    fn a_held_key_acts_again_but_the_clipboard_keys_and_the_activating_ones() {
        let once = |keysym, ctrl| once_per_press(keysym, ctrl, true, false);
        assert!(!once(Keysym::Right, false), "an arrow repeats");
        assert!(!once(Keysym::Right, true));
        assert!(!once(Keysym::c, false), "a letter repeats");
        assert!(
            !once(Keysym::a, true),
            "Ctrl+A selecting all again changes nothing"
        );
        for keysym in [
            Keysym::c,
            Keysym::C,
            Keysym::x,
            Keysym::X,
            Keysym::v,
            Keysym::V,
        ] {
            assert!(once(keysym, true), "{keysym:?}");
        }
        // Enter breaks lines in a text area and activates once elsewhere; Space activates once
        // outside a field.
        assert!(once_per_press(Keysym::Return, false, true, false));
        assert!(!once_per_press(Keysym::Return, false, true, true));
        assert!(once_per_press(Keysym::space, false, false, false));
        assert!(!once_per_press(Keysym::space, false, true, false));
        // A held Menu key or Shift+F10 opens the field's menu once, and does not repeat into it.
        assert!(once(Keysym::Menu, false));
        assert!(once(Keysym::F10, false));
        // A held Escape closes the menu, and does not repeat into the surface's escape.
        assert!(once(Keysym::Escape, false));
        assert!(once_per_press(Keysym::Escape, false, false, false));
    }

    /// Space down, Shift down, Space up activates, as with GTK: a modifier pressed while Space
    /// is held keeps the activation armed, and reaches no widget that would cancel it; any
    /// other key cancels it.
    #[test]
    fn a_modifier_pressed_while_space_is_held_keeps_its_activation() {
        let mut ui = Ui::new("Space", Theme::default(), false);
        let button = ui.add(Ui::ROOT, Kind::Button("Button".into()));
        ui.layout();
        ui.set_focus(Some(button));
        let modifiers = [
            Keysym::Shift_L,
            Keysym::Shift_R,
            Keysym::Control_L,
            Keysym::Alt_L,
            Keysym::Caps_Lock,
            Keysym::Super_L,
            Keysym::ISO_Level3_Shift,
        ];
        for modifier in modifiers {
            assert_eq!(ui.key(Key::Text(" ".into())), None, "Space down");
            assert!(!lets_go_of_space(modifier), "{modifier:?} down");
            // `App::key` gives a modifier to no widget: it names no key and no accelerator.
            assert_eq!(named_key(modifier, false, true), None, "{modifier:?}");
            assert_eq!(
                crate::accelerator::key_from_keysym(modifier),
                None,
                "{modifier:?}"
            );
            assert_eq!(
                ui.release_key(Key::Text(" ".into())),
                Some(Event::Clicked(button)),
                "Space up after {modifier:?}"
            );
        }
        for key in [
            Keysym::a,
            Keysym::Tab,
            Keysym::Escape,
            Keysym::Return,
            Keysym::space,
        ] {
            assert!(lets_go_of_space(key), "{key:?}");
        }
    }

    #[test]
    fn the_renderer_variable_falls_back_to_its_old_name() {
        let gpu = || Some(std::ffi::OsString::from("gpu"));
        let cpu = || Some(std::ffi::OsString::from("cpu"));
        assert_eq!(renderer_value(None, None), (None, None, RENDERER));
        let (value, warning, name) = renderer_value(None, gpu());
        assert_eq!((value, name), (gpu(), OLD_RENDERER));
        assert!(warning.is_some_and(|w| w.contains("set ATHANOR_SAL_RENDERER")));
        let (value, warning, name) = renderer_value(cpu(), gpu());
        assert_eq!((value, name), (cpu(), RENDERER));
        assert!(warning.is_some_and(|w| w.contains("ignored")));
        assert_eq!(renderer_value(gpu(), None), (gpu(), None, RENDERER));
        let (value, _, name) = renderer_value(None, Some("foo".into()));
        let error = wants_gpu(value, name).unwrap_err().to_string();
        assert!(error.starts_with("ATHANOR_TOOLKIT_RENDERER is"), "{error}");
    }

    #[test]
    fn the_renderer_variable_takes_cpu_or_gpu_only() {
        assert!(!wants_gpu(None, RENDERER).unwrap());
        assert!(!wants_gpu(Some("cpu".into()), RENDERER).unwrap());
        assert_eq!(
            wants_gpu(Some("gpu".into()), RENDERER).ok(),
            cfg!(feature = "gpu").then_some(true)
        );
        for refused in ["", "GPU", "vulkan"] {
            assert!(
                wants_gpu(Some(refused.into()), RENDERER).is_err(),
                "{refused:?}"
            );
        }
        use std::os::unix::ffi::OsStringExt;
        let invalid = std::ffi::OsString::from_vec(vec![0x67, 0xff]);
        let error = wants_gpu(Some(invalid), RENDERER).unwrap_err().to_string();
        assert!(error.contains("is not valid UTF-8"), "{error}");
    }

    #[test]
    fn a_layer_surface_on_both_ends_of_an_axis_asks_the_compositor_for_its_length() {
        let bottom = Anchor::BOTTOM;
        let spanning = Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
        let side = Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM;
        assert_eq!(stretched(bottom), (false, false));
        assert_eq!(stretched(spanning), (true, false));
        assert_eq!(stretched(side), (false, true));
        assert_eq!(requested((300, 60), stretched(bottom)), (300, 60));
        assert_eq!(requested((300, 60), stretched(spanning)), (0, 60));
        assert_eq!(requested((60, 300), stretched(side)), (60, 0));
    }

    #[test]
    fn a_picture_on_all_four_edges_takes_the_size_configured() -> Result<(), Error> {
        let all = stretched(Anchor::all());
        assert_eq!(all, (true, true));
        let theme = Theme {
            margin: 0.0,
            ..Theme::default()
        };
        let mut ui = Ui::new("Wallpaper", theme, false);
        ui.picture(
            Ui::ROOT,
            crate::Image::from_rgba8(1, 1, vec![0, 0, 0, 255])?,
            "",
        );
        // Before the first configure: 0 on both axes, which the compositor sizes.
        layout(&mut ui, 1.0)?;
        assert_eq!(requested(logical_size(&ui), all), (0, 0));
        // As `configure` sets it, at an output's size and again at another.
        for configured in [(1280.0, 800.0), (853.0, 533.0)] {
            (ui.min_width, ui.min_height) = configured;
            layout(&mut ui, 1.5)?;
            assert_eq!(ui.size(), configured);
            assert_eq!(requested(logical_size(&ui), all), (0, 0));
        }
        Ok(())
    }

    /// A lock surface commits exactly the size configured: widgets that need more are cut at the
    /// far edges, at any scale, and those that need less leave room.
    #[test]
    fn a_lock_surface_lays_out_to_the_size_configured_whatever_its_widgets_need(
    ) -> Result<(), Error> {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let first = ui.add(Ui::ROOT, Kind::Label("First".into()));
        ui.image(
            Ui::ROOT,
            crate::Image::from_rgba8(1, 1, vec![0; 4])?,
            900.0,
            "",
        );
        ui.exact = true;
        layout(&mut ui, 1.0)?;
        let (width, height) = ui.size();
        assert!(
            width > 900.0 && height > 900.0,
            "not configured: {width}x{height}"
        );
        for (configured, scale) in [
            ((640.0, 360.0), 3.0),
            ((320.0, 180.0), 4.0),
            ((1920.0, 1080.0), 1.5),
        ] {
            (ui.min_width, ui.min_height) = configured;
            layout(&mut ui, scale)?;
            assert_eq!(ui.size(), configured);
            assert_eq!(ui.widget(Ui::ROOT).rect.w, configured.0);
            let rect = ui.widget(first).rect;
            assert!(
                rect.y >= 0.0 && rect.y + rect.h < configured.1,
                "the first stays: {rect:?}"
            );
        }
        Ok(())
    }

    /// athanor-wallpaper's `show` puts new widgets in place of a configured surface's: they take
    /// the size the surface keeps, not a 1×1 buffer the compositor's clear colour shows around.
    #[test]
    fn a_layer_surface_keeps_the_size_configured_for_new_widgets() -> Result<(), Error> {
        let picture = |min: (f32, f32)| -> Result<Ui, Error> {
            let theme = Theme {
                margin: 0.0,
                ..Theme::default()
            };
            let mut ui = Ui::new("Wallpaper", theme, false);
            ui.picture(
                Ui::ROOT,
                crate::Image::from_rgba8(1, 1, vec![0, 0, 0, 255])?,
                "",
            );
            (ui.min_width, ui.min_height) = min;
            Ok(ui)
        };
        let mut own = picture((0.0, 0.0))?;
        layout(&mut own, 1.0)?;
        let own = logical_size(&own);
        // On all four edges, then across the output only, as `configure` keeps the span; the
        // new widgets' own minimum, 1×1 or larger than the output, gives way along a stretched
        // axis and holds along the other.
        let cases = [
            ((1280.0, 800.0), (1.0, 1.0), (1280, 800)),
            ((1280.0, 800.0), (1920.0, 1080.0), (1280, 800)),
            ((1280.0, 0.0), (1.0, 1.0), (1280, own.1.max(1))),
            ((1280.0, 0.0), (1920.0, 300.0), (1280, 300)),
        ];
        for (span, min, size) in cases {
            let mut ui = picture(min)?;
            (ui.min_width, ui.min_height) = spanned((ui.min_width, ui.min_height), span);
            layout(&mut ui, 1.5)?;
            assert_eq!(logical_size(&ui), size, "span {span:?}, minimum {min:?}");
        }
        Ok(())
    }

    /// The span `configure` and `set_layer` keep, along each axis.
    #[test]
    fn a_layer_surface_keeps_the_length_configured_along_the_axes_it_stretches() {
        let (all, across, none) = ((true, true), (true, false), (false, false));
        // A configure gives a stretched axis its length, and none to an axis not stretched.
        assert_eq!(span_after((0.0, 0.0), all, (1280, 800)), (1280.0, 800.0));
        assert_eq!(span_after((0.0, 0.0), across, (1280, 40)), (1280.0, 0.0));
        // A configure of 0 leaves the length to the surface: the one it had stays.
        assert_eq!(span_after((1280.0, 800.0), all, (0, 0)), (1280.0, 800.0));
        assert_eq!(span_after((1280.0, 800.0), all, (1920, 0)), (1920.0, 800.0));
        // `set_layer` to an anchor that no longer stretches an axis drops its length...
        assert_eq!(span_after((1280.0, 800.0), across, (0, 0)), (1280.0, 0.0));
        assert_eq!(span_after((1280.0, 800.0), none, (0, 0)), (0.0, 0.0));
        // ...and stretching it again takes the length of the next configure, not the old one.
        let again = span_after((1280.0, 0.0), all, (0, 0));
        assert_eq!(again, (1280.0, 0.0));
        assert_eq!(span_after(again, all, (1280, 720)), (1280.0, 720.0));
    }

    #[test]
    fn without_the_layer_shell_there_is_no_layer_surface() {
        let error = require_layer_shell(None).err().map(|e| e.to_string());
        assert_eq!(
            error.as_deref(),
            Some("not a layer surface: the compositor does not offer zwlr_layer_shell_v1")
        );
    }

    /// An output as the compositor announces it: its global name and its scale.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Output {
        name: u32,
        scale: f32,
    }

    /// The outputs and surfaces of a fake driver: what [`PerOutput`] opened and closed.
    #[derive(Default)]
    struct Fake {
        outputs: PerOutput<u32, u32>,
        /// Open surfaces: (surface, output, the scale it was opened or last changed at).
        open: Vec<(u32, u32, f32)>,
        next: u32,
    }

    impl Fake {
        fn seen(&mut self, output: Output) {
            let Fake {
                outputs,
                open,
                next,
            } = self;
            let existing = outputs
                .seen(output.name, |&name| {
                    *next += 1;
                    open.push((*next, name, output.scale));
                    Ok(Some(*next))
                })
                .unwrap();
            if let Some(surface) = existing {
                for s in open.iter_mut().filter(|s| s.0 == surface) {
                    s.2 = output.scale;
                }
            }
        }

        fn left(&mut self, name: u32) {
            if let Some(surface) = self.outputs.left(&name) {
                self.open.retain(|s| s.0 != surface);
            }
        }

        fn closed(&mut self, surface: u32) {
            self.outputs.closed(surface);
            self.open.retain(|s| s.0 != surface);
        }

        /// Exactly one surface on each of `outputs`, at its scale, and none elsewhere.
        fn one_each(&self, outputs: &[Output]) {
            for output in outputs {
                let on: Vec<_> = self.open.iter().filter(|s| s.1 == output.name).collect();
                assert_eq!(on.len(), 1, "output {}: {on:?}", output.name);
                assert_eq!(on[0].2, output.scale, "output {}", output.name);
            }
            assert_eq!(self.open.len(), outputs.len(), "{:?}", self.open);
        }
    }

    #[test]
    fn every_output_has_one_surface_as_outputs_come_go_and_change_scale() {
        let mut fake = Fake::default();
        let a = Output {
            name: 1,
            scale: 1.0,
        };
        let b = Output {
            name: 2,
            scale: 1.0,
        };
        fake.seen(a);
        fake.seen(b);
        fake.one_each(&[a, b]);
        // wl_output's done after the scale's change: the same surface, at 1.5.
        let first = fake.open[1].0;
        let b = Output { scale: 1.5, ..b };
        fake.seen(b);
        fake.one_each(&[a, b]);
        assert_eq!(
            fake.open[1].0, first,
            "a scale change opened a second surface"
        );
        // Removed, as cosmic-comp does when an output is disabled (#600).
        fake.left(b.name);
        fake.one_each(&[a]);
        // Added again: a new global, and a new surface.
        let b = Output { name: 3, ..b };
        fake.seen(b);
        fake.one_each(&[a, b]);
        fake.seen(b);
        fake.one_each(&[a, b]);
        // An output that leaves twice, or one never seen, closes nothing more.
        fake.left(2);
        fake.left(9);
        fake.one_each(&[a, b]);
        // The compositor closes a surface: its output gets none at its next change, which would
        // be refused again, until it leaves and comes back.
        let closed = fake.open[0].0;
        fake.closed(closed);
        fake.one_each(&[b]);
        fake.seen(a);
        fake.one_each(&[b]);
        fake.left(a.name);
        fake.seen(a);
        fake.one_each(&[a, b]);
    }

    #[test]
    fn an_output_whose_surface_closed_is_not_asked_again_until_it_leaves() {
        let mut outputs = PerOutput::<u32, u32>::default();
        assert_eq!(outputs.seen(1, |_| Ok(Some(7))).ok(), Some(Some(7)));
        outputs.closed(7);
        let asked = std::cell::Cell::new(false);
        let again = outputs.seen(1, |_| {
            asked.set(true);
            Ok(Some(8))
        });
        assert_eq!(again.ok(), Some(None));
        assert!(
            !asked.get(),
            "the application was asked again for a closed surface"
        );
        // Leaving, the output has no surface to close; back, it is asked again.
        assert_eq!(outputs.left(&1), None);
        assert_eq!(outputs.seen(1, |_| Ok(Some(9))).ok(), Some(Some(9)));
        assert_eq!(outputs.left(&1), Some(9));
    }

    #[test]
    fn a_surface_the_application_closes_while_its_output_leaves_is_not_reported_lost() {
        // Surfaces 1 and 2 on the leaving output 9, 3 on another; told of 1, the application
        // closes 2 itself.
        let mut state = (vec![(1, 9), (2, 9), (3, 8)], Vec::new());
        lose_each(
            &mut state,
            |(open, _)| open.iter().find(|(_, o)| *o == 9).map(|(s, _)| *s),
            |(open, told), surface| {
                open.retain(|(s, _)| *s != surface);
                told.push(surface);
                if surface == 1 {
                    open.retain(|(s, _)| *s != 2);
                }
            },
        );
        assert_eq!(
            state.1,
            [1],
            "a surface closed at the application's asking was lost"
        );
        assert_eq!(state.0, [(3, 8)]);
    }

    #[test]
    fn a_frame_is_reported_first_and_when_asked_once_committed() {
        // The first frame, whether or not the draw committed it.
        assert!(reported(true, false, false, (true, true)));
        assert!(
            !reported(true, false, false, (false, false)),
            "not configured yet"
        );
        // Later frames only when asked, and only a draw that committed one.
        assert!(!reported(false, false, false, (true, true)));
        assert!(reported(false, true, false, (true, true)));
        assert!(
            !reported(false, true, true, (true, true)),
            "a draw while a frame is pending only lays out"
        );
        assert!(
            !reported(false, true, false, (true, false)),
            "nothing committed"
        );
    }

    #[test]
    fn a_surface_closed_before_its_turn_is_not_reported_drawn() {
        // Surfaces 1, 2 and 3 drew their first frame; 2 closed since, and drawing 1 closes 3.
        let mut state = (vec![1, 3], Vec::new());
        each_open(
            &mut state,
            vec![1, 2, 3],
            |(open, _), surface| open.contains(&surface),
            |(open, told), surface| {
                told.push(surface);
                if surface == 1 {
                    open.retain(|s| *s != 3);
                }
            },
        );
        assert_eq!(state.1, [1], "a closed surface was reported drawn");
    }

    #[test]
    fn a_refused_layout_keeps_the_minimum_size_and_the_geometry_it_had() {
        let mut ui = Ui::new("t", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("OK".into()));
        assert!(layout_at_min(&mut ui, 1.0, (300.0, 0.0)).is_ok());
        assert!(layout_at_min(&mut ui, 1.0, (0.0, 0.0)).is_ok());
        let size = ui.size();
        assert!(size.0 < 300.0, "{size:?}");
        // A width no buffer holds: wl_shm sizes are 16-bit.
        assert!(layout_at_min(&mut ui, 1.0, (100_000.0, 0.0)).is_err());
        assert_eq!((ui.min_width, ui.min_height), (0.0, 0.0));
        assert_eq!(ui.size(), size, "the refused layout's geometry stayed");
    }

    #[test]
    fn a_layer_surface_is_opened_on_the_output_of_its_name() {
        let outputs = [(1, Some("DP-1")), (2, None), (3, Some("HDMI-A-1"))];
        let named = |name| named(outputs.iter().map(|(o, n)| (o, *n)), name).copied();
        assert_eq!(named("HDMI-A-1"), Some(3));
        assert_eq!(named("DP-1"), Some(1));
        assert_eq!(named("DP-2"), None);
        assert_eq!(named(""), None, "an output without a name was chosen");
    }

    #[test]
    fn set_layer_moves_a_layer_surface_to_another_layer_and_keeps_its_namespace() {
        let placed = (Layer::Background, "athanor-osd".to_owned());
        let mut options = LayerOptions {
            namespace: "athanor-osd".into(),
            ..LayerOptions::new(Layer::Background)
        };
        assert_eq!(layer_change(&placed, &options, 4).ok(), Some(None));
        options.layer = Layer::Overlay;
        assert_eq!(
            layer_change(&placed, &options, 2).ok(),
            Some(Some(Layer::Overlay))
        );
        assert_eq!(
            layer_change(&placed, &options, 4).ok(),
            Some(Some(Layer::Overlay))
        );
        // Version 1 has no set_layer: refused, not dropped.
        let error = layer_change(&placed, &options, 1)
            .err()
            .map(|e| e.to_string());
        assert!(error.is_some_and(|e| e.contains("version 1")));
        // Version 1 keeps a surface that stays on its layer.
        options.layer = Layer::Background;
        assert_eq!(layer_change(&placed, &options, 1).ok(), Some(None));
        options.namespace = "athanor-other".into();
        let error = layer_change(&placed, &options, 4)
            .err()
            .map(|e| e.to_string());
        assert!(error.is_some_and(|e| e.contains("\"athanor-osd\"")));
    }

    #[test]
    fn an_output_the_application_leaves_bare_is_asked_again_at_its_change() {
        let mut outputs = PerOutput::<u32, u32>::default();
        assert_eq!(outputs.seen(1, |_| Ok(None)).ok(), Some(None));
        // The surface opened is returned, so the application learns which one it is.
        assert_eq!(outputs.seen(1, |_| Ok(Some(7))).ok(), Some(Some(7)));
        assert_eq!(outputs.seen(1, |_| Ok(Some(8))).ok(), Some(Some(7)));
        // A surface that fails to open leaves the output bare.
        assert!(outputs.seen(2, |_| Err("refused".into())).is_err());
        assert_eq!(outputs.left(&2), None);
    }

    #[test]
    fn a_done_answers_the_latest_state_only_with_the_count_of_commits() {
        let mut ime = Ime {
            commits: 2,
            ..Ime::default()
        };
        ime.pending.commit = Some(zeroize::Zeroizing::new("a".into()));
        let (pending, current) = ime.done(1);
        let commit = pending.commit.as_ref().map(|text| text.as_str());
        assert_eq!((commit, current), (Some("a"), false));
        assert!(
            ime.pending.commit.is_none(),
            "a stale done still applies its text"
        );
        assert!(ime.done(2).1);
    }

    /// A plain field, the widget in slot `slot`.
    fn plain_field(surface: SurfaceId, slot: u32) -> Option<ImeField> {
        let node = NodeId(slot.into());
        Some((surface, WidgetId(slot, 0), node, ContentHint::None))
    }

    #[test]
    fn a_field_on_a_new_surface_is_enabled_after_the_old_one_closes() {
        let (a, b) = (SurfaceId(1), SurfaceId(2));
        let mut ime = Ime {
            entered: Some(a),
            ..Ime::default()
        };
        assert!(ime.change(plain_field(a, 1)));
        // `a` closes without a `leave`: App::close ends its text input.
        ime.entered = None;
        assert!(ime.change(None));
        ime.entered = Some(b);
        let field = plain_field(b, 1);
        assert!(ime.change(field), "no enable for the new field");
        assert_eq!(ime.commits, 3);
        assert!(!ime.change(field));
    }

    #[test]
    fn every_change_of_the_focused_field_enables_the_text_input_again() {
        let a = SurfaceId(1);
        let mut ime = Ime::default();
        assert!(ime.change(plain_field(a, 1)));
        // Another field of the same hint, on the same surface.
        assert!(ime.change(plain_field(a, 2)));
        assert!(!ime.change(plain_field(a, 2)));
    }

    /// A view that takes another's place numbers its widgets from the start: the first field of
    /// both has the same id, and the input method must learn that it is another field.
    #[test]
    fn a_field_in_the_slot_of_another_views_enables_the_text_input_again() {
        let a = SurfaceId(1);
        let view = |name: &str| {
            let mut ui = Ui::new("Text", Theme::default(), false);
            let field = ui.field(Ui::ROOT, name, "");
            ui.layout();
            ui.set_focus(Some(field));
            ui
        };
        let field = |ui: &Ui| ime_target(a, ui).map(|(field, _)| field);
        let old = view("Name");
        let mut ime = Ime::default();
        assert!(ime.change(field(&old)));
        let mut same = view("Name");
        same.follow(&old.published());
        assert!(!ime.change(field(&same)), "the same field, drawn again");
        let mut other = view("Address");
        other.follow(&same.published());
        assert_eq!(other.focus(), same.focus(), "the same slot");
        assert!(ime.change(field(&other)), "another field");
    }

    #[test]
    fn trusted_password_disables_text_input() {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let field = ui.trusted_password(Ui::ROOT, "Password");
        ui.layout();
        ui.set_focus(Some(field));
        assert_eq!(ui.focus(), Some(field));
        assert_eq!(ime_field(&ui).map(|(id, _, _)| id), None);
    }

    #[test]
    fn plain_field_enables_text_input_again() {
        let mut ui = Ui::new("Lock", Theme::default(), false);
        let name = ui.field(Ui::ROOT, "Name", "");
        let field = ui.trusted_password(Ui::ROOT, "Password");
        ui.layout();
        let a = SurfaceId(1);
        let asked = |ui: &Ui| ime_target(a, ui).map(|(field, _)| field);
        let mut ime = Ime::default();
        ui.set_focus(Some(name));
        assert!(ime.change(asked(&ui)), "enabled for the plain field");
        ui.set_focus(Some(field));
        assert_eq!(asked(&ui), None);
        assert!(ime.change(asked(&ui)), "disabled for the trusted field");
        ui.set_focus(Some(name));
        assert!(ime.change(asked(&ui)), "enabled again");
        assert_eq!(asked(&ui).map(|(_, id, _, _)| id), Some(name));
    }

    #[test]
    fn a_field_focused_in_a_removed_fields_slot_enables_the_text_input_again() {
        let mut ui = Ui::new("Text", Theme::default(), false);
        let column = ui.add(Ui::ROOT, Kind::Column);
        let old = ui.field(column, "Old", "");
        ui.layout();
        ui.set_focus(Some(old));
        let a = SurfaceId(1);
        let field = |ui: &Ui| ime_target(a, ui).map(|(field, _)| field);
        let mut ime = Ime::default();
        assert!(ime.change(field(&ui)));
        ui.remove_children(column);
        let new = ui.field(column, "New", "");
        ui.layout();
        ui.set_focus(Some(new));
        assert_eq!(new.index(), old.index(), "the slot is reused");
        assert!(
            ime.change(field(&ui)),
            "the removed field's cursor rectangle stays"
        );
        assert!(!ime.change(field(&ui)));
    }

    #[test]
    fn a_leave_drops_what_no_done_applied() {
        let a = SurfaceId(1);
        let mut ime = Ime {
            entered: Some(a),
            ..Ime::default()
        };
        ime.pending.preedit = Some((zeroize::Zeroizing::new("ni".into()), None));
        assert_eq!(ime.leave(), Some(a));
        assert_eq!(ime.entered, None);
        // The first done after the next enter applies nothing from before the leave.
        ime.entered = Some(a);
        assert!(ime.done(ime.commits).0.preedit.is_none());
    }

    #[test]
    fn a_leave_ends_the_focused_fields_composition() {
        let mut ui = Ui::new("Text", Theme::default(), false);
        let name = ui.field(Ui::ROOT, "Name", "ab");
        ui.layout();
        ui.set_focus(Some(name));
        ui.compose("ni", Some((2, 2)));
        assert!(ui.end_composition());
        let Kind::Field(field) = &ui.widget(name).kind else {
            panic!("not a field");
        };
        assert!(!field.is_composing());
        assert_eq!(field.shown(), "ab");
        assert!(!ui.end_composition(), "a second end changed the field");
    }

    /// An input method neither shows, learns nor suggests a password: the field asks for hidden,
    /// sensitive text of a password, and a plain field for none of it.
    #[test]
    fn a_password_field_asks_for_hidden_sensitive_text_of_a_password() {
        let mut ui = Ui::new("Wi-Fi", Theme::default(), false);
        let name = ui.field(Ui::ROOT, "Name", "");
        let password = ui.password(Ui::ROOT, "Password");
        ui.layout();
        let asked = |ui: &Ui| ime_field(ui).map(|(id, _, hint)| (id, content_type(hint)));
        ui.set_focus(Some(password));
        let hidden = ContentHint::HiddenText | ContentHint::SensitiveData;
        assert_eq!(
            asked(&ui),
            Some((password, (hidden, ContentPurpose::Password)))
        );
        ui.set_focus(Some(name));
        assert_eq!(
            asked(&ui),
            Some((name, (ContentHint::None, ContentPurpose::Normal)))
        );
    }

    #[test]
    fn a_text_area_asks_for_multiline_text() {
        let mut ui = Ui::new("Text", Theme::default(), false);
        let name = ui.field(Ui::ROOT, "Name", "");
        let notes = ui.text_area(Ui::ROOT, "Notes", "", 3);
        ui.layout();
        let hint = |ui: &Ui| ime_field(ui).map(|(id, _, hint)| (id, hint));
        ui.set_focus(Some(name));
        assert_eq!(hint(&ui), Some((name, ContentHint::None)));
        ui.set_focus(Some(notes));
        assert_eq!(hint(&ui), Some((notes, ContentHint::Multiline)));
    }

    #[test]
    fn a_key_no_field_takes_is_overwritten() {
        let mut typed = Key::Text("h".into());
        forget(&mut typed);
        assert_eq!(typed, Key::Text(String::new()));
        let mut tab = Key::Tab;
        forget(&mut tab);
        assert_eq!(tab, Key::Tab);
    }

    #[test]
    fn the_preedit_cursor_follows_the_text_printable_keeps() {
        // "a\tbç": the tab goes, so the cursor after "b" (byte 3) moves to byte 2.
        assert_eq!(
            printable_preedit("a\tb\u{e7}", Some((3, 5))),
            (zeroize::Zeroizing::new("ab\u{e7}".to_owned()), Some((2, 4)))
        );
        assert_eq!(
            printable_preedit("ab", None),
            (zeroize::Zeroizing::new("ab".to_owned()), None)
        );
        // Inside "ç", or past the end: no cursor.
        assert_eq!(printable_preedit("\u{e7}", Some((1, 1))).1, None);
        assert_eq!(printable_preedit("ab", Some((0, 3))).1, None);
    }

    #[test]
    fn the_preedit_is_overwritten_wherever_it_drops() {
        // A password field shows no preedit, but the input method sends one all the same.
        fn overwritten<T: zeroize::ZeroizeOnDrop>(_: &T) {}
        let pending = Pending {
            preedit: Some((zeroize::Zeroizing::new("hunter2".into()), None)),
            ..Pending::default()
        };
        if let Some((preedit, _)) = &pending.preedit {
            overwritten(preedit);
        }
        overwritten(&printable_preedit("hunter2", None).0);
    }

    /// A client that dispatches nothing: the registry it asks for gives the compositor an object
    /// to raise a protocol error on.
    struct Client;

    impl wayland_client::Dispatch<wl_registry::WlRegistry, ()> for Client {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    /// An event loop on the client end of a socket pair, as the driver runs one on the
    /// compositor's socket, its registry as object 2, and the server end, which has read the
    /// request for it.
    fn on_socket_pair() -> Result<
        (
            EventLoop<'static, Client>,
            Connection,
            wl_registry::WlRegistry,
            UnixStream,
        ),
        Error,
    > {
        let (client, mut server) = UnixStream::pair()?;
        let conn = Connection::from_socket(client)?;
        let queue = conn.new_event_queue::<Client>();
        let registry = conn.display().get_registry(&queue.handle(), ());
        conn.flush()?;
        // Read, so that closing the server end ends the stream instead of resetting it.
        server.read_exact(&mut [0; 12])?;
        let event_loop = EventLoop::try_new()?;
        WaylandSource::new(conn.clone(), queue)
            .insert(event_loop.handle())
            .map_err(|e| e.error.to_string())?;
        Ok((event_loop, conn, registry, server))
    }

    /// The error of the first of a hundred turns of the loop that fails, if one does, each turn
    /// with `grace` after a closed connection.
    fn first_error(
        event_loop: &mut EventLoop<'static, Client>,
        conn: &Connection,
        grace: Duration,
    ) -> Option<String> {
        (0..100).find_map(|_| {
            let timeout = Some(Duration::from_millis(10));
            let turn = dispatch(event_loop, conn, timeout, grace, &mut Client);
            turn.err().map(|error| error.to_string())
        })
    }

    #[test]
    fn the_loop_ends_with_the_protocol_error_that_ended_the_connection() -> Result<(), Error> {
        let (mut event_loop, conn, registry, mut server) = on_socket_pair()?;
        assert_eq!(registry.id().protocol_id(), 2);
        // wl_display.error(wl_registry 2, code 3, "invalid size"), then the compositor closes.
        // Not on wl_display itself: libwayland reports its codes as an errno, ENOMEM for 2.
        let text = b"invalid size\0\0\0\0";
        let mut message = Vec::new();
        for word in [1, (8 + 12 + text.len() as u32) << 16, 2, 3, 13] {
            message.extend_from_slice(&u32::to_ne_bytes(word));
        }
        message.extend_from_slice(text);
        server.write_all(&message)?;
        drop(server);
        // #2020: a protocol error leaves the compositor running, so the client does not wait for
        // a session's stop; with a minute's grace, a wait would show.
        let started = Instant::now();
        let error = first_error(&mut event_loop, &conn, Duration::from_secs(60));
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "waited {:?}",
            started.elapsed()
        );
        let ended = "the compositor ended the Wayland connection: \
                     Protocol error 3 on object wl_registry@2";
        // The Rust backend keeps the message; libwayland's does not. Which one runs is not Sal's
        // to choose: any crate built with it may turn on wayland-backend's client_system, as Sal's
        // `gpu` feature does, and Cargo unifies features across a build, so both forms are right.
        let message = format!("{ended}: invalid size");
        assert!(
            error.as_deref() == Some(&message) || error.as_deref() == Some(ended),
            "{error:?}"
        );
        Ok(())
    }

    #[test]
    fn the_loop_ends_when_the_compositor_closes_the_connection() -> Result<(), Error> {
        let (mut event_loop, conn, _registry, server) = on_socket_pair()?;
        drop(server);
        let error = first_error(&mut event_loop, &conn, Duration::ZERO);
        assert!(
            error
                .as_deref()
                .is_some_and(|e| e.starts_with("the compositor ended the Wayland")),
            "{error:?}"
        );
        Ok(())
    }

    /// #2020: a closed connection fails the turn only after the grace, in which systemd's
    /// SIGTERM ends a client at a session's stop; an open connection's turn succeeds.
    #[test]
    fn a_closed_connection_fails_only_after_the_grace() -> Result<(), Error> {
        let grace = Duration::from_millis(300);
        let timeout = Some(Duration::from_millis(10));
        let (mut event_loop, conn, _registry, server) = on_socket_pair()?;
        dispatch(&mut event_loop, &conn, timeout, grace, &mut Client)?;
        drop(server);
        for _ in 0..100 {
            let started = Instant::now();
            if let Err(error) = dispatch(&mut event_loop, &conn, timeout, grace, &mut Client) {
                assert!(
                    started.elapsed() >= grace,
                    "failed after {:?}",
                    started.elapsed()
                );
                let error = error.to_string();
                assert!(
                    error.starts_with("the compositor ended the Wayland"),
                    "{error}"
                );
                return Ok(());
            }
        }
        Err("the closed connection never failed a turn".into())
    }

    use std::num::NonZeroU32;

    /// A size of a configure, 0 for an axis left to the window, as `WindowConfigure::new_size`.
    fn suggested(width: u32, height: u32) -> (Option<NonZeroU32>, Option<NonZeroU32>) {
        (NonZeroU32::new(width), NonZeroU32::new(height))
    }

    #[test]
    fn a_window_sized_by_the_compositor_fills_the_size_configured_over_its_widgets_minimum() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        ui.layout();
        let widgets = ui.size();
        let (size, resized) = fill(&ui, (0.0, 0.0), suggested(900, 700), 1.0);
        assert_eq!(size, (900.0, 700.0));
        assert!(matches!(
            resized,
            Some(Event::Resized {
                width: 900,
                height: 700
            })
        ));
        // As the driver draws: the size filled, then a layout at it.
        ui.configured = filled(&ui, size);
        ui.layout();
        assert_eq!(
            ui.size(),
            (900.0, 700.0),
            "the window takes the size configured"
        );
        assert_eq!(
            natural_size(&ui),
            whole(widgets),
            "its minimum stays its widgets' size"
        );
    }

    /// A configure below the widgets' size: the window keeps theirs, and its application hears
    /// the size the window has, never one it cannot take.
    #[test]
    fn a_window_configured_below_its_widgets_size_reports_the_size_it_has() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        ui.layout();
        let (w, h) = natural_size(&ui);
        let (size, resized) = fill(&ui, (0.0, 0.0), suggested(1, 1), 1.0);
        assert_eq!(size, (w as f32, h as f32));
        assert!(
            matches!(resized, Some(Event::Resized { width, height }) if (width, height) == (w, h))
        );
        ui.configured = filled(&ui, size);
        ui.layout();
        assert_eq!(whole(ui.size()), (w, h), "drawn at its widgets' size");
    }

    #[test]
    fn a_window_hears_of_a_size_only_when_it_changes_and_keeps_its_own_along_an_axis_left_to_it() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.sized_by_compositor = true;
        ui.min_width = 400.0;
        ui.layout();
        let (size, resized) = fill(&ui, (0.0, 0.0), suggested(0, 0), 1.0);
        let (w, h) = natural_size(&ui);
        assert_eq!(
            size,
            (w as f32, h as f32),
            "nothing configured, the widgets' size"
        );
        assert_eq!(w, 400);
        assert!(
            matches!(resized, Some(Event::Resized { width, height }) if (width, height) == (w, h))
        );
        let (size, resized) = fill(&ui, (900.0, 700.0), suggested(900, 700), 1.0);
        assert_eq!(
            (size, resized),
            ((900.0, 700.0), None),
            "the same size again"
        );
        let (size, resized) = fill(&ui, (900.0, 700.0), suggested(0, 500), 1.0);
        assert_eq!(
            size,
            (900.0, 500.0),
            "0 keeps the size the window has along that axis"
        );
        assert!(matches!(
            resized,
            Some(Event::Resized {
                width: 900,
                height: 500
            })
        ));
        ui.configured = filled(&ui, size);
        ui.layout();
        assert_eq!(ui.size(), (900.0, 500.0));
        // The application reads it as any event of its widgets'.
        let resized = Event::Resized {
            width: 900,
            height: 500,
        };
        assert!(
            matches!(route(&ui, resized.clone(), false), Route::Application(e) if e == resized)
        );
    }

    #[test]
    fn a_window_keeps_its_widgets_size_unless_it_takes_the_size_configured_and_is_resizable() {
        let mut ui = Ui::new("Chooser", crate::Theme::default(), false);
        assert!(!ui.sized_by_compositor, "the widgets' size by default");
        assert_eq!(
            fill(&ui, (0.0, 0.0), suggested(900, 700), 1.0),
            ((0.0, 0.0), None)
        );
        ui.sized_by_compositor = true;
        ui.resizable = false;
        assert_eq!(
            fill(&ui, (0.0, 0.0), suggested(900, 700), 1.0),
            ((0.0, 0.0), None)
        );
        ui.add(Ui::ROOT, Kind::Button("Open".into()));
        ui.layout();
        assert_eq!(
            natural_size(&ui),
            logical_size(&ui),
            "unfilled, its minimum is its size"
        );
    }

    /// A window that stops taking the size configured after a configure is drawn at its widgets'
    /// size from its next draw, though the surface keeps the size configured.
    #[test]
    fn a_window_that_stops_taking_the_size_configured_returns_to_its_widgets_size() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        ui.layout();
        let widgets = ui.size();
        let (size, _) = fill(&ui, (0.0, 0.0), suggested(900, 700), 1.0);
        ui.sized_by_compositor = false;
        ui.configured = filled(&ui, size);
        ui.layout();
        assert_eq!(ui.size(), widgets);
    }

    /// The title bar a configure adds is in the minimum the size reported is clamped to.
    #[test]
    fn a_window_with_client_side_decorations_reports_the_size_it_will_have() {
        let mut bare = Ui::new("Settings", crate::Theme::default(), false);
        bare.add(Ui::ROOT, Kind::Button("Network".into()));
        bare.add_title_bar();
        bare.layout();
        let (_, with_bar) = natural_size(&bare);
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        ui.layout();
        let (_, without_bar) = natural_size(&ui);
        assert!(without_bar < with_bar, "the bar has a height");
        // As the configure does: the bar, then the size.
        ui.add_title_bar();
        let suggested_height = with_bar - 1;
        assert!(suggested_height > without_bar);
        let (size, resized) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(900, suggested_height));
        assert_eq!(size, (900.0, with_bar as f32));
        assert!(matches!(resized, Some(Event::Resized { height, .. }) if height == with_bar));
        ui.configured = filled(&ui, size);
        ui.layout();
        assert_eq!(ui.size(), size, "the window has the size reported");
    }

    /// A configure wider than the renderer's 16-bit buffers is bounded along that axis, not a
    /// failure of the run. The height is small, so only the per-axis bound is in play.
    #[test]
    fn a_window_configured_beyond_the_renderers_largest_size_is_bounded() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        let (size, _) = settle(&mut ui, 2.0, (0.0, 0.0), suggested(40_000, 100));
        assert_eq!(size, (32_767.0, 100.0));
        ui.configured = filled(&ui, size);
        assert!(
            layout(&mut ui, 2.0).is_ok(),
            "the renderer takes the size reported"
        );
        assert_eq!(largest_logical(1.0), 65_535);
    }

    /// The bound is the largest size `physical` takes, at integer and fractional scales alike.
    #[test]
    fn the_largest_logical_size_is_the_largest_the_renderer_accepts() {
        for scale in [1.0, 1.25, 1.5, 2.0, 3.0, 1.0 / 3.0] {
            let largest = largest_logical(scale);
            assert!(
                crate::render::physical(largest as f32, scale).is_ok(),
                "{largest} at {scale}"
            );
            assert!(
                crate::render::physical((largest + 1) as f32, scale).is_err(),
                "{} at {scale}",
                largest + 1
            );
        }
    }

    /// A window configured at one scale and moved to a larger one is bounded again, and its
    /// application hears the size it has.
    #[test]
    fn a_window_moved_to_a_larger_scale_is_bounded_again() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        let (size, _) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(30_000, 100));
        assert_eq!(size, (30_000.0, 100.0));
        let (size, resized) = resettle(&mut ui, 3.0, size);
        assert_eq!(size, (21_845.0, 100.0));
        assert!(matches!(
            resized,
            Some(Event::Resized {
                width: 21_845,
                height: 100
            })
        ));
        ui.configured = filled(&ui, size);
        assert!(layout(&mut ui, 3.0).is_ok());
    }

    /// The physical pixels of a frame of `size` logical pixels at `scale`, as the renderer counts.
    fn pixels((w, h): (f32, f32), scale: f32) -> u64 {
        let side = |n: f32| u64::from(crate::render::physical(n, scale).unwrap_or(u16::MAX));
        side(w) * side(h)
    }

    /// A configure of the largest size the renderer accepts would be a 17 GB frame: it ends
    /// within 2^26 physical pixels, keeps its proportions, and the application hears of it.
    #[test]
    fn a_window_configured_beyond_the_pixel_ceiling_is_scaled_down_and_reported() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        let (size, resized) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(65_535, 65_535));
        assert_eq!(size, (8_191.0, 8_191.0));
        assert!(pixels(size, 1.0) <= 1 << 26);
        assert!(matches!(
            resized,
            Some(Event::Resized {
                width: 8_191,
                height: 8_191
            })
        ));
        // Proportions: 4 to 1 stays 4 to 1, to a pixel.
        let (size, _) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(65_535, 16_383));
        assert!(pixels(size, 1.0) <= 1 << 26);
        assert!((size.0 - 4.0 * size.1).abs() <= 4.0, "{size:?}");
        assert!(
            size.0 > 16_000.0,
            "the largest size within the ceiling: {size:?}"
        );
    }

    /// A size within the ceiling is the size configured: 8K square fits exactly.
    #[test]
    fn a_window_just_under_the_pixel_ceiling_is_unchanged() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        for (w, h) in [(8_192, 8_192), (16_384, 4_096), (65_535, 1_024)] {
            let (size, _) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(w, h));
            assert_eq!(size, (w as f32, h as f32));
            assert!(pixels(size, 1.0) <= 1 << 26);
        }
        let (size, _) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(8_193, 8_192));
        assert!(size.0 < 8_193.0, "one pixel over the ceiling: {size:?}");
    }

    /// At a fractional scale the ceiling counts physical pixels, the renderer's rounding included,
    /// and it holds again when the scale changes.
    #[test]
    fn the_pixel_ceiling_holds_at_a_fractional_scale() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        for scale in [1.25, 1.5, 1.0 / 3.0] {
            let (size, _) = settle(&mut ui, scale, (0.0, 0.0), suggested(30_000, 20_000));
            assert!(pixels(size, scale) <= 1 << 26, "{size:?} at {scale}");
            assert!(
                pixels(size, scale) > (1 << 26) - (1 << 20),
                "{size:?} at {scale}"
            );
        }
        let (size, _) = settle(&mut ui, 1.0, (0.0, 0.0), suggested(8_000, 8_000));
        assert_eq!(size, (8_000.0, 8_000.0));
        let (size, resized) = resettle(&mut ui, 1.25, size);
        assert!(pixels(size, 1.25) <= 1 << 26);
        assert!(size.0 < 8_000.0 && matches!(resized, Some(Event::Resized { .. })));
    }

    /// The widgets' size wins over the ceiling, as over the per-axis bound.
    #[test]
    fn the_widgets_size_wins_over_the_pixel_ceiling() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        ui.natural = (10_000.0, 9_000.0);
        let (size, _) = fill(&ui, (0.0, 0.0), suggested(65_535, 65_535), 1.0);
        assert_eq!(
            size,
            (10_000.0, 9_000.0),
            "the ceiling is 8191, the widgets need more"
        );
    }

    /// The preferred scale usually comes before the first configure: nothing to tell yet.
    #[test]
    fn a_scale_before_the_first_configure_tells_the_application_nothing() {
        let mut ui = Ui::new("Settings", crate::Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Network".into()));
        ui.sized_by_compositor = true;
        assert_eq!(resettle(&mut ui, 1.5, (0.0, 0.0)), ((0.0, 0.0), None));
    }

    use smithay_client_toolkit::globals::ProvidesBoundGlobal;

    /// A request a client sent: its object, its opcode and its arguments, as on the wire.
    pub(super) type Request = (u32, u16, Vec<u8>);

    /// The word at `at` of a message's arguments.
    pub(super) fn word(args: &[u8], at: usize) -> Option<u32> {
        let bytes = args.get(at..at.checked_add(4)?)?;
        Some(u32::from_ne_bytes(bytes.try_into().ok()?))
    }

    /// `text` as a Wayland string argument: its length with the NUL, then its bytes, padded.
    pub(super) fn string(text: &str) -> Vec<u8> {
        let mut out = (text.len() as u32 + 1).to_ne_bytes().to_vec();
        out.extend_from_slice(text.as_bytes());
        out.resize((out.len() + 1).next_multiple_of(4), 0);
        out
    }

    /// A message to `object`, as the compositor sends one.
    pub(super) fn message(object: u32, opcode: u16, args: &[u8]) -> Vec<u8> {
        let mut out = object.to_ne_bytes().to_vec();
        let size = 8 + args.len() as u32;
        out.extend_from_slice(&((size << 16) | u32::from(opcode)).to_ne_bytes());
        out.extend_from_slice(args);
        out
    }

    /// The token and the wl_surface of an xdg_activation_v1.activate request's arguments.
    fn activated(args: &[u8]) -> Option<(String, u32)> {
        let length = word(args, 0)? as usize;
        let text = args.get(4..4 + length.checked_sub(1)?)?;
        let surface = word(args, 4 + length.next_multiple_of(4))?;
        Some((String::from_utf8(text.to_vec()).ok()?, surface))
    }

    /// A compositor on `server` that offers `globals`, each an interface and its version,
    /// answers each wl_display.sync, gives a bound wl_seat a keyboard and takes it away at the
    /// first wl_display.sync after the client asked for it, answers each xdg-activation token request with `token-<n>`,
    /// `n` counting from 0, and returns the requests it read once the client closed the
    /// connection: closing it any earlier would fail a flush the client still makes.
    pub(super) fn compositor(
        server: UnixStream,
        globals: &'static [(&'static str, u32)],
    ) -> std::thread::JoinHandle<std::io::Result<Vec<Request>>> {
        compositor_answering(server, globals, true)
    }

    /// [`compositor`], which answers no token request unless `answer` says so.
    fn compositor_answering(
        mut server: UnixStream,
        globals: &'static [(&'static str, u32)],
        answer: bool,
    ) -> std::thread::JoinHandle<std::io::Result<Vec<Request>>> {
        std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut registry = 0;
            let mut seat = 0;
            // A key on the keyboard asked for, and the seat's loss of it, sent before the next
            // sync's done: sent at once, they could reach the client in the read that brings
            // the done of the roundtrip during which it asked, which dispatches them too.
            let mut keyboard_out: Vec<u8> = Vec::new();
            let mut activation = 0;
            let mut tokens = Vec::new();
            let mut answered = 0;
            let (mut exporter, mut importer, mut exports) = (0, 0, 0);
            loop {
                let mut header = [0; 8];
                match server.read_exact(&mut header) {
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    read => read?,
                }
                let [o0, o1, o2, o3, w0, w1, w2, w3] = header;
                let object = u32::from_ne_bytes([o0, o1, o2, o3]);
                let size_and_opcode = u32::from_ne_bytes([w0, w1, w2, w3]);
                let mut args = vec![0; ((size_and_opcode >> 16) as usize).saturating_sub(8)];
                server.read_exact(&mut args)?;
                let opcode = size_and_opcode as u16;
                let new_id = word(&args, 0).unwrap_or(0);
                match (object, opcode) {
                    // wl_display.get_registry: the globals, named from 1.
                    (1, 1) => {
                        registry = new_id;
                        for (name, (interface, version)) in (1u32..).zip(globals) {
                            let mut global = name.to_ne_bytes().to_vec();
                            global.extend(string(interface));
                            global.extend_from_slice(&version.to_ne_bytes());
                            server.write_all(&message(new_id, 0, &global))?;
                        }
                    }
                    // wl_display.sync: wl_callback.done, then wl_display.delete_id, in one
                    // write: the client may close once it reads done, and a second write
                    // would then find no reader.
                    (1, 0) => {
                        let mut done = std::mem::take(&mut keyboard_out);
                        done.extend(message(new_id, 0, &0u32.to_ne_bytes()));
                        done.extend(message(1, 1, &new_id.to_ne_bytes()));
                        server.write_all(&done)?;
                    }
                    // wl_registry.bind of wl_shm: one wl_shm.format, argb8888, to the new
                    // object, the last word, as a compositor announces its formats.
                    (object, 0) if object == registry && args.get(8..15) == Some(b"wl_shm\0") => {
                        let id = args.len().checked_sub(4).and_then(|at| word(&args, at));
                        server.write_all(&message(id.unwrap_or(0), 0, &0u32.to_ne_bytes()))?;
                    }
                    // wl_registry.bind of wl_seat: the seat's id, the last word, and a seat that
                    // has a keyboard (wl_seat.capabilities).
                    (object, 0) if object == registry && args.get(8..16) == Some(b"wl_seat\0") => {
                        let id = args.len().checked_sub(4).and_then(|at| word(&args, at));
                        seat = id.unwrap_or(0);
                        server.write_all(&message(seat, 0, &KEYBOARD.to_ne_bytes()))?;
                    }
                    // wl_seat.get_keyboard: a press of KEY on the new keyboard (wl_keyboard.key),
                    // then a seat that has lost its keyboard, before the next sync's done.
                    (object, 1) if seat != 0 && object == seat => {
                        let key: Vec<u8> = [1u32, 0, KEY, 1]
                            .iter()
                            .flat_map(|w| w.to_ne_bytes())
                            .collect();
                        keyboard_out.extend(message(new_id, 3, &key));
                        keyboard_out.extend(message(seat, 0, &0u32.to_ne_bytes()));
                    }
                    // wl_registry.bind of xdg_activation_v1: its id, the last word.
                    (object, 0)
                        if object == registry
                            && args.get(8..26) == Some(b"xdg_activation_v1\0") =>
                    {
                        let id = args.len().checked_sub(4).and_then(|at| word(&args, at));
                        activation = id.unwrap_or(0);
                    }
                    // wl_registry.bind of zxdg_exporter_v2 or zxdg_importer_v2: its id, the last
                    // word.
                    (object, 0)
                        if object == registry && args.get(8..25) == Some(b"zxdg_exporter_v2\0") =>
                    {
                        let id = args.len().checked_sub(4).and_then(|at| word(&args, at));
                        exporter = id.unwrap_or(0);
                    }
                    (object, 0)
                        if object == registry && args.get(8..25) == Some(b"zxdg_importer_v2\0") =>
                    {
                        let id = args.len().checked_sub(4).and_then(|at| word(&args, at));
                        importer = id.unwrap_or(0);
                    }
                    // zxdg_exporter_v2.export_toplevel: zxdg_exported_v2.handle, `handle-<n>`.
                    (object, 1) if exporter != 0 && object == exporter => {
                        let handle = string(&format!("handle-{exports}"));
                        exports += 1;
                        server.write_all(&message(new_id, 0, &handle))?;
                    }
                    // zxdg_importer_v2.import_toplevel: no toplevel has the handle, so the
                    // import ends at once (zxdg_imported_v2.destroyed).
                    (object, 1) if importer != 0 && object == importer => {
                        server.write_all(&message(new_id, 0, &[]))?;
                    }
                    // xdg_activation_v1.get_activation_token: a token request, answered at its
                    // commit.
                    (object, 1) if activation != 0 && object == activation => tokens.push(new_id),
                    // xdg_activation_token_v1.commit: xdg_activation_token_v1.done.
                    (object, 3) if answer && tokens.contains(&object) => {
                        let token = string(&format!("token-{answered}"));
                        answered += 1;
                        server.write_all(&message(object, 0, &token))?;
                    }
                    _ => {}
                }
                requests.push((object, opcode, args));
            }
            Ok(requests)
        })
    }

    /// What a client of [`compositor`] asked: whether its action asked to raise its wl_surface,
    /// the requests the compositor read, and the ids of its xdg_activation_v1, when offered, of
    /// its wl_compositor and of its wl_surface.
    struct Raised {
        asked: bool,
        requests: Vec<Request>,
        activation: Option<u32>,
        compositor: u32,
        surface: u32,
    }

    impl Raised {
        /// The token and the surface of each xdg_activation_v1.activate request (opcode 2).
        fn activations(&self) -> Vec<Option<(String, u32)>> {
            self.requests
                .iter()
                .filter(|(object, opcode, _)| Some(*object) == self.activation && *opcode == 2)
                .map(|(_, _, args)| activated(args))
                .collect()
        }
    }

    /// Binds what a compositor offering `globals` offers, as the driver does, makes a wl_surface,
    /// runs `act`, and ends with a roundtrip, after which the compositor has read everything,
    /// then closes the connection, which ends the compositor's read.
    fn raise(
        globals: &'static [(&'static str, u32)],
        act: impl FnOnce(Option<&ActivationState>, &wl_surface::WlSurface) -> bool,
    ) -> Result<Raised, Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, globals);
        let conn = Connection::from_socket(client)?;
        let (globals, queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let compositor = CompositorState::bind(&globals, &qh)?;
        let surface = compositor.create_surface(&qh);
        let activation = ActivationState::bind(&globals, &qh).ok();
        let asked = act(activation.as_ref(), &surface);
        conn.roundtrip()?;
        let activation_id = match &activation {
            Some(state) => Some(state.bound_global()?.id().protocol_id()),
            None => None,
        };
        let compositor_id = compositor.wl_compositor().id().protocol_id();
        let surface_id = surface.id().protocol_id();
        drop((surface, activation, compositor, globals, qh, queue, conn));
        let requests = thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(Raised {
            asked,
            requests,
            activation: activation_id,
            compositor: compositor_id,
            surface: surface_id,
        })
    }

    const WITH_ACTIVATION: &[(&str, u32)] = &[("wl_compositor", 4), ("xdg_activation_v1", 1)];

    /// The application's own state for a global the driver does not bind: the formats its
    /// wl_shm announced.
    #[derive(Default)]
    struct Formats(Vec<wayland_client::WEnum<wl_shm::Format>>);

    impl wayland_client::Dispatch<wl_shm::WlShm, ()> for Formats {
        fn event(
            state: &mut Self,
            _: &wl_shm::WlShm,
            event: wl_shm::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_shm::Event::Format { format } = event {
                state.0.push(format);
            }
        }
    }

    wayland_client::delegate_noop!(Formats: ignore wl_seat::WlSeat);

    impl
        wayland_client::Dispatch<
            wl_registry::WlRegistry,
            wayland_client::globals::GlobalListContents,
        > for Client
    {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &wayland_client::globals::GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    /// The compositor's thread, as [`compositor`] returns it.
    type Thread = std::thread::JoinHandle<std::io::Result<Vec<Request>>>;

    /// A connection to a [`compositor`] that offers `offered`, its registry read, and the
    /// driver's queue in an event loop, as [`run`] has them.
    fn driver_on(
        offered: &'static [(&'static str, u32)],
    ) -> Result<
        (
            EventLoop<'static, Client>,
            Connection,
            wl_registry::WlRegistry,
            Thread,
        ),
        Error,
    > {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, queue) = registry_queue_init::<Client>(&conn)?;
        let event_loop = EventLoop::try_new()?;
        WaylandSource::new(conn.clone(), queue)
            .insert(event_loop.handle())
            .map_err(|e| e.error.to_string())?;
        Ok((event_loop, conn, globals.registry().clone(), thread))
    }

    /// #1504, T1 (b'): a global bound for the application on the driver's connection delivers
    /// its events to the application's queue once the driver's loop has read them; the
    /// application's queue reads nothing itself.
    #[test]
    fn a_global_bound_for_the_application_reaches_its_queue() -> Result<(), Error> {
        let (mut event_loop, conn, registry, thread) = driver_on(&[("wl_shm", 1)])?;
        let mut queue = conn.new_event_queue::<Formats>();
        let shm: wl_shm::WlShm = globals::bind(&registry, &queue.handle(), 1..=2, ())?;
        assert_eq!(shm.version(), 1, "the highest the compositor offers");
        let mut formats = Formats::default();
        for _ in 0..100 {
            let timeout = Some(Duration::from_millis(10));
            dispatch(&mut event_loop, &conn, timeout, Duration::ZERO, &mut Client)?;
            queue.dispatch_pending(&mut formats)?;
            if !formats.0.is_empty() {
                break;
            }
        }
        let argb = wayland_client::WEnum::Value(wl_shm::Format::Argb8888);
        assert_eq!(formats.0, [argb]);
        drop((shm, queue, registry, event_loop, conn));
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// A global not announced, or out of reach, is an error, never the panic of
    /// wayland-client's `GlobalList::bind` on a version past the interface's description.
    #[test]
    fn a_global_absent_or_out_of_reach_is_refused() -> Result<(), Error> {
        let (event_loop, conn, registry, thread) = driver_on(&[("wl_shm", 1)])?;
        let queue = conn.new_event_queue::<Formats>();
        let qh = queue.handle();
        assert!(globals::offers(&registry, "wl_shm"));
        assert!(!globals::offers(&registry, "wl_seat"));
        let seat = globals::bind::<wl_seat::WlSeat, _, _>(&registry, &qh, 1..=1, ());
        assert!(matches!(seat, Err(BindError::NotPresent)), "{seat:?}");
        let above = globals::bind::<wl_shm::WlShm, _, _>(&registry, &qh, 2..=2, ());
        assert!(
            matches!(above, Err(BindError::UnsupportedVersion)),
            "{above:?}"
        );
        let unknown = wl_shm::WlShm::interface().version + 1;
        let past = globals::bind::<wl_shm::WlShm, _, _>(&registry, &qh, 1..=unknown, ());
        assert!(
            matches!(past, Err(BindError::UnsupportedVersion)),
            "{past:?}"
        );
        #[allow(clippy::reversed_empty_ranges)]
        let empty = globals::bind::<wl_shm::WlShm, _, _>(&registry, &qh, 1..=0, ());
        assert!(
            matches!(empty, Err(BindError::UnsupportedVersion)),
            "{empty:?}"
        );
        let zero = globals::bind::<wl_shm::WlShm, _, _>(&registry, &qh, 0..=0, ());
        assert!(
            matches!(zero, Err(BindError::UnsupportedVersion)),
            "{zero:?}"
        );
        drop((qh, queue, registry, event_loop, conn));
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// The key the fake compositor presses on every keyboard it makes.
    const KEY: u32 = 30;

    /// The keyboard bit of wl_seat.capability.
    const KEYBOARD: u32 = 2;

    /// The driver's own state for the seat's keyboard: the keys it read.
    #[derive(Default)]
    struct Keys(Vec<u32>);

    impl wayland_client::Dispatch<wl_keyboard::WlKeyboard, ()> for Keys {
        fn event(
            state: &mut Self,
            _: &wl_keyboard::WlKeyboard,
            event: wl_keyboard::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_keyboard::Event::Key { key, .. } = event {
                state.0.push(key);
            }
        }
    }

    impl
        wayland_client::Dispatch<
            wl_registry::WlRegistry,
            wayland_client::globals::GlobalListContents,
        > for Keys
    {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &wayland_client::globals::GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    wayland_client::delegate_noop!(Keys: ignore wl_seat::WlSeat);

    /// An application that opens nothing.
    struct Idle;

    impl Application for Idle {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}
    }

    /// #1504: [`Shell::wl_keyboard`] of the driver's own state follows the seat: `None` before
    /// the seat has a keyboard, the driver's keyboard once it has one, `None` again once the
    /// seat loses it.
    #[test]
    fn the_shell_hands_the_keyboard_the_seat_has() -> Result<(), Error> {
        let (client, server) = UnixStream::pair()?;
        // wl_seat 3 or later, so that the keyboard the driver releases knows wl_keyboard.release.
        let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("wl_seat", 7)];
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let mut app = new_app(
            Box::new(Idle),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        assert_eq!(
            app.shell.wl_keyboard(),
            None,
            "no keyboard before the seat has one"
        );
        // The seat bound, and its capabilities: the driver asks for the keyboard.
        queue.roundtrip(&mut app)?;
        let keyboard = app.shell.wl_keyboard();
        assert!(keyboard.is_some(), "the seat's keyboard once it has one");
        assert_eq!(
            keyboard,
            app.shell.wl_keyboard(),
            "the same keyboard each time"
        );
        // A key, then capabilities without the keyboard: the driver releases it.
        queue.roundtrip(&mut app)?;
        assert_eq!(app.shell.wl_keyboard(), None, "none once the seat lost it");
        drop((keyboard, app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// An application that records the tokens [`Application::activation_token`] is handed.
    struct Tokens(std::rc::Rc<std::cell::RefCell<Vec<(u64, String)>>>);

    impl Application for Tokens {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}

        fn activation_token(&mut self, _: &mut Shell, request: u64, token: String) {
            self.0.borrow_mut().push((request, token));
        }
    }

    /// The globals the driver needs, and xdg_activation_v1.
    const TOKENS: &[(&str, u32)] = &[
        ("wl_compositor", 4),
        ("wl_shm", 1),
        ("xdg_activation_v1", 1),
    ];

    /// Runs `act` on the driver's state, its queue and its event loop, on a [`compositor`] that
    /// offers `offered` and answers token requests when `answer` says so, with a [`Tokens`]
    /// application: what it was handed.
    fn tokens_on(
        offered: &'static [(&'static str, u32)],
        answer: bool,
        act: impl FnOnce(
            &mut App,
            &mut wayland_client::EventQueue<App>,
            &mut EventLoop<'static, App>,
        ) -> Result<(), Error>,
    ) -> Result<Vec<(u64, String)>, Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor_answering(server, offered, answer);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let handed = std::rc::Rc::default();
        let tokens = Tokens(std::rc::Rc::clone(&handed));
        let mut app = new_app(
            Box::new(tokens),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        act(&mut app, &mut queue, &mut event_loop)?;
        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(handed.take())
    }

    /// The tokens a [`Shell::with_activation_token`] closure is given, in order.
    type Given = std::rc::Rc<std::cell::RefCell<Vec<Option<String>>>>;

    /// #1878: the token asked for by [`Shell::with_activation_token`] goes to its closure once
    /// the compositor answers, and the token of [`Shell::request_activation_token`] to
    /// [`Application::activation_token`], under its number.
    #[test]
    fn an_answered_token_goes_to_its_closure_and_the_applications_to_it() -> Result<(), Error> {
        let given = Given::default();
        let handed = tokens_on(TOKENS, true, |app, queue, _| {
            let into = std::rc::Rc::clone(&given);
            app.shell
                .with_activation_token(move |token| into.borrow_mut().push(token));
            let request = app.shell.request_activation_token(None, None);
            assert_eq!(request, Some(1), "the second request asked for");
            assert!(
                given.borrow().is_empty(),
                "nothing before the compositor answers"
            );
            queue.roundtrip(app)?;
            assert!(app.shell.waiting.is_empty(), "nothing waits once answered");
            Ok(())
        })?;
        assert_eq!(*given.borrow(), [Some("token-0".to_owned())]);
        assert_eq!(handed, [(1, "token-1".to_owned())]);
        Ok(())
    }

    /// #1878: a compositor that never answers still lets the action happen, without a token,
    /// once [`TOKEN_WAIT`] has passed, and leaves nothing waiting.
    #[test]
    fn an_unanswered_token_lets_the_action_go_on_without_one() -> Result<(), Error> {
        let given = Given::default();
        let handed = tokens_on(TOKENS, false, |app, queue, event_loop| {
            let into = std::rc::Rc::clone(&given);
            app.shell
                .with_activation_token(move |token| into.borrow_mut().push(token));
            queue.roundtrip(app)?;
            assert!(
                given.borrow().is_empty(),
                "nothing before the wait runs out"
            );
            let start = Instant::now();
            while given.borrow().is_empty() && start.elapsed() < TOKEN_WAIT * 5 {
                event_loop.dispatch(Some(Duration::from_millis(50)), app)?;
            }
            assert!(start.elapsed() >= TOKEN_WAIT / 2, "not before the wait");
            assert!(
                app.shell.waiting.is_empty(),
                "nothing waits once the wait ran out"
            );
            Ok(())
        })?;
        assert_eq!(*given.borrow(), [None]);
        assert!(handed.is_empty());
        Ok(())
    }

    /// #1878: without xdg_activation_v1 the closure runs at once, without a token.
    #[test]
    fn without_the_activation_global_the_action_runs_at_once() -> Result<(), Error> {
        let given = Given::default();
        tokens_on(
            &[("wl_compositor", 4), ("wl_shm", 1)],
            true,
            |app, queue, _| {
                let into = std::rc::Rc::clone(&given);
                app.shell
                    .with_activation_token(move |token| into.borrow_mut().push(token));
                assert_eq!(*given.borrow(), [None]);
                assert!(app.shell.waiting.is_empty());
                // Read what the compositor sent, which a close would otherwise reset.
                queue.roundtrip(app)?;
                Ok(())
            },
        )?;
        Ok(())
    }

    /// What the token of a [`Shell::with_activation_token`] asked: the requests sent on its
    /// xdg_activation_token_v1, each an opcode and its arguments, with the ids of the seat and
    /// of the window's wl_surface.
    struct Asked {
        token: Vec<(u16, Vec<u8>)>,
        seat: u32,
        surface: u32,
    }

    /// Opens a window on a [`compositor`] with a seat and xdg_activation_v1, has the driver
    /// handle a click at `SERIAL` on it when `press` says so, closes the window first when
    /// `close` says so, then asks [`Shell::with_activation_token`] for a token.
    fn asked_after(press: bool, close: bool) -> Result<Asked, Error> {
        const SERIAL: u32 = 42;
        let (client, server) = UnixStream::pair()?;
        let offered = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("xdg_wm_base", 1),
            ("wl_seat", 7),
            ("xdg_activation_v1", 1),
        ];
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let mut app = new_app(
            Box::new(Idle),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        // The seat, then its keyboard's key and its loss: input before the window's click.
        queue.roundtrip(&mut app)?;
        queue.roundtrip(&mut app)?;
        let mut ui = Ui::new("Tokens", Theme::default(), false);
        ui.add(Ui::ROOT, Kind::Button("Start".into()));
        let id = app.shell.open_window(ui, "tokens")?;
        let surface = app
            .shell
            .surfaces
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.wl_surface().id().protocol_id())
            .ok_or("the window is open")?;
        let seat = app
            .shell
            .seat
            .as_ref()
            .map(|seat| seat.id().protocol_id())
            .ok_or("the seat is bound")?;
        if press {
            app.pointer_pressed(id, (1.0, 1.0), BTN_LEFT, SERIAL);
            app.shell.grab.released();
            assert_eq!(app.shell.last_input(), Some((id, SERIAL)), "the click");
        }
        if close {
            app.shell.close(id);
            assert_eq!(
                app.shell.last_input(),
                None,
                "nothing once its surface closed"
            );
        }
        app.shell.with_activation_token(|_| {});
        queue.roundtrip(&mut app)?;
        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        let requests = thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        // wl_registry.bind of xdg_activation_v1, its id the last word, then its
        // get_activation_token, the token's id the first.
        let activation = requests
            .iter()
            .find(|(_, opcode, args)| {
                *opcode == 0 && args.get(8..26) == Some(b"xdg_activation_v1\0")
            })
            .and_then(|(_, _, args)| word(args, args.len().checked_sub(4)?))
            .ok_or("xdg_activation_v1 not bound")?;
        let token = requests
            .iter()
            .find(|(object, opcode, _)| *object == activation && *opcode == 1)
            .and_then(|(_, _, args)| word(args, 0))
            .ok_or("no token asked for")?;
        let token = requests
            .into_iter()
            .filter(|(object, _, _)| *object == token)
            .map(|(_, opcode, args)| (opcode, args))
            .collect();
        Ok(Asked {
            token,
            seat,
            surface,
        })
    }

    /// #1878: the token a launch asks for after a click names the click's serial with the seat,
    /// and the surface clicked, before its commit: what the compositor grants a token on.
    #[test]
    fn a_token_asked_after_a_click_names_its_serial_seat_and_surface() -> Result<(), Error> {
        let asked = asked_after(true, false)?;
        let serial: Vec<u8> = [42, asked.seat]
            .iter()
            .flat_map(|w| w.to_ne_bytes())
            .collect();
        assert_eq!(
            asked.token,
            [
                (0, serial),
                (2, asked.surface.to_ne_bytes().to_vec()),
                (3, Vec::new())
            ],
            "set_serial, set_surface, then commit"
        );
        Ok(())
    }

    /// #1878: before any click the token names no serial and no surface, and is still asked
    /// for: the compositor then grants nothing, and the launch goes on.
    #[test]
    fn a_token_asked_before_any_click_names_neither_serial_nor_surface() -> Result<(), Error> {
        assert_eq!(asked_after(false, false)?.token, [(3, Vec::new())]);
        Ok(())
    }

    /// #1878: once the clicked surface has closed, the token names neither the click nor the
    /// surface, so a menu's row asks for its token before the menu closes.
    #[test]
    fn a_token_asked_after_the_clicked_surface_closed_names_neither() -> Result<(), Error> {
        assert_eq!(asked_after(true, true)?.token, [(3, Vec::new())]);
        Ok(())
    }

    /// An application that records the shortcuts and the keys it is handed, takes every key,
    /// and takes a shortcut when `take` says so.
    struct Shortcuts {
        take: bool,
        seen: std::rc::Rc<std::cell::RefCell<Vec<String>>>,
    }

    impl Application for Shortcuts {
        fn event(&mut self, _: &mut Shell, _: SurfaceId, _: Event) {}

        fn shortcut(&mut self, _: &mut Shell, _: SurfaceId, key: char, _: KeyModifiers) -> bool {
            self.seen.borrow_mut().push(format!("shortcut {key}"));
            self.take
        }

        fn key(&mut self, _: &mut Shell, _: SurfaceId, key: &Key, _: KeyModifiers) -> bool {
            self.seen.borrow_mut().push(format!("key {key:?}"));
            true
        }
    }

    /// A keymap of two layouts, US then Russian, whose keys are A and the apostrophe of a US
    /// keyboard.
    const US_RU: &str = r#"xkb_keymap {
    xkb_keycodes "test" { minimum = 8; maximum = 255; <AC01> = 38; <AC11> = 48; };
    xkb_types "test" {
        type "ONE_LEVEL" { modifiers = none; level_name[Level1] = "Any"; };
    };
    xkb_compat "test" { };
    xkb_symbols "test" {
        name[Group1] = "English (US)";
        name[Group2] = "Russian";
        key <AC01> { [ a ], [ Cyrillic_ef ] };
        key <AC11> { [ apostrophe ], [ Cyrillic_e ] };
    };
};"#;

    /// A lock on two outputs whose keyboard is on the first surface, the card's field on the
    /// second: the application, the driver, the two surfaces and the field. `check` runs before
    /// the connection closes.
    fn on_two_lock_surfaces(
        check: impl FnOnce(&mut App, SurfaceId, SurfaceId, WidgetId),
    ) -> Result<(), Error> {
        let offered = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("wl_output", 4),
            ("ext_session_lock_manager_v1", 1),
        ];
        locked_with(offered, |app, _, _, first, second, field| {
            check(app, first, second, field);
            Ok(())
        })
    }

    /// [`on_two_lock_surfaces`] of a compositor that offers `offered`, whose `check` also takes
    /// the queue and the event loop.
    fn locked_with(
        offered: &'static [(&'static str, u32)],
        check: impl FnOnce(
            &mut App,
            &mut EventQueue<App>,
            &mut EventLoop<'static, App>,
            SurfaceId,
            SurfaceId,
            WidgetId,
        ) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let mut event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let mut app = new_app(
            Box::new(Idle),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        let output = app.output.outputs().next().ok_or("no output")?;
        app.shell.lock()?;
        let plain = Ui::new("Locked", Theme::default(), false);
        let first = app.shell.open_lock(plain, &output)?;
        let mut card = Ui::new("Locked", Theme::default(), false);
        let field = card.trusted_password(Ui::ROOT, "Password");
        card.set_focus(Some(field));
        let second = app.shell.open_lock(card, &output)?;
        app.keyboard_focus = Some(first);
        check(&mut app, &mut queue, &mut event_loop, first, second, field)?;
        // The lock's requests answered before the connection closes.
        queue.roundtrip(&mut app)?;
        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// The request of a lock has left when [`Shell::lock`] returns, with no turn of the loop:
    /// whatever the application does next, such as reading its settings, comes after it.
    #[test]
    fn a_lock_is_asked_for_before_lock_returns() -> Result<(), Error> {
        let offered = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("ext_session_lock_manager_v1", 1),
        ];
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, offered);
        let sent = client.try_clone()?;
        let conn = Connection::from_socket(client)?;
        let (globals, queue) = registry_queue_init::<App>(&conn)?;
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, _receiver) = channel::channel();
        let mut app = new_app(
            Box::new(Idle),
            &conn,
            &globals,
            &queue.handle(),
            event_loop.handle(),
            false,
            actions,
        )?;
        app.shell.lock()?;
        // The compositor reads what was sent until here, and nothing after it.
        sent.shutdown(std::net::Shutdown::Write)?;
        let requests = thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        let name = string("ext_session_lock_manager_v1");
        let manager = requests
            .iter()
            .find(|(_, _, args)| args.get(4..4 + name.len()) == Some(&name[..]))
            .and_then(|(_, _, args)| word(args, args.len().checked_sub(4)?));
        let asked = requests
            .iter()
            .any(|(object, opcode, _)| Some(*object) == manager && *opcode == 1);
        assert!(asked, "no lock among {requests:?}");
        Ok(())
    }

    /// #2175: a key held down when the seat loses its keyboard stops the toolkit's timer, which
    /// would wake the lock at the repeat rate for as long as its surface lives.
    #[test]
    fn a_lost_keyboard_ends_the_repeat_of_a_held_key() -> Result<(), Error> {
        let offered = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("wl_output", 4),
            ("ext_session_lock_manager_v1", 1),
            ("wl_seat", 5),
        ];
        locked_with(offered, |app, queue, event_loop, first, _, _| {
            // The seat's keyboard, whose key and loss come with the next roundtrip.
            queue.roundtrip(app)?;
            let keyboard = app.shell.keyboard.clone().ok_or("no keyboard")?;
            let data = keyboard
                .data::<KeyboardData<App, ()>>()
                .ok_or("not the toolkit's")?;
            let surface = app.shell.get_mut(first).ok_or("no surface")?;
            let surface = surface.wl_surface().clone();
            let path = std::env::temp_dir().join(format!("sal-keymap-{}", std::process::id()));
            let mut options = std::fs::File::options();
            let mut keymap = options
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)?;
            std::fs::remove_file(&path)?;
            keymap.write_all(US_RU.as_bytes())?;
            keymap.write_all(&[0])?;
            let events = [
                wl_keyboard::Event::Keymap {
                    format: wayland_client::WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
                    fd: keymap.into(),
                    size: US_RU.len() as u32 + 1,
                },
                wl_keyboard::Event::RepeatInfo {
                    rate: 100,
                    delay: 10,
                },
                wl_keyboard::Event::Enter {
                    serial: 1,
                    surface,
                    keys: Vec::new(),
                },
            ];
            let (conn, qh) = (app.shell.conn.clone(), queue.handle());
            for event in events {
                data.event(app, &keyboard, event, &conn, &qh);
            }
            assert_eq!(app.keyboard_focus, Some(first));
            queue.roundtrip(app)?;
            assert!(app.shell.keyboard.is_none(), "the seat has lost it");
            // The tick already set finds nothing to repeat; after it the loop has none.
            event_loop.dispatch(Duration::from_millis(100), app)?;
            let (quiet, start) = (Duration::from_millis(200), Instant::now());
            event_loop.dispatch(quiet, app)?;
            assert!(start.elapsed() >= quiet, "the timer still runs");
            Ok(())
        })
    }

    /// A key that types `text`.
    fn typed(text: &str) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 30,
            keysym: Keysym::a,
            utf8: Some(text.into()),
        }
    }

    /// The text of the card's field.
    fn password(app: &App, surface: SurfaceId, field: WidgetId) -> String {
        let text = app.shell.ui(surface).and_then(|ui| ui.password_text(field));
        text.unwrap_or_default().to_owned()
    }

    /// D44 (#2175): the compositor keeps the keyboard on the first lock surface, and a key it
    /// sends there reaches the field on the surface the lock named; one held repeats there.
    #[test]
    fn the_card_takes_the_keys_of_every_lock_surface() -> Result<(), Error> {
        on_two_lock_surfaces(|app, first, second, field| {
            app.key(typed("a"), false);
            assert_eq!(
                password(app, second, field),
                "",
                "none named: the focused one's"
            );
            app.shell.send_lock_keys_to(second);
            app.key(typed("b"), false);
            app.repeat(typed("c"));
            assert_eq!(password(app, second, field), "bc");
            assert_eq!(app.key_receiver(), Some(second));
            app.keyboard_focus = Some(second);
            assert_eq!(app.key_receiver(), Some(second), "wherever the keyboard is");
            app.shell.close(second);
            app.keyboard_focus = Some(first);
            assert_eq!(app.key_receiver(), Some(first), "the one named has closed");
        })
    }

    /// D44: a surface that is no lock's keeps its keys while a lock surface is named, and a new
    /// lock starts with none named.
    #[test]
    fn the_card_takes_no_key_of_another_surface() -> Result<(), Error> {
        on_two_lock_surfaces(|app, first, second, _| {
            app.shell.send_lock_keys_to(second);
            let other = SurfaceId(u64::MAX);
            assert_eq!(app.shell.keys_of(other), other);
            app.shell.session_lock = None;
            assert!(app.shell.lock().is_ok(), "a second lock");
            assert_eq!(app.shell.keys_of(first), first);
        })
    }

    /// D44: the surface with the card is the focused window for a screen reader, Caps Lock shows
    /// on its field, and its characters shown in clear hide when the keyboard leaves the
    /// surface the compositor gave it to, or when another surface is named.
    #[test]
    fn the_card_is_the_focused_window_of_a_lock() -> Result<(), Error> {
        on_two_lock_surfaces(|app, first, second, field| {
            app.shell.send_lock_keys_to(second);
            app.sync_window_focus();
            assert_eq!(app.window_focus, Some(second));
            app.modifiers.caps_lock = true;
            app.draw_dirty();
            let warned = app.shell.ui(second).map(|ui| ui.caps_lock_shown(field));
            assert_eq!(warned, Some(true));
            for leave in [true, false] {
                app.shell.send_lock_keys_to(second);
                if let Some(ui) = app.shell.ui_mut(second) {
                    ui.set_field_text(field, "hunter2");
                    ui.set_peek(field, true);
                    assert!(ui.is_peeking(field), "shown in clear");
                }
                if leave {
                    app.keyboard_lost(first);
                } else {
                    app.shell.send_lock_keys_to(first);
                }
                let peeks = app.shell.ui(second).map(|ui| ui.is_peeking(field));
                assert_eq!(peeks, Some(false), "leave: {leave}");
            }
        })
    }

    /// What a [`Shortcuts`] application, on a window of a fake compositor that has the keyboard
    /// focus, is handed for `event` on [`US_RU`] with Russian active, through the driver's own
    /// key handling: Alt held when `alt`, Super when `logo`, a shortcut taken when `take`, and
    /// the key pressed, or repeated as it is held down when `repeat`.
    fn handed(held: (bool, bool, bool, bool), event: KeyEvent) -> Result<Vec<String>, Error> {
        handed_with(false, held, event)
    }

    /// [`handed`], with Ctrl held too when `ctrl`.
    fn handed_with(
        ctrl: bool,
        (alt, logo, take, repeat): (bool, bool, bool, bool),
        event: KeyEvent,
    ) -> Result<Vec<String>, Error> {
        let (client, server) = UnixStream::pair()?;
        let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 1)];
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let seen = std::rc::Rc::default();
        let application = Shortcuts {
            take,
            seen: std::rc::Rc::clone(&seen),
        };
        let mut app = new_app(
            Box::new(application),
            &conn,
            &globals,
            &qh,
            event_loop.handle(),
            false,
            actions,
        )?;
        let ui = Ui::new("Shortcuts", Theme::default(), false);
        let id = app.shell.open_window(ui, "shortcuts")?;
        app.keyboard_focus = Some(id);
        assert!(app.shell.layouts.keymap(US_RU), "the keymap read");
        app.shell.layouts.group(1);
        app.modifiers.ctrl = ctrl;
        app.modifiers.alt = alt;
        app.modifiers.logo = logo;
        if repeat {
            app.repeat(event);
        } else {
            app.key(event, false);
        }
        let handed = seen.borrow().clone();
        // The window's requests answered before the connection closes.
        queue.roundtrip(&mut app)?;
        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(handed)
    }

    /// The key A of a US keyboard, which types `ф` with the Russian layout active.
    fn ef() -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 30,
            keysym: Keysym::Cyrillic_ef,
            utf8: Some("ф".into()),
        }
    }

    /// #1504: a key pressed with Alt or Super reaches [`Application::shortcut`] first, named by
    /// the first layout that gives it a Latin letter, here `a` with Russian active: a shortcut
    /// taken ends the key there, one refused goes on to [`Application::key`] with the text the
    /// active layout types, and a key without Alt or Super never reaches `shortcut`.
    #[test]
    fn a_shortcut_comes_before_the_key_and_one_taken_ends_it() -> Result<(), Error> {
        let typed = format!("key {:?}", Key::Text("ф".into()));
        assert_eq!(handed((true, true, true, false), ef())?, ["shortcut a"]);
        assert_eq!(
            handed((true, true, false, false), ef())?,
            ["shortcut a".to_owned(), typed.clone()]
        );
        assert_eq!(handed((false, false, true, false), ef())?, [typed]);
        Ok(())
    }

    /// With Russian active, Ctrl with the key that types `ф` is Ctrl+A for a widget, at its press
    /// and as it is held down.
    #[test]
    fn ctrl_with_a_letter_is_its_command_with_a_layout_that_is_not_latin() -> Result<(), Error> {
        for repeat in [false, true] {
            assert_eq!(
                handed_with(true, (false, false, false, repeat), ef())?,
                [format!("key {:?}", Key::SelectAll)],
                "repeat: {repeat}"
            );
        }
        Ok(())
    }

    /// #1504: Alt alone and Super alone each make a key a shortcut's; AltGr, which xkb reads as
    /// ISO_Level3 and as neither, leaves the text it types to [`Application::key`] and never
    /// reaches [`Application::shortcut`], even on a key a layout names `a` and an application that
    /// would take every shortcut, as US-Intl's AltGr+A, which types `á`.
    #[test]
    fn alt_or_super_alone_make_a_shortcut_and_altgr_types() -> Result<(), Error> {
        assert_eq!(
            handed((true, false, true, false), ef())?,
            ["shortcut a"],
            "Alt"
        );
        assert_eq!(
            handed((false, true, true, false), ef())?,
            ["shortcut a"],
            "Super"
        );
        let acute = KeyEvent {
            time: 0,
            raw_code: 30,
            keysym: Keysym::aacute,
            utf8: Some("á".into()),
        };
        let typed = format!("key {:?}", Key::Text("á".into()));
        assert_eq!(
            handed((false, false, true, false), acute)?,
            [typed],
            "AltGr"
        );
        Ok(())
    }

    /// A menu a click opened from a bar's button, which shows no ring on either, takes the
    /// keys: one of them, Escape that closes the menu included, shows the ring on the button the
    /// focus goes back to, not on the menu alone (AX8's `:focus-visible`, #2008).
    #[test]
    fn a_key_in_a_menu_shows_the_ring_on_its_button_too() -> Result<(), Error> {
        for (keysym, raw_code) in [(Keysym::Down, 108), (Keysym::Escape, 1)] {
            let (client, server) = UnixStream::pair()?;
            let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 1)];
            let thread = compositor(server, offered);
            let conn = Connection::from_socket(client)?;
            let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
            let qh = queue.handle();
            let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
            let (actions, receiver) = channel::channel();
            let mut app = new_app(
                Box::new(Idle),
                &conn,
                &globals,
                &qh,
                event_loop.handle(),
                false,
                actions,
            )?;
            let mut bar = Ui::new("Bar", Theme::default(), false);
            let button = bar.add(Ui::ROOT, Kind::Button("Applications".into()));
            bar.set_has_popup(button, true);
            bar.focus_quietly(button);
            let id = app.shell.open_window(bar, "bar")?;
            app.keyboard_focus = Some(id);
            let mut menu = Ui::new("Applications", Theme::default(), false);
            let list = menu.add(Ui::ROOT, Kind::Menu);
            menu.add(list, Kind::MenuItem("Files".into()));
            menu.add(list, Kind::MenuItem("Terminal".into()));
            // The click on the button opens the menu while its press is under way.
            app.shell.grab.pressed(7);
            let popup = app
                .shell
                .show_popup(id, button, None, menu, Side::Bottom, true)?;
            app.shell.grab.released();
            let quiet =
                |app: &App, s: SurfaceId| app.shell.ui(s).map(|ui| ui.quiet_focus.is_some());
            assert_eq!(
                quiet(&app, id),
                Some(true),
                "the click left the button's ring hidden"
            );
            assert_eq!(
                quiet(&app, popup),
                Some(true),
                "and opened the menu without its ring"
            );
            let event = KeyEvent {
                time: 0,
                raw_code,
                keysym,
                utf8: None,
            };
            app.key(event, false);
            assert_eq!(
                quiet(&app, id),
                Some(false),
                "{keysym:?} shows the button's ring"
            );
            if keysym == Keysym::Escape {
                assert!(app.shell.popup.is_none(), "Escape closed the menu");
            } else {
                assert_eq!(quiet(&app, popup), Some(false), "and the menu's");
            }
            queue.roundtrip(&mut app)?;
            drop((app, receiver, event_loop, qh, queue, globals));
            conn.flush()?;
            drop(conn);
            thread
                .join()
                .map_err(|_| "the compositor's thread panicked")??;
        }
        Ok(())
    }

    /// A menu replaced by another from the same anchor, as a bar's popover whose rows changed:
    /// the button the focus passes through in between shows no ring when no key showed one,
    /// with no focus on the bar, as at the captures' opening, or a click's quiet focus on the
    /// button. A ring a key showed, on the button or on another control, stays shown; an anchor
    /// that takes no focus, as the bar's line, leaves another control's quiet focus quiet
    /// (AX8, #2128). The same whether the menu keeps its popup (#2169) or opens anew.
    #[test]
    fn a_reopened_popup_keeps_its_buttons_ring_hidden() -> Result<(), Error> {
        #[derive(Clone, Copy, Debug)]
        enum Case {
            NoFocus,
            ClickedButton,
            KeyedButton,
            KeyedOther,
            LineAfterClickedOther,
        }
        let cases = [
            Case::NoFocus,
            Case::ClickedButton,
            Case::KeyedButton,
            Case::KeyedOther,
            Case::LineAfterClickedOther,
        ];
        for (case, kept) in cases
            .into_iter()
            .flat_map(|case| [(case, false), (case, true)])
        {
            let (client, server) = UnixStream::pair()?;
            let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 3)];
            let thread = compositor(server, offered);
            let conn = Connection::from_socket(client)?;
            let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
            let qh = queue.handle();
            let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
            let (actions, receiver) = channel::channel();
            let mut app = new_app(
                Box::new(Idle),
                &conn,
                &globals,
                &qh,
                event_loop.handle(),
                false,
                actions,
            )?;
            let mut bar = Ui::new("Bar", Theme::default(), false);
            let line = bar.add(Ui::ROOT, Kind::CenterBox);
            let other = bar.add(line, Kind::Button("Clock".into()));
            let button = bar.add(line, Kind::Button("Power".into()));
            bar.set_has_popup(button, true);
            let (anchor, focus) = match case {
                Case::NoFocus => (button, button),
                Case::ClickedButton => {
                    bar.focus_quietly(button);
                    (button, button)
                }
                Case::KeyedButton => {
                    bar.set_focus(Some(button));
                    (button, button)
                }
                Case::KeyedOther => {
                    bar.set_focus(Some(other));
                    (button, button)
                }
                Case::LineAfterClickedOther => {
                    bar.focus_quietly(other);
                    (line, other)
                }
            };
            let ringed = matches!(case, Case::KeyedButton | Case::KeyedOther);
            let id = app.shell.open_window(bar, "bar")?;
            let menu = || {
                let mut menu = Ui::new("Power", Theme::default(), false);
                let list = menu.add(Ui::ROOT, Kind::Menu);
                menu.add(list, Kind::MenuItem("Lock".into()));
                menu
            };
            let first = app
                .shell
                .show_popup(id, anchor, None, menu(), Side::Bottom, true)?;
            app.shell.popup.as_mut().ok_or("the menu")?.grabs = kept;
            app.shell.get_mut(first).ok_or("the menu")?.drawn = true;
            let second = app
                .shell
                .show_popup(id, anchor, None, menu(), Side::Bottom, true)?;
            assert_eq!(
                first == second,
                kept,
                "{case:?}: the popup after the reopen"
            );
            let ui = app.shell.ui(id).ok_or("the bar's surface")?;
            assert_eq!(
                ui.focus(),
                Some(focus),
                "{case:?}, {kept}: the focus after the reopen"
            );
            let shown = ui.quiet_focus != Some(focus);
            assert_eq!(shown, ringed, "{case:?}, {kept}: the ring after the reopen");
            assert_eq!(
                ui.is_expanded(button),
                anchor == button,
                "{case:?}, {kept}: expanded"
            );
            queue.roundtrip(&mut app)?;
            drop((app, receiver, event_loop, qh, queue, globals));
            conn.flush()?;
            drop(conn);
            thread
                .join()
                .map_err(|_| "the compositor's thread panicked")??;
        }
        Ok(())
    }

    /// #2169: a menu a press opened keeps its popup, and so its grab, each time another replaces
    /// it once the press is over: the popup is asked to move, not destroyed, and waits for its
    /// place. One opened with no press opens anew, and so does any not drawn yet, or where the
    /// compositor cannot move a popup (xdg_wm_base before version 3).
    #[test]
    fn a_replaced_menu_keeps_the_grab_of_the_press_that_opened_it() -> Result<(), Error> {
        const OLD: &[(&str, u32)] = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("xdg_wm_base", 2),
            ("wl_seat", 1),
        ];
        const NEW: &[(&str, u32)] = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("xdg_wm_base", 3),
            ("wl_seat", 1),
        ];
        // The requests on the first popup: destroy 0, grab 1, reposition 2.
        for (offered, pressed, drawn, asked) in [
            (NEW, true, true, &[1, 2, 2, 0][..]),
            (NEW, true, false, &[1, 0]),
            (NEW, false, true, &[0]),
            (OLD, true, true, &[1, 0]),
        ] {
            let kept = asked.contains(&2);
            let (client, server) = UnixStream::pair()?;
            let thread = compositor(server, offered);
            let conn = Connection::from_socket(client)?;
            let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
            let qh = queue.handle();
            let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
            let (actions, receiver) = channel::channel();
            let mut app = new_app(
                Box::new(Idle),
                &conn,
                &globals,
                &qh,
                event_loop.handle(),
                false,
                actions,
            )?;
            queue.roundtrip(&mut app)?;
            assert!(app.shell.seat.is_some(), "the seat a grab names");
            let mut bar = Ui::new("Bar", Theme::default(), false);
            let button = bar.add(Ui::ROOT, Kind::Button("Accessibility".into()));
            bar.set_has_popup(button, true);
            let id = app.shell.open_window(bar, "bar")?;
            let menu = |title: &str| {
                let mut menu = Ui::new(title, Theme::default(), false);
                let list = menu.add(Ui::ROOT, Kind::Menu);
                menu.add(list, Kind::MenuItem("High contrast".into()));
                menu
            };
            if pressed {
                app.shell.grab.pressed(7);
            }
            let first = app
                .shell
                .open_popup(id, button, menu("first"), Side::Bottom)?;
            app.shell.grab.released();
            let menu_surface = app.shell.get_mut(first).ok_or("the menu")?;
            (menu_surface.configured, menu_surface.drawn) = (drawn, drawn);
            let Shown::Popup(popup) = &menu_surface.shown else {
                return Err("the menu is a popup".into());
            };
            let popup = popup.xdg_popup().id().protocol_id();
            for title in ["second", "third"] {
                let next = app
                    .shell
                    .open_popup(id, button, menu(title), Side::Bottom)?;
                assert_eq!(
                    next == first,
                    kept,
                    "{offered:?}, {pressed}, {drawn}: {title}"
                );
                let open = app.shell.get_mut(next).ok_or("the menu")?;
                assert_eq!(open.ui.title, title);
                assert!(!open.configured, "{title} waits for its place");
            }
            assert_eq!(app.shell.surfaces.len(), 2, "the window and one menu");
            app.shell.close_popup();
            assert_eq!(app.shell.surfaces.len(), 1, "the menu closes");
            drop((app, receiver, event_loop, qh, queue, globals));
            conn.flush()?;
            drop(conn);
            let requests = thread
                .join()
                .map_err(|_| "the compositor's thread panicked")??;
            let on_popup = requests.iter().filter(|(object, ..)| *object == popup);
            let on_popup: Vec<u16> = on_popup.map(|(_, opcode, _)| *opcode).collect();
            assert_eq!(on_popup, asked, "{offered:?}, {pressed}, {drawn}");
        }
        Ok(())
    }

    /// Runs `test` on the driver with a window of `ui`, over a compositor that shows menus.
    fn on_window(
        ui: Ui,
        test: impl FnOnce(&mut App, SurfaceId) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (client, server) = UnixStream::pair()?;
        let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 3)];
        let thread = compositor(server, offered);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let handle = event_loop.handle();
        let mut app = new_app(Box::new(Idle), &conn, &globals, &qh, handle, false, actions)?;
        let id = app.shell.open_window(ui, "test")?;
        test(&mut app, id)?;
        // The requests answered before the connection closes.
        queue.roundtrip(&mut app)?;
        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// A view of `names`, each a button that opens a menu and has its name as its tooltip, under
    /// the root's key `key`.
    fn buttons(key: &str, names: &[&str]) -> (Ui, Vec<WidgetId>) {
        let mut ui = Ui::new("t", Theme::default(), false);
        ui.set_key(Ui::ROOT, key);
        let add = |name: &&str| {
            let button = ui.add(Ui::ROOT, Kind::Button((*name).into()));
            ui.set_tooltip(button, Some(name));
            ui.set_has_popup(button, true);
            button
        };
        let ids = names.iter().map(add).collect();
        ui.layout();
        (ui, ids)
    }

    /// The menu stays on the button it opened from when the view is drawn again, and on none
    /// when that button went or another view came, whatever has its name or its slot: the button
    /// says it is expanded, and takes the focus once the menu closes.
    #[test]
    fn an_open_menu_follows_its_button_in_the_same_view_alone() -> Result<(), Error> {
        for (key, names, on) in [
            ("page", ["New", "Files", "More"], Some(2)),
            ("page", ["New", "Other", "Last"], None),
            ("dialog", ["New", "More", "Last"], None),
        ] {
            for whole in [true, false] {
                let (ui, ids) = buttons("page", &["Files", "More"]);
                on_window(ui, |app, id| {
                    let menu = buttons("menu", &["Open"]).0;
                    app.shell
                        .show_popup(id, ids[1], None, menu, Side::Bottom, true)?;
                    let (ui, ids) = buttons(key, &names);
                    let case = format!("{key}, {names:?}, replaced: {whole}");
                    if whole {
                        app.shell.replace_ui(id, ui);
                        let ui = app.shell.ui(id).ok_or("the window")?;
                        let expanded = ids.iter().position(|&id| ui.is_expanded(id));
                        assert_eq!(expanded, on, "{case}: expanded");
                    } else {
                        *app.shell.ui_mut(id).ok_or("the window")? = ui;
                    }
                    app.shell.close_popup();
                    let ui = app.shell.ui(id).ok_or("the window")?;
                    let focus = ids.iter().position(|&id| ui.focus() == Some(id));
                    assert_eq!(focus, on, "{case}: the focus");
                    assert!(!ids.iter().any(|&id| ui.is_expanded(id)), "{case}: closed");
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// A menu opened again from its button keeps the focus when its root has the key the open one
    /// has, with no other key in either, and starts afresh when the root has another.
    #[test]
    fn a_menu_opened_again_is_known_by_its_roots_key() -> Result<(), Error> {
        for (key, on) in [("list", Some(2)), ("question", None)] {
            let (ui, ids) = buttons("page", &["Files"]);
            on_window(ui, |app, id| {
                let (menu, items) = buttons("list", &["Open", "Close"]);
                let menu = app.shell.open_popup(id, ids[0], menu, Side::Bottom)?;
                let ui = app.shell.ui_mut(menu).ok_or("the menu")?;
                ui.set_focus(Some(items[1]));
                let (again, items) = buttons(key, &["New", "Open", "Close"]);
                let menu = app.shell.open_popup(id, ids[0], again, Side::Bottom)?;
                let ui = app.shell.ui(menu).ok_or("the menu opened again")?;
                let focus = items.iter().position(|&item| ui.focus() == Some(item));
                // The first item takes the focus of a menu that starts afresh.
                assert_eq!(focus.filter(|&at| at != 0), on, "{key}");
                Ok(())
            })?;
        }
        Ok(())
    }

    /// The tooltip that waited while the view was drawn again is the one of the button the
    /// pointer was on, and no tooltip when that button went: not the one of the button in its
    /// slot.
    #[test]
    fn a_waiting_tooltip_follows_its_button() -> Result<(), Error> {
        for (names, on) in [
            (["New", "Files", "More"], Some(2)),
            (["New", "Other", "Last"], None),
        ] {
            let (ui, ids) = buttons("page", &["Files", "More"]);
            on_window(ui, |app, id| {
                app.point_tooltip(Some((id, ids[1])));
                let (ui, ids) = buttons("page", &names);
                *app.shell.ui_mut(id).ok_or("the window")? = ui;
                // The first wait.
                app.tooltip_due(1);
                let ui = app.shell.ui(id).ok_or("the window")?;
                let tip = app.shell.popup.and_then(|open| open.anchor_in(ui));
                assert_eq!(tip, on.map(|at: usize| ids[at]), "{names:?}");
                assert_eq!(app.shell.popup.is_some(), on.is_some(), "{names:?}");
                Ok(())
            })?;
        }
        Ok(())
    }

    /// A text still being read from the clipboard goes into the field it was asked for, wherever
    /// that is in the view drawn again, and never into the field that has its slot, or its name in
    /// other widgets the application put in place.
    #[test]
    fn a_paste_goes_into_the_field_it_was_asked_for_or_into_none() -> Result<(), Error> {
        let view = |key: &str, names: &[&str]| {
            let mut ui = Ui::new("t", Theme::default(), false);
            ui.set_key(Ui::ROOT, key);
            for name in names {
                ui.field(Ui::ROOT, name, "");
            }
            ui.layout();
            ui
        };
        // The view that comes while the text is read, whether the driver knows it for the same
        // one drawn again, and the fields' texts once it was.
        type Next<'a> = (&'a str, &'a [&'a str], bool);
        let cases: [(Option<Next>, &[&str]); 6] = [
            (None, &["read"]),
            (Some(("page", &["Street", "Name"], true)), &["", "read"]),
            (Some(("page", &["Street"], true)), &[""]),
            (Some(("dialog", &["Name"], true)), &[""]),
            (Some(("page", &["Street"], false)), &[""]),
            (Some(("page", &["Name"], false)), &[""]),
        ];
        for (next, texts) in cases {
            on_window(view("page", &["Name"]), |app, id| {
                let surface = app.shell.get_mut(id).ok_or("the window")?;
                let name = surface
                    .ui
                    .ids()
                    .find(|&id| surface.ui.field_text(id).is_some());
                surface.paste = name.map(|name| surface.ui.hold(name));
                match next {
                    Some((key, names, true)) => {
                        app.shell.replace_ui(id, view(key, names));
                    }
                    Some((key, names, false)) => {
                        *app.shell.ui_mut(id).ok_or("the window")? = view(key, names);
                    }
                    None => {}
                }
                app.pasted(id, "read");
                let ui = app.shell.ui(id).ok_or("the window")?;
                let now: Vec<String> = ui.ids().filter_map(|id| ui.field_text(id)).collect();
                assert_eq!(now, texts, "{next:?}");
                Ok(())
            })?;
        }
        Ok(())
    }

    /// With a menu open on a menu bar, a press on another control closes it and clicks that
    /// control; on the menu's own button, beside the controls, or on any other surface, it only
    /// closes it.
    #[test]
    fn a_press_on_a_menu_bar_goes_from_one_menu_to_the_next() -> Result<(), Error> {
        for (menu_bar, on, clicks) in [
            (true, Some("Sound"), true),
            (true, Some("Power"), false),
            (true, None, false),
            (false, Some("Sound"), false),
        ] {
            let (client, server) = UnixStream::pair()?;
            let offered = &[("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 3)];
            let thread = compositor(server, offered);
            let conn = Connection::from_socket(client)?;
            let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
            let qh = queue.handle();
            let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
            let (actions, receiver) = channel::channel();
            let handle = event_loop.handle();
            let mut app = new_app(Box::new(Idle), &conn, &globals, &qh, handle, false, actions)?;
            let mut bar = Ui::new("Bar", Theme::default(), false);
            bar.menu_bar = menu_bar;
            let power = bar.add(Ui::ROOT, Kind::Button("Power".into()));
            let sound = bar.add(Ui::ROOT, Kind::Button("Sound".into()));
            bar.layout();
            let rect = match on {
                Some("Power") => bar.widget(power).rect,
                Some(_) => bar.widget(sound).rect,
                None => Rect {
                    x: -9.0,
                    y: -9.0,
                    w: 0.0,
                    h: 0.0,
                },
            };
            let at = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            let id = app.shell.open_window(bar, "bar")?;
            let mut menu = Ui::new("Power", Theme::default(), false);
            let list = menu.add(Ui::ROOT, Kind::Menu);
            menu.add(list, Kind::MenuItem("Lock".into()));
            app.shell.open_popup(id, power, menu, Side::Bottom)?;
            app.pointer_pressed(id, at, BTN_LEFT, 7);
            assert!(
                app.shell.popup.is_none(),
                "{menu_bar}, {on:?}: the menu closes"
            );
            let ui = app.shell.ui_mut(id).ok_or("the bar")?;
            let clicked = ui.pointer_release(at.0, at.1, PointerButton::Primary);
            let expected = clicks.then_some(Event::Clicked(sound));
            assert_eq!(clicked, expected, "{menu_bar}, {on:?}");
            queue.roundtrip(&mut app)?;
            drop((app, receiver, event_loop, qh, queue, globals));
            conn.flush()?;
            drop(conn);
            thread
                .join()
                .map_err(|_| "the compositor's thread panicked")??;
        }
        Ok(())
    }

    /// #2174: a surface hidden at 1x1 that a layer change stretches over its output waits for the
    /// length the compositor gives it: drawn at once, its widgets would show for a frame at
    /// their own size in the output's corner. A later change that keeps it stretched, as of the
    /// keyboard's mode, waits for nothing: no configure answers it.
    #[test]
    fn a_layer_surface_newly_stretched_waits_for_its_length() -> Result<(), Error> {
        const OFFERED: &[(&str, u32)] = &[
            ("wl_compositor", 4),
            ("wl_shm", 1),
            ("zwlr_layer_shell_v1", 4),
        ];
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, OFFERED);
        let conn = Connection::from_socket(client)?;
        let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
        let qh = queue.handle();
        let event_loop: EventLoop<'static, App> = EventLoop::try_new()?;
        let (actions, receiver) = channel::channel();
        let handle = event_loop.handle();
        let mut app = new_app(Box::new(Idle), &conn, &globals, &qh, handle, false, actions)?;
        queue.roundtrip(&mut app)?;
        let hidden = || LayerOptions::new(Layer::Background);
        let shown = LayerOptions {
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            ..LayerOptions::new(Layer::Overlay)
        };
        let ui = Ui::new("Panel", Theme::default(), false);
        let id = app.shell.open_layer(ui, hidden(), None)?;
        app.shell.get_mut(id).ok_or("the panel")?.configured = true;

        app.shell.set_layer(id, &shown)?;
        app.changed(id, None);
        let panel = app.shell.get_mut(id).ok_or("the panel")?;
        assert!(
            !panel.configured && !panel.drawn,
            "drawn before its length came"
        );

        panel.configured = true;
        app.changed(id, None);
        let panel = app.shell.get_mut(id).ok_or("the panel")?;
        assert!(panel.drawn, "not drawn once its length has come");
        app.shell.set_layer(id, &shown)?;
        let panel = app.shell.get_mut(id).ok_or("the panel")?;
        assert!(panel.configured, "waits for a configure that does not come");
        app.shell.set_layer(id, &hidden())?;
        let panel = app.shell.get_mut(id).ok_or("the panel")?;
        assert!(
            panel.configured,
            "a surface no longer stretched has its own size"
        );

        drop((app, receiver, event_loop, qh, queue, globals));
        conn.flush()?;
        drop(conn);
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// #1504: a dead key, as `'` of US-Intl, types nothing on its press, and is still a
    /// shortcut's key: Super with it reaches [`Application::shortcut`], named `'`, which takes it.
    #[test]
    fn a_dead_key_reaches_the_shortcut() -> Result<(), Error> {
        let dead = KeyEvent {
            time: 0,
            raw_code: 40,
            keysym: Keysym::dead_acute,
            utf8: None,
        };
        assert_eq!(handed((false, true, true, false), dead)?, ["shortcut '"]);
        Ok(())
    }

    /// #1504: a shortcut held down does not act again at the repeat rate: the repeat of a key
    /// held with Alt and Super never reaches [`Application::shortcut`], and goes to
    /// [`Application::key`] alone.
    #[test]
    fn a_repeat_never_reaches_the_shortcut() -> Result<(), Error> {
        let typed = format!("key {:?}", Key::Text("ф".into()));
        assert_eq!(handed((true, true, true, true), ef())?, [typed]);
        Ok(())
    }

    /// #1504: the seat's keyboard handed to the application ([`Shell::wl_keyboard`]) brings it
    /// no key. The keyboard's events go to the driver's queue, which made it, with the driver's
    /// data; the application's queue, on which it binds the global that names the keyboard,
    /// dispatches none of them.
    #[test]
    fn the_keyboard_handed_to_the_application_brings_it_no_key() -> Result<(), Error> {
        let (client, server) = UnixStream::pair()?;
        let thread = compositor(server, &[("wl_seat", 1)]);
        let conn = Connection::from_socket(client)?;
        let (globals, mut driver) = registry_queue_init::<Keys>(&conn)?;
        let seat: wl_seat::WlSeat = globals.bind(&driver.handle(), 1..=1, ())?;
        let keyboard = seat.get_keyboard(&driver.handle(), ());
        let handed = keyboard.clone();
        let mut application = conn.new_event_queue::<Formats>();
        let mut keys = Keys::default();
        driver.roundtrip(&mut keys)?;
        assert_eq!(keys.0, [KEY], "the driver reads the key");
        let mut formats = Formats::default();
        let read = application.dispatch_pending(&mut formats)?;
        assert_eq!(read, 0, "the application reads none");
        assert_eq!(
            handed, keyboard,
            "the application names the driver's keyboard"
        );
        drop((handed, keyboard, seat, application, globals, driver, conn));
        thread
            .join()
            .map_err(|_| "the compositor's thread panicked")??;
        Ok(())
    }

    /// SL2: a window is raised with the token it is given, on its own wl_surface.
    #[test]
    fn a_window_is_raised_with_the_token_it_is_given() -> Result<(), Error> {
        let raised = raise(WITH_ACTIVATION, |activation, surface| {
            activate(activation, Some(surface), "a-token-of-the-caller")
        })?;
        assert!(raised.asked);
        let expected = Some(("a-token-of-the-caller".to_owned(), raised.surface));
        assert_eq!(raised.activations(), [expected]);
        Ok(())
    }

    /// Without xdg_activation_v1 nothing is asked: the caller goes on without raising.
    #[test]
    fn without_the_activation_global_no_window_is_raised() -> Result<(), Error> {
        let raised = raise(&[("wl_compositor", 4)], |activation, surface| {
            activate(activation, Some(surface), "a-token-of-the-caller")
        })?;
        assert!(!raised.asked);
        assert_eq!(raised.activation, None);
        // get_registry, sync, the wl_compositor bound, its wl_surface, the closing sync.
        let sent: Vec<_> = raised.requests.iter().map(|(o, op, _)| (*o, *op)).collect();
        assert_eq!(
            sent,
            [(1, 1), (1, 0), (2, 0), (raised.compositor, 0), (1, 0)]
        );
        Ok(())
    }

    /// Without a wl_surface, as `Shell::activate_window` has none for an id no longer open,
    /// nothing is asked, though the global is bound.
    #[test]
    fn without_a_surface_no_window_is_raised() -> Result<(), Error> {
        let raised = raise(WITH_ACTIVATION, |activation, _| {
            activate(activation, None, "a-token-of-the-caller")
        })?;
        assert!(!raised.asked);
        assert!(raised.activation.is_some(), "the global is bound");
        assert!(raised.activations().is_empty());
        Ok(())
    }

    /// A token with a NUL, which the request cannot carry, is not asked with: the request's
    /// conversion of it to a C string would panic, and a panic aborts.
    #[test]
    fn a_token_with_a_nul_raises_nothing() -> Result<(), Error> {
        let raised = raise(WITH_ACTIVATION, |activation, surface| {
            activate(activation, Some(surface), "a-token\0of-the-caller")
        })?;
        assert!(!raised.asked);
        assert!(raised.activation.is_some(), "the global is bound");
        assert!(raised.activations().is_empty());
        Ok(())
    }

    /// A token too long for one Wayland message is not asked with, and the longest that fits,
    /// whose request takes the whole 4096 bytes, is.
    #[test]
    fn a_token_too_long_for_one_message_raises_nothing() -> Result<(), Error> {
        let longest = "t".repeat(MAX_TOKEN_LEN);
        let raised = raise(WITH_ACTIVATION, |activation, surface| {
            activate(activation, Some(surface), &longest)
        })?;
        assert!(raised.asked);
        assert_eq!(
            raised.activations(),
            [Some((longest.clone(), raised.surface))]
        );
        let sizes: Vec<_> = raised
            .requests
            .iter()
            .filter(|(object, opcode, _)| Some(*object) == raised.activation && *opcode == 2)
            .map(|(_, _, args)| 8 + args.len())
            .collect();
        assert_eq!(sizes, [4096]);

        let too_long = "t".repeat(MAX_TOKEN_LEN + 1);
        let raised = raise(WITH_ACTIVATION, |activation, surface| {
            activate(activation, Some(surface), &too_long)
        })?;
        assert!(!raised.asked);
        assert!(raised.activation.is_some(), "the global is bound");
        assert!(raised.activations().is_empty());
        Ok(())
    }

    /// `Shell::activate_window` raises the surface of its id, and none for an id no longer
    /// open.
    #[test]
    fn the_surface_of_an_id_is_the_one_raised() {
        let open = [(SurfaceId(1), "first"), (SurfaceId(2), "second")];
        let id = |surface: &(SurfaceId, &str)| surface.0;
        assert_eq!(by_id(&open, SurfaceId(2), id), Some(&open[1]));
        assert_eq!(by_id(&open, SurfaceId(1), id), Some(&open[0]));
        assert_eq!(by_id(&open, SurfaceId(3), id), None);
    }
}
