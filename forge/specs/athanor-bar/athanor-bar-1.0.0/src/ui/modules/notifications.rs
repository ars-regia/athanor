//! The bar's notifications (doc_bar.md BR3, BR4), as the GTK bar's `ui/notifications.rs` and
//! `ui/popups.rs` drew them: the service that talks to athanor-shelld's private interface, the
//! card every notification is drawn as, the list popover with "Clear all" and do not disturb,
//! and the popups. One service for the bar: the button on every surface reads it, so two
//! outputs never mean two `List` calls.
//!
//! The popups are layer surfaces of the module's own, one per output, at the end corner on the
//! panel's side, above windows, never taking the keyboard (ruling 14), the newest nearest the
//! panel. A surface opens on the output its first popup goes to and is kept: with nothing to
//! show it holds no widget, takes no input and leaves the accessibility tree, as the GTK bar
//! kept its windows mapped.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use athanor_apps::sal::entry_icon;
use athanor_bar::control_center;
use athanor_bar::i18n::{tr, tr_with};
use athanor_bar::notices::{self, Held, Notice, Picture, WIRE_SIGNATURE};
use athanor_bar::order;
use athanor_bar::popups::{place, target_output, Popups};
use athanor_sal::driver::{Anchor, KeyboardInteractivity, Layer, LayerOptions, Shell, SurfaceId};
use athanor_sal::{
    Align, Event, IconTheme, Image, Key, Kind, Rgba, TextStyle, Theme, Ui, WidgetId, Wrap,
};
use athanor_style::appearance::Appearance;
use athanor_style::sal;
use athanor_sulphur_client::{Client, WindowState};
use gio::{glib, prelude::*};
use gio_unix::DesktopAppInfo;

use super::{notify_failed, Around, Asking, Cx, Module, Reply, Start, Wake, Wakeup, ICON};
use crate::ui::look;

const NAME: &str = "org.freedesktop.Notifications";
use athanor_bus_api::notifications1::{INTERFACE, PATH};
const TIMEOUT_MS: i32 = 5000;
/// A `ReportFullscreen` that failed is sent again after `REPORT_RETRY`, and from the
/// `REPORT_TRIES`th failure in a row after `REPORT_SLOW_RETRY`: never to stop, since the daemon
/// may still hold the silence of a window that has closed.
const REPORT_RETRY: Duration = Duration::from_secs(2);
const REPORT_TRIES: u32 = 5;
const REPORT_SLOW_RETRY: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(250);
/// Signals that arrive between the admission and the `List` reply (ruling 13).
const EARLY_SIGNALS: usize = 256;
const EXPIRED: u32 = 1;
const DISMISSED: u32 = 2;
/// The body of `DoNotDisturbChanged` (doc_notification_center.md NC8): on, the reason, until
/// when, and the triggers that are unavailable.
type DndChanged = (bool, String, u64, HashMap<String, String>);
const PICTURE: u16 = 32;
const CARD_WIDTH: f32 = 360.0;
/// A popup card's corners and padding, as calmo's `.notification-card`; the list's cards take
/// the popover's.
const CARD_RADIUS: f32 = 18.0;
const CARD_PADDING: f32 = 12.0;
const TEXT_CHARS: u32 = 36;
const LIST_HEIGHT: f32 = 480.0;
const FALLBACK_ICON: &str = "dialog-information-symbolic";
/// The icon theme the GTK bar drew the cards with.
const ICON_THEME: &str = "Adwaita";
const NAMESPACE: &str = "athanor-notifications";
/// The popups' distance from the panel's edge and from the end edge.
const MARGIN: i32 = 8;
/// A popup's margin around its card, as `.athanor-notifications .notification-card`: top,
/// right, bottom, left, the room of its shadow in GTK.
const POPUP_MARGIN: [f32; 4] = [6.0, 14.0, 14.0, 14.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// No daemon on the bus, or it failed: the button is hidden (SH1).
    Absent,
    /// `List` is in flight; signals are queued.
    Listing,
    Live,
}

/// The body of `ReportFullscreen`, as `fullscreen` gives it.
type Answer = (bool, bool);

/// What one daemon was told of the fullscreen windows. One report at a time: the daemon admits
/// each call in a task of its own, so two in flight could be applied in either order.
#[derive(Default)]
struct Report {
    /// The answer the daemon holds; `None` before the first and after a failure, since a call
    /// that timed out may have been applied.
    accepted: Option<Answer>,
    /// The answer in flight, kept until its retry is due when it failed.
    in_flight: Option<Answer>,
    /// How many reports in a row failed.
    failures: u32,
}

impl Report {
    /// Whether `now` is to be sent, and records it as in flight.
    fn send(&mut self, now: Answer) -> bool {
        let send = self.in_flight.is_none() && self.accepted != Some(now);
        if send {
            self.in_flight = Some(now);
        }
        send
    }

    /// The call in flight ended. One that failed stays in flight, so that nothing is sent, until
    /// `Service::retry_report`.
    fn answered(&mut self, accepted: bool) {
        if accepted {
            self.accepted = self.in_flight.take();
            self.failures = 0;
        } else {
            self.accepted = None;
            self.failures = self.failures.saturating_add(1);
        }
    }

    /// How long after the last failure the next report goes.
    fn delay(&self) -> Duration {
        if self.failures < REPORT_TRIES {
            REPORT_RETRY
        } else {
            REPORT_SLOW_RETRY
        }
    }
}

struct Service {
    wake: Wake,
    client: Option<Rc<Client>>,
    me: Weak<Service>,
    state: Cell<State>,
    /// The connection and the daemon's unique name, while it owns the name.
    peer: RefCell<Option<(gio::DBusConnection, String)>>,
    subscription: RefCell<Option<gio::SignalSubscription>>,
    /// Bumped on every owner change: a `List` reply from a previous owner is dropped.
    generation: Cell<u64>,
    /// The waits between the calls of `List` while the daemon does not answer.
    asking: Asking,
    /// The last change the daemon refused, in words, until the list closes.
    failed: RefCell<Option<String>>,
    /// `failed` is not yet read to a screen reader: it is read once, not at every rebuild.
    unread: Cell<bool>,
    /// The list popover is open: it says what failed. Closed, a failure is a notification.
    list_open: Cell<bool>,
    /// The new text of the popups replaced on screen, to announce: the card keeps its node, so
    /// a screen reader would not read it again.
    replaced: RefCell<Vec<(u32, String)>>,
    /// The popups that have a card, which a screen reader read as it appeared.
    drawn: RefCell<HashSet<u32>>,
    /// The `Close` calls under way, and whether the daemon has said `Closed` since.
    closing: RefCell<Vec<(u32, Rc<Cell<bool>>)>>,
    early: RefCell<VecDeque<(String, glib::Variant)>>,
    held: RefCell<Held>,
    /// Bumped whenever `held` changes: the cards drawn from it are drawn again.
    revision: Cell<u64>,
    popups: RefCell<Popups>,
    dnd: Cell<bool>,
    /// What the last press of the switch asks for, until the daemon answers it.
    asked: Cell<Option<bool>>,
    /// The number of that press.
    presses: Cell<u32>,
    /// The fullscreen reports to this owner.
    report: RefCell<Report>,
    ticking: Cell<bool>,
    last_tick: Cell<Option<Instant>>,
    /// A popover of the bar is open, or the pointer is over a popup: set by the module at
    /// every turn of the bar.
    paused: Cell<bool>,
    /// The control center's `Open` (CC9): false while it has no owner. The popups stay
    /// hidden while it is true.
    control_center_open: Cell<bool>,
    control_center_subscription: RefCell<Option<gio::SignalSubscription>>,
    /// Bumped on every owner change of the control center: a `GetAll` reply from a previous
    /// owner is dropped.
    control_center_generation: Cell<u64>,
    /// The actions waiting for their activation token, in the order the bar asked for them.
    invoking: RefCell<VecDeque<(u32, String)>>,
}

impl Service {
    fn start(wake: Wake, client: Option<Rc<Client>>) -> Rc<Service> {
        Rc::new_cyclic(|me: &Weak<Service>| {
            let (appeared, vanished) = (me.clone(), me.clone());
            // The watches live as long as the process: the service is the bar's. Their ids
            // are not kept, since gio 0.22 cannot name the type (`dbus::WatcherId` is
            // shadowed by `dbus_connection::WatcherId`) and dropping one does not unwatch.
            let _watch = gio::bus_watch_name(
                gio::BusType::Session,
                NAME,
                gio::BusNameWatcherFlags::NONE,
                move |connection, _, owner| {
                    if let Some(service) = appeared.upgrade() {
                        service.appeared(connection, owner);
                    }
                },
                move |_, _| {
                    if let Some(service) = vanished.upgrade() {
                        service.vanished();
                    }
                },
            );
            let (cc_appeared, cc_vanished) = (me.clone(), me.clone());
            let _control_center = gio::bus_watch_name(
                gio::BusType::Session,
                control_center::NAME,
                gio::BusNameWatcherFlags::NONE,
                move |connection, _, owner| {
                    if let Some(service) = cc_appeared.upgrade() {
                        service.control_center_appeared(connection, owner);
                    }
                },
                move |_, _| {
                    if let Some(service) = cc_vanished.upgrade() {
                        service.control_center_vanished();
                    }
                },
            );
            Service {
                wake,
                client,
                me: me.clone(),
                state: Cell::new(State::Absent),
                peer: RefCell::new(None),
                subscription: RefCell::new(None),
                generation: Cell::new(0),
                asking: Asking::default(),
                failed: RefCell::default(),
                unread: Cell::default(),
                list_open: Cell::default(),
                replaced: RefCell::default(),
                drawn: RefCell::default(),
                closing: RefCell::default(),
                early: RefCell::new(VecDeque::new()),
                held: RefCell::new(Held::default()),
                revision: Cell::new(0),
                popups: RefCell::new(Popups::default()),
                dnd: Cell::new(false),
                asked: Cell::default(),
                presses: Cell::default(),
                report: RefCell::new(Report::default()),
                ticking: Cell::new(false),
                last_tick: Cell::new(None),
                paused: Cell::new(false),
                control_center_open: Cell::new(false),
                invoking: RefCell::new(VecDeque::new()),
                control_center_subscription: RefCell::new(None),
                control_center_generation: Cell::new(0),
            }
        })
    }

    /// The control center owns its name: follow `Open`. The signal is subscribed before
    /// `GetAll` is asked, so no change falls between them.
    fn control_center_appeared(&self, connection: gio::DBusConnection, owner: &str) {
        let generation = self.control_center_generation.get().wrapping_add(1);
        self.control_center_generation.set(generation);
        let me = self.me.clone();
        let subscription = connection.subscribe_to_signal(
            Some(owner),
            Some("org.freedesktop.DBus.Properties"),
            Some("PropertiesChanged"),
            Some(control_center::PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let (Some(service), Some(open)) = (
                    me.upgrade(),
                    control_center::open_in_change(signal.parameters),
                ) {
                    service.set_control_center_open(open);
                }
            },
        );
        self.control_center_subscription.replace(Some(subscription));
        let me = self.me.clone();
        let owner = owner.to_owned();
        glib::spawn_future_local(async move {
            let reply = athanor_bar::bus::call(
                &connection,
                &owner,
                control_center::PATH,
                "org.freedesktop.DBus.Properties",
                "GetAll",
                Some(&(control_center::NAME,).to_variant()),
                athanor_bar::bus::TIMEOUT_MS,
            )
            .await;
            let Some(service) = me
                .upgrade()
                .filter(|service| service.control_center_generation.get() == generation)
            else {
                return;
            };
            match reply {
                Ok(reply) => {
                    if let Some(open) = control_center::open_in_get_all(&reply) {
                        service.set_control_center_open(open);
                    }
                }
                Err(err) => tracing::warn!(
                    error = %err,
                    "cannot read Open of the control center; the popups follow its signals"
                ),
            }
        });
    }

    /// Nobody owns the name: nothing is open.
    fn control_center_vanished(&self) {
        self.control_center_generation
            .set(self.control_center_generation.get().wrapping_add(1));
        self.control_center_subscription.take();
        self.set_control_center_open(false);
    }

    fn set_control_center_open(&self, open: bool) {
        if self.control_center_open.replace(open) != open {
            self.changed();
        }
    }

