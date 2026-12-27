//! USBGuard as the session notice, control center and Settings use it (doc_disks.md, DK21;
//! doc_session_daemons.md, SD12, SD13).
//!
//! Typed `#[zbus::proxy]` definitions for `org.usbguard.Devices1` and `org.usbguard.Policy1` are
//! checked in. The model calls `list_blocked()` (`listDevices("block")`) at start, when
//! `org.usbguard1` appears on the bus, and on every session unlock (`LockedHint` -> `false`), and
//! follows `DevicePresenceChanged` and `DevicePolicyChanged` signals.
//!
//! Only devices whose target is `block` (1) and whose `with-interface` carries a mass-storage
//! interface (`08:`) are offered; `reject` devices are never offered, and `allow_always` is
//! enabled only when `serial` is non-empty (DK21). Device names and serials are untrusted and
//! sanitised with [`athanor_unit::text::line`].

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use athanor_unit::logind;
use athanor_unit::text::{line, NAME_CHARS, SUMMARY_CHARS};
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use zbus::fdo::{self, DBusProxy};
use zbus::message::Type;
use zbus::names::BusName;
use zbus::proxy::MethodFlags;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath};

use crate::client::{Client, Next};
use crate::mirror::TIMEOUT;
use crate::props::PROPERTIES;
use crate::runtime::{Bus, Buses};

/// Well-known bus name of `usbguard-dbus`.
pub const USBGUARD: &str = "org.usbguard1";
/// Object path of `org.usbguard.Devices1`.
pub const DEVICES_PATH: &str = "/org/usbguard1/Devices";
/// D-Bus interface `org.usbguard.Devices1`.
pub const DEVICES_IFACE: &str = "org.usbguard.Devices1";
/// Object path of `org.usbguard.Policy1`.
pub const POLICY_PATH: &str = "/org/usbguard1/Policy";
/// D-Bus interface `org.usbguard.Policy1`.
pub const POLICY_IFACE: &str = "org.usbguard.Policy1";

const LOGIN1: &str = "org.freedesktop.login1";

/// Policy target: allow.
pub const TARGET_ALLOW: u32 = 0;
/// Policy target: block.
pub const TARGET_BLOCK: u32 = 1;
/// Policy target: reject.
pub const TARGET_REJECT: u32 = 2;

/// Presence event: device already present.
pub const EVENT_PRESENT: u32 = 0;
/// Presence event: device inserted.
pub const EVENT_INSERT: u32 = 1;
/// Presence event: device updated.
pub const EVENT_UPDATE: u32 = 2;
/// Presence event: device removed.
pub const EVENT_REMOVE: u32 = 3;

/// How long a call that polkit may ask about waits: as long as a person needs to answer.
const INTERACTIVE_TIMEOUT: Duration = Duration::from_secs(300);

#[zbus::proxy(
    interface = "org.usbguard.Devices1",
    default_service = "org.usbguard1",
    default_path = "/org/usbguard1/Devices"
)]
trait Devices {
    #[zbus(name = "listDevices")]
    fn list_devices(&self, query: &str) -> zbus::Result<Vec<(u32, String)>>;

    #[zbus(name = "applyDevicePolicy")]
    fn apply_device_policy(&self, id: u32, target: u32, permanent: bool) -> zbus::Result<u32>;

    #[zbus(signal)]
    fn device_presence_changed(
        &self,
        id: u32,
        event: u32,
        target: u32,
        device_rule: String,
        attributes: HashMap<String, String>,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn device_policy_changed(
        &self,
        id: u32,
        target_old: u32,
        target_new: u32,
        device_rule: String,
        rule_id: u32,
        attributes: HashMap<String, String>,
    ) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.usbguard.Policy1",
    default_service = "org.usbguard1",
    default_path = "/org/usbguard1/Policy"
)]
trait Policy {
    #[zbus(name = "listRules")]
    fn list_rules(&self, label: &str) -> zbus::Result<Vec<(u32, String)>>;

    #[zbus(name = "removeRule")]
    fn remove_rule(&self, id: u32) -> zbus::Result<()>;
}

/// A blocked USB mass-storage device eligible to be offered to the user (DK21).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockedDevice {
    /// USBGuard runtime device id.
    pub id: u32,
    /// USB vendor:product id (`VID:PID`).
    pub usb_id: String,
    /// Sanitised device name.
    pub name: String,
    /// Sanitised device serial (empty when the device reports none).
    pub serial: String,
    /// Whether "Allow always" may be offered (`!serial.is_empty()` per DK21).
    pub allow_always: bool,
    /// Interface descriptors reported in `with-interface`.
    pub interfaces: Vec<String>,
}

/// A permanent allow rule written for a specific USB device (SD13: `allow` with `serial` and `hash`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedRule {
    /// USBGuard rule id.
    pub id: u32,
    /// USB vendor:product id (`VID:PID`).
    pub usb_id: String,
    /// Sanitised device name.
    pub name: String,
    /// Sanitised device serial.
    pub serial: String,
    /// Device descriptor hash.
    pub hash: String,
}

