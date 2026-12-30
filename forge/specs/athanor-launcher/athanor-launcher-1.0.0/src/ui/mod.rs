//! The launcher's surface (LA5, amended on 2026-12-15), drawn with Athanor's own toolkit: no
//! surface exists while it is hidden. At each Show it opens one overlay layer surface over the
//! whole output, naming no output, so that the compositor puts it on its active one, with the
//! panel of the query, the rows and the preview; a hide closes it. The panel is laid out for
//! the largest output until the compositor configures the surface, and its scale is the
//! largest of the outputs, as the library's. GLib's callbacks only queue a change, which `turn`
//! applies with the shell in hand.

mod actions;
mod look;
mod preview;
mod rows;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use athanor_launcher::keys::{self, Command, Key};
use athanor_launcher::list::{self, Line, RowId};
use athanor_launcher::menu::Choice;
use athanor_launcher::place;
use athanor_launcher::query::Memory;
use athanor_preview::{Card, Preview};
use athanor_sal::driver::{
    Anchor, Application, KeyboardInteractivity, Layer, LayerOptions, OutputInfo, Shell, SurfaceId,
};
use athanor_sal::{Event, Key as SalKey, KeyModifiers, Kind, LayerProbe, Rect, Ui, WidgetId, Wrap};
use athanor_search::apps::Catalog;
use athanor_search::engine::Engine;
use athanor_search::files::Files;
use athanor_search::item::Hit;
use athanor_search::providers;
use athanor_search::windows::WindowEntry;
use athanor_style::appearance::{self, Appearance};
use athanor_sulphur_client::{Client, WindowId};
use gio::glib;
use gio::prelude::*;

use crate::bus;
use crate::i18n::{control_names, is_rtl, tr, tr_with};
use look::Look;
use preview::Icons;

/// The selection settles this long before the preview draws it (LA6), so arrow keys stay
/// fluid. An estimate (open doubt 3).
const PREVIEW_DELAY: Duration = Duration::from_millis(100);
/// The layer shell namespace the compositors and the rig know the launcher by.
const NAMESPACE: &str = "athanor-launcher";
/// The panel's width, as the GTK launcher's.
const WIDTH: f32 = 760.0;
/// The icon theme the rows and the preview draw with.
const ICON_THEME: &str = "Adwaita";

pub struct Options {
    pub usage_path: PathBuf,
    pub given_up: bool,
    /// The rig's captures and launcher_e2e.py: shown at start with this query, as athanor-bar's
    /// ATHANOR_BAR_OPEN opens a popover. The rig has no way to type.
    pub show: Option<String>,
}

/// What GLib's callbacks tell the launcher, applied at the next turn.
enum Change {
    /// `os.athanor.Launcher1.Show`.
    Toggle,
    /// The engine's rows for the query.
    Lines(Vec<Line>),
    /// The preview's card for the selection.
    Card(Card),
    /// The selection settled.
    DrawPreview,
    /// The choices of the selected row, for its menu.
    Menu {
        row: WidgetId,
        hit: Hit,
        choices: Vec<Choice>,
    },
    /// A choice of the menu ran: the menu closes once its copy is served.
    CloseMenu,
    /// A copy that closes the launcher: it hides once the copy is served.
    Hide,
    Appearance(Appearance),
    Apps,
}

type Queue = Rc<RefCell<Vec<Change>>>;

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

/// A Toggle that came while no output was known: the bus name is owned before the compositor
/// announces one, so the Show of a D-Bus activation, or the first Super press after a restart,
/// can come first. It is served at the first output.
#[derive(Default)]
struct Waiting(bool);

impl Waiting {
    /// Whether a Toggle runs now. Without an output it waits, and a second one cancels it, as
    /// the hide after a show would.
    fn toggle(&mut self, has_output: bool) -> bool {
        if !has_output {
            self.0 = !self.0;
        }
        has_output
    }

    /// Whether the launcher shows now for a Toggle that waited.
    fn served(&mut self, has_output: bool) -> bool {
        has_output && std::mem::take(&mut self.0)
    }
}

/// The widgets of the panel shown, and the surface size it was laid out for.
#[derive(Clone, Copy)]
struct Panel {
    island: WidgetId,
    field: WidgetId,
    list: WidgetId,
    /// The preview's column, and the height there is for it.
    pane: (WidgetId, f32),
    size: (f32, f32),
}

/// The open menu of a row.
struct Menu {
    popup: SurfaceId,
    hit: Hit,
    items: Vec<(WidgetId, Choice)>,
}

pub struct Launcher {
    client: Option<Rc<Client>>,
    engine: Engine,
    preview: Rc<Preview>,
    look: Look,
    rtl: bool,
    icons: Icons,
    /// The surface the launcher is shown on.
    shown: Option<SurfaceId>,
    panel: Option<Panel>,
    menu: Option<Menu>,
    lines: Vec<Line>,
    /// The widget of each line, at its index.
    rows: Vec<WidgetId>,
    /// The windows of the last Show, at the index their hits carry.
    windows: Vec<WindowId>,
    memory: Memory,
    queue: Queue,
    preview_timer: Slot,
    /// Bumped by every selection, so a late window capture is dropped.
    selection: Rc<Cell<u64>>,
    /// False after the crash loop gave up: no search provider is called then.
    discover_providers: bool,
    start_query: Option<String>,
    waiting: Waiting,
    /// When the Show being drawn was asked for, logged at its first frame.
    asked: Option<Instant>,
    /// Whether a screen reader follows the selected row: from the first arrow until the query
    /// changes, as an ARIA combobox's active descendant (LA7).
    following: bool,
    /// The person's row is set by the arrows alone, never by the launcher's own choice.
    listed: Listed,
    /// A context singleton: it lives, and keeps its handler, only while held.
    _apps_monitor: gio::AppInfoMonitor,
    /// Asked before the name is taken: `Show` would open nothing on a refused layer.
    probe: LayerProbe,
}

/// The size of `output` in logical pixels.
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

/// The largest scale of an output: the surface's output is the compositor's choice, and an
/// application is not told of it.
fn largest_scale(shell: &Shell) -> u16 {
    shell.outputs().map(scale).max().unwrap_or(1)
}

/// The shown surface: an overlay over the whole output that takes the keyboard.
fn shown() -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Overlay);
    options.namespace = NAMESPACE.to_owned();
    options.anchor = Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT;
    options.keyboard = KeyboardInteractivity::Exclusive;
    options
}