    /// A daemon owns the name: subscribe to its private signals first, so none is lost
    /// between the admission and the reply, then ask for the list.
    fn appeared(&self, connection: gio::DBusConnection, owner: &str) {
        self.reset();
        self.state.set(State::Listing);
        let me = self.me.clone();
        let subscription = connection.subscribe_to_signal(
            Some(owner),
            Some(INTERFACE),
            None,
            Some(PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some(service) = me.upgrade() {
                    service.signal(signal.signal_name, signal.parameters);
                }
            },
        );
        self.subscription.replace(Some(subscription));
        self.peer.replace(Some((connection, owner.to_owned())));
        self.list();
    }

    /// Asks the daemon for its notifications. A reply for an earlier owner is dropped.
    fn list(&self) {
        let Some((connection, owner)) = self.peer.borrow().clone() else {
            return;
        };
        let (me, generation) = (self.me.clone(), self.generation.get());
        glib::spawn_future_local(async move {
            let reply = connection
                .call_future(
                    Some(&owner),
                    PATH,
                    INTERFACE,
                    "List",
                    None,
                    None,
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await;
            if let Some(service) = me.upgrade() {
                if service.generation.get() == generation {
                    service.listed(reply);
                }
            }
        });
    }

    fn listed(&self, reply: Result<glib::Variant, glib::Error>) {
        let reply = match reply {
            Ok(reply) => reply,
            Err(err) => {
                // Still Listing: the signals that arrive meanwhile queue as before. A refusal is
                // asked again too, as the daemon refuses also when systemd is slow to say who asks.
                let delay = self.asking.missed("athanor-shelld's List", &err);
                let (me, generation) = (self.me.clone(), self.generation.get());
                glib::timeout_add_local_once(delay, move || {
                    if let Some(service) = me.upgrade() {
                        if service.generation.get() == generation {
                            service.list();
                        }
                    }
                });
                return;
            }
        };
        self.asking.answered("athanor-shelld's List");
        let Some((dnd, list)) = decode_list(&reply) else {
            tracing::error!(
                reply_type = reply.type_().as_str(),
                "athanor-shelld answered List with an unexpected type; notifications stay hidden"
            );
            self.stop(State::Absent);
            return;
        };
        self.dnd.set(dnd);
        self.popups.borrow_mut().clear();
        let count = list.len();
        // Held and Live before any popup is placed: a transient notice whose popup cannot
        // show (do not disturb, or its time ran out while no bar ran) is closed at once
        // (ruling 6), `close` reaches the daemon only in Live, and its removal from `held`
        // must not be undone by a later `replace_all`.
        self.held.borrow_mut().replace_all(list.clone());
        self.bump();
        self.state.set(State::Live);
        for notice in &list {
            self.place(notice);
        }
        tracing::info!("listed {count} notifications from athanor-shelld");
        let early: Vec<(String, glib::Variant)> = self.early.borrow_mut().drain(..).collect();
        for (name, parameters) in early {
            self.live_signal(&name, &parameters);
        }
        self.ensure_ticking();
        self.changed();
    }

    fn signal(&self, name: &str, parameters: &glib::Variant) {
        match self.state.get() {
            State::Listing => {
                let mut early = self.early.borrow_mut();
                if early.len() == EARLY_SIGNALS {
                    // ponytail: a fixed bound; the list reply carries the state these
                    // signals describe, so only an older transition is lost.
                    tracing::warn!("too many notification signals before the list arrived; the oldest is dropped");
                    early.pop_front();
                }
                early.push_back((name.to_owned(), parameters.clone()));
            }
            State::Live => {
                self.live_signal(name, parameters);
                self.ensure_ticking();
                self.changed();
            }
            State::Absent => {}
        }
    }

    fn live_signal(&self, name: &str, parameters: &glib::Variant) {
        match name {
            "Added" | "Replaced" => match parameters
                .try_child_value(0)
                .and_then(|value| Notice::decode(&value))
            {
                Some(notice) => self.arrived(notice),
                None => tracing::warn!(
                    signal = name,
                    "athanor-shelld sent a notification the bar cannot read; it is skipped"
                ),
            },
            "Closed" => match parameters.get::<(u32, u32)>() {
                Some((id, _reason)) => {
                    for (of, withdrawn) in self.closing.borrow().iter() {
                        if *of == id {
                            withdrawn.set(true);
                        }
                    }
                    self.closed(id);
                }
                None => tracing::warn!("athanor-shelld sent Closed with an unexpected type"),
            },
            "DoNotDisturbChanged" => match parameters.get::<DndChanged>() {
                Some((on, ..)) => self.dnd_is(on),
                None => tracing::warn!(
                    "athanor-shelld sent DoNotDisturbChanged with an unexpected type"
                ),
            },
            _ => {}
        }
    }

    fn arrived(&self, notice: Notice) {
        let id = notice.id;
        let visible = self.popups.borrow().visible();
        self.drawn.borrow_mut().retain(|id| visible.contains(id));
        // shortcut: a text that differs only in its digits is a progress, not read at each step;
        // read the `value` hint instead once athanor-shelld passes it on.
        let words = |of: &Notice| {
            let text = format!("{}\n{}", title(of), of.body);
            text.replace(|c: char| c.is_ascii_digit(), "")
        };
        let changed = self.drawn.borrow().contains(&id)
            && self
                .held
                .borrow()
                .get(id)
                .is_some_and(|old| words(old) != words(&notice));
        if changed {
            let text = format!("{}\n{}", title(&notice), notice.body);
            let mut replaced = self.replaced.borrow_mut();
            replaced.retain(|(of, _)| *of != id);
            replaced.push((id, text.trim_end().to_owned()));
        }
        self.place(&notice);
        let evicted = self.held.borrow_mut().arrived(notice);
        self.bump();
        for id in evicted {
            self.popups.borrow_mut().remove(id);
        }
    }

    /// Shows `notice`'s popup for the time the daemon says is left. A transient notice
    /// whose popup does not show is closed as expired at once (ruling 6).
    fn place(&self, notice: &Notice) {
        let shown =
            self.popups
                .borrow_mut()
                .show(notice.id, notice.popup_ms_left, notice.critical());
        if !shown && notice.transient {
            self.close(notice.id, EXPIRED);
        }
    }

    /// The popups in `ids` ended: their notices move to the list, a transient one closes.
    fn ended(&self, ids: &[u32]) {
        let transient: Vec<u32> = {
            let held = self.held.borrow();
            ids.iter()
                .copied()
                .filter(|id| held.get(*id).is_some_and(|notice| notice.transient))
                .collect()
        };
        for id in transient {
            self.close(id, EXPIRED);
        }
    }

    /// The daemon refused `method`: a notification closed here already, `closing`, with whether
    /// its popup showed, comes back unless a newer one has its id. The open list says what did
    /// not happen; with the list closed the words are returned, to be told as a notification.
    fn refused(&self, method: &'static str, closing: Option<(Notice, bool)>) -> Option<String> {
        let closing = closing.filter(|(notice, _)| self.held.borrow().get(notice.id).is_none());
        if let Some((notice, popup)) = closing {
            // shortcut: it returns as the newest; keep its place if that ever matters. Its popup
            // starts again with all the time the daemon gave it, not what was left when it
            // closed, which is fine: the person has yet to act on it.
            if popup {
                let critical = notice.critical();
                self.popups
                    .borrow_mut()
                    .show(notice.id, notice.popup_ms_left, critical);
            }
            for id in self.held.borrow_mut().arrived(notice) {
                self.popups.borrow_mut().remove(id);
            }
            self.bump();
        }
        let message = match method {
            "Close" => Some(tr("The notification could not be closed.")),
            "InvokeAction" => Some(tr("The action did not run.")),
            "SetDoNotDisturb" => Some(tr("Do not disturb could not be changed.")),
            _ => None,
        };
        let mut told = None;
        if let Some(message) = message {
            if self.list_open.get() {
                self.failed.replace(Some(message));
                self.unread.set(true);
                self.bump();
            } else {
                told = Some(message);
            }
        }
        self.changed();
        told
    }

    /// A failed `Close`: nothing to do for one the person did not ask for, as that of an expired
    /// popup, or for a notification the daemon no longer holds; else as `refused`.
    fn close_failed(
        &self,
        reason: u32,
        closing: Option<(Notice, bool)>,
        err: &glib::Error,
        said: &Cell<bool>,
    ) -> Option<String> {
        tracing::warn!(error = %err, "athanor-shelld did not close the notification");
        // InvalidArgs: the daemon does not hold it any more.
        if reason != DISMISSED || err.matches(gio::DBusError::InvalidArgs) {
            return None;
        }
        // A failure to close one of the bar's own notifications, its failure notices among
        // them, makes no further notification: the card coming back says it.
        let own = closing
            .as_ref()
            .is_some_and(|(notice, _)| notice.app_name == "athanor-bar");
        // One message for one "Clear all"; every card comes back all the same.
        let method = if said.get() { "" } else { "Close" };
        let told = self.refused(method, closing).filter(|_| !own);
        if told.is_some() || self.list_open.get() {
            said.set(true);
        }
        self.ensure_ticking();
        told
    }

    fn closed(&self, id: u32) {
        if self.held.borrow_mut().closed(id) {
            self.bump();
        }
        self.popups.borrow_mut().remove(id);
    }

    fn ensure_ticking(&self) {
        if self.ticking.get() || !self.popups.borrow().counting() {
            return;
        }
        self.ticking.set(true);
        self.last_tick.set(Some(Instant::now()));
        let me = self.me.clone();
        glib::timeout_add_local(TICK, move || match me.upgrade() {
            Some(service) => service.tick(),
            None => glib::ControlFlow::Break,
        });
    }

    fn tick(&self) -> glib::ControlFlow {
        let now = Instant::now();
        let elapsed = self
            .last_tick
            .replace(Some(now))
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        // While a popover of the bar or the control center is open the popups are hidden and
        // their time stands still (BR6, "Stacking", ruling 3); the pointer over them pauses
        // it too (ruling 4).
        if !self.control_center_open.get() && !self.paused.get() {
            let elapsed = u32::try_from(elapsed.as_millis()).unwrap_or(u32::MAX);
            let ended = self.popups.borrow_mut().tick(elapsed);
            if !ended.is_empty() {
                self.ended(&ended);
                self.changed();
            }
        }
        if self.popups.borrow().counting() {
            glib::ControlFlow::Continue
        } else {
            self.ticking.set(false);
            glib::ControlFlow::Break
        }
    }

    fn call(&self, method: &'static str, args: glib::Variant) {
        self.call_then(method, args, |_, _| {});
    }

    /// `call`, then `done` with the reply once the daemon accepted it, unless the daemon changed
    /// since. A refused call redraws, so a switch shows the service's state, not the refused wish.
    fn call_then(
        &self,
        method: &'static str,
        args: glib::Variant,
        done: impl FnOnce(&Service, &glib::Variant) + 'static,
    ) {
        self.call_ended(method, args, move |service, reply| match reply {
            Ok(reply) => done(service, &reply),
            Err(err) => {
                tracing::warn!(error = %err, method, "athanor-shelld did not accept the call");
                if let Some(summary) = service.refused(method, None) {
                    notify_failed(summary);
                }
            }
        });
    }

    /// `call`, then `done` with the reply or the failure, unless the daemon changed since.
    fn call_ended(
        &self,
        method: &'static str,
        args: glib::Variant,
        done: impl FnOnce(&Service, Result<glib::Variant, glib::Error>) + 'static,
    ) {
        if self.state.get() != State::Live {
            return;
        }
        let Some((connection, owner)) = self.peer.borrow().clone() else {
            return;
        };
        let (me, generation) = (self.me.clone(), self.generation.get());
        glib::spawn_future_local(async move {
            let reply = connection
                .call_future(
                    Some(&owner),
                    PATH,
                    INTERFACE,
                    method,
                    Some(&args),
                    None,
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MS,
                )
                .await;
            if let Some(service) = Service::same_owner(&me, generation) {
                done(&service, reply);
            }
        });
    }

    /// The service, unless it is gone or the daemon changed since `generation`.
    fn same_owner(me: &Weak<Service>, generation: u64) -> Option<Rc<Service>> {
        me.upgrade()
            .filter(|service| service.generation.get() == generation)
    }

    /// Closes `id` here at once and asks the daemon to close it; its `Closed` then finds
    /// nothing to remove. The caller redraws.
    fn close(&self, id: u32, reason: u32) {
        self.close_one_of(id, reason, Rc::default());
    }

    /// `close`, as one of the closes that share `said`: the first one refused says it.
    fn close_one_of(&self, id: u32, reason: u32, said: Rc<Cell<bool>>) {
        let popup = self.popups.borrow().visible().contains(&id);
        let closing = self.held.borrow().get(id).cloned();
        let closing = closing.map(|notice| (notice, popup));
        let withdrawn = Rc::new(Cell::new(false));
        self.closing.borrow_mut().push((id, withdrawn.clone()));
        self.call_ended("Close", (id, reason).to_variant(), move |service, reply| {
            service
                .closing
                .borrow_mut()
                .retain(|(_, call)| !Rc::ptr_eq(call, &withdrawn));
            if let Err(err) = reply {
                // The daemon withdrew it meanwhile: it holds it no more, no card comes back.
                if withdrawn.get() {
                    return;
                }
                if let Some(summary) = service.close_failed(reason, closing, &err, &said) {
                    notify_failed(summary);
                }
            }
        });
        self.closed(id);
    }

    fn dismiss(&self, id: u32) {
        self.close(id, DISMISSED);
        self.changed();
    }

    /// An action button, or a click on the text for "default": the call goes once the bar
    /// has the activation token of the click or key, which lets the application raise its
    /// window (BR4, "Actions").
    fn invoke(&self, id: u32, key: &str) {
        self.invoking.borrow_mut().push_back((id, key.to_owned()));
        (self.wake)(Wakeup::Activation(order::Module::Notifications));
    }

    /// The token for the oldest action waiting; without one the call still goes.
    fn invoke_with(&self, token: Option<String>) {
        let Some((id, key)) = self.invoking.borrow_mut().pop_front() else {
            return;
        };
        let token = token.unwrap_or_default();
        self.call("InvokeAction", (id, key.as_str(), token).to_variant());
    }

    /// The bar takes the new state only once the daemon accepted it; a refused call leaves the
    /// switch as the daemon has it.
    fn set_dnd(&self, on: bool) {
        let press = self.presses.get().wrapping_add(1);
        self.presses.set(press);
        self.asked.set(Some(on));
        let args = (on,).to_variant();
        self.call_ended("SetDoNotDisturb", args, move |service, reply| {
            if let Err(err) = &reply {
                tracing::warn!(error = %err, "athanor-shelld did not change do not disturb");
            }
            if let Some(summary) = service.dnd_answered(press, on, reply.is_ok()) {
                notify_failed(summary);
            }
        });
    }

    /// The daemon's answer to the switch's `press` for `on`; the text to say, as `refused`.
    fn dnd_answered(&self, press: u32, on: bool, accepted: bool) -> Option<String> {
        // A later press still waits for its own answer.
        if press == self.presses.get() {
            self.asked.take();
        }
        if !accepted {
            return self.refused("SetDoNotDisturb", None);
        }
        self.dnd_is(on);
        self.changed();
        None
    }

    /// Do not disturb as the switch shows it.
    fn shown_dnd(&self) -> bool {
        self.asked.get().unwrap_or(self.dnd.get())
    }

    /// Do not disturb is now `on` in the daemon, whoever changed it: the bar, Settings or a
    /// schedule. Turned on, it ends the popups it silences, and only the daemon knows which they
    /// are: an application's rule can bypass it (NC5).
    fn dnd_is(&self, on: bool) {
        if self.dnd_turned_on(on) {
            self.call_then("Silenced", ().to_variant(), |service, reply| {
                service.silence(reply);
            });
        }
    }

    /// Tells the daemon whether a window is fullscreen and activated (NC6), when it does not hold
    /// the answer yet. Without a compositor, or with one whose windows do not carry the state, the
    /// answer is that the bar cannot observe it, which NC6 publishes as `not-reported`; silence
    /// would leave `no-bar`.
    fn report_fullscreen(&self) {
        let now = self.client.as_ref().map_or((false, false), |client| {
            let windows = client.windows();
            fullscreen(
                client.observes_fullscreen(),
                windows.iter().map(|window| window.state),
            )
        });
        if self.to_report(now) {
            self.call_ended("ReportFullscreen", now.to_variant(), Service::report_ended);
        }
    }

    /// Whether `now` is to be sent, and records it: only to a daemon that listed.
    fn to_report(&self, now: Answer) -> bool {
        self.state.get() == State::Live && self.report.borrow_mut().send(now)
    }

    /// The report in flight ended: the answer of now follows at once, or after a delay when the
    /// report failed. The bar is not woken: it draws nothing of the report.
    fn report_ended(&self, reply: Result<glib::Variant, glib::Error>) {
        self.report.borrow_mut().answered(reply.is_ok());
        let Err(err) = reply else {
            self.report_fullscreen();
            return;
        };
        tracing::warn!(error = %err, "athanor-shelld did not accept the fullscreen report");
        let (me, generation) = (self.me.clone(), self.generation.get());
        let delay = self.report.borrow().delay();
        glib::spawn_future_local(async move {
            glib::timeout_future(delay).await;
            Service::retry_report(&me, generation);
        });
    }

    fn retry_report(me: &Weak<Service>, generation: u64) {
        if let Some(service) = Service::same_owner(me, generation) {
            service.report.borrow_mut().in_flight = None;
            service.report_fullscreen();
        }
    }

    /// Takes the state and says whether it went from off to on: only that ends popups, not
    /// another reason or end of one already on.
    fn dnd_turned_on(&self, on: bool) -> bool {
        !self.dnd.replace(on) && on
    }

    /// Ends the popups in `reply`, the daemon's `Silenced` after do not disturb turned on.
    fn silence(&self, reply: &glib::Variant) {
        let Some((silenced,)) = reply.get::<(Vec<u32>,)>() else {
            tracing::warn!(
                reply_type = reply.type_().as_str(),
                "athanor-shelld answered Silenced with an unexpected type; the popups end at their \
                 time"
            );
            return;
        };
        let ended = self.popups.borrow_mut().end_silenced(&silenced);
        self.ended(&ended);
        self.changed();
    }

    fn clear_all(&self) {
        let ids: Vec<u32> = self
            .held
            .borrow()
            .all()
            .iter()
            .map(|notice| notice.id)
            .collect();
        let said = Rc::default();
        for id in ids {
            self.close_one_of(id, DISMISSED, Rc::clone(&said));
        }
        self.changed();
    }

    fn vanished(&self) {
        if self.state.get() != State::Absent {
            tracing::info!("athanor-shelld left the bus; notifications are hidden");
        }
        self.stop(State::Absent);
    }

    fn reset(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.asking.reset();
        self.failed.take();
        self.asked.take();
        self.report.take();
        self.subscription.take();
        self.peer.take();
        self.early.borrow_mut().clear();
        // The next daemon counts its ids from the start again.
        self.replaced.borrow_mut().clear();
        self.closing.borrow_mut().clear();
        self.held.borrow_mut().replace_all(Vec::new());
        self.bump();
        self.popups.borrow_mut().clear();
    }

    fn stop(&self, state: State) {
        self.reset();
        self.state.set(state);
        self.changed();
    }

    fn bump(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
    }

    /// The bar asks the buttons whether they are stale at its next turn, the open list
    /// follows, and the popups are drawn again.
    fn changed(&self) {
        (self.wake)(Wakeup::Changed);
    }

    fn live(&self) -> bool {
        self.state.get() == State::Live
    }

    /// What the button shows; `None` while it is hidden.
    fn face(&self) -> Option<Face> {
        self.live().then(|| Face {
            dnd: self.dnd.get(),
            waiting: self.popups.borrow().waiting(),
        })
    }

    /// The popups to show now, newest first: none unless live, nor while the control center
    /// is open.
    fn visible(&self) -> Vec<u32> {
        if self.live() && !self.control_center_open.get() {
            self.popups.borrow().visible()
        } else {
            Vec::new()
        }
    }

    fn run(&self, act: &Act) {
        if self.failed.take().is_some() {
            self.bump();
            self.changed();
        }
        match act {
            Act::Close(id) => self.dismiss(*id),
            Act::Invoke(id, key) => self.invoke(*id, key),
            Act::ClearAll => self.clear_all(),
        }
    }
}

/// The body of `ReportFullscreen` (NC8): whether the bar can observe the fullscreen state, and
/// whether one of `windows` is fullscreen and activated.
fn fullscreen(observed: bool, mut windows: impl Iterator<Item = WindowState>) -> Answer {
    let active = observed && windows.any(|window| window.fullscreen && window.activated);
    (observed, active)
}

/// The `List` reply: do not disturb, and the last `CAPACITY` notifications, oldest first.
fn decode_list(reply: &glib::Variant) -> Option<(bool, Vec<Notice>)> {
    if reply.type_().as_str() != format!("(ba{WIRE_SIGNATURE})") {
        return None;
    }
    let dnd = reply.try_child_value(0)?.get::<bool>()?;
    let list = reply.try_child_value(1)?;
    let count = list.n_children();
    let notices = (count.saturating_sub(notices::CAPACITY)..count)
        .filter_map(|index| list.try_child_value(index))
        .filter_map(|value| Notice::decode(&value))
        .collect();
    Some((dnd, notices))
}

fn app_name(notice: &Notice) -> String {
    if notice.app_name.is_empty() {
        tr("Unknown application")
    } else {
        notice.app_name.clone()
    }
}

/// The card's name and title: the summary, else the application's name.
fn title(notice: &Notice) -> String {
    if notice.summary.is_empty() {
        app_name(notice)
    } else {
        notice.summary.clone()
    }
}

/// What the button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Face {
    dnd: bool,
    waiting: usize,
}

