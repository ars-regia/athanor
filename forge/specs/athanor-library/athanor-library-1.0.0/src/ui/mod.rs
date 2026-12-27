//! The library's surface (doc_launcher.md, LA7 and LA8), drawn with Athanor's own toolkit. Each
//! Show opens an overlay layer surface over a whole output, naming no output, so that the
//! compositor puts it on its active one (maintainer decision, 2026-12-04), with a panel centred
//! on it: the search field, the sidebar of views and the grid of applications. A hide closes it.
//! GLib's callbacks only queue a change, which `turn` applies with the shell in hand.

mod actions;
mod icons;
mod look;

use std::cell::RefCell;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use athanor_library::groups::{self, Group};
use athanor_library::view::{self, App, Origin, View};
use athanor_sal::driver::{
    Anchor, Application, KeyboardInteractivity, Layer, LayerOptions, OutputInfo, Shell, SurfaceId,
};
use athanor_sal::{
    Event, Key, KeyModifiers, Kind, LayerProbe, Priority, Ui, WidgetId, Wrap, FALLBACK_ICON,
};
use athanor_search::apps::Catalog;
use athanor_search::usage::Usage;
use athanor_style::appearance::{self, Appearance};
use athanor_style::sal::size;
use athanor_sulphur_client::Client;
use gio::prelude::*;

use crate::bus::{self, Call};
use crate::i18n::{control_names, is_rtl, tr, tr_with};
use icons::Icons;
use look::Look;

/// The layer shell namespace the compositors and the rig know the library by.
const NAMESPACE: &str = "athanor-library";
/// The panel's largest size, and the room it leaves at the output's edges.
const WIDTH: f32 = 960.0;
const HEIGHT: f32 = 640.0;
const EDGE: f32 = 48.0;
/// The icon theme the tiles draw with, as the launcher's.
const ICON_THEME: &str = "Adwaita";
/// A tile's icon (`size.icon.library` of the tokens).
const TILE_ICON: f32 = size::icon::LIBRARY;
/// The most characters of the caption's size a tile's origin asks room for, about the width of
/// the name's twelve, and the lines it wraps to before an ellipsis: a longer translation, as
/// German's, wraps under the name instead of widening every cell of the grid.
const ORIGIN_CHARS: u32 = 14;
const ORIGIN_LINES: u32 = 2;
/// The prefix of the settings pages' entries, which the grid leaves to the launcher.
const SETTINGS_PREFIX: &str = athanor_sulphur_client::SETTINGS_PAGE_PREFIX;

pub struct Options {
    pub usage_path: PathBuf,
    /// `None` after the crash loop gave up (SH8): no group is read or written.
    pub groups_file: Option<PathBuf>,
    pub favorites_file: Option<PathBuf>,
    /// The rig's captures: shown at start with this query, as the launcher's
    /// ATHANOR_LAUNCHER_SHOW. The rig has no way to type.
    pub show: Option<String>,
}

/// What GLib's callbacks tell the library, applied at the next turn.
enum Change {
    Call(Call),
    Appearance(Appearance),
    Apps,
    /// A choice of the menu ran: the menu closes.
    CloseMenu,
}

type Queue = Rc<RefCell<Vec<Change>>>;

/// The widgets of the panel shown, and the surface size it was laid out for.
#[derive(Clone, Copy)]
struct Panel {
    island: WidgetId,
    field: WidgetId,
    /// The line under the field, hidden while it has nothing to say.
    note: WidgetId,
    sidebar: WidgetId,
    grid: WidgetId,
    size: (f32, f32),
}

/// The open popup: a tile's menu, or a group's, which holds the field that renames it.
struct Menu {
    popup: SurfaceId,
    open: Open,
}

enum Open {
    App {
        app: usize,
        items: Vec<(WidgetId, athanor_library::menu::Choice)>,
    },
    Rename {
        /// The sidebar row the popup opens from.
        row: WidgetId,
        group: String,
        field: WidgetId,
        button: WidgetId,
    },
}

