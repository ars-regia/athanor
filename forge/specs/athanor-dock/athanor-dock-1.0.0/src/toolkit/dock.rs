//! The dock's surfaces (doc_bar.md, BR7): one layer surface per output, placed by
//! `athanor_dock::placement::place`; the island with the openers, the favourites and the
//! running applications; their menus; reordering by drag; intellihide. Its inputs: the
//! layout's layers and the favourites file, watched live, the appearance, the installed applications and the compositor's windows;
//! under athanor-sulphur, also whether a window covers it. GLib's callbacks only queue a
//! change, which `turn` applies with the shell in hand.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use athanor_apps::entries::{self, Apps, State};
use athanor_apps::favorites::{Failure, Store};
use athanor_apps::i18n::tr;
use athanor_apps::model;
use athanor_apps::sal::{self as row, Icons, Press, Row};
use athanor_dock::autohide::{self, AutoHide, Rect, Timer};
use athanor_dock::i18n;
use athanor_dock::intellihide::{self, Intellihide};
use athanor_dock::placement::{self, Placement};
use athanor_layout::favorites;
use athanor_layout::loader::Source;
use athanor_layout::placement::Output;
use athanor_layout::preset::Layout;
use athanor_sal::driver::{
    Anchor as Edges, Application, Layer, LayerOptions, OutputInfo, Shell, SurfaceId,
};
use athanor_sal::{Curve, Event, LayerProbe, Motion, Pose, Ui, WidgetId};
use athanor_style::appearance::{self, Appearance};
use athanor_style::sal::motion;
use athanor_sulphur_client::dock_overlap::athanor_dock_overlap_manager_v1::{
    self as overlap_manager, AthanorDockOverlapManagerV1,
};
use athanor_sulphur_client::dock_overlap::athanor_dock_overlap_v1::{
    self as overlap, AthanorDockOverlapV1,
};
use athanor_sulphur_client::{Client, Event as Compositor, Opener};
use gio::glib;
use gio::prelude::*;
use wayland_client::backend::ObjectId;
use wayland_client::globals::BindError;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};

use crate::edge;
use crate::look::{self, Look};

/// The program's name: of its failed-start notifications, as the GTK dock's.
const APP: &str = "athanor-dock";
/// Editors write a file in several steps: the dock acts this long after the last event.
const DEBOUNCE: Duration = Duration::from_millis(250);
/// The icon theme the GTK dock draws with.
const ICON_THEME: &str = "Adwaita";
/// A dock hidden by intellihide: transparent, in its place (VL9: it only fades).
const HIDDEN: Pose = Pose {
    opacity: 0.0,
    offset: (0.0, 0.0),
};

/// What GLib's callbacks tell the dock, applied at the next turn.
enum Change {
    Windows,
    /// A file in a watched directory changed: a reload follows the debounce.
    Files,
    Reload,
    Appearance(Appearance),
    Apps,
    /// The reveal timer of an intellihiding surface ran out.
    Reveal(SurfaceId),
}

type Queue = Rc<RefCell<Vec<Change>>>;

/// Whether `change` makes the cached images stale: a new look tints them anew, and an
/// application installed or removed can bring the icon an entry fell back from, as the GTK
/// dock follows the theme.
fn reads_icons_again(change: &Change) -> bool {
    matches!(change, Change::Appearance(_) | Change::Apps)
}

/// `info`'s output, of the size in logical pixels that the compositor gives it, or its current
/// mode at its scale; (0, 0) without either.
fn output_of(info: &OutputInfo) -> Output {
    let (width, height) = info.logical_size.unwrap_or_else(|| {
        let scale = info.scale_factor.max(1);
        info.modes
            .iter()
            .find(|mode| mode.current)
            .map_or((0, 0), |mode| {
                (mode.dimensions.0 / scale, mode.dimensions.1 / scale)
            })
    });
    Output {
        connector: info.name.clone(),
        width,
        height,
    }
}

/// Whether an output's change leaves its surface as it was built: the same placement, scale
/// factor and icons, from (placement, scale factor, logical height) before and after. An
/// output that grows past a small screen, or shrinks to one, changes the icons (VL7).
fn same_surface(
    before: (Option<Placement>, i32, i32),
    after: (Option<Placement>, i32, i32),
) -> bool {
    let built = |(placement, scale, height): (Option<Placement>, i32, i32)| {
        (placement, scale, look::icon_size(height))
    };
    built(before) == built(after)
}

/// A GLib timeout that can be replaced. The slot holds the id until the timeout fires and
/// takes it then, so a fired timeout is never removed: GLib aborts on that.
#[derive(Default)]
struct Slot(Rc<RefCell<Option<glib::SourceId>>>);

impl Slot {
    fn start(&self, after: Duration, queue: &Queue, change: impl FnOnce() -> Change + 'static) {
        self.cancel();
        let (slot, queue) = (self.0.clone(), queue.clone());
        let id = glib::timeout_add_local_once(after, move || {
            slot.borrow_mut().take();
            queue.borrow_mut().push(change());
        });
        self.0.replace(Some(id));
    }

