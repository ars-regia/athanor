//! org.kde.StatusNotifierWatcher (doc_bar.md BR5). An item registers with a bus name, or with
//! an object path (the form of the Ayatana libraries); it leaves when the owner of its bus name
//! disappears. The host is the bar. XEmbed is out of scope.

use std::time::Duration;

use futures_util::StreamExt;
use zbus::fdo::{self, DBusProxy};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::ObjectPath;
use zbus::{interface, Connection};

use crate::server::WATCHER_PATH;

/// The most items registered at once, all owners together.
pub const MAX_ITEMS: usize = 64;
/// One app never legitimately opens this many tray items; the cap keeps one owner from
/// eating the whole MAX_ITEMS budget and starving everyone else.
pub const MAX_ITEMS_PER_OWNER: usize = 8;
/// Only the bar is expected to host; the cap bounds a hostile client.
pub const MAX_HOSTS: usize = 4;

/// The items and hosts registered, in the order they came; no D-Bus.
#[derive(Debug, Default)]
pub struct Registry {
    /// (item id as announced, the bus name whose owner keeps it registered)
    items: Vec<(String, String)>,
    /// The bus names hosts registered with, each kept until its owner leaves.
    hosts: Vec<String>,
}

/// The answer to a registration.
#[derive(Debug, PartialEq, Eq)]
pub enum Added {
    /// Registered now.
    New,
    /// Already registered; nothing changed.
    Known,
    /// Refused: the global cap ([`MAX_ITEMS`] or [`MAX_HOSTS`]) is reached.
    Full,
    /// Refused: this owner already keeps [`MAX_ITEMS_PER_OWNER`] items.
    OwnerFull,
}

/// What a bus name took with it when its owner left.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Lost {
    /// The ids of the items it kept registered, in registration order.
    pub items: Vec<String>,
    /// Whether it was the last host: at least one host was registered before, none after.
    pub last_host_gone: bool,
}

impl Registry {
    /// Registers item `id`, kept alive by bus name `name`. An id already registered is
    /// [`Added::Known`] whatever its owner; the global cap is checked before the per-owner one.
    pub fn add_item(&mut self, id: String, name: String) -> Added {
        if self.items.iter().any(|(known, _)| *known == id) {
            return Added::Known;
        }
        if self.items.len() >= MAX_ITEMS {
            return Added::Full;
        }
        if self
            .items
            .iter()
            .filter(|(_, owner)| *owner == name)
            .count()
            >= MAX_ITEMS_PER_OWNER
        {
            return Added::OwnerFull;
        }
        self.items.push((id, name));
        Added::New
    }

    /// Undoes a just-admitted `add_item`, for a registration that raced its own sender's
    /// disconnection (see `register_status_notifier_item`). No-op if `id` is not there.
    pub fn remove_item(&mut self, id: &str) {
        self.items.retain(|(known, _)| known != id);
    }

    /// Registers a host, up to `MAX_HOSTS`; a known one succeeds without growing the list.
    pub fn add_host(&mut self, name: String) -> Added {
        if self.hosts.contains(&name) {
            return Added::Known;
        }
        if self.hosts.len() >= MAX_HOSTS {
            return Added::Full;
        }
        self.hosts.push(name);
        Added::New
    }

    /// The ids of the registered items, in registration order: the
    /// `RegisteredStatusNotifierItems` property.
    #[must_use]
    pub fn items(&self) -> Vec<String> {
        self.items.iter().map(|(id, _)| id.clone()).collect()
    }

    /// Whether at least one host is registered.
    #[must_use]
    pub fn has_host(&self) -> bool {
        !self.hosts.is_empty()
    }

    /// Everything `name` held: the items it kept alive, and whether the last host left with it.
    pub fn name_lost(&mut self, name: &str) -> Lost {
        let mut items = Vec::new();
        self.items.retain(|(id, owner)| {
            let gone = owner == name;
            if gone {
                items.push(id.clone());
            }
            !gone
        });
        let had_host = self.has_host();
        self.hosts.retain(|host| host != name);
        Lost {
            items,
            last_host_gone: had_host && !self.has_host(),
        }
    }
}

/// The item `service` names, and the bus name whose owner keeps it alive.
///
/// An object path becomes `<sender><path>`, kept alive by `sender`; a bus name becomes
/// `<name>/StatusNotifierItem`, kept alive by that name. `None` when `service` is neither a
/// valid object path nor a valid bus name. Whether the sender owns the name is checked
/// elsewhere.
#[must_use]
pub fn item(service: &str, sender: &str) -> Option<(String, String)> {
    if service.starts_with('/') {
        ObjectPath::try_from(service).ok()?;
        Some((format!("{sender}{service}"), sender.to_owned()))
    } else {
        BusName::try_from(service).ok()?;
        Some((format!("{service}/StatusNotifierItem"), service.to_owned()))
    }
}