/// What a widget of a card or of the list does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    Close(u32),
    Invoke(u32, String),
    ClearAll,
}

/// The widgets of one surface's cards that answer.
#[derive(Default)]
struct Acts {
    buttons: Vec<(WidgetId, Act)>,
    /// The text of each card whose application offers "default": a click on it invokes it.
    texts: Vec<(WidgetId, u32)>,
    /// The title and the body of each card.
    said: Vec<(u32, [String; 2])>,
}

impl Acts {
    fn act(&self, widget: WidgetId) -> Option<Act> {
        self.buttons
            .iter()
            .find(|(id, _)| *id == widget)
            .map(|(_, act)| act.clone())
    }

    /// Ends the press or the held Space of `old`, drawn with these, on a button whose words, or
    /// whose card's title, changed in `new`, drawn with `now`: the person pressed the old ones,
    /// and an application may give another message the same id. So does another body, but for the
    /// card's Close, as a progress changes it. The button keeps the focus.
    fn follow(&self, old: &mut Ui, now: &Acts, new: &Ui) {
        let words = |ui: &Ui, button: WidgetId| match &ui.widget(button).kind {
            Kind::LabelledButton { label, .. } => Some(label.clone()),
            _ => None,
        };
        let Some(focus) = old.focus() else { return };
        let Some(act) = self.act(focus) else { return };
        let (Act::Invoke(id, _) | Act::Close(id)) = act else {
            return;
        };
        let said = |acts: &Acts| {
            let [title, body] = &acts.said.iter().find(|(of, _)| *of == id)?.1;
            let body = matches!(act, Act::Invoke(..)).then(|| body.clone());
            Some((title.clone(), body))
        };
        let was = words(old, focus);
        let same = |(button, of): &(WidgetId, Act)| *of == act && words(new, *button) == was;
        if said(self) != said(now) || !now.buttons.iter().any(same) {
            // Both end here, on a surface that is leaving: the click goes nowhere.
            old.pointer_leave();
            let _ = old.release_key(Key::Text(" ".into()));
        }
    }

    /// The notification whose text is under `at`, beside every focusable widget, inside
    /// `within` when the cards scroll.
    fn text_at(&self, ui: &Ui, within: Option<WidgetId>, at: (f32, f32)) -> Option<u32> {
        let (x, y) = at;
        if ui.hit(x, y).is_some() || within.is_some_and(|w| !ui.widget(w).rect.contains(x, y)) {
            return None;
        }
        self.texts
            .iter()
            .find(|(text, _)| ui.widget(*text).rect.contains(x, y))
            .map(|(_, id)| *id)
    }
}

/// The type and ink of the cards, as calmo's `bar-popover-title` and `bar-popover-note`.
struct Style {
    title: TextStyle,
    note: TextStyle,
    secondary: Rgba,
    /// A critical card's outline.
    critical: Rgba,
    /// `.bar-badge`: the small size, semibold.
    badge: TextStyle,
}

impl Style {
    fn of(appearance: &Appearance) -> Style {
        let palette = sal::palette(appearance);
        let note = TextStyle {
            scale: sal::size::CAPTION.scale,
            weight: sal::size::CAPTION.weight,
            ..TextStyle::default()
        };
        Style {
            title: TextStyle {
                weight: 600,
                ..TextStyle::default()
            },
            badge: TextStyle {
                weight: 600,
                ..note.clone()
            },
            note,
            secondary: Rgba(palette.ink2),
            critical: Rgba(palette.warn),
        }
    }
}