/// The panel's widgets on a surface `size` large, the panel `height` tall at the top margin
/// and centred, with a viewport `scroll` tall onto the rows.
fn skeleton(look: &Look, rtl: bool, size: (f32, f32), height: f32, scroll: f32) -> (Ui, Panel) {
    let mut ui = Ui::new("", look.panel.clone(), rtl);
    (ui.min_width, ui.min_height) = size;
    let side = ((size.0 - WIDTH) / 2.0).max(0.0);
    let top = place::TOP_MARGIN as f32;
    let bottom = (size.1 - top - height).max(0.0);
    let island = ui.island(Ui::ROOT, true, [top, side, bottom, side]);
    ui.set_control_names(control_names());
    let field = ui.field(island, &tr("Search"), "");
    let body = ui.add(island, Kind::Row);
    let viewport = ui.scroll(body, scroll);
    let list = ui.list(viewport, &tr("Results"));
    let pane = ui.add(body, Kind::Column);
    let footer = ui.add(
        island,
        Kind::Label(tr(
            "Enter to open · Ctrl+Enter to show in folder · Ctrl+C to copy · Tab for actions · Esc to close",
        )),
    );
    ui.set_text_style(footer, rows::caption());
    ui.set_wrap(footer, Some(Wrap::default()));
    let panel = Panel {
        island,
        field,
        list,
        pane: (pane, scroll),
        size,
    };
    (ui, panel)
}

/// The panel on a surface `size` large, `height` tall: the viewport takes what the query and
/// the footer leave, as the GTK list's scrolled window expands.
fn panel(look: &Look, rtl: bool, size: (f32, f32), height: f32) -> (Ui, Panel) {
    let (mut probe, parts) = skeleton(look, rtl, size, height, 0.0);
    probe.layout();
    let around = probe.island_fill(parts.island).map_or(0.0, |fill| fill.h);
    skeleton(look, rtl, size, height, (height - around).max(0.0))
}

/// The panel as [`panel`] lays it out, with `text` in the focused query and its selection at
/// the byte offsets `range` of its anchor and focus.
fn query_panel(
    look: &Look,
    rtl: bool,
    size: (f32, f32),
    height: f32,
    text: &str,
    range: (usize, usize),
) -> (Ui, Panel) {
    let (mut ui, panel) = panel(look, rtl, size, height);
    ui.set_field_text(panel.field, text);
    ui.set_focus(Some(panel.field));
    ui.set_field_range(panel.field, range);
    (ui, panel)
}

/// The query's text and range as they are, for the panel laid out again: a rebuild keeps both.
/// While an input method composes there is no range, and the caret goes to the start.
fn kept_query(ui: &Ui, field: WidgetId) -> (String, (usize, usize)) {
    let text = ui.field_text(field).unwrap_or_default();
    let range = ui.field_range(field).unwrap_or_default();
    (text, range)
}

/// The range of a query selected whole, as the one kept from the last Show is: typing
/// replaces it.
fn whole(text: &str) -> (usize, usize) {
    (0, text.len())
}

/// Sets `query` as the field's text and returns what the field kept, which is what is
/// searched: the field drops what a typed query cannot hold, so the search agrees with it.
fn put_query(ui: &mut Ui, field: WidgetId, query: &str) -> String {
    ui.set_field_text(field, query);
    ui.field_text(field).unwrap_or_default()
}

/// What the rows on screen answer, and the row the person moved to among them.
#[derive(Default)]
struct Listed {
    query: String,
    moved: Option<RowId>,
    /// Each row's identity, `None` for one that cannot be selected.
    rows: Vec<Option<RowId>>,
}

/// How far the list is scrolled.
fn offset(ui: &Ui, list: WidgetId) -> Option<(Rect, f32)> {
    let viewport = ui.widget(ui.widget(list).parent?);
    match viewport.kind {
        Kind::Scroll { offset, .. } => Some((viewport.rect, offset)),
        _ => None,
    }
}

/// The list's offset when the person scrolled its selected row out of sight.
fn scrolled_away(ui: &Ui, list: WidgetId) -> Option<f32> {
    let (view, offset) = offset(ui, list)?;
    let row = ui.widget(ui.selected(list)?).rect;
    (row.y >= view.bottom() || row.bottom() <= view.y).then_some(offset)
}

fn scroll_to(ui: &mut Ui, list: WidgetId, to: f32) {
    if let Some((view, at)) = offset(ui, list) {
        ui.pointer_axis(view.x + view.w / 2.0, view.y + view.h / 2.0, to - at);
    }
}

/// Replaces the rows of the panel's list with `lines`. The row the person moved to stays
/// selected while an answer to the same query still has it; otherwise the selection is the
/// first row, the best answer. While the query is the same, the list keeps its offset,
/// clamped, when the rows are the same; when they changed it keeps it only if the person had
/// scrolled the selection out of sight, and otherwise shows the selection. `old` is the panel
/// this one is laid out in place of, whose list is the one the person scrolled.
fn put_rows(
    ui: &mut Ui,
    panel: Panel,
    icons: &mut Icons,
    scale: u16,
    lines: &[Line],
    listed: &mut Listed,
    old: Option<(&Ui, Panel)>,
) -> Vec<WidgetId> {
    let list = panel.list;
    let query = ui.field_text(panel.field).unwrap_or_default();
    let same = listed.query == query;
    if !same {
        *listed = Listed {
            query,
            ..Listed::default()
        };
    }
    let ids: Vec<Option<RowId>> = lines.iter().map(Line::id).collect();
    let unchanged = listed.rows == ids;
    listed.rows = ids;
    // Read before the rows leave.
    let (from, was) = old.map_or((&*ui, list), |(old, was)| (old, was.list));
    let kept = if unchanged {
        offset(from, was).map(|(_, at)| at)
    } else {
        scrolled_away(from, was)
    };
    ui.remove_children(list);
    let rows: Vec<WidgetId> = lines
        .iter()
        .map(|line| rows::row(ui, list, icons, scale, line))
        .collect();
    ui.layout();
    if !lines.iter().any(|line| line.id() == listed.moved) {
        listed.moved = None;
    }
    let id = listed.moved.as_ref();
    if let Some(row) = list::reselect(lines, id).and_then(|index| rows.get(index)) {
        ui.select_row(*row);
    }
    if let Some(offset) = kept.filter(|_| same) {
        scroll_to(ui, list, offset);
    }
    rows
}

/// Tab asks for the menu of the selected result: its row stays chosen, so a late answer that
/// closes the menu cannot hand the next Enter to another result.
fn tab_row(
    ui: &Ui,
    list: WidgetId,
    rows: &[WidgetId],
    lines: &[Line],
    listed: &mut Listed,
) -> Option<(WidgetId, Hit)> {
    let row = ui.selected(list)?;
    let line = lines.get(rows.iter().position(|id| *id == row)?)?;
    let hit = line.hit()?.clone();
    listed.moved = line.id();
    Some((row, hit))
}

