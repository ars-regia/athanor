//! BlueZ as the Bluetooth module shows it (doc_bar.md, BR3; doc_control_center.md, CC3): the
//! adapter's power, the paired devices, the devices nearby while discovering, and pairing with
//! a confirmation. One model per process mirrors BlueZ, is its default agent, and publishes a
//! [`BluetoothState`]; the shell's surfaces only draw it. Device names come from the radio:
//! they are sanitised and bounded here.
//!
//! The session's one default agent is the model of `athanor-sessiond`, the only process that
//! sends `BluetoothCommand::RegisterAgent` (doc_session_daemons.md SD24); every other model
//! registers none and never writes `Pairable`. The agent answers only the current owner of
//! `org.bluez` (the mirror follows the owner across a BlueZ restart), and only about the
//! device whose pairing the person started from the shell: every other request is rejected
//! before anything shows. It never types a code:
//! the capability is DisplayYesNo, so the person compares six digits on both screens. A code
//! is shown to the person and never logged.
//!
//! The adapter is bondable only while that pairing runs. Registering an agent makes BlueZ set
//! the adapter bondable (`adapter_set_io_capability`), and a bondable adapter accepts a remote
//! device's bonding request. Where neither side asks for MITM protection, the kernel confirms
//! that request itself, asking no agent, whenever the local IO capability is NoInputNoOutput
//! (`hci_user_confirm_request_evt`, `smp.c` alike), and any process may register the default
//! agent that sets it. `Pairable` false clears the kernel's bondable flag
//! (`MGMT_OP_SET_BONDABLE`), which refuses every bonding request the adapter did not start
//! (`hci_io_capa_request_evt`, `smp_cmd_pairing_req`) whoever the default agent is: the model
//! keeps it false outside a pairing, and turns it off again whenever BlueZ or another process
//! turns it on.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use athanor_bus_api::osd1;
use athanor_unit::text::{line, NAME_CHARS};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::time::timeout;
#[cfg(feature = "agents")]
use zbus::message::Header;
#[cfg(feature = "agents")]
use zbus::DBusError;
use zbus::{Connection, Proxy};
use zbus::{ObjectPath, Variant};

use crate::client::{Client, Next};
use crate::mirror::{self, Snapshot, Source, TIMEOUT};
use crate::props::{self, Objects, Props, PROPERTIES};
use crate::runtime::{Bus, Buses};

pub const BLUEZ: &str = "org.bluez";
/// BlueZ's object manager.
pub const ROOT: &str = "/";
pub const ADAPTER: &str = "org.bluez.Adapter1";
pub const DEVICE: &str = "org.bluez.Device1";
pub const AGENT_MANAGER: &str = "org.bluez.AgentManager1";
pub const AGENT_MANAGER_PATH: &str = "/org/bluez";
pub const AGENT_IFACE: &str = "org.bluez.Agent1";
/// Exported only by a model that registers the agent: athanor-sessiond's (SD24).
pub const AGENT_PATH: &str = "/os/athanor/SessionDaemon/BluezAgent";
/// The shell shows a passkey and asks yes or no; it never types one.
pub const CAPABILITY: &str = "DisplayYesNo";
pub const MAX_DEVICES: usize = 16;
#[cfg(feature = "agents")]
const MAX_CODE_CHARS: usize = 16;
/// How long a request waits for the person: inside BlueZ's own 60 s, so BlueZ hears
/// `Canceled` from the agent rather than giving up on it.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(50);
/// `Pair` waits for the person, so it is allowed longer than any other call.
const PAIR_TIMEOUT: Duration = Duration::from_secs(120);
/// BlueZ's answer to `Powered = true` while the kernel blocks the adapter.
const BLOCKED: &str = "org.bluez.Error.Blocked";
/// Past the last moment athanor-osd answers.
const UNBLOCK_TIMEOUT: Duration = Duration::from_secs(20);
/// What the shell has not taken yet: a request is rejected rather than queued behind one.
const REQUESTS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub path: String,
    pub label: String,
    pub icon: &'static str,
    pub paired: bool,
    pub connected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BluetoothState {
    pub adapter: String,
    pub powered: bool,
    pub discovering: bool,
    /// The adapter accepts bonding (BlueZ's `Pairable`, the kernel's bondable flag).
    pub pairable: bool,
    /// Other devices find this adapter (BlueZ's `Discoverable`).
    pub discoverable: bool,
    pub paired: Vec<Device>,
    /// Unpaired devices with a name, only while discovering.
    pub nearby: Vec<Device>,
    /// Counts the commands of the person that BlueZ refused or did not answer: the state is
    /// published again after each, so a reader that sees this change knows its last action
    /// did not complete. Beyond the plan's fields, so the bar keeps its "action did not
    /// complete" note. Always 0 in the value of [`state`]; the model fills it in.
    pub refused: u32,
}

/// The icon the theme has for each of BlueZ's `Icon` kinds; the last, generic, for any other.
const KINDS: [(&[&str], &str); 8] = [
    (
        &["audio-headphones", "audio-headset"],
        "audio-headphones-symbolic",
    ),
    (&["audio-card", "audio-speakers"], "audio-speakers-symbolic"),
    (&["input-keyboard"], "input-keyboard-symbolic"),
    (&["input-mouse", "input-tablet"], "input-mouse-symbolic"),
    (&["input-gaming"], "input-gaming-symbolic"),
    (&["phone"], "phone-symbolic"),
    (&["computer"], "computer-symbolic"),
    (&[], "bluetooth-symbolic"),
];

/// Every icon [`icon`] maps to, from the same table: a page looks them up before it knows its
/// devices' kinds.
pub const ICONS: [&str; KINDS.len()] = {
    let mut names = [""; KINDS.len()];
    let mut i = 0;
    while i < KINDS.len() {
        names[i] = KINDS[i].1;
        i += 1;
    }
    names
};

/// BlueZ's `Icon` property, mapped to an icon the theme has; anything else is generic.
pub fn icon(bluez: &str) -> &'static str {
    let generic = KINDS[KINDS.len() - 1].1;
    KINDS
        .iter()
        .find(|(kinds, _)| kinds.contains(&bluez))
        .map_or(generic, |(_, name)| name)
}

fn name(props: &Props, key: &str) -> Option<String> {
    props::get_str(props, key)
        .map(|text| line(text, NAME_CHARS))
        .filter(|text| !text.trim().is_empty())
}

fn device(path: &str, props: &Props) -> Option<Device> {
    let paired = props::get_bool(props, "Paired").unwrap_or(false);
    // BlueZ fills `Alias` with the address when a device has no name: an unpaired device
    // needs a real `Name`, or the list fills with addresses.
    let label = if paired {
        name(props, "Alias").or_else(|| name(props, "Name"))
    } else {
        name(props, "Name")
    }?;
    Some(Device {
        path: path.to_owned(),
        label,
        icon: icon(props::get_str(props, "Icon").unwrap_or_default()),
        paired,
        connected: props::get_bool(props, "Connected").unwrap_or(false),
    })
}

/// Whether a keyboard or a mouse is connected through `adapter`, by its icon. BlueZ has none for
/// one device that is both, which only its input service tells.
#[cfg(feature = "network")]
pub(crate) fn has_input(objects: &Objects, adapter: &str) -> bool {
    // The Human Interface Device service, and the one over GATT.
    const INPUT: [&str; 2] = [
        "00001124-0000-1000-8000-00805f9b34fb",
        "00001812-0000-1000-8000-00805f9b34fb",
    ];
    objects
        .values()
        .filter_map(|interfaces| interfaces.get(DEVICE))
        .filter(|props| {
            props::get_path(props, "Adapter").as_deref() == Some(adapter)
                && props::get_bool(props, "Connected") == Some(true)
        })
        .any(
            |props| match icon(props::get_str(props, "Icon").unwrap_or_default()) {
                "input-keyboard-symbolic" | "input-mouse-symbolic" => true,
                "bluetooth-symbolic" => props::get_strs(props, "UUIDs")
                    .is_some_and(|uuids| uuids.iter().any(|uuid| INPUT.contains(&uuid.as_str()))),
                _ => false,
            },
        )
}

/// The module's state; `None` without an adapter, and then the module hides. With several
/// adapters the first by path is shown.
pub fn state(objects: &Objects) -> Option<BluetoothState> {
    let (adapter, adapter_props) = objects
        .iter()
        .find_map(|(path, interfaces)| Some((path, interfaces.get(ADAPTER)?)))?;
    let discovering = props::get_bool(adapter_props, "Discovering").unwrap_or(false);
    let (mut paired, mut nearby): (Vec<Device>, Vec<Device>) = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let props = interfaces.get(DEVICE)?;
            (props::get_path(props, "Adapter").as_deref() == Some(adapter.as_str()))
                .then_some(())?;
            device(path, props)
        })
        .partition(|device| device.paired);
    paired.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| a.label.cmp(&b.label))
    });
    paired.truncate(MAX_DEVICES);
    if discovering {
        nearby.sort_by(|a, b| a.label.cmp(&b.label));
        nearby.truncate(MAX_DEVICES);
    } else {
        nearby.clear();
    }
    Some(BluetoothState {
        adapter: adapter.clone(),
        powered: props::get_bool(adapter_props, "Powered").unwrap_or(false),
        discovering,
        pairable: props::get_bool(adapter_props, "Pairable").unwrap_or(false),
        discoverable: props::get_bool(adapter_props, "Discoverable").unwrap_or(false),
        paired,
        nearby,
        refused: 0,
    })
}

pub fn module_icon(state: &BluetoothState) -> &'static str {
    if !state.powered {
        "bluetooth-disabled-symbolic"
    } else if state.paired.iter().any(|device| device.connected) {
        "bluetooth-active-symbolic"
    } else {
        "bluetooth-symbolic"
    }
}

