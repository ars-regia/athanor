//! A mirror of one D-Bus service's objects, kept current by its signals (doc_bar.md, BR3;
//! doc_control_center.md, CC3). The mirror follows the service's unique owner: a restart is
//! a new owner, a new generation and a fresh load, and a signal from any other sender is
//! ignored. It runs as one task on the models' runtime and publishes a [`Snapshot`] on a
//! `watch` channel, so a reader never waits on the service and never decodes a reply.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::time::{sleep_until, timeout, Instant};
use zbus::fdo::{self, DBusProxy};
use zbus::message::{Sequence, Type};
use zbus::names::BusName;
use zbus::{Connection, MatchRule, Message, MessageStream};

use crate::props::{self, Change, Objects, Props, OBJECT_MANAGER, PROPERTIES};
use crate::retry;

/// How long a load waits for the service. A service that hangs is shown with no objects
/// rather than holding the mirror; the load is retried a few times (`retry::delay`), and at its
/// next owner change.
pub const TIMEOUT: Duration = Duration::from_secs(5);
/// Changes that arrive within one frame at 60 Hz reach the readers as one publish.
const COALESCE: Duration = Duration::from_millis(16);

/// What the mirror loads.
pub enum Source {
    /// `GetManagedObjects` at this path, then `InterfacesAdded`, `InterfacesRemoved` and
    /// `PropertiesChanged`.
    Managed(&'static str),
    /// `GetAll` of each (path, interface), then `PropertiesChanged`.
    Fixed(Vec<(&'static str, &'static str)>),
    /// `GetAll` of one path's interface, then `PropertiesChanged`, keeping the listed properties
    /// alone: a reader of one value holds none of the service's others.
    Only(&'static str, &'static str, &'static [&'static str]),
}

impl Source {
    /// The calls that load it.
    fn requests(&self) -> Vec<Request> {
        match self {
            Source::Managed(root) => vec![(*root, None)],
            Source::Fixed(list) => list
                .iter()
                .map(|(path, interface)| (*path, Some(*interface)))
                .collect(),
            Source::Only(path, interface, _) => vec![(*path, Some(*interface))],
        }
    }

    /// The properties of `interface` at `path` the mirror keeps: `None` for an interface it does
    /// not mirror, and `Some(None)` for all of them.
    fn kept(&self, path: &str, interface: &str) -> Option<Option<&'static [&'static str]>> {
        match self {
            Source::Managed(_) => Some(None),
            Source::Fixed(list) => list
                .iter()
                .any(|(at, name)| *at == path && *name == interface)
                .then_some(None),
            Source::Only(at, name, names) => {
                (*at == path && *name == interface).then_some(Some(*names))
            }
        }
    }

    /// What the mirror keeps of `change`: all of it for a managed tree; for fixed objects, their
    /// listed interfaces alone, and of an `Only` source its listed properties alone, so that an
    /// object the service announces elsewhere, as NetworkManager announces its devices and access
    /// points, or a property no reader needs, is never held.
    fn keep(&self, change: Change) -> Option<Change> {
        match change {
            Change::Properties {
                path,
                interface,
                mut changed,
                mut invalidated,
            } => {
                let names = self.kept(&path, &interface)?;
                if let Some(names) = names {
                    retain(&mut changed, names);
                    invalidated.retain(|name| names.contains(&name.as_str()));
                }
                Some(Change::Properties {
                    path,
                    interface,
                    changed,
                    invalidated,
                })
            }
            Change::Added {
                path,
                mut interfaces,
            } => {
                interfaces.retain(|interface, props| match self.kept(&path, interface) {
                    Some(names) => {
                        if let Some(names) = names {
                            retain(props, names);
                        }
                        true
                    }
                    None => false,
                });
                (!interfaces.is_empty()).then_some(Change::Added { path, interfaces })
            }
            Change::Removed {
                path,
                mut interfaces,
            } => {
                interfaces.retain(|interface| self.kept(&path, interface).is_some());
                (!interfaces.is_empty()).then_some(Change::Removed { path, interfaces })
            }
        }
    }
}

