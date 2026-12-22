//! The session of this process, found through logind (doc_lock_and_prompts.md, LP2): the lock
//! and the polkit agent find it the same way, with this one copy. It is also the one owner of
//! logind's `Session` proxy and of the session's `LockedHint` for every other reader: each
//! finds the session the lock sets the hint on, the user's `Display`, by [`display`].

use std::collections::HashMap;
use std::fmt;

use zbus::proxy::CacheProperties;
use zbus::{Connection, OwnedObjectPath, OwnedVariant};

/// The interface of a logind session.
pub const SESSION: &str = "org.freedesktop.login1.Session";

#[zbus::proxy(
    interface = "org.freedesktop.login1.User",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1/user/self"
)]
trait User {
    #[zbus(property)]
    fn display(&self) -> zbus::Result<(String, OwnedObjectPath)>;
}

/// A logind session, `org.freedesktop.login1.Session`: the properties its readers use, and the
/// lock's `SetLockedHint`.
#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
pub trait Session {
    /// `Type`: `wayland`, `x11`, `tty` and others.
    #[zbus(property, name = "Type")]
    fn kind(&self) -> zbus::Result<String>;
    /// `User`: the uid and the object path of the session's owner.
    #[zbus(property)]
    fn user(&self) -> zbus::Result<(u32, OwnedObjectPath)>;
    /// `Id`: the session's id, as polkit's `unix-session` subject names it.
    #[zbus(property)]
    fn id(&self) -> zbus::Result<String>;
    /// `LockedHint`: whether the session's locker says it is locked.
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
    /// `SetLockedHint`: the lock sets the hint when it locks and unlocks (LP3).
    fn set_locked_hint(&self, locked: bool) -> zbus::Result<()>;
}

/// The proxy of the session at `path` on `query`, uncached: each read asks logind.
pub async fn session(
    query: &Connection,
    path: OwnedObjectPath,
) -> zbus::Result<SessionProxy<'static>> {
    SessionProxy::builder(query)
        .path(path)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// The id and the path of the user's display session, `None` when the user has none. It is the
/// session the lock sets `LockedHint` on ([`our_session`]), so a reader of the hint reads the
/// session its writer writes; logind's `session/auto` alias names the caller's own session
/// first, which a user unit outside the session does not have. The id is what the manager's
/// `LockSession` takes.
pub async fn display(query: &Connection) -> zbus::Result<Option<(String, OwnedObjectPath)>> {
    let user = UserProxy::builder(query)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let (id, path) = user.display().await?;
    Ok((!id.is_empty()).then_some((id, path)))
}

/// The path of the user's display session ([`display`]), `None` when the user has none.
pub async fn display_session(query: &Connection) -> zbus::Result<Option<OwnedObjectPath>> {
    Ok(display(query).await?.map(|(_, path)| path))
}

/// The `LockedHint` of the session at `path`, read now.
pub async fn locked_hint(query: &Connection, path: OwnedObjectPath) -> zbus::Result<bool> {
    session(query, path).await?.locked_hint().await
}

/// Whether a read of `LockedHint` counts as locked: `None` when it did not come in time. A
/// failed or late read counts as locked and is logged at warn (doc_lock_and_prompts.md D41).
pub fn counted(read: Option<zbus::Result<bool>>) -> bool {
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

/// `LockedHint` in a session's `PropertiesChanged` signal, if the signal carries it. A body
/// that does not decode is logged at warn.
pub fn locked_change(message: &zbus::Message) -> Option<bool> {
    let (interface, changed, _): (String, HashMap<String, OwnedVariant>, Vec<String>) =
        match message.body().deserialize() {
            Ok(body) => body,
            Err(error) => {
                tracing::warn!(%error, "unreadable PropertiesChanged from logind");
                return None;
            }
        };
    if interface != SESSION {
        return None;
    }
    bool::try_from(changed.get("LockedHint")?).ok()
}

/// Why the user's `Display` session is not this process's; its `Display` is the line to log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The user has no display session.
    NoDisplay,
    /// The session is not a Wayland session of this process's uid.
    NotOurs {
        id: String,
        kind: String,
        owner: u32,
        uid: u32,
    },
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refused::NoDisplay => write!(f, "the user has no display session"),
            Refused::NotOurs {
                id,
                kind,
                owner,
                uid,
            } => write!(
                f,
                "session {id} is of type {kind:?} and uid {owner}, not a Wayland session of uid {uid}"
            ),
        }
    }
}