/// A passkey as six digits; `None` beyond six digits, which Bluetooth never sends.
pub fn passkey_label(passkey: u32) -> Option<String> {
    (passkey <= 999_999).then(|| format!("{passkey:06}"))
}

/// A device's label for the confirmation page.
pub fn device_label(objects: &Objects, path: &str) -> Option<String> {
    let props = props::lookup(objects, path, DEVICE)?;
    name(props, "Alias").or_else(|| name(props, "Name"))
}

/// The label of `path` when it is a device of the adapter [`state`] shows, not paired, with a
/// name; `None` for any other path. Read from the objects themselves, not from a
/// [`BluetoothState`], whose nearby list is bounded and empty while the adapter does not
/// discover.
pub fn unpaired_label(objects: &Objects, path: &str) -> Option<String> {
    let adapter = objects
        .iter()
        .find_map(|(path, interfaces)| interfaces.contains_key(ADAPTER).then_some(path))?;
    let props = props::lookup(objects, path, DEVICE)?;
    let ours = props::get_path(props, "Adapter").as_deref() == Some(adapter.as_str());
    let paired = props::get_bool(props, "Paired").unwrap_or(false);
    (ours && !paired).then(|| device_label(objects, path))?
}

/// What the person can ask of BlueZ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BluetoothCommand {
    /// Registers the model's pairing agent with BlueZ as the default, now and again with every
    /// new owner of it. BlueZ lets one agent be the default, so the process that owns the
    /// pairing requests sends this and no other: a model that never gets it registers nothing.
    #[cfg(feature = "agents")]
    RegisterAgent,
    /// Registers the model's pairing agent with BlueZ without asking to be the default, for a
    /// second process that pairs devices the person picked in its own surface. BlueZ routes
    /// the pairing of a device to the agent of the process that called `Pair`, so the default
    /// agent stays `athanor-sessiond`'s. A model that got this command never writes the
    /// adapter's `Pairable`: that stays with the process that owns the default agent, and an
    /// outgoing `Pair` does not need it.
    #[cfg(feature = "agents")]
    RegisterGuestAgent,
    Power(bool),
    /// Other devices may find this adapter.
    Discoverable(bool),
    /// Look for devices nearby, for as long as a popover shows them. The model starts it
    /// again when the adapter powers on or BlueZ restarts under it. Never counted as refused:
    /// no one acts on a discovery that did not start.
    Discovery(bool),
    Connect(String),
    Disconnect(String),
    /// Pairs, then trusts and connects. A second `Pair` while one is queued or running is
    /// dropped. However it ends, the model then sends [`PairingRequest::Finished`].
    Pair(String),
    /// Ends the pairing of this device: one still queued is dropped, and its
    /// [`PairingRequest::Finished`] sent; one that runs is cancelled, as BlueZ's
    /// `CancelPairing`, and calls no `Pair` if it has not yet. Never queued.
    CancelPairing(String),
    /// Removes the device (BlueZ's `RemoveDevice`).
    Forget(String),
}

/// The person's answer to a [`PairingRequest::Confirm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PairingReply {
    Accept,
    Decline,
}

/// What the pairing agent asks the shell to show. A request nobody takes up is rejected, so
/// the shell takes them from the receiver `spawn` returns for as long as it runs.
#[derive(Debug)]
pub enum PairingRequest {
    /// Both devices show `code`: pair only if they agree. No reply within the timeout is
    /// `org.bluez.Error.Canceled` to BlueZ, and a dropped `reply` is a decline.
    Confirm {
        label: String,
        code: String,
        reply: oneshot::Sender<PairingReply>,
    },
    /// A code to type on the other device. The model asks for no answer (`reply` is `None`);
    /// a surface that draws a prompt of `athanor-sessiond`'s gives one, and a decline there
    /// ends the pairing.
    Display {
        label: String,
        code: String,
        /// Where the person's answer goes: `None` from the model, given by a surface that draws
        /// a prompt of `athanor-sessiond`'s.
        reply: Option<oneshot::Sender<PairingReply>>,
    },
    /// BlueZ, or the loss of BlueZ, ended the pairing the page shows: close it.
    Withdrawn,
    /// The pairing of `device` is done, and the next one may start: `paired` says BlueZ's `Pair`
    /// succeeded, `connected` that the device was then trusted and connected. A pairing
    /// cancelled after `Pair` is neither trusted nor connected; one dropped before it ran is
    /// neither paired nor connected.
    Finished {
        /// The object path of the device.
        device: String,
        /// BlueZ's `Pair` succeeded.
        paired: bool,
        /// The device was then trusted and connected.
        connected: bool,
    },
}

/// What the agent and the model share.
struct Shared {
    /// The device the person pressed to pair, until `Pair` returns.
    pairing: Mutex<Option<String>>,
    /// The running pairing was cancelled: it calls no `Pair` of BlueZ if it has not yet.
    abandoned: AtomicBool,
    cancel: Notify,
    /// A request is waiting for the person.
    #[cfg(feature = "agents")]
    busy: AtomicBool,
    /// The model is a guest (`RegisterGuestAgent`): it never writes the adapter's `Pairable`.
    guest: AtomicBool,
    /// The model was told it owns the default agent (`RegisterAgent`): only then does it own
    /// the adapter's `Pairable`, also on exit.
    owner: AtomicBool,
    /// The shell was sent a page and has not been told to close it.
    shown: AtomicBool,
    requests: mpsc::Sender<PairingRequest>,
}

impl Shared {
    /// Whether the model was told to register an agent, as the default's owner or as a guest.
    #[cfg(feature = "agents")]
    fn registers(&self) -> bool {
        self.owner.load(Ordering::SeqCst) || self.guest.load(Ordering::SeqCst)
    }

    fn pairing(&self) -> Option<String> {
        self.pairing.lock().ok().and_then(|pairing| pairing.clone())
    }

    fn set_pairing(&self, device: Option<String>) {
        if let Ok(mut pairing) = self.pairing.lock() {
            *pairing = device;
        }
    }

    /// Ends the pairing of `device` unless a newer owner of BlueZ already cleared it and let
    /// another start; true when no pairing is left.
    fn finish_pairing(&self, device: &str) -> bool {
        match self.pairing.lock() {
            Ok(mut pairing) => {
                if pairing.as_deref() == Some(device) {
                    *pairing = None;
                }
                pairing.is_none()
            }
            Err(_) => true,
        }
    }

    /// Ends the request in progress, and tells the shell to close its page.
    fn withdraw(&self) {
        self.cancel.notify_waiters();
        if self.shown.swap(false, Ordering::SeqCst) {
            // A full queue or a shell that is gone: nothing is left to close.
            self.requests.try_send(PairingRequest::Withdrawn).ok();
        }
    }
}

/// Clears `busy` however the request ends.
#[cfg(feature = "agents")]
struct Busy<'a>(&'a AtomicBool);

#[cfg(feature = "agents")]
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(feature = "agents")]
#[derive(Debug, DBusError)]
#[zbus(prefix = "org.bluez.Error", impl_display = true)]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
    Canceled(String),
}

#[cfg(feature = "agents")]
fn rejected(why: &str) -> AgentError {
    AgentError::Rejected(why.to_owned())
}

/// `org.bluez.Agent1`, served on the system connection.
#[cfg(feature = "agents")]
struct Agent {
    bluez: watch::Receiver<Snapshot>,
    shared: Arc<Shared>,
    timeout: Duration,
}

#[cfg(feature = "agents")]
impl Agent {
    /// Only the unique name that owns `org.bluez` now may call the agent.
    fn require_bluez(&self, header: &Header<'_>, method: &str) -> Result<(), AgentError> {
        let sender = header.sender().map(|sender| sender.as_str());
        if sender.is_some() && sender == self.bluez.borrow().owner.as_deref() {
            return Ok(());
        }
        tracing::warn!(
            method,
            sender = sender.unwrap_or(""),
            "a Bluetooth agent call from a process that is not BlueZ was refused"
        );
        Err(rejected("only BlueZ may call this agent"))
    }

    /// Only the device whose pairing the person started from the shell.
    fn started_here(&self, device: &ObjectPath<'_>, method: &str) -> Result<(), AgentError> {
        if self.shared.pairing().as_deref() == Some(device.as_str()) {
            return Ok(());
        }
        tracing::info!(
            method,
            "a Bluetooth request the person did not start from the shell was rejected"
        );
        Err(rejected(
            "the person did not start this pairing from the shell",
        ))
    }

    fn label(&self, device: &ObjectPath<'_>) -> Option<String> {
        device_label(&self.bluez.borrow().objects, device.as_str())
    }

    fn show(&self, request: PairingRequest) -> Result<(), AgentError> {
        self.shared.shown.store(true, Ordering::SeqCst);
        self.shared
            .requests
            .try_send(request)
            .map_err(|_| rejected("the shell shows no Bluetooth module"))
    }

    async fn confirm(&self, label: String, code: String) -> Result<(), AgentError> {
        if self.shared.busy.swap(true, Ordering::SeqCst) {
            return Err(rejected("another request is open"));
        }
        let _busy = Busy(&self.shared.busy);
        let (reply, answer) = oneshot::channel();
        let cancel = self.shared.cancel.notified();
        tokio::pin!(cancel);
        cancel.as_mut().enable();
        self.show(PairingRequest::Confirm { label, code, reply })?;
        let outcome = tokio::select! {
            answer = timeout(self.timeout, answer) => Some(answer),
            () = &mut cancel => None,
        };
        match outcome {
            Some(Ok(Ok(PairingReply::Accept))) => Ok(()),
            // A dropped reply is the shell going away with the page open: no.
            Some(Ok(Ok(PairingReply::Decline) | Err(_))) => Err(rejected("the person declined")),
            Some(Err(_)) => {
                self.shared.withdraw();
                Err(AgentError::Canceled("no answer in time".to_owned()))
            }
            None => Err(AgentError::Canceled("the request was withdrawn".to_owned())),
        }
    }
}