/// Live USBGuard state published on the `watch` channel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsbguardState {
    /// Whether `org.usbguard1` currently owns its bus name.
    pub available: bool,
    /// Currently blocked USB mass-storage devices, sorted by device id.
    pub blocked: Vec<BlockedDevice>,
    /// Permanent allow rules with `serial` and `hash`, sorted by rule id (SD13).
    pub allowed_rules: Vec<AllowedRule>,
    /// Number of commands refused or failed.
    pub refused: u32,
}

/// Commands accepted by the USBGuard model on its `mpsc` channel.
#[derive(Debug)]
pub enum UsbguardCommand {
    /// Queries `Devices1.listDevices("block")` and replaces the live blocked list (DK21).
    ListBlocked,
    /// Allows a blocked device for this connection only (`applyDevicePolicy(id, 0, false)`).
    AllowOnce {
        /// USBGuard runtime device id.
        id: u32,
        /// Optional one-shot channel receiving the rule id or an error message.
        reply: Option<oneshot::Sender<Result<u32, String>>>,
    },
    /// Allows a blocked device permanently (`applyDevicePolicy(id, 0, true)`), refused when the
    /// device has no serial (DK21).
    AllowAlways {
        /// USBGuard runtime device id.
        id: u32,
        /// Optional one-shot channel receiving the rule id or an error message.
        reply: Option<oneshot::Sender<Result<u32, String>>>,
    },
    /// Queries `Policy1.listRules("")` and updates `allowed_rules` (SD13).
    ListRules,
    /// Removes a permanent rule (`Policy1.removeRule(id)`) and refreshes `allowed_rules` (SD13).
    RemoveRule {
        /// USBGuard rule id.
        id: u32,
        /// Optional one-shot channel receiving completion or an error message.
        reply: Option<oneshot::Sender<Result<(), String>>>,
    },
}

/// Spawns the USBGuard model on `handle`'s runtime and returns `(state_rx, command_tx)`.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
) -> (
    watch::Receiver<UsbguardState>,
    mpsc::UnboundedSender<UsbguardCommand>,
) {
    let (state_tx, state_rx) = watch::channel(UsbguardState::default());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    handle.spawn(run(buses, state_tx, cmd_rx));
    (state_rx, cmd_tx)
}

async fn run(
    buses: Buses,
    state_tx: watch::Sender<UsbguardState>,
    cmd_rx: mpsc::UnboundedReceiver<UsbguardCommand>,
) {
    let mut client = Client::new(buses, Bus::System, cmd_rx);
    let mut refused = 0u32;
    let mut again = false;
    loop {
        let next = tokio::select! {
            next = client.connect() => next,
            () = state_tx.closed() => return,
        };
        match next {
            Next::Connection(connection) => {
                match follow(&connection, &state_tx, &mut client, &mut refused, again).await {
                    Ok(()) => return,
                    Err(what) => {
                        tracing::error!("{what}; usbguard is absent until the system bus is back");
                    }
                }
                again = true;
            }
            Next::Refused(cmd) => {
                if refuse_command(cmd) {
                    refused = refused.saturating_add(1);
                }
            }
            Next::Away => {}
            Next::Ended => return,
        }
        publish(&state_tx, false, &BTreeMap::new(), &[], refused);
    }
}

/// Answers a command that came with no bus to carry it out on, and says whether it counts as
/// refused: a list asked for is not an action.
fn refuse_command(cmd: UsbguardCommand) -> bool {
    const NO_BUS: &str = "no system bus";
    match cmd {
        UsbguardCommand::ListBlocked | UsbguardCommand::ListRules => return false,
        UsbguardCommand::AllowOnce { reply, .. } | UsbguardCommand::AllowAlways { reply, .. } => {
            send_reply(reply, &Err(NO_BUS.to_owned()));
        }
        UsbguardCommand::RemoveRule { reply, .. } => send_reply(reply, &Err(NO_BUS.to_owned())),
    }
    true
}