/// Keeps the properties `names` lists.
fn retain(props: &mut Props, names: &[&str]) {
    props.retain(|name, _| names.contains(&name.as_str()));
}

/// The mirrored service as its readers see it.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub objects: Objects,
    /// The service's unique name; `None` while no one owns its name.
    pub owner: Option<String>,
    /// Counts the owner's changes: a reply a reader requested under an older generation came
    /// from an instance that is gone.
    pub generation: u64,
}

/// Mirrors `name` on `connection` from `handle`'s runtime. The receiver starts with an empty
/// snapshot; the service appears in it when it owns its name, now or later.
pub fn spawn(
    handle: &Handle,
    connection: Connection,
    name: impl Into<Arc<str>>,
    source: Source,
) -> watch::Receiver<Snapshot> {
    let name = name.into();
    let (tx, rx) = watch::channel(Snapshot::default());
    handle.spawn(async move {
        if let Err(err) = run(connection, name.clone(), source, &tx).await {
            tracing::error!(error = %err, name = &*name, "the mirror of the service stopped; it is shown as absent");
        }
        // Whatever ended the mirror, its objects are no longer kept current.
        tx.send_modify(|snapshot| {
            snapshot.objects.clear();
            snapshot.owner = None;
            snapshot.generation += 1;
        });
    });
    rx
}

async fn run(
    connection: Connection,
    name: Arc<str>,
    source: Source,
    tx: &watch::Sender<Snapshot>,
) -> zbus::Result<()> {
    // Subscribe before asking for the owner, so no change falls between the two.
    let dbus = DBusProxy::new(&connection).await?;
    let mut owners = dbus
        .receive_name_owner_changed_with_args(&[(0, &*name)])
        .await?;
    // The bus delivers only the owner's signals; zbus cannot match a well-known sender on its
    // side, so a connection shared by several mirrors hands each of them every mirrored
    // service's signals, and `Mirror::signal` keeps the owner's.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(&*name)
        .build()?;
    let mut signals = MessageStream::for_match_rule(rule, &connection, None).await?;
    let mut mirror = Mirror {
        connection,
        name: name.clone(),
        source,
        tx,
        owner: None,
        load: None,
        buffered: Vec::new(),
        publish_at: None,
        failures: 0,
        retry: None,
    };
    match dbus.get_name_owner(BusName::try_from(&*name)?).await {
        Ok(owner) => mirror.owner_changed(Some(owner.to_string())),
        Err(fdo::Error::NameHasNoOwner(_)) => {}
        Err(err) => return Err(err.into()),
    }
    loop {
        tokio::select! {
            change = owners.next() => {
                let Some(change) = change else { return Ok(()) };
                match change.args() {
                    Ok(args) => mirror.owner_changed(args.new_owner().as_ref().map(|owner| owner.to_string())),
                    Err(err) => tracing::warn!(error = %err, name = &*name, "NameOwnerChanged had an unexpected type"),
                }
            }
            message = signals.next() => {
                match message {
                    Some(Ok(message)) => mirror.signal(&message),
                    Some(Err(err)) => tracing::warn!(error = %err, name = &*name, "a signal could not be read"),
                    None => return Ok(()),
                }
            }
            answers = loaded(&mut mirror.load) => mirror.loaded(answers),
            () = until(mirror.retry.as_ref().map(|(at, _)| *at)) => mirror.load_again(),
            () = until(mirror.publish_at) => mirror.publish(),
            () = tx.closed() => return Ok(()),
        }
    }
}