#[cfg(feature = "agents")]
#[zbus::interface(name = "org.bluez.Agent1")]
impl Agent {
    fn release(&self, #[zbus(header)] header: Header<'_>) -> Result<(), AgentError> {
        self.require_bluez(&header, "Release")
    }

    fn cancel(&self, #[zbus(header)] header: Header<'_>) -> Result<(), AgentError> {
        self.require_bluez(&header, "Cancel")?;
        self.shared.withdraw();
        Ok(())
    }

    fn request_pin_code(
        &self,
        _device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<String, AgentError> {
        self.require_bluez(&header, "RequestPinCode")?;
        Err(rejected("this agent does not type codes"))
    }

    fn request_passkey(
        &self,
        _device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<u32, AgentError> {
        self.require_bluez(&header, "RequestPasskey")?;
        Err(rejected("this agent does not type codes"))
    }

    fn display_pin_code(
        &self,
        device: ObjectPath<'_>,
        pincode: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.require_bluez(&header, "DisplayPinCode")?;
        self.started_here(&device, "DisplayPinCode")?;
        let code: String = pincode
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(MAX_CODE_CHARS)
            .collect();
        if let Some(label) = self.label(&device) {
            self.show(PairingRequest::Display {
                label,
                code,
                reply: None,
            })?;
        }
        Ok(())
    }

    fn display_passkey(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        _entered: u16,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.require_bluez(&header, "DisplayPasskey")?;
        self.started_here(&device, "DisplayPasskey")?;
        if let (Some(label), Some(code)) = (self.label(&device), passkey_label(passkey)) {
            self.show(PairingRequest::Display {
                label,
                code,
                reply: None,
            })?;
        }
        Ok(())
    }

    async fn request_confirmation(
        &self,
        device: ObjectPath<'_>,
        passkey: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.require_bluez(&header, "RequestConfirmation")?;
        self.started_here(&device, "RequestConfirmation")?;
        let (Some(label), Some(code)) = (self.label(&device), passkey_label(passkey)) else {
            return Err(rejected("unknown device or invalid passkey"));
        };
        self.confirm(label, code).await
    }

    // The guard admits only the device of the pairing in progress.
    fn request_authorization(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.require_bluez(&header, "RequestAuthorization")?;
        self.started_here(&device, "RequestAuthorization")
    }

    fn authorize_service(
        &self,
        device: ObjectPath<'_>,
        _uuid: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), AgentError> {
        self.require_bluez(&header, "AuthorizeService")?;
        self.started_here(&device, "AuthorizeService")
    }
}

/// Starts the model on `handle`'s runtime. The state receiver holds `None` until BlueZ has an
/// adapter, and again while there is no system bus, and ends when the model does. Commands wait
/// in an unbounded queue and run one at a time; one sent while the bus is gone is refused, but
/// for the agent's registration and the discovery, which hold for the next connection. A send
/// fails only when the model has ended. Take the pairing requests from the last receiver, or
/// pairing from the shell fails.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
) -> (
    watch::Receiver<Option<BluetoothState>>,
    mpsc::UnboundedSender<BluetoothCommand>,
    mpsc::Receiver<PairingRequest>,
) {
    start(handle, buses, REPLY_TIMEOUT)
}

fn start(
    handle: &Handle,
    buses: Buses,
    reply_timeout: Duration,
) -> (
    watch::Receiver<Option<BluetoothState>>,
    mpsc::UnboundedSender<BluetoothCommand>,
    mpsc::Receiver<PairingRequest>,
) {
    let (state, rx) = watch::channel(None);
    let (commands, command_rx) = mpsc::unbounded_channel();
    let (requests, request_rx) = mpsc::channel(REQUESTS);
    let model = handle.clone();
    handle.spawn(async move {
        let mut client = Client::new(buses, Bus::System, command_rx);
        let mut kept = Kept {
            requests,
            owner: false,
            guest: false,
            discovery: false,
            refused: 0,
        };
        loop {
            match client.connect().await {
                Next::Connection(connection) => {
                    let model = run(
                        &model,
                        connection,
                        &state,
                        &mut client,
                        &mut kept,
                        reply_timeout,
                    );
                    if !model.await {
                        return;
                    }
                    tracing::warn!("the system bus closed; the Bluetooth module is hidden");
                    state.send_replace(None);
                }
                Next::Refused(command) => kept.refuse(&model, command),
                Next::Away => {}
                Next::Ended => return,
            }
        }
    });
    (rx, commands, request_rx)
}

/// One step of the queue.
#[derive(Clone)]
enum Job {
    Command(BluetoothCommand),
    /// Sets the adapter's `Pairable`, so that it is on only while the shell pairs.
    Pairable(bool),
    /// `RegisterAgent` and, for the default agent, `RequestDefaultAgent`, to this unique name.
    #[cfg(feature = "agents")]
    Register(String, bool),
}

impl Job {
    fn is_pair(&self) -> bool {
        matches!(self, Job::Command(BluetoothCommand::Pair(_)))
    }

    /// The device this job pairs.
    fn pair_of(&self) -> Option<&str> {
        match self {
            Job::Command(BluetoothCommand::Pair(device)) => Some(device),
            _ => None,
        }
    }

    /// Whether a failure is the person's action not completing.
    fn counts(&self) -> bool {
        matches!(self, Job::Command(command) if !matches!(command, BluetoothCommand::Discovery(_)))
    }
}

/// A job being carried out.
type Running = Pin<Box<dyn Future<Output = zbus::Result<()>> + Send>>;

/// What outlives a connection: what the program wants of every one, and the count of refusals.
struct Kept {
    requests: mpsc::Sender<PairingRequest>,
    /// As in [`Shared`].
    owner: bool,
    guest: bool,
    /// Whether devices are looked for.
    discovery: bool,
    refused: u32,
}

impl Kept {
    /// Takes a command that has no bus to go to: a call the person asked for is refused, and
    /// what the program wants holds for the next connection.
    fn refuse(&mut self, handle: &Handle, command: BluetoothCommand) {
        match command {
            #[cfg(feature = "agents")]
            BluetoothCommand::RegisterAgent => self.owner = true,
            #[cfg(feature = "agents")]
            BluetoothCommand::RegisterGuestAgent => self.guest = true,
            // Whether a pairing page is open, not a click: refused, an open page would never look
            // for devices again, and a closed one would go on doing so.
            BluetoothCommand::Discovery(on) => self.discovery = on,
            // A pairing ends with its connection.
            BluetoothCommand::CancelPairing(_) => {}
            command => self.lose(handle, &Job::Command(command), false),
        }
    }