    fn cancel(&self) {
        let pending = self.0.borrow_mut().take();
        if let Some(id) = pending {
            id.remove();
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The fade to `shown` or hidden from the pose `from`: the opacity alone moves, so the dock
/// never slides, with reduced motion or without (VL9), and each fade ends within the 0.3 s of
/// doc_shell_standard.md ST6.
fn fade(from: Pose, shown: bool) -> Motion {
    let (to, duration, curve) = if shown {
        (Pose::REST, motion::NORMAL, motion::ENTER_CURVE)
    } else {
        (
            HIDDEN,
            motion::NORMAL.mul_f32(motion::EXIT_RATIO),
            motion::CURVE,
        )
    };
    Motion {
        from,
        to,
        duration,
        curve: Curve(curve),
        reduced: motion::REDUCED_FADE,
    }
}

/// An intellihiding surface: its overlap object, the rectangle last sent and the answers, and
/// the pointer's reveal from the strip with its one timer.
struct Hide {
    object: AthanorDockOverlapV1,
    /// None before the first `set_rectangle`.
    sent: Option<Rect>,
    state: Intellihide,
    reveal: AutoHide,
    timer: Slot,
}

impl Drop for Hide {
    fn drop(&mut self) {
        self.object.destroy();
    }
}

/// `athanor_dock_overlap_v1` (doc_own_stack.md decision 35), bound on the toolkit's connection,
/// which owns the dock's surfaces. Its answers wait in `answers` for the next turn.
struct Overlaps {
    manager: AthanorDockOverlapManagerV1,
    queue: EventQueue<Answers>,
    answers: Answers,
}

/// The answers read since the last turn: overlap object, and whether a window covers it.
#[derive(Default)]
struct Answers(Vec<(ObjectId, bool)>);

impl Dispatch<AthanorDockOverlapManagerV1, ()> for Answers {
    fn event(
        _: &mut Self,
        _: &AthanorDockOverlapManagerV1,
        _: overlap_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<AthanorDockOverlapV1, ()> for Answers {
    fn event(
        answers: &mut Self,
        object: &AthanorDockOverlapV1,
        event: overlap::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let overlap::Event::Overlapped { overlapped } = event {
            answers.0.push((object.id(), overlapped != 0));
        }
    }
}

impl Overlaps {
    /// The manager, where the compositor offers it: athanor-sulphur, to the dock its allow-list
    /// names. Elsewhere `auto-hide` keeps the dock visible (doc_bar.md BR7).
    fn bind(shell: &Shell) -> Option<Overlaps> {
        let queue = shell.event_queue::<Answers>();
        match shell.bind_global(&queue.handle(), 1..=1, ()) {
            Ok(manager) => Some(Overlaps {
                manager,
                queue,
                answers: Answers::default(),
            }),
            Err(BindError::NotPresent) => {
                tracing::info!("no athanor_dock_overlap_v1: auto-hide keeps the dock visible");
                None
            }
            Err(err) => {
                tracing::error!(error = %err, "cannot bind athanor_dock_overlap_v1: auto-hide keeps the dock visible");
                None
            }
        }
    }

    /// The overlap object of the open surface `id`, drawn until the first answer.
    fn hide(&self, shell: &Shell, id: SurfaceId) -> Option<Hide> {
        let surface = shell.layer_wl_surface(id)?;
        Some(Hide {
            object: self.manager.get_overlap(&surface, &self.queue.handle(), ()),
            sent: None,
            state: Intellihide::default(),
            reveal: AutoHide::default(),
            timer: Slot::default(),
        })
    }
}

/// What an opener of the island opens.
type Act = Opener;

/// One output's surface.
struct Out {
    output: Output,
    scale: i32,
    /// Where the surface was last drawn, which `build` alone decides.
    placement: Option<Placement>,
    island: Option<WidgetId>,
    acts: Vec<(WidgetId, Act)>,
    row: Row,
    /// Under intellihide.
    hide: Option<Hide>,
    /// The keyboard is on the surface; it says so only at its enter.
    keyboard: bool,
    /// The pointer is on the surface; it says so only at its enter, so a new `Hide` is told.
    pointer: bool,
    /// The output changed under a press: `refresh` draws the surface again after it.
    redraw: bool,
}

impl Out {
    fn new(output: Output, scale: i32) -> Out {
        Out {
            output,
            scale,
            placement: None,
            island: None,
            acts: Vec::new(),
            row: Row::default(),
            hide: None,
            keyboard: false,
            pointer: false,
            redraw: false,
        }
    }

    /// Takes its output's change, for which the dock's place is `placement`: whether the surface
    /// is drawn again now. Under a press it is not, as the icons would move (see `Dock::turn`):
    /// it keeps the placement on the screen, where that press opens its menu, until it is drawn.
    fn change(
        &mut self,
        output: Output,
        scale: i32,
        placement: Option<Placement>,
        held: bool,
    ) -> bool {
        let same = same_surface(
            (self.placement, self.scale, self.output.height),
            (placement, scale, output.height),
        );
        (self.output, self.scale) = (output, scale);
        self.redraw |= !same && held;
        !same && !held
    }

    fn act(&self, widget: WidgetId) -> Option<Act> {
        self.acts
            .iter()
            .find(|(w, _)| *w == widget)
            .map(|(_, act)| *act)
    }

    fn entry(&self, widget: WidgetId) -> Option<&State> {
        self.row.entry(widget)
    }

    /// Whether the island is drawn: always, unless intellihide hides it.
    fn shown(&self) -> bool {
        self.hide.as_ref().is_none_or(|hide| hide.state.shown())
    }
}

/// The open menu of an entry.
struct Menu {
    parent: SurfaceId,
    popup: SurfaceId,
    rows: row::Menu,
}

pub struct Dock {
    client: Rc<Client>,
    /// Whether the compositor grants the layer the dock draws on; READY waits for its answer.
    probe: LayerProbe,
    source: Source,
    layout: Layout,
    favorites: Store,
    /// Dropped when the installed applications change, and read again when next needed.
    apps: Option<Apps>,
    look: Look,
    /// GNOME's `enable-animations`: off is reduced motion (VL9).
    animations: bool,
    rtl: bool,
    icons: Icons,
    outs: HashMap<SurfaceId, Out>,
    queue: Queue,
    debounce: Slot,
    menu: Option<Menu>,
    /// The surface where a drag of a pinned entry is under way.
    dragging: Option<SurfaceId>,
    /// The windows or the favourites changed while a menu or a drag held the rows.
    stale: bool,
    ready: bool,
    /// Bound at the first output; `None` where the compositor does not offer it.
    overlaps: Option<Overlaps>,
    overlaps_asked: bool,
    _watches: Vec<gio::FileMonitor>,
    _apps_monitor: gio::AppInfoMonitor,
}

impl Dock {
    pub fn new(source: Source, favorites_file: Option<PathBuf>, client: Client) -> Dock {
        let queue: Queue = Rc::default();
        let client = Rc::new(client);
        let windows = queue.clone();
        client.connect_events(move |_, event| {
            if matches!(
                event,
                Compositor::WindowAdded(_)
                    | Compositor::WindowChanged(_)
                    | Compositor::WindowRemoved(_)
            ) {
                windows.borrow_mut().push(Change::Windows);
            }
        });
        // The layout's layers and the favourites file share these directories. Armed
        // before the layout and the favourites are read, so that a write while the dock
        // starts (the bar's first-session pick) is read or reported, never lost.
        let (layout, watches) = source.watch(|dir| {
            // A directory that does not exist yet is watched all the same.
            match gio::File::for_path(dir)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            {
                Ok(monitor) => {
                    let queue = queue.clone();
                    monitor
                        .connect_changed(move |_, _, _, _| queue.borrow_mut().push(Change::Files));
                    Some(monitor)
                }
                Err(err) => {
                    tracing::warn!(error = %err, dir = %dir.display(), "cannot watch; changes there apply at the next start");
                    None
                }
            }
        });
        tracing::info!(layout = ?layout, "layout applied");
        let watched = queue.clone();
        appearance::watch(move |current| watched.borrow_mut().push(Change::Appearance(current)));
        let apps_monitor = gio::AppInfoMonitor::get();
        let watched = queue.clone();
        apps_monitor.connect_changed(move |_| watched.borrow_mut().push(Change::Apps));
        let appearance = Appearance::read();
        let look = look::look(&appearance);
        Dock {
            client,
            probe: LayerProbe::new(Layer::Top, "athanor-dock-probe", || {}),
            source,
            layout,
            favorites: Store::load(favorites_file),
            apps: None,
            icons: Icons::new(ICON_THEME, look.dock.text),
            look,
            animations: appearance.animations,
            rtl: i18n::is_rtl(),
            outs: HashMap::new(),
            queue,
            debounce: Slot::default(),
            menu: None,
            dragging: None,
            stale: false,
            ready: false,
            overlaps: None,
            overlaps_asked: false,
            _watches: watches,
            _apps_monitor: apps_monitor,
        }
    }

    fn place(&self, output: &Output) -> Option<Placement> {
        placement::place(self.layout, output, self.rtl)
    }

    /// The entries now, each with its desktop entry.
    fn states(&mut self) -> Vec<State> {
        let windows = entries::windows(&self.client);
        let favorites = self.favorites.ids().unwrap_or_default();
        self.apps
            .get_or_insert_with(Apps::installed)
            .states(&favorites, &windows)
    }

    /// The island of `placement`: the launcher and workspaces openers, the entries, and the
    /// application library last, as the GTK dock lines them, every icon `size` pixels.
    #[allow(clippy::too_many_arguments)]
    fn island(
        &mut self,
        ui: &mut Ui,
        placement: Placement,
        size: u16,
        scale: u16,
        states: &[State],
        acts: &mut Vec<(WidgetId, Act)>,
    ) -> (WidgetId, Row) {
        let anchor = placement.anchor;
        let island = ui.island(Ui::ROOT, anchor.vertical(), edge::margin(anchor));
        let opener =
            |dock: &mut Dock, ui: &mut Ui, acts: &mut Vec<(WidgetId, Act)>, opener: Opener| {
                let (icon, name) = entries::opener(opener);
                let button = dock
                    .icons
                    .button(ui, island, icon, size, scale, &name, None);
                ui.set_key(button, ("opener", icon));
                acts.push((button, opener));
            };
        opener(self, ui, acts, Opener::Launcher);
        opener(self, ui, acts, Opener::Workspaces);
        let side = edge::indicator_side(anchor);
        let row = Row::build(ui, island, states, &mut self.icons, size, scale, side);
        opener(self, ui, acts, Opener::AppLibrary);
        (island, row)
    }

    /// Draws `id` again from its placement and `states`. The focus and a press under way stay
    /// on the button of their application.
    fn build(&mut self, shell: &mut Shell, id: SurfaceId, states: &[State]) {
        let Some(out) = self.outs.get(&id) else {
            return;
        };
        let (placement, scale) = (self.place(&out.output), out.scale.clamp(1, 16) as u16);
        let icon = look::icon_size(out.output.height);
        let pose = shell.pose(id);
        // Where the compositor offers the overlap and the dock can tell it its rectangle.
        let hides = self.overlaps.is_some()
            && placement.is_some_and(|p| {
                p.auto_hide && intellihide::placeable(p.anchor, self.layout.panel())
            });
        // The state outlives the rebuild, with the overlap object below.
        let shown = !hides || out.shown();
        let mut ui = Ui::new(&tr("Dock"), self.look.dock.clone(), self.rtl);
        ui.theme.button_min = icon;
        ui.set_control_names(i18n::control_names());
        let mut acts = Vec::new();
        let (island, row) = match placement
            .map(|placement| self.island(&mut ui, placement, icon as u16, scale, states, &mut acts))
        {
            Some((island, row)) => (Some(island), row),
            None => (None, Row::default()),
        };
        if island.is_none() {
            // An empty surface stays mapped (see `edge::layer`): one transparent pixel.
            ui.min_width = 1.0;
            ui.min_height = 1.0;
        }
        let vertical = placement.is_some_and(|p| p.anchor.vertical());
        let (width, height) = ui.layout();
        let depth = if vertical { width } else { height };
        let options = edge::layer(placement, depth.ceil() as i32, hides, shown);
        if let Err(err) = shell.set_layer(id, &options) {
            tracing::error!(error = %err, "cannot place the dock surface");
        }
        let Some(current) = shell.ui(id) else {
            return;
        };
        // Along a stretched axis the surface keeps the length the compositor configured.
        if options.anchor.contains(Edges::LEFT | Edges::RIGHT) {
            ui.min_width = current.min_width;
        }
        if options.anchor.contains(Edges::TOP | Edges::BOTTOM) {
            ui.min_height = current.min_height;
        }
        // A window that gets the name of its application has another key.
        if let (Some(was), Some(current)) = (self.outs.get(&id), shell.ui_mut(id)) {
            row.follow(&was.row, current);
        }
        shell.replace_ui(id, ui);
        let Some(out) = self.outs.get_mut(&id) else {
            return;
        };
        out.placement = placement;
        out.island = island;
        out.acts = acts;
        out.row = row;
        out.redraw = false;
        // The overlap object, and with it the state, outlives a rebuild: the compositor sends
        // an answer only when it changes. Starting in auto-hide and switching to it both make
        // a new one here (ST6).
        let had = out.hide.is_some();
        if !hides {
            out.hide = None;
        } else if out.hide.is_none() {
            out.hide = self.overlaps.as_ref().and_then(|o| o.hide(shell, id));
            if let Some(hide) = &mut out.hide {
                hide.state.keyboard(out.keyboard);
            }
        }
        let pointer = out.pointer && !had && out.hide.is_some();
        // New widgets are drawn at rest, and `set_layer` gave the surface all the input: a
        // hidden dock goes on from where it was, and one that stopped hiding shows.
        if !out.shown() || (had && out.hide.is_none()) {
            self.fade(shell, id, pose);
        }
        if pointer {
            self.reveal(shell, id, autohide::Event::PointerIn);
        }
    }

    /// Draws every surface again: the look or the placements changed.
    fn rebuild_all(&mut self, shell: &mut Shell) {
        self.close_menu(shell);
        self.drop_drag(shell);
        let states = self.states();
        let ids: Vec<SurfaceId> = self.outs.keys().copied().collect();
        for id in ids {
            self.build(shell, id, &states);
        }
        self.stale = false;
    }

    /// Draws again the surfaces whose entries, or what their buttons show, changed.
    fn refresh(&mut self, shell: &mut Shell) {
        self.stale = false;
        let states = self.states();
        let changed: Vec<SurfaceId> = self
            .outs
            .iter_mut()
            .filter(|(_, out)| out.redraw || out.placement.is_some())
            .filter_map(|(id, out)| {
                let drawn = out.redraw
                    || row::redraws(out.row.states(), &states)
                    || (out.row.states() != states.as_slice()
                        && !out.row.relabel(&states, shell.ui_unseen_mut(*id)));
                drawn.then_some(*id)
            })
            .collect();
        for id in changed {
            self.build(shell, id, &states);
        }
    }

    fn reload(&mut self, shell: &mut Shell) {
        let layout = self.source.layout();
        if layout != self.layout {
            tracing::info!(layout = ?layout, "layout applied");
            self.layout = layout;
        }
        self.favorites.reload();
        let moved = |out: &Out| self.place(&out.output) != out.placement;
        if self.outs.values().any(moved) {
            self.rebuild_all(shell);
        } else {
            self.stale = true;
        }
    }

    /// Fades `id` to what intellihide says, from `from` (the pose now, when `None`). A hidden
    /// dock lets the pointer through to the windows and leaves the accessibility tree, as the
    /// GTK dock's hidden island does, and its menu and drag end with it.
    fn fade(&mut self, shell: &mut Shell, id: SurfaceId, from: Option<Pose>) {
        let Some(shown) = self.outs.get(&id).map(Out::shown) else {
            return;
        };
        if !shown {
            if self.menu.as_ref().is_some_and(|menu| menu.parent == id) {
                self.close_menu(shell);
            }
            if self.dragging == Some(id) {
                self.drop_drag(shell);
            }
        }
        // Hidden, the strip on its edge, where the pointer reveals it.
        let strip = self
            .outs
            .get(&id)
            .and_then(|out| out.placement)
            .zip(shell.ui(id).map(Ui::size))
            .map(|(placement, size)| [edge::strip(placement.anchor, size)]);
        let region = match (shown, &strip) {
            (true, _) => None,
            (false, Some(strip)) => Some(&strip[..]),
            (false, None) => Some(&[][..]),
        };
        for result in [
            shell.set_input_region(id, region),
            shell.set_accessible(id, shown),
        ] {
            if let Err(err) = result {
                tracing::error!(error = %err, "the dock cannot take or give up its place as it fades");
            }
        }
        let from = from.or_else(|| shell.pose(id)).unwrap_or(Pose::REST);
        if let Err(err) = shell.animate(id, fade(from, shown)) {
            tracing::error!(error = %err, "the dock cannot fade");
        }
    }

    /// Feeds `event` to the reveal of the intellihiding surface `id`, runs the timer it asks
    /// for, and fades the surface when the reveal shows or hides it.
    fn reveal(&mut self, shell: &mut Shell, id: SurfaceId, event: autohide::Event) {
        let queue = self.queue.clone();
        let Some(hide) = self.outs.get_mut(&id).and_then(|out| out.hide.as_mut()) else {
            return;
        };
        match hide.reveal.feed(event) {
            Timer::Start(after) => hide.timer.start(after, &queue, move || Change::Reveal(id)),
            Timer::Cancel => hide.timer.cancel(),
            Timer::Keep => {}
        }
        if hide.state.revealed(hide.reveal.shown()) {
            self.fade(shell, id, None);
        }
    }

    /// Takes the compositor's answers and fades each surface whose state they change, then
    /// sends each intellihiding surface's rectangle where it changed: its island grew or moved,
    /// or its output changed size (decision 35). Hiding leaves the layout, and so the
    /// rectangle, as it was.
    fn follow_overlaps(&mut self, shell: &mut Shell) {
        let Some(overlaps) = &mut self.overlaps else {
            return;
        };
        if let Err(err) = overlaps.queue.dispatch_pending(&mut overlaps.answers) {
            tracing::error!(error = %err, "cannot read whether a window covers the dock");
        }
        let answers = std::mem::take(&mut overlaps.answers.0);
        let mut changed = Vec::new();
        for (object, overlapped) in answers {
            for (id, out) in &mut self.outs {
                if let Some(hide) = out.hide.as_mut().filter(|h| h.object.id() == object) {
                    if hide.state.answer(overlapped) {
                        changed.push(*id);
                    }
                }
            }
        }
        for id in changed {
            // A window covered the dock while the pointer was resting on it, before the reveal:
            // the pointer is over the window now, past the strip the hidden dock keeps, and the
            // compositor sends no leave until it moves, so the reveal waiting is dropped.
            if !self.outs.get(&id).is_some_and(Out::shown) {
                self.reveal(shell, id, autohide::Event::PointerOut);
            }
            self.fade(shell, id, None);
        }
        for (id, out) in &mut self.outs {
            let (Some(hide), Some(placement), Some(island), Some(ui)) =
                (&mut out.hide, out.placement, out.island, shell.ui(*id))
            else {
                continue;
            };
            let Some(fill) = ui.island_fill(island) else {
                continue;
            };
            let whole = |from: f32, length: f32| {
                let start = from.floor() as i32;
                (start, ((from + length).ceil() as i32).saturating_sub(start))
            };
            let ((x, w), (y, h)) = (whole(fill.x, fill.w), whole(fill.y, fill.h));
            let (width, height) = ui.size();
            let size = ((width.ceil() as i32).max(1), (height.ceil() as i32).max(1));
            let rect = intellihide::rectangle(
                placement.anchor,
                (out.output.width, out.output.height),
                size,
                Rect { x, y, w, h },
            );
            if hide.sent != Some(rect) {
                hide.object.set_rectangle(rect.x, rect.y, rect.w, rect.h);
                hide.sent = Some(rect);
            }
        }
    }

    /// READY=1 once (Type=notify), once the permission is answered: at the first frame a
    /// surface with the island committed (`Application::drawn`, in the turn that drew it), as
    /// the GTK dock at its window's `map`, or at once when no output gets one (none there, the
    /// knob off, the `bar` preset).
    fn notify_ready(&mut self, shell: &Shell) {
        if self.ready {
            return;
        }
        let ready = self.probe.answered()
            && (self
                .client
                .outputs()
                .iter()
                .all(|output| placement::place(self.layout, output, self.rtl).is_none())
                || self
                    .outs
                    .iter()
                    .any(|(id, out)| out.placement.is_some() && shell.drawn(*id)));
        if !ready {
            return;
        }
        self.ready = true;
        if let Err(err) = athanor_unit::notify::notify_ready() {
            tracing::error!(error = %err, "cannot tell systemd the dock is ready");
        }
    }

    fn open(&self, opener: Opener) {
        let client = self.client.clone();
        glib::spawn_future_local(async move {
            if !entries::open(&client, opener).await {
                entries::notify_failure(APP, &entries::opener(opener).1).await;
            }
        });
    }

    /// Tells the person, once, that the favourites file could not be read or saved.
    fn tell_failure(&self) {
        let Some(failure) = self.favorites.take_failure() else {
            return;
        };
        let (summary, body) = match failure {
            Failure::Read => (
                tr("The favourites could not be read"),
                tr("The file is left as it is. The reason is in the system journal."),
            ),
            Failure::Write => (
                tr("The favourites could not be saved"),
                tr("The reason is in the system journal."),
            ),
        };
        glib::spawn_future_local(async move {
            entries::notify(APP, &summary, &body).await;
        });
    }

    fn press(&mut self, shell: &mut Shell, surface: SurfaceId, button: WidgetId) {
        let client = self.client.clone();
        let states = self.states();
        let Some(out) = self.outs.get(&surface) else {
            return;
        };
        let Some((old, info)) = out.entry(button).cloned() else {
            return;
        };
        // The row is as it was at the press: the click acts on the entry as it is now.
        let now = model::same_entry(&old, states.iter().map(|(entry, _)| entry))
            .and_then(|at| states.get(at));
        let info = now.map_or(info, |(_, info)| info.clone());
        let Some(entry) = model::at_release(&old, now.map(|(entry, _)| entry.clone())) else {
            return;
        };
        let state = (entry, info);
        if let Press::Menu = row::press(shell, &client, &state, APP) {
            self.open_menu(shell, surface, button, state);
        }
    }

    fn open_menu(&mut self, shell: &mut Shell, surface: SurfaceId, button: WidgetId, state: State) {
        let Some(out) = self.outs.get(&surface) else {
            return;
        };
        let Some(placement) = out.placement else {
            return;
        };
        let scale = out.scale.clamp(1, 16) as u16;
        let mut ui = Ui::new(&row::menu_title(&state), self.look.menu.clone(), self.rtl);
        ui.set_control_names(i18n::control_names());
        let rows = row::menu(
            &mut ui,
            Ui::ROOT,
            &mut self.icons,
            scale,
            &state,
            &self.favorites,
            |pinned| {
                if pinned {
                    tr("Unpin from Dock")
                } else {
                    tr("Pin to Dock")
                }
            },
        );
        self.stale |= rows.stale;
        match shell.open_popup(surface, button, ui, edge::menu_side(placement.anchor)) {
            Ok(popup) => {
                self.menu = Some(Menu {
                    parent: surface,
                    popup,
                    rows,
                });
                self.hold_for_menu(shell, surface, true);
            }
            Err(err) => tracing::error!(error = %err, "cannot open the entry's menu"),
        }
    }

    /// Ends a drag: at its end, or when a rebuild, a closed surface or intellihide takes
    /// away the press that would have ended it, which would otherwise hold the row.
    fn drop_drag(&mut self, _shell: &mut Shell) {
        if self.dragging.take().is_some() {
            self.stale = true;
        }
    }

    fn close_menu(&mut self, shell: &mut Shell) {
        if let Some(menu) = self.menu.take() {
            shell.close_popup();
            self.hold_for_menu(shell, menu.parent, false);
        }
    }

    /// The menu of `parent` opened or closed: an intellihidden dock stays shown while it is open
    /// and, once it closes, hides unless it holds the keyboard or no window covers it.
    fn hold_for_menu(&mut self, shell: &mut Shell, parent: SurfaceId, open: bool) {
        let changed = self
            .outs
            .get_mut(&parent)
            .and_then(|out| out.hide.as_mut())
            .is_some_and(|hide| hide.state.menu(open));
        if changed {
            self.fade(shell, parent, None);
        }
    }

    fn menu_act(&mut self, shell: &mut Shell, act: row::MenuAct) {
        // Before the menu closes: a launch's token names the press on it, which
        // Shell::last_input forgets once its surface is gone.
        row::menu_act(shell, &self.client, &self.favorites, act, APP);
        self.stale = true;
        self.close_menu(shell);
    }

    /// The desktop id of a pinned entry's button.
    fn pinned(&self, surface: SurfaceId, button: WidgetId) -> Option<String> {
        self.outs.get(&surface)?.row.pinned(button)
    }
}

impl Application for Dock {
    /// Every output keeps a surface; `output_changed`, which follows at once, places it.
    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        let mut ui = Ui::new(&tr("Dock"), self.look.dock.clone(), self.rtl);
        ui.min_width = 1.0;
        ui.min_height = 1.0;
        ui.set_control_names(i18n::control_names());
        Some((ui, edge::layer(None, 0, false, true)))
    }

    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, output: &OutputInfo) {
        if !self.overlaps_asked {
            self.overlaps_asked = true;
            self.overlaps = Overlaps::bind(shell);
        }
        let (output, scale) = (output_of(output), output.scale_factor);
        let placement = self.place(&output);
        let held = shell.ui(surface).is_some_and(Ui::press_under_way);
        if let Some(out) = self.outs.get_mut(&surface) {
            if !out.change(output, scale, placement, held) {
                self.stale |= out.redraw;
                return;
            }
        } else {
            self.outs.insert(surface, Out::new(output, scale));
        }
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| menu.parent == surface)
        {
            self.close_menu(shell);
        }
        if self.dragging == Some(surface) {
            self.drop_drag(shell);
        }
        let states = self.states();
        self.build(shell, surface, &states);
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if let Some(menu) = self.menu.as_ref().filter(|menu| menu.popup == surface) {
            if let Event::Clicked(row) = event {
                if let Some(act) = menu.rows.act(row) {
                    self.menu_act(shell, act);
                }
            }
            return;
        }
        let Some(out) = self.outs.get(&surface) else {
            return;
        };
        match event {
            Event::Clicked(button) => match out.act(button) {
                Some(opener) => self.open(opener),
                None => self.press(shell, surface, button),
            },
            Event::ContextMenu(button) => {
                if let Some(state) = out.entry(button).cloned() {
                    self.open_menu(shell, surface, button, state);
                }
            }
            Event::DragStarted(button) => {
                if self.pinned(surface, button).is_some() && self.dragging.is_none() {
                    self.dragging = Some(surface);
                }
            }
            Event::DragEnded { from, to, .. } => {
                self.drop_drag(shell);
                let dragged = self.pinned(surface, from);
                let onto = to.and_then(|to| self.pinned(surface, to));
                if let (Some(dragged), Some(onto)) = (dragged, onto) {
                    if dragged != onto {
                        self.favorites
                            .change(|ids| Ok(favorites::moved(ids, &dragged, &onto)));
                    }
                }
                self.stale = true;
            }
            _ => {}
        }
    }

    /// The pointer on the strip of a hidden dock reveals it after a rest, and it hides again a
    /// while after the pointer leaves it (maintainer decision, 2026-12-15).
    fn pointer(&mut self, shell: &mut Shell, surface: SurfaceId, inside: bool) {
        if let Some(out) = self.outs.get_mut(&surface) {
            out.pointer = inside;
        }
        let event = if inside {
            autohide::Event::PointerIn
        } else {
            autohide::Event::PointerOut
        };
        self.reveal(shell, surface, event);
    }

    /// The keyboard on a hidden dock shows it, and leaving it hides it again (AX7).
    fn keyboard(&mut self, shell: &mut Shell, surface: SurfaceId, focused: bool) {
        let Some(out) = self.outs.get_mut(&surface) else {
            return;
        };
        out.keyboard = focused;
        if out
            .hide
            .as_mut()
            .is_some_and(|hide| hide.state.keyboard(focused))
        {
            self.fade(shell, surface, None);
        }
    }

    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.drawn(shell, surface);
        self.notify_ready(shell);
    }

    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.closed(shell, surface);
    }

