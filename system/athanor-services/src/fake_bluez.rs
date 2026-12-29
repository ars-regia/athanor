//! A stand-in for BlueZ on a test bus: an adapter, a paired and connected `Headset`, an
//! unpaired `Phone` and the agent manager, which log what they are asked in order. The tests
//! of the Bluetooth model use it, and `athanor-sessiond`'s tests of its `os.athanor.Agents1`
//! (doc_session_daemons.md SD24, item 29) include this file by its path: it names no item of
//! the crate, and no shipped program compiles it.

// Each of the two test crates that include the file uses a part of it.
#![allow(dead_code)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use zbus::connection::Builder;
use zbus::message::Header;
use zbus::{Connection, Proxy};
use zbus::{ObjectPath, OwnedObjectPath};

/// BlueZ's name and its agents' interface, as the Bluetooth model names them.
const BLUEZ: &str = "org.bluez";
const AGENT_IFACE: &str = "org.bluez.Agent1";

pub const ADAPTER_PATH: &str = "/org/bluez/hci0";
/// Paired and connected.
pub const HEADSET: &str = "/org/bluez/hci0/dev_1";
/// Not paired.
pub const PHONE: &str = "/org/bluez/hci0/dev_2";
/// The passkey `Pair` asks the agent to confirm.
pub const PASSKEY: u32 = 123_456;

/// What the fake BlueZ saw, in order, and where the agent registered.
#[derive(Default)]
pub struct Log {
    /// The unique name and path of the agent that registered last, and its capability.
    pub registered: Option<(String, String, String)>,
    pub calls: Vec<String>,
    /// The error name, or `ok`, that BlueZ got for each request it made of the agent.
    pub agent_results: Vec<String>,
    /// The adapter starts bondable.
    pub start_pairable: bool,
    /// The adapter refuses to change `Pairable`.
    pub refuse_pairable: bool,
    /// The first write of `Pairable` to this value is held this long, noted
    /// `Pairable <on> held` before.
    pub pairable_delay: Option<(bool, std::time::Duration)>,
    /// `Pair` of a device waits for `CancelPairing` instead of asking the agent.
    pub hold_pair: bool,
    /// `Pair` fails after the agent confirmed, as a device that drops the link does.
    pub fail_pair: bool,
    /// `Pair` waits this long before it asks the agent to confirm.
    pub confirm_delay: Option<std::time::Duration>,
    /// `Connect` fails.
    pub fail_connect: bool,
    /// `Pair` shows these passkeys to type with `DisplayPasskey` in turn, once per key typed
    /// on the device as BlueZ does, then pairs, instead of asking for a confirmation.
    pub display: Vec<u32>,
    pub cancel: Arc<tokio::sync::Notify>,
    /// What a write of `Powered` to true is refused with.
    pub power_error: Option<PowerError>,
    /// The writes of `Powered`.
    pub power_writes: Vec<bool>,
}

/// BlueZ's errors of a write of `Powered`: `Blocked` while the kernel blocks the adapter
/// (`property_set_mode_complete`, src/adapter.c).
#[derive(Clone, Copy, Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
pub enum PowerError {
    Blocked,
    Failed,
}

pub type SharedLog = Arc<Mutex<Log>>;

/// The log, also after a test thread panicked while it held it.
pub fn lock(log: &SharedLog) -> MutexGuard<'_, Log> {
    log.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn note(log: &SharedLog, line: String) {
    lock(log).calls.push(line);
}

/// Whether `calls` holds `line`.
pub fn saw(log: &SharedLog, line: &str) -> bool {
    lock(log).calls.iter().any(|call| call == line)
}

struct FakeAdapter {
    powered: bool,
    pairable: bool,
    discoverable: bool,
    log: SharedLog,
}