/// An arrow moves the selection to `row`, the line `id`; the row is chosen only when the
/// selection really moved. Whether it did.
fn arrow_to(ui: &mut Ui, row: WidgetId, id: Option<RowId>, listed: &mut Listed) -> bool {
    let moved = ui.select_row(row).is_some();
    if moved {
        listed.moved = id;
    }
    moved
}

/// What a turn opens once an output is known.
#[derive(Debug, PartialEq)]
enum Opening {
    /// A Toggle that waited for the first output.
    Show,
    /// The start switch's query, which shows the launcher too, a Toggle that waited with it.
    Query(String),
}

fn opening(
    waiting: &mut Waiting,
    start_query: &mut Option<String>,
    has_output: bool,
) -> Option<Opening> {
    if !has_output {
        return None;
    }
    let waited = waiting.served(true);
    match start_query.take() {
        Some(query) => Some(Opening::Query(query)),
        None => waited.then_some(Opening::Show),
    }
}

/// What the launcher reads of a key of the toolkit's.
fn key(key: &SalKey) -> Key {
    match key {
        SalKey::Escape => Key::Escape,
        SalKey::Enter => Key::Enter,
        SalKey::Tab | SalKey::BackTab => Key::Tab,
        SalKey::Up => Key::Up,
        SalKey::Down => Key::Down,
        SalKey::PageUp => Key::PageUp,
        SalKey::PageDown => Key::PageDown,
        // Ctrl+C comes as the toolkit's copy.
        SalKey::Copy => Key::C,
        _ => Key::Other,
    }
}

impl Launcher {
    pub fn new(options: Options, client: Option<Client>) -> Launcher {
        let queue: Queue = Rc::default();
        // Search providers are discovered at each Show, not here.
        let files = if options.given_up {
            None
        } else {
            Some(Files::new())
        };
        let lines = queue.clone();
        let engine = Engine::new(options.usage_path, files, Vec::new(), move |rows| {
            lines.borrow_mut().push(Change::Lines(list::lines(rows)));
        });
        engine.set_catalog(Catalog::read(athanor_sulphur_client::SETTINGS_PAGE_PREFIX));
        let cards = queue.clone();
        let preview = Preview::new(move |card| cards.borrow_mut().push(Change::Card(card.clone())));
        let watched = queue.clone();
        appearance::watch(move |current| watched.borrow_mut().push(Change::Appearance(current)));
        let apps_monitor = gio::AppInfoMonitor::get();
        let watched = queue.clone();
        apps_monitor.connect_changed(move |_| watched.borrow_mut().push(Change::Apps));
        let toggles = queue.clone();
        let probe = LayerProbe::new(Layer::Overlay, "athanor-launcher-probe", move || {
            bus::own(
                move || toggles.borrow_mut().push(Change::Toggle),
                || {
                    if let Err(err) = athanor_unit::notify::notify_ready() {
                        tracing::warn!(error = %err, "cannot tell systemd the launcher is ready");
                    }
                },
            );
        });
        let look = look::look(&Appearance::read());
        Launcher {
            client: client.map(Rc::new),
            engine,
            preview,
            icons: Icons::new(ICON_THEME, look.panel.text),
            look,
            rtl: is_rtl(),
            shown: None,
            panel: None,
            menu: None,
            lines: Vec::new(),
            rows: Vec::new(),
            windows: Vec::new(),
            memory: Memory::default(),
            queue,
            preview_timer: Slot::default(),
            selection: Rc::new(Cell::new(0)),
            discover_providers: !options.given_up,
            start_query: options.show.filter(|query| !query.is_empty()),
            waiting: Waiting::default(),
            asked: None,
            following: false,
            listed: Listed::default(),
            _apps_monitor: apps_monitor,
            probe,
        }
    }

    fn toggle(&mut self, shell: &mut Shell) {
        if self.shown.is_some() {
            self.hide(shell);
        } else {
            self.show(shell);
        }
    }

    fn show(&mut self, shell: &mut Shell) {
        let asked = Instant::now();
        let windows = self
            .client
            .as_ref()
            .map(|client| client.windows())
            .unwrap_or_default();
        // The largest output, until the compositor configures the surface.
        let guess = shell.outputs().map(logical_size).fold((1.0, 1.0), |a, b| {
            if b.0 * b.1 > a.0 * a.1 {
                b
            } else {
                a
            }
        });
        self.windows = windows.iter().map(|window| window.id).collect();
        self.engine.set_windows(
            windows
                .iter()
                .enumerate()
                .map(|(index, window)| {
                    let info = gio_unix::DesktopAppInfo::new(&format!("{}.desktop", window.app_id));
                    WindowEntry {
                        index,
                        title: window.title.clone(),
                        app_id: window.app_id.clone(),
                        app_name: info.as_ref().map(|info| info.name().to_string()),
                        icon: info.and_then(|info| info.icon()),
                    }
                })
                .collect(),
        );
        self.engine.reload_usage();
        // A few small files: an application installed or removed since the last Show adds or
        // drops its provider without a restart.
        if self.discover_providers {
            self.engine
                .set_providers(providers::discover(&providers::dirs()));
        }
        self.preview.set_scale(f64::from(largest_scale(shell)));
        // The query kept from the last Show is selected, so typing replaces it.
        let text = self.memory.shown(asked).unwrap_or_default();
        // `build` replaces this bare surface's content at once.
        let ui = Ui::new("", self.look.panel.clone(), self.rtl);
        let surface = match shell.open_layer(ui, shown(), None) {
            Ok(surface) => surface,
            Err(err) => {
                tracing::error!(error = %err, "cannot show the launcher's surface");
                return;
            }
        };
        self.shown = Some(surface);
        self.build(shell, surface, &text, whole(&text), guess);
        // The frame that shows it is timed, as GTK's first frame-clock tick after present.
        shell.report_next_frame(surface);
        if !text.is_empty() {
            self.engine.query(&text);
        }
        self.asked = Some(asked);
    }