    fn output_left(&mut self, _shell: &mut Shell, _output: &OutputInfo) {
        self.probe.output_left();
    }

    fn turn(&mut self, shell: &mut Shell) {
        // The client reads its own connection: once it stops, the window list freezes and
        // no launch can go through the security context. End as the GTK dock does when
        // its one connection closes, so that systemd sees the failure and restarts it.
        if self.client.is_closed() {
            shell.fail("the compositor client's connection closed".into());
            return;
        }
        self.probe.turn(shell);
        self.outs.retain(|id, _| shell.ui(*id).is_some());
        if self.dragging.is_some_and(|id| !self.outs.contains_key(&id)) {
            self.drop_drag(shell);
        }
        // A menu closed by Escape, a press outside it or the compositor.
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| shell.popup_parent() != Some(menu.parent))
        {
            if let Some(menu) = self.menu.take() {
                self.hold_for_menu(shell, menu.parent, false);
            }
        }
        shell.set_reduced_motion(!self.animations);
        // A redraw carries a press with the point it was made at, while the centred island
        // moves: the next motion would be a drag of another icon. Every change waits for the
        // release or the leave, whose event brings the next turn.
        let held = self
            .outs
            .keys()
            .any(|id| shell.ui(*id).is_some_and(Ui::press_under_way));
        let changes = if held {
            Vec::new()
        } else {
            std::mem::take(&mut *self.queue.borrow_mut())
        };
        for change in changes {
            if let Change::Appearance(current) = &change {
                self.look = look::look(current);
                self.animations = current.animations;
            }
            // After the look, whose ink tints the images anew.
            if reads_icons_again(&change) {
                self.icons.reset(self.look.dock.text);
            }
            match change {
                Change::Windows => self.stale = true,
                Change::Files => self
                    .debounce
                    .start(DEBOUNCE, &self.queue, || Change::Reload),
                Change::Reload => self.reload(shell),
                Change::Appearance(_) => self.rebuild_all(shell),
                Change::Apps => {
                    self.apps = None;
                    self.stale = true;
                }
                Change::Reveal(id) => self.reveal(shell, id, autohide::Event::Timer),
            }
        }
        if self.stale && !held && self.menu.is_none() && self.dragging.is_none() {
            self.refresh(shell);
        }
        self.follow_overlaps(shell);
        self.tell_failure();
        self.notify_ready(shell);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_look_or_a_change_of_the_installed_applications_reads_the_icons_again() {
        for change in [Change::Windows, Change::Files, Change::Reload] {
            assert!(!reads_icons_again(&change), "the images stay");
        }
        for change in [Change::Appearance(Appearance::default()), Change::Apps] {
            assert!(reads_icons_again(&change), "the images are read again");
        }
    }

