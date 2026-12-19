//! `os.athanor.Overview1` at `/os/athanor/Overview1` (doc_overview.md OV2): `Show()`, `Hide()`,
//! `Toggle()` and `ShowApplication(s app_id)`, returning nothing. `Hide()` is the three-finger
//! swipe down's (OV33), and leaves a hidden overview as it is. Any peer of the session bus may call; a
//! call can only show or hide the overview on the user's own screen (OV16). A method reads the
//! session's lock state on the system bus and awaits no reply on the connection that serves it
//! (#1035). Each call is answered in the order it came:
//!
//! - without the compositor's grant, with `Failed`, naming the globals it lacks (failure
//!   behaviour of section 2, as the switcher's);
//! - while the session is locked, or when its lock state cannot be read within two seconds,
//!   with `AccessDenied`, and one line at info (OV10; every method, as the switcher refuses its
//!   calls);
//! - `ShowApplication` with an app id that is no desktop id, with `InvalidArgs`;
//! - otherwise with success, once the call is handed to the surfaces on the main thread. A
//!   call that finds the queue full is dropped and logged once until it drains; one that finds
//!   the surfaces stopped is answered `Failed`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;

use tokio::sync::mpsc::{error::TrySendError, Sender};
use tokio::sync::{Mutex, OnceCell};
use zbus::proxy::CacheProperties;
use zbus::{connection, fdo, interface, Connection, OwnedObjectPath};

/// The overview's bus name.
pub const NAME: &str = "os.athanor.Overview1";
/// The overview's object path.
pub const PATH: &str = "/os/athanor/Overview1";

/// How long the read of the lock state may take.
const ASK: Duration = Duration::from_secs(2);

/// The calls queued for the surfaces at most: past it, while the main thread is behind, a call
/// is dropped.
pub const CALLS: usize = 16;

/// A call of `os.athanor.Overview1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// `Show()`.
    Show,
    /// `Hide()`.
    Hide,
    /// `Toggle()`.
    Toggle,
    /// `ShowApplication(app_id)`.
    ShowApplication(String),
}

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

/// The `LockedHint` of the user's display session, as athanor-switcher reads it, on a
/// system-bus connection that serves nothing, connected at the first read. A connection that
/// fails, or that a timeout drops while it is made, leaves `system` empty, and the next read
/// connects again.
async fn hint(system: &OnceCell<Connection>) -> zbus::Result<bool> {
    let system = system.get_or_try_init(Connection::system).await?;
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

/// Whether `app_id` is a desktop id without its suffix, by the rule of every boundary that takes
/// one from outside (`athanor_layout::favorites::is_desktop_id_stem`).
pub fn valid_app_id(app_id: &str) -> bool {
    athanor_layout::favorites::is_desktop_id_stem(app_id)
}

struct Overview {
    /// To the surfaces, on the main thread.
    calls: Sender<Call>,
    /// The queue was full at the last call: the drop was logged.
    full: AtomicBool,
    /// The system bus, for the lock state ([`hint`]).
    system: OnceCell<Connection>,
    /// Held by a call from its arrival until it is answered: Tokio's mutex is fair, so calls are
    /// answered in the order they came, whatever each read of the lock state takes.
    turn: Mutex<()>,
    /// `Err` with the globals the compositor does not grant.
    grant: Result<(), String>,
}

#[interface(name = "os.athanor.Overview1")]
impl Overview {
    // `&self`: the interface is not held across the lock state's round trips.
    async fn show(&self) -> fdo::Result<()> {
        self.ordered(Call::Show, self.locked()).await
    }

    async fn hide(&self) -> fdo::Result<()> {
        self.ordered(Call::Hide, self.locked()).await
    }

    async fn toggle(&self) -> fdo::Result<()> {
        self.ordered(Call::Toggle, self.locked()).await
    }

    async fn show_application(&self, app_id: String) -> fdo::Result<()> {
        self.ordered(Call::ShowApplication(app_id), self.locked())
            .await
    }
}

impl Overview {
    /// Whether the session counts as locked: one two-second bound over the connection and the
    /// read; a read that fails or does not come in time counts as locked, since the overview
    /// shows window titles and thumbnails ([`counted`]).
    async fn locked(&self) -> bool {
        counted(tokio::time::timeout(ASK, hint(&self.system)).await.ok())
    }

    /// Answers `call` in its turn, once `locked` is read.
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
                "the compositor does not grant the overview {missing}"
            )));
        }
        if locked {
            tracing::info!(?call, "the session is locked; the call is refused");
            return Err(fdo::Error::AccessDenied("the session is locked".into()));
        }
        if let Call::ShowApplication(app_id) = &call {
            if !valid_app_id(app_id) {
                return Err(fdo::Error::InvalidArgs(
                    "the app id is not a desktop id".into(),
                ));
            }
        }
        match self.calls.try_send(call) {
            Ok(()) => self.full.store(false, Ordering::Relaxed),
            Err(TrySendError::Full(_)) => {
                if !self.full.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        limit = CALLS,
                        "the overview is behind; calls are dropped until it catches up"
                    );
                }
            }
            Err(TrySendError::Closed(call)) => {
                tracing::error!(?call, "the overview's surfaces stopped; the call is lost");
                return Err(fdo::Error::Failed("the overview stopped".into()));
            }
        }
        Ok(())
    }
}