/// Where a card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Popup,
    List,
}

/// The images of the cards, from the notification or the icon theme.
struct Pictures {
    theme: IconTheme,
    /// Themed icons by name, size, scale and ink; `None` for one the theme lacks.
    cache: HashMap<(String, u16, u16, [u8; 4]), Option<Image>>,
}

impl Pictures {
    fn icon(&mut self, name: &str, size: u16, scale: u16, ink: Rgba) -> Option<Image> {
        let theme = &self.theme;
        self.cache
            .entry((name.to_owned(), size, scale, ink.0))
            .or_insert_with(|| match theme.image(name, size, scale) {
                Ok(image) if name.ends_with("-symbolic") => Some(image.tinted(ink)),
                Ok(image) => Some(image),
                // A name the theme lacks falls back, as GTK's `has_icon` did, without a line
                // the session log would count as an error.
                Err(err) => {
                    tracing::debug!(error = %err, icon = name, "no such icon");
                    None
                }
            })
            .clone()
    }

    /// The image data, else the file, else the icon name, else the application's icon, else
    /// a generic one (BR4, "Images").
    fn picture(&mut self, notice: &Notice, scale: u16, ink: Rgba) -> Option<Image> {
        let own = match &notice.picture {
            Picture::Pixels {
                width,
                height,
                rgba,
            } => Image::from_rgba8(*width, *height, rgba.clone()).ok(),
            Picture::File(path) => {
                notices::read_icon_file(path).and_then(|bytes| Image::from_png(&bytes).ok())
            }
            Picture::Name(name) if notices::is_icon_name(name) => {
                self.icon(name, PICTURE, scale, ink)
            }
            Picture::Name(_) | Picture::None => None,
        };
        own.or_else(|| {
            let entry = notice.desktop_entry.as_deref()?;
            let info = DesktopAppInfo::new(&format!("{entry}.desktop"))?;
            self.icon(&entry_icon(Some(&info)), PICTURE, scale, ink)
        })
        .or_else(|| self.icon(FALLBACK_ICON, PICTURE, scale, ink))
    }
}

/// A column of `spacing` under `parent`, as a vertical GTK box.
fn column(ui: &mut Ui, parent: WidgetId, spacing: f32) -> WidgetId {
    let id = ui.add(parent, Kind::Column);
    ui.set_spacing(id, Some(spacing));
    id
}

/// An inline of `spacing` under `parent`, as a horizontal GTK box.
fn row(ui: &mut Ui, parent: WidgetId, spacing: f32) -> WidgetId {
    let id = ui.inline(parent, [0.0, 0.0]);
    ui.set_spacing(id, Some(spacing));
    id
}

/// A label of a card: plain text, so markup shows as text (SH12), wrapped at the card's
/// width and cut after `lines`.
fn text_label(
    ui: &mut Ui,
    parent: WidgetId,
    text: &str,
    lines: u32,
    style: &TextStyle,
) -> WidgetId {
    let label = ui.add(parent, Kind::Label(text.to_owned()));
    let mut wrap = Wrap::default();
    wrap.max_width_chars = NonZeroU32::new(TEXT_CHARS);
    wrap.lines = NonZeroU32::new(lines);
    ui.set_wrap(label, Some(wrap));
    ui.set_text_style(label, style.clone());
    label
}

/// What a card is drawn with.
struct Paint<'a> {
    style: &'a Style,
    picture: Option<Image>,
    close: Option<Image>,
}

/// One notification under `parent`. A popup is an alert, so a screen reader reads it (BR4);
/// in the list it is a group. Its name is the title.
fn card(
    ui: &mut Ui,
    parent: WidgetId,
    notice: &Notice,
    place: Place,
    paint: Paint,
    acts: &mut Acts,
) {
    let title = title(notice);
    let (holder, margin) = match place {
        Place::Popup => (ui.alert(parent, &title), POPUP_MARGIN),
        Place::List => (ui.add(parent, Kind::Group(title.clone())), [0.0; 4]),
    };
    // Two notifications may have one title and one body.
    ui.set_key(holder, notice.id);
    let island = ui.island(holder, true, margin);
    // GTK's size request of 360 counts the popup's margin in, as Sal's least width does.
    ui.set_min_width(island, CARD_WIDTH);
    if notice.critical() {
        ui.set_ink(island, Some(paint.style.critical));
    }
    let content = column(ui, island, 8.0);
    let top = row(ui, content, 10.0);
    if let Some(picture) = paint.picture {
        // In a column, so that it keeps its size at the top; decoration: the title says what
        // the notification is.
        let side = ui.add(top, Kind::Column);
        let image = ui.image(side, picture, f32::from(PICTURE), "");
        ui.set_align(image, [Align::Start, Align::Start]);
    }
    let text = column(ui, top, 2.0);
    ui.set_fill(text, true);
    if place == Place::Popup {
        let app = text_label(ui, text, &app_name(notice), 1, &paint.style.note);
        ui.set_ink(app, Some(paint.style.secondary));
    }
    text_label(ui, text, &title, 2, &paint.style.title);
    if !notice.body.is_empty() {
        text_label(ui, text, &notice.body, 4, &TextStyle::default());
    }
    if notice.has_default {
        acts.texts.push((text, notice.id));
    }
    acts.said
        .push((notice.id, [title.clone(), notice.body.clone()]));
    let end = ui.add(top, Kind::Column);
    let close_name = tr_with("Close {title}", "title", &title);
    let close = match paint.close {
        Some(image) => ui.icon_button(end, &close_name, image, f32::from(ICON), None),
        None => ui.add(end, Kind::Button(close_name.clone())),
    };
    // The body beside it may change, as a progress does.
    ui.set_key(close, "close");
    ui.set_align(close, [Align::Start, Align::Start]);
    ui.set_tooltip(close, Some(&close_name));
    acts.buttons.push((close, Act::Close(notice.id)));
    if !notice.actions.is_empty() {
        let actions = row(ui, content, 6.0);
        ui.set_align(actions, [Align::End, Align::Start]);
        for (at, action) in notice.actions.iter().enumerate() {
            // Each in its own column: an action that goes has none beside it to take its focus.
            let holder = ui.add(actions, Kind::Column);
            let button = ui.labelled_button(holder, &action.label, None, 0.0, &action.label);
            // Its label may change, as "Pause" to "Play". Two actions may have one key, and an
            // action's may be "close", as the button above.
            let before = notice.actions.iter().take(at);
            let same = before.filter(|other| other.key == action.key).count();
            ui.set_key(button, (same, &action.key));
            acts.buttons
                .push((button, Act::Invoke(notice.id, action.key.clone())));
        }
    }
}

/// The open list and what it was drawn from.
struct List {
    acts: Acts,
    /// Those of the list this one replaced.
    before: Acts,
    scroll: Option<WidgetId>,
    switch: WidgetId,
    /// The line of the change the daemon refused.
    failed: Option<WidgetId>,
    revision: u64,
}

/// The list popover: the header with "Clear all", the cards by application, newest first,
/// and do not disturb. The cards scroll once they are taller than `LIST_HEIGHT`. The line of a
/// failure is on the side the list grows to, where it moves no card.
fn build_list(
    cx: &mut Cx,
    service: &Service,
    pictures: &mut Pictures,
    style: &Style,
) -> (Ui, List) {
    let name = tr("Notifications");
    let (mut ui, frame) = look::popover(&name, cx.theme.clone(), cx.rtl, cx.top);
    // A list that empties or fills is the same view to the menu opened in its place.
    ui.set_key(Ui::ROOT, "notifications");
    let ink = cx.theme.text;
    let content = column(&mut ui, frame, 10.0);
    let line = |ui: &mut Ui| {
        let message = service.failed.borrow();
        let message = message.as_deref()?;
        let label = ui.add(content, Kind::Label(message.into()));
        // Keyed: the line comes and goes beside the switch, which keeps the focus.
        ui.set_key(label, "failed");
        ui.set_text_style(label, style.note.clone());
        if service.unread.replace(false) {
            ui.announce(message, athanor_sal::Priority::Polite);
        }
        Some(label)
    };
    let above = if cx.top { None } else { line(&mut ui) };
    let header = row(&mut ui, content, 8.0);
    let heading = ui.add(header, Kind::Label(name));
    ui.set_text_style(heading, style.title.clone());
    ui.set_fill(heading, true);
    let clear_name = tr("Clear all");
    let clear = ui.labelled_button(header, &clear_name, None, 0.0, &clear_name);
    // Keyed: a notification that arrives leaves the click under way.
    ui.set_key(clear, "clear");
    let mut acts = Acts::default();
    acts.buttons.push((clear, Act::ClearAll));
    // A transient notification never reaches the list (BR4).
    let listed: Vec<Notice> = service
        .held
        .borrow()
        .all()
        .iter()
        .filter(|notice| !notice.transient)
        .cloned()
        .collect();
    ui.set_sensitive(clear, !listed.is_empty());
    let mut viewport = None;
    if listed.is_empty() {
        let empty = ui.add(content, Kind::Label(tr("No notifications")));
        ui.set_text_style(empty, style.note.clone());
        ui.set_ink(empty, Some(style.secondary));
        // It comes and goes, and the switch below stays the same.
        ui.set_key(empty, "empty");
    } else {
        let scroll = ui.scroll(content, LIST_HEIGHT);
        ui.set_natural_height(scroll, true);
        viewport = Some(scroll);
        let groups = column(&mut ui, scroll, 12.0);
        ui.set_min_width(groups, CARD_WIDTH);
        let close = pictures.icon("window-close-symbolic", ICON, cx.scale, ink);
        for group in notices::groups(&listed) {
            let Some(first) = group.first() else {
                continue;
            };
            let name = app_name(first);
            let holder = ui.add(groups, Kind::Group(name.clone()));
            ui.set_spacing(holder, Some(6.0));
            let heading = ui.add(holder, Kind::Label(name));
            ui.set_text_style(heading, style.note.clone());
            ui.set_ink(heading, Some(style.secondary));
            for notice in group {
                let paint = Paint {
                    style,
                    picture: pictures.picture(notice, cx.scale, ink),
                    close: close.clone(),
                };
                card(&mut ui, holder, notice, Place::List, paint, &mut acts);
            }
        }
    }
    let separator = ui.add(content, Kind::Separator);
    ui.set_fill(separator, true);
    let switch = ui.switch(content, &tr("Do not disturb"), service.shown_dnd());
    let failed = if cx.top { line(&mut ui) } else { above };
    let list = List {
        acts,
        before: Acts::default(),
        scroll: viewport,
        switch,
        failed,
        revision: service.revision.get(),
    };
    (ui, list)
}

/// One output's popups surface.
struct Window {
    id: SurfaceId,
    acts: Acts,
    /// What it shows: `None` while hidden.
    shown: Option<Shown>,
    /// The pointer is over it (ruling 4).
    inside: bool,
}

/// What a popups surface was drawn from.
#[derive(Clone, PartialEq)]
struct Shown {
    ids: Vec<u32>,
    revision: u64,
    theme: Theme,
    top: bool,
    rtl: bool,
    /// The output's: the icons are drawn for it.
    scale: u16,
}

impl Shown {
    fn new(ids: Vec<u32>, revision: u64, theme: Theme, top: bool, rtl: bool, scale: u16) -> Shown {
        Shown {
            scale,
            ids,
            revision,
            theme,
            top,
            rtl,
        }
    }
}

/// The popups surface on the panel's edge, at its end corner: shown, it takes the pointer,
/// hidden none of it. Never the keyboard (ruling 14), no exclusive zone.
fn options(top: bool, rtl: bool, shown: bool) -> LayerOptions {
    let mut options = LayerOptions::new(Layer::Top);
    options.namespace = NAMESPACE.to_owned();
    // The margins run top, right, bottom, left.
    let (edge, edge_margin) = if top {
        (Anchor::TOP, 0)
    } else {
        (Anchor::BOTTOM, 2)
    };
    let (end, end_margin) = if rtl {
        (Anchor::LEFT, 3)
    } else {
        (Anchor::RIGHT, 1)
    };
    options.anchor = edge | end;
    options.margin[edge_margin] = MARGIN;
    options.margin[end_margin] = MARGIN;
    options.keyboard = KeyboardInteractivity::None;
    options.input_region = (!shown).then(Vec::new);
    options
}

