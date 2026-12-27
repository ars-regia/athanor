//! The session's pairing prompts (doc_session_daemons.md SD24): `athanor-sessiond`, which hosts
//! the BlueZ default agent, owns `os.athanor.Agents1` and asks a pairing surface, the bar or
//! `athanor-osd`, for the person's answer through `os.athanor.PairingPrompt1`, which the
//! surface serves on its own unique name. This module holds what both sides share: the names,
//! the errors, the admission of a peer by its unit, and the surface's side, [`surface`].
//!
//! `os.athanor.Agents1`, at [`PATH`], not D-Bus activatable:
//!
//! - `PairDevice(o device)`: admitted only for the main process of `athanor-settings.service`
//!   or `athanor-bar.service`, else `org.freedesktop.DBus.Error.AccessDenied`. Refused with
//!   `org.freedesktop.DBus.Error.AccessDenied` while the session is locked,
//!   `org.freedesktop.DBus.Error.InvalidArgs` for a path that is not an unpaired device of the
//!   adapter, [`BUSY`] while a request or a pairing is open and [`NO_PROMPT`] when no surface is
//!   attached. Returns once the request is taken, not when the pairing ends.
//! - `AttachPrompt()`: the caller becomes a pairing surface; admitted only for the main process
//!   of `athanor-bar.service` or `athanor-osd.service`, else `AccessDenied`. The bar is asked
//!   while it is attached, `athanor-osd` otherwise.
//!
//! `os.athanor.PairingPrompt1`, at [`PROMPT_PATH`] on the surface's unique name, answers only
//! the owner of `os.athanor.Agents1` that it admitted as `athanor-sessiond.service`:
//!
//! - `Ask(u id, s kind, s device, s code) -> b`: draws the prompt `id` of [`Kind`] about the
//!   device named `device`, with `code` (empty for [`Kind::Pair`]), and returns the person's
//!   answer: true for yes, false for no or a dismissal. The caller waits [`ANSWER`] at most.
//! - `Withdraw(u id, s reason)`: closes the prompt `id`, if it is drawn, for a [`Reason`]; a
//!   surface that gets [`Reason::Failed`] shows that the pairing failed, whatever `id` is.

use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use athanor_unit::bus_caller::{self, OnBus, Service};
use athanor_unit::text::{line, NAME_CHARS};
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use zbus::fdo::{self, DBusProxy};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::proxy::CacheProperties;
use zbus::{Connection, ObjectPath};

/// The bus name `athanor-sessiond` owns, and its interface.
pub const NAME: &str = "os.athanor.Agents1";
/// The object of [`NAME`].
pub const PATH: &str = "/os/athanor/Agents1";
/// The interface a pairing surface serves on its own unique name.
pub const PROMPT: &str = "os.athanor.PairingPrompt1";
/// The object of [`PROMPT`] on the surface's unique name.
pub const PROMPT_PATH: &str = "/os/athanor/PairingPrompt1";
/// The error of `PairDevice` while a request or a pairing is open.
pub const BUSY: &str = "os.athanor.Agents1.Error.Busy";
/// The error of `PairDevice` when no pairing surface is attached.
pub const NO_PROMPT: &str = "os.athanor.Agents1.Error.NoPrompt";

/// How long a prompt waits for the person: inside BlueZ's own 60 s.
pub const ANSWER: Duration = Duration::from_secs(50);
/// The bound on one admission, every question to the bus and to both systemds included.
pub const ADMIT: Duration = Duration::from_secs(2);
/// The longest code a prompt shows: a PIN code is at most 16 characters.
const CODE_CHARS: usize = 16;
/// The prompts a surface has not drawn yet: past it, a request is answered no.
const REQUESTS: usize = 4;
/// A surface that could not admit or attach to the owner of [`NAME`] tries again after this
/// wait, doubled at each try, as long as the owner keeps the name, at most [`ATTEMPTS`] times
/// in all: 31.5 s of waits.
const RETRY: Duration = Duration::from_millis(500);
const ATTEMPTS: u32 = 6;

