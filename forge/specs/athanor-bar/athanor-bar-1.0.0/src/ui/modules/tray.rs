//! The tray of the toolkit bar (doc_bar.md BR5), as `ui/tray.rs` and `ui/menu.rs` drew the GTK
//! one: the host of `org.kde.StatusNotifierWatcher` and one button per item that is not
//! Passive, in a group named "System tray". Left click activates (or opens the menu of an
//! `ItemIsMenu` item, or of one that does not implement `Activate`), middle click is
//! `SecondaryActivate`, right click, Shift+F10 and the Menu key open the menu, the wheel is
//! `Scroll`. The menu is `com.canonical.dbusmenu`, bounded by `dbusmenu::parse_layout`, and
//! drawn with the toolkit's menu entries: checks, radios, submenus, separators and disabled
//! rows. One host per bar, shared by every surface's row.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use athanor_bar::dbusmenu::{self, Entry, Layout, Toggle};
use athanor_bar::i18n::tr;
use athanor_bar::tray::{self as sni, Item, Status, MAX_ITEMS};
use athanor_sal::{Event, Image, Key, Kind, Theme, Ui, WidgetId};
use gio::prelude::*;

use super::{Cx, Module, Reply, Start, Wake, Wakeup, ICON};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const MENU: &str = "com.canonical.dbusmenu";
const TIMEOUT_MS: i32 = 5000;
/// A menu opens after at most four calls (AboutToShow, GetLayout, AboutToShowGroup,
/// GetLayout): a slow or hostile item holds a click for four seconds at most (ruling 9).
const MENU_TIMEOUT_MS: i32 = 1000;
/// At most one refetch per open menu in this time, however fast the item signals.
const REFETCH_GAP: Duration = Duration::from_millis(250);
/// The device pixels a pixmap is chosen for: 16 logical pixels up to scale 2.
const WANTED_PX: u32 = 32;
/// The waits before an item's properties are asked for again after a failure: an application
/// registers its item before it is ready to answer for it. After the last one, an item is read
/// at its next signal.
const RETRIES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];
const FALLBACK: &str = "application-x-executable-symbolic";

struct Known {
    id: String,
    service: String,
    path: String,
    item: Option<Item>,
    fetching: bool,
    again: bool,
    /// The waits used since the last read that answered.
    failures: usize,
    /// Held while a read waits for its time; without it, the wait ends in nothing.
    retry: Option<Rc<()>>,
    _subscription: gio::SignalSubscription,
}

/// Where an item's menu answers.
#[derive(Clone)]
struct Target {
    connection: gio::DBusConnection,
    service: String,
    path: String,
}

impl Target {
    async fn call(&self, method: &str, args: glib::Variant) -> Result<glib::Variant, glib::Error> {
        self.connection
            .call_future(
                Some(&self.service),
                &self.path,
                MENU,
                method,
                Some(&args),
                None,
                gio::DBusCallFlags::NONE,
                MENU_TIMEOUT_MS,
            )
            .await
    }
}

async fn layout(target: &Target) -> Option<Layout> {
    let args = (0i32, -1i32, Vec::<String>::new()).to_variant();
    match target.call("GetLayout", args).await {
        Ok(reply) => {
            let layout = dbusmenu::parse_layout(&reply);
            if layout.is_none() {
                tracing::warn!(
                    reply_type = reply.type_().as_str(),
                    "a tray menu answered GetLayout with an unexpected type"
                );
            }
            layout
        }
        Err(err) => {
            tracing::warn!(error = %err, "a tray menu did not give its layout");
            None
        }
    }
}

/// The layout, fetched once more when `AboutToShowGroup` says a submenu changed.
async fn fetch(target: &Target) -> Option<Layout> {
    let first = layout(target).await?;
    if first.submenus.is_empty() {
        return Some(first);
    }
    match target
        .call("AboutToShowGroup", (first.submenus.clone(),).to_variant())
        .await
    {
        Ok(reply) => {
            let updates = reply
                .try_child_value(0)
                .and_then(|ids| ids.get::<Vec<i32>>())
                .unwrap_or_default();
            if updates.is_empty() {
                Some(first)
            } else {
                layout(target).await.or(Some(first))
            }
        }
        Err(err) => {
            tracing::debug!(error = %err, "a tray menu does not implement AboutToShowGroup");
            Some(first)
        }
    }
}

/// The menu asked for, from the request to its close.
#[derive(Default)]
struct MenuState {
    /// The item whose menu is asked for or shown.
    item: Option<String>,
    target: Option<Target>,
    /// Bumped by every request and close: a reply for an earlier one is dropped.
    generation: u64,
    /// The layout last fetched for this request.
    layout: Option<Layout>,
    /// Bumped by every layout fetched: the open menu is drawn again.
    revision: u64,
    /// The popover shows it.
    shown: bool,
    subscriptions: Vec<gio::SignalSubscription>,
    refetching: bool,
    again: bool,
}

/// The host and the menu, shared by the bar's sources and the module.
struct Host {
    me: Weak<Host>,
    wake: Wake,
    connection: RefCell<Option<gio::DBusConnection>>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    known: RefCell<Vec<Known>>,
    /// Bumped on every watcher change: replies for an earlier watcher are dropped.
    generation: Cell<u64>,
    /// Bumped on every change of the items: the buttons are drawn again.
    version: Cell<u64>,
    /// The captures asked for the menu before any item was listed.
    pending_open: Cell<bool>,
    /// The menu's layout came for a press: the bar opens it (`Module::wants_open`).
    open_asked: Cell<bool>,
    menu: RefCell<MenuState>,
}

impl Host {
    fn start(wake: &Wake) -> Rc<Host> {
        Rc::new_cyclic(|me: &Weak<Host>| {
            let (appeared, vanished) = (me.clone(), me.clone());
            // The watch lives as long as the process: gio 0.22 cannot name the id's type, and
            // dropping it does not unwatch.
            let _watch = gio::bus_watch_name(
                gio::BusType::Session,
                WATCHER,
                gio::BusNameWatcherFlags::NONE,
                move |connection, _, owner| {
                    if let Some(host) = appeared.upgrade() {
                        host.appeared(connection, owner);
                    }
                },
                move |_, _| {
                    if let Some(host) = vanished.upgrade() {
                        host.reset();
                        host.changed();
                    }
                },
            );
            Host {
                me: me.clone(),
                wake: wake.clone(),
                connection: RefCell::new(None),
                subscriptions: RefCell::new(Vec::new()),
                known: RefCell::new(Vec::new()),
                generation: Cell::new(0),
                version: Cell::new(0),
                pending_open: Cell::new(false),
                open_asked: Cell::new(false),
                menu: RefCell::new(MenuState::default()),
            }
        })
    }