/// The model on one connection. `Ok` once it has no user left; an error, what ended, when it goes
/// on with a new connection. `again` for one opened after another closed: the rules are listed
/// too then, since their reader asked for them on the connection before.
async fn follow(
    connection: &Connection,
    state_tx: &watch::Sender<UsbguardState>,
    client: &mut Client<UsbguardCommand>,
    refused: &mut u32,
    again: bool,
) -> Result<(), &'static str> {
    let dbus = DBusProxy::new(connection)
        .await
        .map_err(|_| "no DBusProxy")?;
    let mut owners = dbus
        .receive_name_owner_changed_with_args(&[(0, USBGUARD)])
        .await
        .map_err(|_| "cannot watch org.usbguard1 owner")?;
    let devices_proxy = DevicesProxy::new(connection)
        .await
        .map_err(|_| "cannot build DevicesProxy")?;
    let policy_proxy = PolicyProxy::new(connection)
        .await
        .map_err(|_| "cannot build PolicyProxy")?;
    let mut presence_stream = devices_proxy
        .receive_device_presence_changed()
        .await
        .map_err(|_| "cannot subscribe to DevicePresenceChanged")?;
    let mut policy_stream = devices_proxy
        .receive_device_policy_changed()
        .await
        .map_err(|_| "cannot subscribe to DevicePolicyChanged")?;

    // logind emits a session's PropertiesChanged on the session's own path, so the match rule
    // needs the path of the user's display session, the one the lock sets LockedHint on.
    // Without it the list is still refreshed at start, on usbguard's return and on
    // ListBlocked, but not on unlock.
    let session = match session_path(connection).await {
        Ok(path) => Some(path),
        Err(err) => {
            tracing::warn!(error = %err, "cannot resolve the session's logind path; blocked devices are not refreshed on unlock");
            None
        }
    };
    let mut lock_signals = match &session {
        Some(path) => match subscribe_lock_signals(connection, path).await {
            Ok(stream) => Some(stream),
            Err(err) => {
                tracing::warn!(error = %err, "cannot follow the session's LockedHint; blocked devices are not refreshed on unlock");
                None
            }
        },
        None => None,
    };
    let mut was_locked = match &session {
        Some(path) => match read_locked_hint(connection, path).await {
            Ok(locked) => locked,
            Err(err) => {
                // Unknown counts as locked: the first LockedHint=false then refreshes the list,
                // and an extra refresh costs one listDevices call.
                tracing::warn!(error = %err, "cannot read the session's LockedHint; counted as locked");
                true
            }
        },
        None => false,
    };

    let mut available = match BusName::try_from(USBGUARD) {
        Ok(name) => match dbus.get_name_owner(name).await {
            Ok(_) => true,
            Err(fdo::Error::NameHasNoOwner(_)) => false,
            Err(err) => {
                tracing::warn!(error = %err, "failed to check org.usbguard1 owner");
                false
            }
        },
        Err(_) => false,
    };

    let mut blocked_map: BTreeMap<u32, BlockedDevice> = BTreeMap::new();
    let mut allowed_rules: Vec<AllowedRule> = Vec::new();

    if available {
        refresh_blocked(&devices_proxy, &mut blocked_map).await;
        if again {
            refresh_rules(&policy_proxy, &mut allowed_rules).await;
        }
    }
    publish(state_tx, available, &blocked_map, &allowed_rules, *refused);

    loop {
        tokio::select! {
            owner_change = owners.next() => {
                let Some(owner_change) = owner_change else {
                    return Err("the org.usbguard1 owner stream ended");
                };
                if let Some(args) = logged(owner_change.args(), "NameOwnerChanged") {
                    let now_available = args.new_owner().is_some();
                    available = now_available;
                    if available {
                        refresh_blocked(&devices_proxy, &mut blocked_map).await;
                        refresh_rules(&policy_proxy, &mut allowed_rules).await;
                    } else {
                        blocked_map.clear();
                        allowed_rules.clear();
                    }
                    publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                }
            }
            presence = presence_stream.next() => {
                let Some(signal) = presence else {
                    return Err("the DevicePresenceChanged stream ended");
                };
                if let Some(args) = logged(signal.args(), "DevicePresenceChanged") {
                    apply_presence_event(
                        &mut blocked_map,
                        args.id,
                        args.event,
                        args.target,
                        &args.device_rule,
                        &args.attributes,
                    );
                    publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                }
            }
            policy_ev = policy_stream.next() => {
                let Some(signal) = policy_ev else {
                    return Err("the DevicePolicyChanged stream ended");
                };
                if let Some(args) = logged(signal.args(), "DevicePolicyChanged") {
                    apply_policy_event(
                        &mut blocked_map,
                        args.id,
                        args.target_new,
                        &args.device_rule,
                        &args.attributes,
                    );
                    publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                }
            }
            msg = next_lock_signal(&mut lock_signals) => {
                if let Some(now_locked) = logind::locked_change(&msg) {
                    let unlocked = was_locked && !now_locked;
                    was_locked = now_locked;
                    if unlocked && available {
                        refresh_blocked(&devices_proxy, &mut blocked_map).await;
                        publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                    }
                }
            }
            cmd = client.command() => {
                let Some(cmd) = cmd else {
                    tracing::info!("every usbguard command sender is gone; usbguard model stopped");
                    return Ok(());
                };
                match cmd {
                    UsbguardCommand::ListBlocked => {
                        if available {
                            refresh_blocked(&devices_proxy, &mut blocked_map).await;
                            publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                        }
                    }
                    UsbguardCommand::AllowOnce { id, reply } => {
                        // Only an offered device: a blocked mass-storage device (DK21).
                        let res = if blocked_map.contains_key(&id) {
                            apply_policy_interactive(&devices_proxy, id, TARGET_ALLOW, false).await
                        } else {
                            Err(format!("device {id} is not an offered blocked storage device"))
                        };
                        if res.is_ok() {
                            blocked_map.remove(&id);
                        } else {
                            *refused = refused.saturating_add(1);
                        }
                        send_reply(reply, &res);
                        publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                    }
                    UsbguardCommand::AllowAlways { id, reply } => {
                        let has_serial = blocked_map
                            .get(&id)
                            .is_some_and(|dev| dev.allow_always);
                        let res = if !has_serial {
                            Err("device has no serial; Allow always is not offered".to_owned())
                        } else {
                            apply_policy_interactive(&devices_proxy, id, TARGET_ALLOW, true).await
                        };
                        if res.is_ok() {
                            blocked_map.remove(&id);
                            refresh_rules(&policy_proxy, &mut allowed_rules).await;
                        } else {
                            *refused = refused.saturating_add(1);
                        }
                        send_reply(reply, &res);
                        publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                    }
                    UsbguardCommand::ListRules => {
                        if available {
                            refresh_rules(&policy_proxy, &mut allowed_rules).await;
                            publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                        }
                    }
                    UsbguardCommand::RemoveRule { id, reply } => {
                        // Only a listed permanent rule (SD13), never the baseline policy's.
                        let res = if allowed_rules.iter().any(|rule| rule.id == id) {
                            remove_rule_interactive(&policy_proxy, id).await
                        } else {
                            Err(format!("rule {id} is not a listed permanent device rule"))
                        };
                        if res.is_ok() {
                            refresh_rules(&policy_proxy, &mut allowed_rules).await;
                        } else {
                            *refused = refused.saturating_add(1);
                        }
                        send_reply(reply, &res);
                        publish(state_tx, available, &blocked_map, &allowed_rules, *refused);
                    }
                }
            }
            () = state_tx.closed() => return Ok(()),
        }
    }
}

