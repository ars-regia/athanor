//! The overview's surfaces (doc_overview.md OV4 to OV14, as section 9 amends them): one layer
//! surface per output, opened when the output is announced and kept for its life, switched in
//! place between three states, and one hot-corner surface per output.
//!
//! - **Hidden:** 1×1 on the background layer, nothing drawn, no input, no keyboard, out of the
//!   accessibility tree.
//! - **Indicator** (OV12): centred on the overlay layer, the workspace's card, no input, no
//!   keyboard, for a second after the output's active workspace changed while the overview was
//!   hidden.
//! - **Shown:** over the whole output on the overlay layer with the keyboard: the strip of the
//!   output's workspaces and the grid of the selected one's windows (OV5), or of one
//!   application's windows (OV11), with the pointer's and the keyboard's actions of OV7 and
//!   OV8, the menus, the drags, and typing handed to the launcher (OV9).
//!
//! Thumbnails come from the compositor's captures, one in flight at a time, a workspace's once
//! per opening and a shown window's again at most four times a second (OV6, OV32); the first
//! frame draws the ones cached from the last opening, or the application's icon. They stay in
//! memory, and the lock drops them all: the cache, the drawn widgets and the captures still in
//! flight, whose results are refused by the opening they belong to (OV10).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::{Duration, Instant};

use athanor_apps::entries::Apps;
use athanor_apps::sal::{entry_icon, Icons, ENTRY_ICON};
use athanor_overview::bus::{Call, Lock};
use athanor_overview::i18n::{is_rtl, tr, tr_fill};
use athanor_overview::indicator::Indicator;
use athanor_overview::model::{self, Axis, Strip};
use athanor_overview::navigate::{self, Effect, Focus, Nav};
use athanor_overview::place::{self, Frame, Item, Placed};
use athanor_overview::state::{State, View};
use athanor_overview::{a11y, drag, hot_corner, layout, menu, thumbnail};
use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, OutputInfo, Side};
use athanor_sal::{
    Application, Curve, Event, Image, Key, KeyModifiers, Kind, LayerOptions, Motion, Pose,
    Priority, Rect, Rgba, Shell, SurfaceId, Theme, Ui, WidgetId, Wrap,
};
use athanor_style::appearance::Appearance;
use athanor_style::sal;
use athanor_sulphur_client::{Client, WindowId, WorkspaceId, WorkspacePicture};
use gio::prelude::*;

/// The layer shell's namespace of every overview surface (OV4).
const NAMESPACE: &str = "athanor-overview";
/// The layer shell's namespace of the hot corners (OV14).
const CORNER_NAMESPACE: &str = "athanor-overview-corner";
const ICON_THEME: &str = "Adwaita";
/// How long a move sent to the compositor may take to show before it is said to have failed.
const MOVE_BOUND: Duration = Duration::from_secs(2);
/// How often a shown window is captured again at most (OV6).
const REFRESH: Duration = Duration::from_millis(250);
/// The least time between two switches by the wheel over the strip (OV7).
const WHEEL_STEP: Duration = Duration::from_millis(200);
/// Two clicks on one miniature within this time are a double-click (OV7), GTK's default.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// The size of the application's icon drawn on a card without a thumbnail.
const PLACEHOLDER_ICON: u16 = 64;
/// The largest side a window's thumbnail is kept at, in physical pixels, when it is drawn in a
/// miniature only.
const PIECE_SIDE: u32 = 480;
/// The GNOME schema and key of the hot corner's setting (OV14, decision 8).
const HOT_CORNER_SCHEMA: &str = "org.gnome.desktop.interface";
const HOT_CORNER_KEY: &str = "enable-hot-corners";

/// A thumbnail kept: a window's capture, or a workspace's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Thumb<W = WindowId, S = WorkspaceId> {
    Window(W),
    Workspace(S),
}

/// What reaches the surfaces from outside the toolkit's loop.
pub enum Input {
    Call(Call),
    Lock(Lock),
    /// SIGTERM, or the overview's name is not served any more: the surfaces close.
    Stop,
    /// The windows or the workspaces changed.
    Compositor,
    Appearance(Appearance),
    /// The installed applications changed.
    Apps,
    /// The hot corner's setting changed.
    HotCorner,
    /// A capture of the opening numbered so, scaled down.
    Captured {
        opening: u64,
        thumb: Thumb,
        image: Image,
    },
    /// The workspace's own capture failed or was refused in that opening: it is drawn from the
    /// windows of `captured` and the rest schematically (OV32).
    FellBack {
        opening: u64,
        workspace: WorkspaceId,
        captured: Vec<WindowId>,
    },
    /// The move numbered so has had [`MOVE_BOUND`] to show.
    MoveDue {
        serial: u64,
    },
    /// The indicator numbered so on the surface has stayed its second.
    IndicatorDone {
        surface: SurfaceId,
        serial: u64,
    },
}

/// The state of one output's surface (OV4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Hidden,
    /// The indicator card numbered so.
    Indicator(u64),
    Shown,
    /// Shown, fading out: no input and no keyboard, hidden once the motion settles.
    Leaving,
}

/// The widgets of a shown surface.
#[derive(Clone, Debug)]
struct Drawn<W = WindowId, S = WorkspaceId> {
    /// How many workspaces the strip had when drawn.
    workspaces: usize,
    /// The miniature of each workspace of the strip, in its order; none without a strip.
    miniatures: Vec<WidgetId>,
    /// The card of each window of the grid, in reading order, with its window.
    cards: Vec<(WidgetId, W)>,
    /// The cards' places, in reading order.
    placed: Vec<Placed>,
    /// The thumbnail each window of the grid is captured at, in physical pixels.
    jobs: Vec<(W, u32, u32)>,
    /// The miniature each workspace of the strip is captured at, in physical pixels.
    minis: Vec<(S, u32, u32)>,
    /// The picture that shows each thumbnail, with the frame a capture fills: a capture that
    /// lands replaces its image in place, so that the widgets, a drag or a menu among them,
    /// stay as they are (OV6).
    pictures: HashMap<Thumb<W, S>, (WidgetId, Frame)>,
    /// The line saying what an action could not do.
    notice: Option<WidgetId>,
}

impl<W, S> Default for Drawn<W, S> {
    fn default() -> Self {
        Drawn {
            miniatures: Vec::new(),
            cards: Vec::new(),
            placed: Vec::new(),
            jobs: Vec::new(),
            minis: Vec::new(),
            workspaces: 0,
            pictures: HashMap::new(),
            notice: None,
        }
    }
}

/// One output's surface.
struct Output {
    connector: Option<String>,
    /// Its logical size.
    size: (f64, f64),
    scale: u16,
    mode: Mode,
    /// The selected workspace of its strip.
    selected: usize,
    focus: Focus,
    drawn: Drawn,
    /// What the last action could not do, shown until the next one.
    notice: Option<String>,
    /// The order of that failure among the moves sent.
    failed_at: u64,
}

impl Output {
    fn new() -> Output {
        Output {
            connector: None,
            size: (0.0, 0.0),
            scale: 1,
            mode: Mode::Hidden,
            selected: 0,
            focus: Focus::Strip(0),
            drawn: Drawn::default(),
            notice: None,
            failed_at: 0,
        }
    }
}

/// Whether an output's surface in `mode` is to show an overview that is already shown: a
/// monitor plugged while it is open (OV10).
fn joins(shown: bool, mode: Mode) -> bool {
    shown && mode != Mode::Shown
}

/// Whether the surface of an output is owed the indicator once it has left: a change that
/// came while it was still leaving (OV12).
fn owed(indicator: Option<&Indicator>, now: Duration) -> bool {
    indicator.is_some_and(|i| i.shown(now))
}

/// The miniature to select: `kept`, or the active workspace's when the surface was last drawn
/// without any of the `drawn` workspaces it now has, as when its strip arrives after it.
fn selection<W, S>(drawn: usize, kept: usize, strip: &Strip<W, S>) -> usize {
    let selected = if drawn == 0 {
        strip.workspaces.iter().position(|w| w.active).unwrap_or(0)
    } else {
        kept
    };
    selected.min(strip.workspaces.len().saturating_sub(1))
}

/// The miniatures of `jobs` not yet captured in this opening, now counted as captured.
fn fresh<S: Copy + Eq + Hash>(
    jobs: &[(S, u32, u32)],
    taken: &mut HashSet<S>,
) -> Vec<(S, u32, u32)> {
    jobs.iter()
        .filter(|job| taken.insert(job.0))
        .copied()
        .collect()
}

/// What a turn has to say on each surface, said once its rebuilds are done: a rebuild
/// replaces the widgets, and an announcement waiting on them with it.
struct Speech<K>(HashMap<K, (String, Priority)>);

impl<K: Eq + Hash> Speech<K> {
    /// The later text stands, but a failure is not talked over.
    fn say(&mut self, surface: K, text: String, priority: Priority) {
        let failed = matches!(self.0.get(&surface), Some((_, Priority::Assertive)));
        if priority == Priority::Assertive || !failed {
            self.0.insert(surface, (text, priority));
        }
    }
}

/// An open menu: its popup and what each item does.
struct OpenMenu {
    popup: SurfaceId,
    /// The output's surface the menu opened on.
    on: SurfaceId,
    /// The window of a card's menu.
    window: Option<WindowId>,
    items: Vec<(WidgetId, menu::Item<WorkspaceId>)>,
}

/// The thumbnails and the opening they belong to: the lock drops the first and moves on the
/// second, so that a capture still in flight is refused when it lands (OV10).
struct Thumbs<W = WindowId, S = WorkspaceId> {
    state: State<Thumb<W, S>, Image>,
    /// The opening shown, 0 when hidden; read by the capture task.
    opening: Rc<Cell<u64>>,
    openings: u64,
    /// The workspaces drawn from their windows in this opening, with the windows captured.
    fallbacks: HashMap<S, Vec<W>>,
    /// Whether `LockedHint` is watched: without the watch no thumbnail outlives an opening.
    watched: bool,
    /// Whether the opening shown was unwatched for a while: a lock may have gone unseen, so its
    /// thumbnails go with it even when the watch is back.
    missed: bool,
    /// Whether the session is locked, as the watch last said: nothing opens until it unlocks,
    /// neither the hot corner nor a call queued before the lock (OV10).
    locked: bool,
}

impl<W: Eq + Hash, S: Eq + Hash> Thumbs<W, S> {
    fn new() -> Thumbs<W, S> {
        Thumbs {
            state: State::default(),
            opening: Rc::new(Cell::new(0)),
            openings: 0,
            fallbacks: HashMap::new(),
            watched: true,
            missed: false,
            locked: false,
        }
    }

    /// A new opening, whose number the captures it starts carry; none while locked.
    fn open(&mut self) -> Option<u64> {
        if self.locked {
            return None;
        }
        // 0 stands for no opening.
        self.openings = self.openings.wrapping_add(1).max(1);
        self.opening.set(self.openings);
        self.fallbacks.clear();
        self.missed |= !self.watched;
        Some(self.openings)
    }

    /// The overview hid: the captures in flight stop, and every thumbnail goes if the lock's
    /// watch is lost or was during the opening.
    fn close(&mut self) {
        self.opening.set(0);
        if !self.watched || self.missed {
            self.state.on_locked();
        }
        self.missed = false;
    }

    /// The session unlocked, as the watch says: the overview may open again.
    fn unlock(&mut self) {
        self.watched = true;
        self.locked = false;
    }

