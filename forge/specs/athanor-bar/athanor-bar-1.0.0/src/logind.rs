//! The calls the power menu makes. Manager calls go to logind on the system bus and allow
//! interactive authorisation, so polkit can ask. Logging out stops `graphical-session.target`
//! on the user's systemd, which ends the session and returns to the greeter. Log out, restart and
//! shut down are first asked of athanor-osd, whose dialog then makes the call (doc_osd.md OD18).
//! The questions have a timeout: a logind that does not answer leaves the bar running and the
//! action unoffered; an athanor-osd that does not answer may still open its dialog, so the menu
//! does not ask in its place ([`Asked::Unknown`]). So do Lock and Log Out, which ask nobody: a
//! silence there is a failure. Suspend, Hibernate, Restart and Shut Down, where polkit may be
//! asking, wait for their answer ([`NO_LIMIT`]).

use crate::i18n::tr;
use crate::power::{self, Action};
use athanor_bus_api::osd1;
use gio::prelude::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

/// The limit of a call, its connection included: a bus that accepts the connection and stays
/// silent never ends the handshake on its own.
const LIMIT: Duration = Duration::from_secs(5);
/// For the manager's calls that act: with interactive authorisation the reply comes once the person
/// has answered polkit, so a limit would call a failure what is still being asked. The connection,
/// which asks nobody, keeps [`LIMIT`].
const NO_LIMIT: Option<Duration> = None;
const LOGIN1: &str = "org.freedesktop.login1";
const MANAGER_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
/// logind resolves `auto` to the caller's session, or else to the user's display session.
const SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const SESSION: &str = "org.freedesktop.login1.Session";
/// Stopped itself rather than left to stop once unneeded: a unit that still needs it, such
/// as xdg-desktop-portal, would keep the session running (doc_session.md, SN15; #1939).
const SESSION_TARGET: &str = "graphical-session.target";

async fn call(
    bus: gio::BusType,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    args: Option<&glib::Variant>,
    limit: Option<Duration>,
) -> Result<glib::Variant, glib::Error> {
    let answer = async {
        within(LIMIT, gio::bus_get_future(bus))
            .await?
            .call_future(
                Some(name),
                path,
                interface,
                method,
                args,
                None,
                gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                i32::MAX,
            )
            .await
    };
    match limit {
        Some(limit) => within(limit, answer).await,
        None => answer.await,
    }
}

/// What `answer` gives, or an error when it takes longer than `limit`.
async fn within<T>(
    limit: Duration,
    answer: impl Future<Output = Result<T, glib::Error>>,
) -> Result<T, glib::Error> {
    glib::future_with_timeout(limit, answer)
        .await
        .unwrap_or_else(|_| {
            Err(glib::Error::new(
                gio::IOErrorEnum::TimedOut,
                "no answer in time",
            ))
        })
}

/// Opens athanor-osd's dialog for `action`, which asks and then acts (doc_osd.md OD18); the
/// bus starts athanor-osd when it is down. A refusal, as when its unit is past its start limit
/// (OD13) or the session is locked (OD18), leaves the asking to the menu; see [`Asked`].
pub async fn ask_osd(action: Action) -> Asked {
    let Some(method) = action.osd_method() else {
        tracing::error!(
            action = action.id(),
            "athanor-osd does not ask for this action"
        );
        return Asked::Refused;
    };
    let answer = call(
        gio::BusType::Session,
        osd1::NAME,
        osd1::PATH,
        osd1::INTERFACE,
        method,
        None,
        Some(LIMIT),
    )
    .await
    .map(|_| ());
    let asked = asked(&answer);
    if let Err(error) = &answer {
        match asked {
            Asked::Refused => {
                tracing::warn!(%error, action = action.id(), "athanor-osd refused the dialog; the menu asks itself");
            }
            _ => {
                tracing::warn!(%error, action = action.id(), "athanor-osd did not answer; its dialog may still open, so the menu does not ask");
            }
        }
    }
    asked
}

/// What became of a call that asks athanor-osd for its dialog (doc_bar.md BR3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asked {
    /// The dialog is open.
    Opened,
    /// athanor-osd refused the call, or the bus could not start it (doc_osd.md OD4, OD13,
    /// OD18): the dialog is not coming, and the menu asks itself.
    Refused,
    /// No answer, or an error that does not say the call was refused: the dialog may still
    /// open, so the menu closes without asking, lest the person be asked twice.
    Unknown,
}

/// The errors by which athanor-osd, or the bus for it, says that the dialog is not coming.
const REFUSALS: [&str; 4] = [
    "org.freedesktop.DBus.Error.Failed",
    "org.freedesktop.DBus.Error.LimitsExceeded",
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
];
/// The prefix of the bus's errors for a service it could not start.
const SPAWN_ERRORS: &str = "org.freedesktop.DBus.Error.Spawn.";

/// Reads `answer`: only a named refusal is [`Asked::Refused`]; a timeout, `NoReply` or a lost
/// connection is [`Asked::Unknown`].
pub fn asked(answer: &Result<(), glib::Error>) -> Asked {
    let Err(error) = answer else {
        return Asked::Opened;
    };
    match gio::DBusError::remote_error(error) {
        Some(name) if REFUSALS.contains(&name.as_str()) || name.starts_with(SPAWN_ERRORS) => {
            Asked::Refused
        }
        _ => Asked::Unknown,
    }
}

