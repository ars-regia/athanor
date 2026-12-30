//! The window of doc_settings.md SE3: the sidebar, its search, and the page beside it, which is
//! the landing page until a page is opened. Only the pages this build draws are listed and
//! opened ([`pages::PAGES`]); the rest of the registry joins as SE26 builds it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

use athanor_controls::sal::Turn;
use athanor_controls::Services;
use athanor_sal::driver::Role;
use athanor_sal::{
    Application, Event, Key, KeyModifiers, Kind, Priority, Shell, SurfaceId, Ui, WidgetId,
    WindowButton,
};
use athanor_settings_core::registry::{Group, Page, Registry};
use athanor_settings_core::target::{self, Target};
use athanor_settings_core::window_state;
use athanor_style::appearance::Appearance;

use crate::gsettings::{Store, Watched};
use crate::i18n::tr;
use crate::info::{self, Info};
use crate::look::{self, Look};
use crate::pages::{self, Ctx, Notifier};

/// The application id, as the name of Settings' `.desktop` file.
pub const APP_ID: &str = "os.athanor.Settings";

/// A `Show` call waiting for the window's next turn: its target, and the caller's
/// xdg-activation token, which raises the window when it is already open (SE4, SE-Q9).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Show {
    /// The page or setting the caller asked for, as it named it; `take_show` resolves it.
    pub target: String,
    /// The caller's xdg-activation token, if it gave a usable one.
    pub token: Option<String>,
}

/// The oldest queued `Show`, which leaves the queue: its target, and its token, which raises
/// the window it opens.
pub fn take_show(
    registry: &Registry,
    shows: &RefCell<VecDeque<Show>>,
) -> Option<(Target, Option<String>)> {
    let show = shows.borrow_mut().pop_front()?;
    Some((resolve(registry, &show.target), show.token))
}

/// The token that raises the window for `shows`: the last one given, the freshest of the
/// tokens, each of which the compositor honours once; else `opening`, the token of the `Show`
/// that opened the window.
pub fn raising_token<'a>(opening: Option<&'a str>, shows: &'a [Show]) -> Option<&'a str> {
    shows
        .iter()
        .rev()
        .find_map(|show| show.token.as_deref())
        .or(opening)
}

/// What a `Show` of `text` opens: the target, when it is a page this build draws; otherwise
/// the landing page, with one journal line (SE4).
pub fn resolve(registry: &Registry, text: &str) -> Target {
    match target::parse(registry, text) {
        Ok(target) if target.page().is_none_or(pages::built) => target,
        Ok(target) => {
            tracing::warn!(%target, "this page is not built yet; the landing page opens");
            Target::Landing
        }
        Err(unknown) => {
            tracing::warn!("{unknown}");
            Target::Landing
        }
    }
}

/// The first page the window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum First {
    /// The target of the `Show` that started the run, built at once, and its token.
    Show(Target, Option<String>),
    /// The target a crashed run left (SE5), built only once the compositor has answered, with
    /// window_state's one-shot marker around its first frame.
    Reopen(Target),
}

/// The window's width: the widest page's, which a window drawn at the size of its widgets would
/// otherwise take when the page changes (#1930). A page that needs more is a test failure.
/// It grows with the text, up to what a 1920-wide output holds at scale 1.5, or a narrower screen
/// holds.
const WIDTH: f32 = 1040.0;
const WIDTH_MOST: f32 = 1280.0;

/// The window's width at `look`'s text size.
fn width(look: &Look) -> f32 {
    let most = WIDTH_MOST.min(look.wide).max(WIDTH);
    (WIDTH * look.grow).min(most)
}

/// The window's frame: the sidebar, with its search and its list of pages, and the page beside
/// it, returned as the window, the search, the list's holder and the page.
fn frame(look: &Look, rtl: bool) -> (Ui, WidgetId, WidgetId, WidgetId) {
    let mut ui = Ui::new(&tr("Settings"), look.theme.clone(), rtl);
    ui.min_width = width(look);
    ui.min_height = 560.0;
    ui.set_control_names(crate::i18n::control_names());
    // SL3's split: the sidebar at its own width, the page taking the rest.
    // ponytail: no collapse into one column below 600 px, the window keeps its widgets' size.
    let body = ui.inline(Ui::ROOT, [0.0, 0.0]);
    ui.set_spacing(body, Some(look.theme.section_gap));
    let side = ui.add(body, Kind::Column);
    let search = ui.field(side, &tr("Search settings"), "");
    ui.set_placeholder(search, &tr("Search settings"));
    // As wide as the list under it, which a large text can make wider than a field.
    ui.set_fill(search, true);
    let holder = ui.add(side, Kind::Column);
    ui.set_fill(holder, true);
    let page = ui.add(body, Kind::Column);
    ui.set_fill(page, true);
    (ui, search, holder, page)
}

/// The list of pages, empty, alone in `holder`: in a scrolling view where it may not fit.
fn list(ui: &mut Ui, holder: WidgetId, look: &Look) -> WidgetId {
    ui.remove_children(holder);
    let mut parent = holder;
    if let Some(most) = look.list_height() {
        parent = ui.scroll(holder, most);
        ui.set_natural_height(parent, true);
    }
    ui.list(parent, &tr("Pages"))
}

/// Settings' window and what it shows. The process outlives the window (SE5): a `Show` while
/// none is open builds the next one.
pub struct Settings {
    registry: Registry,
    look: Look,
    rtl: bool,
    /// The window's widgets until the driver opens them.
    ui: Option<Ui>,
    window: Option<SurfaceId>,
    /// The window was closed, and the next `Show` opens a new one.
    closed: bool,
    /// The token of the `Show` that opened the window, spent at its first turn.
    opening_token: Option<String>,
    search: WidgetId,
    /// What holds the list of pages, or the view it scrolls in.
    holder: WidgetId,
    nav: WidgetId,
    /// The search the sidebar was last filled with.
    query: String,
    /// The sidebar's rows and where each leads.
    nav_rows: Vec<(WidgetId, Target)>,
    /// The pages present when the sidebar was last filled.
    present: Vec<&'static str>,
    page: WidgetId,
    /// The page's buttons that lead elsewhere.
    page_links: Vec<(WidgetId, Target)>,
    current: Target,
    info: Rc<RefCell<Info>>,
    system: Option<String>,
    services: Option<Services>,
    dirty: Notifier,
    /// The pages whose keys changed outside Settings since the last turn.
    stale: Rc<RefCell<BTreeSet<&'static str>>>,
    /// The watch over every key Settings may write, for the life of the process.
    watched: Watched,
    /// Every page of the build, made once and kept while the process lives (SE5).
    pages: Vec<(&'static str, Box<dyn pages::Page>)>,
    /// The `Show` calls since the last turn.
    shows: Rc<RefCell<VecDeque<Show>>>,
    /// Where the current target is written (SE5); `None` writes nothing.
    state_dir: Option<PathBuf>,
    /// The reopened page has not drawn its first frame yet.
    reopening: bool,
    /// The appearance the watch last told of, until a turn takes it.
    appearance: Rc<Cell<Option<Appearance>>>,
}

impl Settings {
    pub fn new(
        registry: Registry,
        look: Look,
        rtl: bool,
        first: First,
        info: Rc<RefCell<Info>>,
        shows: Rc<RefCell<VecDeque<Show>>>,
        state_dir: Option<PathBuf>,
    ) -> Self {
        let (mut ui, search, holder, page) = frame(&look, rtl);
        let nav = list(&mut ui, holder, &look);
        let mut settings = Self {
            registry,
            look,
            rtl,
            ui: None,
            window: None,
            closed: false,
            opening_token: None,
            search,
            holder,
            nav,
            query: String::new(),
            nav_rows: Vec::new(),
            present: Vec::new(),
            page,
            page_links: Vec::new(),
            current: Target::Landing,
            info,
            system: info::system(),
            services: None,
            dirty: Notifier::default(),
            stale: Rc::default(),
            watched: Watched::default(),
            pages: pages::PAGES
                .iter()
                .map(|page| (page.id, (page.new)()))
                .collect(),
            shows,
            state_dir,
            reopening: false,
            appearance: Rc::default(),
        };
        settings.fill_nav(&mut ui, "");
        match first {
            First::Show(target, token) => {
                settings.opening_token = token;
                settings.navigate(&mut ui, target);
            }
            First::Reopen(target) => {
                settings.current = target;
                settings.reopening = true;
            }
        }
        settings.ui = Some(ui);
        settings
    }

    /// Draws the open page again when a key of it takes a value written outside Settings.
    pub fn with_watch(mut self, store: &Store) -> Self {
        let stale = self.stale.clone();
        self.watched = store.watch(move |page| {
            stale.borrow_mut().insert(page);
        });
        self
    }

    /// Attaches the shared `athanor-services` handle for pages that read or control system models.
    pub fn with_services(mut self, services: Option<Services>) -> Self {
        self.services = services;
        if let Some(mut ui) = self.ui.take() {
            self.fill_nav(&mut ui, "");
            if !self.reopening {
                self.navigate(&mut ui, self.current);
            }
            self.ui = Some(ui);
        }
        self
    }

    fn listed(&self, page: &Page) -> bool {
        if !pages::built(page.id) {
            return false;
        }
        let ctx = self.ctx();
        self.pages
            .iter()
            .find(|(id, _)| *id == page.id)
            .is_some_and(|(_, built)| built.present(&ctx))
    }