    /// The lock's watch is lost: until it is back no thumbnail outlives its opening, and the
    /// overview stops refusing on its own, since no unlock reaches it meanwhile. The bus
    /// refuses each call while its own read of `LockedHint` says locked or fails, and the
    /// session's lock surface covers the hot corner (OV10).
    fn unwatch(&mut self) {
        self.watched = false;
        self.missed = self.opening.get() != 0;
        self.locked = false;
    }

    /// The session locked: hidden, every thumbnail dropped, every capture in flight refused.
    fn lock(&mut self) {
        self.watched = true;
        self.missed = false;
        self.locked = true;
        self.opening.set(0);
        self.state.on_locked();
        self.fallbacks.clear();
    }

    /// Drops the thumbnails of the windows not among `windows` and of the workspaces on no
    /// strip of `strips`, so that no closed window's pixels stay in the process (OV6).
    fn prune(&mut self, windows: &[W], strips: &[Strip<W, S>]) {
        self.state.retain(|thumb| match thumb {
            Thumb::Window(window) => windows.contains(window),
            Thumb::Workspace(workspace) => strips
                .iter()
                .any(|strip| strip.workspaces.iter().any(|space| space.id == *workspace)),
        });
    }

    /// Keeps a capture of `opening`, unless the overview hid or locked since it was asked.
    fn take(&mut self, opening: u64, thumb: Thumb<W, S>, image: Image) -> bool {
        if opening == 0 || opening != self.opening.get() {
            return false;
        }
        self.state.keep(thumb, image);
        true
    }
}

pub struct Overview {
    inputs: Rc<RefCell<Vec<Input>>>,
    client: Rc<Client>,
    /// The session bus, for the launcher's call (OV9).
    session: zbus::Connection,
    runtime: tokio::runtime::Handle,
    thumbs: Thumbs,
    /// The capture task of the last opening.
    capturing: Option<glib::JoinHandle<()>>,
    strips: Vec<Strip<WindowId, WorkspaceId>>,
    outputs: HashMap<SurfaceId, Output>,
    /// The hot corner of each output, by connector (OV14).
    corners: HashMap<String, SurfaceId>,
    /// The grid's windows the capture task refreshes, with their sizes.
    grid_jobs: Rc<RefCell<Vec<(WindowId, u32, u32)>>>,
    /// The miniatures of every shown strip, for the capture task.
    mini_jobs: Rc<RefCell<Vec<(WorkspaceId, u32, u32)>>>,
    /// A transparent pixel: the image of a button whose picture is drawn over it.
    clear: Image,
    appearance: Appearance,
    icons: Icons,
    apps: Apps,
    /// The active workspace of each output, by connector, as last seen.
    actives: HashMap<String, WorkspaceId>,
    /// The workspace the overview activated on each output, whose change shows no indicator.
    ours: HashMap<String, WorkspaceId>,
    indicators: HashMap<String, Indicator>,
    serials: u64,
    hot_corners: Option<gio::Settings>,
    last_click: Option<(WidgetId, Instant)>,
    last_wheel: Option<Instant>,
    menu: Option<OpenMenu>,
    /// The moves sent and not yet seen in the strips.
    moving: drag::Pending<WindowId, WorkspaceId, Moving>,
    /// Said at the end of the turn.
    speech: Speech<SurfaceId>,
    epoch: Instant,
    /// The surfaces are closed: the next turn ends the loop, whatever it is given.
    stopping: bool,
}

/// What to say about a move sent to the compositor, once the strips show it or too late.
struct Moving {
    serial: u64,
    surface: SurfaceId,
    moved: Moved,
    failed: String,
}

/// What is said once a move shows.
enum Moved {
    /// The window reached this workspace, numbered as it is when said.
    To(WorkspaceId),
    Said(String),
}

impl Overview {
    pub fn new(
        inputs: Rc<RefCell<Vec<Input>>>,
        client: Rc<Client>,
        session: zbus::Connection,
        runtime: tokio::runtime::Handle,
        clear: Image,
    ) -> Overview {
        {
            let inputs = inputs.clone();
            client.connect_events(move |_, _| inputs.borrow_mut().push(Input::Compositor));
        }
        {
            let inputs = inputs.clone();
            athanor_style::appearance::watch(move |appearance| {
                inputs.borrow_mut().push(Input::Appearance(appearance));
            });
        }
        {
            let inputs = inputs.clone();
            gio::AppInfoMonitor::get().connect_changed(move |_| {
                inputs.borrow_mut().push(Input::Apps);
            });
        }
        let hot_corners = hot_corner_settings();
        if let Some(settings) = &hot_corners {
            outlive_the_buses();
            let inputs = inputs.clone();
            settings.connect_changed(Some(HOT_CORNER_KEY), move |_, _| {
                inputs.borrow_mut().push(Input::HotCorner);
            });
        }
        let appearance = Appearance::read();
        let mut overview = Overview {
            inputs,
            client,
            session,
            runtime,
            thumbs: Thumbs::new(),
            capturing: None,
            strips: Vec::new(),
            outputs: HashMap::new(),
            corners: HashMap::new(),
            grid_jobs: Rc::default(),
            mini_jobs: Rc::default(),
            icons: Icons::new(ICON_THEME, ink(&appearance)),
            appearance,
            apps: Apps::installed(),
            actives: HashMap::new(),
            ours: HashMap::new(),
            indicators: HashMap::new(),
            serials: 0,
            hot_corners,
            last_click: None,
            last_wheel: None,
            menu: None,
            moving: drag::Pending::default(),
            speech: Speech(HashMap::new()),
            epoch: Instant::now(),
            stopping: false,
            clear,
        };
        overview.strips = overview.read();
        overview.actives = actives(&overview.strips);
        overview
    }

    /// The model of every output, as the compositor client reports it now.
    fn read(&self) -> Vec<Strip<WindowId, WorkspaceId>> {
        let windows: Vec<_> = self
            .client
            .windows()
            .iter()
            .map(model::Window::from)
            .collect();
        let workspaces: Vec<_> = self
            .client
            .workspaces()
            .iter()
            .map(model::Workspace::from)
            .collect();
        model::strips(&windows, &workspaces)
    }

    fn shown(&self) -> bool {
        matches!(self.thumbs.state.view(), View::Shown(_))
    }

    fn call(&mut self, shell: &mut Shell, call: Call) {
        let was = self.thumbs.state.view().clone();
        match call {
            Call::Show => self.thumbs.state.show(),
            Call::Hide => self.thumbs.state.hide(),
            Call::Toggle => self.thumbs.state.toggle(),
            Call::ShowApplication(app_id) => self.thumbs.state.show_application(&app_id),
        }
        let now = self.thumbs.state.view().clone();
        match (&was, &now) {
            (View::Hidden, View::Shown(_)) => self.open(shell),
            (View::Shown(_), View::Hidden) => self.leave(shell),
            (View::Shown(a), View::Shown(b)) if a != b => self.rebuild_all(shell),
            _ => {}
        }
    }

    /// Shows the overview on every output at once (OV10), with the motion of VL9, and starts
    /// its captures.
    fn open(&mut self, shell: &mut Shell) {
        let Some(opening) = self.thumbs.open() else {
            tracing::info!("the session is locked; the overview stays hidden");
            self.thumbs.state.hide();
            return;
        };
        self.close_menu(shell);
        for output in self.outputs.values_mut() {
            output.notice = None;
        }
        let surfaces: Vec<SurfaceId> = self.outputs.keys().copied().collect();
        for surface in surfaces {
            self.show_on(shell, surface);
        }
        self.update_corners(shell);
        self.capture(opening);
    }