/// What `read` makes of each snapshot `source` publishes, published only when it changes, from
/// `handle`'s runtime, until the mirror or every reader ends: a reader of one value wakes for
/// that value alone, not for each change of the service's other properties.
pub fn map<T>(
    handle: &Handle,
    mut source: watch::Receiver<Snapshot>,
    read: impl Fn(&Snapshot) -> T + Send + 'static,
) -> watch::Receiver<T>
where
    T: PartialEq + Send + Sync + 'static,
{
    let (tx, rx) = watch::channel(read(&source.borrow()));
    handle.spawn(async move {
        loop {
            tokio::select! {
                changed = source.changed() => if changed.is_err() { return },
                () = tx.closed() => return,
            }
            let value = read(&source.borrow_and_update());
            tx.send_if_modified(|shown| {
                let changed = *shown != value;
                *shown = value;
                changed
            });
        }
    });
    rx
}

/// One call of a load: `GetAll` of the interface at the path, or `GetManagedObjects` without one.
type Request = (&'static str, Option<&'static str>);
/// What a call came to: its reply with its receive position, nothing for a reply of the wrong
/// type, or the request, to be asked again, when the service refused it or did not answer.
type Answer = Result<Option<(Sequence, Event)>, Request>;
/// A load in flight.
type Load = Pin<Box<dyn Future<Output = Vec<Answer>> + Send>>;

/// What reaches the objects, in the order the connection received it.
enum Event {
    Objects(Objects),
    Interface {
        path: &'static str,
        interface: &'static str,
        props: Props,
    },
    Change(Change),
}

struct Mirror<'a> {
    connection: Connection,
    name: Arc<str>,
    source: Source,
    tx: &'a watch::Sender<Snapshot>,
    /// The owner the mirror follows, published or with its load in flight.
    owner: Option<String>,
    load: Option<Load>,
    /// The owner's signals received while its load is in flight, applied with the replies in
    /// the order the connection received them: a reply already holds every change signalled
    /// before it, and a change signalled after it applies on top.
    buffered: Vec<(Sequence, Change)>,
    /// When the changes applied since the last publish reach the readers.
    publish_at: Option<Instant>,
    /// The loads that failed since the owner came, wholly or in part.
    failures: usize,
    /// The requests that failed, and when they are asked again.
    retry: Option<(Instant, Vec<Request>)>,
}

impl Mirror<'_> {
    /// Drops the objects of the previous owner at once, so no reader shows an instance that
    /// is gone, and loads the new owner's.
    fn owner_changed(&mut self, owner: Option<String>) {
        if owner == self.owner {
            return;
        }
        if owner.is_none() {
            tracing::info!(name = &*self.name, "the service left the bus");
        }
        self.load = owner
            .as_ref()
            .map(|owner| load(&self.connection, &self.name, owner, self.source.requests()));
        self.failures = 0;
        self.retry = None;
        self.buffered.clear();
        self.publish_at = None;
        self.owner.clone_from(&owner);
        self.tx.send_modify(|snapshot| {
            snapshot.objects.clear();
            snapshot.owner = owner;
            snapshot.generation += 1;
        });
    }

    fn signal(&mut self, message: &Message) {
        let header = message.header();
        let sender = header.sender().map(|sender| sender.as_str());
        if sender.is_none() || sender != self.owner.as_deref() {
            return;
        }
        let Some(change) = props::change(message).and_then(|change| self.source.keep(change))
        else {
            return;
        };
        if self.load.is_some() {
            self.buffered.push((message.recv_position(), change));
            return;
        }
        // Applied now, published with the rest of the frame's changes.
        self.tx.send_if_modified(|snapshot| {
            props::apply(&mut snapshot.objects, change);
            false
        });
        self.publish_at
            .get_or_insert_with(|| Instant::now() + COALESCE);
    }

    /// Asks again for what failed. The signals wait for the replies, as they do at a first load.
    fn load_again(&mut self) {
        if let (Some((_, requests)), Some(owner)) = (self.retry.take(), &self.owner) {
            self.load = Some(load(&self.connection, &self.name, owner, requests));
        }
    }

    fn loaded(&mut self, answers: Vec<Answer>) {
        self.load = None;
        self.publish_at = None;
        let mut events = Vec::new();
        let mut failed = Vec::new();
        for answer in answers {
            match answer {
                Ok(event) => events.extend(event),
                Err(request) => failed.push(request),
            }
        }
        if !failed.is_empty() {
            match retry::delay(self.failures) {
                Some(delay) => {
                    self.retry = Instant::now().checked_add(delay).map(|at| (at, failed));
                }
                None => {
                    tracing::warn!(
                        name = &*self.name,
                        "the service does not load; what failed is not shown until it restarts"
                    );
                }
            }
            self.failures = self.failures.saturating_add(1);
        }
        events.extend(
            self.buffered
                .drain(..)
                .map(|(at, change)| (at, Event::Change(change))),
        );
        events.sort_by_key(|(at, _)| *at);
        self.tx.send_modify(|snapshot| {
            for (_, event) in events {
                match event {
                    Event::Objects(objects) => snapshot.objects = objects,
                    Event::Interface {
                        path,
                        interface,
                        mut props,
                    } => {
                        if let Some(Some(names)) = self.source.kept(path, interface) {
                            retain(&mut props, names);
                        }
                        snapshot
                            .objects
                            .entry(path.to_owned())
                            .or_default()
                            .insert(interface.to_owned(), props);
                    }
                    Event::Change(change) => props::apply(&mut snapshot.objects, change),
                }
            }
        });
    }

    fn publish(&mut self) {
        self.publish_at = None;
        self.tx.send_modify(|_| ());
    }
}

