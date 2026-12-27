//! `os.athanor.Switcher1` at `/os/athanor/Switcher1` (doc_overview.md OV20): `Next()` and
//! `Previous()`, without arguments, returning nothing. Any peer of the session bus may call;
//! a call can only show the switcher on the user's own screen (OV26). A method reads the
//! session's lock state on the system bus, then hands its call to the surfaces and returns: it
//! awaits no reply on the connection that serves it (#1035). Without the compositor's grant
//! every call is answered with an error, which the caller logs (failure behaviour of section 8),
//! and while the session is locked a call is refused and logged at info (OV24, as OV10 refuses
//! the OSD's `Show()`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use athanor_services::runtime::{Bus, Buses};
use athanor_unit::logind::{self, counted};
use tokio::sync::mpsc::{error::TrySendError, Sender};
use tokio::sync::Mutex;
use zbus::{connection, fdo, interface, Connection};

use crate::logic::Call;

pub const NAME: &str = "os.athanor.Switcher1";
pub const PATH: &str = "/os/athanor/Switcher1";

/// The calls queued for the surfaces at most: past it, while the main thread is behind, a call
/// is dropped.
pub const CALLS: usize = 16;

/// How long the read of the lock state may take.
const ASK: Duration = Duration::from_secs(2);

/// The `LockedHint` of the user's display session, as athanor-idle reads it (SD4), on the
/// system-bus connection of `buses`, which serves nothing and is opened at the first read and
/// again after it closed. A user with no display session has no lock to respect: not locked.
async fn hint(buses: &Buses) -> zbus::Result<bool> {
    let system = buses.connection(Bus::System).await?;
    match logind::display_session(&system).await? {
        Some(path) => logind::locked_hint(&system, path).await,
        None => Ok(false),
    }
}

struct Switcher {
    calls: Sender<Call>,
    /// The system bus, for the lock state ([`hint`]).
    buses: Buses,
    /// Held by a call from its arrival until it is handed over: Tokio's mutex is fair, so the
    /// calls reach the surfaces in the order they came, whatever each read of the lock state
    /// takes, and each waits at most the reads before it, two seconds apiece.
    turn: Mutex<()>,
    /// `Err` with the globals the compositor does not grant.
    grant: Result<(), String>,
    /// The queue was full at the last call: the drop was logged.
    full: AtomicBool,
}

#[interface(name = "os.athanor.Switcher1")]
impl Switcher {
    // `&self`: the interface is not held across the lock state's round trips.
    async fn next(&self) -> fdo::Result<()> {
        self.ordered(Call::Next, self.locked()).await
    }

    async fn previous(&self) -> fdo::Result<()> {
        self.ordered(Call::Previous, self.locked()).await
    }
}

impl Switcher {
    /// Whether the session counts as locked: one two-second bound over the connection and the
    /// read; a read that fails or does not come in time counts as locked: the card shows window
    /// titles, so the switcher fails closed ([`counted`]).
    async fn locked(&self) -> bool {
        counted(tokio::time::timeout(ASK, hint(&self.buses)).await.ok())
    }

    /// Hands `call` over in its turn, once `locked` is read.
    async fn ordered(
        &self,
        call: Call,
        locked: impl std::future::Future<Output = bool>,
    ) -> fdo::Result<()> {
        let _turn = self.turn.lock().await;
        let locked = locked.await;
        self.call(call, locked)
    }

    fn call(&self, call: Call, locked: bool) -> fdo::Result<()> {
        if let Err(missing) = &self.grant {
            return Err(fdo::Error::Failed(format!(
                "the compositor does not grant the window switcher {missing}"
            )));
        }
        if locked {
            tracing::info!(?call, "the session is locked; the call is refused");
            return Err(fdo::Error::AccessDenied("the session is locked".into()));
        }
        match self.calls.try_send(call) {
            Ok(()) => self.full.store(false, Ordering::Relaxed),
            Err(TrySendError::Full(_)) => {
                if !self.full.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        limit = CALLS,
                        "the switcher is behind; calls are dropped until it catches up"
                    );
                }
            }
            Err(TrySendError::Closed(_)) => {
                tracing::error!(?call, "the switcher's surfaces stopped; the call is lost");
                return Err(fdo::Error::Failed("the window switcher stopped".into()));
            }
        }
        Ok(())
    }
}