    /// Shows the overview on the output of `surface`.
    fn show_on(&mut self, shell: &mut Shell, surface: SurfaceId) {
        let active = self
            .strip_of(surface)
            .and_then(|s| s.workspaces.iter().position(|w| w.active))
            .unwrap_or(0);
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.mode = Mode::Shown;
            output.selected = active;
            output.focus = Focus::Grid(0);
            if let Some(connector) = &output.connector {
                if let Some(indicator) = self.indicators.get_mut(connector) {
                    indicator.hide();
                }
            }
        }
        self.rebuild(shell, surface);
        let opened = [
            shell.set_layer(surface, &options(Mode::Shown)),
            shell.set_accessible(surface, true),
            shell.animate(
                surface,
                motion(
                    Pose {
                        opacity: 0.0,
                        ..Pose::REST
                    },
                    Pose::REST,
                ),
            ),
        ];
        for result in opened {
            if let Err(error) = result {
                tracing::error!(%error, "the overview cannot show on an output");
            }
        }
        self.move_focus(shell, surface);
    }

    /// Hides the overview on every output: no input and no keyboard at once, then the motion
    /// out, and the hidden state when it settles. The keyboard returns to the window that had it.
    fn leave(&mut self, shell: &mut Shell) {
        self.thumbs.state.hide();
        self.thumbs.close();
        self.close_menu(shell);
        let surfaces: Vec<SurfaceId> = self.outputs.keys().copied().collect();
        for surface in surfaces {
            if let Some(output) = self.outputs.get_mut(&surface) {
                if output.mode != Mode::Shown {
                    continue;
                }
                output.mode = Mode::Leaving;
            }
            self.forget(surface);
            let from = shell.pose(surface).unwrap_or(Pose::REST);
            let leaving = [
                shell.set_layer(surface, &options(Mode::Leaving)),
                shell.animate(
                    surface,
                    motion(
                        from,
                        Pose {
                            opacity: 0.0,
                            ..Pose::REST
                        },
                    ),
                ),
            ];
            if leaving.iter().any(Result::is_err) {
                self.hide_surface(shell, surface);
            }
        }
        self.update_corners(shell);
    }

    /// The surface's hidden state (OV4): 1×1, on the background layer, out of the tree.
    fn hide_surface(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.mode = Mode::Hidden;
            output.drawn = Drawn::default();
        }
        self.forget(surface);
        if let Some(ui) = shell.ui_mut(surface) {
            *ui = hidden(&self.appearance);
        }
        let hidden = [
            shell.set_layer(surface, &options(Mode::Hidden)),
            shell.set_accessible(surface, false),
        ];
        for result in hidden {
            if let Err(error) = result {
                tracing::error!(%error, "an overview surface cannot hide");
            }
        }
    }

    /// Drops what an earlier action left for `surface`, which stops showing the overview.
    fn forget(&mut self, surface: SurfaceId) {
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.notice = None;
        }
        self.moving.forget(|m| m.surface == surface);
    }

    /// Whether `surface` shows the overview now.
    fn shows(&self, surface: SurfaceId) -> bool {
        self.outputs.get(&surface).map(|o| o.mode) == Some(Mode::Shown)
    }

    /// The session locked (OV10): hidden at once on every output, and every thumbnail gone,
    /// from the cache, from the widgets drawn, and from the captures in flight.
    fn lock(&mut self, shell: &mut Shell) {
        self.thumbs.state.hide();
        self.thumbs.lock();
        self.close_menu(shell);
        let surfaces: Vec<SurfaceId> = self.outputs.keys().copied().collect();
        for surface in surfaces {
            self.hide_surface(shell, surface);
        }
        self.update_corners(shell);
    }

    fn rebuild_all(&mut self, shell: &mut Shell) {
        let surfaces: Vec<SurfaceId> = self
            .outputs
            .iter()
            .filter(|(_, o)| o.mode == Mode::Shown)
            .map(|(&s, _)| s)
            .collect();
        for surface in surfaces {
            self.rebuild(shell, surface);
        }
        self.refresh_jobs();
    }

    /// The strip of the output of `surface`.
    fn strip_of(&self, surface: SurfaceId) -> Option<&Strip<WindowId, WorkspaceId>> {
        let connector = self.outputs.get(&surface)?.connector.as_deref()?;
        self.strips.iter().find(|s| s.output == connector)
    }

    /// Draws the shown overview on `surface` again from the model, keeping the selection and
    /// the keyboard's place.
    fn rebuild(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if !self.shows(surface) {
            return;
        }
        let Some(output) = self.outputs.get(&surface) else {
            return;
        };
        let strip = self.strip_of(surface).cloned().unwrap_or(Strip {
            output: output.connector.clone().unwrap_or_default(),
            axis: Axis::Horizontal,
            workspaces: Vec::new(),
        });
        let selected = selection(output.drawn.workspaces, output.selected, &strip);
        // A keyboard place kept from a surface with no workspace yet means nothing.
        let focus = if output.drawn.workspaces == 0 {
            Focus::Grid(0)
        } else {
            output.focus
        };
        let (size, scale) = (output.size, output.scale);
        let notice = output.notice.clone();
        let (mut ui, drawn) = self.build(&strip, selected, size, scale, notice.as_deref());
        let focus = match focus {
            Focus::Grid(i) if !drawn.cards.is_empty() => {
                Focus::Grid(i.min(drawn.cards.len().saturating_sub(1)))
            }
            Focus::Strip(i) if !drawn.miniatures.is_empty() => {
                Focus::Strip(i.min(drawn.miniatures.len().saturating_sub(1)))
            }
            _ if !drawn.cards.is_empty() => Focus::Grid(0),
            _ => Focus::Strip(selected),
        };
        if let Some(widget) = focused(&drawn, focus) {
            ui.set_focus(Some(widget));
        }
        if let Some(slot) = shell.ui_mut(surface) {
            *slot = ui;
        }
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.selected = selected;
            output.focus = focus;
            output.drawn = drawn;
        }
    }

    /// The widgets of a shown surface for `strip`, `size` large at `scale`.
    fn build(
        &mut self,
        strip: &Strip<WindowId, WorkspaceId>,
        selected: usize,
        size: (f64, f64),
        scale: u16,
        notice: Option<&str>,
    ) -> (Ui, Drawn) {
        let apps = &self.apps;
        let describe = |app_id: &str| {
            let info = apps.info(app_id);
            let name = application_name(info.map(|i| i.name().to_string()), app_id);
            (name, entry_icon(info))
        };
        let look = Look {
            notice,
            icons: &mut self.icons,
            describe: &describe,
            clear: &self.clear,
            appearance: &self.appearance,
        };
        draw(look, &self.thumbs, strip, selected, size, scale)
    }

    /// Puts a capture that landed into the pictures that show it, on every shown output;
    /// `false` when none does, and the surfaces are to be drawn again.
    fn place_capture(&mut self, shell: &mut Shell, thumb: Thumb, image: &Image) -> bool {
        let mut placed = false;
        for (&surface, output) in &self.outputs {
            if output.mode != Mode::Shown {
                continue;
            }
            let Some(&(widget, frame)) = output.drawn.pictures.get(&thumb) else {
                continue;
            };
            if let Some(ui) = shell.ui_mut(surface) {
                placed |=
                    ui.set_image(widget, Some(image.clone())) && ui.set_frame(widget, rect(frame));
                ui.layout();
            }
        }
        placed
    }

    /// Captures the miniatures of every shown output once, then the grid's windows again and
    /// again at most four times a second, one capture in flight at a time, while the opening
    /// lasts (OV6, OV32).
    fn capture(&mut self, opening: u64) {
        self.refresh_jobs();
        let minis = self.mini_jobs.clone();
        let client = self.client.clone();
        let inputs = self.inputs.clone();
        let current = self.thumbs.opening.clone();
        let jobs = self.grid_jobs.clone();
        self.capturing = Some(glib::spawn_future_local(async move {
            let live = || current.get() == opening;
            // One value per opening: a fallback is logged once per opening (failure behaviour
            // of section 9).
            let controls = match client.workspace_controls() {
                Ok(controls) => Some(controls),
                Err(error) => {
                    tracing::debug!(%error, "no workspace captures in this opening");
                    None
                }
            };
            let mut taken = HashSet::new();
            loop {
                let due = fresh(&minis.borrow(), &mut taken);
                for (workspace, width, height) in due {
                    let Some(controls) = &controls else { break };
                    if !live() {
                        return;
                    }
                    let pictured = controls.capture_workspace(workspace).await;
                    let mut found = Vec::new();
                    match pictured {
                        Ok(WorkspacePicture::Workspace(picture)) => {
                            if let Some(image) = scaled(&picture, width, height) {
                                found.push((Thumb::Workspace(workspace), image));
                            }
                        }
                        Ok(WorkspacePicture::Windows(windows)) => {
                            let mut captured = Vec::new();
                            for (window, picture) in windows {
                                if let Some(image) = scaled(&picture, PIECE_SIDE, PIECE_SIDE) {
                                    captured.push(window);
                                    found.push((Thumb::Window(window), image));
                                }
                            }
                            inputs.borrow_mut().push(Input::FellBack {
                                opening,
                                workspace,
                                captured,
                            });
                        }
                        Err(error) => {
                            tracing::debug!(%error, "a workspace is drawn schematically");
                            inputs.borrow_mut().push(Input::FellBack {
                                opening,
                                workspace,
                                captured: Vec::new(),
                            });
                        }
                    }
                    let mut queue = inputs.borrow_mut();
                    for (thumb, image) in found {
                        queue.push(Input::Captured {
                            opening,
                            thumb,
                            image,
                        });
                    }
                }
                let round = jobs.borrow().clone();
                for (window, width, height) in round {
                    if !live() {
                        return;
                    }
                    match client.capture_pixels(window).await {
                        Ok(picture) => {
                            if let Some(image) = scaled(&picture, width, height) {
                                inputs.borrow_mut().push(Input::Captured {
                                    opening,
                                    thumb: Thumb::Window(window),
                                    image,
                                });
                            }
                        }
                        Err(error) => tracing::debug!(%error, "a window keeps its last thumbnail"),
                    }
                }
                glib::timeout_future(REFRESH).await;
                if !live() {
                    return;
                }
            }
        }));
    }

    /// What the capture task reads: the windows of every shown grid, and the miniatures of
    /// every shown strip.
    fn refresh_jobs(&mut self) {
        let minis = self
            .outputs
            .values()
            .filter(|o| o.mode == Mode::Shown)
            .flat_map(|o| o.drawn.minis.iter().copied())
            .collect();
        self.mini_jobs.replace(minis);
        let jobs = self
            .outputs
            .values()
            .filter(|o| o.mode == Mode::Shown)
            .flat_map(|o| o.drawn.jobs.iter().copied())
            .collect();
        self.grid_jobs.replace(jobs);
    }

    /// Activates `window` through the compositor, which activates its workspace or unminimises
    /// it, and hides the overview (OV7).
    fn activate_window(&mut self, shell: &mut Shell, surface: SurfaceId, window: WindowId) {
        if let Err(error) = self.client.window_actions().activate(window) {
            tracing::warn!(%error, "the window cannot be activated");
            self.tell(shell, surface, a11y::not_activated());
            return;
        }
        self.thumbs.state.hide();
        self.leave(shell);
    }

    /// Selects and activates the workspace at `index` of the strip of `surface` (OV7). A
    /// switch made here shows no indicator. Returns `false` when the workspace could not be
    /// opened, which the surface then says.
    fn activate_workspace(&mut self, shell: &mut Shell, surface: SurfaceId, index: usize) -> bool {
        let Some(strip) = self.strip_of(surface) else {
            return false;
        };
        let Some(space) = strip.workspaces.get(index) else {
            return false;
        };
        let (id, connector) = (space.id, strip.output.clone());
        if let Err(error) = self.client.activate_workspace(id) {
            tracing::warn!(%error, "the workspace cannot be activated");
            self.tell(shell, surface, a11y::not_opened());
            return false;
        }
        self.ours.insert(connector, id);
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.selected = index;
            output.focus = Focus::Strip(index);
            output.notice = None;
        }
        self.rebuild(shell, surface);
        self.refresh_jobs();
        let text = a11y::workspace(index.saturating_add(1));
        self.speech.say(surface, text, Priority::Polite);
        true
    }

    /// Shows `message` on `surface` and says it.
    fn tell(&mut self, shell: &mut Shell, surface: SurfaceId, message: String) {
        if !self.shows(surface) {
            return;
        }
        self.serials = self.serials.wrapping_add(1);
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.notice = Some(message.clone());
            output.failed_at = self.serials;
        }
        self.rebuild(shell, surface);
        self.speech.say(surface, message, Priority::Assertive);
    }

    /// Takes away what an earlier action could not do: a later one succeeded.
    fn clear_notice(&mut self, shell: &mut Shell, surface: SurfaceId) {
        let cleared = self.outputs.get_mut(&surface).and_then(|o| o.notice.take());
        if cleared.is_some() {
            self.rebuild(shell, surface);
        }
    }

    /// Says what an action did, and takes away what an earlier one could not do.
    fn did(&mut self, shell: &mut Shell, surface: SurfaceId, message: &str) {
        if !self.shows(surface) {
            return;
        }
        self.clear_notice(shell, surface);
        self.speech
            .say(surface, message.to_owned(), Priority::Polite);
    }

    /// Hides the overview at a key that types, and opens the launcher (OV9). Sulphur has no
    /// `action_on_typing`, and `os.athanor.Launcher1` has no `Search` yet: the launcher shows,
    /// and the first character is lost, as OV9 says until `Search` is built.
    fn hand_to_launcher(&mut self, shell: &mut Shell) {
        self.thumbs.state.hide();
        self.leave(shell);
        let session = self.session.clone();
        self.runtime.spawn(async move {
            let shown = session
                .call_method(
                    Some("os.athanor.Launcher1"),
                    "/os/athanor/Launcher1",
                    Some("os.athanor.Launcher1"),
                    "Show",
                    &(),
                )
                .await;
            if let Err(error) = shown {
                tracing::warn!(%error, "the launcher did not show for the text typed");
            }
        });
    }

    /// The step of a key on `surface` (OV8).
    fn navigate(&mut self, shell: &mut Shell, surface: SurfaceId, key: navigate::Key) {
        let Some(output) = self.outputs.get(&surface) else {
            return;
        };
        let count = output.drawn.miniatures.len();
        let axis = self.strip_of(surface).map_or(Axis::Horizontal, |s| s.axis);
        let nav = Nav {
            cards: &output.drawn.placed,
            workspaces: count,
            selected: output.selected,
            focus: output.focus,
            axis,
            rtl: is_rtl(),
        };
        let step = navigate::key(&nav, key);
        let reselected = step.selected != output.selected;
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.focus = step.focus;
        }
        match step.effect {
            Effect::Hide => {
                self.thumbs.state.hide();
                self.leave(shell);
                return;
            }
            Effect::Activate(Focus::Grid(i)) => {
                let window = self
                    .outputs
                    .get(&surface)
                    .and_then(|o| o.drawn.cards.get(i))
                    .map(|&(_, w)| w);
                if let Some(window) = window {
                    self.activate_window(shell, surface, window);
                }
                return;
            }
            Effect::Activate(Focus::Strip(i)) => {
                if self.activate_workspace(shell, surface, i) {
                    self.thumbs.state.hide();
                    self.leave(shell);
                }
                return;
            }
            Effect::None => {}
        }
        if reselected {
            self.activate_workspace(shell, surface, step.selected);
            if let Some(output) = self.outputs.get_mut(&surface) {
                output.focus = step.focus;
            }
            self.rebuild(shell, surface);
        }
        self.move_focus(shell, surface);
    }

    /// Moves the keyboard's focus to the output's focus, which a screen reader reads.
    fn move_focus(&mut self, shell: &mut Shell, surface: SurfaceId) {
        let Some(output) = self.outputs.get(&surface) else {
            return;
        };
        let Some(widget) = focused(&output.drawn, output.focus) else {
            return;
        };
        if let Some(ui) = shell.ui_mut(surface) {
            ui.set_focus(Some(widget));
        }
    }

    /// What was dragged or dropped on `surface`: a card's window or a miniature's index.
    fn grab(&self, surface: SurfaceId, widget: WidgetId) -> Option<drag::Grab<WindowId>> {
        let drawn = &self.outputs.get(&surface)?.drawn;
        if let Some(&(_, window)) = drawn.cards.iter().find(|(w, _)| *w == widget) {
            return Some(drag::Grab::Window(window));
        }
        drawn
            .miniatures
            .iter()
            .position(|&w| w == widget)
            .map(drag::Grab::Workspace)
    }

    fn dropped(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        from: WidgetId,
        to: Option<WidgetId>,
    ) {
        let Some(grab) = self.grab(surface, from) else {
            return;
        };
        let onto = to.and_then(|to| match self.grab(surface, to) {
            Some(drag::Grab::Workspace(i)) => Some(i),
            _ => None,
        });
        let Some(strip) = self.strip_of(surface) else {
            return;
        };
        let Some(drop) = drag::dropped(strip, grab, onto) else {
            return;
        };
        let done = self
            .client
            .workspace_controls()
            .and_then(|controls| match drop {
                drag::Drop::MoveWindow { window, to } => controls.move_to_workspace(window, to),
                drag::Drop::MoveWorkspace {
                    workspace,
                    other,
                    before: true,
                } => controls.move_workspace_before(workspace, other),
                drag::Drop::MoveWorkspace {
                    workspace, other, ..
                } => controls.move_workspace_after(workspace, other),
            });
        let (moved, failed) = match drop {
            drag::Drop::MoveWindow { to, .. } => (Moved::To(to), a11y::not_moved()),
            drag::Drop::MoveWorkspace { .. } => {
                (Moved::Said(a11y::workspace_moved()), a11y::not_reordered())
            }
        };
        match done {
            Ok(()) => self.await_move(shell, surface, drop, moved, failed),
            Err(error) => {
                tracing::warn!(%error, ?drop, "the drop did nothing");
                self.tell(shell, surface, failed);
            }
        }
    }

    /// Says `moved` once the strips show `drop`, or `failed` after [`MOVE_BOUND`]: `Ok` from
    /// the client means only that the request was sent.
    fn await_move(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        drop: drag::Drop<WindowId, WorkspaceId>,
        moved: Moved,
        failed: String,
    ) {
        self.serials = self.serials.wrapping_add(1);
        let serial = self.serials;
        let what = Moving {
            serial,
            surface,
            moved,
            failed,
        };
        self.moving.send(drop, serial, what);
        let inputs = self.inputs.clone();
        glib::timeout_add_local_once(MOVE_BOUND, move || {
            inputs.borrow_mut().push(Input::MoveDue { serial });
        });
        self.say_moves(shell);
    }

    /// The pending moves the strips now show are said.
    fn say_moves(&mut self, shell: &mut Shell) {
        for m in self.moving.shown(&self.strips) {
            let text = match m.moved {
                Moved::Said(text) => text,
                Moved::To(to) => match drag::number(&self.strips, to) {
                    Some(n) => a11y::moved_to_workspace(n),
                    None => continue,
                },
            };
            // A failure of an action begun after this move stays on screen.
            let newer = self
                .outputs
                .get(&m.surface)
                .is_some_and(|o| o.notice.is_some() && o.failed_at > m.serial);
            if !newer {
                self.did(shell, m.surface, &text);
            } else if self.shows(m.surface) {
                self.speech.say(m.surface, text, Priority::Polite);
            }
        }
    }

    /// The bound of the move numbered `serial` passed: unless said or replaced, it failed.
    fn move_due(&mut self, shell: &mut Shell, serial: u64) {
        let Some((drop, m)) = self.moving.due(serial) else {
            return;
        };
        tracing::warn!(?drop, "the move did not show in time");
        if self.shown() {
            self.tell(shell, m.surface, m.failed);
        }
    }

    /// Opens the window menu of a card or the workspace menu of a miniature (OV7).
    fn open_menu(&mut self, shell: &mut Shell, surface: SurfaceId, widget: WidgetId) {
        let Some(grab) = self.grab(surface, widget) else {
            return;
        };
        let Some(strip) = self.strip_of(surface) else {
            return;
        };
        let (items, window) = match grab {
            drag::Grab::Window(window) => {
                let others: Vec<&Strip<WindowId, WorkspaceId>> = self
                    .strips
                    .iter()
                    .filter(|s| s.output != strip.output)
                    .collect();
                (menu::window(strip, &others), Some(window))
            }
            drag::Grab::Workspace(index) => (menu::workspace(strip, index), None),
        };
        if items.is_empty() {
            return;
        }
        let mut ui = Ui::new("", theme(&self.appearance, false), is_rtl());
        let root = ui.add(Ui::ROOT, Kind::Menu);
        let mut mapped = Vec::new();
        let mut to_workspace = None;
        let mut to_display = None;
        for item in items {
            let page = match &item {
                menu::Item::ToWorkspace(..) | menu::Item::ToNewWorkspace(_) => *to_workspace
                    .get_or_insert_with(|| ui.submenu(root, &tr("Move to workspace")).1),
                menu::Item::ToOutput(..) => {
                    *to_display.get_or_insert_with(|| ui.submenu(root, &tr("Move to display")).1)
                }
                _ => root,
            };
            let label = match &item {
                menu::Item::ToWorkspace(n, _) => a11y::workspace(*n),
                menu::Item::ToNewWorkspace(_) => tr("New workspace"),
                menu::Item::ToOutput(connector, _) => connector.clone(),
                menu::Item::Close => tr("Close"),
                menu::Item::Keep(_) => tr("Keep this workspace"),
                menu::Item::LetGo(_) => tr("Don't keep this workspace"),
            };
            let entry = ui.add(page, Kind::MenuItem(label));
            mapped.push((entry, item));
        }
        match shell.open_popup(surface, widget, ui, Side::Bottom) {
            Ok(popup) => {
                self.menu = Some(OpenMenu {
                    popup,
                    on: surface,
                    window,
                    items: mapped,
                });
                // After the popup took its anchor from the widgets as they were drawn.
                self.clear_notice(shell, surface);
            }
            Err(error) => {
                tracing::warn!(%error, "the menu cannot open");
                self.tell(shell, surface, a11y::no_menu());
            }
        }
    }

    fn close_menu(&mut self, shell: &mut Shell) {
        if let Some(menu) = self.menu.take() {
            shell.close(menu.popup);
        }
    }

    /// Does what the menu's item `widget` says.
    fn chosen(&mut self, shell: &mut Shell, widget: WidgetId) {
        let Some(open) = self.menu.take() else {
            return;
        };
        shell.close(open.popup);
        let Some((_, item)) = open.items.into_iter().find(|(w, _)| *w == widget) else {
            return;
        };
        let done = match (&item, open.window) {
            (menu::Item::Close, Some(window)) => self.client.window_actions().close(window),
            (
                menu::Item::ToWorkspace(_, to)
                | menu::Item::ToNewWorkspace(to)
                | menu::Item::ToOutput(_, to),
                Some(window),
            ) => self
                .client
                .workspace_controls()
                .and_then(|c| c.move_to_workspace(window, *to)),
            (menu::Item::Keep(workspace), _) => self
                .client
                .workspace_controls()
                .and_then(|c| c.set_pinned(*workspace, true)),
            (menu::Item::LetGo(workspace), _) => self
                .client
                .workspace_controls()
                .and_then(|c| c.set_pinned(*workspace, false)),
            _ => Ok(()),
        };
        match done {
            Ok(()) => {
                // A move clears the line once the strips show it (`say_moves`).
                if matches!(
                    item,
                    menu::Item::Close | menu::Item::Keep(_) | menu::Item::LetGo(_)
                ) {
                    self.clear_notice(shell, open.on);
                }
                let moved = match &item {
                    menu::Item::ToWorkspace(_, to) => Some((Moved::To(*to), *to)),
                    menu::Item::ToNewWorkspace(to) => {
                        Some((Moved::Said(a11y::moved_to_new_workspace()), *to))
                    }
                    menu::Item::ToOutput(connector, to) => {
                        Some((Moved::Said(a11y::moved_to_display(connector)), *to))
                    }
                    _ => None,
                };
                if let (Some((moved, to)), Some(window)) = (moved, open.window) {
                    let drop = drag::Drop::MoveWindow { window, to };
                    self.await_move(shell, open.on, drop, moved, a11y::not_moved());
                }
            }
            Err(error) => {
                tracing::warn!(%error, ?item, "the menu's action did nothing");
                let failed = match item {
                    menu::Item::Close => a11y::not_closed(),
                    menu::Item::Keep(_) | menu::Item::LetGo(_) => a11y::not_changed(),
                    _ => a11y::not_moved(),
                };
                self.tell(shell, open.on, failed);
            }
        }
    }

    /// The model changed: the strips again, the indicator of each output whose active
    /// workspace changed (OV12), the shown grids and the hot corners.
    fn compositor(&mut self, shell: &mut Shell) {
        self.strips = self.read();
        let now = actives(&self.strips);
        let changed = switched(&self.actives, &now);
        self.actives = now;
        let shown = self.shown();
        let elapsed = self.epoch.elapsed();
        for (connector, id) in changed {
            let by_overview = self.ours.remove(&connector) == Some(id);
            let indicator = self.indicators.entry(connector.clone()).or_default();
            if indicator.changed(elapsed, shown, by_overview) {
                self.show_indicator(shell, &connector);
            }
        }
        // A closed window's thumbnail goes with it, and a removed workspace's (OV6).
        let windows: Vec<WindowId> = self.client.windows().iter().map(|w| w.id).collect();
        self.thumbs.prune(&windows, &self.strips);
        if shown {
            self.rebuild_all(shell);
        }
        // After the rebuild, so the words reach the surface as it now is.
        self.say_moves(shell);
        self.update_corners(shell);
    }

    /// Shows the workspace indicator on the output `connector` for a second, or keeps it
    /// another second (OV12).
    fn show_indicator(&mut self, shell: &mut Shell, connector: &str) {
        let Some((&surface, output)) = self
            .outputs
            .iter_mut()
            .find(|(_, o)| o.connector.as_deref() == Some(connector))
        else {
            return;
        };
        if matches!(output.mode, Mode::Shown | Mode::Leaving) {
            return;
        }
        let fresh = output.mode == Mode::Hidden;
        self.serials = self.serials.wrapping_add(1);
        let serial = self.serials;
        output.mode = Mode::Indicator(serial);
        let Some(strip) = self.strips.iter().find(|s| s.output == connector) else {
            return;
        };
        let active = strip.workspaces.iter().position(|w| w.active).unwrap_or(0);
        let ui = indicator_ui(&self.appearance, strip, active);
        if let Some(slot) = shell.ui_mut(surface) {
            *slot = ui;
        }
        let mut results = vec![
            shell.set_layer(surface, &options(Mode::Indicator(serial))),
            shell.set_accessible(surface, true),
        ];
        if fresh {
            results.push(shell.animate(
                surface,
                Motion {
                    reduced: Duration::ZERO,
                    duration: sal::motion::NORMAL,
                    ..motion(
                        Pose {
                            opacity: 0.0,
                            ..Pose::REST
                        },
                        Pose::REST,
                    )
                },
            ));
        }
        for result in results {
            if let Err(error) = result {
                tracing::warn!(%error, "the workspace indicator cannot show");
            }
        }
        let text = a11y::workspace(active.saturating_add(1));
        self.speech.say(surface, text, Priority::Polite);
        let inputs = self.inputs.clone();
        glib::timeout_add_local_once(athanor_overview::indicator::SHOWN_FOR, move || {
            inputs
                .borrow_mut()
                .push(Input::IndicatorDone { surface, serial });
        });
    }

    fn indicator_done(&mut self, shell: &mut Shell, surface: SurfaceId, serial: u64) {
        let Some(output) = self.outputs.get(&surface) else {
            return;
        };
        if output.mode != Mode::Indicator(serial) {
            return;
        }
        if let Some(connector) = &output.connector {
            if let Some(indicator) = self.indicators.get_mut(connector) {
                indicator.hide();
            }
        }
        let from = shell.pose(surface).unwrap_or(Pose::REST);
        let leaving = Motion {
            reduced: Duration::ZERO,
            duration: sal::motion::NORMAL,
            ..motion(
                from,
                Pose {
                    opacity: 0.0,
                    ..Pose::REST
                },
            )
        };
        if let Some(output) = self.outputs.get_mut(&surface) {
            output.mode = Mode::Leaving;
        }
        if shell.animate(surface, leaving).is_err() {
            self.hide_surface(shell, surface);
        }
    }

    /// Opens the hot corner of the output `connector` when it has none (OV14).
    fn ensure_corner(&mut self, shell: &mut Shell, connector: &str) {
        if self.corners.contains_key(connector) {
            return;
        }
        let corner = hot_corner::corner(is_rtl());
        match shell.open_layer(
            hidden(&self.appearance),
            corner_options(corner, false),
            Some(connector),
        ) {
            Ok(surface) => {
                self.corners.insert(connector.to_owned(), surface);
            }
            Err(error) => tracing::warn!(%error, connector, "no hot corner on this output"),
        }
    }

    /// Sets each hot corner's input region from the rule of OV14.
    fn update_corners(&mut self, shell: &mut Shell) {
        let enabled = self
            .hot_corners
            .as_ref()
            .is_some_and(|s| s.boolean(HOT_CORNER_KEY));
        let shown = self.shown();
        for (connector, &surface) in &self.corners {
            let fullscreen = self
                .strips
                .iter()
                .find(|s| &s.output == connector)
                .is_some_and(hot_corner::fullscreen);
            let region = corner_region(hot_corner::takes_input(enabled, fullscreen, shown));
            if let Err(error) = shell.set_input_region(surface, Some(&region)) {
                tracing::warn!(%error, connector, "the hot corner's input region is unchanged");
            }
        }
    }

    fn is_corner(&self, surface: SurfaceId) -> bool {
        self.corners.values().any(|&s| s == surface)
    }
}