/// Loads the objects from `owner`, the unique name, so every reply comes from the instance
/// this generation belongs to. The calls run together, each bounded by [`TIMEOUT`].
fn load(connection: &Connection, name: &str, owner: &str, requests: Vec<Request>) -> Load {
    let (connection, owner, name) = (connection.clone(), owner.to_owned(), name.to_owned());
    Box::pin(async move {
        let calls = requests
            .into_iter()
            .map(|request| call(&connection, &name, &owner, request));
        join_all(calls).await
    })
}

async fn call(connection: &Connection, name: &str, owner: &str, request: Request) -> Answer {
    let (path, interface) = request;
    let reply = match interface {
        None => {
            timeout(
                TIMEOUT,
                connection.call_method(
                    Some(owner),
                    path,
                    Some(OBJECT_MANAGER),
                    "GetManagedObjects",
                    &(),
                ),
            )
            .await
        }
        Some(interface) => {
            timeout(
                TIMEOUT,
                connection.call_method(
                    Some(owner),
                    path,
                    Some(PROPERTIES),
                    "GetAll",
                    &(interface,),
                ),
            )
            .await
        }
    };
    let reply = match reply {
        Ok(Ok(reply)) => reply,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, name, path, "the service refused to load");
            return Err(request);
        }
        Err(_) => {
            tracing::warn!(name, path, "the service did not answer its load within 5 s");
            return Err(request);
        }
    };
    let event = match interface {
        None => props::managed_objects(&reply).map(Event::Objects),
        Some(interface) => props::get_all(&reply).map(|props| Event::Interface {
            path,
            interface,
            props,
        }),
    };
    if event.is_none() {
        tracing::error!(
            name,
            path,
            "the service answered its load with an unexpected type"
        );
    }
    Ok(event.map(|event| (reply.recv_position(), event)))
}