/// Bound on one question to the bus. A registration whose ownership check cannot be answered
/// in this time is refused; a failed or timed-out re-check of a path-form item admits it (see
/// `register_status_notifier_item`).
const ASK: Duration = Duration::from_secs(2);

/// The object at [`WATCHER_PATH`]: `org.kde.StatusNotifierWatcher` (BR5).
pub struct Watcher {
    /// The items and hosts registered.
    registry: Registry,
    /// The query connection: it serves no object, subscribes to no signal and owns no name, so
    /// its one socket reader never waits on a stream that a handler is slow to drain. The
    /// serving connection carries the NameOwnerChanged stream; awaiting a reply on it from a
    /// handler can stall for good once 64 messages queue ahead of the reply (issue #1035).
    query: Connection,
}

impl Watcher {
    /// An empty watcher that asks the bus on `query`, a connection that serves nothing.
    #[must_use]
    pub fn new(query: Connection) -> Self {
        Self {
            registry: Registry::default(),
            query,
        }
    }

    /// `GetNameOwner` on the query connection, bounded by `ASK`; fails closed.
    async fn name_owner(&self, name: BusName<'_>) -> fdo::Result<String> {
        let proxy = DBusProxy::new(&self.query).await?;
        match tokio::time::timeout(ASK, proxy.get_name_owner(name)).await {
            Ok(owner) => owner.map(|owner| owner.to_string()),
            Err(_) => Err(fdo::Error::TimedOut("the bus did not answer".into())),
        }
    }

    /// `NameHasOwner` on the query connection, bounded by `ASK`.
    async fn name_has_owner(&self, name: BusName<'_>) -> fdo::Result<bool> {
        let proxy = DBusProxy::new(&self.query).await?;
        match tokio::time::timeout(ASK, proxy.name_has_owner(name)).await {
            Ok(owned) => owned,
            Err(_) => Err(fdo::Error::TimedOut("the bus did not answer".into())),
        }
    }
}

/// Refuses a caller that names a bus name it does not own: a well-known name it does not
/// currently hold, or another connection's unique name. A unique name is trusted only against
/// the sender itself, since a connection cannot claim one that is not its own; a well-known
/// name is resolved through the bus. Without this, any client could attribute an item or a
/// host to a long-lived name it does not own and hold a slot forever, since that name's real
/// owner never leaves.
async fn owned_by(watcher: &Watcher, service: &str, sender: &str) -> fdo::Result<()> {
    let name =
        BusName::try_from(service).map_err(|err| fdo::Error::InvalidArgs(err.to_string()))?;
    let owner = if service.starts_with(':') {
        service.to_owned()
    } else {
        match watcher.name_owner(name).await {
            Ok(owner) => owner,
            Err(err @ fdo::Error::TimedOut(_)) => return Err(err),
            Err(err) => {
                return Err(fdo::Error::AccessDenied(format!(
                    "{service} has no owner: {err}"
                )))
            }
        }
    };
    if owner == sender {
        Ok(())
    } else {
        Err(fdo::Error::AccessDenied(format!(
            "{service} is not owned by its caller"
        )))
    }
}

