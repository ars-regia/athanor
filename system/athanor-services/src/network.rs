//! NetworkManager as the network module shows it (doc_bar.md, BR3; doc_control_center.md,
//! CC3): the wired state, the Wi-Fi networks, the VPNs and airplane mode; joining a network.
//! One model per process mirrors NetworkManager and publishes a [`NetworkState`]; the shell's
//! surfaces only draw it. Names and SSIDs come from the network itself: they are sanitised and
//! bounded here, and the list of networks is bounded too.
//!
//! No password passes through here. A secured network is joined without its password, and
//! NetworkManager asks the session's secret agent for it, which athanor-polkit-agent hosts
//! (doc_lock_and_prompts.md, LP12).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use athanor_unit::text::{line, NAME_CHARS};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;
use zbus::proxy::MethodFlags;
use zbus::{Array, ObjectPath, OwnedObjectPath, Variant};
use zbus::{Connection, Message, Proxy};

use crate::airplane;
use crate::client::{Client, Next};
use crate::mirror::{self, Source, TIMEOUT};
use crate::props::{self, Objects, Props};
use crate::retry;
use crate::runtime::{Bus, Buses};

pub const NM: &str = "org.freedesktop.NetworkManager";
pub const NM_PATH: &str = "/org/freedesktop/NetworkManager";
/// NetworkManager's object manager.
pub const NM_ROOT: &str = "/org/freedesktop";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
pub const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
pub const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
pub const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const SETTINGS_CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
pub const SECURITY_SETTING: &str = "802-11-wireless-security";
pub const MAX_NETWORKS: usize = 24;
/// A call that waits for the person: a connection polkit asks about. `AddAndActivate` and
/// `ActivateConnection` return when the activation has started, not when it has finished, so
/// this bounds a stalled NetworkManager and nothing else.
/// Every action of the person on NetworkManager allows interactive authorisation, so polkit can
/// ask: a refused prompt is a refusal, not a silent failure.
const INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(120);

/// `NM_STATE_CONNECTED_LOCAL`: from it on, NetworkManager counts the machine connected.
const STATE_CONNECTED_LOCAL: u32 = 50;
/// `NM_STATE_CONNECTED_GLOBAL`: connected, with full connectivity.
const STATE_CONNECTED_GLOBAL: u32 = 70;
const TYPE_ETHERNET: u32 = 1;
const TYPE_WIFI: u32 = 2;
const DEVICE_ACTIVATED: u32 = 100;
const ACTIVE_ACTIVATING: u32 = 1;
const ACTIVE_ACTIVATED: u32 = 2;
const AP_PRIVACY: u32 = 0x1;
const KEY_MGMT_PSK: u32 = 0x100;
const KEY_MGMT_8021X: u32 = 0x200;
const KEY_MGMT_SAE: u32 = 0x400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    Open,
    /// WPA or WPA2 with a password; `sae` for WPA3 Personal.
    Personal {
        sae: bool,
    },
    /// Enterprise, WEP, OWE: the bar does not join these; Settings does.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Link {
    Idle,
    Connecting,
    Connected,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: Vec<u8>,
    pub label: String,
    pub strength: u8,
    pub security: Security,
    pub access_point: String,
    pub link: Link,
    /// The active connection, to disconnect.
    pub active: Option<String>,
    /// A saved connection for this SSID, to activate without a password.
    pub saved: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wifi {
    pub device: String,
    pub enabled: bool,
    pub networks: Vec<Network>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vpn {
    pub connection: String,
    pub label: String,
    pub active: Option<String>,
    pub link: Link,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NetworkState {
    /// `None` without an Ethernet device; `Some(true)` when one is activated.
    pub wired: Option<bool>,
    pub wifi: Option<Wifi>,
    pub vpns: Vec<Vpn>,
    pub airplane: bool,
    /// A hardware switch blocks the radios (NetworkManager's `WirelessHardwareEnabled` is
    /// false): the on-screen display shows the block (doc_osd.md OD5, OD6). Beyond the plan's
    /// fields.
    pub hardware_blocked: bool,
    /// Counts the commands of the person that NetworkManager refused or did not answer: the
    /// state is published again after each, so a reader that sees this change knows its last
    /// action did not complete. Beyond the plan's fields, so the bar keeps its "action did
    /// not complete" note. Always 0 in the value of [`state`]; the model fills it in.
    pub refused: u32,
}

/// What the bar needs of a saved connection, from `GetSettings`. Never a secret:
/// `GetSettings` does not return them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionInfo {
    pub id: String,
    pub kind: String,
    pub ssid: Option<Vec<u8>>,
}

/// The reply of `Settings.Connection.GetSettings`, `a{sa{sv}}`.
pub fn connection_info(settings: &BTreeMap<String, Props>) -> Option<ConnectionInfo> {
    let connection = settings.get("connection")?;
    Some(ConnectionInfo {
        id: props::get_str(connection, "id")
            .unwrap_or_default()
            .to_owned(),
        kind: props::get_str(connection, "type")?.to_owned(),
        ssid: settings
            .get("802-11-wireless")
            .and_then(|wireless| props::get_bytes(wireless, "ssid")),
    })
}

pub fn security(flags: u32, wpa: u32, rsn: u32) -> Security {
    let keys = wpa | rsn;
    if keys & KEY_MGMT_8021X != 0 {
        Security::Other
    } else if keys & (KEY_MGMT_PSK | KEY_MGMT_SAE) != 0 {
        Security::Personal {
            sae: keys & KEY_MGMT_PSK == 0,
        }
    } else if keys == 0 && flags & AP_PRIVACY == 0 {
        Security::Open
    } else {
        Security::Other
    }
}

fn link(state: u32) -> Link {
    match state {
        ACTIVE_ACTIVATING => Link::Connecting,
        ACTIVE_ACTIVATED => Link::Connected,
        _ => Link::Idle,
    }
}

/// The active connections: connection path -> (active path, link).
fn active_connections(objects: &Objects, manager: &Props) -> BTreeMap<String, (String, Link)> {
    props::get_paths(manager, "ActiveConnections")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|active| {
            let props = props::lookup(objects, &active, ACTIVE)?;
            let connection = props::get_path(props, "Connection")?;
            let state = props::get_u32(props, "State").unwrap_or(0);
            Some((connection, (active, link(state))))
        })
        .collect()
}

fn device_type(objects: &Objects, device: &str) -> Option<u32> {
    props::get_u32(props::lookup(objects, device, DEVICE)?, "DeviceType")
}

fn networks(
    objects: &Objects,
    device: &str,
    connections: &BTreeMap<String, ConnectionInfo>,
    active: &BTreeMap<String, (String, Link)>,
) -> Vec<Network> {
    let saved_for = |ssid: &[u8]| {
        connections
            .iter()
            .find(|(_, info)| info.kind == "802-11-wireless" && info.ssid.as_deref() == Some(ssid))
            .map(|(path, _)| path.clone())
    };
    let Some(wireless) = props::lookup(objects, device, WIRELESS) else {
        return Vec::new();
    };
    let mut by_ssid: BTreeMap<Vec<u8>, Network> = BTreeMap::new();
    for access_point in props::get_paths(wireless, "AccessPoints").unwrap_or_default() {
        let Some(ap) = props::lookup(objects, &access_point, ACCESS_POINT) else {
            continue;
        };
        let Some(ssid) = props::get_bytes(ap, "Ssid").filter(|ssid| !ssid.is_empty()) else {
            continue;
        };
        let label = line(&String::from_utf8_lossy(&ssid), NAME_CHARS);
        if label.trim().is_empty() {
            continue;
        }
        let saved = saved_for(&ssid);
        let (active_path, link) = saved
            .as_ref()
            .and_then(|path| active.get(path))
            .map_or((None, Link::Idle), |(path, link)| {
                (Some(path.clone()), *link)
            });
        let network = Network {
            label,
            strength: props::get_u8(ap, "Strength").unwrap_or(0).min(100),
            security: security(
                props::get_u32(ap, "Flags").unwrap_or(0),
                props::get_u32(ap, "WpaFlags").unwrap_or(0),
                props::get_u32(ap, "RsnFlags").unwrap_or(0),
            ),
            access_point,
            link,
            active: active_path,
            saved,
            ssid: ssid.clone(),
        };
        // Several access points of one network: one row, the strongest.
        match by_ssid.get(&ssid) {
            Some(held) if held.strength >= network.strength => {}
            _ => {
                by_ssid.insert(ssid, network);
            }
        }
    }
    let mut networks: Vec<Network> = by_ssid.into_values().collect();
    networks.sort_by(|a, b| {
        b.link
            .cmp(&a.link)
            .then(b.strength.cmp(&a.strength))
            .then_with(|| a.label.cmp(&b.label))
    });
    networks.truncate(MAX_NETWORKS);
    networks
}