async fn loaded(load: &mut Option<Load>) -> Vec<Answer> {
    match load {
        Some(load) => load.await,
        None => std::future::pending().await,
    }
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => sleep_until(at).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use tokio::runtime::Handle;

    use super::*;
    use crate::props;
    use crate::testbus;

    const NAME: &str = "os.athanor.Test";

    fn level(snapshot: &Snapshot, path: &str) -> Option<u32> {
        props::get_u32(
            props::lookup(&snapshot.objects, path, testbus::INTERFACE)?,
            "Level",
        )
    }

    #[tokio::test(flavor = "current_thread")]
    async fn managed_objects_are_loaded_and_follow_signals() {
        let (_bus, server, client) = testbus::start(NAME).await;
        testbus::add_object(&server, "/root/a", "Alpha", 10).await;
        let mut rx = spawn(&Handle::current(), client, NAME, Source::Managed("/root"));
        let snap = testbus::wait_for(&mut rx, |s| s.objects.contains_key("/root/a")).await;
        assert_eq!(
            props::get_u32(&snap.objects["/root/a"]["os.athanor.Test1"], "Level"),
            Some(10)
        );
        testbus::set_level(&server, "/root/a", 42).await;
        let snap = testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(42)).await;
        assert!(snap.generation >= 1);
        testbus::remove_object(&server, "/root/a").await;
        testbus::wait_for(&mut rx, |s| !s.objects.contains_key("/root/a")).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_property_of_the_wrong_type_is_absent_not_fatal() {
        let (_bus, server, client) = testbus::start(NAME).await;
        testbus::add_object_raw(
            &server,
            "/root/b",
            "Level",
            zbus::Variant::from("not a u32"),
        )
        .await;
        let mut rx = spawn(&Handle::current(), client, NAME, Source::Managed("/root"));
        let snap = testbus::wait_for(&mut rx, |s| s.objects.contains_key("/root/b")).await;
        assert_eq!(
            props::get_u32(&snap.objects["/root/b"]["os.athanor.Test1"], "Level"),
            None
        );
        // The mirror lives on: a later object of the right type still arrives.
        testbus::add_object(&server, "/root/c", "Gamma", 3).await;
        testbus::wait_for(&mut rx, |s| level(s, "/root/c") == Some(3)).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn fixed_objects_are_loaded_with_get_all_and_follow_signals() {
        let (_bus, server, client) = testbus::start(NAME).await;
        testbus::add_object(&server, "/root/a", "Alpha", 10).await;
        let source = Source::Fixed(vec![("/root/a", testbus::INTERFACE)]);
        let mut rx = spawn(&Handle::current(), client, NAME, source);
        testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(10)).await;
        testbus::set_level(&server, "/root/a", 11).await;
        testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(11)).await;
    }

    /// A fixed source holds its listed objects alone: an object the service announces elsewhere,
    /// as NetworkManager announces its devices and access points, is never kept.
    #[tokio::test(flavor = "current_thread")]
    async fn a_fixed_source_keeps_no_object_it_does_not_list() {
        let (_bus, server, client) = testbus::start(NAME).await;
        testbus::add_object(&server, "/root/a", "Alpha", 10).await;
        let source = Source::Fixed(vec![("/root/a", testbus::INTERFACE)]);
        let mut rx = spawn(&Handle::current(), client, NAME, source);
        testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(10)).await;
        testbus::announce(&server, "/root/b", 7).await;
        testbus::add_object(&server, "/root/c", "Gamma", 3).await;
        testbus::set_level(&server, "/root/c", 4).await;
        // Signals arrive in order: once the listed object's change shows, the others were read.
        testbus::set_level(&server, "/root/a", 11).await;
        let snap = testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(11)).await;
        assert_eq!(snap.objects.keys().collect::<Vec<_>>(), ["/root/a"]);
    }

    /// An `Only` source holds its listed properties alone, at the load and at each change.
    #[tokio::test(flavor = "current_thread")]
    async fn an_only_source_keeps_its_listed_properties_alone() {
        let (_bus, server, client) = testbus::start(NAME).await;
        testbus::add_object(&server, "/root/a", "Alpha", 10).await;
        let source = Source::Only("/root/a", testbus::INTERFACE, &["Level"]);
        let mut rx = spawn(&Handle::current(), client, NAME, source);
        let snap = testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(10)).await;
        let held = |snap: &Snapshot| -> Vec<String> {
            snap.objects["/root/a"][testbus::INTERFACE]
                .keys()
                .cloned()
                .collect()
        };
        assert_eq!(held(&snap), ["Level"], "no Name");
        testbus::announce(&server, "/root/b", 7).await;
        testbus::set_level(&server, "/root/a", 11).await;
        let snap = testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(11)).await;
        assert_eq!(held(&snap), ["Level"]);
        assert_eq!(snap.objects.keys().collect::<Vec<_>>(), ["/root/a"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_owner_leaves_and_returns() {
        let (bus, server, client) = testbus::start(NAME).await;
        testbus::add_object(&server, "/root/a", "Alpha", 1).await;
        let mut rx = spawn(&Handle::current(), client, NAME, Source::Managed("/root"));
        let first = testbus::wait_for(&mut rx, |s| s.objects.contains_key("/root/a")).await;
        assert!(first.owner.is_some());

        server.close().await.expect("close");
        let gone = testbus::wait_for(&mut rx, |s| s.owner.is_none()).await;
        assert!(gone.objects.is_empty());
        assert!(gone.generation > first.generation);

        let server = testbus::serve(&bus, NAME).await;
        testbus::add_object(&server, "/root/z", "Zeta", 2).await;
        let back = testbus::wait_for(&mut rx, |s| level(s, "/root/z") == Some(2)).await;
        assert!(back.owner.is_some());
        assert_ne!(back.owner, first.owner);
        assert!(back.generation > gone.generation);
        assert!(!back.objects.contains_key("/root/a"));
    }

    /// A service owns its name before its objects are there, and refuses the first load. What
    /// was refused is asked again; the interface that answered is not lost meanwhile.
    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_load_is_asked_again() {
        let (_bus, server, client) = testbus::start(NAME).await;
        testbus::add_object(&server, "/root/a", "Alpha", 10).await;
        let source = Source::Fixed(vec![
            ("/root/a", testbus::INTERFACE),
            ("/other", testbus::INTERFACE),
        ]);
        let mut rx = spawn(&Handle::current(), client, NAME, source);
        let first = testbus::wait_for(&mut rx, |s| level(s, "/root/a") == Some(10)).await;
        assert_eq!(level(&first, "/other"), None);
        // Outside the object manager's root, so no signal announces it: only a load shows it.
        testbus::add_object(&server, "/other", "Late", 7).await;
        let snap = testbus::wait_for(&mut rx, |s| level(s, "/other") == Some(7)).await;
        assert_eq!(level(&snap, "/root/a"), Some(10));
        assert_eq!(snap.generation, first.generation, "the same owner");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_load_that_never_answers_does_not_stall() {
        let bus = testbus::TestBus::start();
        let stalled = testbus::serve_stalled(&bus, NAME).await;
        let other = testbus::serve(&bus, "os.athanor.Other").await;
        testbus::add_object(&other, "/root/a", "Alpha", 5).await;
        let client = bus.client().await;
        let started = Instant::now();
        let mut hung = spawn(
            &Handle::current(),
            client.clone(),
            NAME,
            Source::Managed("/root"),
        );
        let mut live = spawn(
            &Handle::current(),
            client,
            "os.athanor.Other",
            Source::Managed("/root"),
        );

        // The other mirror, on the same connection, publishes while the first load hangs.
        testbus::wait_for(&mut live, |s| level(s, "/root/a") == Some(5)).await;
        assert!(started.elapsed() < TIMEOUT, "{:?}", started.elapsed());
        let snap = testbus::wait_for(&mut hung, |s| s.owner.is_some()).await;
        assert!(snap.objects.is_empty());

        // Once the call has given up, the mirror follows the owner's signals again.
        tokio::time::sleep_until((started + TIMEOUT + Duration::from_millis(500)).into()).await;
        testbus::announce(&stalled, "/root/late", 9).await;
        testbus::wait_for(&mut hung, |s| level(s, "/root/late") == Some(9)).await;
        // The other mirror shares the connection and so receives that signal too, from a
        // sender that does not own its name.
        tokio::time::sleep(COALESCE * 4).await;
        assert!(!live.borrow().objects.contains_key("/root/late"));
    }
}