#[interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    /// Registers the item at a bus name the caller owns, or at an object path of the caller. A
    /// new item is announced with `StatusNotifierItemRegistered`; a known one succeeds without
    /// change. A full registry, overall or for this owner, is `LimitsExceeded`.
    async fn register_status_notifier_item(
        &mut self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::InvalidArgs("a call with no sender".into()))?;
        let (id, name) = item(service, sender.as_str()).ok_or_else(|| {
            fdo::Error::InvalidArgs(format!(
                "{service:?} is neither a bus name nor an object path"
            ))
        })?;
        if !service.starts_with('/') {
            owned_by(self, service, sender.as_str()).await?;
        }
        match self.registry.add_item(id.clone(), name) {
            Added::New => {
                // A path-form item is tied to the sender's own unique name (item(), above), so
                // no owned_by check runs for it; the sender can still disconnect between that
                // admission and this point. Re-checking here narrows the window in which a
                // vanished sender's item would otherwise be announced and left dangling until
                // its eventual NameOwnerChanged. A failed check is not evidence the name is
                // gone, so it is not treated as one.
                if service.starts_with('/')
                    && !self
                        .name_has_owner(BusName::from(sender.to_owned()))
                        .await
                        .unwrap_or(true)
                {
                    self.registry.remove_item(&id);
                    return Ok(());
                }
                Self::status_notifier_item_registered(&emitter, &id).await?;
                self.registered_status_notifier_items_changed(&emitter)
                    .await?;
                Ok(())
            }
            Added::Known => Ok(()),
            Added::Full => Err(fdo::Error::LimitsExceeded(format!(
                "{MAX_ITEMS} items are registered"
            ))),
            Added::OwnerFull => Err(fdo::Error::LimitsExceeded(format!(
                "this owner already holds {MAX_ITEMS_PER_OWNER} items"
            ))),
        }
    }

    /// Registers a host under a bus name the caller owns. The first host is announced with
    /// `StatusNotifierHostRegistered`. Beyond the cap on hosts the call is `LimitsExceeded`.
    async fn register_status_notifier_host(
        &mut self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| fdo::Error::InvalidArgs("a call with no sender".into()))?;
        owned_by(self, service, sender.as_str()).await?;
        let had_host = self.registry.has_host();
        match self.registry.add_host(service.to_owned()) {
            Added::New => {
                if !had_host {
                    Self::status_notifier_host_registered(&emitter).await?;
                    self.is_status_notifier_host_registered_changed(&emitter)
                        .await?;
                }
                Ok(())
            }
            Added::Known => Ok(()),
            // add_host never returns OwnerFull (only add_item does); handled here rather than
            // with unreachable!() so a daemon call path never panics on an enum shared between
            // the two, whatever either grows into.
            Added::Full | Added::OwnerFull => Err(fdo::Error::LimitsExceeded(format!(
                "{MAX_HOSTS} hosts are registered"
            ))),
        }
    }

    /// The ids of the registered items.
    #[zbus(property)]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.registry.items()
    }

    /// Whether at least one host is registered.
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> bool {
        self.registry.has_host()
    }

    /// Always 0.
    #[zbus(property)]
    fn protocol_version(&self) -> i32 {
        0
    }

    /// An item was registered; `service` is its id.
    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    /// An item left with the owner of its bus name; `service` is its id.
    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        service: &str,
    ) -> zbus::Result<()>;

    /// The first host was registered.
    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// The last host left.
    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// Subscribes to NameOwnerChanged, then follows it for the life of the connection: a name
/// that loses its owner takes its items and its host with it, and is passed to `lost` first,
/// which forgets what other objects kept for it (a sender's identity, NC4). Call before
/// requesting the
/// watcher's name, so no registration addressed to that name can come before the
/// subscription; the object is already served at the connection's unique name. The task
/// reads the stream from the start, since a stream left unread blocks the connection's reader
/// once its queue is full; it holds the connection, so a start that fails afterwards aborts it
/// through the returned handle (#1727).
///
/// # Errors
///
/// When the subscription cannot be made. A signal that cannot be parsed, or a failure to
/// announce what a vanished name held, is logged by the spawned task.
pub async fn follow_owners(
    conn: &Connection,
    lost: impl Fn(&str) + Send + 'static,
) -> zbus::Result<tokio::task::JoinHandle<()>> {
    let mut changes = DBusProxy::new(conn)
        .await?
        .receive_name_owner_changed()
        .await?;
    let conn = conn.clone();
    Ok(tokio::spawn(async move {
        while let Some(change) = changes.next().await {
            let Ok(args) = change.args() else {
                tracing::warn!("cannot parse a NameOwnerChanged signal");
                continue;
            };
            if args.new_owner().is_none() {
                lost(args.name().as_str());
                if let Err(err) = name_lost(&conn, args.name().as_str()).await {
                    tracing::warn!(name = %args.name(), error = %err, "cannot unregister what a vanished name held");
                }
            }
        }
    }))
}