    fn appeared(&self, connection: gio::DBusConnection, owner: &str) {
        self.reset();
        let generation = self.generation.get();
        let subscriptions = [
            ("StatusNotifierItemRegistered", true),
            ("StatusNotifierItemUnregistered", false),
        ]
        .into_iter()
        .map(|(member, registered)| {
            let me = self.me.clone();
            connection.subscribe_to_signal(
                Some(owner),
                Some(WATCHER),
                Some(member),
                Some(WATCHER_PATH),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let Some(host) = me.upgrade() else {
                        return;
                    };
                    let Some((id,)) = signal.parameters.get::<(String,)>() else {
                        tracing::warn!(
                            member,
                            "the tray watcher sent a signal with an unexpected type"
                        );
                        return;
                    };
                    if registered {
                        host.add(&id);
                    } else {
                        host.known.borrow_mut().retain(|known| known.id != id);
                    }
                    host.changed();
                },
            )
        })
        .collect();
        self.subscriptions.replace(subscriptions);
        self.connection.replace(Some(connection.clone()));
        let (me, owner) = (self.me.clone(), owner.to_owned());
        glib::spawn_future_local(async move {
            let unique = connection
                .unique_name()
                .map(|name| name.to_string())
                .unwrap_or_default();
            if let Err(err) = connection
                .call_future(
                    Some(&owner),
                    WATCHER_PATH,
                    WATCHER,
                    "RegisterStatusNotifierHost",
                    Some(&(unique,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await
            {
                tracing::warn!(error = %err, "the tray watcher did not register the bar as its host");
            }
            let current = || {
                me.upgrade()
                    .filter(|host| host.generation.get() == generation)
            };
            let parameters = (WATCHER, "RegisteredStatusNotifierItems").to_variant();
            // A watcher that left is not asked again: its successor starts a new generation.
            let reply = super::ask_until(
                "the tray watcher's list of items",
                || {
                    connection.call_future(
                        Some(&owner),
                        WATCHER_PATH,
                        PROPERTIES,
                        "Get",
                        Some(&parameters),
                        None,
                        gio::DBusCallFlags::NONE,
                        TIMEOUT_MS,
                    )
                },
                || current().is_some(),
                glib::timeout_future,
            )
            .await;
            let (Some(host), Some(reply)) = (current(), reply) else {
                return;
            };
            let ids = reply
                .try_child_value(0)
                .and_then(|boxed| boxed.as_variant())
                .and_then(|ids| ids.get::<Vec<String>>())
                .unwrap_or_default();
            for id in ids.iter().take(MAX_ITEMS) {
                host.add(id);
            }
            host.changed();
        });
    }

    fn add(&self, id: &str) {
        {
            let known = self.known.borrow();
            if known.iter().any(|known| known.id == id) {
                return;
            }
            if known.len() >= MAX_ITEMS {
                tracing::warn!("{MAX_ITEMS} tray items are shown; another one is ignored");
                return;
            }
        }
        let Some((service, path)) = sni::split_id(id) else {
            tracing::warn!(
                "the tray watcher announced an item id that is not a bus name and a path"
            );
            return;
        };
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let (me, key) = (self.me.clone(), id.to_owned());
        let subscription = connection.subscribe_to_signal(
            Some(&service),
            Some(ITEM),
            None,
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |_| {
                if let Some(host) = me.upgrade() {
                    host.fetch(&key);
                }
            },
        );
        self.known.borrow_mut().push(Known {
            id: id.to_owned(),
            service,
            path,
            item: None,
            fetching: false,
            again: false,
            failures: 0,
            retry: None,
            _subscription: subscription,
        });
        self.fetch(id);
    }

    fn fetch(&self, id: &str) {
        let (service, path) = {
            let mut known = self.known.borrow_mut();
            let Some(entry) = known.iter_mut().find(|known| known.id == id) else {
                return;
            };
            if entry.fetching {
                entry.again = true;
                return;
            }
            entry.fetching = true;
            (entry.service.clone(), entry.path.clone())
        };
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let (me, id, generation) = (self.me.clone(), id.to_owned(), self.generation.get());
        glib::spawn_future_local(async move {
            let reply = connection
                .call_future(
                    Some(&service),
                    &path,
                    PROPERTIES,
                    "GetAll",
                    Some(&(ITEM,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await;
            if let Some(host) = me
                .upgrade()
                .filter(|host| host.generation.get() == generation)
            {
                host.fetched(&id, reply);
            }
        });
    }

    fn fetched(&self, id: &str, reply: Result<glib::Variant, glib::Error>) {
        let again = {
            let mut known = self.known.borrow_mut();
            let Some(entry) = known.iter_mut().find(|known| known.id == id) else {
                return;
            };
            entry.fetching = false;
            let again = std::mem::take(&mut entry.again);
            match reply {
                Ok(reply) => {
                    entry.failures = 0;
                    entry.retry = None;
                    match reply
                        .try_child_value(0)
                        .and_then(|props| sni::read(&props, WANTED_PX))
                    {
                        Some(item) => entry.item = Some(item),
                        None => tracing::warn!(
                            "a tray item answered GetAll with an unexpected type; it stays hidden"
                        ),
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "a tray item did not give its properties");
                    // A read that a signal asked for uses up no wait: one is pending, or `again`
                    // reads at once.
                    if !again && entry.retry.is_none() {
                        if let Some(delay) = RETRIES.get(entry.failures) {
                            entry.failures = entry.failures.saturating_add(1);
                            entry.retry = Some(self.fetch_later(id, *delay));
                        }
                    }
                }
            }
            again
        };
        if again {
            self.fetch(id);
        }
        self.changed();
    }

    /// Reads the item again after `delay`, unless what this returns is dropped before: the item
    /// answered, or it is gone.
    fn fetch_later(&self, id: &str, delay: Duration) -> Rc<()> {
        let held = Rc::new(());
        let (me, id, wanted) = (self.me.clone(), id.to_owned(), Rc::downgrade(&held));
        glib::timeout_add_local_once(delay, move || {
            let Some(host) = me.upgrade().filter(|_| wanted.strong_count() > 0) else {
                return;
            };
            if let Some(entry) = host
                .known
                .borrow_mut()
                .iter_mut()
                .find(|known| known.id == id)
            {
                entry.retry = None;
            }
            host.fetch(&id);
        });
        held
    }

    fn reset(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.subscriptions.borrow_mut().clear();
        self.known.borrow_mut().clear();
        self.connection.take();
    }

    /// The items changed: the buttons are drawn again, an open menu follows, and a menu the
    /// captures asked for before any item was listed is asked for now.
    fn changed(&self) {
        self.version.set(self.version.get().wrapping_add(1));
        (self.wake)(Wakeup::Changed);
        if self.pending_open.get() {
            if let Some((id, _)) = self.visible().into_iter().next() {
                self.pending_open.set(false);
                self.open_menu(&id);
            }
        }
    }

    /// The items to draw, in the order they registered. A Passive item is hidden (BR5).
    fn visible(&self) -> Vec<(String, Item)> {
        self.known
            .borrow()
            .iter()
            .filter_map(|known| Some((known.id.clone(), known.item.clone()?)))
            .filter(|(_, item)| item.status != Status::Passive)
            .collect()
    }

    fn item(&self, id: &str) -> Option<Item> {
        self.known
            .borrow()
            .iter()
            .find(|known| known.id == id)
            .and_then(|known| known.item.clone())
    }

    fn menu_target(&self, id: &str) -> Option<Target> {
        let connection = self.connection.borrow().clone()?;
        let known = self.known.borrow();
        let entry = known.iter().find(|known| known.id == id)?;
        let path = entry.item.as_ref()?.menu.clone()?;
        Some(Target {
            connection,
            service: entry.service.clone(),
            path,
        })
    }

    /// Calls `method` on the item. With `menu`, an item that does not implement it has its
    /// menu opened instead: an `Activate` an item leaves out means "open my menu".
    fn call_item(&self, id: &str, method: &'static str, args: glib::Variant, menu: bool) {
        let target = self
            .known
            .borrow()
            .iter()
            .find(|known| known.id == id)
            .map(|known| (known.service.clone(), known.path.clone()));
        let (Some((service, path)), Some(connection)) = (target, self.connection.borrow().clone())
        else {
            return;
        };
        let (me, id) = (self.me.clone(), id.to_owned());
        glib::spawn_future_local(async move {
            match connection
                .call_future(
                    Some(&service),
                    &path,
                    ITEM,
                    method,
                    Some(&args),
                    None,
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await
            {
                Ok(_) => {}
                Err(err) if menu && err.matches(gio::DBusError::UnknownMethod) => {
                    if let Some(host) = me.upgrade() {
                        host.open_menu(&id);
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, method, "a tray item did not take the call")
                }
            }
        });
    }

    /// Asks the item `id` to prepare its menu and reads the layout; the bar opens the popover
    /// once it is read. An item without a dbusmenu draws its own menu, if it has one.
    fn open_menu(&self, id: &str) {
        let Some(target) = self.menu_target(id) else {
            self.call_item(id, "ContextMenu", (0i32, 0i32).to_variant(), false);
            return;
        };
        let generation = {
            let mut menu = self.menu.borrow_mut();
            menu.generation = menu.generation.wrapping_add(1);
            menu.item = Some(id.to_owned());
            menu.target = Some(target.clone());
            menu.layout = None;
            menu.generation
        };
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            // Its answer only says whether to fetch again, and the layout is fetched anyway.
            if let Err(err) = target.call("AboutToShow", (0i32,).to_variant()).await {
                tracing::debug!(error = %err, "a tray menu did not answer AboutToShow");
            }
            let Some(layout) = fetch(&target).await else {
                return;
            };
            let Some(host) = me.upgrade() else {
                return;
            };
            {
                let mut menu = host.menu.borrow_mut();
                if menu.generation != generation {
                    return;
                }
                menu.layout = Some(layout);
                menu.revision = menu.revision.wrapping_add(1);
            }
            host.open_asked.set(true);
            (host.wake)(Wakeup::Changed);
        });
    }

    /// The menu shows: it follows its item's changes from now, and the item is told.
    fn shown(&self) {
        let target = {
            let mut menu = self.menu.borrow_mut();
            if menu.shown {
                return;
            }
            menu.shown = true;
            menu.target.clone()
        };
        let Some(target) = target else {
            return;
        };
        let subscriptions = ["LayoutUpdated", "ItemsPropertiesUpdated"]
            .into_iter()
            .map(|member| {
                let me = self.me.clone();
                target.connection.subscribe_to_signal(
                    Some(&target.service),
                    Some(MENU),
                    Some(member),
                    Some(&target.path),
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_| {
                        if let Some(host) = me.upgrade() {
                            host.refetch();
                        }
                    },
                )
            })
            .collect();
        self.menu.borrow_mut().subscriptions = subscriptions;
        self.event(0, "opened");
    }

    /// The open menu follows its item's changes, one fetch per `REFETCH_GAP` at most; the
    /// signals during the wait or the fetch make one more.
    fn refetch(&self) {
        let (target, generation) = {
            let mut menu = self.menu.borrow_mut();
            if !menu.shown {
                return;
            }
            if menu.refetching {
                menu.again = true;
                return;
            }
            let Some(target) = menu.target.clone() else {
                return;
            };
            menu.refetching = true;
            (target, menu.generation)
        };
        let me = self.me.clone();
        glib::timeout_add_local_once(REFETCH_GAP, move || {
            glib::spawn_future_local(async move {
                let layout = layout(&target).await;
                let Some(host) = me.upgrade() else {
                    return;
                };
                let again = {
                    let mut menu = host.menu.borrow_mut();
                    menu.refetching = false;
                    // A stale fetch shows nothing, but still hands on a refresh the menu
                    // opened since asked for: `refetch` returns if the menu is closed by now.
                    if let Some(layout) = layout.filter(|_| menu.generation == generation) {
                        menu.layout = Some(layout);
                        menu.revision = menu.revision.wrapping_add(1);
                    }
                    std::mem::take(&mut menu.again)
                };
                (host.wake)(Wakeup::Changed);
                if again {
                    host.refetch();
                }
            });
        });
    }

    fn event(&self, id: i32, name: &'static str) {
        let Some(target) = self.menu.borrow().target.clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(err) = target.call("Event", dbusmenu::event(id, name)).await {
                tracing::debug!(error = %err, event = name, "a tray menu did not take the event");
            }
        });
    }

    /// The popover closed: the item is told if its menu showed, and a reply still due is
    /// dropped.
    fn closed(&self) {
        let shown = {
            let mut menu = self.menu.borrow_mut();
            menu.generation = menu.generation.wrapping_add(1);
            menu.subscriptions.clear();
            menu.again = false;
            menu.item = None;
            menu.layout = None;
            menu.shown
        };
        if shown {
            self.event(0, "closed");
        }
        let mut menu = self.menu.borrow_mut();
        menu.shown = false;
        menu.target = None;
    }
}

/// The item's button, in `row`: its own icon name when the theme has it, else its pixmap, else
/// a generic icon; named after the item, with its tooltip.
fn item_button(cx: &mut Cx, ui: &mut Ui, row: WidgetId, item: &Item) -> WidgetId {
    let name = item.name();
    let themed = item
        .icon
        .name
        .as_deref()
        .filter(|icon| cx.icons.has(icon, ICON, cx.scale));
    let pixmap = || {
        let pixmap = item.icon.pixmap.as_ref()?;
        Image::from_rgba8(pixmap.width, pixmap.height, pixmap.rgba.clone())
            .map_err(|err| tracing::warn!(error = %err, "a tray item's pixmap cannot be drawn"))
            .ok()
    };
    let button = match themed {
        Some(icon) => cx.icons.button(ui, row, icon, ICON, cx.scale, name, None),
        None => match pixmap() {
            Some(image) => ui.icon_button(row, name, image, f32::from(ICON), None),
            None => cx
                .icons
                .button(ui, row, FALLBACK, ICON, cx.scale, name, None),
        },
    };
    let tooltip = if item.tooltip.is_empty() {
        name
    } else {
        item.tooltip.as_str()
    };
    ui.set_tooltip(button, Some(tooltip));
    button
}

/// An entry of the menu as drawn: its dbusmenu id, words and kind, the page it is on and, for a
/// submenu, its own page.
struct Drawn {
    widget: WidgetId,
    under: WidgetId,
    id: i32,
    label: String,
    kind: std::mem::Discriminant<Toggle>,
    page: Option<WidgetId>,
}

impl Drawn {
    fn is(&self, other: &Drawn) -> bool {
        (self.id, &self.label) == (other.id, &other.label)
    }
}

/// Whether `page`, or a submenu's page opened from it, is the one shown.
fn is_open(ui: &Ui, drawn: &[Drawn], page: WidgetId) -> bool {
    ui.is_visible(page)
        || drawn.iter().any(|entry| {
            entry.under == page && entry.page.is_some_and(|inner| is_open(ui, drawn, inner))
        })
}

/// The entries of the open menu of `item`, and those of the drawing before of that menu.
struct Rows {
    item: String,
    now: Vec<Drawn>,
    before: Vec<Drawn>,
}

impl Rows {
    /// Whether the menu has an entry that it had not: one that went may be the same under
    /// another name, or replaced, and is not just removed.
    fn came(&self) -> bool {
        let new = |now: &Drawn| !self.before.iter().any(|was| was.is(now));
        self.now.iter().any(new)
    }

    /// The one entry with other words, by its place: only when all the others have the same words
    /// and kind in the same place, and it kept its id, or none did.
    fn renamed(&self) -> Option<usize> {
        let pairs = || self.before.iter().zip(&self.now);
        let shape = |row: &Drawn| (row.kind, row.page.is_some());
        let alike = self.before.len() == self.now.len()
            && pairs().all(|(was, now)| shape(was) == shape(now));
        let mut other = (0..)
            .zip(pairs())
            .filter(|(_, (was, now))| was.label != now.label);
        let (at, (was, now)) = other.next().filter(|_| alike)?;
        let same_id = was.id == now.id || pairs().all(|(was, now)| was.id != now.id);
        (same_id && other.next().is_none()).then_some(at)
    }

    /// For each entry of the drawing before, the one that it certainly is in this drawing. An
    /// application gives an entry any id and any words: the same two may be another entry's, as
    /// "Connect" of another device where the ids follow the positions. So they count only while
    /// the words that stay are in the same order, or nothing changed above the entry; so do
    /// words that the menu has once before and after, under another id.
    fn same(&self) -> Vec<Option<&Drawn>> {
        let count = |rows: &[Drawn], label: &str| rows.iter().filter(|r| r.label == label).count();
        let stay = |of: &'_ [Drawn], other: &[Drawn]| -> Vec<String> {
            let stays = of.iter().filter(|row| count(other, &row.label) > 0);
            stays.map(|row| row.label.clone()).collect()
        };
        let renamed = self.renamed();
        let ordered = !self.came()
            || renamed.is_some()
            || stay(&self.before, &self.now) == stay(&self.now, &self.before);
        let find = |at: usize, was: &Drawn| {
            if renamed == Some(at) {
                return Some(at);
            }
            let mut above = self.before.iter().zip(&self.now).take(at);
            let trusted = ordered || above.all(|(was, now)| was.label == now.label);
            let once = |rows: &[Drawn]| count(rows, &was.label) == 1;
            let mut now = self.now.iter();
            match now.position(|now| now.is(was)) {
                Some(at) => trusted.then_some(at),
                None if ordered && once(&self.before) && once(&self.now) => {
                    self.now.iter().position(|now| now.label == was.label)
                }
                None => None,
            }
        };
        // An entry of a submenu is the same only in the same submenu, which comes after it.
        let opener = |rows: &[Drawn], row: &Drawn| {
            rows.iter()
                .position(|opener| opener.page == Some(row.under))
        };
        let mut same: Vec<Option<usize>> = vec![None; self.before.len()];
        for (at, was) in self.before.iter().enumerate().rev() {
            let found = find(at, was).filter(|&to| {
                let now = self.now.get(to).and_then(|now| opener(&self.now, now));
                match opener(&self.before, was) {
                    Some(was) => now.is_some() && same.get(was).copied().flatten() == now,
                    None => now.is_none(),
                }
            });
            if let Some(same) = same.get_mut(at) {
                *same = found;
            }
        }
        let rows = same.into_iter();
        rows.map(|to| self.now.get(to?)).collect()
    }
}

/// [`menu_of`] without the entries as drawn.
#[cfg(test)]
fn build(
    theme: Theme,
    rtl: bool,
    top: bool,
    name: &str,
    layout: &Layout,
) -> (Ui, Vec<(WidgetId, i32)>) {
    let (ui, acts, _) = menu_of(theme, rtl, top, name, layout);
    (ui, acts)
}

/// The menu of `layout` in a popover named `name`, the dbusmenu id of each entry that reports
/// a click, and every entry as drawn.
fn menu_of(
    theme: Theme,
    rtl: bool,
    top: bool,
    name: &str,
    layout: &Layout,
) -> (Ui, Vec<(WidgetId, i32)>, Vec<Drawn>) {
    let (mut ui, frame) = crate::ui::look::popover(name, theme, rtl, top);
    let menu = ui.add(frame, Kind::Menu);
    let mut acts = Vec::new();
    let mut drawn = Vec::new();
    add_entries(&mut ui, menu, &layout.entries, &mut acts, &mut drawn);
    (ui, acts, drawn)
}

/// Adds `entries` to `menu`; a submenu is a page of its own, beside the menu.
fn add_entries(
    ui: &mut Ui,
    menu: WidgetId,
    entries: &[Entry],
    acts: &mut Vec<(WidgetId, i32)>,
    drawn: &mut Vec<Drawn>,
) {
    for entry in entries {
        let Entry::Item(item) = entry else {
            ui.add(menu, Kind::Separator);
            continue;
        };
        let mut opened = None;
        let widget = if item.submenu {
            let (widget, page) = ui.submenu(menu, &item.label);
            add_entries(ui, page, &item.children, acts, drawn);
            // The page's own "back" entry says the opener's words: it keeps its place too.
            if let Some(&back) = ui.widget(page).children.first() {
                ui.set_key(back, ("back", item.id));
            }
            opened = Some(page);
            widget
        } else {
            // The item owns the state: the click is reported, and a later layout shows it.
            let widget = match item.toggle {
                Toggle::None => ui.add(menu, Kind::MenuItem(item.label.clone())),
                Toggle::Check(on) => ui.menu_check(menu, &item.label, on),
                Toggle::Radio(on) => ui.menu_radio(menu, &item.label, on),
            };
            acts.push((widget, item.id));
            widget
        };
        // With the label: some applications give ids by position.
        ui.set_key(widget, (item.id, &item.label));
        drawn.push(Drawn {
            widget,
            under: menu,
            id: item.id,
            label: item.label.clone(),
            kind: std::mem::discriminant(&item.toggle),
            page: opened,
        });
        if !item.enabled {
            ui.set_sensitive(widget, false);
        }
    }
}

/// The item buttons in the tray's group `button`: the row it holds, in the items' order.
fn item_buttons(ui: &Ui, button: WidgetId) -> &[WidgetId] {
    ui.widget(button)
        .children
        .first()
        .map_or(&[], |row| ui.widget(*row).children.as_slice())
}

/// The open menu's entries with their dbusmenu ids, the revision they were drawn at, and what
/// [`Module::follow`] compares.
type OpenMenu = (Vec<(WidgetId, i32)>, u64, Rows);

struct Tray {
    host: Rc<Host>,
    /// The host's version the buttons were last drawn at.
    built: u64,
    /// The items drawn, in the order of their buttons.
    drawn: Vec<String>,
    menu: Option<OpenMenu>,
}

pub fn new(start: &Start) -> Option<Box<dyn Module>> {
    Some(Box::new(Tray {
        host: Host::start(start.wake),
        built: 0,
        drawn: Vec::new(),
        menu: None,
    }))
}

impl Module for Tray {
    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        let tray = ui.add(group, Kind::Group(tr("System tray")));
        ui.set_horizontal(tray, true);
        let row = ui.inline(tray, [0.0, 0.0]);
        let items = self.host.visible();
        for (id, item) in &items {
            let button = item_button(cx, ui, row, item);
            ui.set_key(button, id);
        }
        ui.set_visible(tray, !items.is_empty());
        self.drawn = items.into_iter().map(|(id, _)| id).collect();
        self.built = self.host.version.get();
        Some(tray)
    }