    /// Lays the panel out on `surface`, `size` large, with `text` in the query and its
    /// selection at the byte offsets `range`, and the rows and the card of now. The selection
    /// and the list's offset carry over from the panel replaced as [`put_rows`] says: with the
    /// same query and rows the offset is kept, even if a smaller list then hides the selection.
    fn build(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        text: &str,
        range: (usize, usize),
        size: (f32, f32),
    ) {
        // The surface's height stands for the output's: the bar's exclusive zone is all
        // that sets them apart, and the panel is at most `place::MAX_HEIGHT` tall.
        let (height, scale) = (
            place::panel_height(size.1 as i32) as f32,
            largest_scale(shell),
        );
        // The menu is a popup of a row about to be replaced.
        self.close_menu(shell);
        let (mut ui, panel) = query_panel(&self.look, self.rtl, size, height, text, range);
        if self.following {
            ui.set_active_descendant(panel.field, Some(panel.list));
        }
        let old = self.panel.and_then(|was| Some((shell.ui(surface)?, was)));
        self.rows = put_rows(
            &mut ui,
            panel,
            &mut self.icons,
            scale,
            &self.lines,
            &mut self.listed,
            old,
        );
        preview::draw(
            &mut ui,
            panel.pane,
            &self.preview.card(),
            &mut self.icons,
            scale,
        );
        ui.layout();
        let Some(current) = shell.ui_mut(surface) else {
            return;
        };
        *current = ui;
        self.panel = Some(panel);
    }

    pub(super) fn hide(&mut self, shell: &mut Shell) {
        let Some(surface) = self.shown else { return };
        let text = self
            .panel
            .and_then(|panel| shell.ui(surface).and_then(|ui| ui.field_text(panel.field)))
            .unwrap_or_default();
        self.memory.hidden(&text, Instant::now());
        self.forget_shown(shell);
        shell.close(surface);
    }

    /// Everything a hide undoes but the surface itself: the menu, the query (an empty query
    /// cancels every source still running, LA4) and the preview.
    fn forget_shown(&mut self, shell: &mut Shell) {
        self.close_menu(shell);
        self.shown = None;
        self.panel = None;
        self.asked = None;
        self.following = false;
        self.listed = Listed::default();
        self.rows.clear();
        self.preview_timer.cancel();
        self.engine.query("");
        self.preview.clear();
    }

    fn focus_query(&self, shell: &mut Shell) {
        if let (Some(surface), Some(panel)) = (self.shown, self.panel) {
            if let Some(ui) = shell.ui_mut(surface) {
                ui.set_focus(Some(panel.field));
            }
        }
    }

    fn fill(&mut self, shell: &mut Shell, lines: Vec<Line>) {
        // The menu is a popup of a row about to be removed.
        self.close_menu(shell);
        self.lines = lines;
        let (Some(surface), Some(panel)) = (self.shown, self.panel) else {
            return;
        };
        let scale = largest_scale(shell);
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        self.rows = put_rows(
            ui,
            panel,
            &mut self.icons,
            scale,
            &self.lines,
            &mut self.listed,
            None,
        );
        if ui
            .field_text(panel.field)
            .is_some_and(|text| !text.is_empty())
        {
            let count = self
                .lines
                .iter()
                .filter(|line| line.hit().is_some())
                .count();
            ui.announce(
                &tr_with("Results: {count}", "count", &count.to_string()),
                athanor_sal::Priority::Polite,
            );
        }
        // The rows were replaced: the selected one is drawn again, or the pane emptied.
        self.schedule_preview();
    }

    fn selected_index(&self, shell: &Shell) -> Option<usize> {
        let (surface, panel) = (self.shown?, self.panel?);
        let row = shell.ui(surface)?.selected(panel.list)?;
        self.rows.iter().position(|id| *id == row)
    }

    fn selected_row(&self, shell: &Shell) -> Option<WidgetId> {
        self.selected_index(shell)
            .and_then(|index| self.rows.get(index).copied())
    }

    fn selected_hit(&self, shell: &Shell) -> Option<Hit> {
        self.selected_index(shell)
            .and_then(|index| self.lines.get(index)?.hit().cloned())
    }

    fn step(&mut self, shell: &mut Shell, delta: i32) {
        let Some(target) = list::step(&self.lines, self.selected_index(shell), delta) else {
            return;
        };
        let (Some(surface), Some(panel), Some(row)) =
            (self.shown, self.panel, self.rows.get(target).copied())
        else {
            return;
        };
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        // The query keeps the focus, and a screen reader follows the row the arrows choose
        // until the query changes (doc_launcher.md item 12, LA7); the list scrolls it into view.
        if !self.following {
            self.following = true;
            ui.set_active_descendant(panel.field, Some(panel.list));
        }
        let id = self.lines.get(target).and_then(Line::id);
        if arrow_to(ui, row, id, &mut self.listed) {
            // The menu belongs to the row it opened on: Enter must never run its choice for
            // another.
            self.close_menu(shell);
            self.schedule_preview();
        }
    }

    fn draw_card(&mut self, shell: &mut Shell, card: &Card) {
        let (Some(surface), Some(panel)) = (self.shown, self.panel) else {
            return;
        };
        let scale = largest_scale(shell);
        if let Some(ui) = shell.ui_mut(surface) {
            preview::draw(ui, panel.pane, card, &mut self.icons, scale);
            ui.layout();
        }
    }

    /// The compositor configured the surface to another size than the panel was laid out for:
    /// the panel is laid out again, centred on it.
    fn follow_size(&mut self, shell: &mut Shell) {
        let (Some(surface), Some(panel)) = (self.shown, self.panel) else {
            return;
        };
        let Some(ui) = shell.ui(surface) else { return };
        let size = (ui.min_width, ui.min_height);
        if size == panel.size {
            return;
        }
        self.rebuild(shell, surface, panel, size);
    }

    /// Lays the shown panel out again at `size`, with its query where it was: its caret and
    /// its selection stay, so typing goes on as before. In a session the surface's first
    /// configure is smaller than the output, by the bar's exclusive zone, and comes after the
    /// Show.
    fn rebuild(&mut self, shell: &mut Shell, surface: SurfaceId, panel: Panel, size: (f32, f32)) {
        let Some(ui) = shell.ui(surface) else { return };
        let (text, range) = kept_query(ui, panel.field);
        self.build(shell, surface, &text, range, size);
    }

    fn apply(&mut self, shell: &mut Shell, change: Change) {
        match change {
            Change::Toggle => {
                if self.waiting.toggle(shell.outputs().next().is_some()) {
                    self.toggle(shell);
                }
            }
            Change::Lines(lines) => self.fill(shell, lines),
            Change::Card(card) => self.draw_card(shell, &card),
            Change::DrawPreview => self.draw_preview(shell),
            Change::Menu { row, hit, choices } => self.show_menu(shell, row, hit, choices),
            Change::CloseMenu => self.close_menu(shell),
            Change::Hide => self.hide(shell),
            Change::Appearance(current) => {
                self.look = look::look(&current);
                self.icons.reset(self.look.panel.text);
                if let (Some(surface), Some(panel)) = (self.shown, self.panel) {
                    self.rebuild(shell, surface, panel, panel.size);
                }
            }
            Change::Apps => {
                self.engine
                    .set_catalog(Catalog::read(athanor_sulphur_client::SETTINGS_PAGE_PREFIX));
                self.icons.reset(self.look.panel.text);
            }
        }
    }
}