/// How far NetworkManager's manager `State` says the machine reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// `NM_STATE_CONNECTED_GLOBAL`, 70: connected, with full connectivity.
    Full,
    /// `NM_STATE_CONNECTED_LOCAL` or `NM_STATE_CONNECTED_SITE`, 50 or 60: connected, with no
    /// full connectivity.
    Limited,
    /// Any state below 50: not connected.
    Offline,
}

impl Reach {
    /// The reach of the manager's `State` `state`.
    pub fn of(state: u32) -> Reach {
        match state {
            STATE_CONNECTED_GLOBAL.. => Reach::Full,
            STATE_CONNECTED_LOCAL.. => Reach::Limited,
            _ => Reach::Offline,
        }
    }
}

/// How far the machine reaches, from NetworkManager's manager `State`, for a reader that shows
/// that and nothing else, and commands nothing (doc_lock_and_prompts.md, LP6): `None` until
/// NetworkManager answers, and while it is absent, so that no answer is never shown as not
/// connected. Only the manager's `State` is kept, mirrored on `connection` from `handle`'s
/// runtime: no device, access point, connection or secret is held, and there is no command
/// channel.
pub fn connected(handle: &Handle, connection: Connection) -> watch::Receiver<Option<Reach>> {
    let manager = mirror::spawn(
        handle,
        connection,
        NM,
        Source::Only(NM_PATH, NM, &["State"]),
    );
    mirror::map(handle, manager, |snapshot| {
        let manager = props::lookup(&snapshot.objects, NM_PATH, NM)?;
        props::get_u32(manager, "State").map(Reach::of)
    })
}

/// The module's state; `None` when NetworkManager is absent, and then the module hides.
pub fn state(
    objects: &Objects,
    connections: &BTreeMap<String, ConnectionInfo>,
) -> Option<NetworkState> {
    let manager = props::lookup(objects, NM_PATH, NM)?;
    let wireless_enabled = props::get_bool(manager, "WirelessEnabled").unwrap_or(false);
    let wwan_enabled = props::get_bool(manager, "WwanEnabled").unwrap_or(false);
    // Without the property no switch is known to block the radios.
    let hardware_enabled = props::get_bool(manager, "WirelessHardwareEnabled").unwrap_or(true);
    let devices = props::get_paths(manager, "Devices").unwrap_or_default();
    let active = active_connections(objects, manager);
    let wired: Vec<bool> = devices
        .iter()
        .filter(|device| device_type(objects, device) == Some(TYPE_ETHERNET))
        .map(|device| {
            props::lookup(objects, device, DEVICE).and_then(|props| props::get_u32(props, "State"))
                == Some(DEVICE_ACTIVATED)
        })
        .collect();
    let wifi = devices
        .iter()
        .find(|device| device_type(objects, device) == Some(TYPE_WIFI))
        .map(|device| Wifi {
            device: device.clone(),
            enabled: wireless_enabled,
            networks: if wireless_enabled {
                networks(objects, device, connections, &active)
            } else {
                Vec::new()
            },
        });
    let mut vpns: Vec<Vpn> = connections
        .iter()
        .filter(|(_, info)| info.kind == "vpn" || info.kind == "wireguard")
        .map(|(path, info)| {
            let (active_path, link) = active
                .get(path)
                .map_or((None, Link::Idle), |(active, link)| {
                    (Some(active.clone()), *link)
                });
            Vpn {
                connection: path.clone(),
                label: line(&info.id, NAME_CHARS),
                active: active_path,
                link,
            }
        })
        .filter(|vpn| !vpn.label.trim().is_empty())
        .collect();
    vpns.sort_by(|a, b| a.label.cmp(&b.label));
    vpns.truncate(MAX_NETWORKS);
    Some(NetworkState {
        wired: (!wired.is_empty()).then(|| wired.iter().any(|&on| on)),
        wifi,
        vpns,
        airplane: !wireless_enabled && !wwan_enabled,
        hardware_blocked: !hardware_enabled,
        refused: 0,
    })
}

pub fn signal_icon(strength: u8) -> &'static str {
    match strength {
        81.. => "network-wireless-signal-excellent-symbolic",
        56..=80 => "network-wireless-signal-good-symbolic",
        31..=55 => "network-wireless-signal-ok-symbolic",
        6..=30 => "network-wireless-signal-weak-symbolic",
        _ => "network-wireless-signal-none-symbolic",
    }
}

/// The module's icon: the best link wins, wired over Wi-Fi.
pub fn icon(state: &NetworkState) -> &'static str {
    if state.airplane {
        return "airplane-mode-symbolic";
    }
    if state.wired == Some(true) {
        return "network-wired-symbolic";
    }
    let best = state.wifi.as_ref().and_then(|wifi| {
        wifi.networks
            .iter()
            .find(|network| network.link != Link::Idle)
    });
    match (best, &state.wifi) {
        (Some(network), _) if network.link == Link::Connected => signal_icon(network.strength),
        (Some(_), _) => "network-wireless-acquiring-symbolic",
        (None, Some(wifi)) if !wifi.enabled => "network-wireless-disabled-symbolic",
        (None, Some(_)) => "network-wireless-offline-symbolic",
        (None, None) => "network-wired-disconnected-symbolic",
    }
}

/// `a{sa{sv}}`: the settings of a connection.
pub type Settings<'a> = HashMap<&'a str, HashMap<&'a str, Variant<'a>>>;

/// The settings of a network to join. A secured network gets its key management and no
/// password: NetworkManager asks the session's secret agent for it.
pub fn wifi_settings(network: &Network) -> Settings<'_> {
    let mut settings = Settings::new();
    settings.insert(
        "connection",
        HashMap::from([
            ("type", Variant::from("802-11-wireless")),
            ("id", Variant::from(network.label.as_str())),
        ]),
    );
    settings.insert(
        "802-11-wireless",
        HashMap::from([
            ("ssid", Variant::from(Array::from(network.ssid.clone()))),
            ("mode", Variant::from("infrastructure")),
        ]),
    );
    if let Security::Personal { sae } = network.security {
        let key_mgmt = if sae { "sae" } else { "wpa-psk" };
        settings.insert(
            SECURITY_SETTING,
            HashMap::from([("key-mgmt", Variant::from(key_mgmt))]),
        );
    }
    settings
}

/// The arguments of `AddAndActivateConnection`, `(a{sa{sv}}oo)`.
pub fn add_and_activate<'a>(
    network: &'a Network,
    device: &'a str,
) -> Option<(Settings<'a>, ObjectPath<'a>, ObjectPath<'a>)> {
    Some((
        wifi_settings(network),
        ObjectPath::try_from(device).ok()?,
        ObjectPath::try_from(network.access_point.as_str()).ok()?,
    ))
}

/// The arguments of `ActivateConnection`, `(ooo)`. A VPN passes `/` for the device and the
/// specific object: NetworkManager picks them.
pub fn activate<'a>(
    connection: &'a str,
    device: &'a str,
    specific: &'a str,
) -> Option<(ObjectPath<'a>, ObjectPath<'a>, ObjectPath<'a>)> {
    Some((
        ObjectPath::try_from(connection).ok()?,
        ObjectPath::try_from(device).ok()?,
        ObjectPath::try_from(specific).ok()?,
    ))
}

/// The arguments of `DeactivateConnection`, `(o)`.
pub fn deactivate(active: &str) -> Option<(ObjectPath<'_>,)> {
    Some((ObjectPath::try_from(active).ok()?,))
}