/// The arguments of a signal, or `None` after a warning naming it.
fn logged<T>(args: zbus::Result<T>, signal: &str) -> Option<T> {
    match args {
        Ok(args) => Some(args),
        Err(err) => {
            tracing::warn!(error = %err, "unreadable {signal} signal; ignored");
            None
        }
    }
}

fn publish(
    state_tx: &watch::Sender<UsbguardState>,
    available: bool,
    blocked_map: &BTreeMap<u32, BlockedDevice>,
    allowed_rules: &[AllowedRule],
    refused: u32,
) {
    state_tx.send_replace(UsbguardState {
        available,
        blocked: blocked_map.values().cloned().collect(),
        allowed_rules: allowed_rules.to_vec(),
        refused,
    });
}

fn send_reply<T: Clone>(
    reply: Option<oneshot::Sender<Result<T, String>>>,
    res: &Result<T, String>,
) {
    if let Some(tx) = reply {
        let _ = tx.send(res.clone());
    }
}

async fn refresh_blocked(devices_proxy: &DevicesProxy<'_>, map: &mut BTreeMap<u32, BlockedDevice>) {
    match timeout(TIMEOUT, devices_proxy.list_devices("block")).await {
        Ok(Ok(entries)) => {
            map.clear();
            for (id, rule) in entries {
                if let Some(dev) = blocked_device_from_rule(id, TARGET_BLOCK, &rule, None) {
                    map.insert(id, dev);
                }
            }
        }
        Ok(Err(err)) => tracing::warn!(error = %err, "usbguard listDevices(\"block\") failed"),
        Err(_) => tracing::warn!("usbguard listDevices(\"block\") timed out"),
    }
}

async fn refresh_rules(policy_proxy: &PolicyProxy<'_>, out: &mut Vec<AllowedRule>) {
    match timeout(TIMEOUT, policy_proxy.list_rules("")).await {
        Ok(Ok(entries)) => {
            *out = entries
                .into_iter()
                .filter_map(|(id, rule)| allowed_rule_from_str(id, &rule))
                .collect();
            out.sort_by_key(|r| r.id);
        }
        Ok(Err(err)) => tracing::warn!(error = %err, "usbguard listRules failed"),
        Err(_) => tracing::warn!("usbguard listRules timed out"),
    }
}

async fn apply_policy_interactive(
    devices_proxy: &DevicesProxy<'_>,
    id: u32,
    target: u32,
    permanent: bool,
) -> Result<u32, String> {
    timeout(
        INTERACTIVE_TIMEOUT,
        devices_proxy.inner().call_with_flags::<_, _, u32>(
            "applyDevicePolicy",
            MethodFlags::ALLOW_INTERACTIVE_AUTH,
            &(id, target, permanent),
        ),
    )
    .await
    .map_err(|_| format!("no answer within {} s", INTERACTIVE_TIMEOUT.as_secs()))?
    .map_err(|e| line(&e.to_string(), SUMMARY_CHARS))?
    .ok_or_else(|| "empty reply".to_owned())
}

async fn remove_rule_interactive(policy_proxy: &PolicyProxy<'_>, id: u32) -> Result<(), String> {
    timeout(
        INTERACTIVE_TIMEOUT,
        policy_proxy.inner().call_with_flags::<_, _, ()>(
            "removeRule",
            MethodFlags::ALLOW_INTERACTIVE_AUTH,
            &(id,),
        ),
    )
    .await
    .map_err(|_| format!("no answer within {} s", INTERACTIVE_TIMEOUT.as_secs()))?
    .map_err(|e| line(&e.to_string(), SUMMARY_CHARS))
    .map(|_| ())
}

/// The user's display session (`athanor_unit::logind::display_session`); an error when the user
/// has none.
async fn session_path(connection: &Connection) -> zbus::Result<OwnedObjectPath> {
    timeout(TIMEOUT, logind::display_session(connection))
        .await
        .map_err(|_| {
            zbus::Error::Failure(format!(
                "the display session: no answer within {} s",
                TIMEOUT.as_secs()
            ))
        })??
        .ok_or_else(|| zbus::Error::Failure("the user has no display session".into()))
}

async fn subscribe_lock_signals(
    connection: &Connection,
    session: &OwnedObjectPath,
) -> zbus::Result<MessageStream> {
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender(LOGIN1)
        .path(session.as_ref())
        .interface(PROPERTIES)
        .member("PropertiesChanged")
        .build()?;
    MessageStream::for_match_rule(rule, connection, None).await
}