/// The popups' look: the popover's, with the card's corners and padding and no arrow.
fn popups_theme(theme: &Theme) -> Theme {
    let mut theme = theme.clone();
    theme.island_radius = CARD_RADIUS;
    theme.island_padding = CARD_PADDING;
    theme.island_arrow = 0.0;
    theme
}

/// A hidden surface's widgets: none, 1 by 1.
fn hidden(theme: &Theme, rtl: bool) -> Ui {
    let mut ui = Ui::new("", popups_theme(theme), rtl);
    ui.min_width = 1.0;
    ui.min_height = 1.0;
    ui
}

struct Notifications {
    service: Rc<Service>,
    pictures: Pictures,
    /// What the buttons show.
    drawn: Option<Face>,
    list: Option<List>,
    /// The popups surfaces, by output name.
    windows: HashMap<String, Window>,
    /// The output each visible popup was put on.
    placed: HashMap<u32, String>,
}

pub fn new(start: &Start) -> Option<Box<dyn Module>> {
    let client = start.client.cloned();
    Some(Box::new(Notifications {
        service: Service::start(start.wake.clone(), client),
        pictures: Pictures {
            theme: IconTheme::system(ICON_THEME),
            cache: HashMap::new(),
        },
        drawn: None,
        list: None,
        windows: HashMap::new(),
        placed: HashMap::new(),
    }))
}

impl Notifications {
    /// The output of the activated window, else the first (BR4).
    fn target(&self, outputs: &[String]) -> Option<usize> {
        let activated = self.service.client.as_ref().and_then(|client| {
            client
                .windows()
                .into_iter()
                .find(|window| window.state.activated)
                .map(|window| window.outputs)
        });
        target_output(activated.as_deref(), outputs)
    }

    /// The cards of `ids`, newest nearest the panel.
    fn popups(&mut self, around: &Around, ids: &[u32], scale: u16) -> (Ui, Acts) {
        let theme = popups_theme(around.theme);
        let ink = theme.text;
        let mut ui = Ui::new(&tr("Notifications"), theme, around.rtl);
        ui.set_spacing(Ui::ROOT, Some(0.0));
        let style = Style::of(&Appearance::read());
        let close = self
            .pictures
            .icon("window-close-symbolic", ICON, scale, ink);
        let mut ordered: Vec<Notice> = {
            let held = self.service.held.borrow();
            ids.iter().filter_map(|id| held.get(*id).cloned()).collect()
        };
        if !around.top {
            ordered.reverse();
        }
        let mut acts = Acts::default();
        for notice in &ordered {
            let paint = Paint {
                style: &style,
                picture: self.pictures.picture(notice, scale, ink),
                close: close.clone(),
            };
            card(&mut ui, Ui::ROOT, notice, Place::Popup, paint, &mut acts);
        }
        self.service.drawn.borrow_mut().extend(ids);
        let mut read = Vec::new();
        self.service.replaced.borrow_mut().retain(|(id, text)| {
            let here = ids.contains(id);
            if here {
                read.push(text.clone());
            }
            !here
        });
        if !read.is_empty() {
            ui.announce(&read.join("\n"), athanor_sal::Priority::Polite);
        }
        (ui, acts)
    }

    fn window(&self, surface: SurfaceId) -> Option<&Window> {
        self.windows.values().find(|window| window.id == surface)
    }
}