impl Application for Overview {
    fn close_ends_run(&self) -> bool {
        false
    }

    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        Some((hidden(&self.appearance), options(Mode::Hidden)))
    }

    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, info: &OutputInfo) {
        if self.is_corner(surface) {
            return;
        }
        shell.set_reduced_motion(!self.appearance.animations);
        let output = self.outputs.entry(surface).or_insert_with(Output::new);
        output.connector = info.name.clone();
        output.scale = info.scale_factor.clamp(1, 16) as u16;
        if let Some((w, h)) = info.logical_size {
            output.size = (f64::from(w.max(1)), f64::from(h.max(1)));
        }
        let mode = output.mode;
        let connector = output.connector.clone();
        if mode == Mode::Shown {
            self.rebuild(shell, surface);
            self.refresh_jobs();
        } else if joins(self.shown(), mode) {
            self.show_on(shell, surface);
            self.refresh_jobs();
        } else if let Err(error) = shell.set_accessible(surface, false) {
            tracing::warn!(%error, "the hidden surface stays in the accessibility tree");
        }
        if let Some(connector) = connector {
            self.ensure_corner(shell, &connector);
            self.update_corners(shell);
        }
    }

    fn output_left(&mut self, shell: &mut Shell, info: &OutputInfo) {
        if let Some(connector) = &info.name {
            if let Some(corner) = self.corners.remove(connector) {
                shell.close(corner);
            }
            self.indicators.remove(connector);
        }
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if self.menu.as_ref().is_some_and(|m| m.popup == surface) {
            if let Event::Clicked(widget) = event {
                self.chosen(shell, widget);
            }
            return;
        }
        if self.outputs.get(&surface).map(|o| o.mode) != Some(Mode::Shown) {
            return;
        }
        match event {
            Event::Clicked(widget) => match self.grab(surface, widget) {
                Some(drag::Grab::Window(window)) => self.activate_window(shell, surface, window),
                Some(drag::Grab::Workspace(index)) => {
                    let now = Instant::now();
                    let double = self.last_click.is_some_and(|(w, at)| {
                        w == widget && now.saturating_duration_since(at) < DOUBLE_CLICK
                    });
                    self.last_click = Some((widget, now));
                    if self.activate_workspace(shell, surface, index) && double {
                        self.thumbs.state.hide();
                        self.leave(shell);
                    }
                }
                None => {}
            },
            Event::PressedOutside | Event::Escape => {
                self.thumbs.state.hide();
                self.leave(shell);
            }
            Event::MiddleClick(widget) => {
                if let Some(drag::Grab::Window(window)) = self.grab(surface, widget) {
                    match self.client.window_actions().close(window) {
                        Ok(()) => self.clear_notice(shell, surface),
                        Err(error) => {
                            tracing::warn!(%error, "the window cannot be closed");
                            self.tell(shell, surface, a11y::not_closed());
                        }
                    }
                }
            }
            Event::ContextMenu(widget) => self.open_menu(shell, surface, widget),
            Event::DragEnded { from, to, .. } => self.dropped(shell, surface, from, to),
            Event::Wheel { widget, dx, dy, .. } => {
                if !matches!(self.grab(surface, widget), Some(drag::Grab::Workspace(_))) {
                    return;
                }
                let now = Instant::now();
                if self
                    .last_wheel
                    .is_some_and(|at| now.saturating_duration_since(at) < WHEEL_STEP)
                {
                    return;
                }
                let steps = if dy != 0 { dy.signum() } else { dx.signum() };
                let Some(output) = self.outputs.get(&surface) else {
                    return;
                };
                let next = layout::scrolled(output.selected, output.drawn.miniatures.len(), steps);
                if next != output.selected {
                    self.last_wheel = Some(now);
                    self.activate_workspace(shell, surface, next);
                }
            }
            _ => {}
        }
    }

    fn pointer(&mut self, shell: &mut Shell, surface: SurfaceId, inside: bool) {
        // The corner's input region is empty whenever the rule says so: entering it shows.
        if inside && self.is_corner(surface) && !self.shown() {
            self.thumbs.state.show();
            self.open(shell);
        }
    }

    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        key: &Key,
        modifiers: KeyModifiers,
    ) -> bool {
        if self.outputs.get(&surface).map(|o| o.mode) != Some(Mode::Shown) {
            return false;
        }
        let step = match key {
            Key::Left => navigate::Key::Left,
            Key::Right => navigate::Key::Right,
            Key::Up => navigate::Key::Up,
            Key::Down => navigate::Key::Down,
            Key::Tab => navigate::Key::Tab,
            Key::BackTab => navigate::Key::BackTab,
            Key::PageUp => navigate::Key::PageUp,
            Key::PageDown => navigate::Key::PageDown,
            Key::Enter => navigate::Key::Enter,
            Key::Escape => navigate::Key::Escape,
            Key::Delete => navigate::Key::Delete,
            Key::Text(text) if modifiers.ctrl => match ctrl_digit(text) {
                Some(n) => navigate::Key::CtrlDigit(n),
                None => return true,
            },
            Key::Text(text) if !modifiers.alt && !modifiers.logo => {
                // Super+W hides the overview as Escape does (OV8).
                if text.chars().all(char::is_control) {
                    return true;
                }
                self.hand_to_launcher(shell);
                return true;
            }
            Key::Text(text) if modifiers.logo && text.eq_ignore_ascii_case("w") => {
                navigate::Key::Escape
            }
            // The Menu key and Shift+F10 open the focused widget's menu through the widgets.
            _ => return false,
        };
        self.navigate(shell, surface, step);
        true
    }

    fn turn(&mut self, shell: &mut Shell) {
        if self.stopping {
            return shell.quit();
        }
        let inputs = std::mem::take(&mut *self.inputs.borrow_mut());
        let mut dirty = false;
        let mut changed = false;
        for input in inputs {
            match input {
                Input::Call(call) => self.call(shell, call),
                Input::Lock(Lock::Locked) => self.lock(shell),
                Input::Lock(Lock::Unlocked) => self.thumbs.unlock(),
                Input::Lock(Lock::Unwatched) => {
                    self.thumbs.unwatch();
                    if !self.shown() {
                        self.thumbs.state.on_locked();
                    }
                }
                Input::Stop => {
                    // It holds the client, and with it the connection to the compositor.
                    if let Some(capturing) = self.capturing.take() {
                        capturing.abort();
                    }
                    self.close_menu(shell);
                    let surfaces = self.outputs.drain().map(|(surface, _)| surface);
                    for surface in surfaces.chain(self.corners.drain().map(|(_, s)| s)) {
                        shell.close(surface);
                    }
                    // Sal sends what a turn asked for as the next one begins, and the process
                    // may outlive the loop: a surface not closed by then keeps the keyboard.
                    self.stopping = true;
                    // The next turn must come at once, not with the next event.
                    glib::idle_add_local_once(|| {});
                    return;
                }
                Input::Compositor => changed = true,
                Input::Appearance(appearance) => {
                    self.icons.reset(ink(&appearance));
                    self.appearance = appearance;
                    shell.set_reduced_motion(!appearance.animations);
                    dirty = true;
                }
                Input::Apps => {
                    self.apps = Apps::installed();
                    dirty = true;
                }
                Input::HotCorner => self.update_corners(shell),
                Input::Captured {
                    opening,
                    thumb,
                    image,
                } => {
                    if self.thumbs.take(opening, thumb, image.clone())
                        && !self.place_capture(shell, thumb, &image)
                    {
                        // A miniature drawn from its windows until its own capture landed.
                        dirty |= matches!(thumb, Thumb::Workspace(_));
                    }
                }
                Input::FellBack {
                    opening,
                    workspace,
                    captured,
                } => {
                    if opening == self.thumbs.opening.get() {
                        self.thumbs.fallbacks.insert(workspace, captured);
                        dirty = true;
                    }
                }
                Input::IndicatorDone { surface, serial } => {
                    self.indicator_done(shell, surface, serial)
                }
                Input::MoveDue { serial } => self.move_due(shell, serial),
            }
        }
        if changed {
            self.compositor(shell);
        } else if dirty && self.shown() {
            self.rebuild_all(shell);
        }
        // After every rebuild of the turn: a later one would drop what a surface has to say.
        for (surface, (text, priority)) in self.speech.0.drain() {
            if let Some(ui) = shell.ui_mut(surface) {
                ui.announce(&text, priority);
            }
        }
        if self.client.is_closed() {
            shell.fail("the compositor client closed".into());
        }
    }

    fn settled(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if self.outputs.get(&surface).map(|o| o.mode) == Some(Mode::Leaving) {
            self.hide_surface(shell, surface);
            let connector = self.outputs.get(&surface).and_then(|o| o.connector.clone());
            if let Some(connector) = connector {
                if owed(self.indicators.get(&connector), self.epoch.elapsed()) {
                    self.show_indicator(shell, &connector);
                }
            }
        }
    }

    fn closed(&mut self, _shell: &mut Shell, surface: SurfaceId) {
        self.outputs.remove(&surface);
        self.corners.retain(|_, &mut s| s != surface);
        if self.menu.as_ref().is_some_and(|m| m.popup == surface) {
            self.menu = None;
        }
    }
}