/// The unit admitted as the owner of [`NAME`].
pub const SESSIOND: Service<'static> = Service {
    unit: "athanor-sessiond.service",
    exec: "/usr/bin/athanor-sessiond",
};
/// A unit admitted to call `PairDevice`.
pub const SETTINGS: Service<'static> = Service {
    unit: "athanor-settings.service",
    exec: "/usr/bin/athanor-settings",
};
/// A unit admitted to call `PairDevice` and to attach as a pairing surface.
pub const BAR: Service<'static> = Service {
    unit: "athanor-bar.service",
    exec: "/usr/bin/athanor-bar",
};
/// A unit admitted to attach as a pairing surface.
pub const OSD: Service<'static> = Service {
    unit: "athanor-osd.service",
    exec: "/usr/bin/athanor-osd",
};

/// The errors of `os.athanor.Agents1` beside the bus's own.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "os.athanor.Agents1.Error")]
pub enum AgentsError {
    /// An error of the bus or of zbus itself.
    #[zbus(error)]
    ZBus(zbus::Error),
    /// A request or a pairing is open.
    Busy(String),
    /// No pairing surface is attached.
    NoPrompt(String),
}

/// What a prompt asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `Pair with <name>?`, asked before anything reaches BlueZ; no code.
    Pair,
    /// Both devices show these six digits: pair only if they agree.
    ConfirmPasskey,
    /// A code to type on the device; yes once typed, no ends the pairing.
    DisplayCode,
}

impl Kind {
    /// The `kind` argument of `Ask` that names this prompt.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Pair => "confirm-pair",
            Kind::ConfirmPasskey => "confirm-passkey",
            Kind::DisplayCode => "display-code",
        }
    }

    /// The prompt `text` names, as [`Kind::as_str`] writes it; `None` for any other text.
    pub fn parse(text: &str) -> Option<Kind> {
        [Kind::Pair, Kind::ConfirmPasskey, Kind::DisplayCode]
            .into_iter()
            .find(|kind| kind.as_str() == text)
    }
}

/// Why `athanor-sessiond` withdraws a prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The pairing ended paired.
    Finished,
    /// The pairing failed after the person's yes: the surface says so.
    Failed,
    /// BlueZ, the person or a new prompt of the same pairing ended it.
    Cancelled,
    /// No answer within the time limit.
    Timeout,
    /// The session locked.
    Locked,
    /// The device left or changed its name.
    DeviceGone,
}

impl Reason {
    const ALL: [Reason; 6] = [
        Reason::Finished,
        Reason::Failed,
        Reason::Cancelled,
        Reason::Timeout,
        Reason::Locked,
        Reason::DeviceGone,
    ];

    /// The `reason` argument of `Withdraw` that names this reason.
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Finished => "finished",
            Reason::Failed => "failed",
            Reason::Cancelled => "cancelled",
            Reason::Timeout => "timeout",
            Reason::Locked => "locked",
            Reason::DeviceGone => "device-gone",
        }
    }

    /// The reason `text` names, as [`Reason::as_str`] writes it; `None` for any other text.
    pub fn parse(text: &str) -> Option<Reason> {
        Reason::ALL
            .into_iter()
            .find(|reason| reason.as_str() == text)
    }
}

/// One prompt, as a surface draws it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    /// `athanor-sessiond`'s id of the prompt, which `Withdraw` names.
    pub id: u32,
    /// What the prompt asks.
    pub kind: Kind,
    /// The device's name, one line and bounded.
    pub device: String,
    /// Six digits, or up to 16 letters and digits; empty for [`Kind::Pair`].
    pub code: String,
}

/// Who a peer is, as `athanor_unit::bus_caller::admit` checks it.
pub trait Admit: Send + Sync + 'static {
    /// The first of `services` whose main process `peer` is, within [`ADMIT`]; the error says
    /// why none is.
    fn admit(
        &self,
        peer: &str,
        services: &'static [Service<'static>],
    ) -> impl Future<Output = Result<Service<'static>, String>> + Send;
}