    /// Ends a job its connection did not finish; `cancelled` when the person already ended it.
    fn lose(&mut self, handle: &Handle, job: &Job, cancelled: bool) {
        if job.counts() && !cancelled {
            self.refused = self.refused.saturating_add(1);
        }
        if let Some(device) = job.pair_of() {
            dropped(handle, &self.requests, device.to_owned());
        }
    }
}

/// The model on one connection: whether it goes on with a new one, once this one closed.
async fn run(
    handle: &Handle,
    connection: Connection,
    state: &watch::Sender<Option<BluetoothState>>,
    client: &mut Client<BluetoothCommand>,
    kept: &mut Kept,
    // Read only by the agent, which builds with `agents`.
    #[allow(unused_variables)] reply_timeout: Duration,
) -> bool {
    let mut bluez = mirror::spawn(handle, connection.clone(), BLUEZ, Source::Managed(ROOT));
    let shared = Arc::new(Shared {
        pairing: Mutex::new(None),
        abandoned: AtomicBool::new(false),
        cancel: Notify::new(),
        #[cfg(feature = "agents")]
        busy: AtomicBool::new(false),
        guest: AtomicBool::new(kept.guest),
        owner: AtomicBool::new(kept.owner),
        shown: AtomicBool::new(false),
        requests: kept.requests.clone(),
    });
    // Exported at the first registration, so a model that registers none serves no agent; the
    // exit guard below removes it when the model ends.
    #[cfg(feature = "agents")]
    let mut agent = Some(Agent {
        bluez: bluez.clone(),
        shared: shared.clone(),
        timeout: reply_timeout,
    });
    #[cfg(feature = "agents")]
    if shared.registers() {
        export(&connection, agent.take()).await;
    }
    let mut waiting: VecDeque<Job> = VecDeque::new();
    let mut running: Option<(Job, Running)> = None;
    let mut seen = 0;
    let mut was_powered = false;
    // The generation of BlueZ's owner the agent was queued for.
    #[cfg(feature = "agents")]
    let mut registered_for: Option<u64> = None;
    let mut had_adapter = false;
    // The value of `Pairable` last asked of BlueZ and not yet seen to change anything: asked
    // again only after the mirror changes, so a BlueZ that refuses is not asked in a loop.
    let mut pairable_tried: Option<bool> = None;
    // The running Pair was cancelled by the model at the person's request: its failure is
    // no refusal.
    let mut cancelled = false;
    let mut exit = ExitGuard {
        handle: handle.clone(),
        connection: connection.clone(),
        shared: shared.clone(),
        adapter: None,
    };
    loop {
        tokio::select! {
            changed = bluez.changed() => {
                if changed.is_err() {
                    shared.withdraw();
                    if let Some((job, _)) = running {
                        let cancelled = job.is_pair() && cancelled;
                        kept.lose(handle, &job, cancelled);
                    }
                    for job in &waiting {
                        kept.lose(handle, job, false);
                    }
                    return true;
                }
                pairable_tried = None;
            }
            command = client.command() => match command {
                #[cfg(feature = "agents")]
                Some(BluetoothCommand::RegisterAgent) => {
                    kept.owner = true;
                    shared.owner.store(true, Ordering::SeqCst);
                    export(&connection, agent.take()).await;
                }
                #[cfg(feature = "agents")]
                Some(BluetoothCommand::RegisterGuestAgent) => {
                    kept.guest = true;
                    shared.guest.store(true, Ordering::SeqCst);
                    export(&connection, agent.take()).await;
                }
                Some(command) => {
                    // A pairing waits for the person for minutes: whatever would queue
                    // behind it and ends it anyway cancels it, outside the queue. The running
                    // job names the device, also before it has started.
                    let paired_now = running.as_ref().and_then(|(job, _)| job.pair_of()).map(str::to_owned);
                    if let Some(device) = paired_now {
                        let ends_it = match &command {
                            BluetoothCommand::Power(on) => !on,
                            BluetoothCommand::Disconnect(other)
                            | BluetoothCommand::Forget(other)
                            | BluetoothCommand::CancelPairing(other) => *other == device,
                            _ => false,
                        };
                        if ends_it {
                            cancelled = true;
                            shared.abandoned.store(true, Ordering::SeqCst);
                            handle.spawn(cancel_pairing(connection.clone(), device));
                        }
                    }
                    if let BluetoothCommand::CancelPairing(device) = &command {
                        let queued = waiting.len();
                        waiting.retain(|job| job.pair_of() != Some(device.as_str()));
                        if waiting.len() != queued {
                            tracing::info!("a pairing cancelled before it started is dropped");
                            dropped(handle, &shared.requests, device.clone());
                        }
                        continue;
                    }
                    let job = Job::Command(command);
                    let busy = waiting.iter().chain(running.iter().map(|(job, _)| job)).any(Job::is_pair);
                    match &job {
                        Job::Command(BluetoothCommand::Discovery(on)) => {
                            kept.discovery = *on;
                            waiting.retain(|queued| !matches!(queued, Job::Command(BluetoothCommand::Discovery(_))));
                            waiting.push_back(job);
                        }
                        Job::Command(BluetoothCommand::Pair(device)) if busy => {
                            tracing::warn!("a pairing asked while another is queued or runs is dropped");
                            dropped(handle, &shared.requests, device.clone());
                        }
                        _ => waiting.push_back(job),
                    }
                }
                None => return false,
            },
            result = async {
                match running.as_mut() {
                    Some((_, call)) => call.await,
                    None => std::future::pending().await,
                }
            }, if running.is_some() => {
                let counts = running.take().is_some_and(|(job, _)| job.counts() && !(job.is_pair() && cancelled));
                cancelled = false;
                if let Err(err) = result {
                    tracing::warn!(error = %err, "BlueZ refused or did not answer");
                    if counts {
                        kept.refused = kept.refused.saturating_add(1);
                    }
                }
            }
        }
        let (current, generation) = {
            let snapshot = bluez.borrow();
            (state_of(&snapshot), snapshot.generation)
        };
        if generation != seen {
            seen = generation;
            // A new owner of BlueZ knows nothing of the pairing, the agent or the discovery.
            shared.withdraw();
            shared.set_pairing(None);
            was_powered = false;
            waiting.retain(|job| !matches!(job, Job::Pairable(_)));
            #[cfg(feature = "agents")]
            {
                waiting.retain(|job| !matches!(job, Job::Register(..)));
                registered_for = None;
            }
        }
        // Whether `RegisterAgent` or `RegisterGuestAgent` came: the model registers with every
        // new owner of BlueZ. The owner is read with the generation, from one snapshot; one that
        // changed since is registered with at the wake its change brings.
        #[cfg(feature = "agents")]
        if shared.registers() && registered_for != Some(seen) {
            let owner = {
                let snapshot = bluez.borrow();
                snapshot
                    .owner
                    .clone()
                    .filter(|_| snapshot.generation == seen)
            };
            if let Some(owner) = owner {
                registered_for = Some(seen);
                waiting.push_back(Job::Register(owner, !shared.guest.load(Ordering::SeqCst)));
            }
        }
        if had_adapter && current.is_none() {
            shared.withdraw();
        }
        had_adapter = current.is_some();
        exit.adapter = current.as_ref().map(|state| state.adapter.clone());
        // bluetoothd stops discovery when the adapter powers off: start it again when the
        // adapter comes back on under an open popover.
        let powered = current.as_ref().is_some_and(|state| state.powered);
        if powered && !was_powered && kept.discovery {
            waiting
                .retain(|queued| !matches!(queued, Job::Command(BluetoothCommand::Discovery(_))));
            waiting.push_back(Job::Command(BluetoothCommand::Discovery(true)));
        }
        was_powered = powered;
        // Runs after every wake with nothing queued: at the start, when an adapter appears,
        // when BlueZ comes back under a new owner (an owner that died during a pairing left it
        // true), and when registering the agent or another process turned it on.
        // Only a model that was told it owns the default agent keeps the adapter closed: one that
        // was not told yet, or is a guest, leaves `Pairable` to the agent's owner.
        if running.is_none()
            && waiting.is_empty()
            && shared.owner.load(Ordering::SeqCst)
            && !shared.guest.load(Ordering::SeqCst)
        {
            let wanted = shared.pairing().is_some();
            if pairable_tried != Some(wanted)
                && current
                    .as_ref()
                    .is_some_and(|state| state.pairable != wanted)
            {
                pairable_tried = Some(wanted);
                if !wanted {
                    tracing::info!("the Bluetooth adapter is bondable with no pairing from the shell; turning it off");
                }
                waiting.push_back(Job::Pairable(wanted));
            }
        }
        if running.is_none() {
            if let Some(job) = waiting.pop_front() {
                if job.is_pair() {
                    shared.abandoned.store(false, Ordering::SeqCst);
                }
                let context = Context {
                    buses: client.buses().clone(),
                    connection: connection.clone(),
                    adapter: current.as_ref().map(|state| state.adapter.clone()),
                    powered,
                    shared: shared.clone(),
                };
                running = Some((job.clone(), Box::pin(execute(context, job))));
            }
        }
        let next = current.map(|state| BluetoothState {
            refused: kept.refused,
            ..state
        });
        state.send_if_modified(|state| {
            let changed = *state != next;
            *state = next;
            changed
        });
    }
}

/// Sends the [`PairingRequest::Finished`] of a `Pair` dropped before it ran, as one that ran
/// sends it, apart from the loop: a send fails only when no one takes the requests, and no
/// one waits for it then.
fn dropped(handle: &Handle, requests: &mpsc::Sender<PairingRequest>, device: String) {
    let requests = requests.clone();
    handle.spawn(async move {
        let finished = PairingRequest::Finished {
            device,
            paired: false,
            connected: false,
        };
        requests.send(finished).await.ok();
    });
}

/// Best effort: a pairing BlueZ cannot cancel ends at its own timeout.
async fn cancel_pairing(connection: Connection, device: String) {
    let call = async {
        let proxy = Proxy::new(&connection, BLUEZ, device.as_str(), DEVICE).await?;
        no_answer(timeout(TIMEOUT, proxy.call_method("CancelPairing", &())).await)
    };
    if let Err(err) = call.await {
        tracing::warn!(error = %err, "BlueZ did not cancel the pairing");
    }
}

/// However `run` ends, the agent stops answering and the adapter stops bonding: a pairing
/// future dropped half way would otherwise leave `pairing` set, the agent served and
/// `Pairable` true, and the agent would accept the device's authorisation requests.
struct ExitGuard {
    handle: Handle,
    connection: Connection,
    shared: Arc<Shared>,
    adapter: Option<String>,
}

impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.shared.set_pairing(None);
        let connection = self.connection.clone();
        // A model that registered no agent, or a guest, leaves `Pairable` to the agent's owner.
        let guest =
            self.shared.guest.load(Ordering::SeqCst) || !self.shared.owner.load(Ordering::SeqCst);
        let adapter = self.adapter.take();
        self.handle.spawn(async move {
            // Nothing to remove when the agent never was served.
            #[cfg(feature = "agents")]
            connection.object_server().remove::<Agent, _>(AGENT_PATH).await.ok();
            let Some(adapter) = adapter.filter(|_| !guest) else { return };
            let set = async {
                let proxy = Proxy::new(&connection, BLUEZ, adapter.as_str(), PROPERTIES).await?;
                let body = (ADAPTER, "Pairable", Variant::from(false));
                no_answer(timeout(TIMEOUT, proxy.call_method("Set", &body)).await)
            };
            if let Err(err) = set.await {
                tracing::warn!(error = %err, "the Bluetooth adapter could not be made unbondable on exit");
            }
        });
    }
}

fn state_of(snapshot: &Snapshot) -> Option<BluetoothState> {
    state(&snapshot.objects)
}

/// What a job needs of the world as it was when the job started.
struct Context {
    buses: Buses,
    connection: Connection,
    adapter: Option<String>,
    powered: bool,
    shared: Arc<Shared>,
}

fn no_answer<T>(result: Result<zbus::Result<T>, tokio::time::error::Elapsed>) -> zbus::Result<T> {
    result.unwrap_or_else(|_| Err(zbus::Error::Failure("no answer in time".into())))
}

impl Context {
    fn adapter(&self) -> zbus::Result<&str> {
        self.adapter
            .as_deref()
            .ok_or_else(|| zbus::Error::Failure("no Bluetooth adapter".into()))
    }