/// What the drawing of a surface reads besides the model: the icons, the applications' names
/// and icons by app id, the transparent image of a button and the appearance.
struct Look<'a> {
    notice: Option<&'a str>,
    icons: &'a mut Icons,
    describe: &'a dyn Fn(&str) -> (String, String),
    clear: &'a Image,
    appearance: &'a Appearance,
}

/// The widgets of a shown surface for `strip`, `size` large at `scale`, with `thumbs`'
/// thumbnails or the applications' icons.
fn draw<W: Copy + Eq + Hash, S: Copy + Eq + Hash>(
    mut look: Look,
    thumbs: &Thumbs<W, S>,
    strip: &Strip<W, S>,
    selected: usize,
    size: (f64, f64),
    scale: u16,
) -> (Ui, Drawn<W, S>) {
    let rtl = is_rtl();
    let mut ui = Ui::new(&a11y::surface(), theme(look.appearance, true), rtl);
    let fixed = ui.fixed(Ui::ROOT);
    let mut drawn = Drawn::default();
    let with_strip = thumbs.state.strip_shown();
    let plan = layout::layout(
        strip.workspaces.len(),
        strip.axis,
        size.0,
        size.1,
        rtl,
        with_strip,
    );
    let px = |logical: f64| (logical * f64::from(scale)).round().max(1.0) as u32;
    for (i, (space, mini)) in strip.workspaces.iter().zip(&plan.miniatures).enumerate() {
        let name = a11y::miniature(
            i.saturating_add(1),
            space.cards.len(),
            space.active,
            space.pinned,
        );
        let indicator = (i == selected).then_some(Side::Bottom);
        let button = ui.icon_button(fixed, &name, look.clear.clone(), 1.0, indicator);
        // Taller than the picture, which would cover the indicator along its bottom (OV5).
        let below = Frame {
            height: mini.frame.height + f64::from(sal::space::XS),
            ..mini.frame
        };
        ui.set_frame(button, rect(below));
        drawn.miniatures.push(button);
        drawn
            .minis
            .push((space.id, px(mini.frame.width), px(mini.frame.height)));
        match thumbs.state.thumbnail(&Thumb::Workspace(space.id)) {
            Some(image) if !thumbs.fallbacks.contains_key(&space.id) => {
                let picture = ui.image(fixed, image.clone(), 1.0, "");
                ui.set_frame(picture, rect(mini.frame));
                drawn
                    .pictures
                    .insert(Thumb::Workspace(space.id), (picture, mini.frame));
            }
            _ => {
                let captured = thumbs.fallbacks.get(&space.id).cloned().unwrap_or_default();
                let pieces = thumbnail::pieces(
                    &space.cards,
                    &captured,
                    size,
                    (mini.frame.width, mini.frame.height),
                );
                for piece in pieces {
                    let at = Frame {
                        x: mini.frame.x + piece.frame.x,
                        y: mini.frame.y + piece.frame.y,
                        ..piece.frame
                    };
                    let cached = thumbs
                        .state
                        .thumbnail(&Thumb::Window(piece.window))
                        .cloned();
                    match cached.filter(|_| piece.captured) {
                        Some(image) => {
                            let picture = ui.image(fixed, image, 1.0, "");
                            ui.set_frame(picture, rect(at));
                        }
                        None => {
                            schematic(&mut look, &mut ui, fixed, piece.window, strip, at, scale)
                        }
                    }
                }
            }
        }
        if space.pinned {
            if let Some(pin) = look.icons.image("view-pin-symbolic", 16, scale) {
                let icon = ui.image(fixed, pin, 16.0, "");
                let x = if rtl {
                    mini.frame.x + 6.0
                } else {
                    mini.frame.x + mini.frame.width - 22.0
                };
                ui.set_frame(icon, rect(square(x, mini.frame.y + 6.0, 16.0)));
            }
        }
        // A strip too long for its labels has none (layout.rs).
        if mini.label.height > 0.0 {
            let label = text(
                &mut ui,
                fixed,
                &a11y::workspace(i.saturating_add(1)),
                mini.label.width,
            );
            ui.set_frame(label, rect(mini.label));
        }
    }

    let cards = thumbs.state.grid(strip, selected);
    let items: Vec<Item> = cards
        .iter()
        .map(|card| Item {
            rect: card.rect,
            minimised: card.minimised,
        })
        .collect();
    let mut grid = plan.grid;
    // The failure line's band, which the grid makes room for while there is one.
    let band = f64::from(sal::space::XL) + 2.0 * f64::from(sal::space::L);
    let band_y = size.1 - band - f64::from(sal::space::L);
    if look.notice.is_some() {
        grid.height = grid.height.min(band_y - grid.y).max(1.0);
    }
    let placement = place::place(&items, grid.width, grid.height, rtl);
    for placed in &placement.cards {
        let Some(card) = cards.get(placed.index) else {
            continue;
        };
        let frame = Frame {
            x: grid.x + placed.frame.x,
            y: grid.y + placed.frame.y,
            ..placed.frame
        };
        let thumb = Frame {
            height: (frame.height - layout::LABEL).max(1.0),
            ..frame
        };
        let (application, icon_name) = (look.describe)(&card.app_id);
        let name = a11y::card(&card.title, &application, card.minimised);
        let button = ui.icon_button(fixed, &name, look.clear.clone(), 1.0, None);
        ui.set_frame(button, rect(thumb));
        drawn.cards.push((button, card.window));
        drawn
            .jobs
            .push((card.window, px(thumb.width), px(thumb.height)));
        // The thumbnail, else the application's icon, else nothing, until a capture lands.
        let side = f64::from(PLACEHOLDER_ICON)
            .min(thumb.width)
            .min(thumb.height);
        let (image, at) = match thumbs.state.thumbnail(&Thumb::Window(card.window)) {
            Some(image) => (image.clone(), thumb),
            None => match look.icons.image(&icon_name, PLACEHOLDER_ICON, scale) {
                Some(icon) => (icon, centred(thumb, side)),
                None => (look.clear.clone(), thumb),
            },
        };
        let picture = ui.image(fixed, image, side as f32, "");
        ui.set_frame(picture, rect(at));
        drawn
            .pictures
            .insert(Thumb::Window(card.window), (picture, thumb));
        if let Some(icon) = look.icons.image(&icon_name, ENTRY_ICON, scale) {
            let side = f64::from(ENTRY_ICON);
            let badge = ui.image(fixed, icon, side as f32, "");
            let at = square(
                thumb.x + (thumb.width - side) / 2.0,
                thumb.y + thumb.height - side / 2.0 - 6.0,
                side,
            );
            ui.set_frame(badge, rect(at));
        }
        let caption = if card.minimised {
            tr_fill("{title} (Minimised)", &[("title", &card.title)])
        } else {
            card.title.clone()
        };
        let label = text(&mut ui, fixed, &caption, frame.width);
        ui.set_frame(
            label,
            rect(Frame {
                y: thumb.y + thumb.height,
                height: layout::LABEL,
                ..frame
            }),
        );
    }
    drawn.placed = placement.cards;
    drawn.workspaces = strip.workspaces.len();
    if let Some(notice) = look.notice {
        let island = ui.island(fixed, true, [0.0; 4]);
        ui.set_frame(
            island,
            rect(Frame {
                y: band_y,
                height: band,
                ..grid
            }),
        );
        let inside = grid.width - 2.0 * f64::from(sal::space::L);
        drawn.notice = Some(text(&mut ui, island, notice, inside));
    }
    ui.layout();
    (ui, drawn)
}

