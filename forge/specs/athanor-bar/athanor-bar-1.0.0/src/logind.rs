//! The calls the power menu makes. Manager calls go to logind on the system bus and allow
//! interactive authorisation, so polkit can ask. Logging out stops `graphical-session.target`
//! on the user's systemd, which ends the session and returns to the greeter. Log out, restart and
//! shut down are first asked of athanor-osd, whose dialog then makes the call (doc_osd.md OD18).
//! Every call has a timeout: a logind that does not answer leaves the bar running and the action
//! unoffered.

use crate::power::{self, Action};
use gio::prelude::*;

const TIMEOUT_MS: i32 = 5000;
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
) -> Result<glib::Variant, glib::Error> {
    let connection = gio::bus_get_future(bus).await?;
    connection
        .call_future(
            Some(name),
            path,
            interface,
            method,
            args,
            None,
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
            TIMEOUT_MS,
        )
        .await
}

const OSD: &str = "os.athanor.Osd1";
const OSD_PATH: &str = "/os/athanor/Osd1";

/// Opens athanor-osd's dialog for `action`, which asks and then acts (doc_osd.md OD18); the
/// bus starts athanor-osd when it is down. An error, as when its unit is past its start limit
/// (OD13), leaves the asking to the menu.
pub async fn ask_osd(action: Action) -> Result<(), glib::Error> {
    let Some(method) = action.osd_method() else {
        return Err(glib::Error::new(
            gio::IOErrorEnum::NotSupported,
            "athanor-osd does not ask for this action",
        ));
    };
    call(gio::BusType::Session, OSD, OSD_PATH, OSD, method, None)
        .await
        .map(|_| ())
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
            )
            .await
        }
    };
    reply.map(|_| ())
}