    async fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        limit: Duration,
    ) -> zbus::Result<()> {
        let proxy = Proxy::new(&self.connection, BLUEZ, path, interface).await?;
        no_answer(timeout(limit, proxy.call_method(method, &())).await).map(|_| ())
    }

    async fn set_property(
        &self,
        path: &str,
        interface: &str,
        property: &str,
        on: bool,
    ) -> zbus::Result<()> {
        let proxy = Proxy::new(&self.connection, BLUEZ, path, PROPERTIES).await?;
        let body = (interface, property, Variant::from(on));
        no_answer(timeout(TIMEOUT, proxy.call_method("Set", &body)).await).map(|_| ())
    }

    async fn set_adapter(&self, property: &str, on: bool) -> zbus::Result<()> {
        self.set_property(self.adapter()?, ADAPTER, property, on)
            .await
    }

    /// Powers the adapter. BlueZ cannot while the kernel blocks it, as airplane mode and a
    /// keyboard's radio key do: athanor-osd, the one program that switches the blocks, lifts it,
    /// and BlueZ is asked once more, whose answer is the outcome.
    async fn power_on(&self) -> zbus::Result<()> {
        match self.set_adapter("Powered", true).await {
            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == BLOCKED => {}
            answer => return answer,
        }
        let unblock = async {
            let session = self.buses.connection(Bus::Session).await?;
            let (to, method) = (Some(osd1::NAME), "UnblockBluetooth");
            session
                .call_method(to, osd1::PATH, Some(osd1::INTERFACE), method, &())
                .await
        };
        no_answer(timeout(UNBLOCK_TIMEOUT, unblock).await)?;
        self.set_adapter("Powered", true).await
    }
}

async fn execute(context: Context, job: Job) -> zbus::Result<()> {
    match job {
        Job::Command(command) => command_of(&context, command).await,
        Job::Pairable(on) => context.set_adapter("Pairable", on).await,
        #[cfg(feature = "agents")]
        Job::Register(owner, default) => register(&context.connection, &owner, default).await,
    }
}

async fn command_of(context: &Context, command: BluetoothCommand) -> zbus::Result<()> {
    match command {
        // Taken by the model's loop, which never queues them.
        #[cfg(feature = "agents")]
        BluetoothCommand::RegisterAgent | BluetoothCommand::RegisterGuestAgent => Ok(()),
        BluetoothCommand::CancelPairing(_) => Ok(()),
        BluetoothCommand::Power(true) => context.power_on().await,
        BluetoothCommand::Power(false) => context.set_adapter("Powered", false).await,
        BluetoothCommand::Discoverable(on) => context.set_adapter("Discoverable", on).await,
        BluetoothCommand::Discovery(on) => {
            if !context.powered {
                return Ok(());
            }
            let method = if on {
                "StartDiscovery"
            } else {
                "StopDiscovery"
            };
            context
                .call(context.adapter()?, ADAPTER, method, TIMEOUT)
                .await
        }
        BluetoothCommand::Connect(device) => {
            context.call(&device, DEVICE, "Connect", TIMEOUT).await
        }
        BluetoothCommand::Disconnect(device) => {
            context.call(&device, DEVICE, "Disconnect", TIMEOUT).await
        }
        BluetoothCommand::Forget(device) => {
            let proxy = Proxy::new(&context.connection, BLUEZ, context.adapter()?, ADAPTER).await?;
            let device = ObjectPath::try_from(device.as_str())?;
            no_answer(timeout(TIMEOUT, proxy.call_method("RemoveDevice", &(device,))).await)
                .map(|_| ())
        }
        BluetoothCommand::Pair(device) => {
            let paired = pair(context, &device).await;
            let was_paired = paired.is_ok();
            let done = match paired {
                // A cancel or the lock that came once BlueZ paired: neither trust nor connect.
                Ok(()) if context.shared.abandoned.load(Ordering::SeqCst) => Err(
                    zbus::Error::Failure("the pairing was cancelled before the connection".into()),
                ),
                Ok(()) => {
                    if let Err(err) = context.set_property(&device, DEVICE, "Trusted", true).await {
                        tracing::warn!(error = %err, "the paired device could not be trusted");
                    }
                    context.call(&device, DEVICE, "Connect", TIMEOUT).await
                }
                Err(err) => Err(err),
            };
            let finished = PairingRequest::Finished {
                device,
                paired: was_paired,
                connected: done.is_ok(),
            };
            // Sent once the job is done, since the queue drops a Pair while one runs. Awaited,
            // so a reader that waits for it never misses it; a send fails only when no one
            // takes the requests, and then no one waits for it either.
            context.shared.requests.send(finished).await.ok();
            done
        }
    }
}

/// Makes the adapter bondable, pairs and makes it unbondable again; the command then trusts
/// and connects: the order GNOME and COSMIC use. A pairing with an unbondable adapter would
/// store no key. Trusting lets the device reconnect later without asking again.
async fn pair(context: &Context, device: &str) -> zbus::Result<()> {
    context.adapter()?;
    context.shared.set_pairing(Some(device.to_owned()));
    // A guest, or a model that registered no agent, leaves `Pairable` to the agent's owner
    // (SD24): only athanor-sessiond's model makes the adapter bondable.
    let guest =
        context.shared.guest.load(Ordering::SeqCst) || !context.shared.owner.load(Ordering::SeqCst);
    let opened = if guest {
        Ok(())
    } else {
        context.set_adapter("Pairable", true).await
    };
    let paired = match opened {
        Ok(()) if context.shared.abandoned.load(Ordering::SeqCst) => Err(zbus::Error::Failure(
            "the pairing was cancelled before it reached BlueZ".into(),
        )),
        Ok(()) => context.call(device, DEVICE, "Pair", PAIR_TIMEOUT).await,
        Err(err) => Err(err),
    };
    // Every way out of the pairing ends here: success, failure, Cancel, a declined page, BlueZ
    // leaving (the call fails). A new owner of BlueZ may have cleared `pairing` and let
    // another pairing start: that one is left alone.
    if context.shared.finish_pairing(device) && !guest {
        if let Err(err) = context.set_adapter("Pairable", false).await {
            tracing::warn!(error = %err, "the Bluetooth adapter could not be made unbondable again");
        }
    }
    paired
}

/// Serves `agent` at [`AGENT_PATH`]; `None` once it is served.
#[cfg(feature = "agents")]
async fn export(connection: &Connection, agent: Option<Agent>) {
    let Some(agent) = agent else { return };
    if let Err(err) = connection.object_server().at(AGENT_PATH, agent).await {
        tracing::error!(error = %err, "cannot export the Bluetooth agent; pairing will fail");
    }
}

/// `RegisterAgent`, then `RequestDefaultAgent` when `default`, to this owner.
#[cfg(feature = "agents")]
async fn register(connection: &Connection, owner: &str, default: bool) -> zbus::Result<()> {
    let proxy = Proxy::new(connection, owner, AGENT_MANAGER_PATH, AGENT_MANAGER).await?;
    let path = ObjectPath::try_from(AGENT_PATH)?;
    no_answer(
        timeout(
            TIMEOUT,
            proxy.call_method("RegisterAgent", &(&path, CAPABILITY)),
        )
        .await,
    )?;
    if !default {
        return Ok(());
    }
    no_answer(timeout(TIMEOUT, proxy.call_method("RequestDefaultAgent", &(&path,))).await)
        .map(|_| ())
}

// The bus tests drive the model through its agent, so the module needs it.
#[cfg(test)]
#[cfg(feature = "agents")]
mod tests {
    use std::time::Duration;

    use tokio::runtime::Handle;
    use zbus::{Connection, Proxy};
    use zbus::{ObjectPath, OwnedVariant, Variant};

    use super::*;
    use crate::fake_bluez::{self, Log, PowerError, SharedLog, ADAPTER_PATH, HEADSET, PHONE};
    use crate::testbus::{self, TestBus};

    fn owned(value: Variant<'_>) -> OwnedVariant {
        value.try_to_owned().expect("owned value")
    }