    fn stale(&self, _cx: &Cx) -> bool {
        self.built != self.host.version.get()
    }

    fn anchor(&self, ui: &Ui, button: WidgetId) -> Option<WidgetId> {
        let asked = self.host.menu.borrow().item.clone();
        let at = asked
            .and_then(|id| self.drawn.iter().position(|drawn| *drawn == id))
            .unwrap_or(0);
        item_buttons(ui, button).get(at).copied()
    }

    fn input(&mut self, ui: &Ui, button: WidgetId, widget: WidgetId, event: &Event) {
        let Some(id) = item_buttons(ui, button)
            .iter()
            .position(|b| *b == widget)
            .and_then(|at| self.drawn.get(at))
        else {
            return;
        };
        let host = &self.host;
        match *event {
            Event::Clicked(_) => {
                if host.item(id).is_some_and(|item| item.item_is_menu) {
                    host.open_menu(id);
                } else {
                    host.call_item(id, "Activate", (0i32, 0i32).to_variant(), true);
                }
            }
            Event::ContextMenu(_) => host.open_menu(id),
            Event::MiddleClick(_) => {
                host.call_item(id, "SecondaryActivate", (0i32, 0i32).to_variant(), false);
            }
            Event::Wheel { dx, dy, .. } => {
                for (delta, orientation) in [(dy, "vertical"), (dx, "horizontal")] {
                    if let Some(steps) = sni::scroll_delta(f64::from(delta)) {
                        host.call_item(id, "Scroll", (steps, orientation).to_variant(), false);
                    }
                }
            }
            _ => {}
        }
    }

    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        let ready = {
            let menu = self.host.menu.borrow();
            match (&menu.item, &menu.layout) {
                (Some(id), Some(layout)) => Some((id.clone(), layout.clone(), menu.revision)),
                _ => None,
            }
        };
        let Some((id, layout, revision)) = ready else {
            // Asked for by the captures: the first item's menu, once an item is listed.
            if self.host.menu.borrow().item.is_none() {
                match self.host.visible().into_iter().next() {
                    Some((id, _)) => self.host.open_menu(&id),
                    None => self.host.pending_open.set(true),
                }
            }
            return None;
        };
        let item = self.host.item(&id)?;
        let (mut ui, acts, now) = menu_of(cx.theme.clone(), cx.rtl, cx.top, item.name(), &layout);
        // The other program chooses the title, which `popover` keys the root by.
        ui.set_key(Ui::ROOT, ("tray", &id));
        let before = self
            .menu
            .take()
            .filter(|(.., rows)| rows.item == id)
            .map_or_else(Vec::new, |(.., rows)| rows.now);
        let rows = Rows {
            item: id,
            now,
            before,
        };
        self.menu = Some((acts, revision, rows));
        self.host.shown();
        Some(ui)
    }

    fn event(&mut self, _cx: &mut Cx, _ui: &mut Ui, event: Event) -> Reply {
        let (Event::Clicked(widget) | Event::Toggled(widget)) = event else {
            return Reply::Stay;
        };
        let id = self
            .menu
            .as_ref()
            .and_then(|(acts, ..)| acts.iter().find(|(w, _)| *w == widget))
            .map(|(_, id)| *id);
        match id {
            Some(id) => {
                self.host.event(id, "clicked");
                Reply::Close
            }
            None => Reply::Stay,
        }
    }

    fn refresh(&mut self, _cx: &mut Cx, _ui: &mut Ui) -> Reply {
        let menu = self.host.menu.borrow();
        // The menu goes with its item, and is drawn again from a new layout.
        if !menu
            .item
            .as_ref()
            .is_some_and(|id| self.host.item(id).is_some())
        {
            return Reply::Close;
        }
        match &self.menu {
            Some((_, drawn, _)) if *drawn != menu.revision => Reply::Reopen,
            _ => Reply::Stay,
        }
    }

    /// The focus, a press and an open submenu follow the entry that [`Rows::same`] finds.
    /// Renamed, as "Pause" to "Play", it keeps the focus and the submenu, while a press or a held
    /// Space on it ends, for they were on the old words. Where no entry is certainly the same,
    /// nothing has the focus: Enter would run another one.
    fn follow(&mut self, old: &mut Ui, new: &Ui) {
        let Some((.., rows)) = &self.menu else {
            return;
        };
        let focus = old.focus();
        let came = rows.came();
        let same = rows.same();
        // The focused entry was replaced, or an insensitive one that the focus may wait for.
        let on = |was: &Drawn| focus.is_none_or(|focus| focus == was.widget);
        let replaced = |(was, now): (&Drawn, &Option<&Drawn>)| now.is_none() && on(was);
        let lost = came && rows.before.iter().zip(&same).any(replaced);
        for (at, (was, now)) in rows.before.iter().zip(same).enumerate() {
            let focused = focus == Some(was.widget);
            // With no entry of its page left, a lost focus goes to none of them, and its place is
            // remembered: without one, the menu opened again gives it to its first entry.
            let now = now.filter(|_| !lost || !old.is_visible(was.widget));
            let Some(now) = now else {
                // Removed, and nothing came: the focus goes to the next entry.
                if came {
                    old.set_key(was.widget, ("gone", at));
                }
                continue;
            };
            let open = |page| is_open(old, &rows.before, page);
            if was.label != now.label && !focused && !was.page.is_some_and(open) {
                continue;
            }
            old.set_key(was.widget, (now.id, &now.label));
            let back = was.page.and_then(|page| old.widget(page).children.first());
            if let Some(&back) = back {
                let still = if lost { "gone" } else { "back" };
                old.set_key(back, (still, now.id));
            }
            if focused && was.label != now.label {
                old.pointer_leave();
                if was.page.is_none() {
                    // Its click goes nowhere.
                    let _ = old.release_key(Key::Text(" ".into()));
                } else {
                    // shortcut: the ring shows after a click too; a Space released would open
                    // the submenu. End the Space alone once athanor-sal has a way to.
                    old.carry_focus(new, focus);
                }
            }
        }
    }

    fn wants_open(&mut self) -> bool {
        self.host.open_asked.replace(false)
    }

    fn closed(&mut self) {
        self.menu = None;
        self.host.closed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_bar::dbusmenu::Item as Row;
    use athanor_sal::Mark;

    fn row(id: i32, label: &str, toggle: Toggle) -> Row {
        Row {
            id,
            label: label.into(),
            enabled: true,
            toggle,
            submenu: false,
            children: Vec::new(),
        }
    }

    /// tray_item.py's menu: an item, a check, two radios, a disabled item and a submenu.
    fn layout() -> Layout {
        let sync = Row {
            enabled: false,
            ..row(5, "Sync now", Toggle::None)
        };
        let more = Row {
            submenu: true,
            children: vec![Entry::Item(row(7, "About", Toggle::None))],
            ..row(6, "More", Toggle::None)
        };
        Layout {
            revision: 1,
            entries: vec![
                Entry::Item(row(1, "Open window", Toggle::None)),
                Entry::Separator,
                Entry::Item(row(2, "Mute", Toggle::Check(true))),
                Entry::Separator,
                Entry::Item(row(3, "Low quality", Toggle::Radio(false))),
                Entry::Item(row(4, "High quality", Toggle::Radio(true))),
                Entry::Separator,
                Entry::Item(sync),
                Entry::Item(more),
            ],
            submenus: vec![6],
        }
    }

    /// A menu that changes while open keeps the focus on the same entry, told by its dbusmenu
    /// id, also when an entry with its label comes above it.
    #[test]
    fn a_menu_drawn_again_keeps_the_focus_on_its_entry() {
        let menu = |layout: &Layout| build(Theme::default(), false, true, "Test item", layout);
        let entry = |acts: &[(WidgetId, i32)], id: i32| {
            let found = acts.iter().find(|(_, of)| *of == id);
            found.map(|(entry, _)| *entry)
        };
        let (mut before, old) = menu(&layout());
        before.set_key(Ui::ROOT, "Test item");
        before.set_focus(entry(&old, 1));
        let mut changed = layout();
        changed
            .entries
            .insert(0, Entry::Item(row(9, "Open window", Toggle::None)));
        let (mut after, new) = menu(&changed);
        after.carry(&before);
        assert_eq!(after.focus(), entry(&new, 1));
    }

    /// The item's name is the other program's, and changes while its menu is open, a progress say:
    /// the menu drawn again is still that menu, and a press never ends on another entry.
    #[test]
    fn a_menu_keeps_its_place_when_its_item_is_renamed() {
        let ran = glib::MainContext::new().with_thread_default(|| {
            // A bus of its own: an item is known only on one.
            let mut bus = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--nopidfile", "--print-address"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(bus.stdout.take().expect("stdout")),
                &mut address,
            )
            .expect("its address");
            let connection = gio::DBusConnection::for_address_sync(
                address.trim(),
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .expect("a connection");
            // Its end is not this test's failure.
            connection.set_exit_on_close(false);
            let wake: Wake = Rc::new(|_| {});
            let host = Host::start(&wake);
            host.connection.replace(Some(connection));
            host.add(":1.5/StatusNotifierItem");
            let id = host.known.borrow()[0].id.clone();
            let mut tray = Tray {
                host: host.clone(),
                built: 0,
                drawn: Vec::new(),
                menu: None,
            };
            let theme = Theme::default();
            let mut icons = athanor_apps::sal::Icons::new("Adwaita", theme.text);
            let mut cx = Cx {
                icons: &mut icons,
                theme: &theme,
                secondary: theme.text,
                rtl: false,
                top: true,
                scale: 1,
                connector: None,
            };
            // The menu as `open` draws it for `title`, and its entries in their order.
            let mut draw = |title: &str, entries: &[(i32, &str)]| {
                host.known.borrow_mut()[0].item = Some(Item {
                    title: title.into(),
                    id: "downloader".into(),
                    status: Status::Active,
                    icon: Default::default(),
                    tooltip: String::new(),
                    item_is_menu: true,
                    menu: None,
                });
                {
                    let mut menu = host.menu.borrow_mut();
                    menu.item = Some(id.clone());
                    menu.layout = Some(Layout {
                        revision: 1,
                        entries: entries
                            .iter()
                            .map(|&(id, label)| Entry::Item(row(id, label, Toggle::None)))
                            .collect(),
                        submenus: Vec::new(),
                    });
                    menu.revision += 1;
                }
                let mut ui = tray.open(&mut cx).expect("a menu");
                ui.layout();
                let acts = &tray.menu.as_ref().expect("its entries").0;
                (ui, acts.iter().map(|(w, _)| *w).collect::<Vec<_>>())
            };
            let centre = |ui: &Ui, id| {
                let r = ui.widget(id).rect;
                (r.x + r.w / 2.0, r.y + r.h / 2.0)
            };
            let press = |ui: &mut Ui, id| {
                let (x, y) = centre(ui, id);
                ui.set_focus(Some(id));
                ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
            };
            let release = |ui: &mut Ui, id| {
                let (x, y) = centre(ui, id);
                ui.pointer_release(x, y, athanor_sal::PointerButton::Primary)
            };

            let (mut ui, rows) = draw("40%", &[(1, "Pause"), (2, "Quit")]);
            press(&mut ui, rows[0]);
            let (mut renamed, rows) = draw("41%", &[(1, "Pause"), (2, "Quit")]);
            renamed.carry(&ui);
            assert_eq!(renamed.focus(), Some(rows[0]));
            assert_eq!(
                release(&mut renamed, rows[0]),
                Some(Event::Clicked(rows[0]))
            );

            // Renamed and its entries changed at once: the entry that stayed keeps its place.
            press(&mut renamed, rows[0]);
            let (mut grown, rows) = draw("42%", &[(3, "Open"), (1, "Pause"), (2, "Quit")]);
            grown.carry(&renamed);
            assert_eq!(grown.focus(), Some(rows[1]));
            let released = release(&mut grown, rows[0]);
            assert_eq!(released, None, "not on the entry now where it was");

            // And one that took the pressed entry's id gets neither the press nor the focus.
            press(&mut grown, rows[1]);
            let (mut taken, rows) = draw("43%", &[(1, "Quit")]);
            taken.carry(&grown);
            assert_eq!(release(&mut taken, rows[0]), None);
            assert_eq!(taken.focus(), None);
            bus.kill().expect("the bus ends");
            bus.wait().expect("the bus ended");
        });
        ran.expect("the thread's context");
    }

    /// An entry is its dbusmenu id: renamed, it keeps the focus and its open submenu, but not
    /// the press or the Space held on its old words. Where the ids follow the positions, the
    /// focus does not follow them.
    #[test]
    fn a_renamed_entry_keeps_the_focus_and_its_submenu() {
        let ran = glib::MainContext::new().with_thread_default(|| {
            // A bus of its own: an item is known only on one.
            let mut bus = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--nopidfile", "--print-address"])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("dbus-daemon");
            let mut address = String::new();
            std::io::BufRead::read_line(
                &mut std::io::BufReader::new(bus.stdout.take().expect("stdout")),
                &mut address,
            )
            .expect("its address");
            let connection = gio::DBusConnection::for_address_sync(
                address.trim(),
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                    | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                None,
                gio::Cancellable::NONE,
            )
            .expect("a connection");
            connection.set_exit_on_close(false);
            let wake: Wake = Rc::new(|_| {});
            // On a context that never runs: the session bus is not there to answer.
            let host = glib::MainContext::new()
                .with_thread_default(|| Host::start(&wake))
                .expect("a context");
            // The entry that each click reaches the application with.
            let (sent, clicks) = std::sync::mpsc::channel::<i32>();
            connection.add_filter(move |_, message, incoming| {
                let body = message.body().filter(|_| !incoming);
                let event = body.and_then(|body| body.get::<(i32, String, glib::Variant, u32)>());
                if let Some((id, ..)) = event.filter(|event| event.1 == "clicked") {
                    let _ = sent.send(id);
                }
                Some(message.clone())
            });
            host.menu.borrow_mut().target = Some(Target {
                connection: connection.clone(),
                service: ":1.5".into(),
                path: "/Menu".into(),
            });
            host.connection.replace(Some(connection));
            host.add(":1.5/StatusNotifierItem");
            let id = host.known.borrow()[0].id.clone();
            host.known.borrow_mut()[0].item = Some(Item {
                title: "Player".into(),
                id: "player".into(),
                status: Status::Active,
                icon: Default::default(),
                tooltip: String::new(),
                item_is_menu: true,
                menu: None,
            });
            let tray = RefCell::new(Tray {
                host: host.clone(),
                built: 0,
                drawn: Vec::new(),
                menu: None,
            });
            let theme = Theme::default();
            let mut icons = athanor_apps::sal::Icons::new("Adwaita", theme.text);
            let cx = RefCell::new(Cx {
                icons: &mut icons,
                theme: &theme,
                secondary: theme.text,
                rtl: false,
                top: true,
                scale: 1,
                connector: None,
            });
            // What Enter on the menu reaches the application with.
            let enter = |ui: &mut Ui| {
                let event = ui.key(Key::Enter)?;
                let reply = tray
                    .borrow_mut()
                    .event(&mut cx.borrow_mut(), ui, event.clone());
                if !matches!(reply, Reply::Close) {
                    return None;
                }
                let context = glib::MainContext::ref_thread_default();
                let mut waits = 0..500;
                waits.find_map(|_| {
                    context.iteration(false);
                    clicks.recv_timeout(Duration::from_millis(10)).ok()
                })
            };
            // The menu of `entries`, "-" for a separator, in place of `old` as the bar and the
            // shell draw it again, and its clickable entries in their order.
            let draw = |old: Option<&mut Ui>, entries: &[Row]| {
                let (tray, cx) = (&mut *tray.borrow_mut(), &mut *cx.borrow_mut());
                let entry = |row: Row| match row.label.as_str() {
                    "-" => Entry::Separator,
                    _ => Entry::Item(row),
                };
                {
                    let mut menu = host.menu.borrow_mut();
                    menu.item = Some(id.clone());
                    menu.layout = Some(Layout {
                        revision: 1,
                        entries: entries.iter().cloned().map(entry).collect(),
                        submenus: Vec::new(),
                    });
                    menu.revision += 1;
                }
                let mut ui = match old {
                    Some(old) => {
                        let mut ui =
                            crate::ui::bar::open_page(tray, cx, Some(&mut *old)).expect("a menu");
                        ui.carry(old);
                        ui
                    }
                    None => crate::ui::bar::open_page(tray, cx, None).expect("a menu"),
                };
                ui.layout();
                let acts = &tray.menu.as_ref().expect("its entries").0;
                (ui, acts.iter().map(|(w, _)| *w).collect::<Vec<_>>())
            };
            let centre = |ui: &Ui, id| {
                let r = ui.widget(id).rect;
                (r.x + r.w / 2.0, r.y + r.h / 2.0)
            };
            fn item(id: i32, label: &str) -> Row {
                row(id, label, Toggle::None)
            }
            let space = || athanor_sal::Key::Text(" ".into());

            let (mut ui, rows) = draw(None, &[item(1, "Pause"), item(2, "Quit")]);
            let (x, y) = centre(&ui, rows[0]);
            ui.set_focus(Some(rows[0]));
            ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
            let (mut played, rows) = draw(Some(&mut ui), &[item(1, "Play"), item(2, "Quit")]);
            assert_eq!(played.focus(), Some(rows[0]), "the focus follows the entry");
            let (x, y) = centre(&played, rows[0]);
            let released = played.pointer_release(x, y, athanor_sal::PointerButton::Primary);
            assert_eq!(released, None, "the press stays on the old words");

            played.key(space());
            let (mut paused, rows) = draw(Some(&mut played), &[item(1, "Pause"), item(2, "Quit")]);
            assert_eq!(paused.focus(), Some(rows[0]));
            assert_eq!(
                paused.release_key(space()),
                None,
                "and so does a held Space"
            );

            // Ids by position: the words moved to another id, so the focus does not follow it.
            paused.set_focus(Some(rows[0]));
            let (shifted, rows) = draw(
                Some(&mut paused),
                &[item(1, "Open"), item(2, "Pause"), item(3, "Quit")],
            );
            assert_ne!(shifted.focus(), Some(rows[0]));

            // Two entries traded their words, or their ids: nobody knows.
            let (mut ui, rows) = draw(None, &[item(1, "Up"), item(2, "Down"), item(3, "Quit")]);
            ui.set_focus(Some(rows[0]));
            let (traded, _) = draw(
                Some(&mut ui),
                &[item(1, "Down"), item(2, "Up"), item(3, "Quit")],
            );
            // Other entries have the old words and the new ones, as with one line per device.
            let devices = |label: &str| {
                [
                    item(1, label),
                    item(2, "Forget"),
                    item(3, "Connect"),
                    item(4, "Disconnect"),
                ]
            };
            let (mut ui, rows) = draw(None, &devices("Connect"));
            ui.set_focus(Some(rows[0]));
            let (toggled, rows) = draw(Some(&mut ui), &devices("Disconnect"));
            assert_eq!(
                (traded.focus(), toggled.focus()),
                (None, Some(rows[0])),
                "another entry would run"
            );

            // Every word is new: other entries took the ids.
            let (mut ui, rows) = draw(None, &[item(1, "Alice"), item(2, "Bob"), item(3, "Quit")]);
            ui.set_focus(Some(rows[0]));
            let (other, _) = draw(
                Some(&mut ui),
                &[item(1, "Carol"), item(2, "Dave"), item(3, "Quit")],
            );
            assert_eq!(other.focus(), None, "nor on the one after them");

            // The words that the person chose keep the focus under any id; where they may be
            // another entry's, nothing has it.
            let line = |id: i32, label: &str| Row {
                enabled: false,
                ..item(id, label)
            };
            let check = Toggle::Check;
            let pause = || vec![item(1, "Pause"), item(2, "Quit")];
            let headset = || {
                let first = [line(1, "Headset"), item(2, "Connect")];
                let second = [line(3, "Speaker"), item(4, "Connect")];
                first.into_iter().chain(second).collect::<Vec<_>>()
            };
            let speaker_first = |label: &str| {
                let first = [line(1, "Speaker"), item(2, label)];
                let second = [line(3, "Headset"), item(4, "Connect")];
                first.into_iter().chain(second).collect::<Vec<_>>()
            };
            let cases = [
                (
                    "one entry has a new id",
                    vec![item(1, "Pause"), item(2, "Delete all")],
                    0,
                    vec![item(7, "Pause"), item(2, "Delete all")],
                    Some(("Pause", 7)),
                ),
                (
                    "a separator and a check beside it",
                    vec![item(1, "Pause"), item(0, "-"), row(2, "Mute", check(false))],
                    0,
                    vec![item(1, "Play"), item(0, "-"), row(2, "Mute", check(false))],
                    Some(("Play", 1)),
                ),
                (
                    "a check took its place",
                    pause(),
                    0,
                    vec![row(1, "Mute", check(false)), item(2, "Quit")],
                    None,
                ),
                (
                    "it went in a new submenu",
                    vec![item(1, "Pause"), item(2, "Delete all")],
                    0,
                    vec![
                        Row {
                            submenu: true,
                            children: vec![Entry::Item(item(8, "Pause"))],
                            ..item(7, "Playback")
                        },
                        item(2, "Delete all"),
                    ],
                    None,
                ),
                (
                    "a device was added under the others",
                    headset(),
                    1,
                    [headset(), vec![line(5, "TV"), item(6, "Connect")]].concat(),
                    Some(("Connect", 2)),
                ),
                (
                    "all have a new id, and two the same words",
                    headset(),
                    1,
                    vec![
                        line(11, "Headset"),
                        item(12, "Connect"),
                        line(13, "Speaker"),
                        item(14, "Connect"),
                    ],
                    None,
                ),
                (
                    "one device connected and the other left",
                    vec![
                        line(1, "Headset"),
                        item(2, "Disconnect"),
                        line(3, "Speaker"),
                        item(4, "Connect"),
                    ],
                    3,
                    vec![
                        line(1, "Headset"),
                        item(2, "Connect"),
                        line(3, "Speaker"),
                        item(4, "Disconnect"),
                    ],
                    None,
                ),
                (
                    "all have a new id",
                    pause(),
                    0,
                    vec![item(7, "Pause"), item(8, "Quit")],
                    Some(("Pause", 7)),
                ),
                (
                    "one came before them, with ids by position",
                    pause(),
                    0,
                    vec![item(1, "Open"), item(2, "Pause"), item(3, "Quit")],
                    Some(("Pause", 2)),
                ),
                (
                    "all have a new id, and one other words",
                    pause(),
                    0,
                    vec![item(7, "Play"), item(8, "Quit")],
                    Some(("Play", 7)),
                ),
                (
                    "another entry in its place",
                    pause(),
                    0,
                    vec![item(7, "Play"), item(2, "Quit")],
                    None,
                ),
                (
                    "removed",
                    pause(),
                    0,
                    vec![item(2, "Quit")],
                    Some(("Quit", 2)),
                ),
                (
                    "a device connected and went to the top",
                    headset(),
                    1,
                    speaker_first("Disconnect"),
                    None,
                ),
                (
                    "two devices traded places",
                    headset(),
                    1,
                    speaker_first("Connect"),
                    None,
                ),
            ];
            let mut wrong = Vec::new();
            for (case, before, at, after, expected) in cases {
                let (mut ui, rows) = draw(None, &before);
                ui.set_focus(Some(rows[at]));
                let (x, y) = centre(&ui, rows[at]);
                ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
                let (mut ui, rows) = draw(Some(&mut ui), &after);
                let words = ui.focus().and_then(|focus| match &ui.widget(focus).kind {
                    Kind::MenuItem(label) => Some(label.clone()),
                    _ => None,
                });
                let clicked = rows.iter().any(|&row| {
                    let (x, y) = centre(&ui, row);
                    let same = words.as_deref() == Some("Pause");
                    let released = ui.pointer_release(x, y, athanor_sal::PointerButton::Primary);
                    released.is_some() && !same
                });
                let ran = enter(&mut ui);
                let (label, id) = expected.unzip();
                if words.as_deref() != label || clicked || ran != id {
                    wrong.push((case, words, clicked, ran));
                }
            }
            assert!(wrong.is_empty(), "{wrong:#?}");

            // Insensitive for a while, then replaced: the focus that waited goes nowhere.
            let three = |first: Row| [first, item(2, "Delete all"), item(3, "Quit")];
            let (mut ui, rows) = draw(None, &three(item(1, "Pause")));
            ui.set_focus(Some(rows[0]));
            let (mut waits, _) = draw(Some(&mut ui), &three(line(1, "Pause")));
            assert_eq!(waits.focus(), None);
            let (mut other, _) = draw(Some(&mut waits), &three(item(7, "Play")));
            assert_eq!((other.focus(), enter(&mut other)), (None, None));
            // An arrow goes in the menu again, at its first entry.
            other.key(Key::Down);
            assert_eq!(enter(&mut other), Some(7));

            // With another line changed, nobody knows that "Play" was "Pause".
            let state = |label: &str| Row {
                enabled: false,
                ..item(3, label)
            };
            let (mut ui, rows) = draw(None, &[item(1, "Pause"), state("Playing")]);
            ui.set_focus(Some(rows[0]));
            let (stopped, _) = draw(Some(&mut ui), &[item(1, "Play"), state("Paused")]);
            assert_eq!(stopped.focus(), None);

            // Nor with one of a closed submenu.
            let queue = |song: &str| Row {
                submenu: true,
                children: vec![Entry::Item(item(4, song))],
                ..item(3, "Queue")
            };
            let (mut ui, rows) = draw(None, &[item(1, "Pause"), queue("First song")]);
            ui.set_focus(Some(rows[0]));
            let (next, _) = draw(Some(&mut ui), &[item(1, "Play"), queue("Second song")]);
            assert_eq!(next.focus(), None);

            let list = |label: &str| Row {
                submenu: true,
                children: vec![Entry::Item(item(6, "One"))],
                ..item(5, label)
            };
            let (mut ui, rows) = draw(None, &[list("Playlist"), item(2, "Quit")]);
            // The page's first control goes back to the entry that opens it.
            let page = ui.widget(rows[0]).parent.expect("its page");
            let Kind::MenuEntry {
                mark: Mark::Back(opener),
                ..
            } = ui.widget(ui.widget(page).children[0]).kind
            else {
                panic!("no way back");
            };
            let (x, y) = centre(&ui, opener);
            ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
            ui.pointer_release(x, y, athanor_sal::PointerButton::Primary);
            ui.layout();
            assert!(ui.is_visible(rows[0]), "the submenu is open");
            ui.set_focus(Some(rows[0]));
            let (mut renamed, rows) = draw(Some(&mut ui), &[list("Playlist (2)"), item(2, "Quit")]);
            assert!(renamed.is_visible(rows[0]), "and stays open");
            assert_eq!(renamed.focus(), Some(rows[0]));
            // Built again, every id is new: the page stays, and so does its way back.
            let again = |list: i32, song: i32| Row {
                submenu: true,
                children: vec![Entry::Item(item(song, "One"))],
                ..item(list, "Playlist (2)")
            };
            let (mut built, rows) = draw(Some(&mut renamed), &[again(15, 16), item(12, "Quit")]);
            assert!(built.is_visible(rows[0]), "and stays open");
            assert_eq!(built.focus(), Some(rows[0]));
            let back = |ui: &Ui, row| ui.widget(ui.widget(row).parent.expect("a page")).children[0];
            let on = back(&built, rows[0]);
            built.set_focus(Some(on));
            let (built, rows) = draw(Some(&mut built), &[again(25, 26), item(22, "Quit")]);
            assert_eq!(built.focus(), Some(back(&built, rows[0])));

            // A submenu inside a submenu: the outer one is renamed while the inner one is open.
            let nested = |label: &str| Row {
                submenu: true,
                children: vec![Entry::Item(Row {
                    submenu: true,
                    children: vec![Entry::Item(item(9, "Two"))],
                    ..item(8, "Inner")
                })],
                ..item(7, label)
            };
            // The entry that opens the page of `entry`, and a click on it.
            let opener = |ui: &Ui, entry: WidgetId| {
                let page = ui.widget(entry).parent.expect("its page");
                let Kind::MenuEntry {
                    mark: Mark::Back(opener),
                    ..
                } = ui.widget(ui.widget(page).children[0]).kind
                else {
                    panic!("no way back");
                };
                opener
            };
            let click = |ui: &mut Ui, id| {
                let (x, y) = centre(ui, id);
                ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
                ui.pointer_release(x, y, athanor_sal::PointerButton::Primary);
                ui.layout();
            };
            let (mut ui, rows) = draw(None, &[nested("Outer"), item(2, "Quit")]);
            let inner = opener(&ui, rows[0]);
            let outer = opener(&ui, inner);
            click(&mut ui, outer);
            click(&mut ui, inner);
            assert!(ui.is_visible(rows[0]), "the inner submenu is open");
            ui.set_focus(Some(rows[0]));
            let (renamed, rows) = draw(Some(&mut ui), &[nested("Outer (2)"), item(2, "Quit")]);
            assert!(renamed.is_visible(rows[0]), "and stays open");
            assert_eq!(renamed.focus(), Some(rows[0]));

            // Ids by position again, with a submenu open over the entries that went: "Block" was
            // Bob's, and is not Dave's.
            let contact = |label: &str| Row {
                submenu: true,
                children: vec![Entry::Item(item(12, "Block"))],
                ..item(2, label)
            };
            let (mut ui, rows) = draw(None, &[contact("Bob"), item(1, "Alice")]);
            let bob = opener(&ui, rows[0]);
            click(&mut ui, bob);
            assert!(ui.is_visible(rows[0]), "Bob's submenu is open");
            ui.set_focus(Some(rows[0]));
            let (other, rows) = draw(Some(&mut ui), &[contact("Dave"), item(1, "Carol")]);
            assert_ne!(other.focus(), Some(rows[0]), "Dave would be blocked");
            assert!(!other.is_visible(rows[0]), "Dave's submenu is closed");

            // A submenu for each device: its action follows in the same submenu only.
            let device = |id: i32, name: &str, action: &str| Row {
                submenu: true,
                children: vec![
                    Entry::Item(item(id + 1, action)),
                    Entry::Item(item(id + 2, "Forget")),
                ],
                ..item(id, name)
            };
            let [on, off] = ["Disconnect", "Connect"];
            for (headset, speaker, expected) in [(off, off, Some(11)), (off, on, None)] {
                let before = [device(10, "Headset", on), device(20, "Speaker", off)];
                let (mut ui, rows) = draw(None, &before);
                let opens = opener(&ui, rows[0]);
                click(&mut ui, opens);
                ui.set_focus(Some(rows[0]));
                let after = [
                    device(10, "Headset", headset),
                    device(20, "Speaker", speaker),
                ];
                let (mut ui, rows) = draw(Some(&mut ui), &after);
                // With both changed, no entry is certainly the same, nor the submenu open.
                let open = ui.is_visible(rows[0]);
                assert_eq!(open, expected.is_some(), "{headset}, {speaker}");
                assert_eq!(enter(&mut ui), expected, "{headset}, {speaker}");
                if expected.is_none() {
                    ui.key(Key::Down);
                    let focus = ui.focus().expect("an arrow goes in the menu again");
                    assert!(ui.is_visible(focus));
                }
            }
            bus.kill().expect("the bus ends");
            bus.wait().expect("the bus ended");
        });
        ran.expect("the thread's context");
    }

    #[test]
    fn the_menu_draws_each_kind_of_entry_and_reports_the_clickable_ones() {
        let (ui, acts) = build(Theme::default(), false, true, "Test item", &layout());
        let ids: Vec<i32> = acts.iter().map(|(_, id)| *id).collect();
        assert_eq!(
            ids,
            [1, 2, 3, 4, 5, 7],
            "a submenu's own entry reports no click"
        );
        let entry = |id: i32| {
            acts.iter()
                .find(|(_, i)| *i == id)
                .map(|(w, _)| *w)
                .unwrap_or_else(|| panic!("no entry {id}"))
        };
        let kind = |id| &ui.widget(entry(id)).kind;
        assert!(matches!(kind(1), Kind::MenuItem(label) if label == "Open window"));
        assert!(matches!(
            kind(2),
            Kind::MenuEntry {
                mark: Mark::Check(true),
                ..
            }
        ));
        assert!(matches!(
            kind(3),
            Kind::MenuEntry {
                mark: Mark::Radio(false),
                ..
            }
        ));
        assert!(matches!(
            kind(4),
            Kind::MenuEntry {
                mark: Mark::Radio(true),
                ..
            }
        ));
        assert!(
            !ui.is_sensitive(entry(5)),
            "a disabled entry takes no input"
        );
        assert!(ui.is_sensitive(entry(1)));
        let menu = ui.widget(entry(1)).parent.unwrap_or(Ui::ROOT);
        assert_ne!(
            ui.widget(entry(7)).parent,
            Some(menu),
            "About is on its own page"
        );
        let separators = ui
            .widget(menu)
            .children
            .iter()
            .filter(|c| matches!(ui.widget(**c).kind, Kind::Separator))
            .count();
        assert_eq!(separators, 3);
        let submenu = ui.widget(menu).children.last().copied().unwrap_or(Ui::ROOT);
        assert!(
            matches!(&ui.widget(submenu).kind, Kind::MenuEntry { label, mark: Mark::Submenu(_), .. } if label == "More")
        );
    }

    /// Applications give ids by position: a press held on an entry never ends on the one that
    /// took its id, and the focus does not pass to it.
    #[test]
    fn a_press_never_ends_on_the_entry_that_took_its_id() {
        let menu = |label: &str| {
            let layout = Layout {
                revision: 1,
                entries: vec![Entry::Item(row(1, label, Toggle::None))],
                submenus: Vec::new(),
            };
            let (mut ui, acts) = build(Theme::default(), false, true, "Test item", &layout);
            ui.set_key(Ui::ROOT, "Test item");
            ui.layout();
            (ui, acts[0].0)
        };
        let centre = |ui: &Ui, id| {
            let r = ui.widget(id).rect;
            (r.x + r.w / 2.0, r.y + r.h / 2.0)
        };
        let (mut before, old) = menu("Mute");
        before.set_focus(Some(old));
        let (x, y) = centre(&before, old);
        before.pointer_press(x, y, athanor_sal::PointerButton::Primary);
        let (mut after, new) = menu("Quit");
        after.carry(&before);
        let (x, y) = centre(&after, new);
        let released = after.pointer_release(x, y, athanor_sal::PointerButton::Primary);
        assert_eq!(released, None);
        assert_eq!(after.focus(), None);
        // Not stuck: the keys reach a row again, and Escape still closes the menu.
        for key in [athanor_sal::Key::Down, athanor_sal::Key::Tab] {
            after.set_focus(None);
            after.key(key);
            assert_eq!(after.focus(), Some(new));
        }
        assert_eq!(
            after.key(athanor_sal::Key::Escape),
            Some(athanor_sal::Event::Escape)
        );
    }
}