/// The next message of the LockedHint stream. A stream that ends is dropped after a warning,
/// and the branch then never fires again; with no stream it never fires.
async fn next_lock_signal(stream: &mut Option<MessageStream>) -> zbus::Message {
    loop {
        let Some(signals) = stream.as_mut() else {
            return std::future::pending().await;
        };
        match signals.next().await {
            Some(Ok(msg)) => return msg,
            Some(Err(err)) => {
                tracing::warn!(error = %err, "unreadable message on logind's LockedHint stream")
            }
            None => {
                tracing::warn!("logind's LockedHint stream ended; blocked devices are no longer refreshed on unlock");
                *stream = None;
            }
        }
    }
}

async fn read_locked_hint(
    connection: &Connection,
    session: &OwnedObjectPath,
) -> zbus::Result<bool> {
    timeout(TIMEOUT, logind::locked_hint(connection, session.clone()))
        .await
        .map_err(|_| {
            zbus::Error::Failure(format!(
                "LockedHint: no answer within {} s",
                TIMEOUT.as_secs()
            ))
        })?
}

/// Applies a `DevicePresenceChanged` event to `map`.
pub fn apply_presence_event(
    map: &mut BTreeMap<u32, BlockedDevice>,
    id: u32,
    event: u32,
    target: u32,
    device_rule: &str,
    attributes: &HashMap<String, String>,
) {
    if event == EVENT_REMOVE {
        map.remove(&id);
        return;
    }
    match blocked_device_from_rule(id, target, device_rule, Some(attributes)) {
        Some(dev) => {
            map.insert(id, dev);
        }
        None => {
            map.remove(&id);
        }
    }
}

/// Applies a `DevicePolicyChanged` event to `map`.
pub fn apply_policy_event(
    map: &mut BTreeMap<u32, BlockedDevice>,
    id: u32,
    target_new: u32,
    device_rule: &str,
    attributes: &HashMap<String, String>,
) {
    match blocked_device_from_rule(id, target_new, device_rule, Some(attributes)) {
        Some(dev) => {
            map.insert(id, dev);
        }
        None => {
            map.remove(&id);
        }
    }
}

/// Returns `Some(BlockedDevice)` iff `target == TARGET_BLOCK` and at least one interface in
/// `with-interface` starts with `"08:"` (mass storage, DK21).
pub fn blocked_device_from_rule(
    id: u32,
    target: u32,
    device_rule: &str,
    attributes: Option<&HashMap<String, String>>,
) -> Option<BlockedDevice> {
    if target != TARGET_BLOCK {
        return None;
    }

    let parsed = parse_rule(device_rule);
    let usb_id = attr_or(&parsed.usb_id, attributes, "id");
    let raw_name = attr_or(&parsed.name, attributes, "name");
    let raw_serial = attr_or(&parsed.serial, attributes, "serial");
    let interfaces = if let Some(attrs) = attributes {
        if let Some(raw_ifaces) = attrs.get("with-interface") {
            parse_interface_list(raw_ifaces)
        } else {
            parsed.interfaces
        }
    } else {
        parsed.interfaces
    };

    if !interfaces.iter().any(|iface| iface.starts_with("08:")) {
        return None;
    }

    let name = line(&raw_name, NAME_CHARS);
    let serial = line(&raw_serial, NAME_CHARS);
    let allow_always = !serial.is_empty();

    Some(BlockedDevice {
        id,
        usb_id,
        name,
        serial,
        allow_always,
        interfaces,
    })
}

/// Parses a permanent `allow` rule with both `serial` and `hash` (SD13).
pub fn allowed_rule_from_str(id: u32, rule: &str) -> Option<AllowedRule> {
    let parsed = parse_rule(rule);
    if parsed.target != "allow" || parsed.serial.is_empty() || parsed.hash.is_empty() {
        return None;
    }
    Some(AllowedRule {
        id,
        usb_id: parsed.usb_id,
        name: line(&parsed.name, NAME_CHARS),
        serial: line(&parsed.serial, NAME_CHARS),
        hash: parsed.hash,
    })
}

fn attr_or(parsed: &str, attributes: Option<&HashMap<String, String>>, key: &str) -> String {
    attributes
        .and_then(|map| map.get(key))
        .map(String::as_str)
        .unwrap_or(parsed)
        .to_owned()
}

#[derive(Default)]
struct ParsedRule {
    target: String,
    usb_id: String,
    name: String,
    serial: String,
    hash: String,
    interfaces: Vec<String>,
}

fn parse_rule(rule: &str) -> ParsedRule {
    let mut out = ParsedRule::default();
    let tokens = tokenize_rule(rule);
    let mut iter = tokens.into_iter().peekable();
    if let Some(first) = iter.next() {
        out.target = first;
    }
    while let Some(tok) = iter.next() {
        match tok.as_str() {
            "id" => {
                if let Some(val) = iter.next() {
                    out.usb_id = val;
                }
            }
            "name" => {
                if let Some(val) = iter.next() {
                    out.name = val;
                }
            }
            "serial" => {
                if let Some(val) = iter.next() {
                    out.serial = val;
                }
            }
            "hash" => {
                if let Some(val) = iter.next() {
                    out.hash = val;
                }
            }
            "with-interface" => {
                // Skip optional operator like `equals`, `all-of`, `one-of`, `none-of`.
                if iter.peek().is_some_and(|p| {
                    matches!(p.as_str(), "equals" | "all-of" | "one-of" | "none-of")
                }) {
                    let _ = iter.next();
                }
                if iter.peek().is_some_and(|p| p == "{") {
                    let _ = iter.next();
                    for inner in iter.by_ref() {
                        if inner == "}" {
                            break;
                        }
                        out.interfaces.push(inner);
                    }
                } else if let Some(single) = iter.next() {
                    out.interfaces.push(single);
                }
            }
            _ => {}
        }
    }
    out
}

