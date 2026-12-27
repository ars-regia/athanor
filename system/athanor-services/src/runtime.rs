//! The runtime the models run on, and the buses they speak on (doc_control_center.md, CC3).
//! A GTK process starts one [`Runtime`] in `main`, before GTK, and hands its handle to every
//! model: the interface thread only awaits the models' channels, so no reply is decoded and
//! no service is waited on where the interface draws.

use std::io;
use std::sync::{mpsc, Arc};
use std::thread;

use tokio::runtime::{Builder, Handle};
use tokio::sync::Mutex;
use tokio::time::timeout;
use zbus::Connection;

use crate::mirror::TIMEOUT;

/// A single-threaded Tokio runtime on a thread of its own, for the life of the process.
pub struct Runtime {
    handle: Handle,
}

impl Runtime {
    /// Starts the runtime on a thread named `athanor-services`. The thread parks the runtime
    /// on a future that never ends, so the tasks spawned on [`Runtime::handle`] run until the
    /// process exits; the process has no orderly shutdown of its models to wait for.
    pub fn start() -> io::Result<Runtime> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("athanor-services".to_owned())
            .spawn(move || {
                let runtime = match Builder::new_current_thread().enable_all().build() {
                    Ok(runtime) => runtime,
                    Err(err) => {
                        // The caller holds the receiver until it reads this.
                        tx.send(Err(err)).ok();
                        return;
                    }
                };
                tx.send(Ok(runtime.handle().clone())).ok();
                runtime.block_on(std::future::pending::<()>());
            })?;
        let handle = rx.recv().map_err(|_| {
            io::Error::other("the runtime thread ended before its runtime was built")
        })??;
        Ok(Runtime { handle })
    }

    pub fn handle(&self) -> &Handle {
        &self.handle
    }
}

/// The bus a service lives on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bus {
    System,
    Session,
}

/// One connection per bus for all of a process's models, opened on first use and again at the
/// first use after it closed. A connection costs a socket, a reader task and the bus's
/// bookkeeping, so models share it; each [`crate::mirror`] adds only its match rules. Cloning
/// shares the connections: between them, the clones hold one per bus.
#[derive(Clone)]
pub struct Buses(Arc<Inner>);

/// The connection to one bus, once it is opened. The lock is held while it is, so callers that
/// ask together share one.
type Slot = Mutex<Option<Connection>>;

struct Inner {
    handle: Option<Handle>,
    system: Slot,
    session: Slot,
    /// The one bus both answer, in a test.
    #[cfg(any(test, feature = "testing"))]
    address: Option<String>,
}

impl Buses {
    /// Buses opened on `handle`'s runtime, which runs the connections' reader tasks.
    pub fn new(handle: Handle) -> Buses {
        Buses(Arc::new(Inner {
            handle: Some(handle),
            system: Mutex::new(None),
            session: Mutex::new(None),
            #[cfg(any(test, feature = "testing"))]
            address: None,
        }))
    }

    /// Buses opened on `handle`'s runtime that are both the bus at `address`, a test's private
    /// one: a test closes a connection and sees what is opened after it.
    #[cfg(any(test, feature = "testing"))]
    pub fn at(handle: Handle, address: &str) -> Buses {
        Buses(Arc::new(Inner {
            handle: Some(handle),
            system: Mutex::new(None),
            session: Mutex::new(None),
            address: Some(address.to_owned()),
        }))
    }

    /// Buses that both answer `connection`, such as a test's private bus, until it closes.
    pub fn with(connection: Connection) -> Buses {
        Buses(Arc::new(Inner {
            handle: None,
            system: Mutex::new(Some(connection.clone())),
            session: Mutex::new(Some(connection)),
            #[cfg(any(test, feature = "testing"))]
            address: None,
        }))
    }

    /// The connection to `bus`, opened when there is none or the last one closed; an error when it
    /// is not open within [`TIMEOUT`]. It may be awaited from any executor: the connection is
    /// opened on the runtime, since zbus spawns its reader task there.
    pub async fn connection(&self, bus: Bus) -> zbus::Result<Connection> {
        let slot = match bus {
            Bus::System => &self.0.system,
            Bus::Session => &self.0.session,
        };
        let mut slot = slot.lock().await;
        if let Some(open) = slot.as_ref().filter(|connection| !connection.is_closed()) {
            return Ok(open.clone());
        }
        let handle = self.0.handle.as_ref().ok_or_else(|| {
            zbus::Error::Failure("the connection given to these buses is closed".into())
        })?;
        let connection = handle
            .spawn(timeout(TIMEOUT, self.0.clone().open(bus)))
            .await
            .map_err(|err| zbus::Error::Failure(format!("opening the bus: {err}")))?
            .map_err(|_| zbus::Error::Failure("the bus did not answer in time".into()))??;
        *slot = Some(connection.clone());
        Ok(connection)
    }