    fn add(objects: &mut Objects, path: &str, interface: &str, entries: Vec<(&str, Variant<'_>)>) {
        let props: Props = entries
            .into_iter()
            .map(|(name, value)| (name.to_owned(), owned(value)))
            .collect();
        objects
            .entry(path.to_owned())
            .or_default()
            .insert(interface.to_owned(), props);
    }

    fn add_device(objects: &mut Objects, path: &str, mut entries: Vec<(&str, Variant<'_>)>) {
        entries.push((
            "Adapter",
            Variant::from(ObjectPath::try_from(ADAPTER_PATH).expect("path")),
        ));
        add(objects, path, DEVICE, entries);
    }

    fn world(discovering: bool) -> Objects {
        let mut objects = Objects::new();
        add(
            &mut objects,
            ADAPTER_PATH,
            ADAPTER,
            vec![
                ("Powered", Variant::from(true)),
                ("Discovering", Variant::from(discovering)),
                ("Pairable", Variant::from(true)),
            ],
        );
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_1",
            vec![
                ("Alias", Variant::from("Keyboard")),
                ("Paired", Variant::from(true)),
                ("Icon", Variant::from("input-keyboard")),
            ],
        );
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_2",
            vec![
                ("Alias", Variant::from("Headphones")),
                ("Paired", Variant::from(true)),
                ("Connected", Variant::from(true)),
                ("Icon", Variant::from("audio-headset")),
            ],
        );
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_3",
            vec![
                ("Alias", Variant::from("AA-BB")),
                ("Name", Variant::from("Phone")),
                ("Icon", Variant::from("phone")),
            ],
        );
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_4",
            vec![("Alias", Variant::from("CC-DD"))],
        );
        objects
    }

    #[test]
    fn every_icon_a_device_maps_to_is_in_the_list() {
        let named = KINDS.iter().flat_map(|(kinds, _)| kinds.iter().copied());
        for kind in named.chain(["printer", ""]) {
            assert!(
                ICONS.contains(&icon(kind)),
                "{kind:?} maps to an unlisted icon"
            );
        }
        assert_eq!(icon("printer"), "bluetooth-symbolic");
    }

    #[test]
    fn no_adapter_no_module() {
        assert_eq!(state(&Objects::new()), None);
    }

    #[test]
    fn connected_first_and_nearby_only_while_discovering() {
        let idle = state(&world(false)).unwrap();
        let labels: Vec<_> = idle.paired.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(labels, ["Headphones", "Keyboard"]);
        assert_eq!(idle.paired[0].icon, "audio-headphones-symbolic");
        assert!(idle.nearby.is_empty());
        assert_eq!(module_icon(&idle), "bluetooth-active-symbolic");
        assert!(idle.pairable);
        let scanning = state(&world(true)).unwrap();
        let nearby: Vec<_> = scanning.nearby.iter().map(|d| d.label.as_str()).collect();
        assert_eq!(nearby, ["Phone"], "a device with no name is not listed");
    }

    #[test]
    fn a_device_name_is_sanitised() {
        let mut objects = world(false);
        let long = format!("Evil\u{202e}{}\n", "x".repeat(200));
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_5",
            vec![
                ("Alias", Variant::from(long)),
                ("Paired", Variant::from(true)),
                ("Icon", Variant::from("../../etc/passwd")),
            ],
        );
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_6",
            vec![
                ("Alias", Variant::from("\u{1b}\u{7}")),
                ("Paired", Variant::from(true)),
            ],
        );
        let paired = state(&objects).unwrap().paired;
        let evil = paired.iter().find(|d| d.path.ends_with("dev_5")).unwrap();
        assert!(evil.label.starts_with("Evilxxx"));
        assert_eq!(evil.label.chars().count(), NAME_CHARS);
        assert_eq!(evil.icon, "bluetooth-symbolic");
        assert!(
            paired.iter().all(|d| !d.path.ends_with("dev_6")),
            "an empty name is left out"
        );
    }

    #[test]
    fn a_device_of_another_adapter_is_not_listed() {
        let mut objects = world(false);
        add(
            &mut objects,
            "/org/bluez/hci1/dev_9",
            DEVICE,
            vec![
                ("Alias", Variant::from("Other")),
                ("Paired", Variant::from(true)),
                (
                    "Adapter",
                    Variant::from(ObjectPath::try_from("/org/bluez/hci1").unwrap()),
                ),
            ],
        );
        assert!(state(&objects)
            .unwrap()
            .paired
            .iter()
            .all(|d| d.label != "Other"));
    }

    #[test]
    fn a_property_of_the_wrong_type_reads_as_absent_instead_of_panicking() {
        let mut objects = world(false);
        add(
            &mut objects,
            ADAPTER_PATH,
            ADAPTER,
            vec![
                ("Powered", Variant::from("yes")),
                ("Discovering", Variant::from(3u32)),
            ],
        );
        add_device(
            &mut objects,
            "/org/bluez/hci0/dev_7",
            vec![
                ("Alias", Variant::from(7u32)),
                ("Paired", Variant::from("no")),
            ],
        );
        let state = state(&objects).unwrap();
        assert!(!state.powered && !state.discovering && !state.pairable);
    }

    #[test]
    fn passkeys_are_six_digits() {
        assert_eq!(passkey_label(42).as_deref(), Some("000042"));
        assert_eq!(passkey_label(999_999).as_deref(), Some("999999"));
        assert_eq!(passkey_label(1_000_000), None);
        assert_eq!(
            device_label(&world(false), "/org/bluez/hci0/dev_3").as_deref(),
            Some("AA-BB")
        );
    }

    type Shared = SharedLog;

    async fn serve(bus: &TestBus, log: &Shared) -> Connection {
        tokio::time::timeout(testbus::WAIT, fake_bluez::serve(bus.builder(), log))
            .await
            .expect("bluez connected in time")
            .expect("bluez")
    }

    type States = watch::Receiver<Option<BluetoothState>>;

    async fn wait_for(
        rx: &mut States,
        predicate: impl Fn(&BluetoothState) -> bool,
    ) -> BluetoothState {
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
        .expect("BlueZ saw what the test waits for");
    }

    struct Rig {
        _bus: TestBus,
        bluez: Connection,
        client: Connection,
        log: Shared,
        states: States,
        commands: mpsc::UnboundedSender<BluetoothCommand>,
        requests: mpsc::Receiver<PairingRequest>,
    }

    async fn rig(reply_timeout: Duration) -> Rig {
        rig_with(reply_timeout, |_| {}).await
    }

    async fn rig_with(reply_timeout: Duration, setup: impl FnOnce(&mut Log)) -> Rig {
        let rig = started(reply_timeout, setup, true).await;
        until(&rig.log, |log| log.registered.is_some()).await;
        rig
    }

    async fn started(reply_timeout: Duration, setup: impl FnOnce(&mut Log), register: bool) -> Rig {
        let bus = TestBus::start();
        let log = Shared::default();
        setup(&mut log.lock().unwrap());
        let bluez = serve(&bus, &log).await;
        let client = bus.client().await;
        let (states, commands, requests) = start(
            &Handle::current(),
            Buses::with(client.clone()),
            reply_timeout,
        );
        if register {
            commands.send(BluetoothCommand::RegisterAgent).unwrap();
        }
        let mut rig = Rig {
            _bus: bus,
            bluez,
            client,
            log,
            states,
            commands,
            requests,
        };
        wait_for(&mut rig.states, |_| true).await;
        rig
    }

    async fn next_request(requests: &mut mpsc::Receiver<PairingRequest>) -> PairingRequest {
        tokio::time::timeout(testbus::WAIT, requests.recv())
            .await
            .expect("a request in time")
            .expect("the model is running")
    }

    /// The error name of `method` called on the agent of `rig`'s model from `caller`, `ok`
    /// when it answers, about `device`.
    async fn agent_call(
        client: &Connection,
        caller: &Connection,
        method: &str,
        device: &str,
    ) -> String {
        let name = client.unique_name().expect("unique name").to_string();
        let proxy = Proxy::new(caller, name, AGENT_PATH, AGENT_IFACE)
            .await
            .expect("proxy");
        let path = ObjectPath::try_from(device).expect("path");
        let result = match method {
            "RequestConfirmation" => proxy.call_method(method, &(path, 1u32)).await,
            "AuthorizeService" => proxy.call_method(method, &(path, "uuid")).await,
            "DisplayPasskey" => proxy.call_method(method, &(path, 222_333u32, 0u16)).await,
            "RequestAuthorization" | "RequestPinCode" | "RequestPasskey" => {
                proxy.call_method(method, &(path,)).await
            }
            _ => proxy.call_method(method, &()).await,
        };
        match result {
            Ok(_) => "ok".to_owned(),
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            Err(zbus::Error::FDO(err)) => zbus::DBusError::name(&*err).to_string(),
            Err(err) => err.to_string(),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_and_a_paired_device_are_published() {
        let mut rig = rig(REPLY_TIMEOUT).await;
        let state = wait_for(&mut rig.states, |state| !state.paired.is_empty()).await;
        assert_eq!(state.adapter, ADAPTER_PATH);
        assert!(state.powered && !state.discovering && !state.discoverable);
        assert_eq!(state.paired.len(), 1);
        assert_eq!(state.paired[0].label, "Headset");
        assert!(state.paired[0].connected);
        assert_eq!(state.refused, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_model_that_was_not_asked_registers_no_agent() {
        let rig = started(REPLY_TIMEOUT, |_| {}, false).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(rig.log.lock().unwrap().registered.is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_model_that_registers_no_agent_exports_nothing_at_the_agent_path() {
        let rig = started(REPLY_TIMEOUT, |_| {}, false).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        // A connection answers unknown paths only once its object server exists, as it does in
        // a process with any other model's object.
        let _server = rig.client.object_server();
        let seen = agent_call(&rig.client, &rig.bluez, "RequestConfirmation", PHONE).await;
        assert!(seen.contains("Unknown"), "{seen}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_agent_is_registered_with_bluez_as_the_default() {
        let rig = rig(REPLY_TIMEOUT).await;
        let (sender, path, capability) = rig.log.lock().unwrap().registered.clone().unwrap();
        assert_eq!(
            Some(sender.as_str()),
            rig.client.unique_name().map(|n| n.as_str())
        );
        assert_eq!(
            (path.as_str(), capability.as_str()),
            (AGENT_PATH, CAPABILITY)
        );
        until(&rig.log, |log| {
            log.calls.iter().any(|call| call == "RequestDefaultAgent")
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_guest_agent_registers_but_never_asks_to_be_the_default() {
        let rig = started(REPLY_TIMEOUT, |_| {}, false).await;
        rig.commands
            .send(BluetoothCommand::RegisterGuestAgent)
            .unwrap();
        until(&rig.log, |log| log.registered.is_some()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let log = rig.log.lock().unwrap();
        assert!(
            !log.calls.iter().any(|call| call == "RequestDefaultAgent"),
            "{:?}",
            log.calls
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_model_that_registered_no_agent_leaves_pairable_alone_on_exit() {
        let rig = started(REPLY_TIMEOUT, |log| log.start_pairable = true, false).await;
        let log = rig.log.clone();
        drop(rig.commands);
        tokio::time::sleep(Duration::from_millis(500)).await;
        let log = log.lock().unwrap();
        assert!(
            !log.calls.iter().any(|call| call.starts_with("Pairable")),
            "{:?}",
            log.calls
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_guest_never_writes_pairable_not_even_to_pair() {
        // The adapter starts bondable: a default-agent model would turn it off at once.
        let mut rig = started(REPLY_TIMEOUT, |log| log.start_pairable = true, false).await;
        rig.commands
            .send(BluetoothCommand::RegisterGuestAgent)
            .unwrap();
        until(&rig.log, |log| log.registered.is_some()).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        reply.send(PairingReply::Accept).unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Connect {PHONE}"))
        })
        .await;
        let log = rig.log.lock().unwrap();
        assert!(
            !log.calls.iter().any(|call| call.starts_with("Pairable")),
            "{:?}",
            log.calls
        );
        assert!(!log.calls.iter().any(|call| call == "RequestDefaultAgent"));
        assert_eq!(log.agent_results, ["ok"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_model_with_no_agent_never_writes_pairable_not_even_to_pair() {
        let rig = started(REPLY_TIMEOUT, |_| {}, false).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Pair {PHONE}"))
        })
        .await;
        let log = rig.log.lock().unwrap();
        assert!(
            !log.calls.iter().any(|call| call.starts_with("Pairable")),
            "{:?}",
            log.calls
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn power_and_discoverable_are_set_and_a_refused_command_is_counted() {
        let mut rig = rig(REPLY_TIMEOUT).await;
        rig.commands.send(BluetoothCommand::Power(false)).unwrap();
        wait_for(&mut rig.states, |state| !state.powered).await;
        rig.commands
            .send(BluetoothCommand::Discoverable(true))
            .unwrap();
        wait_for(&mut rig.states, |state| state.discoverable).await;
        rig.commands
            .send(BluetoothCommand::Connect("/org/bluez/hci0/dev_9".into()))
            .unwrap();
        let state = wait_for(&mut rig.states, |state| state.refused == 1).await;
        assert!(!state.powered && state.discoverable);
    }

    /// athanor-osd as this model asks it: what it does with the kernel's block, and how often it
    /// was asked.
    struct FakeOsd {
        log: Shared,
        lifts: bool,
        fails: bool,
        asked: Arc<Mutex<u32>>,
    }

    // nosemgrep: own-bus-name-outside-bus-api (zbus takes a literal; another name fails the test)
    #[zbus::interface(name = "os.athanor.Osd1")]
    impl FakeOsd {
        fn unblock_bluetooth(&self) -> zbus::fdo::Result<()> {
            *self.asked.lock().unwrap() += 1;
            if self.fails {
                return Err(zbus::fdo::Error::Failed("the radios were busy".into()));
            }
            if self.lifts {
                self.log.lock().unwrap().power_error = None;
            }
            Ok(())
        }
    }

    /// Switches the adapter on while BlueZ answers `error`: whether it went on, how often
    /// athanor-osd was asked, and how often BlueZ.
    async fn powered_on(error: PowerError, osd: Option<(bool, bool)>) -> (bool, u32, usize) {
        let mut rig = rig(REPLY_TIMEOUT).await;
        let asked = Arc::new(Mutex::new(0));
        let mut served = None;
        if let Some((lifts, fails)) = osd {
            let osd = FakeOsd {
                log: rig.log.clone(),
                lifts,
                fails,
                asked: asked.clone(),
            };
            let osd = rig._bus.builder().serve_at(osd1::PATH, osd);
            served = Some(osd.name(osd1::NAME).build().await.expect("athanor-osd"));
        }
        rig.commands.send(BluetoothCommand::Power(false)).unwrap();
        wait_for(&mut rig.states, |state| !state.powered).await;
        {
            let mut log = rig.log.lock().unwrap();
            log.power_error = Some(error);
            log.power_writes.clear();
        }
        rig.commands.send(BluetoothCommand::Power(true)).unwrap();
        let state = wait_for(&mut rig.states, |state| state.powered || state.refused > 0).await;
        drop(served);
        let asked = *asked.lock().unwrap();
        let writes = rig.log.lock().unwrap().power_writes.clone();
        assert!(writes.iter().all(|on| *on), "{writes:?}");
        (state.powered, asked, writes.len())
    }

    #[cfg(feature = "network")]
    #[test]
    fn athanor_osd_has_answered_before_the_model_gives_up() {
        assert!(UNBLOCK_TIMEOUT > crate::airplane::LATEST);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_the_kernel_blocks_is_unblocked_and_asked_once_more() {
        let blocked = PowerError::Blocked;
        assert_eq!(powered_on(blocked, Some((true, false))).await, (true, 1, 2));
        // Blocked again at once, by a hardware switch or another program: no loop.
        assert_eq!(
            powered_on(blocked, Some((false, false))).await,
            (false, 1, 2)
        );
        assert_eq!(powered_on(blocked, Some((true, true))).await, (false, 1, 1));
        assert_eq!(powered_on(blocked, None).await, (false, 0, 1));
        // Any other refusal is BlueZ's own.
        let failed = PowerError::Failed;
        assert_eq!(powered_on(failed, Some((true, false))).await, (false, 0, 1));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn devices_are_connected_disconnected_and_forgotten() {
        let rig = rig(REPLY_TIMEOUT).await;
        for command in [
            BluetoothCommand::Connect(PHONE.into()),
            BluetoothCommand::Disconnect(HEADSET.into()),
            BluetoothCommand::Forget(PHONE.into()),
        ] {
            rig.commands.send(command).unwrap();
        }
        until(&rig.log, |log| log.calls.len() >= 4).await;
        let calls = rig.log.lock().unwrap().calls.clone();
        assert!(calls.ends_with(&[
            format!("Connect {PHONE}"),
            format!("Disconnect {HEADSET}"),
            format!("RemoveDevice {PHONE}"),
        ]));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_call_from_a_process_that_is_not_bluez_is_rejected_and_ends_nothing() {
        let mut rig = rig(REPLY_TIMEOUT).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        // The pairing of PHONE runs, so only the sender can be what rejects these.
        let stranger = rig._bus.client().await;
        for method in ["RequestConfirmation", "AuthorizeService", "Cancel"] {
            assert_eq!(
                agent_call(&rig.client, &stranger, method, PHONE).await,
                "org.bluez.Error.Rejected",
                "{method}"
            );
        }
        assert!(
            rig.requests.try_recv().is_err(),
            "the pending confirmation was not withdrawn"
        );
        reply.send(PairingReply::Accept).unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Connect {PHONE}"))
        })
        .await;
        assert_eq!(rig.log.lock().unwrap().agent_results, ["ok"]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_request_for_a_device_that_is_not_being_paired_is_rejected() {
        let mut rig = rig(REPLY_TIMEOUT).await;
        for method in [
            "RequestConfirmation",
            "RequestAuthorization",
            "AuthorizeService",
            "DisplayPasskey",
            "RequestPinCode",
            "RequestPasskey",
        ] {
            assert_eq!(
                agent_call(&rig.client, &rig.bluez, method, HEADSET).await,
                "org.bluez.Error.Rejected",
                "{method}"
            );
        }
        assert!(rig.requests.try_recv().is_err(), "nothing was shown");
        // While PHONE pairs, BlueZ asking about another device is still not the person's.
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        // The same caller is admitted as BlueZ for the device being paired: the refusal
        // below is the device's, not the sender's.
        assert_eq!(
            agent_call(&rig.client, &rig.bluez, "AuthorizeService", PHONE).await,
            "ok"
        );
        assert_eq!(
            agent_call(&rig.client, &rig.bluez, "RequestConfirmation", HEADSET).await,
            "org.bluez.Error.Rejected"
        );
        assert!(
            rig.requests.try_recv().is_err(),
            "the other device showed nothing"
        );
        drop(reply);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_pairable_is_tried_once_not_in_a_loop() {
        let rig = rig_with(REPLY_TIMEOUT, |log| {
            log.start_pairable = true;
            log.refuse_pairable = true;
        })
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let attempts = rig
            .log
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|call| *call == "Pairable false")
            .count();
        assert_eq!(attempts, 1);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn turning_the_adapter_off_cancels_the_pairing_that_would_hold_the_queue() {
        let mut rig = rig_with(REPLY_TIMEOUT, |log| log.hold_pair = true).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Pair started {PHONE}"))
        })
        .await;
        rig.commands.send(BluetoothCommand::Power(false)).unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("CancelPairing {PHONE}"))
        })
        .await;
        // The switch-off runs after the cancelled Pair returned: that Pair is the person's own
        // doing, not a refusal.
        let state = wait_for(&mut rig.states, |state| !state.powered).await;
        assert_eq!(state.refused, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn forgetting_the_device_being_paired_cancels_the_pairing() {
        let rig = rig_with(REPLY_TIMEOUT, |log| log.hold_pair = true).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Pair started {PHONE}"))
        })
        .await;
        rig.commands
            .send(BluetoothCommand::Forget(PHONE.into()))
            .unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("CancelPairing {PHONE}"))
        })
        .await;
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("RemoveDevice {PHONE}"))
        })
        .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_pairing_cancelled_before_it_reaches_bluez_calls_no_pair() {
        let mut rig = rig_with(REPLY_TIMEOUT, |log| {
            log.pairable_delay = Some((true, Duration::from_millis(500)));
        })
        .await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        // The pairing runs and has not called BlueZ's `Pair` yet.
        until(&rig.log, |log| {
            log.calls.iter().any(|call| call == "Pairable true held")
        })
        .await;
        rig.commands
            .send(BluetoothCommand::CancelPairing(PHONE.into()))
            .unwrap();
        let PairingRequest::Finished { device, paired, .. } = next_request(&mut rig.requests).await
        else {
            panic!("the pairing finished");
        };
        assert_eq!((device.as_str(), paired), (PHONE, false));
        let log = rig.log.lock().unwrap();
        let pair = format!("Pair {PHONE}");
        assert!(!log.calls.contains(&pair), "{:?}", log.calls);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_pairing_cancelled_after_bluez_paired_is_neither_trusted_nor_connected() {
        let mut rig = rig_with(REPLY_TIMEOUT, |log| {
            log.pairable_delay = Some((false, Duration::from_millis(500)));
        })
        .await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        reply.send(PairingReply::Accept).unwrap();
        // BlueZ paired, and the adapter is being closed again.
        until(&rig.log, |log| {
            log.calls.iter().any(|call| call == "Pairable false held")
        })
        .await;
        rig.commands
            .send(BluetoothCommand::CancelPairing(PHONE.into()))
            .unwrap();
        let PairingRequest::Finished {
            paired, connected, ..
        } = next_request(&mut rig.requests).await
        else {
            panic!("the pairing finished");
        };
        assert_eq!((paired, connected), (true, false));
        let log = rig.log.lock().unwrap();
        let connect = format!("Connect {PHONE}");
        assert!(
            !log.calls.iter().any(|call| call.starts_with("Trusted")),
            "{:?}",
            log.calls
        );
        assert!(!log.calls.contains(&connect), "{:?}", log.calls);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_second_pair_while_one_runs_is_dropped_and_finished() {
        let mut rig = rig_with(REPLY_TIMEOUT, |log| log.hold_pair = true).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Pair started {PHONE}"))
        })
        .await;
        rig.commands
            .send(BluetoothCommand::Pair(HEADSET.into()))
            .unwrap();
        let PairingRequest::Finished { device, paired, .. } = next_request(&mut rig.requests).await
        else {
            panic!("the dropped pairing finished");
        };
        assert_eq!((device.as_str(), paired), (HEADSET, false));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_model_that_ends_during_a_pairing_leaves_no_agent_and_no_bondable_adapter() {
        let rig = rig_with(REPLY_TIMEOUT, |log| log.hold_pair = true).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Pair started {PHONE}"))
        })
        .await;
        drop(rig.commands);
        until(&rig.log, |log| {
            let mut pairable = log.calls.iter().filter(|call| call.starts_with("Pairable"));
            pairable.next().is_some() && pairable.any(|call| call == "Pairable false")
        })
        .await;
        let gone = tokio::time::timeout(testbus::WAIT, async {
            loop {
                let seen = agent_call(&rig.client, &rig.bluez, "AuthorizeService", PHONE).await;
                if seen != "ok" && seen != "org.bluez.Error.Rejected" {
                    return seen;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the agent is no longer served");
        assert!(gone.contains("Unknown"), "{gone}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_pairing_is_confirmed_through_the_agent_then_trusted_and_connected() {
        let mut rig = rig(REPLY_TIMEOUT).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { label, code, reply } = next_request(&mut rig.requests).await
        else {
            panic!("a confirmation is asked");
        };
        assert_eq!((label.as_str(), code.as_str()), ("Phone", "123456"));
        reply.send(PairingReply::Accept).unwrap();
        // The next pairing may start once the job is done: Finished comes after Connect.
        let PairingRequest::Finished { paired, .. } = next_request(&mut rig.requests).await else {
            panic!("the pairing finished");
        };
        assert!(paired);
        let connect = format!("Connect {PHONE}");
        assert!(rig.log.lock().unwrap().calls.contains(&connect));
        until(&rig.log, |log| {
            log.calls
                .iter()
                .any(|call| call == &format!("Connect {PHONE}"))
        })
        .await;
        let log = rig.log.lock().unwrap();
        assert_eq!(log.agent_results, ["ok"]);
        let calls: Vec<&str> = log.calls.iter().map(String::as_str).collect();
        let at = |what: &str| calls.iter().position(|call| *call == what).expect(what);
        assert!(at("Pairable true") < at("Trusted true"));
        assert!(at("Trusted true") < at(&format!("Connect {PHONE}")));
        assert!(
            calls.contains(&"Pairable false"),
            "the adapter is closed to bonding again"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_declined_pairing_is_rejected_and_counted() {
        let mut rig = rig(REPLY_TIMEOUT).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        reply.send(PairingReply::Decline).unwrap();
        wait_for(&mut rig.states, |state| state.refused == 1).await;
        assert_eq!(
            rig.log.lock().unwrap().agent_results,
            ["org.bluez.Error.Rejected"]
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_unanswered_request_is_canceled_after_the_timeout() {
        let mut rig = rig(Duration::from_millis(200)).await;
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        until(&rig.log, |log| !log.agent_results.is_empty()).await;
        assert_eq!(
            rig.log.lock().unwrap().agent_results,
            ["org.bluez.Error.Canceled"]
        );
        assert!(matches!(
            next_request(&mut rig.requests).await,
            PairingRequest::Withdrawn
        ));
        drop(reply);
    }

    /// The model on buses it can open again, with the adapter shown.
    async fn reopening(setup: impl FnOnce(&mut Log)) -> (Rig, Buses) {
        let bus = TestBus::start();
        let log = Shared::default();
        setup(&mut log.lock().unwrap());
        let bluez = serve(&bus, &log).await;
        let buses = Buses::at(Handle::current(), &bus.address);
        let (states, commands, requests) = start(&Handle::current(), buses.clone(), REPLY_TIMEOUT);
        let mut rig = Rig {
            client: buses.connection(Bus::System).await.expect("connection"),
            _bus: bus,
            bluez,
            log,
            states,
            commands,
            requests,
        };
        wait_for(&mut rig.states, |_| true).await;
        (rig, buses)
    }

    async fn gone(states: &mut States) {
        tokio::time::timeout(testbus::WAIT, states.wait_for(Option::is_none))
            .await
            .expect("the adapter is hidden in time")
            .expect("the model is running");
    }

    /// The end of a pairing: the device, and whether it was paired and connected.
    async fn finished(requests: &mut mpsc::Receiver<PairingRequest>) -> (String, bool, bool) {
        loop {
            if let PairingRequest::Finished {
                device,
                paired,
                connected,
            } = next_request(requests).await
            {
                return (device, paired, connected);
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_agent_is_registered_again_and_a_running_pairing_ends_unpaired() {
        let (mut rig, buses) = reopening(|log| log.hold_pair = true).await;
        rig.commands.send(BluetoothCommand::RegisterAgent).unwrap();
        rig.commands
            .send(BluetoothCommand::Discovery(true))
            .unwrap();
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let started = format!("Pair started {PHONE}");
        until(&rig.log, |log| log.calls.contains(&started)).await;
        let sender = |log: &Log| log.registered.as_ref().map(|(sender, ..)| sender.clone());
        let first = sender(&rig.log.lock().unwrap()).expect("registered");
        testbus::cut(&buses, Bus::System).await;
        gone(&mut rig.states).await;
        assert_eq!(
            finished(&mut rig.requests).await,
            (PHONE.to_owned(), false, false)
        );
        {
            // BlueZ ends the pairing of a caller that left.
            let mut log = rig.log.lock().unwrap();
            log.hold_pair = false;
            log.cancel.notify_one();
        }
        let state = wait_for(&mut rig.states, |_| true).await;
        assert_eq!(state.refused, 1, "the pairing the person asked");
        until(&rig.log, |log| {
            let discoveries = log.calls.iter().filter(|call| *call == "StartDiscovery");
            sender(log).is_some_and(|now| now != first) && discoveries.count() == 2
        })
        .await;
        wait_for(&mut rig.states, |state| !state.pairable).await;
        // The agent of the new connection answers BlueZ.
        rig.commands
            .send(BluetoothCommand::Pair(PHONE.into()))
            .unwrap();
        let PairingRequest::Confirm { reply, .. } = next_request(&mut rig.requests).await else {
            panic!("a confirmation is asked");
        };
        reply.send(PairingReply::Accept).unwrap();
        assert_eq!(
            finished(&mut rig.requests).await,
            (PHONE.to_owned(), true, true)
        );
    }

    /// Registering the agent and looking for devices are what the program wants, not a
    /// person's click: they hold for the next connection.
    #[tokio::test(flavor = "current_thread")]
    async fn a_command_sent_without_a_bus_is_counted_and_never_sent_later() {
        let (mut rig, buses) = reopening(|_| {}).await;
        testbus::cut(&buses, Bus::System).await;
        gone(&mut rig.states).await;
        for command in [
            BluetoothCommand::Connect(HEADSET.into()),
            BluetoothCommand::Pair(PHONE.into()),
            BluetoothCommand::RegisterAgent,
            BluetoothCommand::Discovery(true),
        ] {
            rig.commands.send(command).unwrap();
        }
        assert_eq!(
            finished(&mut rig.requests).await,
            (PHONE.to_owned(), false, false)
        );
        let state = wait_for(&mut rig.states, |_| true).await;
        assert_eq!(state.refused, 2);
        until(&rig.log, |log| {
            log.registered.is_some() && log.calls.iter().any(|call| call == "StartDiscovery")
        })
        .await;
        rig.commands
            .send(BluetoothCommand::Disconnect(HEADSET.into()))
            .unwrap();
        let control = format!("Disconnect {HEADSET}");
        until(&rig.log, |log| log.calls.contains(&control)).await;
        let calls = rig.log.lock().unwrap().calls.clone();
        for sent in ["Connect ", "Pair "] {
            assert!(
                !calls.iter().any(|call| call.starts_with(sent)),
                "{calls:?}"
            );
        }
    }
}