/// A window of a miniature drawn as its rectangle's place with its application's icon, for a
/// window without a capture (OV5, OV32).
fn schematic<W: Copy + Eq, S>(
    look: &mut Look,
    ui: &mut Ui,
    fixed: WidgetId,
    window: W,
    strip: &Strip<W, S>,
    at: Frame,
    scale: u16,
) {
    let app_id = strip
        .workspaces
        .iter()
        .flat_map(|s| &s.cards)
        .find(|c| c.window == window)
        .map(|c| c.app_id.clone())
        .unwrap_or_default();
    let (_, icon_name) = (look.describe)(&app_id);
    let side = f64::from(ENTRY_ICON).min(at.width).min(at.height);
    if let Some(icon) = look.icons.image(&icon_name, ENTRY_ICON, scale) {
        let picture = ui.image(fixed, icon, side as f32, "");
        ui.set_frame(picture, rect(centred(at, side)));
    }
}

/// The settings of the hot corner's key, when GNOME's schema holds it; without it the corner
/// stays off.
fn hot_corner_settings() -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    let schema = source.lookup(HOT_CORNER_SCHEMA, true)?;
    if !schema.has_key(HOT_CORNER_KEY) {
        tracing::warn!("{HOT_CORNER_SCHEMA} has no {HOT_CORNER_KEY}; the hot corner stays off");
        return None;
    }
    Some(gio::Settings::new_full(
        &schema,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

/// The overview alone decides when it ends (`main.rs`), not the shared connections behind
/// `gio::Settings`.
fn outlive_the_buses() {
    for bus in [gio::BusType::Session, gio::BusType::System] {
        glib::spawn_future_local(async move {
            match gio::bus_get_future(bus).await {
                Ok(connection) => {
                    connection.set_exit_on_close(false);
                    // Once nothing held it, GDBus would make dconf another one.
                    std::mem::forget(connection);
                }
                Err(error) => tracing::warn!(%error, ?bus, "no GDBus connection"),
            }
        });
    }
}

/// The active workspace of each output, by connector.
fn actives(strips: &[Strip<WindowId, WorkspaceId>]) -> HashMap<String, WorkspaceId> {
    strips
        .iter()
        .filter_map(|s| {
            let active = s.workspaces.iter().find(|w| w.active)?;
            Some((s.output.clone(), active.id))
        })
        .collect()
}

/// The outputs whose active workspace moved from one to another between `before` and `now`,
/// with the new one. An output seen for the first time, at login or when it is plugged in, has
/// not switched, and shows no indicator (OV12).
fn switched<S: Copy + Eq>(
    before: &HashMap<String, S>,
    now: &HashMap<String, S>,
) -> Vec<(String, S)> {
    now.iter()
        .filter(|(connector, id)| before.get(*connector).is_some_and(|old| old != *id))
        .map(|(connector, id)| (connector.clone(), *id))
        .collect()
}

/// The widget that has the focus `focus` among `drawn`'s.
fn focused(drawn: &Drawn, focus: Focus) -> Option<WidgetId> {
    match focus {
        Focus::Strip(i) => drawn.miniatures.get(i).copied(),
        Focus::Grid(i) => drawn.cards.get(i).map(|&(w, _)| w),
    }
}

/// The digit 1 to 9 of Ctrl with a digit (OV8).
fn ctrl_digit(text: &str) -> Option<u8> {
    let mut chars = text.chars();
    let digit = chars.next()?.to_digit(10)?;
    (chars.next().is_none() && (1..=9).contains(&digit)).then_some(digit as u8)
}

/// The application's name, else its cleaned id, else "Unknown application".
fn application_name(name: Option<String>, app_id: &str) -> String {
    match name {
        Some(name) => name,
        None => match athanor_overview::title(app_id) {
            id if id.is_empty() => tr("Unknown application"),
            id => id,
        },
    }
}

/// A capture scaled down once into an image (OV6); the full-size buffer goes with `picture`.
fn scaled(picture: &athanor_sulphur_client::Picture, width: u32, height: u32) -> Option<Image> {
    let (w, h, rgba) = thumbnail::scaled(picture, width, height)?;
    match Image::from_rgba8(w, h, rgba) {
        Ok(image) => Some(image),
        Err(error) => {
            tracing::debug!(%error, "a capture cannot be drawn");
            None
        }
    }
}

fn rect(frame: Frame) -> Rect {
    Rect {
        x: frame.x as f32,
        y: frame.y as f32,
        w: frame.width as f32,
        h: frame.height as f32,
    }
}

fn square(x: f64, y: f64, side: f64) -> Frame {
    Frame {
        x,
        y,
        width: side,
        height: side,
    }
}

/// A square of `side` centred in `frame`.
fn centred(frame: Frame, side: f64) -> Frame {
    square(
        frame.x + (frame.width - side) / 2.0,
        frame.y + (frame.height - side) / 2.0,
        side,
    )
}

/// A one-line label that ends in an ellipsis past what `width` logical pixels hold.
fn text(ui: &mut Ui, parent: WidgetId, text: &str, width: f64) -> WidgetId {
    let label = ui.add(parent, Kind::Label(text.to_owned()));
    let mut wrap = Wrap::default();
    wrap.lines = NonZeroU32::new(1);
    // An average character is about half the font's size wide.
    let chars = (width / f64::from(sal::size::BODY.scale * 14.0 / 2.0)).max(1.0) as u32;
    wrap.max_width_chars = NonZeroU32::new(chars);
    ui.set_wrap(label, Some(wrap));
    label
}

/// The motion of opening and closing (OV10): 300 ms on VL9's curve; with reduced motion,
/// instant.
fn motion(from: Pose, to: Pose) -> Motion {
    Motion {
        from,
        to,
        duration: sal::motion::SLOW,
        curve: Curve(sal::motion::CURVE),
        reduced: Duration::ZERO,
    }
}

/// The layer, anchors, keyboard and input region of each state (OV4).
fn options(mode: Mode) -> LayerOptions {
    let mut options = LayerOptions::new(match mode {
        Mode::Hidden => Layer::Background,
        _ => Layer::Overlay,
    });
    options.namespace = NAMESPACE.to_owned();
    options.exclusive_zone = -1;
    match mode {
        Mode::Shown => {
            options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
            options.keyboard = KeyboardInteractivity::Exclusive;
            options.input_region = None;
        }
        Mode::Leaving => {
            options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
            options.input_region = Some(Vec::new());
        }
        Mode::Hidden | Mode::Indicator(_) => {
            options.input_region = Some(Vec::new());
        }
    }
    options
}

/// The hot corner: 1×1 on the overlay layer at the start side's top corner, no keyboard; its
/// input region set by [`corner_region`].
fn corner_options(corner: hot_corner::Corner, takes: bool) -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = CORNER_NAMESPACE.to_owned();
    options.exclusive_zone = -1;
    options.anchor = Anchor::TOP
        | match corner {
            hot_corner::Corner::TopLeft => Anchor::LEFT,
            hot_corner::Corner::TopRight => Anchor::RIGHT,
        };
    options.input_region = Some(corner_region(takes));
    options
}

/// The hot corner's input region: its pixel when it takes input, else nothing (OV14).
fn corner_region(takes: bool) -> Vec<Rect> {
    if takes {
        vec![Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        }]
    } else {
        Vec::new()
    }
}

