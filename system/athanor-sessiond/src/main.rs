//! `athanor-sessiond` (`doc_session_daemons.md` SD1): confines itself, tells systemd it is
//! ready, hosts the session's Bluetooth agent (SD24), resets COSMIC's appearance values (SD16)
//! and runs until the session stops it.

use std::env;
use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;

use athanor_services::agents::{Units, ANSWER};
use athanor_services::bluetooth::{self, BluetoothCommand};
use athanor_services::mirror::{self, Source};
use athanor_services::{logind, Bus, Buses};
use athanor_sessiond::{agents, appearance, confine};
use athanor_unit::{journal, notify, sandbox};
use tokio::runtime::Handle;

/// Landlock while the process has one thread (SD17), with the grants of `confine`.
fn confine_self(grants: &confine::Grants) -> Result<(), Box<dyn Error>> {
    sandbox::ensure_single_threaded()?;
    grants.apply()
}

/// SD16's reset, given up after `appearance::RESET_TIMEOUT`. A failure is logged as an error
/// and the daemon keeps running (maintainer decision, 2026-11-07).
async fn reset_appearance() {
    match appearance::reset_bounded(appearance::RESET_TIMEOUT).await {
        Ok(keys) => {
            for key in keys {
                tracing::info!(
                    key,
                    "the key held cosmic-settings-daemon's value: reset to the default"
                );
            }
        }
        Err(err) => tracing::error!(%err, "the appearance values were not reset"),
    }
}

/// The session's Bluetooth agent (SD24): the model registers BlueZ's default agent at every
/// start, which also turns `Pairable` off, and `os.athanor.Agents1` is served on `connection`.
/// Returns why it stopped.
async fn bluetooth_agent(connection: zbus::Connection) -> String {
    let handle = Handle::current();
    let buses = Buses::new(handle.clone());
    let (_state, commands, requests) = bluetooth::spawn(&handle, buses.clone());
    // The one process of the session that registers a BlueZ agent (SD24, "One owner").
    if commands.send(BluetoothCommand::RegisterAgent).is_err() {
        return "the Bluetooth model ended at its start".into();
    }
    let objects = match buses.connection(Bus::System).await {
        Ok(system) => mirror::spawn(
            &handle,
            system,
            bluetooth::BLUEZ,
            Source::Managed(bluetooth::ROOT),
        ),
        Err(err) => return format!("no system bus for BlueZ: {err}"),
    };
    let lock = logind::follow_locked(&handle, buses);
    // Admission asks on a connection that serves nothing (#1035).
    let units = match zbus::Connection::session().await {
        Ok(query) => match Units::new(&query).await {
            Ok(units) => units,
            Err(err) => return format!("cannot ask the session bus who calls: {err}"),
        },
        Err(err) => return format!("no query connection to the session bus: {err}"),
    };
    let model = agents::Model {
        commands,
        requests,
        objects,
    };
    match agents::serve(&handle, connection, Arc::new(units), model, lock, ANSWER).await {
        Ok(()) => "os.athanor.Agents1 stopped".into(),
        Err(err) => err,
    }
}

/// The watchdog, the session's Bluetooth agent and the reset, then nothing until the session
/// stops the unit. The battery notices (SD14, `athanor_sessiond::bus::run`) start at SD22 step
/// 8 (S3), when cosmic-settings-daemon and its own notices leave, so that one process notifies
/// at a time (NC13; maintainer decision, 2026-11-07). The daemon's connection to the session
/// bus serves the watchdog's roundtrip (doc_session.md SN6) and `os.athanor.Agents1`; without
/// it the manager would end the daemon for want of a ping, so a failed or closed connection is
/// a failed run. An agent that stops is started again in the daemon (`agents::supervise`).
async fn serve() -> ExitCode {
    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(err) => {
            tracing::error!(%err, "cannot connect to the session bus, which the watchdog pings through");
            return ExitCode::FAILURE;
        }
    };
    athanor_unit::watchdog::spawn(&connection);
    let agent = tokio::spawn(agents::supervise(connection, bluetooth_agent));
    reset_appearance().await;
    match agent.await {
        Ok(()) => tracing::error!("the connection to the session bus closed"),
        Err(err) => tracing::error!(%err, "the session's Bluetooth agent's task ended"),
    }
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    let grants = match confine::daemon(|name| env::var_os(name), None) {
        Ok(grants) => grants,
        Err(err) => {
            tracing::error!(%err, "the session's directories are unknown; cannot confine");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = confine_self(&grants) {
        tracing::error!(%err, "Landlock cannot be applied; refusing to run unconfined");
        return ExitCode::FAILURE;
    }
    if let Err(err) = notify::notify_ready() {
        tracing::warn!(%err, "systemd was not told the daemon is ready");
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start the runtime");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(serve())
}