impl Application for Launcher {
    /// No surface per output: the surface opens at Show (LA5, amended on 2026-12-15).
    fn output(&mut self, _output: &OutputInfo) -> Option<(Ui, LayerOptions)> {
        None
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if let Some(menu) = self.menu.as_ref().filter(|menu| menu.popup == surface) {
            if let Event::Clicked(item) = event {
                let picked = menu
                    .items
                    .iter()
                    .find(|(id, _)| *id == item)
                    .map(|(_, choice)| choice.clone());
                if let Some(choice) = picked {
                    let hit = menu.hit.clone();
                    // Closed at the turn, once a copy of the choice's is served.
                    self.queue.borrow_mut().push(Change::CloseMenu);
                    self.run(shell, surface, hit, choice);
                }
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
                // A screen reader is back on the query the user types (LA7).
                if self.following {
                    self.following = false;
                    if let Some(ui) = shell.ui_mut(surface) {
                        ui.set_active_descendant(field, None);
                    }
                }
                let text = shell
                    .ui(surface)
                    .and_then(|ui| ui.field_text(field))
                    .unwrap_or_default();
                self.engine.query(&text);
            }
            // A click on a row opens it, as the GTK list activates on a single click.
            Event::Selected(row) => {
                let hit = self
                    .rows
                    .iter()
                    .position(|id| *id == row)
                    .and_then(|index| self.lines.get(index)?.hit().cloned());
                if let Some(hit) = hit {
                    self.run(shell, surface, hit, Choice::Open);
                }
            }
            _ => {}
        }
    }

