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

use tokio::sync::mpsc::{error::TrySendError, Sender};
use tokio::sync::OnceCell;
use zbus::proxy::CacheProperties;
use zbus::{connection, fdo, interface, Connection, OwnedObjectPath};

use crate::logic::Call;

pub const NAME: &str = "os.athanor.Switcher1";
pub const PATH: &str = "/os/athanor/Switcher1";

/// The calls queued for the surfaces at most: past it, while the main thread is behind, a call
/// is dropped.
pub const CALLS: usize = 16;

/// How long the read of the lock state may take.
const ASK: Duration = Duration::from_secs(2);

#[zbus::proxy(
    interface = "org.freedesktop.login1.User",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1/user/self"
)]
trait User {
    #[zbus(property)]
    fn display(&self) -> zbus::Result<(String, OwnedObjectPath)>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

/// The `LockedHint` of the user's display session, as athanor-idle reads it (SD4), on a
/// system-bus connection that serves nothing. A read that fails counts as locked: the card
/// shows window titles, so the switcher fails closed ([`counted`]).
async fn locked(system: Option<&Connection>) -> bool {
    let Some(system) = system else {
        return counted(Some(Err(zbus::Error::Failure("no system bus".into()))));
    };
    let read = async {
        let user = UserProxy::builder(system)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let (id, path) = user.display().await?;
        if id.is_empty() {
            return Ok(false);
        }
        SessionProxy::builder(system)
            .path(path)
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .locked_hint()
            .await
    };
    counted(tokio::time::timeout(ASK, read).await.ok())
}

/// Whether a read of `LockedHint` counts as locked: `None` when it did not come in time. A
/// failed or late read counts as locked and is logged at warn.
fn counted(read: Option<zbus::Result<bool>>) -> bool {
    match read {
        Some(Ok(hint)) => hint,
        Some(Err(error)) => {
            tracing::warn!(%error, "cannot read the session's LockedHint; counted as locked");
            true
        }
        None => {
            tracing::warn!("the session's LockedHint did not come in time; counted as locked");
            true
        }
    }
}

struct Switcher {
    calls: Sender<Call>,
    /// The system bus, for the lock state, connected at the first call; a connection that
    /// fails is tried again at the next call, which meanwhile fails closed.
    system: OnceCell<Connection>,
    /// `Err` with the globals the compositor does not grant.
    grant: Result<(), String>,
    /// The queue was full at the last call: the drop was logged.
    full: AtomicBool,
}

#[interface(name = "os.athanor.Switcher1")]
impl Switcher {
    // `&self`: the lock state's round trips do not hold the interface, so a call never waits
    // behind another one's read.
    async fn next(&self) -> fdo::Result<()> {
        let locked = locked(self.system().await).await;
        self.call(Call::Next, locked)
    }

    async fn previous(&self) -> fdo::Result<()> {
        let locked = locked(self.system().await).await;
        self.call(Call::Previous, locked)
    }
}

impl Switcher {
    async fn system(&self) -> Option<&Connection> {
        match self.system.get_or_try_init(Connection::system).await {
            Ok(system) => Some(system),
            Err(error) => {
                tracing::warn!(%error, "no system bus; it is tried again at the next call");
                None
            }
        }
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
/// (`zbus::Error::NameTaken`). The connection must live as long as the service.
pub async fn serve(calls: Sender<Call>, grant: Result<(), String>) -> zbus::Result<Connection> {
    let switcher = Switcher {
        calls,
        system: OnceCell::new(),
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
        let (calls, rx) = tokio::sync::mpsc::channel(capacity);
        (
            Switcher {
                calls,
                system: OnceCell::new(),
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
        assert!(s.call(Call::Previous, false).is_ok(), "dropped, not refused");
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
    async fn without_the_system_bus_the_session_counts_as_locked() {
        assert!(locked(None).await);
    }
}
