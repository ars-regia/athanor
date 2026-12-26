//! NetworkManager's secret agent (doc_lock_and_prompts.md, LP12, "Network secrets"; ADR-0158):
//! the session's one agent for Wi-Fi passwords, hosted by the trusted prompt so that a password
//! goes from Sal's secret field to NetworkManager through no other process of Athanor's.
//!
//! **Registration.** The bus thread starts [`follow`] once polkitd has accepted the agent, so the
//! process is non-dumpable by then (D42) and polkit's readiness never waits for NetworkManager.
//! `follow` serves the agent's object on the connection that registered with polkitd, follows the
//! owner of `org.freedesktop.NetworkManager` and registers with each new owner, retrying with
//! back-off. What fails on the agent's own side is tried again too, with the same back-off, for as
//! long as the bus thread runs. Nothing it meets is fatal: without NetworkManager, polkit is still
//! served.
//!
//! **Who may call.** Only the current owner of `org.freedesktop.NetworkManager`; every other
//! sender, and every call while the name has no owner, is refused with `PermissionDenied` and
//! reaches nothing. The agent saves and deletes nothing.
//!
//! **What it answers.** A Wi-Fi personal password (WPA or WPA3) that NetworkManager lets the
//! person type. Anything else, 802.1X among it, is answered `NoSecrets`. Each request goes to the
//! main loop's queue with a [`Reply`], and waits for it at most [`REPLY_TIMEOUT`]; a
//! `CancelGetSecrets`, a new owner of NetworkManager or the end of the wait withdraws it, which the
//! main loop hears as [`Report::NetworkWithdrawn`].
//!
//! **The password** comes back from the main loop in a `Zeroizing` buffer and goes into the reply,
//! which borrows it while zbus serialises it. It is never logged, and neither are the settings a
//! request carries. The copies this code cannot reach are LP12's residuals: zbus's message
//! buffers and the kernel's socket buffers.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use athanor_unit::text::{line, NAME_CHARS};
use tokio::sync::oneshot;
use tokio::time::{sleep, sleep_until, timeout, Instant};
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::{Connection, DBusError, ObjectPath, OwnedVariant, Variant};
use zeroize::Zeroizing;

use crate::bus::{next, Outbox, Report};
use crate::queue::MAX_TEXT_BYTES;

/// NetworkManager's well-known name.
pub const NM: &str = "org.freedesktop.NetworkManager";
const AGENT_MANAGER: &str = "org.freedesktop.NetworkManager.AgentManager";
const AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
/// Fixed by NetworkManager: it calls every agent at this path.
pub const AGENT_PATH: &str = "/org/freedesktop/NetworkManager/SecretAgent";
/// The agent's identifier, one per user for NetworkManager.
pub const AGENT_ID: &str = "os.athanor.PolkitAgent";
/// The setting a Wi-Fi personal password belongs to.
pub const SECURITY_SETTING: &str = "802-11-wireless-security";
/// How long NetworkManager's `GetSecrets` call waits from its send, then reads no answer
/// (`nm_secret_agent_get_secrets`, `src/core/settings/nm-secret-agent.c`: 120 000 ms).
const NM_GET_SECRETS_WAIT: Duration = Duration::from_millis(120_000);
/// How long a request waits for the person. It counts from the call's arrival, so it ends 5 s
/// before NetworkManager's wait and its `NoSecrets` reaches NetworkManager while it still reads
/// one.
pub const REPLY_TIMEOUT: Duration = NM_GET_SECRETS_WAIT.saturating_sub(Duration::from_secs(5));
/// The first wait before registering again with a NetworkManager that did not take the agent,
/// doubled at each attempt up to the cap. A refusal is tried again too: a restarted agent may
/// find its ID still held for the process it replaces.
const REGISTER_RETRY: Duration = Duration::from_secs(1);
const REGISTER_RETRY_CAP: Duration = Duration::from_secs(30);
/// `NM_SECRET_AGENT_GET_SECRETS_FLAG_ALLOW_INTERACTION` and `..._REQUEST_NEW`.
const ALLOW_INTERACTION: u32 = 0x1;
const REQUEST_NEW: u32 = 0x2;