    /// The pages listed now, in the registry's order.
    fn present_pages(&self) -> Vec<&'static str> {
        self.registry
            .pages()
            .iter()
            .filter(|page| self.listed(page))
            .map(|page| page.id)
            .collect()
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            look: &self.look,
            registry: &self.registry,
            info: &self.info,
            system: self.system.as_deref(),
            services: self.services.as_ref(),
            dirty: &self.dirty,
        }
    }

    /// The sidebar: every listed page under its group's heading, or the hits of `query`.
    fn fill_nav(&mut self, ui: &mut Ui, query: &str) {
        ui.remove_children(self.nav);
        self.nav_rows.clear();
        self.present = self.present_pages();
        let edited = self.query != query;
        self.query = query.to_owned();
        if query.trim().is_empty() {
            for group in Group::ALL {
                let pages: Vec<&Page> = self
                    .registry
                    .pages()
                    .iter()
                    .filter(|page| page.group == group && self.listed(page))
                    .collect();
                if pages.is_empty() {
                    continue;
                }
                if let Some(heading) = group.heading() {
                    ui.list_heading(self.nav, &heading);
                }
                for page in pages {
                    let row = ui.list_row(self.nav, &page.title);
                    self.nav_rows.push((row, Target::Page(page.id)));
                }
            }
        } else {
            for hit in self.registry.search(query) {
                if !self.listed(hit.page) {
                    continue;
                }
                let (text, target) = match hit.section {
                    Some(section) => (
                        format!("{} \u{203a} {}", hit.page.title, section.title),
                        Target::Section(hit.page.id, section.id),
                    ),
                    None => (hit.page.title.clone(), Target::Page(hit.page.id)),
                };
                let row = ui.list_row(self.nav, &text);
                self.nav_rows.push((row, target));
            }
            if self.nav_rows.is_empty() {
                let none = tr("No results");
                // Said for a search that changed, not for a sidebar filled again.
                if edited {
                    ui.announce(&none, Priority::Polite);
                }
                let label = ui.add(self.nav, Kind::Label(none));
                self.look.note(ui, label);
            }
        }
        ui.layout();
    }

    /// Shows `target` and writes it as the current target (SE5), once its page has drawn: a
    /// page that aborts while it draws is not reopened at every restart.
    fn navigate(&mut self, ui: &mut Ui, target: Target) {
        // Not through `on_page`, which passes over a page that is no longer present.
        let left = self.current.page();
        if let Some((_, page)) = self.pages.iter_mut().find(|(id, _)| Some(*id) == left) {
            page.leave();
        }
        // Laid out empty, or the next page would take the scrolled place and the focus of this one.
        ui.remove_children(self.page);
        ui.layout();
        self.current = target;
        self.draw_page(ui);
        if let Some(dir) = &self.state_dir {
            if let Err(error) = window_state::save(dir, target) {
                tracing::warn!(%error, "cannot write the current target; a restart opens the landing page");
            }
        }
        match self.current_row() {
            Some(row) => {
                let _changed = ui.select_row(row);
            }
            // Sal clears no selection on its own; a list filled anew has none.
            None => {
                let query = ui.field_text(self.search).unwrap_or_default();
                self.fill_nav(ui, &query);
            }
        }
        // A hit on a section: focus its first control, which scrolls it into view.
        if let Target::Section(_, section) = target {
            let mut first = None;
            self.on_page(|page, _| first = page.section(section));
            if first.is_some() {
                ui.set_focus(first);
            }
        }
    }

    /// The sidebar's row of the page shown, if it has one.
    fn current_row(&self) -> Option<WidgetId> {
        let page = self.current.page()?;
        self.nav_rows
            .iter()
            .find(|(_, to)| to.page() == Some(page))
            .map(|(row, _)| *row)
    }

    /// Fills the sidebar again, with the search's query and the shown page's row selected, when
    /// the pages present changed since it was last filled: a page whose service answers after the
    /// window opened joins it then (SE3). The landing page is drawn again, as its groups list the
    /// same pages; a shown page that went leaves for the landing page.
    fn follow_presence(&mut self, ui: &mut Ui) {
        let present = self.present_pages();
        if present == self.present {
            return;
        }
        if self
            .current
            .page()
            .is_some_and(|page| !present.contains(&page))
        {
            // Fills the sidebar too, with no row selected.
            self.navigate(ui, Target::Landing);
            return;
        }
        self.refill_nav(ui);
        if self.current == Target::Landing {
            self.draw_page(ui);
        }
    }

    /// Fills the sidebar again, keeping the search's query and the shown page's row selected.
    fn refill_nav(&mut self, ui: &mut Ui) {
        let query = ui.field_text(self.search).unwrap_or_default();
        self.fill_nav(ui, &query);
        let focus = ui.focus();
        if let Some(row) = self.current_row() {
            let _changed = ui.select_row(row);
        }
        // `select_row` takes a focus in the list to the selected row; the user's row keeps it.
        if ui.focus() != focus {
            ui.set_focus(focus);
        }
    }

    /// What `athanor-style`'s appearance watch calls: the open window takes the appearance at
    /// its next turn.
    pub fn follow(&self) -> impl Fn(Appearance) + 'static {
        let told = self.appearance.clone();
        move |appearance| told.set(Some(appearance))
    }

    /// Draws the open window again with the appearance it was told of, if any.
    fn follow_appearance(&mut self, ui: &mut Ui) {
        let Some(appearance) = self.appearance.take() else {
            return;
        };
        let (room, wide) = (self.look.room, self.look.wide);
        self.look = look::look(&appearance);
        (self.look.room, self.look.wide) = (room, wide);
        ui.theme = self.look.theme.clone();
        ui.min_width = width(&self.look);
        self.redraw(ui);
    }

    /// Draws the open window again when the screens leave it another width, `wide`, or its views
    /// another height, `room`.
    fn follow_screens(&mut self, ui: &mut Ui, (wide, room): (f32, f32)) {
        let sizes = |look: &Look| {
            let views = (look.view_height(), look.text_height());
            (width(look), views, look.list_height())
        };
        let before = sizes(&self.look);
        (self.look.wide, self.look.room) = (wide, room);
        if sizes(&self.look) != before {
            ui.min_width = width(&self.look);
            self.redraw(ui);
        }
    }

    /// Scrolls a page of text alone, which has no control for the focus to bring into view, by
    /// most of a view up or down; false where nothing scrolls. The key is taken at the end too,
    /// or the list of pages, which has the focus, would open another page.
    fn scroll_page(&self, ui: &mut Ui, down: bool) -> bool {
        let mut view = None;
        let mut left = vec![self.page];
        while let Some(id) = left.pop() {
            let widget = ui.widget(id);
            if widget.is_focusable() {
                return false;
            }
            if let (Kind::Scroll { .. }, Some(&held)) = (&widget.kind, widget.children.first()) {
                let held = ui.widget(held).rect.h;
                view = Some(widget.rect).filter(|view| held > view.h + 0.5);
            }
            left.extend(&widget.children);
        }
        let Some(view) = view else {
            return false;
        };
        let by = view.h * if down { 0.9 } else { -0.9 };
        ui.pointer_axis(view.x + view.w / 2.0, view.y + view.h / 2.0, by);
        true
    }

    fn redraw(&mut self, ui: &mut Ui) {
        let seen = ui.focus().is_some_and(|focus| in_view(ui, focus));
        self.nav = list(ui, self.holder, &self.look);
        self.refill_nav(ui);
        self.draw_page(ui);
        // The views may be lower than they were, and the layout gives the focus back where it was.
        // A person who had scrolled the page away from it keeps their place there; the list of
        // pages always shows its selected row.
        if let Some(focus) = ui.focus().filter(|_| seen) {
            ui.reveal(focus);
        }
    }

    fn draw_page(&mut self, ui: &mut Ui) {
        ui.remove_children(self.page);
        self.page_links.clear();
        let column = self.page;
        let mut refused = false;
        let drawn = self.on_page(|page, ctx| {
            page.draw(ctx, ui, column);
            if let Some(refusal) = pages::refusals(page) {
                refused = true;
                // Sal keeps the last one alone: that of the page just left may still wait.
                let (said, priority) = match ui.announcement() {
                    Some((before, priority)) => (format!("{before} {refusal}"), priority),
                    None => (refusal, Priority::Polite),
                };
                ui.announce(&said, priority);
            }
        });
        if !drawn {
            self.landing(ui);
        }
        ui.layout();
        if refused {
            // A slider's drag would go on, and have a write refused and told at each step.
            let _drag = ui.pointer_leave();
        }
    }

    /// Runs `f` on the open page with what the window lends it; `false` when the window shows
    /// the landing page.
    fn on_page(&mut self, f: impl FnOnce(&mut dyn pages::Page, &Ctx)) -> bool {
        let Some(id) = self.current.page() else {
            return false;
        };
        let ctx = Ctx {
            look: &self.look,
            registry: &self.registry,
            info: &self.info,
            system: self.system.as_deref(),
            services: self.services.as_ref(),
            dirty: &self.dirty,
        };
        let Some((_, page)) = self.pages.iter_mut().find(|(page, _)| *page == id) else {
            return false;
        };
        if !page.present(&ctx) {
            return false;
        }
        f(page.as_mut(), &ctx);
        true
    }

    fn title(&self, ui: &mut Ui, text: &str) {
        let title = ui.add(self.page, Kind::Label(text.to_owned()));
        self.look.title(ui, title);
    }

    /// The landing page (F-settings-32): the user's card, the device card, and the groups.
    fn landing(&mut self, ui: &mut Ui) {
        let info = self.info.borrow();
        self.title(ui, &tr("Settings"));
        // The card opens Users once that page is built (SE26, step 3); the avatar waits for an
        // image Sal reads from AccountsService's extensionless icon files.
        let user = ui.add(self.page, Kind::Group(tr("Your account")));
        let heading = ui.add(user, Kind::Label(tr("Your account")));
        self.look.heading(ui, heading);
        // The login name until AccountsService answers, or when it never does.
        let name = info
            .real_name
            .clone()
            .unwrap_or_else(|| glib::user_name().to_string_lossy().into_owned());
        ui.add(user, Kind::Label(name));

        let device = ui.add(self.page, Kind::Group(tr("This device")));
        let heading = ui.add(device, Kind::Label(tr("This device")));
        self.look.heading(ui, heading);
        let name = info
            .device_name()
            .map_or_else(|| tr("This device"), str::to_owned);
        let card = ui.labelled_button(device, &name, None, 0.0, &name);
        self.page_links.push((card, Target::Page("about")));
        let line: Vec<&str> = [info.model.as_deref(), self.system.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        if !line.is_empty() {
            let note = ui.add(device, Kind::Label(line.join(" \u{b7} ")));
            self.look.note(ui, note);
            // The model arrives late, and the button beside it stays the same.
            ui.set_key(note, "device");
        }
        drop(info);

        let groups = ui.add(self.page, Kind::Group(tr("Groups")));
        for group in Group::ALL {
            let first = self
                .registry
                .pages()
                .iter()
                .find(|page| page.group == group && self.listed(page));
            let Some(first) = first else { continue };
            let label = group.heading().unwrap_or_else(|| first.title.clone());
            let button = ui.add(groups, Kind::Button(label));
            self.page_links.push((button, Target::Page(first.id)));
        }
    }

    /// Builds the reopened page, called once the compositor has answered: the marker first, so
    /// that a page that aborts while it draws is not reopened by the next start (SE5).
    fn begin_reopen(&mut self, ui: &mut Ui) {
        if !self.reopening {
            return;
        }
        // Accepted: a compositor that restarts between the marker and the first frame leaves
        // the marker, so the next start opens the landing page, not this one.
        if let Some(dir) = &self.state_dir {
            if let Err(error) = window_state::mark(dir) {
                tracing::warn!(%error, "cannot mark the reopened page; a crash drawing it reopens it again");
            }
        }
        self.navigate(ui, self.current);
    }

    /// The reopened page drew its first frame: the marker goes.
    fn end_reopen(&mut self) {
        if !std::mem::take(&mut self.reopening) {
            return;
        }
        if let Some(dir) = &self.state_dir {
            if let Err(error) = window_state::unmark(dir) {
                tracing::warn!(%error, "cannot remove the reopen marker; the next start opens the landing page");
            }
        }
    }

    /// The window closed and the process stays (SE5): its state goes, so that a crash with no
    /// window open reopens none, and with it the marker of a reopened page closed before its
    /// first frame.
    fn close_window(&mut self) {
        self.window = None;
        self.closed = true;
        self.reopening = false;
        if let Some(dir) = &self.state_dir {
            if let Err(error) = window_state::clear(dir) {
                tracing::warn!(%error, "cannot clear the window state; a restart reopens it");
            }
        }
    }

    /// The next window, at `target`: its widgets built anew, the registry and what was read of
    /// the hardware kept from the first (SE5).
    fn window_at(&mut self, target: Target) -> Ui {
        let (mut ui, search, holder, page) = frame(&self.look, self.rtl);
        (self.search, self.holder, self.page) = (search, holder, page);
        self.nav = list(&mut ui, holder, &self.look);
        self.closed = false;
        self.fill_nav(&mut ui, "");
        self.navigate(&mut ui, target);
        ui
    }

    /// The target the sidebar's row or the page's button `id` leads to.
    fn link(&self, id: WidgetId) -> Option<Target> {
        self.nav_rows
            .iter()
            .chain(&self.page_links)
            .find(|(widget, _)| *widget == id)
            .map(|(_, target)| *target)
    }

    /// The window's widgets before the driver opens them, for the tests.
    #[cfg(test)]
    fn ui(&self) -> Option<&Ui> {
        self.ui.as_ref()
    }
}