    /// A press beside the panel hides the launcher (LA5).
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
        pressed: &SalKey,
        modifiers: KeyModifiers,
    ) -> bool {
        if self.menu.as_ref().is_some_and(|menu| menu.popup == surface) {
            // The menu moves and runs by itself; Tab closes it, as in the GTK launcher.
            if keys::command(key(pressed), modifiers.ctrl, false, true) == Command::MenuClose {
                self.close_menu(shell);
                return true;
            }
            return false;
        }
        let (Some(shown), Some(panel)) = (self.shown, self.panel) else {
            return false;
        };
        if surface != shown {
            return false;
        }
        let selection = shell
            .ui(surface)
            .and_then(|ui| ui.field_selection(panel.field))
            .is_some_and(|text| !text.is_empty());
        match keys::command(key(pressed), modifiers.ctrl, selection, false) {
            Command::Pass | Command::MenuMove(_) | Command::MenuRun | Command::MenuClose => false,
            Command::Hide => {
                self.hide(shell);
                true
            }
            Command::Move(delta) => {
                self.step(shell, delta);
                true
            }
            Command::Menu => {
                self.open_menu(shell);
                true
            }
            Command::Run(choice) => {
                if let Some(hit) = self.selected_hit(shell) {
                    self.run(shell, surface, hit, choice);
                }
                true
            }
        }
    }

    fn turn(&mut self, shell: &mut Shell) {
        // The client reads its own connection: once it stops, the window list freezes and no
        // launch can go through the security context. End, so that systemd restarts it.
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
        // A menu closed by Escape, a press outside it or the compositor: the query takes the
        // focus back from the row.
        if self.menu.is_some() && shell.popup_parent().is_none() {
            self.menu = None;
            self.focus_query(shell);
        }
        let has_output = shell.outputs().next().is_some();
        match opening(&mut self.waiting, &mut self.start_query, has_output) {
            Some(Opening::Show) => self.show(shell),
            Some(Opening::Query(query)) => {
                self.show(shell);
                if let (Some(surface), Some(panel)) = (self.shown, self.panel) {
                    if let Some(ui) = shell.ui_mut(surface) {
                        let text = put_query(ui, panel.field, &query);
                        self.engine.query(&text);
                    }
                }
            }
            None => {}
        }
        // A change may queue another, as the preview's card after a selection: the queue is
        // emptied before the frame is drawn.
        loop {
            let changes = std::mem::take(&mut *self.queue.borrow_mut());
            if changes.is_empty() {
                break;
            }
            for change in changes {
                self.apply(shell, change);
            }
        }
        self.follow_size(shell);
    }

    /// §5 item 1: from the Show call to the panel's first frame.
    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.probe.drawn(shell, surface);
        if self.shown == Some(surface) {
            if let Some(asked) = self.asked.take() {
                tracing::info!(
                    ms = u64::try_from(asked.elapsed().as_millis()).unwrap_or(u64::MAX),
                    "shown"
                );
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
    use athanor_search::item::{Action, Group, Hit};
    use athanor_search::rank::Tier;

    fn line(group: Group, key: &str) -> Line {
        Line::Hit(Hit {
            group,
            key: key.to_owned(),
            title: key.to_owned(),
            subtitle: String::new(),
            icon: None,
            tier: Tier::Prefix,
            score: 0,
            learned: false,
            action: Action::Copy {
                text: key.to_owned(),
            },
        })
    }

    /// The list of a launcher as answers reach it, and the row it highlights.
    struct Answers {
        ui: Ui,
        panel: Panel,
        icons: Icons,
        lines: Vec<Line>,
        rows: Vec<WidgetId>,
        listed: Listed,
    }

    impl Answers {
        fn new() -> Answers {
            let look = look::look(&Appearance::default());
            let (ui, panel) = panel(&look, false, (1280.0, 800.0), 500.0);
            let icons = Icons::new(ICON_THEME, look.panel.text);
            let (lines, rows) = (Vec::new(), Vec::new());
            Answers {
                ui,
                panel,
                icons,
                lines,
                rows,
                listed: Listed::default(),
            }
        }

        /// As the arrows do.
        fn step(&mut self, delta: i32) {
            let row = self.ui.selected(self.panel.list);
            let at = self.rows.iter().position(|id| Some(*id) == row);
            let to = list::step(&self.lines, at, delta).expect("a row to move to");
            let id = self.lines[to].id();
            arrow_to(&mut self.ui, self.rows[to], id, &mut self.listed);
        }

        fn answer(&mut self, lines: &[Line]) -> &str {
            self.lines = lines.to_vec();
            self.rows = put_rows(
                &mut self.ui,
                self.panel,
                &mut self.icons,
                1,
                lines,
                &mut self.listed,
                None,
            );
            let row = self
                .ui
                .selected(self.panel.list)
                .expect("a row is highlighted");
            let at = self
                .rows
                .iter()
                .position(|id| *id == row)
                .expect("a row of this answer");
            name(&self.lines[at])
        }
    }

    /// The results and the preview keep their places, whatever the longest word they show and with
    /// large text.
    #[test]
    fn one_long_word_leaves_the_results_and_the_preview_their_places() {
        let places = |header: &str, row: &str, card: &Card| {
            let mut launcher = Answers::new();
            launcher.ui.theme.font_size = 22.0;
            let mut hit = line(Group::Files, row);
            if let Line::Hit(hit) = &mut hit {
                hit.subtitle = row.to_owned();
            }
            let header = Line::Header {
                group: Group::Providers,
                title: header.to_owned(),
            };
            launcher.answer(&[header, hit]);
            let (ui, panel) = (&mut launcher.ui, launcher.panel);
            preview::draw(ui, panel.pane, card, &mut launcher.icons, 1);
            let width = ui.layout().0;
            let (list, pane) = (ui.widget(panel.list).rect, ui.widget(panel.pane.0).rect);
            (width, (list.x, list.w), (pane.x, pane.w))
        };
        let card = |title: &str, body: &str, facts: &str| Card {
            title: title.into(),
            body: body.into(),
            facts: facts.into(),
            ..Card::default()
        };
        let short = places("Web", "a.txt", &card("a.txt", "text", "2 KB"));
        assert_eq!(short.0, 1280.0);
        for word in [
            "W".repeat(1000),
            "report_of_the_year_".repeat(12),
            "مستخدم".repeat(60),
        ] {
            let text = card("", "text", "");
            assert_eq!(places("Web", "a", &card(&word, "", "")), short, "a title");
            assert_eq!(places("Web", "a", &card("", &word, "")), short, "a body");
            assert_eq!(places("Web", "a", &card("", "", &word)), short, "the facts");
            assert_eq!(places("Web", &word, &text), short, "a row");
            assert_eq!(places(&word, "a", &text), short, "a heading");
        }
    }

    /// The panel keeps its height, and so its footer its place, whatever the preview's texts say.
    #[test]
    fn a_long_text_in_the_preview_leaves_the_footer_its_place() {
        let mut pushed = Vec::new();
        let texts = [
            "a".to_owned(),
            "W".repeat(2048),
            "a few words ".repeat(170),
            "line\n".repeat(400),
            "a file مستخدم 漢字 \u{1F468} ".repeat(110),
        ];
        for (font, output) in [
            (15.0, 800),
            (15.0, 533),
            (22.0, 800),
            (22.0, 533),
            (32.0, 533),
        ] {
            for (text, picture) in texts.iter().flat_map(|t| [(t, false), (t, true)]) {
                let mut look = look::look(&Appearance::default());
                look.panel.font_size = font;
                let height = place::panel_height(output) as f32;
                let (mut ui, panel) = panel(&look, false, (1280.0, output as f32), height);
                let part = |chars| text.chars().take(chars).collect::<String>();
                let card = Card {
                    picture: picture.then(|| {
                        Rc::new(athanor_preview::Picture {
                            width: 1,
                            height: 1,
                            rgba: glib::Bytes::from_static(&[0; 4]),
                        })
                    }),
                    icon: Some(gio::ThemedIcon::new("text-x-generic").upcast()),
                    title: part(256).replace('\n', " "),
                    // As athanor-preview's cards: a picture stands in place of the content.
                    body: part(if picture { 0 } else { 2048 }),
                    facts: part(256).replace('\n', " "),
                };
                let mut icons = Icons::new(ICON_THEME, look.panel.text);
                preview::draw(&mut ui, panel.pane, &card, &mut icons, 1);
                ui.layout();
                let tall = ui.island_fill(panel.island).map_or(0.0, |fill| fill.h);
                if tall > height + 0.5 {
                    let start = text.chars().take(6).collect::<String>();
                    pushed.push((font, height, picture, start, tall));
                }
            }
        }
        assert!(pushed.is_empty(), "{pushed:#?}");
    }

    /// The texts of the labels and the headings under `id`, which assistive technologies read.
    fn texts(ui: &Ui, id: WidgetId) -> Vec<String> {
        let widget = ui.widget(id);
        let own = match &widget.kind {
            Kind::Label(text) | Kind::ListHeading(text) => Some(text.clone()),
            _ => None,
        };
        let below = widget.children.iter().flat_map(|&child| texts(ui, child));
        own.into_iter().chain(below).collect()
    }

    /// A long word breaks where it is drawn, and the text a screen reader, a braille display or a
    /// copy takes holds nothing the source did not.
    #[test]
    fn a_long_word_is_exposed_as_its_source_gave_it() {
        let word = "report_of_the_year_".repeat(12);
        let mut launcher = Answers::new();
        let mut hit = line(Group::Files, &word);
        if let Line::Hit(hit) = &mut hit {
            hit.subtitle = word.clone();
        }
        let header = Line::Header {
            group: Group::Providers,
            title: word.clone(),
        };
        launcher.answer(&[header, hit]);
        let (ui, panel) = (&mut launcher.ui, launcher.panel);
        let card = Card {
            title: word.clone(),
            body: word.clone(),
            facts: word.clone(),
            ..Card::default()
        };
        preview::draw(ui, panel.pane, &card, &mut launcher.icons, 1);
        ui.layout();
        assert_eq!(texts(ui, panel.list), vec![word.clone(); 3]);
        assert_eq!(texts(ui, panel.pane.0), vec![word; 3]);
    }

    /// The key a test's row was made with.
    fn name(line: &Line) -> &str {
        &line.hit().expect("a selectable row").key
    }

    #[test]
    fn the_row_the_launcher_chose_follows_the_best_answer() {
        let web = line(Group::Web, "web");
        for (first, better) in [
            (web.clone(), line(Group::Files, "file:///report.pdf")),
            (web.clone(), line(Group::Calc, "4")),
            (
                line(Group::Apps, "app:calc"),
                line(Group::Apps, "app:console"),
            ),
        ] {
            let mut launcher = Answers::new();
            let old = name(&first).to_owned();
            assert_eq!(launcher.answer(std::slice::from_ref(&first)), old);
            let best = name(&better).to_owned();
            assert_eq!(launcher.answer(&[better, first]), best);
        }
    }

    #[test]
    fn a_late_answer_keeps_the_list_where_the_person_scrolled_it() {
        let lines: Vec<Line> = (0..40)
            .map(|n| line(Group::Apps, &format!("app:{n}")))
            .collect();
        let mut launcher = Answers::new();
        launcher.answer(&lines[..39]);
        let (view, _) = offset(&launcher.ui, launcher.panel.list).expect("a scrolled list");
        scroll_to(&mut launcher.ui, launcher.panel.list, view.h * 2.0);
        let scrolled = offset(&launcher.ui, launcher.panel.list).map(|(_, at)| at);
        assert!(scrolled > Some(0.0), "{scrolled:?}");
        launcher.answer(&lines);
        assert_eq!(
            offset(&launcher.ui, launcher.panel.list).map(|(_, at)| at),
            scrolled
        );

        // Another query starts at its best answer.
        put_query(&mut launcher.ui, launcher.panel.field, "a");
        launcher.answer(&lines);
        assert_eq!(
            offset(&launcher.ui, launcher.panel.list).map(|(_, at)| at),
            Some(0.0)
        );
    }

    #[test]
    fn a_late_answer_keeps_the_row_whose_menu_tab_asked_for() {
        let web = line(Group::Web, "web");
        let mut launcher = Answers::new();
        launcher.answer(std::slice::from_ref(&web));
        let asked = tab_row(
            &launcher.ui,
            launcher.panel.list,
            &launcher.rows,
            &launcher.lines,
            &mut launcher.listed,
        );
        assert!(asked.is_some(), "a menu to ask for");
        let late = line(Group::Files, "file:///late");
        assert_eq!(launcher.answer(&[late, web]), "web");
    }

    #[test]
    fn an_arrow_that_moves_nothing_leaves_the_choice_to_the_best_answer() {
        let web = line(Group::Web, "web");
        let mut launcher = Answers::new();
        launcher.answer(std::slice::from_ref(&web));
        launcher.step(1);
        let late = line(Group::Files, "file:///late");
        assert_eq!(launcher.answer(&[late, web]), "file:///late");
    }

    #[test]
    fn a_panel_laid_out_again_keeps_the_list_where_the_person_scrolled_it() {
        let lines: Vec<Line> = (0..40)
            .map(|n| line(Group::Apps, &format!("app:{n}")))
            .collect();
        let mut launcher = Answers::new();
        launcher.answer(&lines);
        let (view, _) = offset(&launcher.ui, launcher.panel.list).expect("a scrolled list");
        scroll_to(&mut launcher.ui, launcher.panel.list, view.h * 2.0);
        let scrolled = offset(&launcher.ui, launcher.panel.list).map(|(_, at)| at);
        assert!(scrolled > Some(0.0), "{scrolled:?}");
        let look = look::look(&Appearance::default());
        let (mut ui, again) = panel(&look, false, (1280.0, 800.0), 500.0);
        let old = Some((&launcher.ui, launcher.panel));
        let (icons, listed) = (&mut launcher.icons, &mut launcher.listed);
        put_rows(&mut ui, again, icons, 1, &lines, listed, old);
        assert_eq!(offset(&ui, again.list).map(|(_, at)| at), scrolled);
    }

    #[test]
    fn the_same_rows_again_keep_the_list_scrolled_by_a_little() {
        let lines: Vec<Line> = (0..40)
            .map(|n| line(Group::Apps, &format!("app:{n}")))
            .collect();
        let mut launcher = Answers::new();
        launcher.answer(&lines);
        // The selected row is partly out of view, as after a touch of the wheel.
        scroll_to(&mut launcher.ui, launcher.panel.list, 10.0);
        let at = |ui: &Ui, list| offset(ui, list).map(|(_, at)| at);
        assert_eq!(at(&launcher.ui, launcher.panel.list), Some(10.0));
        launcher.answer(&lines);
        assert_eq!(at(&launcher.ui, launcher.panel.list), Some(10.0));

        let look = look::look(&Appearance::default());
        let (mut ui, again) = panel(&look, false, (1280.0, 800.0), 500.0);
        let old = Some((&launcher.ui, launcher.panel));
        let (icons, listed) = (&mut launcher.icons, &mut launcher.listed);
        put_rows(&mut ui, again, icons, 1, &lines, listed, old);
        assert_eq!(at(&ui, again.list), Some(10.0));
    }

    #[test]
    fn an_edited_query_forgets_the_row_the_person_moved_to() {
        let (first, second) = (line(Group::Apps, "app:a"), line(Group::Apps, "app:b"));
        let mut launcher = Answers::new();
        put_query(&mut launcher.ui, launcher.panel.field, "c");
        launcher.answer(&[first.clone(), second.clone()]);
        launcher.step(1);
        put_query(&mut launcher.ui, launcher.panel.field, "co");
        assert_eq!(launcher.answer(&[first, second]), "app:a");
    }

    #[test]
    fn a_row_the_person_moved_to_is_kept_while_the_query_has_it() {
        let (first, second) = (line(Group::Apps, "app:a"), line(Group::Apps, "app:b"));
        let late = line(Group::Files, "file:///late");
        let mut launcher = Answers::new();
        launcher.answer(&[first.clone(), second.clone()]);
        launcher.step(1);
        assert_eq!(
            launcher.answer(&[late.clone(), first.clone(), second]),
            "app:b"
        );
        // Gone from the answer: the best one again, also once it is back.
        assert_eq!(launcher.answer(&[late, first.clone()]), "file:///late");
        assert_eq!(
            launcher.answer(&[first, line(Group::Apps, "app:b")]),
            "app:a"
        );
    }

    /// A row whose usage key names more than it: every window of one application has one key,
    /// and provider rows have none.
    fn row(group: Group, key: &str, action: Action) -> Line {
        let Line::Hit(mut hit) = line(group, key) else {
            unreachable!()
        };
        hit.action = action;
        Line::Hit(hit)
    }

    fn window(index: usize) -> Line {
        row(Group::Windows, "window:term", Action::Window { index })
    }

    fn chosen(launcher: &Answers) -> Action {
        let at = launcher.ui.selected(launcher.panel.list);
        let at = launcher.rows.iter().position(|id| Some(*id) == at);
        let line = &launcher.lines[at.expect("a row is highlighted")];
        line.hit().expect("a selectable row").action.clone()
    }

    #[test]
    fn a_late_answer_keeps_the_window_the_person_moved_to() {
        let late = line(Group::Files, "file:///late");
        for after in [
            [late.clone(), window(0), window(1)],
            [window(0), window(1), late],
        ] {
            let mut launcher = Answers::new();
            launcher.answer(&[window(0), window(1)]);
            launcher.step(1);
            launcher.answer(&after);
            assert_eq!(chosen(&launcher), Action::Window { index: 1 });
        }
    }

    #[test]
    fn a_panel_laid_out_again_keeps_the_window_the_person_moved_to() {
        let lines = [window(0), window(1)];
        let mut launcher = Answers::new();
        launcher.answer(&lines);
        launcher.step(1);
        let look = look::look(&Appearance::default());
        let (mut ui, again) = panel(&look, false, (1280.0, 800.0), 500.0);
        let old = Some((&launcher.ui, launcher.panel));
        let (icons, listed) = (&mut launcher.icons, &mut launcher.listed);
        launcher.rows = put_rows(&mut ui, again, icons, 1, &lines, listed, old);
        (launcher.ui, launcher.panel) = (ui, again);
        assert_eq!(chosen(&launcher), Action::Window { index: 1 });
    }

    #[test]
    fn a_window_gone_from_the_answer_hands_the_selection_to_the_best_one() {
        let late = line(Group::Files, "file:///late");
        let mut launcher = Answers::new();
        launcher.answer(&[window(0), window(1)]);
        launcher.step(1);
        assert_eq!(launcher.answer(&[late, window(0)]), "file:///late");
    }

    #[test]
    fn a_late_answer_keeps_the_provider_row_among_equal_titles() {
        let provider = |result: &str| {
            let action = Action::Provider {
                bus_name: "org.example.Notes".into(),
                object_path: "/search".into(),
                result_id: result.into(),
                terms: vec!["a".into()],
            };
            row(Group::Providers, "", action)
        };
        let mut launcher = Answers::new();
        launcher.answer(&[provider("1"), provider("2")]);
        launcher.step(1);
        launcher.answer(&[
            line(Group::Files, "file:///late"),
            provider("1"),
            provider("2"),
        ]);
        assert_eq!(chosen(&launcher), provider("2").hit().unwrap().action);
    }

    #[test]
    fn a_toggle_before_any_output_shows_the_launcher_at_the_first_one() {
        let mut waiting = Waiting::default();
        assert!(!waiting.toggle(false), "no output: it waits");
        assert!(!waiting.served(false), "still none");
        assert!(waiting.served(true), "the first output shows the launcher");
        assert!(!waiting.served(true), "once");

        assert!(!waiting.toggle(false));
        assert!(!waiting.toggle(false), "a second Toggle cancels the first");
        assert!(!waiting.served(true));

        assert!(waiting.toggle(true), "with an output it runs now");
        assert!(!waiting.served(true), "and nothing waits");
    }

    #[test]
    fn a_turn_opens_what_waited_for_the_first_output() {
        let (mut waiting, mut start) = (Waiting::default(), None);
        assert_eq!(
            opening(&mut waiting, &mut start, true),
            None,
            "nothing waits"
        );
        assert!(!waiting.toggle(false));
        assert_eq!(
            opening(&mut waiting, &mut start, false),
            None,
            "no output yet"
        );
        assert_eq!(opening(&mut waiting, &mut start, true), Some(Opening::Show));
        assert_eq!(opening(&mut waiting, &mut start, true), None, "once");

        let mut start = Some("firefox".to_string());
        assert_eq!(opening(&mut waiting, &mut start, false), None);
        assert_eq!(
            opening(&mut waiting, &mut start, true),
            Some(Opening::Query("firefox".into()))
        );
        assert_eq!(start, None, "the start query is taken once");

        let mut start = Some("calc".to_string());
        assert!(!waiting.toggle(false));
        assert_eq!(
            opening(&mut waiting, &mut start, true),
            Some(Opening::Query("calc".into()))
        );
        assert_eq!(
            opening(&mut waiting, &mut start, true),
            None,
            "the Toggle was served with it"
        );
    }

    #[test]
    fn the_start_query_searched_is_the_one_the_field_kept() {
        let look = look::look(&Appearance::default());
        let (mut ui, panel) = panel(&look, false, (1280.0, 800.0), 500.0);
        let searched = put_query(&mut ui, panel.field, "fire\nfox");
        assert_eq!(
            ui.field_text(panel.field).as_deref(),
            Some(searched.as_str())
        );
        assert!(!searched.contains('\n'), "{searched:?}");
        let long = "a".repeat(Ui::FIELD_MAX_CHARS + 5);
        assert_eq!(
            put_query(&mut ui, panel.field, &long).len(),
            Ui::FIELD_MAX_CHARS
        );
    }

    /// The query of a panel laid out at a first size, after `edit`, and of the panel laid out
    /// again at a second size from its text and range, as a rebuild does.
    fn laid_out_again(
        text: &str,
        range: (usize, usize),
        edit: &[SalKey],
    ) -> (Ui, Panel, Ui, Panel) {
        let look = look::look(&Appearance::default());
        let (mut first, before) = query_panel(&look, false, (1280.0, 800.0), 500.0, text, range);
        for key in edit {
            first.key(key.clone());
        }
        let (text, range) = kept_query(&first, before.field);
        let (again, after) = query_panel(&look, false, (1280.0, 760.0), 480.0, &text, range);
        (first, before, again, after)
    }

    // A field has no Home or End: the caret moves by the arrows.
    const RIGHT: SalKey = SalKey::Right;
    const SELECT_LEFT: SalKey = SalKey::SelectLeft;

    #[test]
    fn a_rebuild_keeps_the_querys_caret_and_selection() {
        let cases: [(&str, &[SalKey], (usize, usize)); 4] = [
            ("the caret in the middle", &[RIGHT; 5], (5, 5)),
            (
                "a partial selection",
                &[
                    RIGHT,
                    RIGHT,
                    RIGHT,
                    RIGHT,
                    RIGHT,
                    RIGHT,
                    RIGHT,
                    SELECT_LEFT,
                    SELECT_LEFT,
                ],
                (7, 5),
            ),
            ("the caret at the end", &[RIGHT; 7], (7, 7)),
            ("the caret at the start", &[], (0, 0)),
        ];
        for (case, edit, range) in cases {
            let (first, before, mut again, after) = laid_out_again("firefox", (0, 0), edit);
            assert_eq!(
                first.field_range(before.field),
                Some(range),
                "{case}: the edit"
            );
            assert_eq!(again.field_range(after.field), Some(range), "{case}");
            assert_eq!(
                again.field_selection(after.field),
                first.field_selection(before.field),
                "{case}"
            );
            again.key(SalKey::Text("X".into()));
            let typed = {
                let (start, end) = (range.0.min(range.1), range.0.max(range.1));
                format!("{}X{}", &"firefox"[..start], &"firefox"[end..])
            };
            assert_eq!(
                again.field_text(after.field),
                Some(typed),
                "{case}: typing goes on"
            );
        }
    }

    #[test]
    fn the_query_kept_from_the_last_show_is_selected_whole_and_stays_so() {
        let (first, before, mut again, after) = laid_out_again("firefox", whole("firefox"), &[]);
        assert_eq!(
            first.field_selection(before.field).as_deref(),
            Some("firefox")
        );
        assert_eq!(
            again.field_selection(after.field).as_deref(),
            Some("firefox")
        );
        again.key(SalKey::Text("g".into()));
        assert_eq!(
            again.field_text(after.field).as_deref(),
            Some("g"),
            "typing replaces it"
        );
    }
}