/// The key management of a Wi-Fi personal network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    /// WPA or WPA2 Personal, `wpa-psk`.
    Wpa,
    /// WPA3 Personal, `sae`.
    Sae,
}

/// One `GetSecrets`, as the main loop sees it: no secret, and the network's name made safe to
/// show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secrets {
    /// The request's key within the agent.
    pub id: u64,
    /// The network's name: its SSID, or the profile's name without one, as one line of at most
    /// `NAME_CHARS` characters with no control or bidirectional formatting character.
    pub network: String,
    /// The key management the password is for.
    pub security: Security,
    /// NetworkManager asks again because the password it had was refused.
    pub retry: bool,
}

/// The person's answer to a network request.
pub enum Answer {
    /// The password typed, for the reply.
    Password(Zeroizing<String>),
    /// The person dismissed the prompt: `UserCanceled`.
    Cancelled,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Answer::Password(_) => f.write_str("Password(..)"),
            Answer::Cancelled => f.write_str("Cancelled"),
        }
    }
}

/// The answer a `GetSecrets` waits for. Dropped unsent, it answers `NoSecrets`.
pub struct Reply(oneshot::Sender<Answer>);

impl Reply {
    /// Answers the request; `false` when it no longer waits.
    pub fn send(self, answer: Answer) -> bool {
        self.0.send(answer).is_ok()
    }
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Reply(..)")
    }
}

/// A network request handed to the main loop.
#[derive(Debug)]
pub struct Network {
    /// What the prompt shows.
    pub request: Secrets,
    /// The answer the call waits for.
    pub reply: Reply,
}

/// WPA2 Personal: 8 to 63 printable ASCII characters, or 64 hexadecimal digits. WPA3
/// Personal: any non-empty password of at most 128 characters without a control character.
#[must_use]
pub fn password_acceptable(security: Security, password: &str) -> bool {
    match security {
        Security::Wpa => {
            let printable = password.chars().all(|c| c.is_ascii_graphic() || c == ' ');
            (printable && (8..=63).contains(&password.len()))
                || (password.len() == 64 && password.chars().all(|c| c.is_ascii_hexdigit()))
        }
        Security::Sae => {
            !password.is_empty()
                && password.chars().count() <= 128
                && !password.chars().any(char::is_control)
        }
    }
}

type Props = BTreeMap<String, OwnedVariant>;

/// The `connection` argument of `GetSecrets`, `a{sa{sv}}`, reduced while zbus deserialises it
/// to the three fields the agent reads: `connection.id`, `802-11-wireless.ssid` and the
/// security setting's `key-mgmt`. Every other value, `psk`, `802-1x` and `vpn` secrets
/// included, is skipped as `IgnoredAny`: it is never built into an owned value that would be
/// freed without being wiped. What this cannot reach is zbus's: the received message buffer,
/// which holds the whole dictionary as NetworkManager sent it until the call ends, and the
/// socket's and kernel's buffers. None of those is wiped.
struct ConnectionHints(BTreeMap<String, Props>);

impl zbus::Type for ConnectionHints {
    const SIGNATURE: &'static zbus::Signature = <BTreeMap<String, Props> as zbus::Type>::SIGNATURE;
}

/// The fields of the settings that `ConnectionHints` keeps, as (setting, key).
const KEPT: [(&str, &str); 3] = [
    ("connection", "id"),
    ("802-11-wireless", "ssid"),
    (SECURITY_SETTING, "key-mgmt"),
];

impl<'de> serde::Deserialize<'de> for ConnectionHints {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(HintsVisitor)
    }
}

struct HintsVisitor;

impl<'de> serde::de::Visitor<'de> for HintsVisitor {
    type Value = ConnectionHints;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the settings of a connection")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut kept = BTreeMap::new();
        while let Some(name) = map.next_key::<String>()? {
            let props = map.next_value_seed(Setting(&name))?;
            if !props.is_empty() {
                kept.insert(name, props);
            }
        }
        Ok(ConnectionHints(kept))
    }
}

