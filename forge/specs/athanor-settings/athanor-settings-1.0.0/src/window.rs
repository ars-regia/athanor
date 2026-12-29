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
    Application, Event, Kind, Priority, Shell, SurfaceId, Ui, WidgetId, WindowButton,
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
const WIDTH: f32 = 1040.0;

/// The window's frame: the sidebar, with its search and its list of pages, and the page beside
/// it, returned as the window, the search, the list and the page.
fn frame(look: &Look, rtl: bool) -> (Ui, WidgetId, WidgetId, WidgetId) {
    let mut ui = Ui::new(&tr("Settings"), look.theme.clone(), rtl);
    ui.min_width = WIDTH;
    ui.min_height = 560.0;
    // SL3's split: the sidebar at its own width, the page taking the rest.
    // ponytail: no collapse into one column below 600 px, the window keeps its widgets' size.
    let body = ui.inline(Ui::ROOT, [0.0, 0.0]);
    ui.set_spacing(body, Some(look.theme.section_gap));
    let side = ui.add(body, Kind::Column);
    let search = ui.field(side, &tr("Search settings"), "");
    ui.set_placeholder(search, &tr("Search settings"));
    let nav = ui.list(side, &tr("Pages"));
    let page = ui.add(body, Kind::Column);
    ui.set_fill(page, true);
    (ui, search, nav, page)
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
        let (mut ui, search, nav, page) = frame(&look, rtl);
        let mut settings = Self {
            registry,
            look,
            rtl,
            ui: None,
            window: None,
            closed: false,
            opening_token: None,
            search,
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
        if let Some(row) = self.current_row() {
            let _changed = ui.select_row(row);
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
        self.look = look::look(&appearance);
        ui.theme = self.look.theme.clone();
        self.refill_nav(ui);
        self.draw_page(ui);
    }

    fn draw_page(&mut self, ui: &mut Ui) {
        ui.remove_children(self.page);
        self.page_links.clear();
        let column = self.page;
        let drawn = self.on_page(|page, ctx| {
            page.draw(ctx, ui, column);
            if let Some(refusal) = pages::refusals(page) {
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
        let (mut ui, search, nav, page) = frame(&self.look, self.rtl);
        (self.search, self.nav, self.page) = (search, nav, page);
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
        if self.closed {
            let Some((target, token)) = take_show(&self.registry, &self.shows) else {
                return;
            };
            // Read again, as each start read them: they may have changed while no window was open.
            // The last window's answers go first, so the new one never draws a trust state or a
            // name read before it, and shows "Not verified" until the service answers again.
            self.look = look::look(&Appearance::read());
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
        self.follow_presence(ui);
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
        for &child in &ui.widget(settings.page).children {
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
}