/// A hidden surface's widgets: none, 1×1.
fn hidden(appearance: &Appearance) -> Ui {
    let mut ui = Ui::new("", theme(appearance, false), is_rtl());
    ui.min_width = 1.0;
    ui.min_height = 1.0;
    ui
}

/// The indicator's card (OV12): a dot per workspace, the active one filled, along the strip's
/// axis, and "Workspace n" under them, in an island with the panel's radius.
fn indicator_ui(
    appearance: &Appearance,
    strip: &Strip<WindowId, WorkspaceId>,
    active: usize,
) -> Ui {
    let mut theme = theme(appearance, false);
    theme.island = Rgba(sal::palette(appearance).surf);
    let mut ui = Ui::new(&a11y::surface(), theme, is_rtl());
    let island = ui.island(Ui::ROOT, true, [0.0; 4]);
    let dots: String = (0..strip.workspaces.len())
        .map(|i| if i == active { '●' } else { '○' })
        .collect::<Vec<_>>()
        .iter()
        .map(|c| c.to_string())
        .collect::<Vec<_>>()
        .join(if strip.axis == Axis::Vertical {
            "\n"
        } else {
            " "
        });
    let dots = ui.add(island, Kind::Label(dots));
    ui.set_accessible_name(dots, Some(""));
    ui.add(
        island,
        Kind::Label(a11y::workspace(active.saturating_add(1))),
    );
    ui.layout();
    ui
}

/// The ink of the symbolic icons.
fn ink(appearance: &Appearance) -> Rgba {
    Rgba(sal::palette(appearance).ink)
}