/// A `connection` argument the agent never reads (`SaveSecrets`, `DeleteSecrets`), `a{sa{sv}}`.
/// Every value is skipped as `IgnoredAny`, so no secret in it is built into an owned value.
/// zbus's message buffer still holds it, as for `ConnectionHints`.
struct Discarded;

impl zbus::Type for Discarded {
    const SIGNATURE: &'static zbus::Signature = <BTreeMap<String, Props> as zbus::Type>::SIGNATURE;
}

impl<'de> serde::Deserialize<'de> for Discarded {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        serde::de::IgnoredAny::deserialize(deserializer).map(|_| Self)
    }
}

/// One setting, `a{sv}`, of which only the `KEPT` keys are built.
struct Setting<'a>(&'a str);

impl<'de> serde::de::DeserializeSeed<'de> for Setting<'_> {
    type Value = Props;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Props, D::Error> {
        deserializer.deserialize_map(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Setting<'_> {
    type Value = Props;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a setting")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Props, A::Error> {
        let mut kept = Props::new();
        while let Some(key) = map.next_key::<String>()? {
            if KEPT.contains(&(self.0, key.as_str())) {
                kept.insert(key, map.next_value()?);
            } else {
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok(kept)
    }
}

/// The string `key` of `setting`, when it is one.
fn text<'a>(settings: &'a BTreeMap<String, Props>, setting: &str, key: &str) -> Option<&'a str> {
    match &**settings.get(setting)?.get(key)? {
        Variant::Str(text) => Some(text.as_str()),
        _ => None,
    }
}

/// The SSID, an `ay`, when it is one.
fn ssid(settings: &BTreeMap<String, Props>) -> Option<Vec<u8>> {
    match &**settings.get("802-11-wireless")?.get("ssid")? {
        Variant::Array(array) if array.element_signature() == &zbus::Signature::U8 => array
            .iter()
            .map(|byte| match byte {
                Variant::U8(byte) => Some(*byte),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

/// What the prompt shows of a `GetSecrets`, or why it is answered `NoSecrets`: a request for
/// another setting or another key management, one that allows no interaction, one with no name
/// to show, and one whose texts are over LP11's bound.
fn request(
    settings: &BTreeMap<String, Props>,
    connection: &str,
    setting: &str,
    flags: u32,
) -> Result<(String, Security, bool), &'static str> {
    if setting != SECURITY_SETTING {
        return Err("this agent answers only Wi-Fi personal passwords");
    }
    if flags & ALLOW_INTERACTION == 0 {
        return Err("the request allows no interaction");
    }
    let id = text(settings, "connection", "id").unwrap_or_default();
    if connection.len() > MAX_TEXT_BYTES || id.len() > MAX_TEXT_BYTES {
        return Err("the request is over LP11's bounds");
    }
    let security = match text(settings, SECURITY_SETTING, "key-mgmt") {
        Some("wpa-psk") => Security::Wpa,
        Some("sae") => Security::Sae,
        _ => return Err("this agent answers only Wi-Fi personal passwords"),
    };
    let network = match ssid(settings) {
        Some(ssid) => line(&String::from_utf8_lossy(&ssid), NAME_CHARS),
        None => line(id, NAME_CHARS),
    };
    if network.trim().is_empty() {
        return Err("the network has no name to show");
    }
    Ok((network, security, flags & REQUEST_NEW != 0))
}

/// The reply of `GetSecrets`, `a{sa{sv}}`: the password and nothing else. It owns the password
/// in a buffer overwritten as it drops, and builds the dict, borrowing it, only while zbus
/// serialises it: an owned variant would copy it into a buffer freed without being wiped. The
/// copies in zbus's message buffer, which grows as zbus serialises the reply and may leave
/// earlier copies in memory it reallocated, and in the socket's buffers, are zbus's and the
/// kernel's, and are not wiped. No `Debug`: nothing can print it.
struct SecretsReply(Zeroizing<String>);

impl zbus::Type for SecretsReply {
    const SIGNATURE: &'static zbus::Signature =
        <HashMap<&str, HashMap<&str, Variant<'_>>> as zbus::Type>::SIGNATURE;
}

impl serde::Serialize for SecretsReply {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let psk = HashMap::from([("psk", Variant::from(self.0.as_str()))]);
        HashMap::from([(SECURITY_SETTING, psk)]).serialize(serializer)
    }
}

#[derive(Debug, DBusError)]
#[zbus(
    prefix = "org.freedesktop.NetworkManager.SecretAgent",
    impl_display = true
)]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    PermissionDenied(String),
    NoSecrets(String),
    UserCanceled(String),
    AgentCanceled(String),
    Failed(String),
}