pub struct Library {
    client: Option<Rc<Client>>,
    look: Look,
    rtl: bool,
    icons: Icons,
    apps: Vec<App>,
    groups: Vec<Group>,
    groups_file: Option<PathBuf>,
    /// The groups file is there and could not be read.
    unread: bool,
    /// The change the user asked for last and that failed, until they go on.
    failure: Option<String>,
    /// The dock's favourites (BR7); `None` after the crash loop gave up (SH8).
    favorites_file: Option<PathBuf>,
    usage_path: PathBuf,
    usage: Usage,
    shown: Option<SurfaceId>,
    panel: Option<Panel>,
    menu: Option<Menu>,
    view: View,
    /// The sidebar's rows and the views they show.
    views: Vec<(WidgetId, View)>,
    /// The grid's tiles and the index of the application each shows.
    tiles: Vec<(WidgetId, usize)>,
    /// The application a drag from the grid carries.
    dragging: Option<usize>,
    /// A Show or a Search that came before the compositor announced an output, served once
    /// it has.
    waiting: Option<Call>,
    /// When the Show being drawn was asked for, logged at its first frame.
    asked: Option<Instant>,
    queue: Queue,
    /// A context singleton: it lives, and keeps its handler, only while held.
    _apps_monitor: gio::AppInfoMonitor,
    /// Asked before the name is taken: `Show` would open nothing on a refused layer.
    probe: LayerProbe,
}