/// What the person can ask of NetworkManager.
#[derive(Debug)]
pub enum NetworkCommand {
    /// The Wi-Fi radio.
    Wireless(bool),
    /// Airplane mode: every radio off, NetworkManager's Wi-Fi and mobile broadband and BlueZ's
    /// adapters. Leaving it turns on NetworkManager's two, and the adapters that this model
    /// turned off. Each radio is asked whatever the others answer; any failure is counted.
    Airplane(bool),
    /// Adds the network and activates it, on the Wi-Fi device of the last state. A secured
    /// network's password is asked by the session's secret agent, never carried here.
    Join {
        network: Network,
    },
    Activate {
        connection: String,
        device: String,
        specific: String,
    },
    Deactivate(String),
    /// A new scan on the Wi-Fi device of the last state, as a page that lists the networks
    /// opens. The person asked for nothing that a refusal leaves undone, so none is counted.
    Scan,
    /// The settings of a saved connection, read now; `None` when they cannot be read.
    Details(String, oneshot::Sender<Option<ConnectionInfo>>),
}

/// Starts the model on `handle`'s runtime. The state receiver holds `None` until
/// NetworkManager is on the bus, and again while there is no system bus. Commands wait in an
/// unbounded queue and run one at a time; one sent while the bus is gone is refused, and a send
/// fails only when the model has ended.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
) -> (
    watch::Receiver<Option<NetworkState>>,
    mpsc::UnboundedSender<NetworkCommand>,
) {
    let (published, rx) = watch::channel(None);
    let (commands, command_rx) = mpsc::unbounded_channel();
    let model = handle.clone();
    handle.spawn(async move {
        let mut client = Client::new(buses, Bus::System, command_rx);
        let mut refused: u32 = 0;
        // Kept across the connections: airplane mode can be left after the bus came back.
        let adapters = airplane::Adapters::default();
        loop {
            match client.connect().await {
                Next::Connection(connection) => {
                    let goes_on = run(
                        &model,
                        connection,
                        &published,
                        &mut client,
                        &mut refused,
                        &adapters,
                    );
                    if !goes_on.await {
                        return;
                    }
                    tracing::warn!("the system bus closed; the network module is hidden");
                    published.send_replace(None);
                }
                // A question gets no answer: its reply is dropped with it.
                Next::Refused(command) => {
                    refused = refused.saturating_add(u32::from(counts(&command)));
                }
                Next::Away => {}
                Next::Ended => return,
            }
        }
    });
    (rx, commands)
}

/// Whether a failure of `command` is the person's action not completing.
fn counts(command: &NetworkCommand) -> bool {
    !matches!(command, NetworkCommand::Details(..) | NetworkCommand::Scan)
}

/// A command being carried out.
type Running = Pin<Box<dyn Future<Output = zbus::Result<()>> + Send>>;

/// The model on one connection: whether it goes on with a new one, once this one closed.
async fn run(
    handle: &Handle,
    connection: Connection,
    published: &watch::Sender<Option<NetworkState>>,
    client: &mut Client<NetworkCommand>,
    refused: &mut u32,
    adapters: &airplane::Adapters,
) -> bool {
    let mut nm = mirror::spawn(handle, connection.clone(), NM, Source::Managed(NM_ROOT));
    // The reads of the profiles, for the current owner: dropping the set ends them.
    let mut reads: JoinSet<(String, Option<ConnectionInfo>)> = JoinSet::new();
    // The settings of each saved profile, read once: they tell a saved network from a new one,
    // and name the VPNs. `asked` keeps the profiles whose read was started in this generation,
    // answered or not, so that a profile of another user, which answers PermissionDenied each
    // time, is not asked again at every change of the mirror.
    // ponytail: read once per profile; follow Settings.Connection's Updated signal if renamed
    // profiles must show their new name without a restart of NetworkManager.
    let mut connections: BTreeMap<String, ConnectionInfo> = BTreeMap::new();
    let mut asked: BTreeSet<String> = BTreeSet::new();
    let mut waiting: VecDeque<NetworkCommand> = VecDeque::new();
    // Whether a failure counts as refused, and the call.
    let mut running: Option<(bool, Running)> = None;
    let mut seen = 0;
    loop {
        tokio::select! {
            changed = nm.changed() => if changed.is_err() {
                let lost = waiting.iter().map(counts).chain(running.map(|(counts, _)| counts));
                let lost = lost.fold(0, |lost: u32, counts| lost.saturating_add(u32::from(counts)));
                *refused = refused.saturating_add(lost);
                return true;
            },
            command = client.command() => match command {
                Some(command) => waiting.push_back(command),
                None => return false,
            },
            Some(Ok((path, info))) = reads.join_next() => {
                if let Some(info) = info {
                    connections.insert(path, info);
                }
            }
            result = async {
                match running.as_mut() {
                    Some((_, call)) => call.await,
                    None => std::future::pending().await,
                }
            }, if running.is_some() => {
                let counts = running.take().is_some_and(|(counts, _)| counts);
                if let Err(err) = result {
                    tracing::warn!(error = %err, "NetworkManager or BlueZ refused or did not answer");
                    if counts {
                        *refused = refused.saturating_add(1);
                    }
                }
            }
        }
        let (owner, generation, profiles) = {
            let snapshot = nm.borrow();
            (
                snapshot.owner.clone(),
                snapshot.generation,
                snapshot
                    .objects
                    .iter()
                    .filter(|(_, interfaces)| interfaces.contains_key(SETTINGS_CONNECTION))
                    .map(|(path, _)| path.clone())
                    .collect::<Vec<_>>(),
            )
        };
        if generation != seen {
            seen = generation;
            // A new owner of NetworkManager knows nothing of the profiles read from the old one.
            reads = JoinSet::new();
            connections.clear();
            asked.clear();
        }
        connections.retain(|path, _| profiles.contains(path));
        asked.retain(|path| profiles.contains(path));
        if let Some(owner) = &owner {
            for path in &profiles {
                if !connections.contains_key(path) && asked.insert(path.clone()) {
                    let (connection, owner, path) =
                        (connection.clone(), owner.clone(), path.clone());
                    let read = async move {
                        let read = || read_info(&connection, &owner, &path);
                        let info = retry::retried(read).await.flatten();
                        if info.is_none() {
                            tracing::warn!(
                                path,
                                "a NetworkManager profile has unreadable settings; it is not listed"
                            );
                        }
                        (path, info)
                    };
                    reads.spawn_on(read, handle);
                }
            }
        }
        let current = state(&nm.borrow().objects, &connections);
        if running.is_none() {
            if let Some(command) = waiting.pop_front() {
                let context = Context {
                    connection: connection.clone(),
                    owner: owner.clone(),
                    device: current
                        .as_ref()
                        .and_then(|state| state.wifi.as_ref())
                        .map(|wifi| wifi.device.clone()),
                    adapters: adapters.clone(),
                };
                let counted = counts(&command);
                running = Some((
                    counted,
                    Box::pin(async move { command_of(&context, command).await }),
                ));
            }
        }
        let next = current.map(|state| NetworkState {
            refused: *refused,
            ..state
        });
        published.send_if_modified(|state| {
            let changed = *state != next;
            *state = next;
            changed
        });
    }
}

/// What a job needs of the world as it was when the job started.
struct Context {
    connection: Connection,
    owner: Option<String>,
    /// The Wi-Fi device a join goes to.
    device: Option<String>,
    adapters: airplane::Adapters,
}

pub(crate) fn no_answer<T>(
    result: Result<zbus::Result<T>, tokio::time::error::Elapsed>,
) -> zbus::Result<T> {
    result.unwrap_or_else(|_| Err(zbus::Error::Failure("no answer in time".into())))
}

pub(crate) fn failure(why: &str) -> zbus::Error {
    zbus::Error::Failure(why.to_owned())
}

/// Whether the error `name` is a refusal to this user, from NetworkManager or from the bus.
fn denied(name: &str) -> bool {
    name.ends_with(".PermissionDenied") || name.ends_with(".AccessDenied")
}

/// The settings of the profile at `path`; `Some(None)` when they cannot be read however often
/// they are asked for: a profile of another user, or settings that do not decode. `None` when
/// NetworkManager failed or did not answer.
async fn read_info(
    connection: &Connection,
    owner: &str,
    path: &str,
) -> Option<Option<ConnectionInfo>> {
    let call = connection.call_method(
        Some(owner),
        path,
        Some(SETTINGS_CONNECTION),
        "GetSettings",
        &(),
    );
    let reply: Message = match no_answer(timeout(TIMEOUT, call).await) {
        Ok(reply) => reply,
        Err(zbus::Error::MethodError(name, ..)) if denied(&name) => return Some(None),
        Err(_) => return None,
    };
    let settings = reply.body().deserialize::<BTreeMap<String, Props>>().ok();
    Some(settings.and_then(|settings| connection_info(&settings)))
}