/// Serves `os.athanor.Switcher1` and takes its name, which a second instance cannot
/// (`zbus::Error::NameTaken`). The connection must live as long as the service. The lock state
/// is read on `buses`.
pub async fn serve(
    calls: Sender<Call>,
    grant: Result<(), String>,
    buses: Buses,
) -> zbus::Result<Connection> {
    let switcher = Switcher {
        calls,
        buses,
        turn: Mutex::new(()),
        grant,
        full: AtomicBool::new(false),
    };
    // The builder requests the name with DoNotQueue: taken, the build fails.
    connection::Builder::session()
        .serve_at(PATH, switcher)
        .name(NAME)
        .build()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switcher(
        capacity: usize,
        grant: Result<(), String>,
    ) -> (Switcher, tokio::sync::mpsc::Receiver<Call>) {
        let runtime = athanor_services::runtime::Runtime::start().expect("a runtime");
        let (calls, rx) = tokio::sync::mpsc::channel(capacity);
        (
            Switcher {
                calls,
                buses: Buses::new(runtime.handle().clone()),
                turn: Mutex::new(()),
                grant,
                full: AtomicBool::new(false),
            },
            rx,
        )
    }

    #[test]
    fn a_call_reaches_the_surfaces_and_a_full_queue_drops_it() {
        let (s, mut rx) = switcher(1, Ok(()));
        assert!(s.call(Call::Next, false).is_ok());
        assert!(
            s.call(Call::Previous, false).is_ok(),
            "dropped, not refused"
        );
        assert!(s.full.load(Ordering::Relaxed));
        assert_eq!(rx.try_recv(), Ok(Call::Next));
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert!(s.call(Call::Next, false).is_err(), "the surfaces stopped");
    }

    #[test]
    fn without_the_grant_every_call_is_an_error_naming_the_global() {
        let (s, mut rx) = switcher(4, Err("athanor_toplevel_actions_v1".into()));
        let Err(fdo::Error::Failed(text)) = s.call(Call::Next, false) else {
            panic!("refused");
        };
        assert!(text.contains("athanor_toplevel_actions_v1"));
        assert!(s.call(Call::Previous, false).is_err());
        assert!(rx.try_recv().is_err(), "nothing reaches the surfaces");
    }

    #[test]
    fn while_the_session_is_locked_every_call_is_refused() {
        let (s, mut rx) = switcher(4, Ok(()));
        assert!(matches!(
            s.call(Call::Next, true),
            Err(fdo::Error::AccessDenied(_))
        ));
        assert!(s.call(Call::Previous, true).is_err());
        assert!(rx.try_recv().is_err(), "nothing reaches the surfaces");
        assert!(s.call(Call::Next, false).is_ok(), "unlocked again");
        assert_eq!(rx.try_recv(), Ok(Call::Next));
    }

    #[test]
    fn a_failed_or_late_read_of_the_lock_state_counts_as_locked() {
        assert!(counted(Some(Err(zbus::Error::Failure("no logind".into())))));
        assert!(counted(None), "late");
        assert!(counted(Some(Ok(true))));
        assert!(!counted(Some(Ok(false))));
    }

    #[tokio::test]
    async fn two_calls_reach_the_surfaces_in_the_order_they_came() {
        let (s, mut rx) = switcher(4, Ok(()));
        let slow = async {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            false
        };
        let (first, second) = tokio::join!(
            s.ordered(Call::Next, slow),
            s.ordered(Call::Previous, async { false })
        );
        assert!(first.is_ok() && second.is_ok());
        assert_eq!(rx.try_recv(), Ok(Call::Next), "the slower read came first");
        assert_eq!(rx.try_recv(), Ok(Call::Previous));
    }

    /// The program's one connection of its own is the one that owns its name, which
    /// `Buses::hold` watches; every other is asked of `Buses`, which opens a closed one again.
    #[test]
    fn no_connection_is_kept_unwatched() {
        let kept = |line: &str| {
            [
                "OnceCell<Connection>",
                "Connection::system",
                "Connection::session",
                "pending::<",
            ]
            .iter()
            .any(|kept| line.contains(kept))
        };
        assert!(kept("    system: OnceCell<Connection>,"));
        assert!(kept(
            "            Ok(_connection) => std::future::pending::<()>().await,"
        ));
        let mut read = 0;
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).expect("src") {
            let path = entry.expect("an entry").path();
            let text = std::fs::read_to_string(&path).expect("a source");
            let code = text.split("#[cfg(test)]").next().unwrap_or_default();
            for line in code.lines().filter(|l| !l.trim_start().starts_with("//")) {
                assert!(!kept(line), "{}: {line}", path.display());
                read += usize::from(line.contains("buses.hold("));
            }
        }
        assert_eq!(read, 1, "the name's connection is held once");
    }
}