/// Unregisters what `name` held and announces it: one `StatusNotifierItemUnregistered` per item
/// and a change of `RegisteredStatusNotifierItems` when there was any, then, when the last host
/// left, `StatusNotifierHostUnregistered` and a change of `IsStatusNotifierHostRegistered`. The
/// first signal that fails ends the announcements; the registry has already changed.
async fn name_lost(conn: &Connection, name: &str) -> zbus::Result<()> {
    let watcher = conn
        .object_server()
        .interface::<_, Watcher>(WATCHER_PATH)
        .await?;
    let emitter = watcher.signal_emitter();
    let mut guard = watcher.get_mut().await;
    let lost = guard.registry.name_lost(name);
    for id in &lost.items {
        Watcher::status_notifier_item_unregistered(emitter, id).await?;
    }
    if !lost.items.is_empty() {
        guard
            .registered_status_notifier_items_changed(emitter)
            .await?;
    }
    if lost.last_host_gone {
        Watcher::status_notifier_host_unregistered(emitter).await?;
        guard
            .is_status_notifier_host_registered_changed(emitter)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_registration_forms_name_the_item_as_the_specification_announces_it() {
        assert_eq!(
            item("org.kde.StatusNotifierItem-5-1", ":1.9"),
            Some((
                "org.kde.StatusNotifierItem-5-1/StatusNotifierItem".into(),
                "org.kde.StatusNotifierItem-5-1".into()
            ))
        );
        assert_eq!(
            item("/org/ayatana/NotificationItem/nm", ":1.9"),
            Some((":1.9/org/ayatana/NotificationItem/nm".into(), ":1.9".into()))
        );
        assert_eq!(item("not a name", ":1.9"), None);
        assert_eq!(item("/bad//path", ":1.9"), None);
    }

    #[test]
    fn duplicates_are_known_and_the_global_cap_holds() {
        let mut registry = Registry::default();
        assert_eq!(
            registry.add_item("a/StatusNotifierItem".into(), "a".into()),
            Added::New
        );
        assert_eq!(
            registry.add_item("a/StatusNotifierItem".into(), "a".into()),
            Added::Known
        );
        // Spread across enough owners that MAX_ITEMS, not MAX_ITEMS_PER_OWNER, is what's hit.
        for n in 1..MAX_ITEMS {
            let owner = format!(":1.{}", n / MAX_ITEMS_PER_OWNER);
            assert_eq!(
                registry.add_item(format!("{owner}/i{n}"), owner),
                Added::New
            );
        }
        assert_eq!(
            registry.add_item(":1.99/one-too-many".into(), ":1.99".into()),
            Added::Full
        );
    }

    #[test]
    fn an_owners_items_all_leave_when_it_does() {
        let mut registry = Registry::default();
        assert_eq!(
            registry.add_item("a/StatusNotifierItem".into(), "a".into()),
            Added::New
        );
        for n in 0..MAX_ITEMS_PER_OWNER {
            assert_eq!(
                registry.add_item(format!(":1.9/i{n}"), ":1.9".into()),
                Added::New
            );
        }
        let lost = registry.name_lost(":1.9");
        assert_eq!(lost.items.len(), MAX_ITEMS_PER_OWNER);
        assert_eq!(registry.items(), ["a/StatusNotifierItem"]);
    }

    #[test]
    fn the_last_host_leaving_is_reported_once() {
        let mut registry = Registry::default();
        assert_eq!(registry.add_host("h1".into()), Added::New);
        assert_eq!(registry.add_host("h2".into()), Added::New);
        assert!(!registry.name_lost("h1").last_host_gone);
        assert!(registry.name_lost("h2").last_host_gone);
        assert!(!registry.name_lost("h2").last_host_gone);
    }

    #[test]
    fn a_host_beyond_the_cap_is_refused_and_a_known_one_does_not_grow_the_list() {
        let mut registry = Registry::default();
        for n in 0..MAX_HOSTS {
            assert_eq!(registry.add_host(format!("h{n}")), Added::New);
        }
        assert_eq!(registry.add_host("h0".into()), Added::Known);
        assert_eq!(registry.add_host("one-too-many".into()), Added::Full);
    }

    #[test]
    fn one_owner_cannot_eat_the_whole_item_budget() {
        let mut registry = Registry::default();
        for n in 0..MAX_ITEMS_PER_OWNER {
            assert_eq!(
                registry.add_item(format!(":1.9/i{n}"), ":1.9".into()),
                Added::New
            );
        }
        assert_eq!(
            registry.add_item(":1.9/one-too-many".into(), ":1.9".into()),
            Added::OwnerFull
        );
        // A different owner is unaffected: the cap is per owner, not global (MAX_ITEMS covers
        // that already).
        assert_eq!(
            registry.add_item(":1.10/i0".into(), ":1.10".into()),
            Added::New
        );
        assert_eq!(registry.items().len(), MAX_ITEMS_PER_OWNER + 1);
    }

    #[test]
    fn remove_item_undoes_a_raced_admission() {
        let mut registry = Registry::default();
        assert_eq!(
            registry.add_item(":1.9/StatusNotifierItem".into(), ":1.9".into()),
            Added::New
        );
        registry.remove_item(":1.9/StatusNotifierItem");
        assert!(registry.items().is_empty());
        // A second call, or one for an id never added, is a no-op.
        registry.remove_item(":1.9/StatusNotifierItem");
    }
}