/// Whether a Close of `surface` closes Settings' window (SE5): the window has no id before its
/// first frame, so any surface is it then; afterwards only the one it drew on. Generic, as
/// `SurfaceId` has no constructor outside Sal.
fn closes_window<T: PartialEq>(window: Option<T>, surface: T) -> bool {
    window.is_none_or(|window| window == surface)
}

impl Application for Settings {
    fn start(&mut self) -> Vec<(Ui, Role)> {
        let role = Role::Window {
            app_id: APP_ID.into(),
        };
        let Some(mut ui) = self.ui.take() else {
            return Vec::new();
        };
        self.begin_reopen(&mut ui);
        vec![(ui, role)]
    }

    /// Resident (SE5): the window's Close closes the window, not the run.
    fn close_ends_run(&self) -> bool {
        false
    }

    fn drawn(&mut self, _: &mut Shell, surface: SurfaceId) {
        self.window.get_or_insert(surface);
        self.end_reopen();
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if event == Event::Window(WindowButton::Close) {
            shell.close(surface);
            if closes_window(self.window, surface) {
                self.close_window();
            }
            return;
        }
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        match event {
            Event::Edited(id) if id == self.search => {
                let query = ui.field_text(id).unwrap_or_default();
                self.fill_nav(ui, &query);
            }
            Event::Activated(id) if id == self.search => {
                if let Some(&(_, target)) = self.nav_rows.first() {
                    self.go(ui, target);
                }
            }
            Event::Selected(id) | Event::Clicked(id) if self.link(id).is_some() => {
                if let Some(target) = self.link(id) {
                    if target != self.current {
                        self.go(ui, target);
                    }
                }
            }
            event => {
                self.on_page(|page, ctx| page.event(ctx, ui, &event));
            }
        }
    }

    /// Opens the next window at the first `Show` since the last one closed, then applies the
    /// `Show` calls and the answers of the services that came since.
    fn turn(&mut self, shell: &mut Shell) {
        // The narrowest and the lowest screen's: a window is not told which one it opens on. With
        // no screen left, the last one's.
        let sizes = || shell.outputs().filter_map(|output| output.logical_size);
        let narrowest = sizes().map(|(width, _)| width).filter(|&w| w > 0).min();
        let lowest = sizes().map(|(_, height)| height).filter(|&h| h > 0).min();
        let wide = narrowest.map_or(self.look.wide, |width| width as f32);
        let room = lowest.map_or(self.look.room, look::room);
        if self.closed {
            let Some((target, token)) = take_show(&self.registry, &self.shows) else {
                return;
            };
            // Read again, as each start read them: they may have changed while no window was open.
            // The last window's answers go first, so the new one never draws a trust state or a
            // name read before it, and shows "Not verified" until the service answers again.
            self.look = look::look(&Appearance::read());
            (self.look.wide, self.look.room) = (wide, room);
            *self.info.borrow_mut() = Info::default();
            info::fetch(&self.info);
            let ui = self.window_at(target);
            match shell.open_window(ui, APP_ID) {
                Ok(window) => {
                    self.window = Some(window);
                    // A window that opens while another client holds the keyboard gets it
                    // only with the caller's token.
                    self.opening_token = token;
                }
                Err(error) => return shell.fail(error),
            }
        }
        let Some(window) = self.window else {
            // The first window, not drawn yet: it takes its size before that.
            let first = shell.surfaces().next();
            if let Some(ui) = first.and_then(|first| shell.ui_mut(first)) {
                self.follow_screens(ui, (wide, room));
            }
            return;
        };
        if shell.ui(window).is_none() {
            return;
        }
        let shows: Vec<Show> = self.shows.borrow_mut().drain(..).collect();
        // A Show without a token, or with one the compositor refuses, only navigates (SL2).
        let opening = self.opening_token.take();
        let token = raising_token(opening.as_deref(), &shows);
        if token.is_some_and(|token| !shell.activate_window(window, token)) {
            tracing::info!("the caller's token cannot be asked with: the window is not raised");
        }
        let Some(ui) = shell.ui_mut(window) else {
            return;
        };
        self.take_shows(ui, &shows);
        self.follow_appearance(ui);
        self.follow_screens(ui, (wide, room));
        self.follow_presence(ui);
    }

    fn key(&mut self, shell: &mut Shell, surface: SurfaceId, key: &Key, _: KeyModifiers) -> bool {
        let down = match key {
            Key::PageDown => true,
            Key::PageUp => false,
            _ => return false,
        };
        let ui = shell
            .ui_mut(surface)
            .filter(|_| self.window == Some(surface));
        ui.is_some_and(|ui| self.scroll_page(ui, down))
    }
}

impl Settings {
    /// Goes where each of `shows` leads, and takes what came since the last turn.
    fn take_shows(&mut self, ui: &mut Ui, shows: &[Show]) {
        for show in shows {
            let target = resolve(&self.registry, &show.target);
            self.go(ui, target);
        }
        self.update(ui, shows.is_empty());
    }

    /// Leaves the open page for `target`, where a `Show` or the person leads.
    fn go(&mut self, ui: &mut Ui, target: Target) {
        let mut keeps = false;
        self.on_page(|page, _| keeps = page.keeps_refusal());
        if keeps {
            // The draw it asked for is the one of its next visit.
            let _asked = self.dirty.take();
        } else {
            // The page's answers first: leaving it drops a refusal that it has not said.
            self.update(ui, false);
        }
        self.navigate(ui, target);
    }

    /// Takes what came since the last turn, the identity read, the page's answers and the keys
    /// changed elsewhere, and draws the open page again when they call for it.
    fn update(&mut self, ui: &mut Ui, quiet: bool) {
        let changed = std::mem::take(&mut self.info.borrow_mut().changed) && quiet;
        let stale = std::mem::take(&mut *self.stale.borrow_mut());
        let dirty = self.dirty.take() || self.current.page().is_some_and(|id| stale.contains(id));
        let mut page_turn = Turn::Unchanged;
        self.on_page(|page, ctx| {
            page_turn = page.turn(ctx, ui);
        });
        match page_turn {
            Turn::Rebuild => self.draw_page(ui),
            Turn::Updated => {
                if changed || dirty {
                    self.draw_page(ui);
                } else {
                    ui.layout();
                }
            }
            Turn::Unchanged => {
                if changed || dirty {
                    self.draw_page(ui);
                }
            }
        }
    }
}

