//! Who sent a notification (doc_notification_center.md NC4): the unit the verified user's
//! systemd names for the sender's pidfd (`athanor_unit::bus_caller::verified_unit`), never read
//! under `/proc`. An application unit of the desktop-environment convention proves its id
//! (`athanor_unit::app_id`); `athanor-sessiond.service` running its own executable proves the group
//! "System"; anything else is unproven, and so is a sender whose lookup fails or times out.

use std::collections::HashMap;

use athanor_unit::app_id;
use athanor_unit::bus_caller::{self, Questions, Service};

use crate::rules::{AppId, Group};

/// The members of the group "System": today only the session daemon, unit and executable
/// both checked (NC4, LP13).
pub const SESSIOND: Service<'static> = Service {
    unit: "athanor-sessiond.service",
    exec: "/usr/bin/athanor-sessiond",
};

/// The most senders [`Known`] keeps before it starts again empty.
pub const KNOWN: usize = 512;

/// A sender's identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Identity {
    /// Not proven: "Other applications", named by its `app_name`.
    Unproven,
    /// A proven application id, one that names a rule file.
    App(AppId),
    /// The group "System".
    System,
}

impl Identity {
    /// The group whose rule applies.
    #[must_use]
    pub fn group(&self) -> Group {
        match self {
            Identity::Unproven => Group::Other,
            Identity::App(id) => Group::App(id.clone()),
            Identity::System => Group::System,
        }
    }

    /// Whether a privilege of its rule (`bypass_dnd`) applies.
    #[must_use]
    pub fn proven(&self) -> bool {
        !matches!(self, Identity::Unproven)
    }
}

/// `peer`'s identity, asked of the bus and systemd through `questions`, which the caller bounds.
///
/// # Errors
///
/// When the bus or systemd fails to answer, the manager is not vouched for, a pidfd ended, or a
/// unit named `athanor-sessiond.service` is not the session daemon of the image: the sender is
/// then unproven for this notification, and the answer is not kept.
pub async fn identify(questions: &impl Questions, peer: &str) -> Result<Identity, String> {
    let unit = bus_caller::verified_unit(questions, peer).await?;
    if unit == SESSIOND.unit {
        bus_caller::admit(questions, peer, SESSIOND).await?;
        return Ok(Identity::System);
    }
    Ok(app_id::from_unit(&unit)
        .and_then(|id| AppId::parse(&id))
        .map_or(Identity::Unproven, Identity::App))
}

/// The identities answered so far, by the sender's unique bus name, each kept until that name
/// leaves the bus ([`Known::forget`]).
///
/// shortcut: a lookup that ends after its name left is kept for a name that never returns, so
/// past [`KNOWN`] entries the map starts again empty; a name map with an age would keep the live
/// senders, if the lookups that re-fill it are ever seen to cost.
#[derive(Debug, Default)]
pub struct Known(HashMap<String, Identity>);

impl Known {
    /// The identity kept for `peer`.
    #[must_use]
    pub fn get(&self, peer: &str) -> Option<Identity> {
        self.0.get(peer).cloned()
    }

    /// Keeps `identity` for `peer`.
    pub fn keep(&mut self, peer: &str, identity: Identity) {
        if self.0.len() >= KNOWN {
            self.0.clear();
        }
        self.0.insert(peer.to_owned(), identity);
    }