impl Module for Notifications {
    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        let face = self.service.face();
        self.drawn = face;
        let face = face?;
        let icon = if face.dnd {
            "notifications-disabled-symbolic"
        } else {
            "preferences-system-notifications-symbolic"
        };
        let name = if face.waiting > 0 {
            tr_with(
                "Notifications, {count} waiting",
                "count",
                &face.waiting.to_string(),
            )
        } else {
            tr("Notifications")
        };
        let button = match cx.icons.image(icon, ICON, cx.scale) {
            Some(image) if face.waiting > 0 => {
                let badge = format!("+{}", face.waiting);
                let button = ui.labelled_button(group, &name, Some(image), f32::from(ICON), &badge);
                ui.set_text_style(button, Style::of(&Appearance::read()).badge);
                button
            }
            _ => cx
                .icons
                .button(ui, group, icon, ICON, cx.scale, &name, None),
        };
        ui.set_tooltip(button, Some(&name));
        Some(button)
    }

    fn stale(&self, _cx: &Cx) -> bool {
        self.drawn != self.service.face()
    }

    /// The list as the bar's popover, an interim until the control center's panel holds it
    /// (doc_notification_center.md NC1, issue #1189).
    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        if !self.service.live() {
            return None;
        }
        let style = Style::of(&Appearance::read());
        self.service.list_open.set(true);
        let (ui, mut list) = build_list(cx, &self.service, &mut self.pictures, &style);
        list.before = self.list.take().map(|old| old.acts).unwrap_or_default();
        self.list = Some(list);
        Some(ui)
    }

    fn follow(&mut self, old: &mut Ui, new: &Ui) {
        if let Some(list) = &self.list {
            list.before.follow(old, &list.acts, new);
        }
    }

    fn event(&mut self, cx: &mut Cx, ui: &mut Ui, event: Event) -> Reply {
        let Some(list) = &self.list else {
            return Reply::Stay;
        };
        let mut done = Reply::Stay;
        // The person moved on: the last failure is not what the list says now.
        if matches!(event, Event::Toggled(_) | Event::Clicked(_))
            && self.service.failed.take().is_some()
        {
            if !cx.top {
                // The list stands on the bar: without the line above it, it is placed again.
                done = Reply::Reopen;
            } else if let Some(line) = list.failed {
                ui.set_visible(line, false);
            }
        }
        match event {
            Event::Toggled(widget) if widget == list.switch => {
                self.service.set_dnd(ui.is_active(widget));
            }
            Event::Clicked(widget) => {
                if let Some(act) = list.acts.act(widget) {
                    self.service.run(&act);
                }
            }
            _ => {}
        }
        done
    }

    /// The list follows the notifications; the switch follows do not disturb in place.
    fn refresh(&mut self, _cx: &mut Cx, ui: &mut Ui) -> Reply {
        let Some(list) = &self.list else {
            return Reply::Stay;
        };
        if !self.service.live() {
            return Reply::Close;
        }
        if list.revision != self.service.revision.get() {
            return Reply::Reopen;
        }
        let dnd = self.service.shown_dnd();
        if ui.is_active(list.switch) != dnd {
            ui.set_active(list.switch, dnd);
        }
        Reply::Stay
    }

    fn closed(&mut self) {
        self.list = None;
        self.service.list_open.set(false);
        self.service.failed.take();
    }

    fn activation_token(&mut self, token: Option<String>) {
        self.service.invoke_with(token);
    }

    /// The popups, each on the output it was put on (BR4): a new popup goes to the output of
    /// the activated window and stays there when the focus moves, so nothing is drawn twice.
    /// The output with an open popover of the bar shows none, and a new popup waits for it
    /// (BR6, "Stacking"). An output with nothing to show keeps its surface, emptied.
    fn surfaces(&mut self, shell: &mut Shell, around: &Around) {
        self.windows
            .retain(|_, window| shell.ui(window.id).is_some());
        let inside = self.windows.values().any(|window| window.inside);
        self.service.paused.set(around.popover || inside);
        // Every change of a window, and the list's arrival, bring a turn of the bar here.
        self.service.report_fullscreen();
        let visible = self.service.visible();
        let outputs: Vec<(String, u16)> = shell
            .outputs()
            .filter_map(|info| {
                let scale = u16::try_from(info.scale_factor.clamp(1, 16)).unwrap_or(1);
                Some((info.name.clone()?, scale))
            })
            .collect();
        let names: Vec<String> = outputs.iter().map(|(name, _)| name.clone()).collect();
        let covered = around.covered.map(str::to_owned);
        let target = self.target(&names);
        let plan = place(&mut self.placed, &visible, &names, target, covered.as_ref());
        for ((output, scale), ids) in outputs.into_iter().zip(plan) {
            let shown = (!ids.is_empty()).then(|| {
                let revision = self.service.revision.get();
                let theme = around.theme.clone();
                Shown::new(ids, revision, theme, around.top, around.rtl, scale)
            });
            let open = self.windows.get(&output).map(|window| window.id);
            if open.is_none() && shown.is_none()
                || self
                    .windows
                    .get(&output)
                    .is_some_and(|window| window.shown == shown)
            {
                continue;
            }
            let (ui, acts) = match &shown {
                Some(shown) => self.popups(around, &shown.ids, scale),
                None => (hidden(around.theme, around.rtl), Acts::default()),
            };
            let layer = options(around.top, around.rtl, shown.is_some());
            let id = match open {
                Some(id) => {
                    if let (Some(window), Some(old)) = (self.windows.get(&output), shell.ui_mut(id))
                    {
                        window.acts.follow(old, &acts, &ui);
                    }
                    if shell.replace_ui(id, ui).is_none() {
                        tracing::error!(output, "the notification popups' surface is gone");
                        continue;
                    }
                    if let Err(err) = shell.set_layer(id, &layer) {
                        tracing::error!(error = %err, output, "cannot place the notification popups");
                    }
                    if let Err(err) = shell.set_accessible(id, shown.is_some()) {
                        tracing::error!(error = %err, output, "cannot show or hide the notification popups");
                    }
                    id
                }
                None => match shell.open_layer(ui, layer, Some(&output)) {
                    Ok(id) => id,
                    Err(err) => {
                        tracing::error!(error = %err, output, "cannot open the notification popups");
                        continue;
                    }
                },
            };
            // A surface that stops taking input never sees the pointer leave.
            let inside = shown.is_some()
                && self
                    .windows
                    .get(&output)
                    .is_some_and(|window| window.inside);
            self.windows.insert(
                output,
                Window {
                    id,
                    acts,
                    shown,
                    inside,
                },
            );
        }
        self.service.replaced.borrow_mut().clear();
    }

    fn surface_event(&mut self, surface: SurfaceId, event: &Event) {
        let Event::Clicked(widget) = event else {
            return;
        };
        if let Some(act) = self
            .window(surface)
            .and_then(|window| window.acts.act(*widget))
        {
            self.service.run(&act);
        }
    }

    fn control_center_open(&self) -> bool {
        self.service.control_center_open.get()
    }

    fn pointer(&mut self, surface: SurfaceId, inside: bool) {
        if let Some(window) = self
            .windows
            .values_mut()
            .find(|window| window.id == surface)
        {
            window.inside = inside;
        }
    }

    fn pressed(&mut self, ui: &Ui, surface: Option<SurfaceId>, at: (f32, f32)) {
        let id = match surface {
            None => self
                .list
                .as_ref()
                .and_then(|list| list.acts.text_at(ui, list.scroll, at)),
            Some(surface) => self
                .window(surface)
                .and_then(|window| window.acts.text_at(ui, None, at)),
        };
        if let Some(id) = id {
            self.service.run(&Act::Invoke(id, "default".to_owned()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A notification whose title is always the same.
    fn notice(id: u32, body: &str) -> Notice {
        Notice {
            id,
            app_name: "Mail".into(),
            summary: "A message".into(),
            body: body.into(),
            actions: Vec::new(),
            has_default: false,
            urgency: notices::Urgency::Normal,
            transient: false,
            resident: false,
            desktop_entry: None,
            picture: Picture::None,
            popup_ms_left: 0,
        }
    }

    /// Runs `test` with what draws the list of the notifications of these ids, which all have one
    /// title and this body.
    fn lists(test: impl FnOnce(&mut dyn FnMut(&[u32], &str) -> (Ui, List))) {
        live(|service, _| {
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
            let mut pictures = Pictures {
                theme: IconTheme::system("Adwaita"),
                cache: HashMap::new(),
            };
            let style = Style::of(&Appearance::default());
            test(&mut |ids, body| {
                let held = ids.iter().map(|&id| notice(id, body)).collect();
                service.held.borrow_mut().replace_all(held);
                build_list(&mut cx, &service, &mut pictures, &style)
            });
        });
    }

    /// The list drawn again keeps the focus on the do not disturb switch, whether it empties,
    /// fills or changes. The shell takes the menu it opens in place of the list for the same one
    /// by the root's key, as the full list and the empty one have no other in common: so the old
    /// list is given the key here, and `Ui::carry` passes nothing unless the new one has it too.
    #[test]
    fn a_list_drawn_again_is_the_same_view() {
        lists(|list| {
            for (was, now) in [(vec![1], vec![]), (vec![], vec![1]), (vec![1], vec![2, 1])] {
                let (mut before, old) = list(&was, "");
                assert_eq!(old.scroll.is_none(), was.is_empty());
                before.set_key(Ui::ROOT, "notifications");
                before.set_focus(Some(old.switch));
                assert_eq!(before.focus(), Some(old.switch));
                let (mut after, new) = list(&now, "");
                after.carry(&before);
                assert_eq!(after.focus(), Some(new.switch), "{was:?} to {now:?}");
            }
        });
    }

    /// The focus on a card's Close stays on that notification's, also when its body changes, and on
    /// none once it went: never on that of another with the same title and body.
    #[test]
    fn the_focus_on_a_card_follows_its_notification() {
        let close = |list: &List, id: u32| {
            let mut buttons = list.acts.buttons.iter();
            let found = buttons.find(|(_, act)| matches!(act, Act::Close(of) if *of == id));
            found.map(|(button, _)| *button)
        };
        lists(|list| {
            for (was, now) in [
                (vec![1, 2], vec![2]),
                (vec![1, 2], vec![3, 2]),
                (vec![2], vec![1, 2]),
                (vec![1, 2], vec![1]),
                (vec![2], vec![1]),
            ] {
                for body in ["40%", "41%"] {
                    let (mut before, old) = list(&was, "40%");
                    let on = close(&old, 2);
                    before.set_focus(on);
                    assert!(on.is_some() && before.focus() == on);
                    let (mut after, new) = list(&now, body);
                    after.carry(&before);
                    assert_eq!(after.focus(), close(&new, 2), "{was:?} to {now:?}, {body}");
                }
            }
        });
    }

    /// A popup's Close stays the same when its body changes, and is not that of the next popup with
    /// the same title: a screen reader that holds it would close one not read yet. `Ui::carry`
    /// passes the focus by the same match as the accessible objects.
    #[test]
    fn a_popup_is_not_taken_for_another_with_its_title() {
        let style = Style::of(&Appearance::default());
        let popup = |id: u32, body: &str| {
            let mut ui = Ui::new("", popups_theme(&Theme::default()), false);
            let mut acts = Acts::default();
            let paint = Paint {
                style: &style,
                picture: None,
                close: None,
            };
            let notice = notice(id, body);
            card(&mut ui, Ui::ROOT, &notice, Place::Popup, paint, &mut acts);
            (ui, acts.buttons[0].0)
        };
        for id in [1, 2] {
            let (mut before, was) = popup(1, "40%");
            before.set_focus(Some(was));
            assert_eq!(before.focus(), Some(was));
            let (mut after, now) = popup(id, "41%");
            after.carry(&before);
            assert_eq!(after.focus(), (id == 1).then_some(now), "{id}");
        }
    }

    /// NC8: a change the bar did not ask for, as a schedule's, moves its switch; a body of another
    /// type moves nothing. Turned on, it ends the popups the daemon says it silences and no other,
    /// and one already on ends none.
    #[test]
    fn the_bar_follows_a_do_not_disturb_it_did_not_set() {
        let context = glib::MainContext::new();
        let followed = context.with_thread_default(|| {
            let service = Service::start(Rc::new(|_| {}), None);
            service.state.set(State::Live);
            assert!(service.popups.borrow_mut().show(1, 60_000, false));
            assert!(service.popups.borrow_mut().show(2, 60_000, true));
            assert!(service.popups.borrow_mut().show(3, 60_000, false));
            let none = HashMap::<String, String>::new();
            let body = |on: bool| (on, "schedule", 0u64, none.clone()).to_variant();
            service.signal("DoNotDisturbChanged", &(true,).to_variant());
            assert!(!service.dnd.get());
            service.signal("DoNotDisturbChanged", &body(true));
            assert!(service.dnd.get());
            let shown = || {
                let mut shown = service.popups.borrow().visible();
                shown.sort_unstable();
                shown
            };
            assert_eq!(
                shown(),
                [1, 2, 3],
                "until the daemon says which are silenced"
            );
            service.silence(&(Vec::<u32>::new(),).to_variant());
            assert_eq!(shown(), [1, 2, 3], "off again before the answer");
            service.silence(&(true,).to_variant());
            assert_eq!(shown(), [1, 2, 3], "an answer of another type");
            // 4 has no popup here.
            service.silence(&(vec![3u32, 4],).to_variant());
            assert_eq!(shown(), [1, 2]);
            // On already: another reason, or another end.
            service.signal("DoNotDisturbChanged", &body(true));
            assert_eq!(shown(), [1, 2]);
            assert!(!service.dnd_turned_on(true), "on already");
            service.signal("DoNotDisturbChanged", &body(false));
            assert!(!service.dnd.get());
            assert!(!service.dnd_turned_on(false) && service.dnd_turned_on(true));
        });
        followed.expect("the thread's context");
    }

    /// SH1: a daemon that refuses the bar's `List` shows no button.
    #[test]
    fn a_refused_list_hides_the_button() {
        let context = glib::MainContext::new();
        let refused = context.with_thread_default(|| {
            let service = Service::start(Rc::new(|_| {}), None);
            service.state.set(State::Live);
            assert!(service.face().is_some());
            service.state.set(State::Listing);
            service.listed(Err(glib::Error::new(gio::DBusError::AccessDenied, "")));
            assert!(service.face().is_none());
            assert!(service.state.get() == State::Listing, "to be asked again");
        });
        refused.expect("the thread's context");
    }

    /// A daemon that fails, is slow or refuses when the bar starts is asked until it answers.
    #[test]
    fn a_list_that_failed_is_asked_again_until_it_answers() {
        live(|service, _| {
            service.state.set(State::Listing);
            for error in [
                gio::DBusError::NoReply,
                gio::DBusError::NoReply,
                gio::DBusError::AccessDenied,
            ] {
                service.listed(Err(glib::Error::new(error, "")));
                assert!(service.state.get() == State::Listing, "{error:?}");
                assert!(service.face().is_none());
            }
            let list = "(false, @a(usssa(ss)ybbsssuuayuu) [])";
            service.listed(Ok(glib::Variant::parse(None, list).expect("a list")));
            assert!(service.face().is_some());
        });
    }

    fn denied() -> glib::Error {
        glib::Error::new(gio::DBusError::AccessDenied, "denied")
    }

    /// The bar's module over `service`, and what a popover or a popup is drawn with.
    fn module(service: &Rc<Service>, test: impl FnOnce(&mut Notifications, &mut Cx)) {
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
        let mut module = Notifications {
            service: service.clone(),
            pictures: Pictures {
                theme: IconTheme::system("Adwaita"),
                cache: HashMap::new(),
            },
            drawn: None,
            list: None,
            windows: HashMap::new(),
            placed: HashMap::new(),
        };
        test(&mut module, &mut cx);
    }

    #[test]
    fn a_refused_close_brings_back_only_what_the_person_dismissed() {
        live(|service, _| {
            let mut shown = notice(1, "");
            shown.popup_ms_left = 5000;
            service.arrived(shown.clone());
            service.close(1, DISMISSED);
            assert!(service.held.borrow().get(1).is_none(), "gone at once");
            let gone = glib::Error::new(gio::DBusError::InvalidArgs, "no such notification");
            for (reason, err) in [(EXPIRED, denied()), (DISMISSED, gone)] {
                let closing = Some((shown.clone(), true));
                let told = service.close_failed(reason, closing, &err, &Cell::default());
                assert_eq!(told, None, "nothing to say");
                assert!(service.held.borrow().get(1).is_none(), "nothing to restore");
            }
            let closing = Some((shown, true));
            let told = service.close_failed(DISMISSED, closing, &denied(), &Cell::default());
            assert_eq!(
                told.as_deref(),
                Some("The notification could not be closed.")
            );
            assert!(service.held.borrow().get(1).is_some(), "back");
            assert_eq!(service.popups.borrow().visible(), [1]);
        });
    }

    /// The content that arrived while `Close` was in flight stays.
    #[test]
    fn a_refused_close_does_not_put_an_old_copy_over_a_new_one() {
        live(|service, _| {
            service.arrived(notice(1, "new"));
            let closing = Some((notice(1, "old"), false));
            service.close_failed(DISMISSED, closing, &denied(), &Cell::default());
            let held = service.held.borrow();
            assert_eq!(held.get(1).map(|held| held.body.as_str()), Some("new"));
        });
    }

    /// With the list closed a failure is a notification of its own, but for the failure to close
    /// one of the bar's notifications; with the list open it is the list's line.
    #[test]
    fn a_failure_from_a_popup_is_told_at_once() {
        live(|service, _| {
            let told = service.refused("InvokeAction", None);
            assert_eq!(told.as_deref(), Some("The action did not run."));
            assert_eq!(*service.failed.borrow(), None, "not kept for later");
            let mut own = notice(2, "");
            own.app_name = "athanor-bar".into();
            let closing = Some((own, false));
            let told = service.close_failed(DISMISSED, closing, &denied(), &Cell::default());
            assert_eq!(told, None, "a failure notice never makes another");
            module(&service, |module, cx| {
                module.open(cx).expect("a list");
                assert_eq!(service.refused("InvokeAction", None), None);
                assert!(service.failed.borrow().is_some());
                service.run(&Act::ClearAll);
                assert_eq!(
                    *service.failed.borrow(),
                    None,
                    "gone at a popup's action too"
                );
            });
        });
    }

    /// Every `Close` of one "Clear all" refused: each card comes back, and one message says so,
    /// read once; the refusal of a later action is told again.
    #[test]
    fn a_clear_all_refused_is_told_once() {
        live_unanswered(|service, bus| {
            service.list_open.set(true);
            for id in 1..=3 {
                service.arrived(notice(id, ""));
            }
            service.clear_all();
            let cleared = service.revision.get();
            until(bus, || service.held.borrow().all().len() == 3);
            // One step of the list for each card that comes back, and one for the message.
            assert_eq!(service.revision.get().wrapping_sub(cleared), 4);
            module(&service, |module, cx| {
                let mut read = |module: &mut Notifications| {
                    let ui = module.open(cx).expect("a list");
                    ui.announcement().is_some()
                };
                assert!(read(module), "read in the open list");
                assert!(!read(module), "once");
                assert_eq!(service.refused("InvokeAction", None), None);
                assert!(read(module), "a later failure is read");
            });
        });
    }

    /// The line of a failure moves nothing under the pointer: the list hangs from a bar at the
    /// top and grows down, and stands on a bar at the bottom and grows up.
    #[test]
    fn the_line_of_a_failure_moves_no_card() {
        live(|service, _| {
            service.list_open.set(true);
            service.arrived(notice(1, ""));
            module(&service, |module, cx| {
                for top in [true, false] {
                    cx.top = top;
                    // How far each control is from the side of the list that stays in place.
                    let mut places = || {
                        let mut ui = module.open(cx).expect("a list");
                        let (_, height) = ui.layout();
                        let list = module.list.as_ref().expect("the list");
                        let mut controls = vec![list.switch];
                        controls.extend(list.acts.buttons.iter().map(|(button, _)| *button));
                        let at = controls.into_iter().map(|id| ui.widget(id).rect.y);
                        at.map(|y| if top { y } else { height - y })
                            .collect::<Vec<f32>>()
                    };
                    let before = places();
                    assert!(
                        before.len() > 2,
                        "the switch, \"Clear all\" and a card's own"
                    );
                    assert_eq!(service.refused("InvokeAction", None), None);
                    assert_eq!(places(), before, "with the bar at the top: {top}");
                    service.failed.take();
                }
            });
        });
    }

    /// The line above the cards is taken away with the list drawn again, which keeps them in
    /// place on the bar; below them it is hidden where it is.
    #[test]
    fn the_line_of_a_failure_goes_without_moving_a_card() {
        live(|service, _| {
            service.list_open.set(true);
            service.arrived(notice(1, ""));
            module(&service, |module, cx| {
                for (top, reply) in [(true, Reply::Stay), (false, Reply::Reopen)] {
                    cx.top = top;
                    assert_eq!(service.refused("InvokeAction", None), None);
                    let mut ui = module.open(cx).expect("a list");
                    let event = Event::Clicked(Ui::ROOT);
                    assert_eq!(module.event(cx, &mut ui, event), reply, "top: {top}");
                    let mut ui = module.open(cx).expect("a list");
                    let event = Event::Clicked(Ui::ROOT);
                    assert_eq!(module.event(cx, &mut ui, event), Reply::Stay, "no line");
                }
            });
        });
    }

    /// Until the daemon answers nothing puts the switch back, neither the list drawn again nor
    /// the news of something else; a refusal does.
    #[test]
    fn the_switch_stays_as_pressed_in_the_list_drawn_again() {
        live(|service, _| {
            service.list_open.set(true);
            module(&service, |module, cx| {
                cx.top = false;
                assert_eq!(service.refused("InvokeAction", None), None);
                let mut ui = module.open(cx).expect("a list");
                let switch = module.list.as_ref().expect("the list").switch;
                ui.set_active(switch, true);
                let event = Event::Toggled(switch);
                assert_eq!(module.event(cx, &mut ui, event), Reply::Reopen);
                let mut on = || {
                    let mut ui = module.open(cx).expect("a list");
                    let drawn = ui.is_active(module.list.as_ref().expect("the list").switch);
                    assert_eq!(module.refresh(cx, &mut ui), Reply::Stay);
                    let list = module.list.as_ref().expect("the list");
                    (drawn, ui.is_active(list.switch))
                };
                assert_eq!(on(), (true, true), "as pressed");
                service.arrived(notice(1, ""));
                assert_eq!(on(), (true, true), "no answer yet");
                assert_eq!(service.dnd_answered(1, true, false), None);
                assert_eq!(on(), (false, false), "as the daemon has it");
            });
        });
    }

    /// The answer to a press is not the answer to the press after it.
    #[test]
    fn an_answer_ends_only_its_own_press() {
        live(|service, _| {
            for on in [true, false, true] {
                service.set_dnd(on);
            }
            service.dnd_answered(1, true, true);
            service.dnd_answered(2, false, true);
            assert!(service.shown_dnd(), "the third press waits");
            service.dnd_answered(3, true, true);
            assert_eq!(service.asked.get(), None);

            service.set_dnd(false);
            service.set_dnd(true);
            service.set_dnd(false);
            service.dnd_answered(4, false, false);
            assert_eq!(service.asked.get(), Some(false), "the first alone refused");
            service.stop(State::Absent);
            assert_eq!(service.asked.get(), None, "a daemon gone answers nothing");
        });
    }

    /// A popup on screen whose text is replaced keeps its node, so the new text is announced,
    /// once, and not again while it stays the same.
    #[test]
    fn a_replaced_popup_with_new_text_is_read() {
        live(|service, _| {
            module(&service, |module, cx| {
                let around = Around {
                    theme: cx.theme,
                    rtl: false,
                    top: true,
                    covered: None,
                    popover: false,
                };
                let shown = |body: &str| {
                    let mut shown = notice(1, body);
                    shown.popup_ms_left = 5000;
                    shown
                };
                let mut read = |body: &str| {
                    service.arrived(shown(body));
                    let (ui, _) = module.popups(&around, &[1], 1);
                    ui.announcement().map(|(text, _)| text.to_owned())
                };
                assert_eq!(read("40%"), None, "a new popup is read as it appears");
                assert_eq!(read("40%"), None, "the same text");
                assert_eq!(read("41%"), None, "a progress would be read at each step");
                assert_eq!(read("Copied").as_deref(), Some("A message\nCopied"));
                assert_eq!(read("Copied"), None, "once");

                // Replaced before its popup was drawn, it is read as the popup appears.
                service.popups.borrow_mut().clear();
                service.arrived(shown("One"));
                assert_eq!(read("Two"), None, "a popup not drawn yet");
                assert_eq!(read("Three").as_deref(), Some("A message\nThree"));
            });
        });
    }

    /// An action is its key: with another label it keeps the focus.
    #[test]
    fn a_renamed_action_keeps_the_focus() {
        live(|service, _| {
            module(&service, |module, cx| {
                let around = Around {
                    theme: cx.theme,
                    rtl: false,
                    top: true,
                    covered: None,
                    popover: false,
                };
                let mut draw = |label: &str| {
                    let action = |key: &str, label: &str| notices::Action {
                        key: key.into(),
                        label: label.into(),
                    };
                    let mut shown = notice(1, "A song");
                    shown.popup_ms_left = 5000;
                    shown.actions = vec![action("toggle", label), action("next", "Next")];
                    service.arrived(shown);
                    let (ui, acts) = module.popups(&around, &[1], 1);
                    let toggle = |(_, act): &&(WidgetId, Act)| matches!(act, Act::Invoke(_, key) if key == "toggle");
                    let button = acts.buttons.iter().find(toggle).expect("its button").0;
                    (ui, button)
                };
                let (mut old, button) = draw("Pause");
                old.layout();
                old.set_focus(Some(button));
                let (mut new, button) = draw("Play");
                new.carry(&old);
                assert_eq!(new.focus(), Some(button));
            });
        });
    }

    /// An action that goes, with the person on it, does not give its focus to the one beside it,
    /// which does another thing.
    #[test]
    fn an_action_that_goes_gives_its_focus_to_no_other() {
        live(|service, _| {
            module(&service, |module, cx| {
                let around = Around {
                    theme: cx.theme,
                    rtl: false,
                    top: true,
                    covered: None,
                    popover: false,
                };
                let mut draw = |first: &str| {
                    let mut shown = notice(1, "A mail");
                    shown.popup_ms_left = 5000;
                    shown.actions = [first, "Delete"]
                        .map(|name| notices::Action {
                            key: name.into(),
                            label: name.into(),
                        })
                        .into();
                    service.arrived(shown);
                    let (mut ui, acts) = module.popups(&around, &[1], 1);
                    ui.layout();
                    (ui, acts.buttons[1].0)
                };
                let (mut old, archive) = draw("Archive");
                old.set_focus(Some(archive));
                assert_eq!(old.focus(), Some(archive));
                let (mut new, _) = draw("Undo");
                new.carry(&old);
                assert_eq!(new.focus(), None);
            });
        });
    }

    /// A press or a held Space on an action ends when its words change, as on an entry of the
    /// tray's menu: the person pressed the old ones.
    #[test]
    fn a_press_on_an_action_ends_with_its_words() {
        live(|service, _| {
            module(&service, |module, cx| {
                let mut draw = |old: Option<&mut Ui>, title: &str, body: &str, label: &str| {
                    let mut shown = notice(1, body);
                    shown.summary = title.into();
                    shown.actions = vec![notices::Action {
                        key: "toggle".into(),
                        label: label.into(),
                    }];
                    service.held.borrow_mut().replace_all(vec![shown]);
                    let mut ui = match old {
                        Some(old) => {
                            let ui = crate::ui::bar::open_page(module, cx, Some(&mut *old));
                            let mut ui = ui.expect("the list");
                            ui.carry(old);
                            ui
                        }
                        None => crate::ui::bar::open_page(module, cx, None).expect("the list"),
                    };
                    ui.layout();
                    let buttons = &module.list.as_ref().expect("drawn").acts.buttons;
                    let of = |close: bool| {
                        let is = |(_, act): &&(WidgetId, Act)| match act {
                            Act::Invoke(..) => !close,
                            Act::Close(_) => close,
                            Act::ClearAll => false,
                        };
                        buttons.iter().find(is).expect("its button").0
                    };
                    (ui, [of(false), of(true)])
                };
                let centre = |ui: &Ui, id| {
                    let r = ui.widget(id).rect;
                    (r.x + r.w / 2.0, r.y + r.h / 2.0)
                };
                // An application may give another message the same id: its title or its text says
                // so. The card's Close is of any text, which a progress changes.
                for (title, body, label, on, clicked) in [
                    ("Alice", "A song", "Pause", 0, true),
                    ("Alice", "A song", "Play", 0, false),
                    ("Bob", "A song", "Pause", 0, false),
                    ("Alice", "A film", "Pause", 0, false),
                    ("Alice", "A film", "Play", 1, true),
                    ("Bob", "A song", "Pause", 1, false),
                ] {
                    let space = || athanor_sal::Key::Text(" ".into());
                    for held in [false, true] {
                        let (mut ui, buttons) = draw(None, "Alice", "A song", "Pause");
                        let button = buttons[on];
                        ui.set_focus(Some(button));
                        if held {
                            ui.key(space());
                        } else {
                            let (x, y) = centre(&ui, button);
                            ui.pointer_press(x, y, athanor_sal::PointerButton::Primary);
                        }
                        let (mut new, buttons) = draw(Some(&mut ui), title, body, label);
                        let button = buttons[on];
                        assert_eq!(new.focus(), Some(button), "{title}, {body}, {label}");
                        let released = if held {
                            new.release_key(space())
                        } else {
                            let (x, y) = centre(&new, button);
                            new.pointer_release(x, y, athanor_sal::PointerButton::Primary)
                        };
                        let expected = clicked.then_some(Event::Clicked(button));
                        assert_eq!(
                            released, expected,
                            "{title}, {body}, {label}, {on}, a Space: {held}"
                        );
                    }
                }
            });
        });
    }

    /// An application may name an action "close", as the card's own button is known, or name two
    /// alike: a card drawn again never gives one button's focus to another.
    #[test]
    fn an_action_named_as_another_button_keeps_its_own_focus() {
        live(|service, _| {
            module(&service, |module, cx| {
                let around = Around {
                    theme: cx.theme,
                    rtl: false,
                    top: true,
                    covered: None,
                    popover: false,
                };
                let mut shown = notice(1, "A file");
                shown.popup_ms_left = 5000;
                shown.actions = [("close", "Ignore"), ("delete", "Delete"), ("delete", "All")]
                    .map(|(key, label)| notices::Action {
                        key: key.into(),
                        label: label.into(),
                    })
                    .into();
                service.arrived(shown);
                for button in 0..4 {
                    let (mut old, acts) = module.popups(&around, &[1], 1);
                    old.layout();
                    old.set_focus(Some(acts.buttons[button].0));
                    let (mut new, acts) = module.popups(&around, &[1], 1);
                    new.carry(&old);
                    let same = acts.buttons[button].0;
                    assert_eq!(new.focus(), Some(same), "button {button}");
                }
            });
        });
    }

    /// A list drawn again for another reason does not read the failure again, and the next thing
    /// the person does takes it away.
    #[test]
    fn a_failure_is_read_once_and_gone_at_the_next_action() {
        live(|service, _| {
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
            let mut module = Notifications {
                service: service.clone(),
                pictures: Pictures {
                    theme: IconTheme::system("Adwaita"),
                    cache: HashMap::new(),
                },
                drawn: None,
                list: None,
                windows: HashMap::new(),
                placed: HashMap::new(),
            };
            module.open(&mut cx).expect("a list");
            service.refused("InvokeAction", None);
            let first = module.open(&mut cx).expect("a list");
            assert!(first.announcement().is_some(), "read as it appears");
            let mut again = module.open(&mut cx).expect("a list");
            assert_eq!(again.announcement(), None, "read once");
            module.event(&mut cx, &mut again, Event::Clicked(Ui::ROOT));
            assert_eq!(*service.failed.borrow(), None);
        });
    }

    /// A click on a notification's text is an action too: the failure of the one before goes.
    #[test]
    fn a_click_on_the_text_takes_the_failure_away() {
        live(|service, _| {
            module(&service, |module, cx| {
                let mut clickable = notice(1, "Hello");
                clickable.has_default = true;
                service.arrived(clickable);
                module.open(cx).expect("a list");
                service.refused("InvokeAction", None);
                assert!(service.failed.borrow().is_some(), "said in the list");
                let mut ui = module.open(cx).expect("a list");
                ui.layout();
                let text = module.list.as_ref().expect("the list").acts.texts[0].0;
                let r = ui.widget(text).rect;
                module.pressed(&ui, None, (r.x + r.w / 2.0, r.y + r.h / 2.0));
                assert_eq!(
                    *service.invoking.borrow(),
                    [(1, "default".to_owned())],
                    "the click is on the text"
                );
                assert_eq!(*service.failed.borrow(), None);
            });
        });
    }

    /// [`live`] with a bus of its own, with no daemon on the name the service calls: each call
    /// fails. The test runs in a context of its own, apart from the watches of
    /// [`Service::start`], which in a rig with no session bus end in a panic of gio when run.
    fn live_unanswered(test: impl FnOnce(Rc<Service>, std::process::Child)) {
        live(|service, _| {
            let ran = glib::MainContext::new().with_thread_default(|| {
                let bus = unanswered(&service);
                test(service, bus);
            });
            ran.expect("the thread's context");
        });
    }

    fn unanswered(service: &Service) -> std::process::Child {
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
        service
            .peer
            .replace(Some((connection, ":1.999".to_owned())));
        bus
    }

    /// Runs the calls in flight until `answered`, for ten seconds at most, then ends the bus.
    fn until(mut bus: std::process::Child, answered: impl Fn() -> bool) {
        let context = glib::MainContext::ref_thread_default();
        let end = Instant::now() + Duration::from_secs(10);
        while !answered() && Instant::now() < end {
            if !context.iteration(false) {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        bus.kill().expect("the bus ends");
        bus.wait().expect("the bus ended");
        assert!(answered(), "no answer in ten seconds");
    }

    /// The daemon withdrew it and then answered the person's `Close` with a failure, as when it
    /// could not tell who asks: it holds it no more, so no card comes back.
    #[test]
    fn a_notification_withdrawn_while_closing_does_not_come_back() {
        live_unanswered(|service, bus| {
            service.list_open.set(true);
            for id in [1, 2] {
                service.arrived(notice(id, ""));
                service.close(id, DISMISSED);
            }
            service.signal("Closed", &(1u32, 3u32).to_variant());
            // Replies come in the order of the calls: the second's says the first's came.
            until(bus, || service.held.borrow().get(2).is_some());
            assert!(service.held.borrow().get(1).is_none());
        });
    }

    /// The list drawn again with the line of a refused change keeps the focus on the switch.
    #[test]
    fn the_failure_line_leaves_the_focus_on_the_switch() {
        live(|service, _| {
            module(&service, |module, cx| {
                service.list_open.set(true);
                let drawn = |module: &mut Notifications, cx: &mut Cx| {
                    let ui = module.open(cx).expect("a list");
                    (ui, module.list.as_ref().expect("the list").switch)
                };
                let (mut before, switch) = drawn(module, cx);
                before.set_focus(Some(switch));
                service.refused("SetDoNotDisturb", None);
                let (mut after, switch) = drawn(module, cx);
                after.carry(&before);
                assert_eq!(after.focus(), Some(switch), "the line appears");
                service.failed.take();
                let (mut gone, switch) = drawn(module, cx);
                gone.carry(&after);
                assert_eq!(gone.focus(), Some(switch), "the line goes");
            });
        });
    }

    /// A daemon that returns gives its ids again: the text waiting to be read was the old one's.
    #[test]
    fn a_new_daemon_does_not_inherit_the_text_to_read() {
        live(|service, _| {
            module(&service, |module, cx| {
                let around = Around {
                    theme: cx.theme,
                    rtl: false,
                    top: true,
                    covered: None,
                    popover: false,
                };
                let shown = |body: &str| {
                    let mut shown = notice(1, body);
                    shown.popup_ms_left = 5000;
                    shown
                };
                service.arrived(shown("40%"));
                service.arrived(shown("41%"));
                service.reset();
                service.arrived(shown("another"));
                let (ui, _) = module.popups(&around, &[1], 1);
                assert_eq!(ui.announcement(), None);
            });
        });
    }

    /// The popups drawn again for a new notice keep the click under way on a card's Close.
    #[test]
    fn a_notification_arriving_during_a_click_leaves_it_under_way() {
        live(|service, _| {
            module(&service, |module, cx| {
                let around = Around {
                    theme: cx.theme,
                    rtl: false,
                    top: true,
                    covered: None,
                    popover: false,
                };
                let close = |acts: &Acts| {
                    let mut buttons = acts.buttons.iter();
                    let found = buttons.find(|(_, act)| matches!(act, Act::Close(1)));
                    found.map(|(button, _)| *button).expect("a Close")
                };
                let centre = |ui: &Ui, id| {
                    let r = ui.widget(id).rect;
                    (r.x + r.w / 2.0, r.y + r.h / 2.0)
                };
                let mut draw = |ids: &[u32]| {
                    let held = ids.iter().map(|&id| notice(id, "")).collect();
                    service.held.borrow_mut().replace_all(held);
                    let (mut ui, acts) = module.popups(&around, ids, 1);
                    ui.layout();
                    (ui, acts)
                };
                let (mut before, old) = draw(&[1]);
                let (x, y) = centre(&before, close(&old));
                before.pointer_press(x, y, athanor_sal::PointerButton::Primary);
                let (mut after, new) = draw(&[2, 1]);
                after.carry(&before);
                let (x, y) = centre(&after, close(&new));
                let released = after.pointer_release(x, y, athanor_sal::PointerButton::Primary);
                assert_eq!(released, Some(Event::Clicked(close(&new))));
            });
        });
    }

    /// The list drawn again for a new notice keeps the click under way on "Clear all".
    #[test]
    fn a_notification_arriving_during_a_click_on_clear_all_leaves_it_under_way() {
        live(|service, _| {
            module(&service, |module, cx| {
                let mut draw = |ids: &[u32]| {
                    let held = ids.iter().map(|&id| notice(id, "")).collect();
                    service.held.borrow_mut().replace_all(held);
                    let mut ui = module.open(cx).expect("a list");
                    ui.layout();
                    let mut buttons = module.list.as_ref().expect("drawn").acts.buttons.iter();
                    let clear = buttons.find(|(_, act)| *act == Act::ClearAll);
                    let clear = clear.expect("a Clear all").0;
                    let r = ui.widget(clear).rect;
                    (ui, clear, (r.x + r.w / 2.0, r.y + r.h / 2.0))
                };
                let (mut before, _, (x, y)) = draw(&[1]);
                before.pointer_press(x, y, athanor_sal::PointerButton::Primary);
                let (mut after, clear, (x, y)) = draw(&[2, 1]);
                after.carry(&before);
                let released = after.pointer_release(x, y, athanor_sal::PointerButton::Primary);
                assert_eq!(released, Some(Event::Clicked(clear)));
            });
        });
    }

    #[test]
    fn a_popup_is_drawn_again_at_another_scale() {
        let at = |scale| Shown::new(vec![1], 0, Theme::default(), true, false, scale);
        assert!(at(1) == at(1));
        assert!(at(1) != at(2));
    }

    /// NC6's trigger: one window both fullscreen and activated, never of a compositor whose
    /// windows do not carry the state.
    #[test]
    fn a_window_counts_when_it_is_fullscreen_and_activated() {
        let window = |fullscreen, activated| WindowState {
            fullscreen,
            activated,
            ..WindowState::default()
        };
        let split = [window(true, false), window(false, true)];
        assert_eq!(fullscreen(true, split.into_iter()), (true, false));
        let film = [window(false, false), window(true, true)];
        assert_eq!(fullscreen(true, film.into_iter()), (true, true));
        assert_eq!(fullscreen(true, [].into_iter()), (true, false));
        assert_eq!(fullscreen(false, film.into_iter()), (false, false));
    }

    /// NC8: the report follows `List`, then each change of the value, and starts again with a
    /// daemon that returns.
    #[test]
    fn the_fullscreen_report_goes_after_the_list_and_on_change() {
        let context = glib::MainContext::new();
        let reported = context.with_thread_default(|| {
            let service = Service::start(Rc::new(|_| {}), None);
            for _ in 0..2 {
                service.state.set(State::Listing);
                assert!(!service.to_report((true, false)), "before the list");
                let list = "(false, @a(usssa(ss)ybbsssuuayuu) [])";
                service.listed(Ok(glib::Variant::parse(None, list).expect("a list")));
                for answer in [(true, false), (true, true), (true, false)] {
                    assert!(service.to_report(answer), "after the list, and on change");
                    service.report.borrow_mut().answered(true);
                    assert!(!service.to_report(answer), "no change");
                }
                service.vanished();
                assert!(!service.to_report((true, true)), "no daemon");
            }
        });
        reported.expect("the thread's context");
    }

    /// A service whose daemon listed, and how often it woke the bar. Without a client its answer
    /// is `NONE`; a test sends another one through `to_report`. Its context never runs, so no
    /// name watch and no retry of it does either.
    fn live(test: impl FnOnce(Rc<Service>, Rc<Cell<u32>>)) {
        let ran = glib::MainContext::new().with_thread_default(|| {
            let wakes = Rc::new(Cell::new(0));
            let woken = wakes.clone();
            let service = Service::start(Rc::new(move |_| woken.set(woken.get() + 1)), None);
            service.state.set(State::Live);
            test(service, wakes);
        });
        ran.expect("the thread's context");
    }

    const NONE: Answer = (false, false);
    const FILM: Answer = (true, true);

    fn refused() -> Result<glib::Variant, glib::Error> {
        Err(glib::Error::new(gio::DBusError::AccessDenied, "refused"))
    }

    /// The daemon can apply two calls in either order, so the second waits for the first.
    #[test]
    fn an_answer_that_changes_during_a_report_follows_its_reply() {
        live(|service, _| {
            let in_flight = || service.report.borrow().in_flight;
            assert!(service.to_report(FILM));
            service.report_fullscreen();
            assert_eq!(in_flight(), Some(FILM), "one at a time");
            service.report_ended(Ok(().to_variant()));
            assert_eq!(in_flight(), Some(NONE), "no turn of the bar needed");
            service.report_ended(Ok(().to_variant()));
            assert_eq!(in_flight(), None);
            assert_eq!(service.report.borrow().accepted, Some(NONE));
        });
    }

    /// A report that failed is retried after the delay with the answer of then, even the one
    /// accepted before it: a call that timed out may have been applied.
    #[test]
    fn a_failed_report_is_retried_with_the_answer_of_then() {
        live(|service, _| {
            let in_flight = || service.report.borrow().in_flight;
            service.report_fullscreen();
            service.report_ended(Ok(().to_variant()));
            assert!(service.to_report(FILM));
            service.report_ended(refused());
            service.report_fullscreen();
            assert_eq!(in_flight(), Some(FILM), "not before the delay");
            Service::retry_report(&service.me, service.generation.get());
            assert_eq!(in_flight(), Some(NONE));
            service.report_ended(Ok(().to_variant()));
            assert_eq!(service.report.borrow().accepted, Some(NONE));
            assert_eq!(service.report.borrow().failures, 0);
        });
    }

    /// A daemon that keeps refusing is asked less often, never by waking the bar, and never given
    /// up: it may hold the silence of a window that has closed.
    #[test]
    fn a_report_refused_again_and_again_is_sent_more_slowly() {
        live(|service, wakes| {
            let in_flight = || service.report.borrow().in_flight;
            assert!(service.to_report(FILM));
            service.report_ended(Ok(().to_variant()));
            assert_eq!(in_flight(), Some(NONE), "the window has closed");
            for failure in 1..=REPORT_TRIES * 2 {
                service.report_ended(refused());
                let slow = failure >= REPORT_TRIES;
                let delay = if slow {
                    REPORT_SLOW_RETRY
                } else {
                    REPORT_RETRY
                };
                assert_eq!(service.report.borrow().delay(), delay, "failure {failure}");
                Service::retry_report(&service.me, service.generation.get());
                assert_eq!(in_flight(), Some(NONE), "sent again");
            }
            assert_eq!(wakes.get(), 0, "the bar draws nothing of it");
            service.report_ended(Ok(().to_variant()));
            assert_eq!(service.report.borrow().accepted, Some(NONE));
            assert_eq!(service.report.borrow().delay(), REPORT_RETRY, "afresh");
        });
    }

    /// A daemon that returns is told afresh, and the replies and retries of the one before it
    /// change nothing.
    #[test]
    fn a_daemon_that_returns_is_told_afresh() {
        live(|service, _| {
            let before = service.generation.get();
            assert!(service.to_report(FILM));
            service.report_ended(refused());
            service.vanished();
            service.state.set(State::Live);
            assert!(service.to_report(FILM), "the slot is free");
            assert!(Service::same_owner(&service.me, before).is_none());
            Service::retry_report(&service.me, before);
            assert_eq!(service.report.borrow().in_flight, Some(FILM));
            assert_eq!(service.report.borrow().failures, 0);
            let now = service.generation.get();
            assert!(Service::same_owner(&service.me, now).is_some());
        });
    }

    #[test]
    fn the_popups_sit_on_the_panels_edge_at_the_end_corner() {
        let shown = options(true, false, true);
        assert_eq!(shown.anchor, Anchor::TOP | Anchor::RIGHT);
        assert_eq!(shown.margin, [MARGIN, MARGIN, 0, 0]);
        assert_eq!(shown.input_region, None);
        assert!(matches!(shown.keyboard, KeyboardInteractivity::None));
        let hidden = options(false, true, false);
        assert_eq!(hidden.anchor, Anchor::BOTTOM | Anchor::LEFT);
        assert_eq!(hidden.margin, [0, 0, MARGIN, MARGIN]);
        assert_eq!(hidden.input_region, Some(Vec::new()));
    }
}