/// The colours and measures from the toolkit's tokens (OV5, VL9): an opaque surface for the
/// shown overview, transparent around a card otherwise; cards with `radius.card`.
fn theme(appearance: &Appearance, opaque: bool) -> Theme {
    let palette = sal::palette(appearance);
    let mut theme = Theme::default();
    theme.background = if opaque {
        Rgba(palette.surf)
    } else {
        Rgba([0, 0, 0, 0])
    };
    theme.surface = Rgba(palette.surf);
    theme.text = Rgba(palette.ink);
    theme.accent = Rgba(palette.acc_fg);
    theme.on_accent = Rgba(palette.acc_ink);
    theme.border = Rgba(palette.line);
    theme.focus = Rgba(palette.acc_fg);
    theme.font_size = appearance.font_size;
    theme.margin = 0.0;
    theme.gap = sal::space::M;
    theme.radius = sal::radius::CARD;
    theme.island = Rgba(palette.surf);
    theme.island_radius = sal::radius::PANEL;
    theme.island_padding = sal::space::L;
    theme
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hot_corner_region_is_set_from_the_rule() {
        let pixel = Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        };
        assert_eq!(
            corner_region(hot_corner::takes_input(true, false, false)),
            [pixel]
        );
        for (enabled, fullscreen, shown) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            assert!(
                corner_region(hot_corner::takes_input(enabled, fullscreen, shown)).is_empty(),
                "{enabled} {fullscreen} {shown}"
            );
        }
        let ltr = corner_options(hot_corner::Corner::TopLeft, false);
        assert_eq!(ltr.anchor, Anchor::TOP | Anchor::LEFT);
        assert_eq!(ltr.layer, Layer::Overlay);
        assert_eq!(ltr.keyboard, KeyboardInteractivity::None);
        assert_eq!(ltr.input_region, Some(Vec::new()));
        let rtl = corner_options(hot_corner::Corner::TopRight, true);
        assert_eq!(rtl.anchor, Anchor::TOP | Anchor::RIGHT);
        assert_eq!(rtl.input_region, Some(vec![pixel]));
    }

    #[test]
    fn each_state_has_the_layer_keyboard_and_input_of_ov4() {
        let hidden = options(Mode::Hidden);
        assert_eq!(hidden.layer, Layer::Background);
        assert_eq!(hidden.anchor, Anchor::empty());
        assert_eq!(hidden.keyboard, KeyboardInteractivity::None);
        assert_eq!(hidden.input_region, Some(Vec::new()));
        let indicator = options(Mode::Indicator(1));
        assert_eq!(indicator.layer, Layer::Overlay);
        assert_eq!(indicator.anchor, Anchor::empty(), "centred");
        assert_eq!(indicator.input_region, Some(Vec::new()));
        let shown = options(Mode::Shown);
        assert_eq!(shown.layer, Layer::Overlay);
        assert_eq!(shown.anchor, Anchor::all());
        assert_eq!(shown.keyboard, KeyboardInteractivity::Exclusive);
        assert_eq!(shown.input_region, None);
        let leaving = options(Mode::Leaving);
        assert_eq!(
            leaving.keyboard,
            KeyboardInteractivity::None,
            "the keyboard goes back"
        );
        assert_eq!(leaving.input_region, Some(Vec::new()));
        for options in [hidden, indicator, shown, leaving] {
            assert_eq!(options.namespace, NAMESPACE);
        }
    }

    #[test]
    fn the_lock_drops_every_thumbnail() {
        let mut thumbs = Thumbs::<u32, u32>::new();
        let opening = thumbs.open().expect("unlocked");
        let image = Image::from_rgba8(1, 1, vec![0; 4]).expect("a transparent pixel");
        let workspace = Thumb::Workspace(1);
        assert!(thumbs.take(opening, workspace, image.clone()));
        assert_eq!(thumbs.state.kept(), 1);
        thumbs.lock();
        assert_eq!(thumbs.state.kept(), 0, "the cache is empty");
        assert!(
            !thumbs.take(opening, workspace, image.clone()),
            "a capture in flight at the lock is refused when it lands"
        );
        assert_eq!(thumbs.state.kept(), 0);
        assert_eq!(thumbs.open(), None, "nothing opens while locked");
        thumbs.unlock();
        let next = thumbs.open().expect("unlocked again");
        assert!(thumbs.take(next, workspace, image.clone()));
        thumbs.close();
        assert_eq!(
            thumbs.state.kept(),
            1,
            "kept across a hide while the lock is watched"
        );
        thumbs.watched = false;
        thumbs.close();
        assert_eq!(thumbs.state.kept(), 0, "and not kept without the watch");
        assert!(
            !thumbs.take(next, workspace, image),
            "nor taken once hidden"
        );
    }

    #[test]
    fn a_monitor_plugged_while_the_overview_is_open_shows_it() {
        assert!(joins(true, Mode::Hidden));
        assert!(joins(true, Mode::Indicator(1)));
        assert!(!joins(true, Mode::Shown), "already shown");
        assert!(!joins(false, Mode::Hidden));
    }

    #[test]
    fn a_failure_is_not_talked_over_in_the_same_turn() {
        let mut speech = Speech(HashMap::new());
        speech.say(1, "failed".into(), Priority::Assertive);
        speech.say(1, "Workspace 2".into(), Priority::Polite);
        speech.say(2, "moved".into(), Priority::Polite);
        assert!(speech.0[&1] == ("failed".to_owned(), Priority::Assertive));
        assert!(speech.0[&2] == ("moved".to_owned(), Priority::Polite));
    }

    #[test]
    fn a_change_during_the_close_keeps_its_indicator() {
        let mut indicator = Indicator::default();
        assert!(indicator.changed(Duration::ZERO, false, false));
        assert!(owed(Some(&indicator), Duration::from_millis(200)));
        assert!(!owed(Some(&indicator), Duration::from_secs(2)));
        indicator.hide();
        assert!(
            !owed(Some(&indicator), Duration::ZERO),
            "nothing changed since"
        );
        assert!(!owed(None, Duration::ZERO));
    }

    #[test]
    fn every_miniature_and_card_is_a_named_button() {
        use athanor_overview::model::{Card, Space};
        use athanor_sulphur_client::Rect as Place;
        let card = |window: u32, minimised: bool| Card {
            window,
            app_id: "org.example.Notes".into(),
            title: format!("Note {window}"),
            rect: Place {
                x: 0,
                y: 0,
                width: 800,
                height: 600,
            },
            minimised,
            fullscreen: false,
        };
        let space = |id: u32, active: bool, cards: Vec<Card<u32>>| Space {
            id,
            active,
            pinned: id == 2,
            can_pin: true,
            can_reorder: true,
            cards,
        };
        let strip = Strip {
            output: "DP-1".into(),
            axis: Axis::Horizontal,
            workspaces: vec![
                space(1, true, vec![card(1, false), card(2, true)]),
                space(2, false, Vec::new()),
            ],
        };
        let mut thumbs = Thumbs::<u32, u32>::new();
        thumbs.state.show();
        let clear = Image::from_rgba8(1, 1, vec![0; 4]).expect("a transparent pixel");
        let opening = thumbs.open().expect("unlocked");
        assert!(thumbs.take(opening, Thumb::Window(1), clear.clone()));
        assert!(thumbs.take(opening, Thumb::Workspace(1), clear.clone()));
        let appearance = Appearance::default();
        let mut icons = Icons::new(ICON_THEME, ink(&appearance));
        let describe = |_: &str| ("Notes".to_owned(), "org.example.Notes".to_owned());
        let look = Look {
            notice: Some("The window could not be moved"),
            icons: &mut icons,
            describe: &describe,
            clear: &clear,
            appearance: &appearance,
        };
        let (mut ui, drawn) = draw(look, &thumbs, &strip, 0, (1280.0, 800.0), 1);
        ui.layout();
        assert_eq!(
            drawn.notice.map(|id| match &ui.widget(id).kind {
                Kind::Label(text) => text.clone(),
                _ => String::new(),
            }),
            Some("The window could not be moved".to_owned()),
            "what an action could not do is shown"
        );
        let named = |ids: Vec<WidgetId>| -> Vec<(bool, String)> {
            ids.into_iter()
                .map(|id| {
                    // A button's name is its label, unless an accessible name replaces it.
                    match &ui.widget(id).kind {
                        Kind::IconButton { label, .. } => {
                            (ui.accessible_name(id).is_none(), label.clone())
                        }
                        _ => (false, String::new()),
                    }
                })
                .collect()
        };
        // The picture leaves the selected miniature's indicator, the button's bottom side, seen.
        let button = ui.widget(drawn.miniatures[0]).rect;
        let (picture, _) = drawn.pictures[&Thumb::Workspace(1)];
        let picture = ui.widget(picture).rect;
        assert!(
            button.y + button.h >= picture.y + picture.h + sal::space::XS,
            "{button:?} {picture:?}"
        );
        assert_eq!(
            named(drawn.miniatures.clone()),
            [
                (true, "Workspace 1, 2 windows, current".to_owned()),
                (true, "Workspace 2, 0 windows, kept".to_owned()),
            ]
        );
        assert_eq!(
            named(drawn.cards.iter().map(|&(widget, _)| widget).collect()),
            [
                (true, "Note 1, Notes".to_owned()),
                (true, "Note 2, Notes, minimised".to_owned()),
            ]
        );
        // The kept thumbnail and the placeholder both take the next capture in place.
        assert!(drawn.pictures.contains_key(&Thumb::Window(1)));
        assert!(drawn.pictures.contains_key(&Thumb::Window(2)));
        let windows: Vec<u32> = drawn.jobs.iter().map(|job| job.0).collect();
        assert_eq!(windows, [1, 2]);
        // A press lands on the button, not on the picture drawn over it.
        let (_, frame) = drawn.pictures[&Thumb::Window(1)];
        let (x, y) = (
            (frame.x + frame.width / 2.0) as f32,
            (frame.y + frame.height / 2.0) as f32,
        );
        assert_eq!(ui.click(x, y), Some(Event::Clicked(drawn.cards[0].0)));
    }

    #[test]
    fn only_a_switch_on_a_known_output_shows_the_indicator() {
        let map = |pairs: &[(&str, u32)]| -> HashMap<String, u32> {
            pairs.iter().map(|&(c, id)| (c.to_owned(), id)).collect()
        };
        assert!(
            switched(&map(&[]), &map(&[("DP-1", 1)])).is_empty(),
            "login"
        );
        assert!(
            switched(&map(&[("DP-1", 1)]), &map(&[("DP-1", 1), ("HDMI-A-1", 4)])).is_empty(),
            "plugged in"
        );
        assert_eq!(
            switched(&map(&[("DP-1", 1)]), &map(&[("DP-1", 2)])),
            [("DP-1".to_owned(), 2)]
        );
    }

    #[test]
    fn a_lost_watch_leaves_the_calls_to_the_bus_read() {
        let mut thumbs = Thumbs::<u32, u32>::new();
        thumbs.lock();
        thumbs.unwatch();
        assert!(
            thumbs.open().is_some(),
            "a lock no watch can end does not keep the overview shut"
        );
    }

    #[test]
    fn a_watch_that_comes_back_keeps_the_thumbnails() {
        let image = Image::from_rgba8(1, 1, vec![0; 4]).expect("a transparent pixel");
        // The watch comes back to a session that is unlocked, or that is locked and unlocks later.
        for locked in [false, true] {
            let mut thumbs = Thumbs::<u32, u32>::new();
            thumbs.unwatch();
            let opening = thumbs.open().expect("the bus read decides meanwhile");
            assert!(thumbs.take(opening, Thumb::Window(1), image.clone()));
            thumbs.close();
            assert_eq!(thumbs.state.kept(), 0, "not kept while unwatched");
            if locked {
                thumbs.lock();
                assert_eq!(thumbs.open(), None, "locked");
            }
            thumbs.unlock();
            let opening = thumbs.open().expect("unlocked");
            assert!(thumbs.take(opening, Thumb::Window(1), image.clone()));
            thumbs.close();
            assert_eq!(thumbs.state.kept(), 1, "kept once watched again");
        }
    }

    #[test]
    fn an_opening_that_missed_the_watch_leaves_no_thumbnail() {
        let image = Image::from_rgba8(1, 1, vec![0; 4]).expect("a transparent pixel");
        // The watch goes before the opening, or during it; it is back before the overview hides.
        for before in [false, true] {
            let mut thumbs = Thumbs::<u32, u32>::new();
            if before {
                thumbs.unwatch();
            }
            let opening = thumbs.open().expect("not locked");
            assert!(thumbs.take(opening, Thumb::Window(1), image.clone()));
            if !before {
                thumbs.unwatch();
            }
            thumbs.unlock();
            thumbs.close();
            assert_eq!(thumbs.state.kept(), 0, "a lock may have gone unseen");
            let opening = thumbs.open().expect("unlocked");
            assert!(thumbs.take(opening, Thumb::Window(1), image.clone()));
            thumbs.close();
            assert_eq!(thumbs.state.kept(), 1, "the next opening was watched");
        }
    }

    #[test]
    fn the_thumbnails_of_closed_windows_and_removed_workspaces_go() {
        use athanor_overview::model::Space;
        let mut thumbs = Thumbs::<u32, u32>::new();
        let opening = thumbs.open().expect("unlocked");
        let image = Image::from_rgba8(1, 1, vec![0; 4]).expect("a transparent pixel");
        for thumb in [
            Thumb::Window(1),
            Thumb::Window(2),
            Thumb::Workspace(10),
            Thumb::Workspace(11),
        ] {
            assert!(thumbs.take(opening, thumb, image.clone()));
        }
        let strip = Strip {
            output: "DP-1".into(),
            axis: Axis::Horizontal,
            workspaces: vec![Space {
                id: 10,
                active: true,
                pinned: false,
                can_pin: true,
                can_reorder: true,
                cards: Vec::new(),
            }],
        };
        thumbs.prune(&[1], &[strip]);
        assert_eq!(thumbs.state.kept(), 2);
        assert!(thumbs.state.thumbnail(&Thumb::Window(1)).is_some());
        assert!(thumbs.state.thumbnail(&Thumb::Workspace(10)).is_some());
    }

    #[test]
    fn ctrl_with_a_digit_names_a_workspace() {
        assert_eq!(ctrl_digit("1"), Some(1));
        assert_eq!(ctrl_digit("9"), Some(9));
        assert_eq!(ctrl_digit("0"), None);
        assert_eq!(ctrl_digit("12"), None);
        assert_eq!(ctrl_digit("a"), None);
    }

    #[test]
    fn the_failure_line_covers_nothing() {
        use athanor_overview::model::{Card, Space};
        use athanor_sulphur_client::Rect as Place;
        let card = |window: u32| Card {
            window,
            app_id: "org.example.Notes".into(),
            title: format!("Note {window}"),
            rect: Place {
                x: 0,
                y: 0,
                width: 400,
                height: 1200,
            },
            minimised: false,
            fullscreen: false,
        };
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let strip = Strip {
                output: "DP-1".into(),
                axis,
                workspaces: vec![Space {
                    id: 1u32,
                    active: true,
                    pinned: false,
                    can_pin: true,
                    can_reorder: true,
                    cards: vec![card(1), card(2)],
                }],
            };
            let mut thumbs = Thumbs::<u32, u32>::new();
            thumbs.state.show();
            let clear = Image::from_rgba8(1, 1, vec![0; 4]).expect("a transparent pixel");
            let appearance = Appearance::default();
            let mut icons = Icons::new(ICON_THEME, ink(&appearance));
            let describe = |_: &str| ("Notes".to_owned(), "org.example.Notes".to_owned());
            let look = Look {
                notice: Some("The window could not be moved"),
                icons: &mut icons,
                describe: &describe,
                clear: &clear,
                appearance: &appearance,
            };
            let (mut ui, drawn) = draw(look, &thumbs, &strip, 0, (1280.0, 800.0), 1);
            ui.layout();
            assert_eq!(drawn.cards.len(), 2);
            let line = drawn.notice.expect("shown");
            let band = ui.widget(line).parent.expect("in the tree");
            let at = ui.widget(line).rect;
            let fixed = ui.widget(Ui::ROOT).children[0];
            for &other in &ui.widget(fixed).children {
                let r = ui.widget(other).rect;
                let apart = r.y + r.h <= at.y
                    || at.y + at.h <= r.y
                    || r.x + r.w <= at.x
                    || at.x + at.w <= r.x;
                assert!(
                    other == line || other == band || apart,
                    "{axis:?}: {r:?} {at:?}"
                );
            }
            let fill = ui.island_fill(band).expect("a background behind the line");
            assert!(fill.y + fill.h <= 800.0, "{axis:?}: {fill:?}");
        }
    }

    #[test]
    fn a_strip_that_arrives_late_selects_its_active_workspace() {
        use athanor_overview::model::Space;
        let space = |id: u32, active: bool| Space {
            id,
            active,
            pinned: false,
            can_pin: true,
            can_reorder: true,
            cards: Vec::new(),
        };
        let strip: Strip<u32, u32> = Strip {
            output: "DP-1".into(),
            axis: Axis::Horizontal,
            workspaces: vec![space(1, false), space(2, true)],
        };
        assert_eq!(selection(0, 0, &strip), 1);
        assert_eq!(selection(2, 0, &strip), 0, "the person's choice stands");
    }

    #[test]
    fn each_miniature_is_captured_once_whenever_it_appears() {
        let mut taken = HashSet::new();
        assert_eq!(fresh(&[(1u32, 2, 2)], &mut taken), [(1, 2, 2)]);
        // A monitor joins, or a strip arrives: its miniatures too, the others not again.
        assert_eq!(fresh(&[(1, 2, 2), (3, 2, 2)], &mut taken), [(3, 2, 2)]);
    }
}