fn parse_interface_list(raw: &str) -> Vec<String> {
    raw.split(|c: char| c.is_whitespace() || c == '{' || c == '}')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn tokenize_rule(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = input.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            let _ = chars.next();
            continue;
        }
        if c == '{' || c == '}' {
            let _ = chars.next();
            tokens.push(c.to_string());
            continue;
        }
        if c == '"' {
            let _ = chars.next();
            let mut buf = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        buf.push(esc);
                    }
                } else if ch == '"' {
                    break;
                } else {
                    buf.push(ch);
                }
            }
            tokens.push(buf);
            continue;
        }
        let mut buf = String::new();
        while let Some(&ch) = chars.peek() {
            if ch.is_whitespace() || ch == '{' || ch == '}' {
                break;
            }
            buf.push(ch);
            let _ = chars.next();
        }
        tokens.push(buf);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use zbus::object_server::SignalEmitter;

    use super::*;
    use crate::testbus::{TestBus, WAIT};

    async fn wait_state(
        rx: &mut watch::Receiver<UsbguardState>,
        pred: impl Fn(&UsbguardState) -> bool,
    ) {
        timeout(WAIT, async {
            while !pred(&rx.borrow()) {
                rx.changed().await.expect("state channel closed");
            }
        })
        .await
        .expect("usbguard state timeout");
    }

    struct FakeDevices {
        calls: Arc<Mutex<Vec<String>>>,
        blocked: Arc<Mutex<Vec<(u32, String)>>>,
    }

    #[zbus::interface(name = "org.usbguard.Devices1")]
    impl FakeDevices {
        #[zbus(name = "listDevices")]
        fn list_devices(&self, query: String) -> Vec<(u32, String)> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("listDevices({query})"));
            if query == "block" {
                self.blocked.lock().unwrap().clone()
            } else {
                Vec::new()
            }
        }

        #[zbus(name = "applyDevicePolicy")]
        fn apply_device_policy(&self, id: u32, target: u32, permanent: bool) -> u32 {
            self.calls
                .lock()
                .unwrap()
                .push(format!("applyDevicePolicy({id}, {target}, {permanent})"));
            self.blocked
                .lock()
                .unwrap()
                .retain(|(dev_id, _)| *dev_id != id);
            42
        }

        #[zbus(signal)]
        async fn device_presence_changed(
            emitter: &SignalEmitter<'_>,
            id: u32,
            event: u32,
            target: u32,
            device_rule: &str,
            attributes: HashMap<String, String>,
        ) -> zbus::Result<()>;

        #[zbus(signal)]
        async fn device_policy_changed(
            emitter: &SignalEmitter<'_>,
            id: u32,
            target_old: u32,
            target_new: u32,
            device_rule: &str,
            rule_id: u32,
            attributes: HashMap<String, String>,
        ) -> zbus::Result<()>;
    }

    struct FakePolicy {
        calls: Arc<Mutex<Vec<String>>>,
        rules: Arc<Mutex<Vec<(u32, String)>>>,
    }

    #[zbus::interface(name = "org.usbguard.Policy1")]
    impl FakePolicy {
        #[zbus(name = "listRules")]
        fn list_rules(&self, label: String) -> Vec<(u32, String)> {
            self.calls
                .lock()
                .unwrap()
                .push(format!("listRules({label})"));
            self.rules.lock().unwrap().clone()
        }

        #[zbus(name = "removeRule")]
        fn remove_rule(&self, id: u32) {
            self.calls.lock().unwrap().push(format!("removeRule({id})"));
            self.rules.lock().unwrap().retain(|(r, _)| *r != id);
        }
    }

    #[test]
    fn filters_mass_storage_blocked_only_and_gates_allow_always_on_serial() {
        let storage_with_serial = r#"block id 0781:5581 serial "4C530001" name "SanDisk\n\u{202E}Ultra" with-interface 08:06:50"#;
        let dev = blocked_device_from_rule(1, TARGET_BLOCK, storage_with_serial, None).unwrap();
        assert_eq!(dev.id, 1);
        assert_eq!(dev.usb_id, "0781:5581");
        assert_eq!(dev.serial, "4C530001");
        assert!(!dev.name.contains('\n'));
        assert!(dev.allow_always);

        // No serial -> allow_always is false.
        let no_serial = r#"block id 0781:5581 serial "" name "Generic" with-interface 08:06:50"#;
        let dev2 = blocked_device_from_rule(2, TARGET_BLOCK, no_serial, None).unwrap();
        assert!(!dev2.allow_always);

        // Rejected composite HID + storage -> never offered.
        let rejected = r#"reject id 1234:5678 serial "ABC" name "BadUSB" with-interface { 03:01:01 08:06:50 }"#;
        assert!(blocked_device_from_rule(3, TARGET_REJECT, rejected, None).is_none());

        // Non-storage blocked device -> not offered.
        let keyboard = r#"block id 1234:0001 serial "K1" name "Keyboard" with-interface 03:01:01"#;
        assert!(blocked_device_from_rule(4, TARGET_BLOCK, keyboard, None).is_none());
    }

    #[test]
    fn allowed_rules_require_allow_serial_and_hash() {
        let baseline = r#"allow with-interface equals { 09:00:* }"#;
        assert!(allowed_rule_from_str(1, baseline).is_none());

        let permanent = r#"allow id 0781:5581 serial "4C530001" name "Ultra" hash "abc123" parent-hash "def456" with-interface equals { 08:06:50 }"#;
        let rule = allowed_rule_from_str(7, permanent).unwrap();
        assert_eq!(rule.id, 7);
        assert_eq!(rule.usb_id, "0781:5581");
        assert_eq!(rule.serial, "4C530001");
        assert_eq!(rule.hash, "abc123");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn usbguard_model_lists_blocked_at_start_handles_signals_and_refuses_allow_always_without_serial(
    ) {
        let bus = TestBus::start();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let blocked = Arc::new(Mutex::new(vec![
            (
                10,
                r#"block id 0781:5581 serial "SER123" name "Stick" with-interface 08:06:50"#
                    .to_owned(),
            ),
            (
                11,
                r#"block id 0951:1666 serial "" name "NoSerial" with-interface 08:06:50"#
                    .to_owned(),
            ),
        ]));
        let rules = Arc::new(Mutex::new(vec![
            (1, r#"allow with-interface equals { 09:00:* }"#.to_owned()),
            (
                2,
                r#"allow id 0781:5581 serial "OLD" name "OldStick" hash "h1" with-interface equals { 08:06:50 }"#
                    .to_owned(),
            ),
        ]));

        let server = bus
            .builder()
            .serve_at(
                DEVICES_PATH,
                FakeDevices {
                    calls: calls.clone(),
                    blocked: blocked.clone(),
                },
            )
            .serve_at(
                POLICY_PATH,
                FakePolicy {
                    calls: calls.clone(),
                    rules: rules.clone(),
                },
            )
            .name(USBGUARD)
            .build()
            .await
            .expect("usbguard server");

        let buses = Buses::with(bus.client().await);
        let (mut state_rx, cmd_tx) = spawn(&Handle::current(), buses);

        wait_state(&mut state_rx, |s| s.available && s.blocked.len() == 2).await;

        // Device 11 has no serial -> AllowAlways must be refused without calling D-Bus.
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::AllowAlways {
                id: 11,
                reply: Some(reply_tx),
            })
            .unwrap();
        assert!(reply_rx.await.unwrap().is_err());

        // Device 11 AllowOnce succeeds.
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::AllowOnce {
                id: 11,
                reply: Some(reply_tx),
            })
            .unwrap();
        assert_eq!(reply_rx.await.unwrap().unwrap(), 42);

        // Device 10 has serial -> AllowAlways succeeds.
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::AllowAlways {
                id: 10,
                reply: Some(reply_tx),
            })
            .unwrap();
        assert_eq!(reply_rx.await.unwrap().unwrap(), 42);

        // Signal inserts device 12, then removes it.
        let iface_ref = server
            .object_server()
            .interface::<_, FakeDevices>(DEVICES_PATH)
            .await
            .unwrap();
        FakeDevices::device_presence_changed(
            iface_ref.signal_emitter(),
            12,
            EVENT_INSERT,
            TARGET_BLOCK,
            r#"block id 1111:2222 serial "S12" name "Plugged" with-interface 08:06:50"#,
            HashMap::new(),
        )
        .await
        .unwrap();
        wait_state(&mut state_rx, |s| s.blocked.iter().any(|d| d.id == 12)).await;

        FakeDevices::device_presence_changed(
            iface_ref.signal_emitter(),
            12,
            EVENT_REMOVE,
            TARGET_BLOCK,
            "",
            HashMap::new(),
        )
        .await
        .unwrap();
        wait_state(&mut state_rx, |s| !s.blocked.iter().any(|d| d.id == 12)).await;

        // ListRules & RemoveRule.
        cmd_tx.send(UsbguardCommand::ListRules).unwrap();
        wait_state(&mut state_rx, |s| s.allowed_rules.len() == 1).await;
        assert_eq!(state_rx.borrow().allowed_rules[0].id, 2);

        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::RemoveRule {
                id: 2,
                reply: Some(reply_tx),
            })
            .unwrap();
        reply_rx.await.unwrap().unwrap();
        wait_state(&mut state_rx, |s| s.allowed_rules.is_empty()).await;

        // Neither an id that was never offered nor one already allowed is applied: AllowOnce
        // takes only a listed blocked storage device.
        for id in [99, 11] {
            let (reply_tx, reply_rx) = oneshot::channel();
            cmd_tx
                .send(UsbguardCommand::AllowOnce {
                    id,
                    reply: Some(reply_tx),
                })
                .unwrap();
            assert!(reply_rx.await.unwrap().is_err(), "AllowOnce({id})");
        }
        // The baseline rule 1 was never listed as a permanent device rule: not removed.
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::RemoveRule {
                id: 1,
                reply: Some(reply_tx),
            })
            .unwrap();
        assert!(reply_rx.await.unwrap().is_err());
        wait_state(&mut state_rx, |s| s.refused == 4).await;

        assert_eq!(
            *calls.lock().unwrap(),
            vec![
                "listDevices(block)",
                "applyDevicePolicy(11, 0, false)",
                "applyDevicePolicy(10, 0, true)",
                "listRules()",
                "listRules()",
                "removeRule(2)",
                "listRules()",
            ]
        );
    }

    const SESSION: &str = "/org/freedesktop/login1/session/_32";

    /// The caller's user, whose display session is [`SESSION`].
    struct FakeUser;

    #[zbus::interface(name = "org.freedesktop.login1.User")]
    impl FakeUser {
        #[zbus(property)]
        fn display(&self) -> zbus::fdo::Result<(String, OwnedObjectPath)> {
            let path = OwnedObjectPath::try_from(SESSION)
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
            Ok(("_32".into(), path))
        }
    }

    struct FakeSession {
        locked: bool,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        #[zbus(property, name = "LockedHint")]
        fn locked_hint(&self) -> bool {
            self.locked
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unlock_on_the_session_s_own_path_refreshes_the_blocked_list() {
        let bus = TestBus::start();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let blocked = Arc::new(Mutex::new(vec![(
            10,
            r#"block id 0781:5581 serial "SER123" name "Stick" with-interface 08:06:50"#.to_owned(),
        )]));
        let _usbguard = bus
            .builder()
            .serve_at(
                DEVICES_PATH,
                FakeDevices {
                    calls: calls.clone(),
                    blocked: blocked.clone(),
                },
            )
            .serve_at(
                POLICY_PATH,
                FakePolicy {
                    calls: calls.clone(),
                    rules: Arc::new(Mutex::new(Vec::new())),
                },
            )
            .name(USBGUARD)
            .build()
            .await
            .expect("usbguard server");
        let login1 = bus
            .builder()
            .serve_at("/org/freedesktop/login1/user/self", FakeUser)
            .serve_at(SESSION, FakeSession { locked: true })
            .name(LOGIN1)
            .build()
            .await
            .expect("login1 server");

        let buses = Buses::with(bus.client().await);
        let (mut state_rx, _cmd_tx) = spawn(&Handle::current(), buses);
        wait_state(&mut state_rx, |s| s.available && s.blocked.len() == 1).await;

        // A stick plugged while locked, with no presence signal: only the unlock shows it.
        blocked.lock().unwrap().push((
            13,
            r#"block id 1111:2222 serial "S13" name "Late" with-interface 08:06:50"#.to_owned(),
        ));
        let session = login1
            .object_server()
            .interface::<_, FakeSession>(SESSION)
            .await
            .unwrap();
        session.get_mut().await.locked = false;
        session
            .get()
            .await
            .locked_hint_changed(session.signal_emitter())
            .await
            .unwrap();
        wait_state(&mut state_rx, |s| s.blocked.iter().any(|d| d.id == 13)).await;
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["listDevices(block)", "listDevices(block)"]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn blocked_devices_are_shown_again_after_the_connection_closes_and_no_command_is_sent_later(
    ) {
        let bus = TestBus::start();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let rule = r#"block id 0781:5581 serial "SER123" name "Stick" with-interface 08:06:50"#;
        let _usbguard = bus
            .builder()
            .serve_at(
                DEVICES_PATH,
                FakeDevices {
                    calls: calls.clone(),
                    blocked: Arc::new(Mutex::new(vec![(10, rule.to_owned())])),
                },
            )
            .serve_at(
                POLICY_PATH,
                FakePolicy {
                    calls: calls.clone(),
                    rules: Arc::new(Mutex::new(Vec::new())),
                },
            )
            .name(USBGUARD)
            .build()
            .await
            .expect("usbguard server");
        let buses = Buses::at(Handle::current(), &bus.address);
        let (mut state_rx, cmd_tx) = spawn(&Handle::current(), buses.clone());
        wait_state(&mut state_rx, |s| s.available && s.blocked.len() == 1).await;
        crate::testbus::cut(&buses, Bus::System).await;
        wait_state(&mut state_rx, |s| !s.available && s.blocked.is_empty()).await;
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::AllowAlways {
                id: 10,
                reply: Some(reply_tx),
            })
            .unwrap();
        cmd_tx
            .send(UsbguardCommand::AllowOnce {
                id: 10,
                reply: None,
            })
            .unwrap();
        let reply = timeout(WAIT, reply_rx).await.expect("answered in time");
        assert!(reply.expect("answered").is_err());
        wait_state(&mut state_rx, |s| s.available && s.blocked.len() == 1).await;
        assert_eq!(state_rx.borrow().refused, 2);
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(UsbguardCommand::AllowOnce {
                id: 10,
                reply: Some(reply_tx),
            })
            .unwrap();
        reply_rx.await.unwrap().unwrap();
        let calls = calls.lock().unwrap();
        let applied: Vec<_> = calls.iter().filter(|c| c.starts_with("apply")).collect();
        assert_eq!(applied, ["applyDevicePolicy(10, 0, false)"], "{calls:?}");
    }
}
