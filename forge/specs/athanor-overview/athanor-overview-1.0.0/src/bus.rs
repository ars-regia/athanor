//! `os.athanor.Overview1` at `/os/athanor/Overview1` (doc_overview.md OV2): `Show()`, `Toggle()`
//! and `ShowApplication(s app_id)`, returning nothing. Any peer of the session bus may call; a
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
//! - otherwise with `NotSupported`: the surfaces come with the next step of #1587, and until
//!   then a call that would show nothing never answers as if it had.

use std::time::Duration;

use tokio::sync::{Mutex, OnceCell};
use zbus::proxy::CacheProperties;
use zbus::{connection, fdo, interface, Connection, OwnedObjectPath};

/// The overview's bus name.
pub const NAME: &str = "os.athanor.Overview1";
/// The overview's object path.
pub const PATH: &str = "/os/athanor/Overview1";

/// How long the read of the lock state may take.
const ASK: Duration = Duration::from_secs(2);

/// A call of `os.athanor.Overview1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Call {
    /// `Show()`.
    Show,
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
        self.call(&call, locked)
    }

    fn call(&self, call: &Call, locked: bool) -> fdo::Result<()> {
        if let Err(missing) = &self.grant {
            return Err(fdo::Error::Failed(format!(
                "the compositor does not grant the overview {missing}"
            )));
        }
        if locked {
            tracing::info!(?call, "the session is locked; the call is refused");
            return Err(fdo::Error::AccessDenied("the session is locked".into()));
        }
        if let Call::ShowApplication(app_id) = call {
            if !valid_app_id(app_id) {
                return Err(fdo::Error::InvalidArgs(
                    "the app id is not a desktop id".into(),
                ));
            }
        }
        Err(fdo::Error::NotSupported(
            "the overview's surfaces are not built yet".into(),
        ))
    }
}

/// Serves `os.athanor.Overview1` and takes its name, which a second instance cannot
/// (`zbus::Error::NameTaken`). The connection must live as long as the service.
pub async fn serve(grant: Result<(), String>) -> zbus::Result<Connection> {
    let overview = Overview {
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
        Overview {
            system: OnceCell::new(),
            turn: Mutex::new(()),
            grant,
        }
    }

    fn every_call() -> [Call; 3] {
        [
            Call::Show,
            Call::Toggle,
            Call::ShowApplication("org.example.App".into()),
        ]
    }

    #[tokio::test]
    async fn calls_are_answered_in_the_order_they_came() {
        let o = overview(Ok(()));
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
        assert!(matches!(first, Err(fdo::Error::NotSupported(_))));
        assert!(matches!(second, Err(fdo::Error::NotSupported(_))));
        assert_eq!(
            *answered.lock().expect("lock"),
            [Call::Show, Call::Toggle],
            "the slower read came first"
        );
    }

    #[test]
    fn without_the_grant_every_call_is_an_error_naming_the_global() {
        let o = overview(Err("athanor_workspace_manager_v1".into()));
        for call in every_call() {
            let Err(fdo::Error::Failed(text)) = o.call(&call, false) else {
                panic!("{call:?} is not refused as ungranted");
            };
            assert!(text.contains("athanor_workspace_manager_v1"));
        }
    }

    #[test]
    fn while_the_session_is_locked_every_call_is_refused() {
        let o = overview(Ok(()));
        for call in every_call() {
            assert!(
                matches!(o.call(&call, true), Err(fdo::Error::AccessDenied(_))),
                "{call:?}"
            );
            assert!(
                matches!(o.call(&call, false), Err(fdo::Error::NotSupported(_))),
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
                    o.call(&Call::ShowApplication(bad.clone()), false),
                    Err(fdo::Error::InvalidArgs(_))
                ),
                "{bad:?}"
            );
        }
        assert!(valid_app_id(&"a".repeat(255)));
        assert!(valid_app_id("org.gnome.Nautilus"));
    }

    #[test]
    fn an_accepted_call_answers_not_supported_until_the_surfaces_land() {
        let o = overview(Ok(()));
        for call in every_call() {
            let Err(fdo::Error::NotSupported(text)) = o.call(&call, false) else {
                panic!("{call:?} is not answered NotSupported");
            };
            assert!(text.contains("not built"));
        }
    }
}