/// Whether logind offers `action`. An error or a malformed answer means it is not.
pub async fn offered(action: Action) -> bool {
    let Some(method) = action.can_method() else {
        return true;
    };
    match call(
        gio::BusType::System,
        LOGIN1,
        MANAGER_PATH,
        MANAGER,
        method,
        None,
        Some(LIMIT),
    )
    .await
    {
        Ok(reply) => match reply.get::<(String,)>() {
            Some((answer,)) => power::offered(&answer),
            None => {
                tracing::error!(method, reply = %reply.print(true), "logind answered with an unexpected type");
                false
            }
        },
        Err(err) => {
            tracing::warn!(error = %err, method, "logind did not say whether the action is offered; it is hidden");
            false
        }
    }
}

/// Carries `action` out.
pub async fn run(action: Action) -> Result<(), glib::Error> {
    let reply = match (action, action.manager_method()) {
        (_, Some(method)) => {
            let interactive = (true,).to_variant();
            call(
                gio::BusType::System,
                LOGIN1,
                MANAGER_PATH,
                MANAGER,
                method,
                Some(&interactive),
                NO_LIMIT,
            )
            .await
        }
        (Action::LogOut, None) => {
            let args = (SESSION_TARGET, "replace").to_variant();
            call(
                gio::BusType::Session,
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StopUnit",
                Some(&args),
                Some(LIMIT),
            )
            .await
        }
        (_, None) => {
            call(
                gio::BusType::System,
                LOGIN1,
                SESSION_PATH,
                SESSION,
                "Lock",
                None,
                Some(LIMIT),
            )
            .await
        }
    };
    reply.map(|_| ())
}

thread_local! {
    /// Whether a request to lock waits for logind: another press asks nothing more. The menus
    /// all run on the main thread.
    static LOCKING: Cell<bool> = const { Cell::new(false) };
    /// The last notice of a failed lock, which the next one replaces; 0 before the first. `None`
    /// while one is sent, to which another failure has nothing to add.
    static NOTICE: Cell<Option<u32>> = const { Cell::new(Some(0)) };
}

/// Asks logind for the lock; a failure is logged and told to the person, who may be about to
/// leave the PC. athanor-idle tells only of a lock logind was asked for and that did not come
/// (doc_session_daemons.md SD4).
pub async fn lock_or_tell() {
    if LOCKING.replace(true) {
        tracing::debug!("a lock request is in flight; not asked again");
        return;
    }
    let done = run(Action::Lock).await;
    LOCKING.set(false);
    let Err(error) = done else {
        return;
    };
    tracing::error!(%error, "logind did not take the lock request");
    let Some(last) = NOTICE.take() else {
        return;
    };
    // Critical: do not disturb does not hide it, and it stays until closed (doc_bar.md BR4).
    let hints = HashMap::from([("urgency", 2u8.to_variant())]);
    let notice = (
        "Athanor",
        last,
        "",
        tr("The screen did not lock"),
        "",
        Vec::<String>::new(),
        hints,
        -1i32,
    );
    let told = call(
        gio::BusType::Session,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
        "Notify",
        Some(&notice.to_variant()),
        Some(LIMIT),
    )
    .await;
    NOTICE.set(Some(match told {
        Ok(reply) => reply.get::<(u32,)>().map_or(0, |(id,)| id),
        Err(error) => {
            tracing::error!(%error, "the failed lock could not be told");
            last
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a refusal that athanor-osd or the bus names brings the menu's own confirmation; a
    /// silence leaves the dialog to come (doc_bar.md BR3).
    #[test]
    fn only_a_named_refusal_brings_the_menus_confirmation() {
        assert_eq!(asked(&Ok(())), Asked::Opened);
        for name in [
            "org.freedesktop.DBus.Error.Failed",
            "org.freedesktop.DBus.Error.LimitsExceeded",
            "org.freedesktop.DBus.Error.ServiceUnknown",
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "org.freedesktop.DBus.Error.Spawn.ChildExited",
            "org.freedesktop.DBus.Error.Spawn.FailedToSetup",
        ] {
            let refused = gio::DBusError::new_for_dbus_error(name, "refused");
            assert_eq!(asked(&Err(refused)), Asked::Refused, "{name}");
        }
        for name in [
            "org.freedesktop.DBus.Error.NoReply",
            "org.freedesktop.DBus.Error.Timeout",
            "org.freedesktop.DBus.Error.Disconnected",
            "os.athanor.Unknown",
        ] {
            let silent = gio::DBusError::new_for_dbus_error(name, "no answer");
            assert_eq!(asked(&Err(silent)), Asked::Unknown, "{name}");
        }
        let timed_out = glib::Error::new(gio::IOErrorEnum::TimedOut, "timed out");
        assert_eq!(asked(&Err(timed_out)), Asked::Unknown);
        let closed = glib::Error::new(gio::IOErrorEnum::Closed, "closed");
        assert_eq!(asked(&Err(closed)), Asked::Unknown);
    }
}