/// Whether any of `id` shows in the views that scroll it.
fn in_view(ui: &Ui, id: WidgetId) -> bool {
    let rect = ui.widget(id).rect;
    std::iter::successors(ui.widget(id).parent, |&at| ui.widget(at).parent)
        .map(|at| ui.widget(at))
        .filter(|at| matches!(at.kind, Kind::Scroll { .. }))
        .all(|view| rect.bottom() > view.rect.y && rect.y < view.rect.bottom())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gsettings::testing::{self, idle_schema};
    use athanor_settings_core::writes::handle;
    use athanor_style::appearance::Appearance;
    use std::cell::Cell;

    impl Settings {
        /// About as if it had read `hardware`, so that it reads nothing of the host.
        fn about(&mut self, hardware: info::Hardware) {
            let about = pages::about::About {
                hardware: Some(hardware),
            };
            if let Some((_, page)) = self.pages.iter_mut().find(|(id, _)| *id == "about") {
                *page = Box::new(about);
            }
        }
    }

    fn settings(first: Target) -> Settings {
        Settings::new(
            Registry::new(),
            crate::look::look(&Appearance::default()),
            false,
            First::Show(first, None),
            Rc::default(),
            Rc::default(),
            None,
        )
    }

    impl Settings {
        /// The first idle timer of the Power page, as drawn.
        fn idle_row(&mut self) -> WidgetId {
            let mut row = None;
            self.on_page(|page, _| row = page.section("idle"));
            row.expect("the Power page shows its timers")
        }
    }

    #[test]
    fn a_value_changed_elsewhere_appears_in_the_open_page() {
        pages::test_harness::on_context(|context| {
            let schemas = [("org.athanor.desktop.idle.gschema.xml", idle_schema())];
            let (store, _, _dir) = testing::store("window-watch", &schemas, "/");
            let mut settings = settings(Target::Page("power")).with_watch(&store);
            let mut ui = settings.ui.take().expect("not yet opened");
            if let Some((_, page)) = settings.pages.iter_mut().find(|(id, _)| *id == "power") {
                *page = pages::power::on(store.clone());
            }
            settings.draw_page(&mut ui);
            let row = settings.idle_row();
            assert_eq!(ui.chosen(row), Some(3), "5 minutes");
            let blank = handle::<u32>("power", "org.athanor.desktop.idle", "blank-after")
                .expect("in the table");
            let settle = || while context.iteration(false) {};

            // Its own write: not drawn again, so a drag, the focus and the caret stay.
            store.write(&blank, 600).expect("written");
            settle();
            settings.update(&mut ui, true);
            assert_eq!(settings.idle_row(), row);

            testing::elsewhere(&store, &blank, 900);
            testing::elsewhere(&store, &blank, 60);
            settle();
            settings.update(&mut ui, true);
            let drawn = settings.idle_row();
            assert_ne!(drawn, row);
            assert_eq!(ui.chosen(drawn), Some(0), "1 minute");
        });
    }

    #[test]
    fn a_show_queued_while_the_window_closes_is_taken_once_in_order() {
        let registry = Registry::new();
        let about = Show {
            target: "about".to_owned(),
            token: Some("t".to_owned()),
        };
        let shows = RefCell::new(VecDeque::from([about, Show::default()]));
        assert_eq!(
            take_show(&registry, &shows),
            Some((Target::Page("about"), Some("t".to_owned())))
        );
        assert_eq!(take_show(&registry, &shows), Some((Target::Landing, None)));
        assert_eq!(take_show(&registry, &shows), None);
    }

    /// The window is raised with the last token the Shows since the last turn gave, else with
    /// the token of the Show that opened it, and Shows without one only navigate (SE4, SE-Q9).
    #[test]
    fn the_last_token_given_raises_the_open_window() {
        let show = |token: Option<&str>| Show {
            target: "about".to_owned(),
            token: token.map(str::to_owned),
        };
        assert_eq!(raising_token(None, &[]), None);
        assert_eq!(raising_token(None, &[show(None), show(None)]), None);
        let shows = [show(Some("first")), show(Some("second")), show(None)];
        assert_eq!(raising_token(None, &shows), Some("second"));
        // A window a Show opened after a close is raised with that Show's token.
        assert_eq!(raising_token(Some("opening"), &[]), Some("opening"));
        assert_eq!(
            raising_token(Some("opening"), &[show(None)]),
            Some("opening")
        );
        assert_eq!(raising_token(Some("opening"), &shows), Some("second"));
    }

    #[test]
    fn a_target_that_is_unknown_or_not_built_opens_the_landing_page() {
        let registry = Registry::new();
        assert_eq!(resolve(&registry, ""), Target::Landing);
        assert_eq!(resolve(&registry, "about"), Target::Page("about"));
        assert_eq!(
            resolve(&registry, "network"),
            Target::Landing,
            "not built yet"
        );
        assert_eq!(
            resolve(&registry, "notifications/schedule"),
            Target::Landing
        );
        assert_eq!(resolve(&registry, "no-such-page"), Target::Landing);
        assert_eq!(resolve(&registry, "about/no-such-section"), Target::Landing);
        assert_eq!(
            resolve(&registry, &Target::Page("network").to_string()),
            Target::Landing,
            "a state file left by a build that drew Network reopens the landing page"
        );
    }

    #[test]
    fn the_sidebar_lists_the_built_pages_and_the_search_finds_them() {
        let mut settings = settings(Target::Landing);
        assert_eq!(
            settings
                .nav_rows
                .iter()
                .map(|(_, t)| *t)
                .collect::<Vec<_>>(),
            vec![
                Target::Page("displays"),
                Target::Page("power"),
                Target::Page("keyboard"),
                Target::Page("mouse"),
                Target::Page("appearance"),
                Target::Page("wallpaper"),
                Target::Page("desktop"),
                Target::Page("accessibility"),
                Target::Page("region"),
                Target::Page("datetime"),
                Target::Page("about")
            ],
            "Sound waits for its server; Power is always listed"
        );
        let mut ui = settings.ui.take().expect("not started");
        settings.fill_nav(&mut ui, "network");
        assert!(settings.nav_rows.is_empty(), "Network is not built yet");
        settings.fill_nav(&mut ui, "ABOUT");
        assert_eq!(settings.nav_rows.len(), 1);
        settings.fill_nav(&mut ui, "sticky keys");
        assert_eq!(
            settings
                .nav_rows
                .iter()
                .map(|(_, t)| *t)
                .collect::<Vec<_>>(),
            vec![Target::Page("accessibility")]
        );
        settings.fill_nav(&mut ui, "shortcuts");
        assert_eq!(
            settings
                .nav_rows
                .iter()
                .map(|(_, t)| *t)
                .collect::<Vec<_>>(),
            vec![Target::Page("keyboard")]
        );
        settings.fill_nav(&mut ui, "touchpad");
        assert_eq!(
            settings
                .nav_rows
                .iter()
                .map(|(_, t)| *t)
                .collect::<Vec<_>>(),
            vec![Target::Page("mouse")]
        );
        settings.fill_nav(&mut ui, "");
        assert_eq!(settings.nav_rows.len(), 11);
    }

    /// A page present while its flag is set, as a page whose service answers late.
    struct Late(Rc<Cell<bool>>);

    impl pages::Page for Late {
        fn leave(&mut self) {}

        fn refusal(&mut self) -> Option<String> {
            None
        }

        fn present(&self, _: &Ctx) -> bool {
            self.0.get()
        }

        fn draw(&mut self, _: &Ctx, _: &mut Ui, _: WidgetId) {}
    }

    fn rows(settings: &Settings) -> Vec<Target> {
        settings
            .nav_rows
            .iter()
            .map(|(_, target)| *target)
            .collect()
    }

    #[test]
    fn the_sidebar_follows_a_page_that_appears_or_goes() {
        let mut settings = settings(Target::Page("about"));
        let present = Rc::new(Cell::new(false));
        if let Some((_, page)) = settings.pages.iter_mut().find(|(id, _)| *id == "mouse") {
            *page = Box::new(Late(present.clone()));
        }
        let mut ui = settings.ui.take().expect("not started");
        let selected = |settings: &Settings, ui: &Ui| {
            ui.selected(settings.nav)
                .and_then(|row| settings.nav_rows.iter().find(|(id, _)| *id == row))
                .map(|(_, target)| *target)
        };

        settings.follow_presence(&mut ui);
        assert_eq!(
            rows(&settings),
            vec![
                Target::Page("displays"),
                Target::Page("power"),
                Target::Page("keyboard"),
                Target::Page("appearance"),
                Target::Page("wallpaper"),
                Target::Page("desktop"),
                Target::Page("accessibility"),
                Target::Page("region"),
                Target::Page("datetime"),
                Target::Page("about")
            ],
            "Mouse goes before its service answers"
        );
        assert_eq!(selected(&settings, &ui), Some(Target::Page("about")));

        let filled: Vec<WidgetId> = settings.nav_rows.iter().map(|(row, _)| *row).collect();
        settings.follow_presence(&mut ui);
        assert_eq!(
            settings
                .nav_rows
                .iter()
                .map(|(row, _)| *row)
                .collect::<Vec<_>>(),
            filled,
            "no change, no new rows"
        );

        present.set(true);
        settings.follow_presence(&mut ui);
        assert_eq!(rows(&settings).len(), 11, "Mouse joins once it is present");
        assert!(rows(&settings).contains(&Target::Page("mouse")));
        assert_eq!(
            selected(&settings, &ui),
            Some(Target::Page("about")),
            "the shown page stays selected"
        );

        let _edited = ui.set_field_text(settings.search, "touchpad");
        settings.fill_nav(&mut ui, "touchpad");
        present.set(false);
        settings.follow_presence(&mut ui);
        assert!(
            rows(&settings).is_empty(),
            "the search's hits follow the pages present"
        );
    }

    #[test]
    fn the_sidebar_keeps_the_focus_when_it_is_filled_again() {
        let (mut settings, present) = with_late_mouse(Target::Page("about"), false);
        let mut ui = settings.ui.take().expect("not started");
        settings.follow_presence(&mut ui);
        ui.layout();
        let focused = |settings: &Settings, ui: &Ui| {
            ui.focus()
                .and_then(|row| settings.nav_rows.iter().find(|(id, _)| *id == row))
                .map(|(_, target)| *target)
        };
        let row = settings
            .nav_rows
            .iter()
            .find(|(_, to)| *to == Target::Page("region"))
            .map(|(row, _)| *row)
            .expect("the Region row");
        ui.set_focus(Some(row));

        settings.follow()(Appearance {
            font_size: 22.0,
            ..Appearance::default()
        });
        settings.follow_appearance(&mut ui);
        assert_eq!(focused(&settings, &ui), Some(Target::Page("region")));

        // Mouse joins above Region, which moves down one row.
        present.set(true);
        settings.follow_presence(&mut ui);
        ui.layout();
        assert!(rows(&settings).contains(&Target::Page("mouse")));
        assert_eq!(focused(&settings, &ui), Some(Target::Page("region")));
    }

    /// Settings with Mouse replaced by a [`Late`] page present while the returned flag is set.
    fn with_late_mouse(first: Target, present: bool) -> (Settings, Rc<Cell<bool>>) {
        let mut settings = settings(first);
        let flag = Rc::new(Cell::new(present));
        if let Some((_, page)) = settings.pages.iter_mut().find(|(id, _)| *id == "mouse") {
            *page = Box::new(Late(flag.clone()));
        }
        (settings, flag)
    }

    /// A page with a refusal to say, at its next turn or as it is drawn again, which leaving it
    /// drops unless the page `keeps` it.
    struct Refused {
        present: Rc<Cell<bool>>,
        refused: Rc<Cell<bool>>,
        said: &'static str,
        /// A second one of the same draw.
        also: Option<&'static str>,
        at_turn: bool,
        keeps: bool,
    }

    impl pages::Page for Refused {
        fn leave(&mut self) {
            self.refused.set(self.keeps && self.refused.get());
        }

        fn keeps_refusal(&self) -> bool {
            self.keeps
        }

        fn refusal(&mut self) -> Option<String> {
            let first = (!self.at_turn && self.refused.take()).then_some(self.said);
            first.or_else(|| self.also.take()).map(str::to_owned)
        }

        fn present(&self, _: &Ctx) -> bool {
            self.present.get()
        }

        fn draw(&mut self, _: &Ctx, _: &mut Ui, _: WidgetId) {}

        fn turn(&mut self, _: &Ctx, ui: &mut Ui) -> Turn {
            if self.at_turn && self.refused.take() {
                ui.announce(self.said, Priority::Polite);
            }
            Turn::Unchanged
        }
    }

    /// Settings open on Mouse, replaced by a [`Refused`] page, with the page's two flags.
    fn with_refused_mouse(
        at_turn: bool,
        keeps: bool,
    ) -> (Settings, Rc<Cell<bool>>, Rc<Cell<bool>>) {
        let mut settings = settings(Target::Page("mouse"));
        let (present, refused) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(true)));
        if let Some((_, page)) = settings.pages.iter_mut().find(|(id, _)| *id == "mouse") {
            *page = Box::new(Refused {
                present: present.clone(),
                refused: refused.clone(),
                said: "Refused",
                also: None,
                at_turn,
                keeps,
            });
        }
        (settings, present, refused)
    }

    #[test]
    fn a_page_that_goes_is_left_with_its_refusal() {
        let (mut settings, present, refused) = with_refused_mouse(true, false);
        let mut ui = settings.ui.take().expect("not started");
        present.set(false);
        settings.follow_presence(&mut ui);
        assert_eq!(settings.current, Target::Landing);
        assert!(
            !refused.get(),
            "nothing old is said when the page comes back"
        );
    }

    #[test]
    fn a_refusal_that_comes_as_its_page_is_left_is_said() {
        let mut unsaid = Vec::new();
        for target in ["mouse", "about"] {
            for (at_turn, shown) in [(true, true), (true, false), (false, true), (false, false)] {
                let (mut settings, _, _) = with_refused_mouse(at_turn, false);
                let mut ui = settings.ui.take().expect("not started");
                if !at_turn {
                    settings.dirty.notify();
                }
                if shown {
                    let show = Show {
                        target: target.to_owned(),
                        token: None,
                    };
                    settings.take_shows(&mut ui, &[show]);
                } else {
                    settings.go(&mut ui, Target::Page(target));
                }
                assert_eq!(settings.current, Target::Page(target));
                if ui.announcement() != Some(("Refused", Priority::Polite)) {
                    unsaid.push(format!("{target}, at turn: {at_turn}, Show: {shown}"));
                }
            }
        }
        assert!(unsaid.is_empty(), "{unsaid:#?}");
    }

    /// Sal speaks the last announcement of a frame alone.
    #[test]
    fn the_refusals_of_the_page_left_and_of_the_next_are_both_spoken() {
        for (at_turn, before, spoken) in [
            (false, None, ("Refused Kept Also", Priority::Polite)),
            (true, None, ("Refused Kept Also", Priority::Polite)),
            // What was urgent stays so.
            (
                false,
                Some("Press the keys"),
                ("Press the keys Refused Kept Also", Priority::Assertive),
            ),
        ] {
            let (mut settings, _, _) = with_refused_mouse(at_turn, false);
            if let Some((_, page)) = settings.pages.iter_mut().find(|(id, _)| *id == "about") {
                *page = Box::new(Refused {
                    present: Rc::new(Cell::new(true)),
                    refused: Rc::new(Cell::new(true)),
                    said: "Kept",
                    also: Some("Also"),
                    at_turn: false,
                    keeps: true,
                });
            }
            let mut ui = settings.ui.take().expect("not started");
            if !at_turn {
                settings.dirty.notify();
            }
            if let Some(before) = before {
                ui.announce(before, Priority::Assertive);
            }
            settings.go(&mut ui, Target::Page("about"));
            assert_eq!(ui.announcement(), Some(spoken), "at turn: {at_turn}");
        }
    }

    #[test]
    fn a_refusal_that_its_page_keeps_waits_for_the_page_to_come_back() {
        for shown in [true, false] {
            let (mut settings, _, refused) = with_refused_mouse(false, true);
            let mut ui = settings.ui.take().expect("not started");
            settings.dirty.notify();
            if shown {
                let show = Show {
                    target: "about".to_owned(),
                    token: None,
                };
                settings.take_shows(&mut ui, &[show]);
            } else {
                settings.go(&mut ui, Target::Page("about"));
            }
            assert!(refused.get(), "the page has not shown it");
            assert_eq!(ui.announcement(), None);
            assert!(!settings.dirty.take(), "About is not drawn again for it");
            settings.go(&mut ui, Target::Page("mouse"));
            assert_eq!(ui.announcement(), Some(("Refused", Priority::Polite)));
        }
    }

    #[test]
    fn a_change_of_presence_redraws_the_landing_page_alone() {
        let drawn = |settings: &Settings, ui: &Ui| ui.widget(settings.page).children.clone();

        let (mut settings, present) = with_late_mouse(Target::Page("about"), true);
        let mut ui = settings.ui.take().expect("not started");
        let before = drawn(&settings, &ui);
        present.set(false);
        settings.follow_presence(&mut ui);
        assert!(!rows(&settings).contains(&Target::Page("mouse")));
        assert_eq!(drawn(&settings, &ui), before, "About is not drawn again");

        let (mut settings, present) = with_late_mouse(Target::Landing, true);
        let mut ui = settings.ui.take().expect("not started");
        let before = drawn(&settings, &ui);
        present.set(false);
        settings.follow_presence(&mut ui);
        assert_ne!(
            drawn(&settings, &ui),
            before,
            "the landing page's groups are drawn again"
        );
    }

    /// A page longer than its view, with the same controls wherever it stands.
    struct Long;

    impl pages::Page for Long {
        fn draw(&mut self, _: &Ctx, ui: &mut Ui, column: WidgetId) {
            let view = ui.scroll(column, 100.0);
            for n in 0..30 {
                ui.add(view, Kind::Button(format!("Button {n}")));
            }
        }
        fn refusal(&mut self) -> Option<String> {
            None
        }
        fn leave(&mut self) {}
    }

    #[test]
    fn a_page_keeps_its_place_when_drawn_anew_and_gives_it_to_no_other() {
        let mut settings = settings(Target::Landing);
        for (id, page) in &mut settings.pages {
            if ["keyboard", "mouse"].contains(id) {
                *page = Box::new(Long);
            }
        }
        let mut ui = settings.ui.take().expect("not started");
        let place = |settings: &Settings, ui: &Ui| {
            let view = ui.widget(settings.page).children[0];
            match ui.widget(view).kind {
                Kind::Scroll { offset, .. } => (offset, ui.focus().is_some()),
                _ => panic!("the page draws its view first"),
            }
        };
        settings.navigate(&mut ui, Target::Page("keyboard"));
        let view = ui.widget(settings.page).children[0];
        let last = ui.widget(view).children.last().copied();
        ui.set_focus(last);
        let left = place(&settings, &ui);
        assert!(left.0 > 0.0 && left.1, "{left:?}");

        settings.draw_page(&mut ui);
        assert_eq!(place(&settings, &ui), left, "the same page, drawn anew");
        settings.navigate(&mut ui, Target::Page("mouse"));
        assert_eq!(place(&settings, &ui), (0.0, false), "another page");
    }

    /// The model comes from a service that answers after the window is drawn.
    #[test]
    fn the_model_that_arrives_leaves_the_button_of_the_device_the_same() {
        let mut settings = settings(Target::Landing);
        let mut ui = settings.ui.take().expect("not started");
        let device = |settings: &Settings| {
            let mut links = settings.page_links.iter();
            links
                .find(|(_, to)| *to == Target::Page("about"))
                .map(|(id, _)| *id)
        };
        settings.draw_page(&mut ui);
        let focus = device(&settings);
        ui.set_focus(focus);
        assert!(focus.is_some() && ui.focus() == focus);
        settings.info.borrow_mut().model = Some("XPS 13".to_owned());
        settings.draw_page(&mut ui);
        assert_eq!(ui.focus(), device(&settings));
    }

    #[test]
    fn a_shown_page_that_goes_leaves_for_the_landing_page() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "athanor-settings-presence-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("a scratch directory");
        let (mut settings, present) = with_late_mouse(Target::Landing, true);
        settings.state_dir = Some(dir.clone());
        let mut ui = settings.ui.take().expect("not started");
        settings.navigate(&mut ui, Target::Page("mouse"));
        assert!(ui.selected(settings.nav).is_some(), "Mouse is selected");

        present.set(false);
        settings.follow_presence(&mut ui);
        assert_eq!(settings.current, Target::Landing);
        assert_eq!(ui.selected(settings.nav), None);
        assert!(!rows(&settings).contains(&Target::Page("mouse")));
        assert_eq!(
            window_state::load(&Registry::new(), &dir).expect("readable"),
            Some(Target::Landing),
            "a restart reopens the landing page"
        );
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    #[test]
    fn the_landing_page_leads_to_about_and_about_leads_nowhere() {
        let mut settings = settings(Target::Landing);
        assert!(settings.ui().is_some());
        assert!(settings
            .page_links
            .iter()
            .any(|(_, target)| *target == Target::Page("about")));
        let mut ui = settings.ui.take().expect("not started");
        settings.navigate(&mut ui, Target::Page("about"));
        assert_eq!(settings.current, Target::Page("about"));
        assert!(settings.page_links.is_empty(), "About is read-only");
    }

    #[test]
    fn every_navigation_writes_the_target_a_restart_reopens() {
        // A new directory of this run alone: `create_dir` refuses a path that already exists.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "athanor-settings-state-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("a scratch directory");
        let mut settings = settings(Target::Landing);
        settings.state_dir = Some(dir.clone());
        let mut ui = settings.ui.take().expect("not started");
        settings.navigate(&mut ui, Target::Page("about"));
        let registry = Registry::new();
        assert_eq!(
            window_state::load(&registry, &dir).expect("readable"),
            Some(Target::Page("about"))
        );
        settings.navigate(&mut ui, Target::Landing);
        assert_eq!(
            window_state::load(&registry, &dir).expect("readable"),
            Some(Target::Landing)
        );
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    #[test]
    fn the_landing_page_selects_no_sidebar_row() {
        let mut settings = settings(Target::Page("about"));
        let mut ui = settings.ui.take().expect("not started");
        assert!(ui.selected(settings.nav).is_some(), "About is selected");
        settings.navigate(&mut ui, Target::Landing);
        assert_eq!(ui.selected(settings.nav), None);
    }

    #[test]
    fn a_long_hardware_name_wraps_inside_the_window() {
        let mut settings = settings(Target::Landing);
        settings.about(info::Hardware {
            processor: None,
            memory: None,
            graphics: vec!["NVIDIA Corporation AD103 [GeForce RTX 4080 SUPER] ".repeat(4)],
            disk: None,
        });
        let mut ui = settings.ui.take().expect("not started");
        let (width, _) = ui.layout();
        settings.navigate(&mut ui, Target::Page("about"));
        assert_eq!(ui.layout().0, width, "the window keeps its width");
    }

    #[test]
    fn the_window_keeps_its_width_from_page_to_page() {
        use crate::gsettings::testing;
        use crate::pages::sysbus::fake::start;
        const SCHEMAS: &str = r#"<schemalist>
<schema id="org.gnome.system.locale" path="/org/gnome/system/locale/">
<key name="region" type="s"><default>''</default><summary>s</summary></key></schema>
<schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
<key name="clock-format" type="s"><default>'24h'</default><summary>s</summary></key></schema>
<schema id="org.gnome.desktop.calendar" path="/org/gnome/desktop/calendar/">
<key name="show-weekdate" type="b"><default>false</default><summary>s</summary></key></schema>
</schemalist>"#;
        // Region and Date and Time read the system bus: they get the fake one, so that no read
        // completes in another test's turn.
        let private = testing::private("window-width", &[("width.gschema.xml", SCHEMAS)], "/");
        let fake = start("window-width");
        let mut settings = settings(Target::Landing);
        for (id, page) in &mut settings.pages {
            match *id {
                "region" => {
                    *page = Box::new(pages::region::Region::new(
                        Some(fake.client.clone()),
                        Some(fake.client.clone()),
                        private.store(),
                        Some(Vec::new()),
                    ));
                }
                "datetime" => {
                    *page = Box::new(pages::datetime::DateTime::new(
                        Some(fake.client.clone()),
                        private.store(),
                    ));
                }
                _ => {}
            }
        }
        let mut ui = settings.ui.take().expect("not started");
        let (width, _) = ui.layout();
        // The pages drawn with no service, and Region and Date and Time on the fake bus.
        // Sound is absent without its service.
        for id in [
            "keyboard",
            "mouse",
            "power",
            "displays",
            "about",
            "appearance",
            "wallpaper",
            "desktop",
            "accessibility",
            "region",
            "datetime",
        ] {
            settings.navigate(&mut ui, Target::Page(id));
            assert!(settings.on_page(|_, _| {}), "{id} is not drawn");
            assert_eq!(ui.layout().0, width, "{id} changes the window's width");
        }
        settings.navigate(&mut ui, Target::Landing);
        assert_eq!(
            ui.layout().0,
            width,
            "the landing page is as wide as before"
        );
    }

    /// Every widget under `id` and `id` itself.
    fn under(ui: &Ui, id: WidgetId) -> Vec<WidgetId> {
        let mut all = vec![id];
        let mut at = 0;
        while let Some(&id) = all.get(at) {
            all.extend(&ui.widget(id).children);
            at += 1;
        }
        all
    }

    /// With "Large text" at its largest (1.5, 22 px) the window keeps one width, fits a
    /// 1080-high output at scale 1.5, and no page is cut at the side. Each page draws the
    /// rows of a machine that has what it reads.
    #[test]
    fn large_text_fits_every_page() {
        use crate::pages::test_harness::{on_context, settle, Models};

        // Set to measure in another language; unset, the pages speak English.
        if std::env::var_os(athanor_i18n::OVERRIDE_VARIABLE).is_some() {
            crate::i18n::init();
        }
        // Region and Date and Time come from their own tests, with the fake bus's answers.
        let (region, bus, _, _region) = pages::region::tests::ready("large");
        let time = crate::gsettings::testing::private(
            "large-time",
            &[(
                "datetime.gschema.xml",
                pages::datetime::tests::INTERFACE_SCHEMA,
            )],
            "/",
        );
        let (datetime, _) = pages::datetime::tests::ready_on(&bus, &time);
        let (backgrounds, wallpaper) = pages::wallpaper::tests::tree("large-wallpaper");
        let (sound, _, _sound) = pages::sound::tests::page("large", "/", &["freedesktop"]);
        let (power, _, _power) = pages::power::tests::page("large", "/");
        let (accessibility, _a11y) = pages::accessibility::tests::every_row("large-a11y");
        let (desktop, _, _desktop) = pages::desktop::tests::page("large-desktop", "/");
        let drawn: Vec<(&str, Box<dyn pages::Page>)> = vec![
            ("region", Box::new(region)),
            ("datetime", Box::new(datetime)),
            (
                "wallpaper",
                pages::wallpaper::on(backgrounds, wallpaper.store()),
            ),
            ("sound", Box::new(sound)),
            ("power", Box::new(power)),
            ("accessibility", Box::new(accessibility)),
            ("desktop", Box::new(desktop)),
            (
                "displays",
                Box::new(pages::displays::tests::two_outputs("large-displays")),
            ),
            ("mouse", Box::new(pages::mouse::tests::page("large-mouse"))),
            (
                "keyboard",
                Box::new(pages::keyboard::tests::LongLayouts(
                    pages::keyboard::tests::page_on("large-keyboard"),
                )),
            ),
        ];
        on_context(|context| {
            let models = Models::new();
            let mut settings =
                settings(Target::Landing).with_services(Some(models.services.clone()));
            let ids: Vec<&str> = drawn.iter().map(|(id, _)| *id).collect();
            for (id, page) in drawn {
                let at = settings.pages.iter_mut().find(|(at, _)| *at == id);
                at.expect("a page of the registry").1 = page;
            }
            let mut ui = settings.ui.take().expect("not started");
            settings.follow()(Appearance {
                font_size: 22.0,
                ..Appearance::default()
            });
            // The window draws its own title bar.
            ui.add_title_bar();
            settings.follow_appearance(&mut ui);
            let mut failures = Vec::new();
            // 1920 at the scale of 1.5, and of 1.75, and screens the list of pages just fits.
            for (wide, high) in [(1280.0, 720), (1097.0, 720), (1280.0, 820), (1280.0, 880)] {
                settings.follow_screens(&mut ui, (wide, look::room(high)));
                settings.navigate(&mut ui, Target::Landing);
                let (width, height) = ui.layout();
                // Less the 56 of the bar and the 72 of the dock (look.rs, `BESIDE_VIEW`).
                let most = high as f32 - 128.0;
                if width > wide || height > most {
                    failures.push(format!("landing: the window is {width} by {height}"));
                }
                for id in ids.iter().copied().chain(["about", "appearance"]) {
                    // The models answer once the page has asked for them.
                    settings.navigate(&mut ui, Target::Page(id));
                    models.audio.send_replace(pages::sound::tests::state());
                    models
                        .battery
                        .send_replace(pages::power::tests::on_battery());
                    settle(context);
                    settings.update(&mut ui, true);
                    settings.navigate(&mut ui, Target::Page(id));
                    let (page_width, height) = ui.layout();
                    if page_width != width || height > most {
                        failures.push(format!("{id}: the window is {page_width} by {height}"));
                    }
                    let cut = under(&ui, Ui::ROOT).into_iter().any(|widget| {
                        let rect = ui.widget(widget).rect;
                        rect.x < -0.5 || rect.x + rect.w > width + 0.5
                    });
                    if cut {
                        failures.push(format!("{id}: cut at the side"));
                    }
                }
            }
            assert!(failures.is_empty(), "{failures:#?}");
        });
    }

    /// The window at `font_size` on `target`, after its first turn on a screen `screen` logical
    /// pixels high, or before it. About is long enough to scroll.
    fn sized(target: Target, font_size: f32, screen: Option<i32>) -> (Settings, Ui) {
        let mut settings = settings(target);
        settings.about(info::Hardware {
            processor: None,
            memory: None,
            graphics: vec!["GPU".into(); 12],
            disk: None,
        });
        let mut ui = settings.ui.take().expect("not started");
        ui.add_title_bar();
        settings.follow()(Appearance {
            font_size,
            ..Appearance::default()
        });
        settings.follow_appearance(&mut ui);
        if let Some(screen) = screen {
            settings.follow_screens(&mut ui, (1280.0, look::room(screen)));
        }
        ui.layout();
        (settings, ui)
    }

    /// The scrolling view that holds `id`, if any.
    fn view_of(ui: &Ui, id: WidgetId) -> Option<WidgetId> {
        std::iter::successors(Some(id), |&at| ui.widget(at).parent)
            .find(|&at| matches!(ui.widget(at).kind, Kind::Scroll { .. }))
    }

    /// A screen that has the room changes nothing, at any text size, nor does a low one at the
    /// default size: the same widgets keep their place.
    #[test]
    fn a_screen_with_room_changes_nothing() {
        let normal = Appearance::default().font_size;
        let normals = [480, 600, 720, 1080].map(|screen| (normal, screen));
        let larges = [880, 1080, 1440].map(|screen| (22.0, screen));
        for (size, screen) in normals.into_iter().chain(larges) {
            let places = |(settings, ui): (Settings, Ui)| {
                assert_eq!(view_of(&ui, settings.nav), None, "the list does not scroll");
                let all = under(&ui, Ui::ROOT).into_iter();
                all.map(|id| format!("{:?}", ui.widget(id).rect))
                    .collect::<Vec<_>>()
            };
            // A low screen bounds About, which grows with its rows at any text size.
            let target = if screen >= 820 {
                Target::Page("about")
            } else {
                Target::Landing
            };
            assert_eq!(
                places(sized(target, size, Some(screen))),
                places(sized(target, size, None)),
                "{size} px on {screen}"
            );
        }
    }

    /// About, with no control to scroll it, is as high as its rows where the screen has the room.
    #[test]
    fn about_shows_all_its_rows_where_they_fit() {
        let mut most = 0.0_f32;
        for rows in 0..24 {
            let mut settings = settings_with_about(rows);
            let mut ui = settings.ui.take().expect("not started");
            settings.follow_screens(&mut ui, (1920.0, look::room(1080)));
            ui.layout();
            let all = under(&ui, settings.page);
            let last = ui.widget(*all.last().expect("a line")).rect.bottom();
            let view = view_of(&ui, *all.last().expect("a line")).expect("a view");
            let view = ui.widget(view).rect;
            if last - view.y <= 560.0 {
                most = most.max(last - view.y);
                assert!(last <= view.bottom() + 0.5, "{rows}: {last} in {view:?}");
            }
        }
        assert!(most > 440.0, "{most} at most");
    }

    fn settings_with_about(rows: usize) -> Settings {
        let mut settings = settings(Target::Landing);
        settings.about(info::Hardware {
            processor: None,
            memory: None,
            graphics: vec!["GPU".into(); rows],
            disk: None,
        });
        let mut ui = settings.ui.take().expect("not started");
        settings.navigate(&mut ui, Target::Page("about"));
        settings.ui = Some(ui);
        settings
    }

    /// The Mouse page at the largest text on a screen `screen` high.
    fn sized_mouse(name: &str, screen: i32) -> (Settings, Ui) {
        let (mut settings, mut ui) = sized(Target::Landing, 22.0, Some(screen));
        let mut pages = settings.pages.iter_mut();
        let mouse = pages.find(|(id, _)| *id == "mouse").expect("a page");
        mouse.1 = Box::new(pages::mouse::tests::page(name));
        settings.navigate(&mut ui, Target::Page("mouse"));
        ui.layout();
        (settings, ui)
    }

    /// On 720 with "Large text" the list of pages scrolls: Tab reaches it, End its last page,
    /// which comes into view, and the list keeps its name and its rows.
    #[test]
    fn the_last_page_of_the_list_comes_into_view() {
        // The first view selects no page: a selected one is brought into view.
        let (settings, mut ui) = sized(Target::Landing, 22.0, Some(720));
        let view = view_of(&ui, settings.nav).expect("the list scrolls");
        let last = settings.nav_rows.last().expect("a page").0;
        let bottom = |ui: &Ui, id| ui.widget(id).rect.bottom();
        assert!(
            bottom(&ui, last) > bottom(&ui, view),
            "out of view at first"
        );
        ui.set_focus(Some(settings.search));
        ui.key(athanor_sal::Key::Tab);
        assert!(settings
            .nav_rows
            .iter()
            .any(|(row, _)| ui.focus() == Some(*row)));
        ui.key(athanor_sal::Key::End);
        ui.layout();
        assert_eq!(ui.focus(), Some(last));
        assert!(bottom(&ui, last) <= bottom(&ui, view) + 0.5, "in view");
        assert!(matches!(&ui.widget(settings.nav).kind, Kind::List { .. }));
        assert_eq!(ui.widget(settings.nav).children.len(), {
            let (settings, ui) = sized(Target::Landing, 22.0, None);
            ui.widget(settings.nav).children.len()
        });
    }

    /// A screen that comes or goes while the window is open keeps the focus, the selected row and
    /// the page's place, and the window takes the new height.
    #[test]
    fn another_screen_keeps_the_place_in_the_list() {
        let (mut settings, mut ui) = sized(Target::Page("about"), 22.0, Some(1080));
        let last = settings.nav_rows.len() - 1;
        ui.set_focus(Some(settings.nav_rows[last].0));
        let tall = ui.layout().1;
        let offset = |settings: &Settings, ui: &Ui| {
            under(ui, settings.page)
                .into_iter()
                .find_map(|id| match ui.widget(id).kind {
                    Kind::Scroll { offset, .. } => Some((id, offset)),
                    _ => None,
                })
                .expect("the page scrolls")
        };
        let rect = ui.widget(offset(&settings, &ui).0).rect;
        ui.pointer_axis(rect.x + 1.0, rect.y + 1.0, 20.0);
        ui.layout();
        let place = offset(&settings, &ui).1;
        assert!(place > 0.0, "the page is scrolled");
        let selected = settings.current_row();
        assert_eq!(ui.selected(settings.nav), selected);
        for (screen, low) in [(720, true), (1080, false)] {
            settings.follow_screens(&mut ui, (1280.0, look::room(screen)));
            assert_eq!(ui.layout().1 < tall, low, "{screen}");
            assert_eq!(view_of(&ui, settings.nav).is_some(), low, "{screen}");
            let row = settings.nav_rows[last].0;
            assert_eq!(ui.focus(), Some(row), "{screen}");
            assert_eq!(ui.selected(settings.nav), settings.current_row());
            assert_eq!(offset(&settings, &ui).1, place, "{screen}");
            if let Some(view) = view_of(&ui, row) {
                let bottom = |id| ui.widget(id).rect.bottom();
                assert!(bottom(row) <= bottom(view) + 0.5, "the row is in view");
            }
        }
        assert_eq!(ui.layout().1, tall);
    }

    /// About has no control to focus: Page Down and Page Up scroll it to its last line and
    /// back, wherever the focus is, and leave the other pages, and one that fits, their keys.
    #[test]
    fn a_page_of_text_scrolls_from_the_keyboard() {
        let (settings, mut ui) = sized(Target::Page("about"), 22.0, Some(720));
        let within = under(&ui, settings.page).into_iter();
        let view = within
            .clone()
            .find(|&id| matches!(ui.widget(id).kind, Kind::Scroll { .. }))
            .expect("it scrolls");
        let last = within.last().expect("a line");
        let bottom = |ui: &Ui, id| ui.widget(id).rect.bottom();
        let first = bottom(&ui, last);
        assert!(first > bottom(&ui, view), "out of view at first");
        for _ in 0..20 {
            let taken = settings.scroll_page(&mut ui, true);
            assert!(taken, "the list of pages never takes the key");
        }
        assert!(bottom(&ui, last) <= bottom(&ui, view) + 0.5, "in view");
        for _ in 0..20 {
            settings.scroll_page(&mut ui, false);
        }
        assert_eq!(bottom(&ui, last), first);

        let landing = sized(Target::Landing, 22.0, Some(720));
        for (settings, mut ui) in [landing, sized_mouse("keys", 720)] {
            assert!(!settings.scroll_page(&mut ui, true), "it has controls");
        }
        let mut settings = settings_with_about(0);
        let mut ui = settings.ui.take().expect("not started");
        ui.layout();
        assert!(!settings.scroll_page(&mut ui, true), "it fits");
    }

    /// A slider dragged when the screen changes is still under the pointer.
    #[test]
    fn another_screen_keeps_a_slider_under_the_pointer() {
        use athanor_sal::PointerButton::Primary;

        let (mut settings, mut ui) = sized_mouse("dragged", 1080);
        let slider = |settings: &Settings, ui: &Ui| {
            let mut all = under(ui, settings.page).into_iter();
            all.find(|&id| matches!(ui.widget(id).kind, Kind::Slider(_)))
        };
        let id = slider(&settings, &ui).expect("the pointer's speed");
        let rect = ui.widget(id).rect;
        let middle = rect.y + rect.h / 2.0;
        ui.pointer_press(rect.x + rect.w / 2.0, middle, Primary);
        let before = ui.value(id);
        settings.follow_screens(&mut ui, (1280.0, look::room(720)));
        ui.layout();
        ui.pointer_motion(rect.x + rect.w * 0.9, middle);
        let id = slider(&settings, &ui).expect("still there");
        assert!(ui.value(id) > before, "the drag goes on");
    }

    /// A lower screen leaves the control with the focus in view, wherever it is in the page.
    #[test]
    fn another_screen_keeps_the_focus_in_view() {
        let (settings, ui) = sized_mouse("in-view", 1080);
        let controls = |settings: &Settings, ui: &Ui| {
            let all = under(ui, settings.page).into_iter();
            all.filter(|&id| ui.widget(id).is_focusable())
                .collect::<Vec<_>>()
        };
        let count = controls(&settings, &ui).len();
        assert!(count > 0, "the page has controls");
        for at in 0..count {
            let (mut settings, mut ui) = sized_mouse("in-view", 1080);
            ui.set_focus(Some(controls(&settings, &ui)[at]));
            settings.follow_screens(&mut ui, (1280.0, look::room(720)));
            ui.layout();
            let focus = ui.focus().expect("a control has the focus");
            assert_eq!(focus, controls(&settings, &ui)[at]);
            let view = view_of(&ui, focus).expect("the page scrolls");
            let (view, rect) = (ui.widget(view).rect, ui.widget(focus).rect);
            let seen = rect.y >= view.y - 0.5 && rect.bottom() <= view.bottom() + 0.5;
            assert!(seen, "control {at}: {rect:?} in {view:?}");
        }
    }

    /// The person who scrolled away from the focus stays where they are.
    #[test]
    fn another_appearance_leaves_the_person_where_they_scrolled() {
        let (mut settings, mut ui) = sized_mouse("in-view", 600);
        let all = under(&ui, settings.page).into_iter();
        let first = all.into_iter().find(|&id| ui.widget(id).is_focusable());
        ui.set_focus(first);
        let focus = ui.focus().expect("a control has the focus");
        let view = ui
            .widget(view_of(&ui, focus).expect("the page scrolls"))
            .rect;
        let (x, y) = (view.x + view.w / 2.0, view.y + view.h / 2.0);
        ui.pointer_axis(x, y, 10_000.0);
        assert!(!in_view(&ui, focus), "scrolled away");
        settings.appearance.set(Some(Appearance::default()));
        settings.follow_appearance(&mut ui);
        ui.layout();
        assert!(!in_view(&ui, ui.focus().expect("the focus")), "left there");
    }

    /// A write refused during a drag ends it, or each step would be refused and told again.
    #[test]
    fn a_refused_write_ends_the_drag() {
        struct Fake(Rc<Cell<Option<WidgetId>>>, Rc<Cell<bool>>);
        impl pages::Page for Fake {
            fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
                let slider =
                    crate::row::slider(ui, column, ctx.look, "Speed", None, 0.0, 9.0, 1.0, 4.0);
                self.0.set(slider);
            }
            fn refusal(&mut self) -> Option<String> {
                self.1.take().then(|| "refused".to_owned())
            }
            fn leave(&mut self) {}
        }
        for refused in [false, true] {
            let (slider, refusal) = (Rc::new(Cell::new(None)), Rc::new(Cell::new(false)));
            let mut settings = settings(Target::Landing);
            let mut pages = settings.pages.iter_mut();
            let page = pages.find(|(id, _)| *id == "power").expect("a page");
            page.1 = Box::new(Fake(slider.clone(), refusal.clone()));
            let mut ui = settings.ui.take().expect("the window's widgets");
            settings.navigate(&mut ui, Target::Page("power"));
            ui.layout();
            let rect = ui.widget(slider.get().expect("a slider")).rect;
            let (x, y) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
            ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
            refusal.set(refused);
            settings.draw_page(&mut ui);
            ui.pointer_motion(rect.x + rect.w * 0.95, y);
            let value = ui.value(slider.get().expect("a slider"));
            assert_eq!(value == Some(4.0), refused, "{value:?}");
        }
    }

    /// A search typed when the screen changes stays, with its hits in the list.
    #[test]
    fn another_screen_keeps_the_search() {
        let (mut settings, mut ui) = sized(Target::Landing, 22.0, Some(1080));
        ui.set_focus(Some(settings.search));
        let _edited = ui.set_field_text(settings.search, "mouse");
        settings.fill_nav(&mut ui, "mouse");
        let hits = settings.nav_rows.len();
        settings.follow_screens(&mut ui, (1280.0, look::room(720)));
        assert_eq!(ui.field_text(settings.search).as_deref(), Some("mouse"));
        assert_eq!(ui.focus(), Some(settings.search));
        assert_eq!(settings.nav_rows.len(), hits);
    }

    /// The widgets under `id`, one line each, indented by depth: what each is and shows, and
    /// its text's weight and scale. Rects are left out: they follow the fonts installed.
    fn outline(ui: &Ui, id: WidgetId, depth: usize, out: &mut String) {
        let widget = ui.widget(id);
        let style = widget.text_style();
        let kind = match &widget.kind {
            Kind::Label(text) => format!("Label({text:?})"),
            Kind::Group(name) => format!("Group({name:?})"),
            Kind::Row => "Row".to_owned(),
            _ => "another kind".to_owned(),
        };
        out.push_str(&format!(
            "{}{kind} {}@{:.3}\n",
            "  ".repeat(depth),
            style.weight,
            style.scale
        ));
        for &child in &widget.children {
            outline(ui, child, depth + 1, out);
        }
    }

    const ABOUT: &str = "\
Label(\"About\") 700@1.360
Group(\"Device\") 400@1.000
  Label(\"Device\") 600@0.885
  Row 400@1.000
    Label(\"Device name\") 400@0.885
    Label(\"Desk\") 400@1.000
  Row 400@1.000
    Label(\"Manufacturer\") 400@0.885
    Label(\"Maker\") 400@1.000
  Row 400@1.000
    Label(\"Model\") 400@0.885
    Label(\"Model 7\") 400@1.000
Group(\"System\") 400@1.000
  Label(\"System\") 600@0.885
  Row 400@1.000
    Label(\"System\") 400@0.885
    Label(\"Athanor 1.0\") 400@1.000
  Row 400@1.000
    Label(\"System integrity\") 400@0.885
    Label(\"Checking…\") 400@1.000
Group(\"Hardware\") 400@1.000
  Label(\"Hardware\") 600@0.885
  Row 400@1.000
    Label(\"Processor\") 400@0.885
    Label(\"CPU 8 cores\") 400@1.000
  Row 400@1.000
    Label(\"Graphics\") 400@0.885
    Label(\"GPU A\") 400@1.000
  Row 400@1.000
    Label(\"Graphics\") 400@0.885
    Label(\"GPU B\") 400@1.000
  Row 400@1.000
    Label(\"Disk capacity\") 400@0.885
    Label(\"512 GB\") 400@1.000
";

    #[test]
    fn about_draws_its_rows_in_order_and_skips_the_values_not_read() {
        let mut settings = settings(Target::Landing);
        settings.system = Some("Athanor 1.0".into());
        settings.about(info::Hardware {
            processor: Some("CPU 8 cores".into()),
            memory: None,
            graphics: vec!["GPU A".into(), "GPU B".into()],
            disk: Some("512 GB".into()),
        });
        {
            let mut info = settings.info.borrow_mut();
            info.pretty_hostname = Some("Desk".into());
            info.vendor = Some("Maker".into());
            info.model = Some("Model 7".into());
        }
        let mut ui = settings.ui.take().expect("not started");
        settings.navigate(&mut ui, Target::Page("about"));
        let mut drawn = String::new();
        // The title, then the groups, which scroll under it.
        let [title, view] = ui.widget(settings.page).children[..] else {
            panic!("a title and a view");
        };
        outline(&ui, title, 0, &mut drawn);
        for &child in &ui.widget(ui.widget(view).children[0]).children {
            outline(&ui, child, 0, &mut drawn);
        }
        assert_eq!(drawn, ABOUT);
    }

    #[test]
    fn a_reopened_page_is_built_after_the_connection_inside_the_marker() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "athanor-settings-reopen-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("a scratch directory");
        let registry = Registry::new();
        window_state::save(&dir, Target::Page("about")).expect("a crashed run's state");
        let mut settings = Settings::new(
            Registry::new(),
            crate::look::look(&Appearance::default()),
            false,
            First::Reopen(Target::Page("about")),
            Rc::default(),
            Rc::default(),
            Some(dir.clone()),
        );
        let marker = dir.join(window_state::MARKER);
        // Before the compositor answers, nothing is built and the state is kept.
        assert!(!marker.exists());
        assert!(settings.page_links.is_empty());
        assert_eq!(
            window_state::load(&registry, &dir).expect("readable"),
            Some(Target::Page("about"))
        );
        let mut started = settings.start();
        assert_eq!(started.len(), 1);
        assert!(
            marker.exists(),
            "the reopened page is drawn inside the marker"
        );
        let (ui, _) = started.first_mut().expect("the window");
        assert!(
            ui.selected(settings.nav).is_some(),
            "About is built and selected"
        );
        settings.end_reopen();
        assert!(!marker.exists(), "its first frame removes the marker");
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    #[test]
    fn a_closed_window_keeps_the_process_and_the_next_show_builds_a_new_one() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "athanor-settings-resident-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("a scratch directory");
        let registry = Registry::new();
        let state = || window_state::load(&registry, &dir).expect("readable");
        window_state::save(&dir, Target::Landing).expect("a crashed run's state");
        let mut settings = Settings::new(
            Registry::new(),
            crate::look::look(&Appearance::default()),
            false,
            First::Reopen(Target::Landing),
            Rc::default(),
            Rc::default(),
            Some(dir.clone()),
        );
        assert!(
            !settings.close_ends_run(),
            "closing the window does not end the run"
        );
        let first = settings.start();
        let (ui, _) = first.first().expect("the window");
        let first_nav = settings.nav;
        assert!(
            ui.selected(first_nav).is_none(),
            "the landing page selects no row"
        );
        let marker = dir.join(window_state::MARKER);
        assert!(
            marker.exists(),
            "the reopened page is drawn inside the marker"
        );

        settings.close_window();
        assert_eq!(state(), None, "a crash with no window open reopens none");
        assert!(
            !marker.exists(),
            "a page closed before its first frame leaves no marker"
        );

        let next = settings.window_at(Target::Page("about"));
        assert!(
            next.selected(settings.nav).is_some(),
            "the new window's own sidebar selects About"
        );
        assert_eq!(state(), Some(Target::Page("about")));
        assert!(
            !marker.exists(),
            "only a page reopened after a crash is marked"
        );
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    #[test]
    fn a_close_ends_the_window_before_its_first_frame_and_on_its_own_surface_only() {
        assert!(
            closes_window(None, 7),
            "before the first frame any surface is the window"
        );
        assert!(closes_window(Some(7), 7));
        assert!(
            !closes_window(Some(7), 8),
            "a dialog's Close leaves the window open"
        );
    }

    #[test]
    fn with_services_keeps_reopen_pending_and_refreshes_the_sidebar() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock after 1970")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "athanor-settings-services-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).expect("a scratch directory");
        let settings = Settings::new(
            Registry::new(),
            crate::look::look(&Appearance::default()),
            false,
            First::Reopen(Target::Page("about")),
            Rc::default(),
            Rc::default(),
            Some(dir.clone()),
        )
        .with_services(None);
        assert!(
            settings.reopening,
            "with_services must not start drawing a reopened page"
        );
        assert!(!dir.join(window_state::MARKER).exists());
        assert!(!settings.nav_rows.is_empty(), "sidebar stays populated");
        std::fs::remove_dir_all(&dir).expect("cleaned up");
    }

    /// M1f: the open window takes the appearance it is told of, and keeps its search.
    #[test]
    fn the_open_window_follows_the_appearance() {
        let mut settings = settings(Target::Page("about"));
        let follow = settings.follow();
        let mut ui = settings.ui.take().expect("the window's widgets");
        let _edited = ui.set_field_text(settings.search, "theme");
        let dark = Appearance {
            dark: true,
            high_contrast: true,
            ..Appearance::default()
        };
        follow(dark);
        settings.follow_appearance(&mut ui);
        let wanted = crate::look::look(&dark).theme;
        assert_eq!(format!("{:?}", ui.theme), format!("{wanted:?}"));
        assert_eq!(ui.field_text(settings.search).as_deref(), Some("theme"));
    }

    fn children_labels(ui: &Ui, parent: WidgetId) -> Vec<String> {
        let mut all = vec![parent];
        let mut at = 0;
        while let Some(&id) = all.get(at) {
            all.extend(&ui.widget(id).children);
            at += 1;
        }
        all.into_iter()
            .filter_map(|id| match &ui.widget(id).kind {
                Kind::Label(text) => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// M19f: the search says when nothing is found. Its placeholder is checked by the scene.
    #[test]
    fn a_search_that_finds_nothing_says_so() {
        let mut settings = settings(Target::Landing);
        let mut ui = settings.ui.take().expect("the window's widgets");
        settings.fill_nav(&mut ui, "zzzz");
        assert_eq!(children_labels(&ui, settings.nav), ["No results"]);
        assert_eq!(ui.announcement().map(|(text, _)| text), Some("No results"));
    }

    /// A sidebar filled again for another reason than an edit says nothing.
    #[test]
    fn only_an_edited_search_says_that_it_finds_nothing() {
        let mut settings = settings(Target::Landing);
        let mut ui = settings.ui.take().expect("the window's widgets");
        let _edited = ui.set_field_text(settings.search, "zzzz");
        settings.fill_nav(&mut ui, "zzzz");
        ui.announce("since", Priority::Polite);
        settings.appearance.set(Some(Appearance::default()));
        settings.follow_appearance(&mut ui);
        assert_eq!(children_labels(&ui, settings.nav), ["No results"]);
        assert_eq!(ui.announcement().map(|(text, _)| text), Some("since"));
    }

    /// M21f: the user's card names the user before, or without, AccountsService's answer.
    #[test]
    fn the_account_card_names_the_user_without_an_answer() {
        let settings = settings(Target::Landing);
        let ui = settings.ui().expect("the window's widgets");
        let name = glib::user_name().to_string_lossy().into_owned();
        assert!(children_labels(ui, settings.page).contains(&name));
    }

    /// A window on the Power section `idle` of a page whose second button it is, and that button
    /// as last drawn.
    fn on_a_section() -> (Settings, Ui, Rc<Cell<Option<WidgetId>>>) {
        struct Fake(Rc<Cell<Option<WidgetId>>>);
        impl pages::Page for Fake {
            fn draw(&mut self, _: &Ctx, ui: &mut Ui, column: WidgetId) {
                let _first = ui.add(column, Kind::Button("other".to_owned()));
                self.0
                    .set(Some(ui.add(column, Kind::Button("idle".to_owned()))));
            }
            fn section(&self, id: &str) -> Option<WidgetId> {
                (id == "idle").then(|| self.0.get()).flatten()
            }
            fn refusal(&mut self) -> Option<String> {
                None
            }
            fn leave(&mut self) {}
        }
        let mut settings = settings(Target::Landing);
        let button = Rc::new(Cell::new(None));
        if let Some((_, page)) = settings.pages.iter_mut().find(|(id, _)| *id == "power") {
            *page = Box::new(Fake(button.clone()));
        }
        let mut ui = settings.ui.take().expect("the window's widgets");
        settings.navigate(&mut ui, Target::Section("power", "idle"));
        (settings, ui, button)
    }

    /// M20f: a target that names a section focuses its first control.
    #[test]
    fn a_section_target_focuses_the_sections_first_control() {
        let (_, ui, button) = on_a_section();
        assert!(button.get().is_some());
        assert_eq!(ui.focus(), button.get());
    }

    /// A9f: a page drawn again keeps the focus, whatever draws it again.
    fn keeps_the_focus(redraw: impl FnOnce(&mut Settings, &mut Ui)) {
        let (mut settings, mut ui, button) = on_a_section();
        let before = button.get();
        redraw(&mut settings, &mut ui);
        assert_ne!(button.get(), before, "the page is not drawn again");
        assert_eq!(ui.focus(), button.get(), "the focus is lost");
    }

    #[test]
    fn a_section_keeps_its_focus_when_the_identity_is_read() {
        keeps_the_focus(|settings, ui| {
            settings.info.borrow_mut().changed = true;
            settings.update(ui, true);
        });
    }

    #[test]
    fn a_page_keeps_its_focus_on_an_appearance_change() {
        keeps_the_focus(|settings, ui| {
            settings.appearance.set(Some(Appearance::default()));
            settings.follow_appearance(ui);
        });
    }

    #[test]
    fn a_page_keeps_its_focus_on_a_change_made_elsewhere() {
        keeps_the_focus(|settings, ui| {
            settings.stale.borrow_mut().insert("power");
            settings.update(ui, true);
        });
    }

    /// M18f: the sidebar keeps a width of its own, narrower than the page.
    #[test]
    fn the_sidebar_is_narrower_than_the_page() {
        for first in [Target::Landing, Target::Page("about")] {
            let settings = settings(first);
            let ui = settings.ui().expect("the window's widgets");
            let side = ui.widget(settings.nav).rect.w;
            let page = ui.widget(settings.page).rect.w;
            assert!(side < page / 2.0, "sidebar {side}, page {page}");
        }
    }

    /// The search and the list under it end together, also where a larger text or a longer
    /// language makes the list wider than a field.
    #[test]
    fn the_search_is_as_wide_as_the_list_of_pages() {
        // Set to measure in another language; unset, the pages speak English.
        if std::env::var_os(athanor_i18n::OVERRIDE_VARIABLE).is_some() {
            crate::i18n::init();
        }
        let widths = [Appearance::default().font_size, 22.0].map(|size| {
            let (settings, ui) = sized(Target::Landing, size, None);
            [settings.search, settings.nav].map(|id| ui.widget(id).rect.w)
        });
        println!("search and list, default and largest text: {widths:?}");
        for [search, list] in widths {
            assert_eq!(search, list, "{widths:?}");
        }
    }
}