/// The applications the library shows: those of the launcher's application source (LA2),
/// with their freedesktop categories.
fn read_apps() -> Vec<App> {
    Catalog::read(SETTINGS_PREFIX)
        .apps
        .into_iter()
        .map(|entry| {
            let info = gio_unix::DesktopAppInfo::new(&entry.id);
            let categories = info
                .as_ref()
                .and_then(|info| info.categories())
                .map(|list| {
                    list.split(';')
                        .filter(|c| !c.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let origin = Origin::of(
                info.as_ref().and_then(|info| info.filename()).as_deref(),
                info.as_ref()
                    .and_then(|info| info.string("X-Flatpak"))
                    .as_deref(),
                &gio::glib::user_data_dir(),
            );
            App {
                entry,
                categories,
                origin,
            }
        })
        .collect()
}

/// What a tile says of where its application comes from: nothing for the system image.
fn origin_label(origin: Origin) -> Option<String> {
    match origin {
        Origin::Image => None,
        Origin::Flatpak => Some(tr("Flatpak")),
        Origin::Local => Some(tr("Installed by you")),
    }
}

/// The groups of `file`, and whether it could not be read.
fn read_groups(file: Option<&PathBuf>) -> (Vec<Group>, bool) {
    let Some(file) = file else {
        return (Vec::new(), false);
    };
    match groups::read(file) {
        Ok(groups) => (groups, false),
        Err(err) => {
            tracing::error!(error = %err, file = %file.display(), "the groups are unavailable; the file is left as it is");
            (Vec::new(), true)
        }
    }
}

/// The size of `output` in logical pixels: the panel's first layout, until the compositor
/// configures the surface.
fn logical_size(output: &OutputInfo) -> (f32, f32) {
    let (width, height) = output.logical_size.unwrap_or_else(|| {
        let scale = output.scale_factor.max(1);
        output
            .modes
            .iter()
            .find(|mode| mode.current)
            .map_or((0, 0), |mode| {
                (mode.dimensions.0 / scale, mode.dimensions.1 / scale)
            })
    });
    (width as f32, height as f32)
}

fn scale(output: &OutputInfo) -> u16 {
    u16::try_from(output.scale_factor.clamp(1, 16)).unwrap_or(1)
}

/// The shown surface: an overlay over the whole output that takes the keyboard.
fn shown() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.keyboard = KeyboardInteractivity::Exclusive;
    options
}

/// The name of a view in the sidebar.
fn view_name(view: &View) -> String {
    match view {
        View::All => tr("All"),
        View::Frequent => tr("Frequent"),
        View::Group(name) => name.clone(),
        View::Category(category) => match *category {
            "AudioVideo" => tr("Sound and Video"),
            "Development" => tr("Development"),
            "Education" => tr("Education"),
            "Game" => tr("Games"),
            "Graphics" => tr("Graphics"),
            "Network" => tr("Internet"),
            "Office" => tr("Office"),
            "Science" => tr("Science"),
            "Settings" => tr("Settings"),
            "System" => tr("System"),
            _ => tr("Utilities"),
        },
    }
}

/// The panel's widgets on a surface `size` large: the panel centred, at most `WIDTH` by
/// `HEIGHT`, with viewports `scroll` tall onto the sidebar and the grid.
fn skeleton(look: &Look, rtl: bool, size: (f32, f32), scroll: f32) -> (Ui, Panel) {
    let mut ui = Ui::new("", look.panel.clone(), rtl);
    (ui.min_width, ui.min_height) = size;
    let (w, h) = panel_size(size);
    let side = ((size.0 - w) / 2.0).max(0.0);
    let top = ((size.1 - h) / 2.0).max(0.0);
    let island = ui.island(Ui::ROOT, true, [top, side, top, side]);
    ui.set_control_names(control_names());
    let field = ui.field(island, &tr("Search applications"), "");
    let note = ui.add(island, Kind::Label(String::new()));
    ui.set_wrap(note, Some(Wrap::default()));
    ui.set_visible(note, false);
    let body = ui.inline(island, [0.0, 0.0]);
    let sidebar_view = ui.scroll(body, scroll);
    let sidebar = ui.list(sidebar_view, &tr("Views"));
    let grid_view = ui.scroll(body, scroll);
    ui.set_fill(grid_view, true);
    let grid = ui.grid(grid_view, &tr("Applications"));
    let panel = Panel {
        island,
        field,
        note,
        sidebar,
        grid,
        size,
    };
    (ui, panel)
}

/// What the line under the field says: what just failed, that the groups are missing and why,
/// and that the grid has nothing to show.
fn note_text(failure: Option<&str>, unread: bool, empty: bool) -> String {
    let unread = unread.then(|| tr("Your groups could not be read; the file is left as it is"));
    let empty = empty.then(|| tr("No applications found"));
    [failure.map(str::to_owned), unread, empty]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// Says what the grid holds: that it is empty, or while the user types how many it shows.
fn announce_grid(ui: &mut Ui, tiles: usize, typing: bool) {
    if tiles == 0 {
        ui.announce(&tr("No applications found"), Priority::Polite);
    } else if typing {
        let count = tiles.to_string();
        ui.announce(
            &tr_with("Applications: {count}", "count", &count),
            Priority::Polite,
        );
    }
}

/// Says why the groups are missing together with what the grid has queued: `Ui::announce`
/// holds one text, so both go in one.
fn announce_note(ui: &mut Ui, note: &str) {
    if note.is_empty() {
        return;
    }
    let text = match ui.announcement() {
        Some((grid, _)) if !note.contains(grid) => format!("{note}\n{grid}"),
        _ => note.to_owned(),
    };
    ui.announce(&text, Priority::Assertive);
}

/// Whether the note `ui` was asked to speak has not been spoken yet: a panel laid out again
/// in its place owes it.
fn unheard(ui: &Ui) -> bool {
    matches!(ui.announcement(), Some((_, Priority::Assertive)))
}

fn put_note(ui: &mut Ui, note: WidgetId, text: &str) {
    ui.set_text(note, text);
    ui.set_visible(note, !text.is_empty());
}

/// Shows the note as it is now in `at`, and speaks it when it says a failure: after a change
/// that landed, what is left of it was said before.
fn show_note(ui: &mut Ui, at: WidgetId, failure: Option<&str>, unread: bool, empty: bool) {
    let note = note_text(failure, unread, empty);
    put_note(ui, at, &note);
    ui.layout();
    if failure.is_some() {
        ui.announce(&note, Priority::Assertive);
    }
}

/// Whether `key` moves the grid's selection, from a tile or, for `on_tile` false, from the
/// search field, whose caret keeps Left, Right, Home and End (LA7, amended on 2026-12-04).
fn moves_grid(key: &Key, on_tile: bool) -> bool {
    match key {
        Key::Up | Key::Down | Key::PageUp | Key::PageDown => true,
        Key::Left | Key::Right | Key::Home | Key::End => on_tile,
        _ => false,
    }
}

fn panel_size(size: (f32, f32)) -> (f32, f32) {
    (
        (size.0 - 2.0 * EDGE).clamp(1.0, WIDTH),
        (size.1 - 2.0 * EDGE).clamp(1.0, HEIGHT),
    )
}

/// The panel on a surface `size` large: the viewports take what the field leaves.
fn panel(look: &Look, rtl: bool, size: (f32, f32)) -> (Ui, Panel) {
    let (mut probe, parts) = skeleton(look, rtl, size, 0.0);
    probe.layout();
    let around = probe.island_fill(parts.island).map_or(0.0, |fill| fill.h);
    skeleton(look, rtl, size, (panel_size(size).1 - around).max(0.0))
}

/// The panel of `old`, laid out again at `old`'s size, its field keeping the text and the caret.
/// The grid is filled once, with the query in place.
fn laid_again(look: &Look, rtl: bool, old: &Ui, field: WidgetId) -> (Ui, Panel) {
    let (mut ui, panel) = panel(look, rtl, (old.min_width, old.min_height));
    ui.set_field_text(panel.field, &old.field_text(field).unwrap_or_default());
    ui.set_focus(Some(panel.field));
    ui.set_field_range(panel.field, old.field_range(field).unwrap_or_default());
    (ui, panel)
}

impl Library {
    pub fn new(options: Options, client: Option<Client>) -> Library {
        let queue: Queue = Rc::default();
        let watched = queue.clone();
        appearance::watch(move |current| watched.borrow_mut().push(Change::Appearance(current)));
        let apps_monitor = gio::AppInfoMonitor::get();
        let watched = queue.clone();
        apps_monitor.connect_changed(move |_| watched.borrow_mut().push(Change::Apps));
        let calls = queue.clone();
        let probe = LayerProbe::new(Layer::Overlay, "athanor-library-probe", move || {
            bus::own(
                move |call| calls.borrow_mut().push(Change::Call(call)),
                || {
                    if let Err(err) = athanor_unit::notify::notify_ready() {
                        tracing::warn!(error = %err, "cannot tell systemd the library is ready");
                    }
                },
            );
        });
        let look = look::look(&Appearance::read());
        Library {
            client: client.map(Rc::new),
            icons: Icons::new(ICON_THEME, look.panel.text),
            look,
            rtl: is_rtl(),
            apps: read_apps(),
            groups: Vec::new(),
            unread: false,
            failure: None,
            groups_file: options.groups_file,
            favorites_file: options.favorites_file,
            usage: Usage::load(&options.usage_path),
            usage_path: options.usage_path,
            shown: None,
            panel: None,
            menu: None,
            view: View::All,
            views: Vec::new(),
            tiles: Vec::new(),
            dragging: None,
            waiting: options.show.map(Call::Search),
            asked: None,
            queue,
            _apps_monitor: apps_monitor,
            probe,
        }
    }

    /// Serves a call of the bus: `Show` toggles, `Search` shows with its query.
    fn call(&mut self, shell: &mut Shell, call: Call) {
        if shell.outputs().next().is_none() {
            // A second Show before any output cancels the first, as the hide after a show.
            self.waiting = match (self.waiting.take(), call) {
                (Some(Call::Show), Call::Show) => None,
                (_, call) => Some(call),
            };
            return;
        }
        match call {
            Call::Show if self.shown.is_some() => self.hide(shell),
            Call::Show => self.show(shell, ""),
            Call::Search(query) => {
                if self.shown.is_some() {
                    self.set_query(shell, &query);
                } else {
                    self.show(shell, &query);
                }
            }
        }
    }

    /// Opens the panel, naming no output: the compositor puts it on its active one. It is laid
    /// out for the largest output until the compositor configures its size.
    fn show(&mut self, shell: &mut Shell, query: &str) {
        let asked = Instant::now();
        let guess = shell.outputs().map(logical_size).fold((1.0, 1.0), |a, b| {
            if b.0 * b.1 > a.0 * a.1 {
                b
            } else {
                a
            }
        });
        self.usage = Usage::load(&self.usage_path);
        (self.groups, self.unread) = read_groups(self.groups_file.as_ref());
        self.failure = None;
        self.view = View::All;
        let (mut ui, panel) = panel(&self.look, self.rtl, guess);
        ui.set_focus(Some(panel.field));
        let surface = match shell.open_layer(ui, shown(), None) {
            Ok(surface) => surface,
            Err(err) => {
                tracing::error!(error = %err, "cannot show the library's surface");
                return;
            }
        };
        self.shown = Some(surface);
        self.panel = Some(panel);
        self.fill_sidebar(shell);
        self.set_query(shell, query);
        if self.unread {
            let empty = self.tiles.is_empty();
            if let Some((ui, _)) = self.shown_ui(shell) {
                announce_note(ui, &note_text(None, true, empty));
            }
        }
        shell.report_next_frame(surface);
        self.asked = Some(asked);
    }

    pub(super) fn hide(&mut self, shell: &mut Shell) {
        let Some(surface) = self.shown else { return };
        self.forget_shown(shell);
        shell.close(surface);
    }

    fn forget_shown(&mut self, shell: &mut Shell) {
        self.close_menu(shell);
        self.shown = None;
        self.panel = None;
        self.asked = None;
        self.dragging = None;
        self.views.clear();
        self.tiles.clear();
    }

    /// The shown `Ui` and its panel.
    fn shown_ui<'a>(&self, shell: &'a mut Shell) -> Option<(&'a mut Ui, Panel)> {
        let (surface, panel) = (self.shown?, self.panel?);
        Some((shell.ui_mut(surface)?, panel))
    }

    fn set_query(&mut self, shell: &mut Shell, query: &str) {
        if let Some((ui, panel)) = self.shown_ui(shell) {
            ui.set_field_text(panel.field, query);
            ui.set_field_range(
                panel.field,
                (0, ui.field_text(panel.field).map_or(0, |t| t.len())),
            );
        }
        self.fill_grid(shell);
    }

    fn query(&self, shell: &Shell) -> String {
        let (Some(surface), Some(panel)) = (self.shown, self.panel) else {
            return String::new();
        };
        shell
            .ui(surface)
            .and_then(|ui| ui.field_text(panel.field))
            .unwrap_or_default()
    }

    fn fill_sidebar(&mut self, shell: &mut Shell) {
        let views = view::sidebar(&self.apps, &self.groups);
        if !views.contains(&self.view) {
            self.view = View::All;
        }
        let Some((ui, panel)) = self.shown_ui(shell) else {
            return;
        };
        ui.remove_children(panel.sidebar);
        self.views = views
            .into_iter()
            .map(|view| (ui.list_row(panel.sidebar, &view_name(&view)), view))
            .collect();
        ui.layout();
        if let Some(&(row, _)) = self.views.iter().find(|(_, view)| *view == self.view) {
            ui.select_row(row);
        }
    }

    /// The grid for the view and the query of now. While the user types, the first tile is
    /// selected, so that Enter starts it, and a screen reader follows it from the field.
    fn fill_grid(&mut self, shell: &mut Shell) {
        let query = self.query(shell);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let shown = view::shown(
            &self.view,
            &query,
            &self.apps,
            &self.groups,
            &self.usage,
            now,
        );
        // The largest scale of an output: the surface's output is the compositor's choice.
        let scale = shell.outputs().map(scale).max().unwrap_or(1);
        let images: Vec<_> = shown.iter().map(|&i| self.image(i, scale)).collect();
        self.close_menu(shell);
        let note = note_text(self.failure.as_deref(), self.unread, shown.is_empty());
        let Some((ui, panel)) = self.shown_ui(shell) else {
            return;
        };
        ui.remove_children(panel.grid);
        self.tiles = shown
            .iter()
            .zip(images)
            .map(|(&i, image)| {
                let app = &self.apps[i];
                let tile = ui.grid_tile(panel.grid, &app.entry.name, image, TILE_ICON);
                if let Some(origin) = origin_label(app.origin) {
                    // Under the name, and read after it (F-launcher-33).
                    let note = ui.add(tile, Kind::Label(origin.clone()));
                    ui.set_text_style(note, self.look.caption.clone());
                    ui.set_ink(note, Some(self.look.secondary));
                    let mut wrap = Wrap::default();
                    wrap.max_width_chars = NonZeroU32::new(ORIGIN_CHARS);
                    wrap.lines = NonZeroU32::new(ORIGIN_LINES);
                    ui.set_wrap(note, Some(wrap));
                    ui.set_description(tile, Some(&origin));
                }
                (tile, i)
            })
            .collect();
        put_note(ui, panel.note, &note);
        ui.layout();
        let typing = !query.trim().is_empty();
        ui.set_active_descendant(panel.field, typing.then_some(panel.grid));
        if let (true, Some(&(first, _))) = (typing, self.tiles.first()) {
            ui.select_row(first);
        }
        announce_grid(ui, self.tiles.len(), typing);
    }

    /// Shows the note as it is now, and speaks a failure.
    fn say(&mut self, shell: &mut Shell) {
        let empty = self.tiles.is_empty();
        let (failure, unread) = (self.failure.clone(), self.unread);
        if let Some((ui, panel)) = self.shown_ui(shell) {
            show_note(ui, panel.note, failure.as_deref(), unread, empty);
        }
    }

    /// A change the user asked for failed: `message` says so under the field.
    pub(super) fn fail(&mut self, shell: &mut Shell, message: String) {
        self.failure = Some(message);
        self.say(shell);
    }

    /// The image of application `app`'s themed icon, or the theme's fallback (LA9: no file or
    /// bytes icon).
    fn image(&mut self, app: usize, scale: u16) -> Option<athanor_sal::Image> {
        let fallback = gio::ThemedIcon::new(FALLBACK_ICON).upcast::<gio::Icon>();
        let icon = self.apps[app].entry.icon.clone().unwrap_or(fallback);
        self.icons.image(&icon, TILE_ICON as u16, scale)
    }

    fn selected_app(&self, shell: &Shell) -> Option<usize> {
        let (surface, panel) = (self.shown?, self.panel?);
        let tile = shell.ui(surface)?.selected(panel.grid)?;
        self.app_of(tile)
    }

    fn app_of(&self, tile: WidgetId) -> Option<usize> {
        self.tiles
            .iter()
            .find(|(id, _)| *id == tile)
            .map(|(_, app)| *app)
    }

    fn tile_of(&self, app: usize) -> Option<WidgetId> {
        self.tiles
            .iter()
            .find(|(_, a)| *a == app)
            .map(|(id, _)| *id)
    }

    /// Up, Down, Page Up and Page Down move the grid's selection while the keyboard stays in
    /// the field, whose caret keeps Left and Right (maintainer decision, 2026-12-04); on a tile
    /// all four arrows, Home and End move it, and the focus follows the selection (LA7, need 3).
    fn move_selection(&mut self, shell: &mut Shell, key: &Key) -> bool {
        let Some((ui, panel)) = self.shown_ui(shell) else {
            return false;
        };
        let focus = ui.focus();
        let on_tile = focus.is_some_and(|f| self.app_of(f).is_some());
        if !moves_grid(key, on_tile) || !(on_tile || focus == Some(panel.field)) {
            return false;
        }
        if let Some(tile) = ui.grid_target(panel.grid, key) {
            ui.select_row(tile);
            if on_tile {
                ui.set_focus(Some(tile));
            } else {
                ui.set_active_descendant(panel.field, Some(panel.grid));
            }
        }
        true
    }

    fn apply(&mut self, shell: &mut Shell, change: Change) {
        match change {
            Change::Call(call) => self.call(shell, call),
            Change::CloseMenu => self.close_menu(shell),
            Change::Appearance(current) => {
                self.look = look::look(&current);
                self.icons.reset(self.look.panel.text);
                self.rebuild(shell);
            }
            Change::Apps => {
                self.apps = read_apps();
                self.icons.reset(self.look.panel.text);
                self.rebuild(shell);
            }
        }
    }

    /// Lays the shown panel out again, at the size of its surface, with its query.
    fn rebuild(&mut self, shell: &mut Shell) {
        let (Some(surface), Some(old)) = (self.shown, self.panel) else {
            return;
        };
        self.close_menu(shell);
        let Some(current) = shell.ui_mut(surface) else {
            return;
        };
        let owed = unheard(current);
        let (ui, panel) = laid_again(&self.look, self.rtl, current, old.field);
        *current = ui;
        self.panel = Some(panel);
        self.fill_sidebar(shell);
        self.fill_grid(shell);
        if owed {
            let empty = self.tiles.is_empty();
            let note = note_text(self.failure.as_deref(), self.unread, empty);
            if let Some((ui, _)) = self.shown_ui(shell) {
                announce_note(ui, &note);
            }
        }
    }
}

impl Application for Library {
    /// No surface per output: the panel opens at Show (LA7, amended on 2026-12-04).
    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        None
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if let Some(menu) = self.menu.as_ref().filter(|menu| menu.popup == surface) {
            match (&menu.open, event) {
                (Open::App { .. }, Event::Clicked(item)) => self.choose(shell, item),
                (Open::Rename { field, .. }, Event::Activated(at)) if at == *field => {
                    self.rename(shell)
                }
                (Open::Rename { button, .. }, Event::Clicked(at)) if at == *button => {
                    self.rename(shell)
                }
                _ => {}
            }
            return;
        }
        let (Some(shown), Some(panel)) = (self.shown, self.panel) else {
            return;
        };
        if surface != shown {
            return;
        }
        match event {
            Event::Edited(field) if field == panel.field => {
                self.failure = None;
                self.fill_grid(shell);
            }
            Event::Selected(row) => {
                if let Some(view) = self
                    .views
                    .iter()
                    .find(|(id, _)| *id == row)
                    .map(|(_, v)| v.clone())
                {
                    self.view = view;
                    self.failure = None;
                    self.fill_grid(shell);
                } else if let Some(app) = self.app_of(row) {
                    // A click on a tile opens it, as a click on the launcher's row.
                    self.open(shell, app);
                }
            }
            Event::ContextMenu(at) => {
                if let Some(app) = self.app_of(at) {
                    self.open_menu(shell, app);
                } else if let Some((_, View::Group(name))) =
                    self.views.iter().find(|(id, _)| *id == at)
                {
                    let name = name.clone();
                    self.open_rename(shell, at, name);
                }
            }
            Event::DragStarted(tile) => self.dragging = self.app_of(tile),
            Event::DragEnded { to, .. } => {
                let app = self.dragging.take();
                let group = to.and_then(|row| match self.views.iter().find(|(id, _)| *id == row) {
                    Some((_, View::Group(name))) => Some(name.clone()),
                    _ => None,
                });
                if let (Some(app), Some(group)) = (app, group) {
                    self.add_to_group(shell, app, &group);
                }
            }
            _ => {}
        }
    }

    /// A press beside the panel hides the library.
    fn pressed(&mut self, shell: &mut Shell, surface: SurfaceId, at: (f32, f32)) {
        let (Some(shown), Some(panel)) = (self.shown, self.panel) else {
            return;
        };
        let inside = shell
            .ui(surface)
            .and_then(|ui| ui.island_fill(panel.island))
            .is_some_and(|fill| fill.contains(at.0, at.1));
        if surface == shown && !inside {
            self.hide(shell);
        }
    }

    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        pressed: &Key,
        _modifiers: KeyModifiers,
    ) -> bool {
        if self.menu.as_ref().is_some_and(|menu| menu.popup == surface) {
            return false;
        }
        let (Some(shown), Some(panel)) = (self.shown, self.panel) else {
            return false;
        };
        if surface != shown {
            return false;
        }
        let focus = shell.ui(surface).and_then(Ui::focus);
        let in_grid = focus.is_some_and(|f| f == panel.field || self.app_of(f).is_some());
        match pressed {
            Key::Escape => {
                self.hide(shell);
                true
            }
            Key::Enter | Key::Menu if in_grid => {
                if let Some(app) = self.selected_app(shell) {
                    if *pressed == Key::Enter {
                        self.open(shell, app);
                    } else {
                        self.open_menu(shell, app);
                    }
                }
                true
            }
            key => self.move_selection(shell, key),
        }
    }

    fn turn(&mut self, shell: &mut Shell) {
        // The client reads its own connection: once it stops, no launch can go through the
        // security context. End, so that systemd restarts it.
        if self
            .client
            .as_ref()
            .is_some_and(|client| client.is_closed())
        {
            shell.fail("the compositor client's connection closed".into());
            return;
        }
        self.probe.turn(shell);
        if self.shown.is_some_and(|id| shell.ui(id).is_none()) {
            self.forget_shown(shell);
        }
        if self.menu.is_some() && shell.popup_parent().is_none() {
            self.menu = None;
            self.focus_field(shell);
        }
        if shell.outputs().next().is_some() {
            if let Some(call) = self.waiting.take() {
                self.call(shell, call);
            }
        }
        loop {
            let changes = std::mem::take(&mut *self.queue.borrow_mut());
            if changes.is_empty() {
                break;
            }
            for change in changes {
                self.apply(shell, change);
            }
        }
        // The compositor configured the surface to another size than the panel was laid out
        // for: the panel is laid out again, centred on it.
        let resized = self
            .shown
            .zip(self.panel)
            .and_then(|(s, panel)| {
                shell
                    .ui(s)
                    .map(|ui| (ui.min_width, ui.min_height) != panel.size)
            })
            .unwrap_or(false);
        if resized {
            self.rebuild(shell);
        }
    }

    /// §5 item 1: from the Show call to the panel's first frame.
    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.drawn(shell, surface);
        if self.shown == Some(surface) {
            if let Some(asked) = self.asked.take() {
                let ms = u64::try_from(asked.elapsed().as_millis()).unwrap_or(u64::MAX);
                tracing::info!(ms, "shown");
            }
        }
    }

    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.closed(shell, surface);
        if self.shown == Some(surface) {
            self.forget_shown(shell);
        }
    }

    fn output_left(&mut self, _shell: &mut Shell, _output: &OutputInfo) {
        self.probe.output_left();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_field_keeps_left_and_right_and_a_tile_takes_every_arrow() {
        for key in [Key::Up, Key::Down, Key::PageUp, Key::PageDown] {
            assert!(moves_grid(&key, false), "{key:?} from the field");
            assert!(moves_grid(&key, true), "{key:?} from a tile");
        }
        for key in [Key::Left, Key::Right, Key::Home, Key::End] {
            assert!(!moves_grid(&key, false), "{key:?} stays with the caret");
            assert!(moves_grid(&key, true), "{key:?} from a tile");
        }
        assert!(!moves_grid(&Key::Enter, true));
    }

    #[test]
    fn the_panel_is_centred_and_the_grid_takes_what_the_sidebar_leaves() {
        let look = look::look(&Appearance::default());
        let (mut ui, panel) = panel(&look, false, (1280.0, 800.0));
        ui.list_row(panel.sidebar, "All");
        for name in ["Firefox", "Files", "Text Editor"] {
            ui.grid_tile(panel.grid, name, None, TILE_ICON);
        }
        ui.layout();
        let Some(fill) = ui.island_fill(panel.island) else {
            panic!("an island")
        };
        assert!(
            (fill.x + fill.w / 2.0 - 640.0).abs() < 1.0,
            "centred across: {fill:?}"
        );
        assert!(fill.h <= HEIGHT + 1.0, "{fill:?}");
        let (sidebar, grid) = (ui.widget(panel.sidebar).rect, ui.widget(panel.grid).rect);
        assert!(grid.w > sidebar.w, "{} against {}", grid.w, sidebar.w);
    }

    #[test]
    fn a_panel_laid_out_again_keeps_the_query_and_the_caret() {
        let look = look::look(&Appearance::default());
        let (mut old, was) = panel(&look, false, (1280.0, 800.0));
        old.set_field_text(was.field, "files");
        old.set_field_range(was.field, (2, 4));
        let (ui, now) = laid_again(&look, false, &old, was.field);
        assert_eq!(ui.field_text(now.field).as_deref(), Some("files"));
        assert_eq!(ui.field_range(now.field), Some((2, 4)));
        assert_eq!((ui.min_width, ui.min_height), (1280.0, 800.0));
    }

    #[test]
    fn a_grid_with_nothing_to_show_says_so_in_words() {
        let look = look::look(&Appearance::default());
        let (mut ui, panel) = panel(&look, false, (1280.0, 800.0));
        assert!(!ui.is_visible(panel.note), "nothing to say at first");
        put_note(&mut ui, panel.note, &note_text(None, false, true));
        ui.layout();
        assert!(ui.is_visible(panel.note));
        assert!(
            matches!(&ui.widget(panel.note).kind, Kind::Label(t) if t == "No applications found")
        );
        assert!(ui.widget(panel.note).rect.h > 0.0);
        put_note(&mut ui, panel.note, &note_text(None, false, false));
        assert!(!ui.is_visible(panel.note));
    }

    #[test]
    fn unreadable_groups_and_the_count_are_announced_together() {
        let look = look::look(&Appearance::default());
        let (mut ui, _) = panel(&look, false, (1280.0, 800.0));
        announce_grid(&mut ui, 3, true);
        announce_note(&mut ui, &note_text(None, true, false));
        let both = "Your groups could not be read; the file is left as it is\nApplications: 3";
        assert_eq!(ui.announcement(), Some((both, Priority::Assertive)));
        announce_grid(&mut ui, 0, true);
        announce_note(&mut ui, &note_text(None, true, true));
        let once =
            "Your groups could not be read; the file is left as it is\nNo applications found";
        assert_eq!(ui.announcement(), Some((once, Priority::Assertive)));
    }

    #[test]
    fn a_note_not_yet_spoken_is_said_by_the_panel_laid_out_again() {
        let look = look::look(&Appearance::default());
        let (mut old, panel) = panel(&look, false, (1280.0, 800.0));
        announce_grid(&mut old, 3, true);
        assert!(!unheard(&old), "a count is said again by the grid itself");
        let note = note_text(None, true, false);
        announce_note(&mut old, &note);
        assert!(unheard(&old));
        let (mut ui, _) = laid_again(&look, false, &old, panel.field);
        assert!(!unheard(&ui), "nothing is owed once it was spoken");
        announce_grid(&mut ui, 3, true);
        announce_note(&mut ui, &note);
        let both = "Your groups could not be read; the file is left as it is\nApplications: 3";
        assert_eq!(ui.announcement(), Some((both, Priority::Assertive)));
    }

    #[test]
    fn a_groups_file_that_cannot_be_read_is_said_and_one_that_is_absent_is_not() {
        let file = std::env::temp_dir().join(format!("library-groups-{}", std::process::id()));
        std::fs::write(&file, "not a groups file").expect("a scratch file");
        let (groups, unread) = read_groups(Some(&file));
        std::fs::remove_file(&file).expect("removed");
        assert!(groups.is_empty());
        assert_eq!(
            note_text(None, unread, false),
            "Your groups could not be read; the file is left as it is"
        );
        assert_eq!(note_text(None, read_groups(Some(&file)).1, false), "");
        assert_eq!(
            note_text(Some("It failed"), false, true),
            "It failed\nNo applications found"
        );
    }
}