    /// Forgets `peer`, whose name left the bus.
    pub fn forget(&mut self, peer: &str) {
        self.0.remove(peer);
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::os::fd::{BorrowedFd, OwnedFd};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use athanor_unit::bus_caller::{Credentials, Manager, Unit};
    use zbus::OwnedObjectPath;

    use super::*;

    const PEER: &str = ":1.7";
    const MANAGER: &str = ":1.2";
    const PID: u32 = 4242;
    const MANAGER_PID: u32 = 1717;

    /// A bus and two systemds that place the peer in `unit`, run by `exec`; a pipe stands for
    /// each pidfd, alive while its write end is open.
    struct Fake {
        unit: &'static str,
        exec: &'static str,
        /// The read and write ends of the peer's pipe and of the manager's.
        pipes: [(OwnedFd, Option<OwnedFd>); 2],
    }

    impl Fake {
        fn new(unit: &'static str, exec: &'static str) -> Fake {
            let pipe = || {
                let (reader, writer) = nix::unistd::pipe().expect("pipe");
                (reader, Some(writer))
            };
            Fake {
                unit,
                exec,
                pipes: [pipe(), pipe()],
            }
        }

        fn path() -> Result<OwnedObjectPath, String> {
            OwnedObjectPath::try_from("/x").map_err(|e| e.to_string())
        }
    }

    impl Questions for Fake {
        async fn user_manager(&self) -> Result<String, String> {
            Ok(MANAGER.into())
        }

        async fn credentials(&self, peer: &str) -> Result<Credentials, String> {
            let (pid, pipe) = match peer {
                PEER => (PID, &self.pipes[0].0),
                _ => (MANAGER_PID, &self.pipes[1].0),
            };
            Ok(Credentials {
                uid: Some(nix::unistd::getuid().as_raw()),
                pid: Some(pid),
                pidfd: Some(pipe.try_clone().map_err(|e| e.to_string())?),
            })
        }

        async fn unit_by_pidfd(
            &self,
            manager: Manager<'_>,
            _pidfd: BorrowedFd<'_>,
        ) -> Result<(OwnedObjectPath, String), String> {
            let unit = match manager {
                Manager::System => format!("user@{}.service", nix::unistd::getuid().as_raw()),
                Manager::User(_) => self.unit.into(),
            };
            Ok((Fake::path()?, unit))
        }

        async fn main_pid(&self, _: Manager<'_>, _: &OwnedObjectPath) -> Result<u32, String> {
            Ok(MANAGER_PID)
        }

        async fn unit(&self, _: Manager<'_>, _: &OwnedObjectPath) -> Result<Unit, String> {
            Ok(Unit {
                main_pid: PID,
                exec_start: vec![self.exec.into()],
                fragment_path: format!("/usr/lib/systemd/user/{}", self.unit),
                drop_in_paths: Vec::new(),
            })
        }
    }

    fn now<T>(future: impl Future<Output = T>) -> T {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("the fake never waits"),
        }
    }

    #[test]
    fn an_application_unit_proves_its_id() {
        let fake = Fake::new("app-flatpak-org.example.App-1234.scope", "/usr/bin/x");
        assert_eq!(
            now(identify(&fake, PEER)),
            Ok(Identity::App(AppId::parse("org.example.App").expect("id")))
        );
        let other = Fake::new("athanor-bar.service", "/usr/bin/athanor-bar");
        assert_eq!(now(identify(&other, PEER)), Ok(Identity::Unproven));
        let bad = Fake::new(r"app-a\x2fb@1.service", "/usr/bin/x");
        assert_eq!(now(identify(&bad, PEER)), Ok(Identity::Unproven));
    }

    /// NC15: `athanor-sessiond.service` running its own executable is "System"; the same unit
    /// running another executable is not, and neither is a unit the user names `athanor-x`
    /// with `systemd-run --user --unit=athanor-x notify-send`.
    #[test]
    fn the_group_system_is_the_session_daemon_running_its_own_executable() {
        let sessiond = Fake::new(SESSIOND.unit, SESSIOND.exec);
        assert_eq!(now(identify(&sessiond, PEER)), Ok(Identity::System));
        let impostor = Fake::new(SESSIOND.unit, "/usr/bin/notify-send");
        assert!(now(identify(&impostor, PEER)).is_err());
        let run = Fake::new("athanor-x.service", "/usr/bin/notify-send");
        assert_eq!(now(identify(&run, PEER)), Ok(Identity::Unproven));
    }

    #[test]
    fn a_dead_sender_is_not_proven() {
        let mut fake = Fake::new("app-org.example.App@1.service", "/usr/bin/x");
        fake.pipes[0].1 = None;
        assert!(now(identify(&fake, PEER)).is_err());
    }

    #[test]
    fn identities_are_kept_by_name_forgotten_when_it_leaves_and_bounded() {
        let mut known = Known::default();
        known.keep(":1.1", Identity::System);
        assert_eq!(known.get(":1.1"), Some(Identity::System));
        known.forget(":1.1");
        assert_eq!(known.get(":1.1"), None);
        for n in 0..=KNOWN {
            known.keep(&format!(":1.{n}"), Identity::Unproven);
        }
        assert!(known.0.len() <= KNOWN);
        assert_eq!(known.get(&format!(":1.{KNOWN}")), Some(Identity::Unproven));
    }

    #[test]
    fn only_a_proven_identity_is_proven() {
        assert!(!Identity::Unproven.proven());
        assert_eq!(Identity::Unproven.group(), Group::Other);
        assert_eq!(Identity::System.group(), Group::System);
        let app = AppId::parse("a").expect("id");
        assert!(Identity::App(app.clone()).proven());
        assert_eq!(Identity::App(app.clone()).group(), Group::App(app));
    }
}