impl Context {
    async fn set_manager(&self, property: &str, on: bool) -> zbus::Result<()> {
        let args = (NM, property, Variant::from(on));
        let call = async {
            Proxy::new(&self.connection, NM, NM_PATH, props::PROPERTIES)
                .await?
                .call_with_flags::<_, _, ()>("Set", MethodFlags::ALLOW_INTERACTIVE_AUTH, &args)
                .await
        };
        no_answer(timeout(TIMEOUT, call).await).map(|_| ())
    }
}

async fn command_of(context: &Context, command: NetworkCommand) -> zbus::Result<()> {
    match command {
        NetworkCommand::Wireless(on) => context.set_manager("WirelessEnabled", on).await,
        NetworkCommand::Airplane(on) => {
            if on {
                airplane::starting(&context.connection, &context.adapters).await;
            }
            let wireless = context.set_manager("WirelessEnabled", !on).await;
            let wwan = context.set_manager("WwanEnabled", !on).await;
            if on && wireless.is_ok() && wwan.is_ok() {
                airplane::started(&context.adapters);
            }
            let bluetooth = airplane::bluetooth(&context.connection, &context.adapters, on).await;
            wireless.and(wwan).and(bluetooth)
        }
        NetworkCommand::Join { network } => {
            let device = context
                .device
                .as_deref()
                .ok_or_else(|| failure("no Wi-Fi device"))?;
            let args =
                add_and_activate(&network, device).ok_or_else(|| failure("not an object path"))?;
            let call = async {
                Proxy::new(&context.connection, NM, NM_PATH, NM)
                    .await?
                    .call_with_flags::<_, _, (OwnedObjectPath, OwnedObjectPath)>(
                        "AddAndActivateConnection",
                        MethodFlags::ALLOW_INTERACTIVE_AUTH,
                        &args,
                    )
                    .await
            };
            no_answer(timeout(INTERACTIVE_TIMEOUT, call).await).map(|_| ())
        }
        NetworkCommand::Activate {
            connection,
            device,
            specific,
        } => {
            let args = activate(&connection, &device, &specific)
                .ok_or_else(|| failure("not an object path"))?;
            let call = async {
                Proxy::new(&context.connection, NM, NM_PATH, NM)
                    .await?
                    .call_with_flags::<_, _, OwnedObjectPath>(
                        "ActivateConnection",
                        MethodFlags::ALLOW_INTERACTIVE_AUTH,
                        &args,
                    )
                    .await
            };
            no_answer(timeout(INTERACTIVE_TIMEOUT, call).await).map(|_| ())
        }
        NetworkCommand::Deactivate(active) => {
            let args = deactivate(&active).ok_or_else(|| failure("not an object path"))?;
            let call = async {
                Proxy::new(&context.connection, NM, NM_PATH, NM)
                    .await?
                    .call_with_flags::<_, _, ()>(
                        "DeactivateConnection",
                        MethodFlags::ALLOW_INTERACTIVE_AUTH,
                        &args,
                    )
                    .await
            };
            no_answer(timeout(INTERACTIVE_TIMEOUT, call).await).map(|_| ())
        }
        NetworkCommand::Scan => {
            let device = context
                .device
                .as_deref()
                .ok_or_else(|| failure("no Wi-Fi device"))?;
            // The person asked for no scan, so none may ask them for a password.
            let body = (HashMap::<&str, Variant>::new(),);
            let call = context.connection.call_method(
                Some(NM),
                device,
                Some(WIRELESS),
                "RequestScan",
                &body,
            );
            no_answer(timeout(TIMEOUT, call).await).map(|_| ())
        }
        NetworkCommand::Details(path, reply) => {
            let info = match &context.owner {
                Some(owner) => read_info(&context.connection, owner, &path).await.flatten(),
                None => None,
            };
            // The asker has stopped waiting when the send fails.
            reply.send(info).ok();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::runtime::Handle;
    use zbus::message::Header;
    use zbus::Connection;
    use zbus::{Array, ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

    use super::*;
    use crate::testbus::{self, TestBus};

    fn owned(value: Variant<'_>) -> OwnedVariant {
        value.try_to_owned().expect("owned value")
    }

    fn ops(paths: &[&str]) -> Variant<'static> {
        Variant::from(Array::from(
            paths
                .iter()
                .map(|path| ObjectPath::try_from(path.to_string()).expect("path"))
                .collect::<Vec<_>>(),
        ))
    }

    fn bytes(data: &[u8]) -> Variant<'static> {
        Variant::from(Array::from(data.to_vec()))
    }

    fn op(path: &str) -> Variant<'static> {
        Variant::from(ObjectPath::try_from(path.to_string()).expect("path"))
    }

    fn map(pairs: Vec<(&str, Variant<'_>)>) -> Props {
        pairs
            .into_iter()
            .map(|(name, value)| (name.to_owned(), owned(value)))
            .collect()
    }

    fn add(objects: &mut Objects, path: &str, interface: &str, pairs: Vec<(&str, Variant<'_>)>) {
        objects
            .entry(path.to_owned())
            .or_default()
            .insert(interface.to_owned(), map(pairs));
    }

    fn ap(objects: &mut Objects, path: &str, ssid: &[u8], strength: u8, rsn: u32) {
        add(
            objects,
            path,
            ACCESS_POINT,
            vec![
                ("Ssid", bytes(ssid)),
                ("Strength", Variant::from(strength)),
                ("Flags", Variant::from(u32::from(rsn != 0))),
                ("WpaFlags", Variant::from(0u32)),
                ("RsnFlags", Variant::from(rsn)),
            ],
        );
    }

    /// A manager with a wired device, a Wi-Fi device and the access points `aps`.
    fn world(aps: &[&str], active: &[&str], wireless: bool) -> Objects {
        let mut objects = Objects::new();
        add(
            &mut objects,
            NM_PATH,
            NM,
            vec![
                ("WirelessEnabled", Variant::from(wireless)),
                ("WwanEnabled", Variant::from(false)),
                ("Devices", ops(&["/d/eth0", "/d/wlan0"])),
                ("ActiveConnections", ops(active)),
            ],
        );
        add(
            &mut objects,
            "/d/eth0",
            DEVICE,
            vec![
                ("DeviceType", Variant::from(1u32)),
                ("State", Variant::from(100u32)),
            ],
        );
        add(
            &mut objects,
            "/d/wlan0",
            DEVICE,
            vec![
                ("DeviceType", Variant::from(2u32)),
                ("State", Variant::from(30u32)),
            ],
        );
        add(
            &mut objects,
            "/d/wlan0",
            WIRELESS,
            vec![("AccessPoints", ops(aps))],
        );
        objects
    }

    fn saved(ssid: &[u8]) -> ConnectionInfo {
        ConnectionInfo {
            id: String::from_utf8_lossy(ssid).into_owned(),
            kind: "802-11-wireless".into(),
            ssid: Some(ssid.to_vec()),
        }
    }

    #[test]
    fn no_manager_no_module() {
        assert_eq!(state(&Objects::new(), &BTreeMap::new()), None);
    }

    #[test]
    fn the_active_network_comes_first_then_the_strongest() {
        let mut objects = world(&["/ap/1", "/ap/2", "/ap/3"], &["/active/1"], true);
        ap(&mut objects, "/ap/1", b"Cafe", 60, 0);
        ap(&mut objects, "/ap/2", b"Home", 40, KEY_MGMT_PSK);
        ap(&mut objects, "/ap/3", b"Lab", 90, KEY_MGMT_PSK);
        add(
            &mut objects,
            "/active/1",
            ACTIVE,
            vec![("Connection", op("/s/1")), ("State", Variant::from(2u32))],
        );
        let connections = BTreeMap::from([("/s/1".to_owned(), saved(b"Home"))]);
        let state = state(&objects, &connections).unwrap();
        assert_eq!(state.wired, Some(true));
        assert_eq!(state.refused, 0);
        let wifi = state.wifi.unwrap();
        let labels: Vec<_> = wifi.networks.iter().map(|n| n.label.as_str()).collect();
        assert_eq!(labels, ["Home", "Lab", "Cafe"]);
        assert_eq!(wifi.networks[0].link, Link::Connected);
        assert_eq!(wifi.networks[0].active.as_deref(), Some("/active/1"));
        assert_eq!(wifi.networks[0].saved.as_deref(), Some("/s/1"));
        assert_eq!(wifi.networks[2].security, Security::Open);
    }

    #[test]
    fn a_hostile_ssid_is_sanitised_and_an_empty_one_is_left_out() {
        let mut objects = world(&["/ap/1", "/ap/2", "/ap/3"], &[], true);
        ap(&mut objects, "/ap/1", b"\xffEvil\xe2\x80\xaeNet\n", 50, 0);
        ap(&mut objects, "/ap/2", b"", 99, 0);
        ap(&mut objects, "/ap/3", b"\x07\x1b\n", 98, 0);
        let networks = state(&objects, &BTreeMap::new())
            .unwrap()
            .wifi
            .unwrap()
            .networks;
        assert_eq!(networks.len(), 1);
        assert_eq!(networks[0].label, "\u{fffd}EvilNet");
        assert_eq!(networks[0].ssid, b"\xffEvil\xe2\x80\xaeNet\n");
    }

    #[test]
    fn the_list_is_bounded() {
        let names: Vec<String> = (0..1000).map(|n| format!("/ap/{n}")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut objects = world(&refs, &[], true);
        for (n, path) in names.iter().enumerate() {
            ap(
                &mut objects,
                path,
                format!("net{n}").as_bytes(),
                (n % 100) as u8,
                0,
            );
        }
        let long = "x".repeat(500);
        ap(&mut objects, "/ap/0", long.as_bytes(), 100, 0);
        let networks = state(&objects, &BTreeMap::new())
            .unwrap()
            .wifi
            .unwrap()
            .networks;
        assert_eq!(networks.len(), MAX_NETWORKS);
        assert_eq!(networks[0].label.chars().count(), NAME_CHARS);
    }

    #[test]
    fn duplicates_keep_the_strongest_access_point() {
        let mut objects = world(&["/ap/1", "/ap/2"], &[], true);
        ap(&mut objects, "/ap/1", b"Mesh", 30, 0);
        ap(&mut objects, "/ap/2", b"Mesh", 70, 0);
        let networks = state(&objects, &BTreeMap::new())
            .unwrap()
            .wifi
            .unwrap()
            .networks;
        assert_eq!(networks.len(), 1);
        assert_eq!(
            (networks[0].access_point.as_str(), networks[0].strength),
            ("/ap/2", 70)
        );
    }

    #[test]
    fn security_from_the_flags() {
        assert_eq!(security(0, 0, 0), Security::Open);
        assert_eq!(
            security(1, 0, KEY_MGMT_PSK),
            Security::Personal { sae: false }
        );
        assert_eq!(
            security(1, KEY_MGMT_PSK, 0),
            Security::Personal { sae: false }
        );
        assert_eq!(
            security(1, 0, KEY_MGMT_SAE),
            Security::Personal { sae: true }
        );
        assert_eq!(
            security(1, 0, KEY_MGMT_PSK | KEY_MGMT_SAE),
            Security::Personal { sae: false }
        );
        assert_eq!(security(1, 0, KEY_MGMT_8021X), Security::Other);
        assert_eq!(security(1, 0, 0), Security::Other, "WEP");
    }

    #[test]
    fn airplane_is_both_radios_off_and_hides_the_list() {
        let mut objects = world(&["/ap/1"], &[], false);
        ap(&mut objects, "/ap/1", b"Cafe", 60, 0);
        let state = state(&objects, &BTreeMap::new()).unwrap();
        assert!(state.airplane);
        assert!(state.wifi.as_ref().unwrap().networks.is_empty());
        assert_eq!(icon(&state), "airplane-mode-symbolic");
    }

    #[test]
    fn vpns_come_from_the_saved_connections() {
        let mut objects = world(&[], &["/active/9"], true);
        add(
            &mut objects,
            "/active/9",
            ACTIVE,
            vec![("Connection", op("/s/9")), ("State", Variant::from(1u32))],
        );
        let connections = BTreeMap::from([
            (
                "/s/9".to_owned(),
                ConnectionInfo {
                    id: "Office\u{202e}VPN".into(),
                    kind: "vpn".into(),
                    ssid: None,
                },
            ),
            (
                "/s/8".to_owned(),
                ConnectionInfo {
                    id: "Home WG".into(),
                    kind: "wireguard".into(),
                    ssid: None,
                },
            ),
            ("/s/7".to_owned(), saved(b"Cafe")),
        ]);
        let vpns = state(&objects, &connections).unwrap().vpns;
        assert_eq!(vpns.len(), 2);
        assert_eq!(
            (vpns[0].label.as_str(), vpns[0].link),
            ("Home WG", Link::Idle)
        );
        assert_eq!(
            (vpns[1].label.as_str(), vpns[1].link),
            ("OfficeVPN", Link::Connecting)
        );
        assert_eq!(vpns[1].active.as_deref(), Some("/active/9"));
    }

    #[test]
    fn a_property_of_the_wrong_type_reads_as_absent_instead_of_panicking() {
        let mut objects = world(&["/ap/1", "/ap/2"], &[], true);
        add(
            &mut objects,
            NM_PATH,
            NM,
            vec![
                ("WirelessEnabled", Variant::from("yes")),
                ("Devices", Variant::from(7u32)),
            ],
        );
        add(
            &mut objects,
            "/ap/1",
            ACCESS_POINT,
            vec![
                ("Ssid", Variant::from("text")),
                ("Strength", Variant::from("x")),
            ],
        );
        let state = state(&objects, &BTreeMap::new()).unwrap();
        assert!(state.wifi.is_none() && state.wired.is_none() && state.airplane);
        // With the devices readable again, an access point of the wrong type is skipped.
        let mut objects = world(&["/ap/1"], &[], true);
        add(
            &mut objects,
            "/ap/1",
            ACCESS_POINT,
            vec![("Ssid", Variant::from("text"))],
        );
        let wifi = state_wifi(&objects);
        assert!(wifi.networks.is_empty());
    }

    fn state_wifi(objects: &Objects) -> Wifi {
        state(objects, &BTreeMap::new()).unwrap().wifi.unwrap()
    }

    #[test]
    fn the_settings_carry_the_ssid_as_bytes_and_the_key_management_but_never_a_key() {
        let mut network = Network {
            ssid: b"Lab\xff".to_vec(),
            label: "Lab\u{fffd}".into(),
            strength: 80,
            security: Security::Personal { sae: true },
            access_point: "/ap/1".into(),
            link: Link::Idle,
            active: None,
            saved: None,
        };
        let (settings, device, access_point) = add_and_activate(&network, "/d/wlan0").unwrap();
        assert_eq!(
            (device.as_str(), access_point.as_str()),
            ("/d/wlan0", "/ap/1")
        );
        assert_eq!(
            Vec::<u8>::try_from(settings["802-11-wireless"]["ssid"].clone()).unwrap(),
            b"Lab\xff"
        );
        assert_eq!(
            String::try_from(settings[SECURITY_SETTING]["key-mgmt"].clone()).unwrap(),
            "sae"
        );
        // The secret agent asks for the password once NetworkManager needs it.
        assert_eq!(settings[SECURITY_SETTING].len(), 1, "no psk");
        network.security = Security::Personal { sae: false };
        let (wpa2, _, _) = add_and_activate(&network, "/d/wlan0").unwrap();
        assert_eq!(
            String::try_from(wpa2[SECURITY_SETTING]["key-mgmt"].clone()).unwrap(),
            "wpa-psk"
        );
        network.security = Security::Open;
        let (open, _, _) = add_and_activate(&network, "/d/wlan0").unwrap();
        assert!(!open.contains_key(SECURITY_SETTING));
        assert_eq!(open.len(), 2, "connection and 802-11-wireless only");
        assert!(activate("/s/1", "/", "/").is_some());
        assert!(deactivate("bad path").is_none());
    }

    // ---- the model, against a NetworkManager on a private bus ----

    const ETH: &str = "/org/freedesktop/NetworkManager/Devices/1";
    const WLAN: &str = "/org/freedesktop/NetworkManager/Devices/2";
    const AP_HOME: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";
    const AP_LAB: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";
    const SAVED: &str = "/org/freedesktop/NetworkManager/Settings/1";
    const BROKEN: &str = "/org/freedesktop/NetworkManager/Settings/2";
    const ACTIVE_PATH: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";

    /// What the fake NetworkManager saw.
    #[derive(Default)]
    struct Log {
        calls: Vec<String>,
        /// The identifier of each agent registration: there must be none.
        registered: Vec<String>,
        get_settings: HashMap<String, u32>,
        /// `GetSettings` of `SAVED` fails the first time, as from a service not ready yet.
        late: bool,
        /// Ssid, key-mgmt and psk of each `AddAndActivateConnection`.
        joined: Vec<(Vec<u8>, Option<String>, Option<String>)>,
        /// `DeactivateConnection` is refused.
        refuse_deactivate: bool,
        /// Methods and property sets that came with the interactive-authorisation flag.
        interactive: Vec<String>,
        /// ... and those that came without.
        plain: Vec<String>,
    }

    type Shared = Arc<Mutex<Log>>;

    fn note(log: &Shared, line: String) {
        log.lock().unwrap().calls.push(line);
    }

    fn flag(log: &Shared, header: &Header<'_>, what: &str) {
        let interactive = header
            .primary()
            .flags()
            .contains(zbus::message::Flags::ALLOW_INTERACTIVE_AUTH);
        let mut log = log.lock().unwrap();
        if interactive {
            &mut log.interactive
        } else {
            &mut log.plain
        }
        .push(what.to_owned());
    }

    struct FakeManager {
        wireless: bool,
        wwan: bool,
        /// The hardware switch lets the radios on.
        hardware: bool,
        log: Shared,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager")]
    impl FakeManager {
        fn add_and_activate_connection(
            &self,
            connection: HashMap<String, HashMap<String, OwnedVariant>>,
            device: ObjectPath<'_>,
            specific: ObjectPath<'_>,
            #[zbus(header)] header: Header<'_>,
        ) -> (OwnedObjectPath, OwnedObjectPath) {
            flag(&self.log, &header, "AddAndActivateConnection");
            let wireless = connection.get("802-11-wireless");
            let security = connection.get(SECURITY_SETTING);
            let text = |props: Option<&HashMap<String, OwnedVariant>>, key: &str| {
                props
                    .and_then(|props| props.get(key))
                    .and_then(|value| String::try_from(value.try_clone().ok()?).ok())
            };
            let ssid = wireless
                .and_then(|props| props.get("ssid"))
                .and_then(|value| Vec::<u8>::try_from(value.try_clone().ok()?).ok())
                .unwrap_or_default();
            let mut log = self.log.lock().unwrap();
            log.joined
                .push((ssid, text(security, "key-mgmt"), text(security, "psk")));
            log.calls
                .push(format!("AddAndActivateConnection {device} {specific}"));
            (
                OwnedObjectPath::try_from("/org/freedesktop/NetworkManager/Settings/9")
                    .expect("path"),
                OwnedObjectPath::try_from(ACTIVE_PATH).expect("path"),
            )
        }
        fn activate_connection(
            &self,
            connection: ObjectPath<'_>,
            device: ObjectPath<'_>,
            specific: ObjectPath<'_>,
            #[zbus(header)] header: Header<'_>,
        ) -> OwnedObjectPath {
            flag(&self.log, &header, "ActivateConnection");
            note(
                &self.log,
                format!("ActivateConnection {connection} {device} {specific}"),
            );
            OwnedObjectPath::try_from(ACTIVE_PATH).expect("path")
        }
        fn deactivate_connection(
            &self,
            active: ObjectPath<'_>,
            #[zbus(header)] header: Header<'_>,
        ) -> zbus::fdo::Result<()> {
            flag(&self.log, &header, "DeactivateConnection");
            note(&self.log, format!("DeactivateConnection {active}"));
            if self.log.lock().unwrap().refuse_deactivate {
                return Err(zbus::fdo::Error::Failed("refused".into()));
            }
            Ok(())
        }
        #[zbus(property)]
        fn wireless_enabled(&self) -> bool {
            self.wireless
        }
        #[zbus(property)]
        fn set_wireless_enabled(&mut self, on: bool, #[zbus(header)] header: Option<Header<'_>>) {
            if let Some(header) = header {
                flag(&self.log, &header, "WirelessEnabled");
            }
            note(&self.log, format!("WirelessEnabled {on}"));
            self.wireless = on;
        }
        #[zbus(property)]
        fn wwan_enabled(&self) -> bool {
            self.wwan
        }
        #[zbus(property)]
        fn wireless_hardware_enabled(&self) -> bool {
            self.hardware
        }
        #[zbus(property)]
        fn set_wwan_enabled(&mut self, on: bool) {
            note(&self.log, format!("WwanEnabled {on}"));
            self.wwan = on;
        }
        #[zbus(property)]
        fn devices(&self) -> Vec<OwnedObjectPath> {
            [ETH, WLAN]
                .map(|path| OwnedObjectPath::try_from(path).expect("path"))
                .to_vec()
        }
        #[zbus(property)]
        fn active_connections(&self) -> Vec<OwnedObjectPath> {
            Vec::new()
        }
    }

    struct FakeDevice {
        kind: u32,
        state: u32,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
    impl FakeDevice {
        #[zbus(property)]
        fn device_type(&self) -> u32 {
            self.kind
        }
        #[zbus(property)]
        fn state(&self) -> u32 {
            self.state
        }
    }

    struct FakeWireless {
        log: Shared,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Device.Wireless")]
    impl FakeWireless {
        /// Refused, as NetworkManager refuses a scan that comes too soon after another.
        fn request_scan(
            &self,
            options: HashMap<String, OwnedVariant>,
            #[zbus(header)] header: Header<'_>,
        ) -> zbus::fdo::Result<()> {
            flag(&self.log, &header, "RequestScan");
            note(&self.log, format!("RequestScan {}", options.len()));
            Err(zbus::fdo::Error::Failed("not allowed yet".into()))
        }
        #[zbus(property)]
        fn access_points(&self) -> Vec<OwnedObjectPath> {
            [AP_HOME, AP_LAB]
                .map(|path| OwnedObjectPath::try_from(path).expect("path"))
                .to_vec()
        }
    }

    struct FakeAccessPoint {
        ssid: &'static [u8],
        strength: u8,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.AccessPoint")]
    impl FakeAccessPoint {
        #[zbus(property)]
        fn ssid(&self) -> Vec<u8> {
            self.ssid.to_vec()
        }
        #[zbus(property)]
        fn strength(&self) -> u8 {
            self.strength
        }
        #[zbus(property)]
        fn flags(&self) -> u32 {
            1
        }
        #[zbus(property)]
        fn wpa_flags(&self) -> u32 {
            0
        }
        #[zbus(property)]
        fn rsn_flags(&self) -> u32 {
            KEY_MGMT_PSK
        }
    }

    struct FakeSettings {
        path: &'static str,
        fail: bool,
        log: Shared,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
    impl FakeSettings {
        fn get_settings(
            &self,
        ) -> zbus::fdo::Result<HashMap<String, HashMap<String, OwnedVariant>>> {
            let mut log = self.log.lock().unwrap();
            *log.get_settings.entry(self.path.to_owned()).or_default() += 1;
            if self.path == SAVED && std::mem::take(&mut log.late) {
                return Err(zbus::fdo::Error::Failed("not ready".into()));
            }
            if self.fail {
                return Err(zbus::fdo::Error::AccessDenied("another user's".into()));
            }
            Ok(HashMap::from([
                (
                    "connection".to_owned(),
                    HashMap::from([
                        ("id".to_owned(), owned(Variant::from("Home"))),
                        ("type".to_owned(), owned(Variant::from("802-11-wireless"))),
                    ]),
                ),
                (
                    "802-11-wireless".to_owned(),
                    HashMap::from([("ssid".to_owned(), owned(bytes(b"Home")))]),
                ),
            ]))
        }
    }

    struct FakeAgentManager {
        log: Shared,
    }

    #[zbus::interface(name = "org.freedesktop.NetworkManager.AgentManager")]
    impl FakeAgentManager {
        fn register_with_capabilities(&self, identifier: String, _capabilities: u32) {
            self.log.lock().unwrap().registered.push(identifier);
        }
        fn register(&self, identifier: String) {
            self.log.lock().unwrap().registered.push(identifier);
        }
    }

    /// NetworkManager with a wired device, a Wi-Fi device with the access points `Home` (40)
    /// and `Lab` (90), a readable saved profile for `Home` and one that refuses `GetSettings`.
    async fn serve(bus: &TestBus, log: &Shared) -> Connection {
        let build = bus
            .builder()
            .serve_at("/org/freedesktop", zbus::fdo::ObjectManager)
            .serve_at(
                NM_PATH,
                FakeManager {
                    wireless: true,
                    wwan: true,
                    hardware: true,
                    log: log.clone(),
                },
            )
            .serve_at(
                "/org/freedesktop/NetworkManager/AgentManager",
                FakeAgentManager { log: log.clone() },
            )
            .serve_at(
                ETH,
                FakeDevice {
                    kind: 1,
                    state: 100,
                },
            )
            .serve_at(WLAN, FakeDevice { kind: 2, state: 30 })
            .serve_at(WLAN, FakeWireless { log: log.clone() })
            .serve_at(
                AP_HOME,
                FakeAccessPoint {
                    ssid: b"Home",
                    strength: 40,
                },
            )
            .serve_at(
                AP_LAB,
                FakeAccessPoint {
                    ssid: b"Lab",
                    strength: 90,
                },
            )
            .serve_at(
                SAVED,
                FakeSettings {
                    path: SAVED,
                    fail: false,
                    log: log.clone(),
                },
            )
            .serve_at(
                BROKEN,
                FakeSettings {
                    path: BROKEN,
                    fail: true,
                    log: log.clone(),
                },
            )
            .name(NM)
            .build();
        tokio::time::timeout(testbus::WAIT, build)
            .await
            .expect("NetworkManager connected in time")
            .expect("NetworkManager")
    }

    type States = watch::Receiver<Option<NetworkState>>;

    async fn wait_for(rx: &mut States, predicate: impl Fn(&NetworkState) -> bool) -> NetworkState {
        tokio::time::timeout(
            testbus::WAIT,
            rx.wait_for(|state| state.as_ref().is_some_and(&predicate)),
        )
        .await
        .expect("the model reached the expected state in time")
        .expect("the model is running")
        .clone()
        .expect("a state")
    }

    async fn until(log: &Shared, predicate: impl Fn(&Log) -> bool) {
        tokio::time::timeout(testbus::WAIT, async {
            while !predicate(&log.lock().unwrap()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("NetworkManager saw what the test waits for");
    }

    struct Rig {
        bus: TestBus,
        nm: Connection,
        client: Connection,
        log: Shared,
        states: States,
        commands: mpsc::UnboundedSender<NetworkCommand>,
    }

    async fn rig() -> Rig {
        let bus = TestBus::start();
        let log = Shared::default();
        let nm = serve(&bus, &log).await;
        let client = bus.client().await;
        let (states, commands) = spawn(&Handle::current(), Buses::with(client.clone()));
        let mut rig = Rig {
            bus,
            nm,
            client,
            log,
            states,
            commands,
        };
        wait_for(&mut rig.states, |state| {
            state
                .wifi
                .as_ref()
                .is_some_and(|wifi| !wifi.networks.is_empty())
        })
        .await;
        rig
    }

    #[tokio::test(flavor = "current_thread")]
    async fn one_wifi_device_and_two_access_points_publish_two_networks_sorted() {
        let mut rig = rig().await;
        let state = wait_for(&mut rig.states, |state| {
            state
                .wifi
                .as_ref()
                .is_some_and(|wifi| wifi.networks.iter().any(|n| n.saved.is_some()))
        })
        .await;
        assert_eq!(state.wired, Some(true));
        assert!(!state.airplane && state.refused == 0);
        let wifi = state.wifi.unwrap();
        assert_eq!(wifi.device, WLAN);
        let labels: Vec<_> = wifi.networks.iter().map(|n| n.label.as_str()).collect();
        assert_eq!(labels, ["Lab", "Home"], "the strongest first");
        assert_eq!(wifi.networks[1].saved.as_deref(), Some(SAVED));
        assert_eq!(wifi.networks[0].security, Security::Personal { sae: false });
    }

    /// The session's secret agent is athanor-polkit-agent's (LP12): the model registers none,
    /// with NetworkManager there from the start or after a restart of it. It serves none either:
    /// this crate has no agent type left to serve.
    #[tokio::test(flavor = "current_thread")]
    async fn the_model_registers_no_secret_agent() {
        let mut rig = rig().await;
        let old = std::mem::replace(&mut rig.nm, rig.client.clone());
        old.graceful_shutdown().await;
        wait_for(&mut rig.states, |_| true).await;
        let log = Shared::default();
        rig.nm = serve(&rig.bus, &log).await;
        wait_for(&mut rig.states, |state| state.wifi.is_some()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(rig.log.lock().unwrap().registered.is_empty());
        assert!(log.lock().unwrap().registered.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_profile_that_cannot_be_read_is_asked_once_not_in_a_loop() {
        let mut rig = rig().await;
        until(&rig.log, |log| log.get_settings.contains_key(BROKEN)).await;
        // Changes of the mirror that follow must not ask again.
        for on in [false, true, false] {
            rig.commands.send(NetworkCommand::Wireless(on)).unwrap();
            wait_for(&mut rig.states, |state| {
                state.wifi.as_ref().is_some_and(|wifi| wifi.enabled == on)
            })
            .await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        let log = rig.log.lock().unwrap();
        assert_eq!(log.get_settings[BROKEN], 1);
        assert_eq!(log.get_settings[SAVED], 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_profile_whose_first_read_failed_is_asked_again() {
        let bus = TestBus::start();
        let log = Shared::default();
        log.lock().unwrap().late = true;
        let _nm = serve(&bus, &log).await;
        let client = bus.client().await;
        let (mut states, _commands) = spawn(&Handle::current(), Buses::with(client));
        wait_for(&mut states, |state| {
            state
                .wifi
                .as_ref()
                .is_some_and(|wifi| wifi.networks.iter().any(|n| n.saved.is_some()))
        })
        .await;
        assert_eq!(log.lock().unwrap().get_settings[SAVED], 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn wireless_and_airplane_set_the_radios_and_a_refusal_is_counted() {
        let mut rig = rig().await;
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        let state = wait_for(&mut rig.states, |state| {
            state.wifi.as_ref().is_some_and(|wifi| !wifi.enabled)
        })
        .await;
        assert!(!state.airplane, "WWAN is still on");
        assert!(state.wifi.unwrap().networks.is_empty());
        rig.commands.send(NetworkCommand::Airplane(true)).unwrap();
        wait_for(&mut rig.states, |state| state.airplane).await;
        rig.log.lock().unwrap().refuse_deactivate = true;
        rig.commands
            .send(NetworkCommand::Deactivate(ACTIVE_PATH.into()))
            .unwrap();
        let state = wait_for(&mut rig.states, |state| state.refused == 1).await;
        assert!(state.airplane);
    }

    /// A page that opens asks for a scan: nobody is asked for a password for it, and one that
    /// NetworkManager refuses is no action of the person's left undone.
    #[tokio::test(flavor = "current_thread")]
    async fn a_scan_reaches_the_wifi_device_and_its_refusal_is_not_counted() {
        let mut rig = rig().await;
        rig.commands.send(NetworkCommand::Scan).unwrap();
        // Commands run in order: once the radio is off, the scan has its answer.
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        let state = wait_for(&mut rig.states, |state| {
            state.wifi.as_ref().is_some_and(|wifi| !wifi.enabled)
        })
        .await;
        assert_eq!(state.refused, 0);
        let log = rig.log.lock().unwrap();
        assert_eq!(log.calls, ["RequestScan 0", "WirelessEnabled false"]);
        assert_eq!(log.plain, ["RequestScan"]);
    }

    /// NetworkManager's hardware switch is in the state, as the switch moves (doc_osd.md OD6,
    /// OD16).
    #[tokio::test(flavor = "current_thread")]
    async fn the_hardware_switch_is_part_of_the_state() {
        let mut rig = rig().await;
        let state = wait_for(&mut rig.states, |state| state.wifi.is_some()).await;
        assert!(!state.hardware_blocked);
        let set = |on: bool| {
            let nm = rig.nm.clone();
            async move {
                let object = nm
                    .object_server()
                    .interface::<_, FakeManager>(NM_PATH)
                    .await
                    .expect("manager object");
                object.get_mut().await.hardware = on;
                object
                    .get()
                    .await
                    .wireless_hardware_enabled_changed(object.signal_emitter())
                    .await
                    .expect("PropertiesChanged");
            }
        };
        set(false).await;
        let state = wait_for(&mut rig.states, |state| state.hardware_blocked).await;
        assert!(!state.airplane, "the software switches are untouched");
        set(true).await;
        wait_for(&mut rig.states, |state| !state.hardware_blocked).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn join_activate_and_deactivate_reach_networkmanager() {
        let mut rig = rig().await;
        let state = wait_for(&mut rig.states, |state| state.wifi.is_some()).await;
        let lab = state.wifi.unwrap().networks[0].clone();
        rig.commands
            .send(NetworkCommand::Join { network: lab })
            .unwrap();
        rig.commands
            .send(NetworkCommand::Activate {
                connection: SAVED.into(),
                device: WLAN.into(),
                specific: AP_HOME.into(),
            })
            .unwrap();
        rig.commands
            .send(NetworkCommand::Deactivate(ACTIVE_PATH.into()))
            .unwrap();
        until(&rig.log, |log| log.calls.len() >= 3).await;
        let log = rig.log.lock().unwrap();
        // A secured network goes with its key management and no password: NetworkManager asks
        // the session's secret agent for it.
        assert_eq!(
            log.joined,
            [(b"Lab".to_vec(), Some("wpa-psk".to_owned()), None)]
        );
        assert_eq!(
            log.calls,
            [
                format!("AddAndActivateConnection {WLAN} {AP_LAB}"),
                format!("ActivateConnection {SAVED} {WLAN} {AP_HOME}"),
                format!("DeactivateConnection {ACTIVE_PATH}"),
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_join_and_an_activation_that_succeed_are_not_counted_as_refused() {
        let mut rig = rig().await;
        let state = wait_for(&mut rig.states, |state| state.wifi.is_some()).await;
        let lab = state.wifi.unwrap().networks[0].clone();
        rig.commands
            .send(NetworkCommand::Join { network: lab })
            .unwrap();
        rig.commands
            .send(NetworkCommand::Activate {
                connection: SAVED.into(),
                device: WLAN.into(),
                specific: AP_HOME.into(),
            })
            .unwrap();
        // Jobs run in order: once this one is done, the two before it have answered.
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        let state = wait_for(&mut rig.states, |state| {
            state.wifi.as_ref().is_some_and(|wifi| !wifi.enabled)
        })
        .await;
        assert_eq!(state.refused, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_call_to_networkmanager_allows_interactive_authorization() {
        let mut rig = rig().await;
        let state = wait_for(&mut rig.states, |state| state.wifi.is_some()).await;
        let lab = state.wifi.unwrap().networks[0].clone();
        rig.commands
            .send(NetworkCommand::Join { network: lab })
            .unwrap();
        rig.commands
            .send(NetworkCommand::Activate {
                connection: SAVED.into(),
                device: WLAN.into(),
                specific: AP_HOME.into(),
            })
            .unwrap();
        rig.commands
            .send(NetworkCommand::Deactivate(ACTIVE_PATH.into()))
            .unwrap();
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        until(&rig.log, |log| log.interactive.len() + log.plain.len() >= 4).await;
        let log = rig.log.lock().unwrap();
        assert!(log.plain.is_empty(), "without the flag: {:?}", log.plain);
        assert_eq!(
            log.interactive,
            [
                "AddAndActivateConnection",
                "ActivateConnection",
                "DeactivateConnection",
                "WirelessEnabled"
            ]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_join_does_not_hold_the_radio_switch() {
        // AddAndActivateConnection returns when the activation starts, so the next command
        // runs at once; the model never waits for the connection to come up.
        let mut rig = rig().await;
        let state = wait_for(&mut rig.states, |state| state.wifi.is_some()).await;
        let lab = state.wifi.unwrap().networks[0].clone();
        rig.commands
            .send(NetworkCommand::Join { network: lab })
            .unwrap();
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        wait_for(&mut rig.states, |state| {
            state.wifi.as_ref().is_some_and(|wifi| !wifi.enabled)
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn details_read_the_settings_of_a_saved_profile() {
        let rig = rig().await;
        let (reply, answer) = oneshot::channel();
        rig.commands
            .send(NetworkCommand::Details(SAVED.into(), reply))
            .unwrap();
        let info = tokio::time::timeout(testbus::WAIT, answer)
            .await
            .expect("in time")
            .expect("answered");
        assert_eq!(info, Some(saved(b"Home")));
        let (reply, answer) = oneshot::channel();
        rig.commands
            .send(NetworkCommand::Details(BROKEN.into(), reply))
            .unwrap();
        assert_eq!(answer.await.expect("answered"), None);
    }

    /// NetworkManager's manager object, with its `State` alone.
    struct FakeState(u32);

    #[zbus::interface(name = "org.freedesktop.NetworkManager")]
    impl FakeState {
        #[zbus(property)]
        fn state(&self) -> u32 {
            self.0
        }
    }

    /// LP6: full at `NM_STATE_CONNECTED_GLOBAL` alone, limited at the local and site states,
    /// offline below them, from the manager's `State`; nothing before NetworkManager answers
    /// (maintainer decision, 2026-12-11).
    #[tokio::test(flavor = "current_thread")]
    async fn connected_follows_the_managers_state_and_no_answer_is_none() {
        let states = [
            (70, Reach::Full),
            (60, Reach::Limited),
            (50, Reach::Limited),
            (40, Reach::Offline),
            (20, Reach::Offline),
            (0, Reach::Offline),
        ];
        for (state, expected) in states {
            let bus = TestBus::start();
            let mut rx = connected(&Handle::current(), bus.client().await);
            assert_eq!(*rx.borrow(), None, "nothing before NetworkManager answers");
            let _server = bus
                .builder()
                .serve_at(NM_PATH, FakeState(state))
                .name(NM)
                .build()
                .await
                .expect("server");
            let shown = *tokio::time::timeout(testbus::WAIT, rx.wait_for(Option::is_some))
                .await
                .expect("the state in time")
                .expect("the watcher is running");
            assert_eq!(shown, Some(expected), "State {state}");
        }
    }

    /// The model on buses it can open again, with NetworkManager's networks published.
    async fn reopening() -> (
        TestBus,
        Connection,
        Buses,
        Shared,
        States,
        mpsc::UnboundedSender<NetworkCommand>,
    ) {
        let bus = TestBus::start();
        let log = Shared::default();
        let nm = serve(&bus, &log).await;
        let buses = Buses::at(Handle::current(), &bus.address);
        let (mut states, commands) = spawn(&Handle::current(), buses.clone());
        wait_for(&mut states, |state| state.wifi.is_some()).await;
        (bus, nm, buses, log, states, commands)
    }

    async fn gone(states: &mut States) {
        tokio::time::timeout(testbus::WAIT, states.wait_for(Option::is_none))
            .await
            .expect("the network is hidden in time")
            .expect("the model is running");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn network_shows_its_state_again_after_its_connection_closes() {
        let (_bus, _nm, buses, log, mut states, commands) = reopening().await;
        log.lock().unwrap().refuse_deactivate = true;
        commands
            .send(NetworkCommand::Deactivate(ACTIVE_PATH.into()))
            .unwrap();
        wait_for(&mut states, |state| state.refused == 1).await;
        testbus::cut(&buses, Bus::System).await;
        gone(&mut states).await;
        let state = wait_for(&mut states, |state| {
            state
                .wifi
                .as_ref()
                .is_some_and(|wifi| wifi.networks.iter().any(|network| network.saved.is_some()))
        })
        .await;
        assert_eq!(state.refused, 1, "the count never goes back");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_command_sent_without_a_bus_is_counted_and_never_sent_later() {
        let (_bus, _nm, buses, log, mut states, commands) = reopening().await;
        testbus::cut(&buses, Bus::System).await;
        gone(&mut states).await;
        commands.send(NetworkCommand::Wireless(false)).unwrap();
        let (reply, details) = oneshot::channel();
        commands
            .send(NetworkCommand::Details(SAVED.into(), reply))
            .unwrap();
        assert!(details.await.is_err(), "answered at once, with nothing");
        let state = wait_for(&mut states, |state| state.wifi.is_some()).await;
        assert_eq!(state.refused, 1, "the switch, and not the question");
        commands.send(NetworkCommand::Airplane(false)).unwrap();
        until(&log, |log| {
            log.calls.iter().any(|call| call == "WwanEnabled true")
        })
        .await;
        let calls = log.lock().unwrap().calls.clone();
        assert!(
            !calls.contains(&"WirelessEnabled false".to_owned()),
            "{calls:?}"
        );
    }
}