/// A request the agent waits on.
struct Open {
    id: u64,
    connection: String,
    setting: String,
    cancel: oneshot::Sender<()>,
}

/// What the agent's object and [`follow`] share.
#[derive(Default)]
struct Shared {
    /// The owner of NetworkManager's name, the one sender admitted.
    nm: Mutex<Option<OwnedUniqueName>>,
    open: Mutex<Vec<Open>>,
    next: AtomicU64,
}

impl Shared {
    /// A new owner of NetworkManager's name, or none: the requests of the old one are withdrawn.
    fn owner(&self, owner: Option<OwnedUniqueName>) {
        if let Ok(mut nm) = self.nm.lock() {
            *nm = owner;
        }
        self.cancel(|_| true);
    }

    /// Withdraws the requests `which` picks.
    fn cancel(&self, which: impl Fn(&Open) -> bool) {
        if let Ok(mut open) = self.open.lock() {
            let mut kept = Vec::new();
            for request in open.drain(..) {
                if which(&request) {
                    // The request has already ended when the send fails.
                    request.cancel.send(()).ok();
                } else {
                    kept.push(request);
                }
            }
            *open = kept;
        }
    }
}

/// Ends a request's place however its call ends, and tells the main loop, which drops the
/// request if it still holds it: a request answered from the main loop is gone from it already.
struct Slot<'a> {
    shared: &'a Shared,
    outbox: &'a Outbox,
    id: u64,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if let Ok(mut open) = self.shared.open.lock() {
            open.retain(|request| request.id != self.id);
        }
        self.outbox.send(Report::NetworkWithdrawn(self.id));
    }
}

/// `org.freedesktop.NetworkManager.SecretAgent`.
struct Agent {
    outbox: Outbox,
    shared: Arc<Shared>,
}

