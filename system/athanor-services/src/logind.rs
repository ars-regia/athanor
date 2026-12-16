//! logind and the user's systemd as the end-of-session dialogs use them (doc_osd.md OD18, M25):
//! whether the session is locked, the inhibitors logind lists, whether the firmware takes a
//! restart into its setup, the inhibitor that keeps the power key from logind (M10), and the
//! calls that end the session. Log out stops
//! `graphical-session.target` with mode `replace` on the user's systemd, as the bar does; restart
//! and shut down are logind's `Reboot(true)` and `PowerOff(true)`. Every call allows interactive
//! authorisation, so polkit can ask through the session's agent; none adds or changes a polkit
//! action.

use std::time::Duration;

use athanor_unit::text::{line, NAME_CHARS, SUMMARY_CHARS};
use tokio::time::timeout;
use zbus::proxy::MethodFlags;
use zbus::{Connection, Proxy};

use crate::runtime::{Bus, Buses};

const LOGIN1: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
/// logind resolves `auto` to the caller's session.
const SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const SESSION: &str = "org.freedesktop.login1.Session";
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
/// Stopped itself rather than left to stop once unneeded: a unit that still needs it, such
/// as xdg-desktop-portal, would keep the session running (doc_session.md, SN15; #1939).
const SESSION_TARGET: &str = "graphical-session.target";
/// The longest wait for an answer; a restart that polkit asks a password for waits longer,
/// since the dialog that asks is the agent's.
const TIMEOUT: Duration = Duration::from_secs(5);
/// How long a call that polkit may ask about waits: as long as a person needs to answer.
const INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(300);

/// One inhibitor as logind's `ListInhibitors` lists it. `who` and `why` come from the
/// program that took it: they are made one line and bounded here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inhibitor {
    /// The colon-separated list of what it inhibits: `shutdown`, `sleep`, `idle` and others.
    pub what: String,
    pub who: String,
    pub why: String,
    /// `block` or `delay`.
    pub mode: String,
}

/// What ends the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    LogOut,
    Reboot,
    PowerOff,
    /// `SetRebootToFirmwareSetup(true)`, then `Reboot(true)`.
    RebootToFirmware,
}

async fn system(buses: &Buses) -> zbus::Result<Connection> {
    buses.connection(Bus::System).await
}

async fn within<T>(
    limit: Duration,
    call: impl std::future::Future<Output = zbus::Result<T>>,
) -> zbus::Result<T> {
    timeout(limit, call)
        .await
        .map_err(|_| zbus::Error::Failure(format!("no answer within {} s", limit.as_secs())))?
}

/// Whether the session is locked: logind's `LockedHint` of the caller's session, which the
/// session's locker sets (M25).
pub async fn locked(buses: &Buses) -> zbus::Result<bool> {
    within(TIMEOUT, async {
        let proxy = Proxy::new(&system(buses).await?, LOGIN1, SESSION_PATH, SESSION).await?;
        proxy.get_property::<bool>("LockedHint").await
    })
    .await
}

/// Every inhibitor logind holds, unfiltered: which ones a dialog lists is the dialog's rule.
pub async fn inhibitors(buses: &Buses) -> zbus::Result<Vec<Inhibitor>> {
    let listed: Vec<(String, String, String, String, u32, u32)> = within(TIMEOUT, async {
        let proxy = Proxy::new(&system(buses).await?, LOGIN1, MANAGER_PATH, MANAGER).await?;
        proxy.call("ListInhibitors", &()).await
    })
    .await?;
    Ok(listed
        .into_iter()
        .map(|(what, who, why, mode, _uid, _pid)| Inhibitor {
            what: line(&what, NAME_CHARS),
            who: line(&who, NAME_CHARS),
            why: line(&why, SUMMARY_CHARS),
            mode: line(&mode, NAME_CHARS),
        })
        .collect())
}

/// Whether the firmware takes a restart into its setup: `CanRebootToFirmwareSetup` answers
/// `yes`. `challenge`, `na` or `no` offer nothing.
pub async fn firmware_setup(buses: &Buses) -> zbus::Result<bool> {
    let answer: String = within(TIMEOUT, async {
        let proxy = Proxy::new(&system(buses).await?, LOGIN1, MANAGER_PATH, MANAGER).await?;
        proxy.call("CanRebootToFirmwareSetup", &()).await
    })
    .await?;
    Ok(answer == "yes")
}

/// What the power key's inhibitor says, as `systemd-inhibit --list` and the end-of-session
/// dialogs show it: the dialog lists only `shutdown` blockers, so this one is never among them.
const POWER_KEY: (&str, &str, &str, &str) = (
    "handle-power-key",
    "athanor-osd",
    "The power key asks before it shuts down",
    "block",
);

/// Takes logind's `handle-power-key` inhibitor in `block` mode, so the power key reaches the
/// session's dialog instead of powering off at once (doc_osd.md M10, M21). The inhibitor lasts
/// while the returned descriptor is open.
pub async fn hold_power_key(buses: &Buses) -> zbus::Result<zbus::OwnedFd> {
    within(TIMEOUT, async {
        let proxy = Proxy::new(&system(buses).await?, LOGIN1, MANAGER_PATH, MANAGER).await?;
        proxy.call("Inhibit", &POWER_KEY).await
    })
    .await
}