    /// Holds `served`, a connection to `bus` that a process owns its name on, until it closes.
    /// Then drops it and `shown`, whose end tells the process to show nothing more, and ends once
    /// `bus` can be opened again. The process ends then with a failure, for systemd to start it
    /// again once: restarted while the bus is away, it would use up its unit's starts. systemd
    /// itself stops a unit of `Type=dbus` once it sees the name gone, and the next call to the
    /// name starts it.
    #[cfg(feature = "logind")]
    pub async fn hold<T>(&self, served: Connection, bus: Bus, shown: T) {
        served.closed().await;
        tracing::warn!(?bus, "the bus closed; waiting for it, to start over");
        drop(served);
        drop(shown);
        crate::reopen::returned(|| self.0.clone().open(bus)).await;
        tracing::warn!(?bus, "the bus is back");
    }
}

impl Inner {
    async fn open(self: Arc<Self>, bus: Bus) -> zbus::Result<Connection> {
        #[cfg(any(test, feature = "testing"))]
        if let Some(address) = &self.address {
            return zbus::connection::Builder::address(address.as_str())
                .build()
                .await;
        }
        match bus {
            Bus::System => Connection::system().await,
            Bus::Session => Connection::session().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot::error::TryRecvError::Empty;

    use super::*;
    use crate::testbus::{self, TestBus};

    #[tokio::test(flavor = "current_thread")]
    async fn buses_given_a_connection_answer_it_for_both() {
        let (_bus, _server, client) = testbus::start("os.athanor.Test").await;
        let buses = Buses::with(client.clone());
        for bus in [Bus::System, Bus::Session] {
            let connection = buses.connection(bus).await.expect("connection");
            assert_eq!(connection.unique_name(), client.unique_name());
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn clones_share_their_connections() {
        let (_bus, _server, client) = testbus::start("os.athanor.Test").await;
        let buses = Buses::with(client);
        let clone = buses.clone();
        let (a, b) = (
            buses.connection(Bus::System).await.expect("connection"),
            clone.connection(Bus::System).await.expect("connection"),
        );
        assert_eq!(a.unique_name(), b.unique_name());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn buses_open_a_closed_connection_again_and_clones_share_it() {
        let bus = TestBus::start();
        let buses = Buses::at(Handle::current(), &bus.address);
        let clone = buses.clone();
        let first = buses.connection(Bus::System).await.expect("connection");
        testbus::cut(&buses, Bus::System).await;
        let second = buses.connection(Bus::System).await.expect("connection");
        assert_ne!(first.unique_name(), second.unique_name(), "a new one");
        let dbus = zbus::fdo::DBusProxy::new(&second).await.expect("proxy");
        dbus.get_id().await.expect("the new one answers");
        let shared = clone.connection(Bus::System).await.expect("connection");
        assert_eq!(second.unique_name(), shared.unique_name());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_name_is_held_until_its_connection_closes_then_the_bus_is_waited_for() {
        let bus = TestBus::start();
        let buses = Buses::at(Handle::current(), &bus.address);
        let served = bus.client().await;
        let (shown, mut ended) = tokio::sync::oneshot::channel::<()>();
        let held = tokio::spawn({
            let (buses, served) = (buses.clone(), served.clone());
            async move { buses.hold(served, Bus::Session, shown).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert!(ended.try_recv().is_err_and(|e| e == Empty), "still shown");
        assert!(!held.is_finished(), "the connection is open");
        served.close().await.expect("closed");
        tokio::time::timeout(testbus::WAIT, held)
            .await
            .expect("the bus is back")
            .expect("held");
        assert!(ended.await.is_err(), "nothing is shown any more");
    }

    /// The socket accepts and says nothing, as a bus that hangs.
    #[tokio::test(flavor = "current_thread")]
    async fn an_opening_that_never_answers_ends() {
        let dir = std::env::temp_dir().join(format!("athanor-silent-bus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("bus");
        let silent = std::os::unix::net::UnixListener::bind(&path).expect("bind");
        let buses = Buses::at(Handle::current(), &format!("unix:path={}", path.display()));
        let opened = tokio::time::timeout(testbus::WAIT, buses.connection(Bus::System)).await;
        silent.set_nonblocking(true).expect("nonblocking");
        assert!(silent.accept().is_ok(), "the opening reached the socket");
        std::fs::remove_dir_all(&dir).ok();
        assert!(opened.expect("the opening ends in time").is_err());
    }

    #[test]
    fn a_task_spawned_on_the_handle_runs_off_the_calling_thread() {
        let rt = Runtime::start().expect("runtime");
        let caller = std::thread::current().id();
        let (tx, rx) = std::sync::mpsc::channel();
        rt.handle()
            .spawn(async move { tx.send(std::thread::current().id()).unwrap() });
        assert_ne!(
            rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            caller
        );
    }
}