    #[test]
    fn an_output_change_rebuilds_the_surface_only_when_its_icons_or_scale_change() {
        assert!(
            !same_surface((None, 1, 800), (None, 1, 801)),
            "40 px icons become 48"
        );
        assert!(
            !same_surface((None, 1, 801), (None, 1, 800)),
            "48 px icons become 40"
        );
        assert!(
            same_surface((None, 1, 800), (None, 1, 600)),
            "40 px icons stay"
        );
        assert!(
            same_surface((None, 1, 801), (None, 1, 1080)),
            "48 px icons stay"
        );
        assert!(
            !same_surface((None, 1, 1080), (None, 2, 1080)),
            "the scale changes"
        );
    }

    /// A press held while its output is rotated opens its menu from where the dock is drawn.
    #[test]
    fn an_output_change_under_a_press_leaves_the_placement_that_is_drawn() {
        use athanor_dock::placement::Anchor;
        let at = |anchor| {
            Some(Placement {
                anchor,
                auto_hide: false,
            })
        };
        let (left, bottom) = (at(Anchor::Left), at(Anchor::Bottom));
        let output = |width, height| Output {
            connector: None,
            width,
            height,
        };
        let mut out = Out::new(output(1920, 1080), 1);
        out.placement = left;
        assert!(!out.change(output(1080, 1920), 1, bottom, true));
        assert_eq!((out.placement, out.redraw), (left, true));
        assert_eq!(out.output, output(1080, 1920), "for the next drawing");
        // Another change of the output once the button is up does not wait.
        assert!(out.change(output(1080, 1900), 1, bottom, false));
    }

    #[test]
    fn intellihide_only_fades_and_ends_within_the_scenarios_time() {
        // doc_shell_standard.md ST6: within 0.3 s the dock is not drawn, or drawn at its place.
        let limit = Duration::from_millis(300);
        for (from, shown, end) in [(Pose::REST, false, HIDDEN), (HIDDEN, true, Pose::REST)] {
            let motion = fade(from, shown);
            for reduced in [false, true] {
                assert!(motion.ended(limit, reduced), "over within 0.3 s");
                assert_eq!(motion.at(limit, reduced), end);
                for ms in [0, 50, 100, 150, 200] {
                    let pose = motion.at(Duration::from_millis(ms), reduced);
                    assert_eq!(pose.offset, (0.0, 0.0), "it never moves");
                }
            }
        }
    }
}