/// What the watch of the session's `LockedHint` tells the surfaces (OV10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    /// `LockedHint` turned true: the overview hides and drops every thumbnail.
    Locked,
    /// `LockedHint` turned false: the overview may open again.
    Unlocked,
    /// The watch cannot be kept: from then on no thumbnail outlives the opening it was taken
    /// in, so that none can outlive a lock the overview did not see.
    Unwatched,
}

impl Lock {
    /// What a new value of `LockedHint` tells the surfaces.
    pub fn from_hint(locked: bool) -> Lock {
        if locked {
            Lock::Locked
        } else {
            Lock::Unlocked
        }
    }
}

/// Watches the `LockedHint` of the user's display session on a system-bus connection of its
/// own, and sends [`Lock::Locked`] or [`Lock::Unlocked`] each time it changes. A watch that
/// cannot be set up, or that ends, is logged and sends [`Lock::Unwatched`].
pub async fn watch_lock(locks: Sender<Lock>) {
    let watched = async {
        let system = Connection::system().await?;
        let user = UserProxy::builder(&system)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let (id, path) = user.display().await?;
        if id.is_empty() {
            return Err(zbus::Error::Failure(
                "the user has no display session".into(),
            ));
        }
        let session = SessionProxy::builder(&system).path(path).build().await?;
        let changes = session
            .receive_locked_hint_changed()
            .await
            .then(|change| async move { change.get().await });
        let now = session.locked_hint().await?;
        forward(now, changes, &locks).await
    };
    if let Err(error) = watched.await {
        tracing::warn!(%error, "the session's LockedHint is not watched; every hide drops the thumbnails, and only each call's own read refuses while locked");
        if locks.send(Lock::Unwatched).await.is_err() {
            tracing::debug!("the surfaces stopped before the lock's watch failed");
        }
    }
}

/// Sends what `LockedHint` means now, then at each of its `changes`, until the surfaces stop
/// (`Ok`) or the changes end or fail (`Err`).
async fn forward(
    now: bool,
    changes: impl futures_util::Stream<Item = zbus::Result<bool>>,
    locks: &Sender<Lock>,
) -> zbus::Result<()> {
    let mut hints =
        std::pin::pin!(futures_util::stream::once(async move { Ok(now) }).chain(changes));
    while let Some(hint) = hints.next().await {
        if locks.send(Lock::from_hint(hint?)).await.is_err() {
            // The surfaces stopped, and the process ends with them.
            return Ok(());
        }
    }
    Err(zbus::Error::Failure("the watch of LockedHint ended".into()))
}