#[zbus::interface(name = "org.bluez.Adapter1")]
impl FakeAdapter {
    fn start_discovery(&self) {
        note(&self.log, "StartDiscovery".into());
    }
    fn stop_discovery(&self) {
        note(&self.log, "StopDiscovery".into());
    }
    fn remove_device(&self, device: ObjectPath<'_>) {
        note(&self.log, format!("RemoveDevice {device}"));
    }
    #[zbus(property)]
    fn powered(&self) -> bool {
        self.powered
    }
    #[zbus(property)]
    fn set_powered(&mut self, on: bool) -> zbus::fdo::Result<()> {
        let mut log = lock(&self.log);
        log.power_writes.push(on);
        if let Some(error) = log.power_error.filter(|_| on) {
            let error = zbus::Error::DBus(Arc::new(error));
            return Err(zbus::fdo::Error::ZBus(error));
        }
        self.powered = on;
        Ok(())
    }
    #[zbus(property)]
    fn discovering(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn pairable(&self) -> bool {
        self.pairable
    }
    #[zbus(property)]
    async fn set_pairable(&mut self, on: bool) -> zbus::fdo::Result<()> {
        let delay = {
            let mut log = lock(&self.log);
            match log.pairable_delay {
                Some((value, delay)) if value == on => {
                    log.pairable_delay = None;
                    Some(delay)
                }
                _ => None,
            }
        };
        if let Some(delay) = delay {
            note(&self.log, format!("Pairable {on} held"));
            tokio::time::sleep(delay).await;
        }
        note(&self.log, format!("Pairable {on}"));
        if lock(&self.log).refuse_pairable {
            return Err(zbus::fdo::Error::Failed("refused".into()));
        }
        self.pairable = on;
        Ok(())
    }
    #[zbus(property)]
    fn discoverable(&self) -> bool {
        self.discoverable
    }
    #[zbus(property)]
    fn set_discoverable(&mut self, on: bool) {
        self.discoverable = on;
    }
}

struct FakeDevice {
    path: &'static str,
    alias: String,
    paired: bool,
    connected: bool,
    trusted: bool,
    log: SharedLog,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl FakeDevice {
    fn connect(&self) -> zbus::fdo::Result<()> {
        note(&self.log, format!("Connect {}", self.path));
        if lock(&self.log).fail_connect {
            return Err(zbus::fdo::Error::Failed("page timeout".into()));
        }
        Ok(())
    }
    fn disconnect(&self) {
        note(&self.log, format!("Disconnect {}", self.path));
    }
    fn cancel_pairing(&self) {
        note(&self.log, format!("CancelPairing {}", self.path));
        let cancel = lock(&self.log).cancel.clone();
        cancel.notify_one();
    }
    /// Asks the agent to confirm [`PASSKEY`], as BlueZ does, and fails when it is refused.
    async fn pair(&self, #[zbus(connection)] connection: &Connection) -> zbus::fdo::Result<()> {
        let (registered, hold, display, wait, cancel) = {
            let log = lock(&self.log);
            let shown = (log.display.clone(), log.confirm_delay);
            (
                log.registered.clone(),
                log.hold_pair,
                shown.0,
                shown.1,
                log.cancel.clone(),
            )
        };
        if hold {
            note(&self.log, format!("Pair started {}", self.path));
            cancel.notified().await;
            return Err(zbus::fdo::Error::Failed("canceled".into()));
        }
        note(&self.log, format!("Pair {}", self.path));
        let Some((agent, path, _)) = registered else {
            return Err(zbus::fdo::Error::Failed("no agent".into()));
        };
        let device = ObjectPath::try_from(self.path)
            .map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
        let proxy = Proxy::new(connection, agent, path, AGENT_IFACE).await?;
        for (entered, passkey) in (0u16..).zip(display.iter().copied()) {
            let shown = proxy
                .call_method("DisplayPasskey", &(&device, passkey, entered))
                .await;
            lock(&self.log).agent_results.push(seen(&shown));
            shown.map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        if !display.is_empty() {
            return Ok(());
        }
        if let Some(wait) = wait {
            tokio::time::sleep(wait).await;
        }
        let result = proxy
            .call_method("RequestConfirmation", &(device, PASSKEY))
            .await;
        lock(&self.log).agent_results.push(seen(&result));
        result.map_err(|err| zbus::fdo::Error::Failed(err.to_string()))?;
        if lock(&self.log).fail_pair {
            return Err(zbus::fdo::Error::Failed("authentication failed".into()));
        }
        Ok(())
    }
    #[zbus(property)]
    fn alias(&self) -> String {
        self.alias.clone()
    }
    #[zbus(property)]
    fn paired(&self) -> bool {
        self.paired
    }
    #[zbus(property)]
    fn connected(&self) -> bool {
        self.connected
    }
    #[zbus(property)]
    fn trusted(&self) -> bool {
        self.trusted
    }
    #[zbus(property)]
    fn set_trusted(&mut self, on: bool) {
        note(&self.log, format!("Trusted {on}"));
        self.trusted = on;
    }
    #[zbus(property)]
    fn icon(&self) -> String {
        "audio-headset".to_owned()
    }
    #[zbus(property)]
    fn adapter(&self) -> OwnedObjectPath {
        ObjectPath::from_static_str_unchecked(ADAPTER_PATH).into()
    }
}

/// The error name BlueZ got from the agent, or `ok`.
fn seen(result: &zbus::Result<zbus::Message>) -> String {
    match result {
        Ok(_) => "ok".to_owned(),
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        Err(zbus::Error::FDO(err)) => zbus::DBusError::name(&**err).to_string(),
        Err(err) => err.to_string(),
    }
}

struct FakeAgentManager {
    log: SharedLog,
}

#[zbus::interface(name = "org.bluez.AgentManager1")]
impl FakeAgentManager {
    fn register_agent(
        &self,
        agent: ObjectPath<'_>,
        capability: String,
        #[zbus(header)] header: Header<'_>,
    ) {
        let sender = header.sender().map(ToString::to_string).unwrap_or_default();
        lock(&self.log).registered = Some((sender, agent.to_string(), capability));
    }
    fn request_default_agent(&self, _agent: ObjectPath<'_>) {
        note(&self.log, "RequestDefaultAgent".into());
    }
}

/// BlueZ, owning `org.bluez` on the bus `builder` connects to, with an adapter, a paired and
/// connected [`HEADSET`] and an unpaired [`PHONE`].
pub async fn serve(builder: Builder<'static>, log: &SharedLog) -> zbus::Result<Connection> {
    let device = |path, alias: &str, paired| FakeDevice {
        path,
        alias: alias.to_owned(),
        paired,
        connected: paired,
        trusted: false,
        log: log.clone(),
    };
    let pairable = lock(log).start_pairable;
    builder
        .serve_at("/", zbus::fdo::ObjectManager)
        .serve_at("/org/bluez", FakeAgentManager { log: log.clone() })
        .serve_at(
            ADAPTER_PATH,
            FakeAdapter {
                powered: true,
                pairable,
                discoverable: false,
                log: log.clone(),
            },
        )
        .serve_at(HEADSET, device(HEADSET, "Headset", true))
        .serve_at(PHONE, device(PHONE, "Phone", false))
        .name(BLUEZ)
        .build()
        .await
}

/// The device at `path` takes the alias `alias`, and says so as BlueZ does.
pub async fn rename(bluez: &Connection, path: &str, alias: &str) -> zbus::Result<()> {
    let device = bluez
        .object_server()
        .interface::<_, FakeDevice>(path)
        .await?;
    device.get_mut().await.alias = alias.to_owned();
    let changed = device
        .get()
        .await
        .alias_changed(device.signal_emitter())
        .await;
    changed
}

/// The device at `path` leaves, as BlueZ removes a device it no longer sees.
pub async fn remove(bluez: &Connection, path: &str) -> zbus::Result<bool> {
    bluez.object_server().remove::<FakeDevice, _>(path).await
}