/// [`Admit`] asked of the session bus, the user's systemd and the system's systemd, on
/// connections that serve nothing (#1035), never read from `/proc`.
pub struct Units {
    /// The session bus's own interface, on the query connection, with no property cache.
    bus: DBusProxy<'static>,
    session: Connection,
    /// Built on first use and again when it closed; never at an address from the environment.
    system: tokio::sync::Mutex<Option<Connection>>,
}

impl Units {
    /// Asks on `query`, a session bus connection that serves nothing, and on a system bus
    /// connection of its own.
    pub async fn new(query: &Connection) -> zbus::Result<Units> {
        let bus = DBusProxy::builder(query)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        Ok(Units {
            bus,
            session: query.clone(),
            system: tokio::sync::Mutex::new(None),
        })
    }

    async fn system(&self) -> Result<Connection, String> {
        let mut slot = self.system.lock().await;
        if slot.as_ref().is_none_or(Connection::is_closed) {
            let system = bus_caller::system_bus()
                .build()
                .await
                .map_err(|err| format!("no system bus to verify the user's systemd: {err}"))?;
            *slot = Some(system);
        }
        slot.clone()
            .ok_or_else(|| "no system bus to verify the user's systemd".into())
    }
}

impl Admit for Units {
    async fn admit(
        &self,
        peer: &str,
        services: &'static [Service<'static>],
    ) -> Result<Service<'static>, String> {
        let asked = async {
            let system = self.system().await?;
            let questions = OnBus {
                bus: &self.bus,
                session: &self.session,
                system: &system,
            };
            let mut refused = Vec::new();
            for service in services {
                match bus_caller::admit(&questions, peer, *service).await {
                    Ok(()) => return Ok(*service),
                    Err(why) => refused.push(why),
                }
            }
            Err(refused.join("; "))
        };
        match timeout(ADMIT, asked).await {
            Ok(answer) => answer,
            Err(_) => Err("the bus or systemd did not answer in time".into()),
        }
    }
}

/// What `athanor-sessiond` asks of a surface.
#[derive(Debug)]
pub enum Request {
    /// Draw `Prompt` and send the person's answer, true for yes; a dropped sender is no.
    Ask(Prompt, oneshot::Sender<bool>),
    /// Close the prompt of this id, if it is the one drawn; [`Reason::Failed`] also says the
    /// pairing failed when no prompt is drawn.
    Withdraw(u32, Reason),
}

/// The owner of [`NAME`] this surface admitted, by unique name.
type Admitted = Arc<Mutex<Option<String>>>;