/// Serves `os.athanor.Overview1` and takes its name, which a second instance cannot
/// (`zbus::Error::NameTaken`). The connection must live as long as the service.
pub async fn serve(calls: Sender<Call>, grant: Result<(), String>) -> zbus::Result<Connection> {
    let overview = Overview {
        calls,
        full: AtomicBool::new(false),
        system: OnceCell::new(),
        turn: Mutex::new(()),
        grant,
    };
    // zbus asks by default to replace an owner and to be replaceable: a second overview would
    // take the name from the first. With only DoNotQueue left, a taken name fails the build.
    connection::Builder::session()
        .serve_at(PATH, overview)
        .name(NAME)
        .replace_existing_names(false)
        .allow_name_replacements(false)
        .build()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overview(grant: Result<(), String>) -> Overview {
        queued(CALLS, grant).0
    }

    #[tokio::test]
    async fn the_watch_sends_the_lock_state_it_starts_in_before_any_change() {
        for (now, first) in [(true, Lock::Locked), (false, Lock::Unlocked)] {
            let (locks, mut received) = tokio::sync::mpsc::channel(4);
            let changes = futures_util::stream::iter([Ok(!now)]);
            assert!(
                forward(now, changes, &locks).await.is_err(),
                "the changes ended"
            );
            assert_eq!(received.recv().await, Some(first), "{now}");
            assert_eq!(received.recv().await, Some(Lock::from_hint(!now)));
        }
    }

    #[test]
    fn the_hint_turning_false_unlocks() {
        assert_eq!(Lock::from_hint(true), Lock::Locked);
        assert_eq!(Lock::from_hint(false), Lock::Unlocked);
    }

    fn queued(
        capacity: usize,
        grant: Result<(), String>,
    ) -> (Overview, tokio::sync::mpsc::Receiver<Call>) {
        let (calls, rx) = tokio::sync::mpsc::channel(capacity);
        (
            Overview {
                calls,
                full: AtomicBool::new(false),
                system: OnceCell::new(),
                turn: Mutex::new(()),
                grant,
            },
            rx,
        )
    }

    fn every_call() -> [Call; 4] {
        [
            Call::Show,
            Call::Hide,
            Call::Toggle,
            Call::ShowApplication("org.example.App".into()),
        ]
    }

    #[tokio::test]
    async fn calls_are_answered_in_the_order_they_came() {
        let (o, mut rx) = queued(CALLS, Ok(()));
        let answered = std::sync::Mutex::new(Vec::new());
        let slow = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            false
        };
        let first = async {
            let answer = o.ordered(Call::Show, slow).await;
            answered.lock().expect("lock").push(Call::Show);
            answer
        };
        let second = async {
            let answer = o.ordered(Call::Toggle, async { false }).await;
            answered.lock().expect("lock").push(Call::Toggle);
            answer
        };
        let (first, second) = tokio::join!(first, second);
        assert!(first.is_ok() && second.is_ok());
        assert_eq!(
            *answered.lock().expect("lock"),
            [Call::Show, Call::Toggle],
            "the slower read came first"
        );
        assert_eq!(
            rx.try_recv(),
            Ok(Call::Show),
            "and reached the surfaces first"
        );
        assert_eq!(rx.try_recv(), Ok(Call::Toggle));
    }

    #[test]
    fn without_the_grant_every_call_is_an_error_naming_the_global() {
        let o = overview(Err("athanor_workspace_manager_v1".into()));
        for call in every_call() {
            let Err(fdo::Error::Failed(text)) = o.call(call.clone(), false) else {
                panic!("{call:?} is not refused as ungranted");
            };
            assert!(text.contains("athanor_workspace_manager_v1"));
        }
    }

    #[test]
    fn while_the_session_is_locked_every_call_is_refused() {
        let (o, _surfaces) = queued(CALLS, Ok(()));
        for call in every_call() {
            assert!(
                matches!(o.call(call.clone(), true), Err(fdo::Error::AccessDenied(_))),
                "{call:?}"
            );
            assert!(
                o.call(call.clone(), false).is_ok(),
                "{call:?} unlocked again"
            );
        }
    }

    #[test]
    fn a_failed_or_late_read_of_the_lock_state_counts_as_locked() {
        assert!(counted(Some(Err(zbus::Error::Failure("no logind".into())))));
        assert!(counted(None), "late");
        assert!(counted(Some(Ok(true))));
        assert!(!counted(Some(Ok(false))));
    }

    #[tokio::test]
    async fn a_lock_read_that_never_comes_is_bounded() {
        let o = overview(Ok(()));
        let never = async {
            counted(
                tokio::time::timeout(Duration::from_millis(50), std::future::pending())
                    .await
                    .ok(),
            )
        };
        assert!(matches!(
            o.ordered(Call::Show, never).await,
            Err(fdo::Error::AccessDenied(_))
        ));
        assert_eq!(ASK, Duration::from_secs(2));
    }

    #[test]
    fn show_application_refuses_a_malformed_app_id() {
        let o = overview(Ok(()));
        for bad in [
            String::new(),
            "a".repeat(256),
            "org.example\u{7}App".into(),
            "org/example".into(),
            "org..example".into(),
            "../app".into(),
            ".".into(),
            "..".into(),
            ".hidden".into(),
            "org example".into(),
            "caf\u{e9}".into(),
        ] {
            assert!(
                matches!(
                    o.call(Call::ShowApplication(bad.clone()), false),
                    Err(fdo::Error::InvalidArgs(_))
                ),
                "{bad:?}"
            );
        }
        assert!(valid_app_id(&"a".repeat(255)));
        assert!(valid_app_id("org.gnome.Nautilus"));
    }

    #[test]
    fn an_accepted_call_opens_the_surfaces() {
        let (o, mut rx) = queued(1, Ok(()));
        for call in every_call() {
            assert!(o.call(call.clone(), false).is_ok(), "{call:?}");
            assert_eq!(rx.try_recv(), Ok(call), "handed to the surfaces");
        }
        assert!(o.call(Call::Show, false).is_ok());
        assert!(
            o.call(Call::Toggle, false).is_ok(),
            "a full queue drops the call"
        );
        assert_eq!(rx.try_recv(), Ok(Call::Show));
        assert!(rx.try_recv().is_err(), "the dropped call never comes");
        drop(rx);
        assert!(
            matches!(o.call(Call::Show, false), Err(fdo::Error::Failed(_))),
            "the surfaces stopped"
        );
    }
}