/// The session of `Display`, if it is a Wayland session of this process's uid (LP2).
pub async fn our_session(query: &Connection) -> zbus::Result<Result<OwnedObjectPath, Refused>> {
    let Some((id, path)) = display(query).await? else {
        return Ok(Err(Refused::NoDisplay));
    };
    let session = SessionProxy::builder(query)
        .path(path.clone())
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let kind = session.kind().await?;
    let (owner, _) = session.user().await?;
    // The uid the bus took from the socket: `/proc/self` belongs to root once the process is
    // not dumpable, as the lock makes itself once Sal has connected, while this thread runs.
    let me = query
        .unique_name()
        .ok_or_else(|| zbus::Error::Failure("the connection has no unique name".into()))?;
    let uid = zbus::fdo::DBusProxy::new(query)
        .await?
        .get_connection_unix_user(me.as_ref().into())
        .await?;
    if kind != "wayland" || owner != uid {
        return Ok(Err(Refused::NotOurs {
            id,
            kind,
            owner,
            uid,
        }));
    }
    Ok(Ok(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::{env, fs, process};

    const SESSION: &str = "/org/freedesktop/login1/session/c1";

    /// A private `dbus-daemon`, stopped and its directory removed on drop.
    struct Bus {
        daemon: Child,
        address: String,
        dir: PathBuf,
    }

    impl Bus {
        fn start() -> Bus {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let dir = env::temp_dir().join(format!(
                "athanor-unit-logind-{}-{}",
                process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("mkdir");
            // A configuration of its own: `--session` reads the host's, which on a system
            // running dbus-broker has no <listen> element.
            let config = dir.join("bus.conf");
            fs::write(
                &config,
                format!(
                    "<busconfig><type>session</type><listen>unix:path={}</listen>\
                     <policy context=\"default\"><allow send_destination=\"*\"/>\
                     <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
                    dir.join("bus").display()
                ),
            )
            .expect("bus.conf");
            let mut daemon = Command::new("dbus-daemon")
                .args(["--nofork", "--nopidfile", "--print-address"])
                .arg(format!("--config-file={}", config.display()))
                .stdout(Stdio::piped())
                .spawn()
                .expect("dbus-daemon on PATH");
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().expect("stdout"))
                .read_line(&mut address)
                .expect("address");
            Bus {
                daemon,
                address: address.trim().to_owned(),
                dir,
            }
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct FakeUser {
        display: (String, OwnedObjectPath),
    }

    #[zbus::interface(name = "org.freedesktop.login1.User")]
    impl FakeUser {
        #[zbus(property)]
        fn display(&self) -> (String, OwnedObjectPath) {
            self.display.clone()
        }
    }

    struct FakeSession {
        kind: String,
        uid: u32,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        #[zbus(property, name = "Type")]
        fn kind(&self) -> String {
            self.kind.clone()
        }

        #[zbus(property)]
        fn user(&self) -> (u32, OwnedObjectPath) {
            (
                self.uid,
                OwnedObjectPath::try_from("/org/freedesktop/login1/user/_1").expect("path"),
            )
        }
    }

    /// `our_session`'s answer and the test's uid, with a fake logind that names session `id`
    /// of type `kind` as the user's `Display`, owned by the test's uid plus `uid_offset`.
    fn ask(id: &str, kind: &str, uid_offset: u32) -> (Result<OwnedObjectPath, Refused>, u32) {
        let bus = Bus::start();
        zbus::block_on(async {
            let logind = zbus::connection::Builder::address(bus.address.as_str())
                .build()
                .await
                .expect("fake logind's connection");
            let query = zbus::connection::Builder::address(bus.address.as_str())
                .build()
                .await
                .expect("query connection");
            let me = query.unique_name().expect("unique name").clone();
            let uid = zbus::fdo::DBusProxy::new(&query)
                .await
                .expect("bus proxy")
                .get_connection_unix_user(me.as_ref().into())
                .await
                .expect("own uid");
            let server = logind.object_server();
            let path = if id.is_empty() { "/" } else { SESSION };
            server
                .at(
                    "/org/freedesktop/login1/user/self",
                    FakeUser {
                        display: (
                            id.to_owned(),
                            OwnedObjectPath::try_from(path).expect("path"),
                        ),
                    },
                )
                .await
                .expect("user");
            server
                .at(
                    SESSION,
                    FakeSession {
                        kind: kind.to_owned(),
                        uid: uid.wrapping_add(uid_offset),
                    },
                )
                .await
                .expect("session");
            logind
                .request_name("org.freedesktop.login1")
                .await
                .expect("name");
            let answer = our_session(&query).await.expect("logind answered");
            (answer, uid)
        })
    }

    #[test]
    fn a_wayland_session_of_this_uid_is_ours() {
        let (answer, _) = ask("c1", "wayland", 0);
        assert_eq!(
            answer,
            Ok(OwnedObjectPath::try_from(SESSION).expect("path"))
        );
    }

    #[test]
    fn a_user_with_no_display_session_is_refused() {
        let (answer, _) = ask("", "wayland", 0);
        assert_eq!(answer, Err(Refused::NoDisplay));
        assert_eq!(
            Refused::NoDisplay.to_string(),
            "the user has no display session"
        );
    }

    #[test]
    fn a_session_that_is_not_wayland_is_refused() {
        let (answer, uid) = ask("c1", "x11", 0);
        let refused = Refused::NotOurs {
            id: "c1".into(),
            kind: "x11".into(),
            owner: uid,
            uid,
        };
        assert_eq!(answer, Err(refused.clone()));
        assert_eq!(
            refused.to_string(),
            format!(
                "session c1 is of type \"x11\" and uid {uid}, not a Wayland session of uid {uid}"
            )
        );
    }

    #[test]
    fn a_session_of_another_uid_is_refused() {
        let (answer, uid) = ask("c1", "wayland", 1);
        assert_eq!(
            answer,
            Err(Refused::NotOurs {
                id: "c1".into(),
                kind: "wayland".into(),
                owner: uid.wrapping_add(1),
                uid,
            })
        );
    }

    struct FakeLocked(bool);

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeLocked {
        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.0
        }
    }

    /// `display`, and `locked_hint` of `display_session`, against a fake logind whose user's
    /// `Display` is `id` at [`SESSION`], with `LockedHint` `locked`.
    fn read(id: &str, locked: bool) -> (Option<(String, OwnedObjectPath)>, Option<bool>) {
        let bus = Bus::start();
        zbus::block_on(async {
            let logind = zbus::connection::Builder::address(bus.address.as_str())
                .build()
                .await
                .expect("fake logind's connection");
            let query = zbus::connection::Builder::address(bus.address.as_str())
                .build()
                .await
                .expect("query connection");
            let server = logind.object_server();
            let user = FakeUser {
                display: (
                    id.to_owned(),
                    OwnedObjectPath::try_from(SESSION).expect("path"),
                ),
            };
            server
                .at("/org/freedesktop/login1/user/self", user)
                .await
                .expect("user");
            server
                .at(SESSION, FakeLocked(locked))
                .await
                .expect("session");
            logind
                .request_name("org.freedesktop.login1")
                .await
                .expect("name");
            let found = display(&query).await.expect("logind answered");
            let path = display_session(&query).await.expect("logind answered");
            let hint = match path {
                Some(path) => Some(locked_hint(&query, path).await.expect("hint")),
                None => None,
            };
            (found, hint)
        })
    }

    /// #2149: the id is what athanor-idle hands to the manager's `LockSession`.
    #[test]
    fn display_returns_the_id_and_the_path() {
        let session = OwnedObjectPath::try_from(SESSION).expect("path");
        assert_eq!(read("c1", true).0, Some(("c1".to_owned(), session)));
        assert_eq!(read("", true).0, None);
    }

    #[test]
    fn the_display_session_s_locked_hint_is_read_and_no_display_is_none() {
        assert_eq!(read("c1", true).1, Some(true));
        assert_eq!(read("c1", false).1, Some(false));
        assert_eq!(read("", true).1, None);
    }

    #[test]
    fn a_failed_or_late_read_counts_as_locked() {
        assert!(counted(Some(Err(zbus::Error::Failure("no logind".into())))));
        assert!(counted(None), "late");
        assert!(counted(Some(Ok(true))));
        assert!(!counted(Some(Ok(false))));
    }

    #[test]
    fn only_a_session_s_locked_hint_is_a_change() {
        let changed = |interface: &str, name: &str, value: bool| {
            let body: (&str, HashMap<&str, zbus::Variant<'_>>, Vec<&str>) =
                (interface, HashMap::from([(name, value.into())]), Vec::new());
            zbus::Message::signal(
                SESSION,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
            )
            .build(&body)
            .expect("message")
        };
        assert_eq!(
            locked_change(&changed(super::SESSION, "LockedHint", true)),
            Some(true)
        );
        assert_eq!(
            locked_change(&changed(super::SESSION, "LockedHint", false)),
            Some(false)
        );
        assert_eq!(
            locked_change(&changed(super::SESSION, "Active", true)),
            None
        );
        assert_eq!(
            locked_change(&changed("org.freedesktop.login1.User", "LockedHint", true)),
            None
        );
    }
}