fn owner(admitted: &Admitted) -> Option<String> {
    admitted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn set_owner(admitted: &Admitted, name: Option<String>) {
    *admitted.lock().unwrap_or_else(PoisonError::into_inner) = name;
}

/// `os.athanor.PairingPrompt1` on a surface's connection.
struct Prompter {
    admitted: Admitted,
    requests: mpsc::Sender<Request>,
    answer: Duration,
}

impl Prompter {
    /// Only the owner of [`NAME`] this surface admitted as `athanor-sessiond.service`.
    fn require_owner(&self, header: &Header<'_>, method: &str) -> fdo::Result<()> {
        let sender = header.sender().map(|sender| sender.as_str());
        if sender.is_some() && sender == owner(&self.admitted).as_deref() {
            return Ok(());
        }
        tracing::warn!(
            method,
            sender = sender.unwrap_or(""),
            "a pairing prompt from a process that is not the admitted athanor-sessiond was refused"
        );
        Err(fdo::Error::AccessDenied(format!(
            "only the owner of {NAME} in athanor-sessiond.service may ask"
        )))
    }
}

#[zbus::interface(name = "os.athanor.PairingPrompt1")]
impl Prompter {
    async fn ask(
        &self,
        id: u32,
        kind: &str,
        device: &str,
        code: &str,
        #[zbus(header)] header: Header<'_>,
    ) -> fdo::Result<bool> {
        self.require_owner(&header, "Ask")?;
        let kind = Kind::parse(kind)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown kind {kind:?}")))?;
        let device = line(device, NAME_CHARS);
        if device.trim().is_empty() {
            return Err(fdo::Error::InvalidArgs("no device name".into()));
        }
        let code: String = code
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(CODE_CHARS)
            .collect();
        if (kind == Kind::Pair) != code.is_empty() {
            return Err(fdo::Error::InvalidArgs(
                "a code goes with every prompt but the question to pair".into(),
            ));
        }
        let prompt = Prompt {
            id,
            kind,
            device,
            code,
        };
        let (reply, answer) = oneshot::channel();
        if self.requests.try_send(Request::Ask(prompt, reply)).is_err() {
            tracing::warn!(id, "the surface takes no more prompts; answered no");
            return Ok(false);
        }
        match timeout(self.answer, answer).await {
            Ok(answered) => Ok(answered == Ok(true)),
            Err(_) => {
                // No answer in time is a no, and the prompt closes here: the asker may have
                // gone with the name and never withdraw it.
                let withdrawal = Request::Withdraw(id, Reason::Timeout);
                if self.requests.try_send(withdrawal).is_err() {
                    tracing::warn!(
                        id,
                        "the surface takes no more prompts; the late prompt stays drawn"
                    );
                }
                Ok(false)
            }
        }
    }

    fn withdraw(&self, id: u32, reason: &str, #[zbus(header)] h: Header<'_>) -> fdo::Result<()> {
        self.require_owner(&h, "Withdraw")?;
        // An unknown reason still closes the prompt.
        let reason = Reason::parse(reason).unwrap_or_else(|| {
            tracing::warn!(
                id,
                reason,
                "a withdrawal for an unknown reason closes the prompt"
            );
            Reason::Cancelled
        });
        if self
            .requests
            .try_send(Request::Withdraw(id, reason))
            .is_err()
        {
            // A full queue holds the prompt this closes, which then answers no at its time.
            tracing::warn!(
                id,
                "the surface takes no more prompts; the withdrawal is dropped"
            );
        }
        Ok(())
    }
}

/// Asks `athanor-sessiond` on `connection` to pair `device` (`PairDevice`): the owner of
/// [`NAME`] is admitted as [`SESSIOND`] through `admit` first, and the call goes to the unique
/// name admitted, so a process that took the name hears of no device. The error says why the
/// request was not taken.
pub async fn pair_device<A: Admit>(
    connection: &Connection,
    admit: &A,
    device: &str,
) -> Result<(), String> {
    let device = ObjectPath::try_from(device).map_err(|err| err.to_string())?;
    let name = BusName::try_from(NAME).map_err(|err| err.to_string())?;
    let owner = DBusProxy::new(connection)
        .await
        .map_err(|err| err.to_string())?
        .get_name_owner(name)
        .await
        .map_err(|err| format!("athanor-sessiond is not on the bus: {err}"))?
        .to_string();
    if let Err(why) = admit.admit(&owner, &[SESSIOND]).await {
        tracing::warn!(owner, %why, "the owner of {NAME} is not athanor-sessiond; the device is not sent");
        return Err(format!("the owner of {NAME} is not athanor-sessiond"));
    }
    connection
        .call_method(
            Some(owner.as_str()),
            PATH,
            Some(NAME),
            "PairDevice",
            &(device,),
        )
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// A pairing surface on `connection`, the surface's own session connection, which owns no
/// name: serves `os.athanor.PairingPrompt1` there, follows the owner of [`NAME`], admits each
/// new owner as [`SESSIOND`] through `admit`, and attaches to it with `AttachPrompt`. The
/// receiver takes the admitted owner's requests and ends when the surface can no longer serve.
pub fn surface<A: Admit>(
    handle: &Handle,
    connection: Connection,
    admit: Arc<A>,
) -> mpsc::Receiver<Request> {
    surface_with(handle, connection, admit, ANSWER)
}

/// [`surface`] with the person's time to answer.
pub fn surface_with<A: Admit>(
    handle: &Handle,
    connection: Connection,
    admit: Arc<A>,
    answer: Duration,
) -> mpsc::Receiver<Request> {
    let (requests, rx) = mpsc::channel(REQUESTS);
    handle.spawn(async move {
        if let Err(err) = attach(connection, admit, requests, answer).await {
            tracing::error!(error = %err, "the pairing prompt is not served; athanor-sessiond cannot ask this surface");
        }
    });
    rx
}

async fn attach<A: Admit>(
    connection: Connection,
    admit: Arc<A>,
    requests: mpsc::Sender<Request>,
    answer: Duration,
) -> zbus::Result<()> {
    let admitted = Admitted::default();
    let prompter = Prompter {
        admitted: admitted.clone(),
        requests: requests.clone(),
        answer,
    };
    connection.object_server().at(PROMPT_PATH, prompter).await?;
    // Subscribed before the owner is asked, so no change falls between the two.
    let dbus = DBusProxy::new(&connection).await?;
    let mut owners = dbus
        .receive_name_owner_changed_with_args(&[(0, NAME)])
        .await?;
    // The owner not attached to yet, and the tries made.
    let mut retry: Option<(String, u32)> = None;
    match dbus.get_name_owner(BusName::try_from(NAME)?).await {
        Ok(current) => {
            let current = current.to_string();
            if !owned(&connection, &*admit, &admitted, &current).await {
                retry = Some((current, 1));
            }
        }
        Err(fdo::Error::NameHasNoOwner(_)) => {}
        Err(err) => return Err(err.into()),
    }
    loop {
        let wait = retry
            .as_ref()
            .map(|(_, tries)| RETRY.saturating_mul(2u32.saturating_pow(tries.saturating_sub(1))));
        tokio::select! {
            change = owners.next() => {
                let Some(change) = change else { return Ok(()) };
                let new = match change.args() {
                    Ok(args) => args.new_owner().as_ref().map(ToString::to_string),
                    Err(err) => {
                        tracing::warn!(error = %err, "NameOwnerChanged had an unexpected type");
                        continue;
                    }
                };
                set_owner(&admitted, None);
                retry = None;
                if let Some(new) = new {
                    if !owned(&connection, &*admit, &admitted, &new).await {
                        retry = Some((new, 1));
                    }
                }
            }
            () = async {
                match wait {
                    Some(wait) => tokio::time::sleep(wait).await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some((owner, tries)) = retry.take() {
                    if !owned(&connection, &*admit, &admitted, &owner).await {
                        if tries < ATTEMPTS {
                            retry = Some((owner, tries.saturating_add(1)));
                        } else {
                            tracing::error!(owner, tries, "this surface gave up on the owner of {NAME}; it draws none of its prompts until the name changes hands");
                        }
                    }
                }
            }
            () = requests.closed() => return Ok(()),
        }
    }
}

/// An owner of [`NAME`]: admitted as [`SESSIOND`], then attached to; true once attached.
/// Refused, it is never answered.
async fn owned<A: Admit>(
    connection: &Connection,
    admit: &A,
    admitted: &Admitted,
    name: &str,
) -> bool {
    if let Err(why) = admit.admit(name, &[SESSIOND]).await {
        tracing::warn!(owner = name, %why, "the owner of {NAME} is not athanor-sessiond; this surface draws none of its prompts");
        return false;
    }
    set_owner(admitted, Some(name.to_owned()));
    let call = connection.call_method(Some(name), PATH, Some(NAME), "AttachPrompt", &());
    match timeout(ADMIT.saturating_mul(2), call).await {
        Ok(Ok(_)) => {
            tracing::info!(
                owner = name,
                "attached to athanor-sessiond's pairing prompts"
            );
            true
        }
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "athanor-sessiond refused this pairing surface");
            false
        }
        Err(_) => {
            tracing::warn!("athanor-sessiond did not answer AttachPrompt in time");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use zbus::DBusError;

    use super::*;
    use crate::testbus::{TestBus, WAIT};

    /// systemd's answer, as a table of unique names and units.
    #[derive(Default)]
    struct Table(Mutex<HashMap<String, &'static str>>);

    impl Table {
        fn place(&self, connection: &Connection, unit: &'static str) {
            let name = connection.unique_name().expect("unique name").to_string();
            self.0.lock().unwrap().insert(name, unit);
        }
    }

    impl Admit for Table {
        async fn admit(
            &self,
            peer: &str,
            services: &'static [Service<'static>],
        ) -> Result<Service<'static>, String> {
            let unit = self.0.lock().unwrap().get(peer).copied();
            services
                .iter()
                .find(|service| Some(service.unit) == unit)
                .copied()
                .ok_or_else(|| format!("{peer} is in {unit:?}"))
        }
    }

    /// A stand-in `os.athanor.Agents1` that counts the surfaces that attached, and notes each
    /// device it was asked to pair as `PairDevice <path>`.
    struct Agents(Arc<Mutex<Vec<String>>>);

    #[zbus::interface(name = "os.athanor.Agents1")]
    impl Agents {
        fn attach_prompt(&self, #[zbus(header)] header: Header<'_>) {
            let sender = header.sender().map(ToString::to_string).unwrap_or_default();
            self.0.lock().unwrap().push(sender);
        }

        fn pair_device(&self, device: ObjectPath<'_>) {
            self.0.lock().unwrap().push(format!("PairDevice {device}"));
        }
    }

    struct Rig {
        _bus: TestBus,
        owner: Connection,
        surface: Connection,
        table: Arc<Table>,
        attached: Arc<Mutex<Vec<String>>>,
        requests: mpsc::Receiver<Request>,
    }

    /// A surface whose systemd places the owner of [`NAME`] in `owner_unit`.
    async fn rig(owner_unit: &'static str, answer: Duration) -> Rig {
        let bus = TestBus::start();
        let attached = Arc::new(Mutex::new(Vec::new()));
        let owner = bus
            .builder()
            .serve_at(PATH, Agents(attached.clone()))
            .name(NAME)
            .build()
            .await
            .expect("owner");
        let table = Arc::new(Table::default());
        table.place(&owner, owner_unit);
        let surface = bus.client().await;
        let requests = surface_with(&Handle::current(), surface.clone(), table.clone(), answer);
        Rig {
            _bus: bus,
            owner,
            surface,
            table,
            attached,
            requests,
        }
    }

    async fn ask(rig: &Rig, from: &Connection, kind: &str, code: &str) -> Result<bool, String> {
        let to = rig.surface.unique_name().expect("unique name").to_string();
        let reply = from
            .call_method(
                Some(to.as_str()),
                PROMPT_PATH,
                Some(PROMPT),
                "Ask",
                &(9u32, kind, "Phone", code),
            )
            .await;
        match reply {
            Ok(message) => Ok(message.body().deserialize::<bool>().expect("a bool")),
            Err(zbus::Error::FDO(err)) => Err(err.name().to_string()),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn attached(rig: &Rig) {
        let surface = rig.surface.unique_name().expect("unique name").to_string();
        tokio::time::timeout(WAIT, async {
            while !rig.attached.lock().unwrap().contains(&surface) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("attached in time");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_surface_attaches_to_sessiond_and_answers_only_its_owner() {
        let mut rig = rig(SESSIOND.unit, WAIT).await;
        attached(&rig).await;
        let owner = rig.owner.clone();
        let asked = tokio::spawn({
            let to = rig.surface.unique_name().expect("unique name").to_string();
            async move {
                owner
                    .call_method(
                        Some(to.as_str()),
                        PROMPT_PATH,
                        Some(PROMPT),
                        "Ask",
                        &(9u32, "confirm-passkey", "Phone\n\u{202e}", "123456"),
                    )
                    .await
            }
        });
        let Some(Request::Ask(prompt, reply)) = rig.requests.recv().await else {
            panic!("a prompt");
        };
        assert_eq!((prompt.id, prompt.kind), (9, Kind::ConfirmPasskey));
        assert!(!prompt.device.contains('\n'), "{:?}", prompt.device);
        reply.send(true).unwrap();
        let answered = asked.await.unwrap().expect("answered");
        assert!(answered.body().deserialize::<bool>().unwrap());

        let stranger = rig._bus.client().await;
        assert_eq!(
            ask(&rig, &stranger, "confirm-pair", "").await,
            Err("org.freedesktop.DBus.Error.AccessDenied".to_owned())
        );
        let to = rig.surface.unique_name().unwrap().to_string();
        let body = (9u32, "failed");
        let withdrawn = stranger
            .call_method(
                Some(to.as_str()),
                PROMPT_PATH,
                Some(PROMPT),
                "Withdraw",
                &body,
            )
            .await;
        assert!(matches!(withdrawn, Err(zbus::Error::FDO(_))));
        assert!(
            rig.requests.try_recv().is_err(),
            "nothing drawn for a stranger"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_owner_outside_sessiond_is_never_attached_to_nor_answered() {
        let mut rig = rig("athanor-bar.service", WAIT).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(rig.attached.lock().unwrap().is_empty());
        let owner = rig.owner.clone();
        assert_eq!(
            ask(&rig, &owner, "confirm-pair", "").await,
            Err("org.freedesktop.DBus.Error.AccessDenied".to_owned())
        );
        assert!(rig.requests.try_recv().is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_owner_not_admitted_at_first_is_tried_again_while_it_keeps_the_name() {
        // systemd does not know the owner yet when the surface first asks.
        let rig = rig("unknown.service", WAIT).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(rig.attached.lock().unwrap().is_empty());
        rig.table.place(&rig.owner, SESSIOND.unit);
        attached(&rig).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_device_to_pair_goes_only_to_an_owner_admitted_as_sessiond() {
        let device = "/org/bluez/hci0/dev_2";
        for (unit, taken) in [(SESSIOND.unit, true), ("athanor-bar.service", false)] {
            let rig = rig(unit, WAIT).await;
            let table = Table::default();
            table.place(&rig.owner, unit);
            let asked = pair_device(&rig.surface, &table, device).await;
            assert_eq!(asked.is_ok(), taken, "{unit}: {asked:?}");
            let sent = rig.attached.lock().unwrap().clone();
            assert_eq!(
                sent.contains(&format!("PairDevice {device}")),
                taken,
                "{unit}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_prompt_out_of_shape_is_invalid_and_no_answer_in_time_is_no() {
        let rig = rig(SESSIOND.unit, Duration::from_millis(200)).await;
        attached(&rig).await;
        let owner = rig.owner.clone();
        for (kind, code) in [
            ("unknown", "123456"),
            ("confirm-pair", "123456"),
            ("confirm-passkey", ""),
            ("display-code", "!!"),
        ] {
            assert_eq!(
                ask(&rig, &owner, kind, code).await,
                Err("org.freedesktop.DBus.Error.InvalidArgs".to_owned()),
                "{kind} {code:?}"
            );
        }
        // Drawn and never answered: no, at the surface's time limit, and the prompt closes.
        assert_eq!(ask(&rig, &owner, "confirm-pair", "").await, Ok(false));
        let mut requests = rig.requests;
        let Some(Request::Ask(prompt, _)) = requests.recv().await else {
            panic!("a prompt");
        };
        assert!(matches!(
            requests.recv().await,
            Some(Request::Withdraw(id, Reason::Timeout)) if id == prompt.id
        ));
    }
}