/// Ends the session as `end` says.
pub async fn end(buses: &Buses, end: SessionEnd) -> zbus::Result<()> {
    let interactive = MethodFlags::ALLOW_INTERACTIVE_AUTH;
    if end == SessionEnd::LogOut {
        let connection = buses.connection(Bus::Session).await?;
        return within(TIMEOUT, async {
            let proxy = Proxy::new(&connection, SYSTEMD, SYSTEMD_PATH, SYSTEMD_MANAGER).await?;
            proxy
                .call::<_, _, zbus::OwnedObjectPath>(
                    "StopUnit",
                    &(SESSION_TARGET, "replace"),
                )
                .await
                .map(|_job| ())
        })
        .await;
    }
    let connection = system(buses).await?;
    within(INTERACTIVE_TIMEOUT, async {
        let proxy = Proxy::new(&connection, LOGIN1, MANAGER_PATH, MANAGER).await?;
        if end == SessionEnd::RebootToFirmware {
            proxy
                .call_with_flags::<_, _, ()>("SetRebootToFirmwareSetup", interactive, &(true,))
                .await?;
        }
        let method = if end == SessionEnd::PowerOff {
            "PowerOff"
        } else {
            "Reboot"
        };
        proxy
            .call_with_flags::<_, _, ()>(method, interactive, &(true,))
            .await
            .map(|_| ())
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use zbus::OwnedObjectPath;

    use super::*;
    use crate::testbus::TestBus;

    /// logind's manager, recording each call, and its session.
    struct FakeManager {
        calls: Arc<Mutex<Vec<String>>>,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeManager {
        fn list_inhibitors(&self) -> Vec<(String, String, String, String, u32, u32)> {
            vec![
                (
                    "shutdown:sleep".into(),
                    "rpm-ostree".into(),
                    "Writing\nthe system".into(),
                    "block".into(),
                    0,
                    42,
                ),
                (
                    "idle".into(),
                    "Videos".into(),
                    "Playing".into(),
                    "block".into(),
                    1000,
                    43,
                ),
            ]
        }

        fn inhibit(
            &self,
            what: String,
            who: String,
            why: String,
            mode: String,
        ) -> zbus::fdo::Result<zbus::OwnedFd> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("Inhibit({what}, {who}, {why}, {mode})"));
            let file = std::fs::File::open("/dev/null")
                .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
            Ok(std::os::fd::OwnedFd::from(file).into())
        }

        fn can_reboot_to_firmware_setup(&self) -> String {
            "yes".into()
        }

        fn set_reboot_to_firmware_setup(&self, on: bool) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("SetRebootToFirmwareSetup({on})"));
        }

        fn reboot(&self, interactive: bool) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("Reboot({interactive})"));
        }

        fn power_off(&self, interactive: bool) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("PowerOff({interactive})"));
        }
    }

    struct FakeSession {
        locked: bool,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.locked
        }
    }

    struct FakeSystemd {
        calls: Arc<Mutex<Vec<String>>>,
    }

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl FakeSystemd {
        fn stop_unit(&self, name: String, mode: String) -> OwnedObjectPath {
            self.calls
                .lock()
                .unwrap()
                .push(format!("StopUnit({name}, {mode})"));
            OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").unwrap()
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn each_end_makes_its_call_and_the_queries_answer() {
        let bus = TestBus::start();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let _logind = bus
            .builder()
            .serve_at(
                MANAGER_PATH,
                FakeManager {
                    calls: calls.clone(),
                },
            )
            .serve_at(SESSION_PATH, FakeSession { locked: true })
            .name(LOGIN1)
            .build()
            .await
            .expect("logind");
        let _systemd = bus
            .builder()
            .serve_at(
                SYSTEMD_PATH,
                FakeSystemd {
                    calls: calls.clone(),
                },
            )
            .name(SYSTEMD)
            .build()
            .await
            .expect("systemd");
        let buses = Buses::with(bus.client().await);

        assert!(locked(&buses).await.expect("LockedHint"));
        assert!(firmware_setup(&buses)
            .await
            .expect("CanRebootToFirmwareSetup"));
        let listed = inhibitors(&buses).await.expect("ListInhibitors");
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].who, "rpm-ostree");
        assert!(
            !listed[0].why.contains('\n'),
            "one line: {:?}",
            listed[0].why
        );

        let held = hold_power_key(&buses).await.expect("Inhibit");
        drop(held);

        for each in [
            SessionEnd::LogOut,
            SessionEnd::Reboot,
            SessionEnd::PowerOff,
            SessionEnd::RebootToFirmware,
        ] {
            end(&buses, each).await.expect("the call");
        }
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "Inhibit(handle-power-key, athanor-osd, The power key asks before it shuts down, block)",
                "StopUnit(graphical-session.target, replace)",
                "Reboot(true)",
                "PowerOff(true)",
                "SetRebootToFirmwareSetup(true)",
                "Reboot(true)",
            ]
        );
    }
}
