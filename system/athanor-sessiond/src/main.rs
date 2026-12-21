//! `athanor-sessiond` (`doc_session_daemons.md` SD1): confines itself, tells systemd it is
//! ready, hosts the session's Bluetooth agent (SD24), resets COSMIC's appearance values (SD16),
//! raises the battery notices (SD14), asks what was plugged into a combo jack and applies mono
//! audio (SD15), and runs until the session stops it.

use std::env;
use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use athanor_bus_api::osd1;
use athanor_i18n::Catalog;
use athanor_services::agents::{Units, ANSWER};
use athanor_services::audio::{self, AudioCommand, AudioState, ClientIdentity};
use athanor_services::bluetooth::{self, BluetoothCommand};
use athanor_services::mirror::{self, Source};
use athanor_services::{logind, Bus, Buses};
use athanor_sessiond::{agents, appearance, bus, confine, headset, mono};
use athanor_unit::{journal, notify, sandbox};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

/// The catalog of the battery notices' text.
const DOMAIN: &str = "athanor-sessiond";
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

/// The battery notices (SD14) until UPower's mirror or the signals end; returns why. An end
/// is a failed run, and the restart reads the battery state again (SD18).
async fn battery_notices() -> String {
    let handle = Handle::current();
    let system = match Buses::new(handle.clone()).connection(Bus::System).await {
        Ok(system) => system,
        Err(err) => return format!("no system bus for UPower: {err}"),
    };
    // Signals on one connection, calls on another that subscribes to nothing (#1035).
    let connections = async {
        let signals = zbus::Connection::session().await?;
        let query = zbus::Connection::session().await?;
        Ok::<_, zbus::Error>((signals, query))
    };
    let (signals, query) = match connections.await {
        Ok(connections) => connections,
        Err(err) => return format!("no session bus for the notices: {err}"),
    };
    let catalog = Catalog::load(DOMAIN).unwrap_or_else(|(path, err)| {
        tracing::error!(path = %path.display(), %err, "the notices' translations are unavailable");
        Catalog::empty()
    });
    match bus::run(&handle, system, &signals, &query, &catalog).await {
        Ok(()) => "the battery notices ended".into(),
        Err(err) => format!("the battery notices stopped: {err}"),
    }
}

/// Asks `athanor-osd` what was plugged into a combo jack (SD15), on a connection that serves
/// nothing, so a slow overlay holds no other call (#1035). Ends with the audio model.
async fn headset_questions(audio: watch::Receiver<AudioState>, started: Instant) {
    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(err) => {
            tracing::error!(%err, "no session bus to ask about a combo jack; nothing is asked");
            return;
        }
    };
    headset::follow(audio, started, |card| {
        let connection = connection.clone();
        async move {
            let body = (card,);
            // athanor-osd's interface, which draws the headset dialog (doc_osd.md OD19).
            let call = connection.call_method(
                Some(osd1::NAME),
                osd1::PATH,
                Some(osd1::INTERFACE),
                "ConfirmHeadset",
                &body,
            );
            match tokio::time::timeout(headset::CALL, call).await {
                Ok(Ok(_)) => Ok(()),
                Ok(Err(err)) => Err(err.to_string()),
                Err(_) => Err(format!("no answer within {:?}", headset::CALL)),
            }
        }
    })
    .await;
    tracing::error!("the audio model ended; no combo jack is followed");
}

/// Mono audio (SD15, AX19): the key on a thread of its own, applied once the audio model has
/// settled.
async fn mono_audio(model: watch::Receiver<AudioState>, commands: mpsc::UnboundedSender<AudioCommand>) {
    let values = match mono::values().await {
        Ok(Ok(values)) => values,
        Ok(Err(why)) => {
            tracing::error!(%why, "mono audio is not followed");
            return;
        }
        Err(_) => {
            tracing::error!("mono audio's thread ended before it read the key");
            return;
        }
    };
    mono::follow(values, model, commands, mono::wpctl).await;
    tracing::error!("mono audio's key is no longer followed");
}

/// The watchdog, the session's Bluetooth agent, the battery notices, the combo jack's question
/// and mono audio, and the reset, until the session stops the unit. The notices start now that
/// cosmic-settings-daemon has left (SD22 step 8), so one process notifies at a time (NC13;
/// maintainer decision, 2026-11-07). The daemon's connection to the session bus serves the
/// watchdog's roundtrip (doc_session.md SN6) and `os.athanor.Agents1`; without it the manager
/// would end the daemon for want of a ping, so a failed or closed connection is a failed run,
/// and so is the end of the notices. An agent that stops is started again in the daemon
/// (`agents::supervise`); the audio tasks log their end and the rest keeps running.
/// A task whose end ends the daemon, which [`serve`] starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Supervised {
    /// The session's Bluetooth agent (SD24), on the session bus.
    BluetoothAgent,
    /// The battery notices (SD14), on since cosmic-settings-daemon's own left (SD22 step 8).
    BatteryNotices,
}

/// What [`serve`] starts and watches: the first to end ends the daemon, and systemd restarts it.
const SUPERVISED: [Supervised; 2] = [Supervised::BluetoothAgent, Supervised::BatteryNotices];

async fn serve() -> ExitCode {
    let connection = match zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(err) => {
            tracing::error!(%err, "cannot connect to the session bus, which the watchdog pings through");
            return ExitCode::FAILURE;
        }
    };
    athanor_unit::watchdog::spawn(&connection);
    let started = Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for task in SUPERVISED {
        match task {
            Supervised::BluetoothAgent => {
                let connection = connection.clone();
                tasks.spawn(async move {
                    agents::supervise(connection, bluetooth_agent).await;
                    "the connection to the session bus closed".to_owned()
                })
            }
            Supervised::BatteryNotices => tasks.spawn(async {
                format!("the battery notices ended: {}", battery_notices().await)
            }),
        };
    }
    let identity = ClientIdentity {
        name: "athanor-sessiond",
        id: "os.athanor.Sessiond",
    };
    let (model, commands) = audio::spawn(&Handle::current(), identity);
    tokio::spawn(headset_questions(model.clone(), started));
    tokio::spawn(mono_audio(model, commands));
    reset_appearance().await;
    match tasks.join_next().await {
        Some(Ok(why)) => tracing::error!(%why, "a task of the daemon ended"),
        Some(Err(err)) => tracing::error!(%err, "a task of the daemon was cancelled"),
        None => tracing::error!("the daemon started no task"),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The battery notices are on since SD22 step 8: `serve` starts them, and their end ends
    /// the daemon.
    #[test]
    fn battery_notices_run() {
        assert!(SUPERVISED.contains(&Supervised::BatteryNotices));
    }
}