impl Agent {
    /// Only the unique name that owns `org.freedesktop.NetworkManager` now may call the agent.
    fn check(&self, header: &Header<'_>, method: &str) -> Result<(), AgentError> {
        let sender = header.sender();
        let admitted = self.shared.nm.lock().is_ok_and(
            |nm| matches!((sender, nm.as_ref()), (Some(s), Some(nm)) if s.as_str() == nm.as_str()),
        );
        if admitted {
            return Ok(());
        }
        eprintln!(
            "<4>athanor-polkit-agent: a {method} from {}, not NetworkManager, refused",
            sender.map_or("no sender", |s| s.as_str())
        );
        Err(AgentError::PermissionDenied(
            "only NetworkManager may call this agent".to_owned(),
        ))
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.SecretAgent")]
impl Agent {
    async fn get_secrets(
        &self,
        connection: ConnectionHints,
        connection_path: ObjectPath<'_>,
        setting_name: String,
        _hints: Vec<String>,
        flags: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<SecretsReply, AgentError> {
        self.check(&header, "GetSecrets")?;
        // `connection` holds the three fields `request` reads and no secret: see
        // `ConnectionHints`.
        let (network, security, retry) = request(
            &connection.0,
            connection_path.as_str(),
            &setting_name,
            flags,
        )
        .map_err(|why| AgentError::NoSecrets(why.to_owned()))?;
        let id = self.shared.next.fetch_add(1, Ordering::Relaxed);
        let (cancel, cancelled) = oneshot::channel();
        self.shared
            .open
            .lock()
            .map_err(|_| AgentError::Failed("the agent is broken".to_owned()))?
            .push(Open {
                id,
                connection: connection_path.as_str().to_owned(),
                setting: setting_name,
                cancel,
            });
        let _slot = Slot {
            shared: &self.shared,
            outbox: &self.outbox,
            id,
        };
        let (reply, answer) = oneshot::channel();
        let request = Secrets {
            id,
            network,
            security,
            retry,
        };
        if !self.outbox.send(Report::Network(Network {
            request,
            reply: Reply(reply),
        })) {
            return Err(AgentError::NoSecrets("the prompt has ended".to_owned()));
        }
        answered(answer, cancelled, REPLY_TIMEOUT).await
    }

    fn cancel_get_secrets(
        &self,
        connection_path: ObjectPath<'_>,
        setting_name: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check(&header, "CancelGetSecrets")?;
        self.shared.cancel(|open| {
            open.connection == connection_path.as_str() && open.setting == setting_name
        });
        Ok(())
    }

    // Nothing is ever stored here, so there is nothing to delete; and nothing is saved.
    fn save_secrets(
        &self,
        _connection: Discarded,
        _connection_path: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check(&header, "SaveSecrets")?;
        Err(AgentError::Failed("this agent keeps no secrets".to_owned()))
    }

    fn delete_secrets(
        &self,
        _connection: Discarded,
        _connection_path: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.check(&header, "DeleteSecrets")
    }
}

/// The reply of a `GetSecrets` whose request went to the main loop: the person's answer, or
/// `NoSecrets` when none comes within `limit` or the prompt could not take the request, or
/// `AgentCanceled` once it is withdrawn.
async fn answered(
    answer: oneshot::Receiver<Answer>,
    cancelled: oneshot::Receiver<()>,
    limit: Duration,
) -> Result<SecretsReply, AgentError> {
    tokio::select! {
        answer = timeout(limit, answer) => match answer {
            Ok(Ok(Answer::Password(password))) => Ok(SecretsReply(password)),
            Ok(Ok(Answer::Cancelled)) => {
                Err(AgentError::UserCanceled("the person canceled".to_owned()))
            }
            // The queue refused the request, or the prompt could not be shown.
            Ok(Err(_)) => Err(AgentError::NoSecrets("no prompt answered".to_owned())),
            Err(_) => Err(AgentError::NoSecrets("no answer in time".to_owned())),
        },
        _ = cancelled => Err(AgentError::AgentCanceled(
            "the request was withdrawn".to_owned(),
        )),
    }
}

/// The wait before the next try after `attempts` that failed.
pub(crate) fn backoff(attempts: u32) -> Duration {
    REGISTER_RETRY
        .saturating_mul(1 << attempts.min(5))
        .min(REGISTER_RETRY_CAP)
}

/// Serves the agent on `serve` and registers it with every owner of NetworkManager's name, which
/// `watch` follows and `query` reads. Runs until the bus thread ends: a failure is logged the first
/// time and all of it tried again with back-off, and never ends the polkit agent (LP12).
pub(crate) async fn follow(
    serve: Connection,
    query: Connection,
    watch: Connection,
    outbox: Outbox,
) {
    let shared = Arc::new(Shared::default());
    let mut attempts: u32 = 0;
    while let Err(error) = run(&serve, &query, &watch, &outbox, &shared).await {
        if attempts == 0 {
            eprintln!(
                "<3>athanor-polkit-agent: the NetworkManager secret agent failed, and Wi-Fi passwords cannot be asked until it starts; trying again: {error}"
            );
        }
        sleep(backoff(attempts)).await;
        attempts = attempts.saturating_add(1);
    }
}

/// Returns once the connection `watch` has ended, which ends the bus thread too.
async fn run(
    serve: &Connection,
    query: &Connection,
    watch: &Connection,
    outbox: &Outbox,
    shared: &Arc<Shared>,
) -> zbus::Result<()> {
    // The subscription first, then the read it covers.
    let mut owners = zbus::fdo::DBusProxy::new(watch)
        .await?
        .receive_name_owner_changed_with_args(&[(0, NM)])
        .await?;
    // Served once: after a failure the object is still there, and `at` leaves it as it is.
    serve
        .object_server()
        .at(
            AGENT_PATH,
            Agent {
                outbox: outbox.clone(),
                shared: Arc::clone(shared),
            },
        )
        .await?;
    let owner = first_owner(&zbus::fdo::DBusProxy::new(query).await?).await?;
    let mut retry = owner.as_ref().map(|_| Instant::now());
    shared.owner(owner);
    let mut attempts: u32 = 0;
    loop {
        tokio::select! {
            changed = next(&mut owners) => {
                let Some(changed) = changed else { return Ok(()) };
                let owner: Option<OwnedUniqueName> =
                    changed.args()?.new_owner().as_ref().map(|name| name.to_owned().into());
                retry = owner.as_ref().map(|_| Instant::now());
                attempts = 0;
                shared.owner(owner);
            }
            () = async {
                match retry {
                    Some(at) => sleep_until(at).await,
                    None => std::future::pending().await,
                }
            }, if retry.is_some() => {
                retry = None;
                let owner = shared.nm.lock().ok().and_then(|nm| nm.clone());
                let Some(owner) = owner else { continue };
                if let Err(error) = register(serve, &owner).await {
                    if attempts == 0 {
                        eprintln!(
                            "<4>athanor-polkit-agent: NetworkManager did not take the secret agent; trying again: {error}"
                        );
                    }
                    // At most 30 s past now: an Instant does not overflow there.
                    retry = Instant::now().checked_add(backoff(attempts));
                    attempts = attempts.saturating_add(1);
                }
            }
        }
    }
}

/// The owner of NetworkManager's name as the agent starts, or none when the bus says it has
/// none. Any other failure, a timeout among them, is logged and the read tried again with
/// back-off: it says nothing of whether NetworkManager runs. A change of owner meanwhile waits
/// in the subscription `run` made before.
async fn first_owner(dbus: &zbus::fdo::DBusProxy<'_>) -> zbus::Result<Option<OwnedUniqueName>> {
    let mut attempts: u32 = 0;
    loop {
        match dbus.get_name_owner(NM.try_into()?).await {
            Ok(owner) => return Ok(Some(owner)),
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => return Ok(None),
            Err(error) => {
                if attempts == 0 {
                    eprintln!(
                        "<4>athanor-polkit-agent: cannot read NetworkManager's owner; trying again: {error}"
                    );
                }
                sleep(backoff(attempts)).await;
                attempts = attempts.saturating_add(1);
            }
        }
    }
}

/// `RegisterWithCapabilities` with the owner `nm`, from the connection that serves the agent,
/// which NetworkManager calls back. No capability.
async fn register(serve: &Connection, nm: &OwnedUniqueName) -> zbus::Result<()> {
    serve
        .call_method(
            Some(nm.as_str()),
            AGENT_MANAGER_PATH,
            Some(AGENT_MANAGER),
            "RegisterWithCapabilities",
            &(AGENT_ID, 0u32),
        )
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use zbus::Array;

    use super::*;

    fn owned(value: Variant<'_>) -> OwnedVariant {
        value.try_to_owned().expect("owned value")
    }

    fn settings(id: &str, ssid: Option<&[u8]>, key_mgmt: &str) -> BTreeMap<String, Props> {
        let mut settings = BTreeMap::from([
            (
                "connection".to_owned(),
                Props::from([("id".to_owned(), owned(Variant::from(id)))]),
            ),
            (
                SECURITY_SETTING.to_owned(),
                Props::from([("key-mgmt".to_owned(), owned(Variant::from(key_mgmt)))]),
            ),
        ]);
        if let Some(ssid) = ssid {
            settings.insert(
                "802-11-wireless".to_owned(),
                Props::from([(
                    "ssid".to_owned(),
                    owned(Variant::from(Array::from(ssid.to_vec()))),
                )]),
            );
        }
        settings
    }

    fn name(settings: &BTreeMap<String, Props>) -> Option<String> {
        request(settings, "/s/1", SECURITY_SETTING, 1)
            .ok()
            .map(|(network, _, _)| network)
    }

    #[test]
    fn only_a_personal_password_with_interaction_is_asked() {
        let home = settings("Home", Some(b"Home"), "wpa-psk");
        assert_eq!(
            request(&home, "/s/1", SECURITY_SETTING, 0x3),
            Ok(("Home".to_owned(), Security::Wpa, true))
        );
        let sae = settings("Home", Some(b"Home"), "sae");
        assert_eq!(
            request(&sae, "/s/1", SECURITY_SETTING, 0x1),
            Ok(("Home".to_owned(), Security::Sae, false))
        );
        assert!(request(&home, "/s/1", SECURITY_SETTING, 0x0).is_err());
        // 802.1X: its own setting, or WPA Enterprise's key management.
        assert!(request(&home, "/s/1", "802-1x", 0x1).is_err());
        let eap = settings("Campus", Some(b"Campus"), "wpa-eap");
        assert!(request(&eap, "/s/1", SECURITY_SETTING, 0x1).is_err());
        assert!(request(&home, "/s/1", "vpn", 0x1).is_err());
    }

    #[test]
    fn a_hostile_name_of_300_characters_is_shown_as_one_bounded_line() {
        let hostile = format!("\u{202E}{}\u{2066}\n\u{7}", "w".repeat(300));
        let shown = name(&settings(&hostile, None, "wpa-psk")).expect("a name");
        assert_eq!(shown.chars().count(), NAME_CHARS);
        assert!(shown.chars().all(|c| c == 'w'), "{shown:?}");
        // The SSID, when there is one, is the name.
        let ssid = settings("Profile", Some("Caf\u{e9}\u{202E}".as_bytes()), "wpa-psk");
        assert_eq!(name(&ssid).as_deref(), Some("Caf\u{e9}"));
        // A name made only of what is removed is no name.
        assert_eq!(name(&settings("\u{202E}\u{7}", None, "wpa-psk")), None);
    }

    #[test]
    fn texts_over_lp11s_bound_are_refused() {
        let long = "n".repeat(MAX_TEXT_BYTES + 1);
        let home = settings("Home", Some(b"Home"), "wpa-psk");
        assert!(request(
            &settings(&long, Some(b"Home"), "wpa-psk"),
            "/s/1",
            SECURITY_SETTING,
            1
        )
        .is_err());
        assert!(request(&home, &long, SECURITY_SETTING, 1).is_err());
    }

    #[test]
    fn password_rules() {
        assert!(password_acceptable(Security::Wpa, "correct horse"));
        assert!(!password_acceptable(Security::Wpa, "short"));
        assert!(!password_acceptable(Security::Wpa, &"g".repeat(64)));
        assert!(password_acceptable(Security::Wpa, &"a1".repeat(32)));
        assert!(!password_acceptable(Security::Wpa, "pässwörd-long"));
        assert!(password_acceptable(Security::Sae, "pässwörd"));
        assert!(!password_acceptable(Security::Sae, ""));
        assert!(!password_acceptable(Security::Sae, "new\nline"));
        assert!(!password_acceptable(Security::Sae, &"a".repeat(129)));
    }

    #[test]
    fn the_reply_carries_the_psk_and_nothing_else() {
        let reply = SecretsReply(Zeroizing::new("hunter2hunter2".into()));
        // The password is overwritten as the reply drops.
        fn overwritten<T: zeroize::ZeroizeOnDrop>(_: &T) {}
        overwritten(&reply.0);
        let ctxt = zbus::wire::serialized::Context::new(zbus::wire::LE, 0);
        let bytes = zbus::wire::to_bytes(ctxt, &reply).expect("serialised");
        let (reply, _): (BTreeMap<String, Props>, _) = bytes.deserialize().expect("read back");
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[SECURITY_SETTING].len(), 1);
        assert_eq!(
            text(&reply, SECURITY_SETTING, "psk"),
            Some("hunter2hunter2")
        );
    }

    #[test]
    fn neither_the_password_nor_its_reply_is_shown_by_debug() {
        let shown = format!(
            "{:?} {:?}",
            Answer::Password(Zeroizing::new("hunter2".into())),
            Reply(oneshot::channel().0)
        );
        assert!(!shown.contains("hunter2"), "{shown}");
    }

    /// `GetSecrets`' connection keeps `connection.id`, the SSID and `key-mgmt`, and nothing of
    /// the psk, an 802.1X password or a VPN's secrets; `SaveSecrets`' reads as nothing.
    #[test]
    fn the_hints_keep_three_fields_and_drop_every_secret() {
        let mut full = settings("Home", Some(b"Home"), "wpa-psk");
        full.get_mut(SECURITY_SETTING)
            .expect("security")
            .insert("psk".to_owned(), owned(Variant::from("hunter2hunter2")));
        full.get_mut("connection")
            .expect("connection")
            .insert("uuid".to_owned(), owned(Variant::from("0-1")));
        full.insert(
            "802-1x".to_owned(),
            Props::from([("password".to_owned(), owned(Variant::from("eap-secret")))]),
        );
        full.insert(
            "vpn".to_owned(),
            Props::from([("secrets".to_owned(), owned(Variant::from("vpn-secret")))]),
        );
        let ctxt = zbus::wire::serialized::Context::new(zbus::wire::LE, 0);
        let bytes = zbus::wire::to_bytes(ctxt, &full).expect("serialised");
        let (hints, _): (ConnectionHints, _) = bytes.deserialize().expect("read back");
        assert_eq!(
            hints.0.keys().collect::<Vec<_>>(),
            ["802-11-wireless", SECURITY_SETTING, "connection"]
        );
        for (setting, props) in &hints.0 {
            for key in props.keys() {
                assert!(
                    KEPT.contains(&(setting.as_str(), key.as_str())),
                    "{setting}.{key}"
                );
            }
        }
        assert_eq!(
            text(&hints.0, SECURITY_SETTING, "key-mgmt"),
            Some("wpa-psk")
        );
        assert_eq!(text(&hints.0, SECURITY_SETTING, "psk"), None);
        let _: (Discarded, _) = bytes.deserialize().expect("read as nothing");
    }

    /// No answer within the limit is `NoSecrets`, and the request's place ends with the call:
    /// it leaves the open requests and the main loop hears it withdrawn.
    #[tokio::test(flavor = "current_thread")]
    async fn no_answer_in_time_is_no_secrets_and_withdraws_the_request() {
        let (reports, heard) = std::sync::mpsc::channel();
        let outbox = Outbox::for_tests(reports);
        let shared = Shared::default();
        let (cancel, cancelled) = oneshot::channel();
        shared.open.lock().expect("open").push(Open {
            id: 7,
            connection: "/s/1".to_owned(),
            setting: SECURITY_SETTING.to_owned(),
            cancel,
        });
        // The reply stays held, unanswered, as by a prompt the person leaves open.
        let (_reply, answer) = oneshot::channel::<Answer>();
        let outcome = {
            let _slot = Slot {
                shared: &shared,
                outbox: &outbox,
                id: 7,
            };
            answered(answer, cancelled, Duration::from_millis(20)).await
        };
        assert!(
            matches!(&outcome, Err(AgentError::NoSecrets(why)) if why == "no answer in time"),
            "{:?}",
            outcome.err()
        );
        assert!(shared.open.lock().expect("open").is_empty());
        assert!(matches!(heard.try_recv(), Ok(Report::NetworkWithdrawn(7))));
    }

    #[test]
    fn the_registration_backs_off_to_its_cap() {
        assert_eq!(backoff(0), REGISTER_RETRY);
        assert_eq!(backoff(1), REGISTER_RETRY * 2);
        assert_eq!(backoff(20), REGISTER_RETRY_CAP);
    }
}
