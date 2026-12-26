//! The system bus (doc_lock_and_prompts.md, LP11; the plan of LP18 step 5, sections 1 and 3.3):
//! the agent's `org.freedesktop.PolicyKit1.AuthenticationAgent` object, its registration with
//! polkitd for the session, and logind's `LockedHint` of that session.
//!
//! A thread of its own runs a current-thread Tokio runtime and builds its connections inside it,
//! as the lock's logind thread does. The main loop starts it after confinement, so it inherits
//! Landlock (plan, section 3.2), and tells it when to register, once the process is not dumpable
//! (D42): no cookie reaches the agent before then. Three connections, so that no reply is awaited
//! on a connection whose messages the same task drains (issue #1035):
//! - `serve` serves the object and sends the registration, since polkitd calls back the sender of
//!   the registration. NetworkManager's secret agent is served and registered on it too, once
//!   polkitd has accepted the agent (`network`, LP12);
//! - `query` asks logind and the bus;
//! - `watch` receives `NameOwnerChanged` for polkitd's and NetworkManager's names and the
//!   session's `PropertiesChanged`.
//!
//! **The end of a connection.** Each one is opened with a signal stream on its own unique name
//! ([`open`]), and the end of any of them ends the thread: polkitd and NetworkManager forget an
//! agent whose connection has gone, and only a new start registers it again. No signal matches
//! while the connection lives, so the stream holds back no reply on it.
//!
//! **Who may call the object** (plan, section 1, item 4; T4). polkit's bus policy lets only the
//! user `polkitd` call the interface; the object checks too, on every call, that the sender is
//! polkitd's connection: the sender of the reply to the registration, the owner of
//! `org.freedesktop.PolicyKit1` that accepted it. A call from any other sender, or before the
//! registration, is answered `org.freedesktop.DBus.Error.AccessDenied` and reaches nothing. The
//! owner is not read again: when polkitd's name loses its owner or changes it, the registration
//! is lost and the thread ends the agent (item 5), so the sender of that reply stays the name's
//! owner for as long as the agent runs. A name that gains its first owner, as when the
//! registration starts polkitd through bus activation, loses no registration.
//!
//! **The lock** (plan, section 3.3; T5). The session's `LockedHint` is read once the thread
//! watches its changes, and again on each `PropertiesChanged` of the session. A hint that cannot
//! be read counts as locked, which only delays a dialog, and is read again with back-off until
//! logind answers ([`Hint`]).
//!
//! **The answer** (plan, section 1, item 2). Each `BeginAuthentication` hands its request to the
//! main loop with a [`Reply`] and waits for it, so calls in flight do not block one another. The
//! reply carries no grant: polkitd grants on its helper's report alone, and reads the agent's
//! answer only to tell a completion from a dismissal (`org.freedesktop.PolicyKit1.Error.
//! Cancelled`).
//!
//! Every report goes on a channel, then `wake` wakes the main loop. The thread ends on a lost
//! connection to the bus, a session that is not ours, a failed registration or a change of polkitd,
//! each reported as a [`Fatal`], and a guard dropped as it ends sends [`Fatal::Ended`] whatever the
//! cause: the main loop exits non-zero, and the guard's restart registers the agent again (LP11,
//! SN6).

use std::collections::HashMap;
use std::future::poll_fn;
use std::io;
use std::pin::Pin;
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use athanor_bus_api::polkit::PolkitSubject;
use athanor_unit::logind::{our_session, SessionProxy, SESSION};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::oneshot;
use tokio::time::{sleep_until, Instant};
use zbus::export::futures_core::Stream;
use zbus::message::Header;
use zbus::names::{ErrorName, OwnedUniqueName};
use zbus::proxy::CacheProperties;
use zbus::{Connection, Message, OwnedVariant, Variant};

use crate::network::{self, Network};
use crate::queue::{Cookie, Request, MAX_DETAILS, MAX_IDENTITIES, MAX_TEXT_BYTES};

/// The system bus socket, fixed: `Builder::system()` would honour `DBUS_SYSTEM_BUS_ADDRESS`,
/// which a process of the user can set for a unit through the user manager's environment, and
/// a bus of its own would let it own polkitd's name and pass the sender check.
pub const SYSTEM_BUS: &str = "unix:path=/run/dbus/system_bus_socket";

/// polkitd's well-known name.
pub const POLKITD: &str = "org.freedesktop.PolicyKit1";

/// Where the agent's object is served (plan, section 3.1).
pub const OBJECT_PATH: &str = "/org/athanor/PolkitAgent";

const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";

/// How long a call on the system bus may take, as the lock bounds its own.
pub const ASK: Duration = Duration::from_secs(2);

/// The bytes one identity of a `BeginAuthentication` may take on the wire. polkitd's largest,
/// `("unix-user", {"uid": <uint32>})`, takes 40; one text bound each leaves room for any other
/// kind polkit may send, which the agent drops.
const MAX_IDENTITY_BYTES: usize = MAX_TEXT_BYTES;

/// The longest body of a `BeginAuthentication` within LP11's bounds (`queue.rs`), with D-Bus's
/// framing (signature `sssa{ss}sa(sa{sv})`): a string is its 4-byte length, its bytes, a NUL and
/// at most 3 bytes of padding, so at most `MAX_TEXT_BYTES + 8`; an array adds its 4-byte length
/// and at most 4 bytes of padding to the 8-byte alignment of its elements, and each dict entry
/// or struct at most 7 bytes of padding before it, counted as 8:
/// - the action id, the message, the icon name and the cookie: 4 × (4096 + 8) = 16,416;
/// - the details: 8 + 32 × (8 + 2 × (4096 + 8)) = 262,920;
/// - the identities: 8 + 32 × 4096 = 131,080;
///
/// 410,416 bytes in all. A longer body is refused with `Failed` before the agent keeps or hands
/// on any of it (LP11). It is checked in the handler, which zbus calls once it has read the whole
/// message and deserialised its arguments: the gate bounds what the agent holds and queues, not
/// that transient read, which the system bus's own maximum message size bounds.
pub const MAX_BEGIN_BODY: usize = 4 * (MAX_TEXT_BYTES + 8)
    + (8 + MAX_DETAILS * (8 + 2 * (MAX_TEXT_BYTES + 8)))
    + (8 + MAX_IDENTITIES * MAX_IDENTITY_BYTES);

/// What the bus thread tells the main loop.
#[derive(Debug)]
pub enum Report {
    /// logind's `LockedHint` of the session; `true` when it cannot be read.
    Locked(bool),
    /// polkitd accepted the registration: the agent is ready (doc_session.md, readiness).
    Registered,
    /// polkitd's `BeginAuthentication`.
    Begin(Begin),
    /// polkitd's `CancelAuthentication` of a request.
    Cancel(Cookie),
    /// NetworkManager's `GetSecrets` (LP12, `network`).
    Network(Network),
    /// A network request no longer waits: NetworkManager cancelled it or left, or its time ran
    /// out. Sent too for a request the main loop has already answered, which it no longer holds.
    NetworkWithdrawn(u64),
    /// The thread ends; the agent exits non-zero.
    Fatal(Fatal),
}

/// Why the bus thread ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fatal {
    /// The system bus cannot be reached, or a connection to it ended.
    BusLost,
    /// The user's display session is not a Wayland session of this uid (LP2).
    NotOurSession,
    /// polkitd refused the registration or did not answer it: the agent never runs unregistered
    /// (LP11).
    NotRegistered,
    /// polkitd's name lost its owner or changed it, and the registration with it (plan,
    /// section 1, item 5).
    PolkitdChanged,
    /// The thread has ended.
    Ended,
}

/// One `BeginAuthentication`: the request, and the reply polkitd waits for.
#[derive(Debug)]
pub struct Begin {
    pub request: Request,
    pub reply: Reply,
}

/// How a request ended, as polkitd is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The helper printed `SUCCESS` after its own report to polkitd: `BeginAuthentication`
    /// returns. It grants nothing; polkitd decides on the helper's report.
    Completed,
    /// The request ends without a completion that the user did not dismiss, the request the
    /// queue refuses among them: `org.freedesktop.PolicyKit1.Error.Failed`.
    Failed,
    /// The user dismissed the dialog: `org.freedesktop.PolicyKit1.Error.Cancelled`.
    Cancelled,
}

/// The answer polkitd waits for. Dropped unsent, it answers [`Answer::Failed`], never a
/// completion.
#[derive(Debug)]
pub struct Reply(oneshot::Sender<Answer>);

impl Reply {
    /// Answers polkitd's `BeginAuthentication`; `false` when the call no longer waits, as when
    /// polkitd's connection has gone.
    pub fn send(self, answer: Answer) -> bool {
        self.0.send(answer).is_ok()
    }
}

/// The bus thread, from the main loop's side.
pub struct Bus {
    /// A unit sent asks the thread to register; dropping it ends the thread.
    register: UnboundedSender<()>,
    thread: JoinHandle<()>,
}

impl Bus {
    /// Starts the bus thread on the bus at `address`, [`SYSTEM_BUS`] outside the tests, for an
    /// agent of `locale` (LP11: `LANG`). Every report goes on `reports`, followed by `wake`.
    pub fn spawn(
        address: &str,
        locale: &str,
        reports: Sender<Report>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> io::Result<Bus> {
        let (register, asked) = unbounded_channel();
        let address = address.to_owned();
        let locale = locale.to_owned();
        let outbox = Outbox {
            reports,
            wake: Arc::new(wake),
        };
        let thread = std::thread::Builder::new()
            .name("bus".into())
            .spawn(move || {
                let guard = Guard(outbox);
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        return eprintln!(
                            "<3>athanor-polkit-agent: cannot start the bus's runtime: {error}"
                        )
                    }
                };
                match runtime.block_on(run(&address, &locale, &guard.0, asked)) {
                    Ok(Some(fatal)) => {
                        guard.0.send(Report::Fatal(fatal));
                    }
                    Ok(None) => {}
                    Err(error) => eprintln!("<3>athanor-polkit-agent: the system bus: {error}"),
                }
            })?;
        Ok(Bus { register, thread })
    }

    /// Asks the thread to register the agent with polkitd, once the process is not dumpable
    /// (D42). [`Report::Registered`] follows, or a [`Fatal`]. `false` when the thread has ended.
    pub fn register(&self) -> bool {
        self.register.send(()).is_ok()
    }

    /// Unregisters the agent, if it is registered, and returns once the thread has ended (plan,
    /// section 3.3: unregistered on a clean exit).
    pub fn close(self) {
        drop(self.register);
        if self.thread.join().is_err() {
            eprintln!("<3>athanor-polkit-agent: the bus thread did not end cleanly");
        }
    }
}

/// The main loop's side of the channel.
#[derive(Clone)]
pub(crate) struct Outbox {
    reports: Sender<Report>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Outbox {
    /// An outbox onto `reports` that wakes nothing, for a module's unit tests.
    #[cfg(test)]
    pub(crate) fn for_tests(reports: Sender<Report>) -> Self {
        Self {
            reports,
            wake: Arc::new(|| {}),
        }
    }

    /// False once the main loop has gone.
    pub(crate) fn send(&self, report: Report) -> bool {
        let sent = self.reports.send(report).is_ok();
        (self.wake)();
        sent
    }
}

/// Dropped as the thread ends, it sends [`Fatal::Ended`].
struct Guard(Outbox);

impl Drop for Guard {
    fn drop(&mut self) {
        // The main loop may have gone first, when nothing is left to tell.
        self.0.send(Report::Fatal(Fatal::Ended));
    }
}

/// The thread's work. `Some` is a fatal event to send before the guard's; `None` is a clean
/// end: the main loop closed the thread, or has gone.
async fn run(
    address: &str,
    locale: &str,
    outbox: &Outbox,
    mut asked: UnboundedReceiver<()>,
) -> zbus::Result<Option<Fatal>> {
    let builder = || zbus::connection::Builder::address(address).method_timeout(ASK);
    let Some((serve, mut serve_end)) = open(builder()).await else {
        return Ok(Some(Fatal::BusLost));
    };
    let Some((query, mut query_end)) = open(builder()).await else {
        return Ok(Some(Fatal::BusLost));
    };
    let Some((watch, mut watch_end)) = open(zbus::connection::Builder::address(address)).await
    else {
        return Ok(Some(Fatal::BusLost));
    };

    let path = match our_session(&query).await? {
        Ok(path) => path,
        Err(refused) => {
            eprintln!("<3>athanor-polkit-agent: {refused}");
            return Ok(Some(Fatal::NotOurSession));
        }
    };
    let session = SessionProxy::builder(&query)
        .path(path.clone())
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let subject = PolkitSubject {
        kind: "unix-session".to_owned(),
        details: HashMap::from([(
            "session-id".to_owned(),
            OwnedVariant::try_from(Variant::from(session.id().await?))?,
        )]),
    };

    // The subscriptions first, then the reads they cover.
    let mut owners = zbus::fdo::DBusProxy::new(&watch)
        .await?
        .receive_name_owner_changed_with_args(&[(0, POLKITD)])
        .await?;
    let mut changes = zbus::fdo::PropertiesProxy::builder(&watch)
        .destination("org.freedesktop.login1")
        .path(path)
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .receive_properties_changed_with_args(&[(0, SESSION)])
        .await?;
    let mut hint = Hint {
        session,
        again: None,
        attempts: 0,
    };
    if !outbox.send(Report::Locked(hint.read().await)) {
        return Ok(None);
    }

    let polkitd = Arc::new(OnceLock::new());
    serve
        .object_server()
        .at(
            OBJECT_PATH,
            Agent {
                outbox: outbox.clone(),
                polkitd: Arc::clone(&polkitd),
            },
        )
        .await?;

    loop {
        tokio::select! {
            ask = asked.recv() => {
                if ask.is_none() {
                    break;
                }
                if polkitd.get().is_some() {
                    continue;
                }
                match register(&serve, &subject, locale).await {
                    Ok(owner) => {
                        if polkitd.set(owner).is_err() {
                            return Err(zbus::Error::Failure("registered twice".into()));
                        }
                    }
                    Err(error) => {
                        eprintln!("<3>athanor-polkit-agent: polkitd refused the registration: {error}");
                        return Ok(Some(Fatal::NotRegistered));
                    }
                }
                // The session's changes were not read while the registration was awaited: the
                // hint is read again before the agent is ready, so that its first request is
                // gated on the hint of now.
                if !outbox.send(Report::Locked(hint.read().await))
                    || !outbox.send(Report::Registered)
                {
                    break;
                }
                // NetworkManager's secret agent, once the process is non-dumpable and after
                // readiness, which it never delays; it ends with the thread (LP12).
                tokio::spawn(network::follow(
                    serve.clone(),
                    query.clone(),
                    watch.clone(),
                    outbox.clone(),
                ));
            }
            changed = next(&mut owners) => {
                let Some(changed) = changed else {
                    return Ok(lost("watch"));
                };
                if changed.args()?.old_owner().is_some() {
                    eprintln!("<3>athanor-polkit-agent: polkitd's name lost its owner or changed it");
                    return Ok(Some(Fatal::PolkitdChanged));
                }
            }
            changed = next(&mut changes) => {
                if changed.is_none() {
                    return Ok(lost("watch"));
                }
                if !outbox.send(Report::Locked(hint.read().await)) {
                    break;
                }
            }
            () = hint.due() => {
                let locked = hint.read().await;
                // A read that fails again changes nothing: the session already counts as locked.
                if hint.again.is_none() && !outbox.send(Report::Locked(locked)) {
                    break;
                }
            }
            _ = next(&mut serve_end) => return Ok(lost("serve")),
            _ = next(&mut query_end) => return Ok(lost("query")),
            _ = next(&mut watch_end) => return Ok(lost("watch")),
        }
    }

    if polkitd.get().is_some() {
        serve
            .call_method(
                Some(POLKITD),
                AUTHORITY_PATH,
                Some(AUTHORITY),
                "UnregisterAuthenticationAgent",
                &(&subject, OBJECT_PATH),
            )
            .await?;
    }
    Ok(None)
}

/// Registers the agent's object for `subject` (plan, section 3.3), and returns the unique name
/// of the polkitd that accepted it: the sender of its reply.
async fn register(
    serve: &Connection,
    subject: &PolkitSubject,
    locale: &str,
) -> zbus::Result<OwnedUniqueName> {
    // polkit 128 reads `fallback` in `get_authentication_agent_for_subject`.
    let options = HashMap::from([("fallback", Variant::from(false))]);
    let reply = serve
        .call_method(
            Some(POLKITD),
            AUTHORITY_PATH,
            Some(AUTHORITY),
            "RegisterAuthenticationAgentWithOptions",
            &(subject, locale, OBJECT_PATH, options),
        )
        .await?;
    let header = reply.header();
    let sender = header
        .sender()
        .ok_or_else(|| zbus::Error::Failure("polkitd's reply carries no sender".into()))?;
    Ok(sender.to_owned().into())
}

/// The session's `LockedHint`, and when it is read again after a read that failed.
struct Hint<'a> {
    session: SessionProxy<'a>,
    /// Set while the last read failed.
    again: Option<Instant>,
    /// The reads that failed since the last that succeeded.
    attempts: u32,
}

impl Hint<'_> {
    /// The hint, or `true` when it cannot be read: the first failure is logged, and each one
    /// sets when to read it again.
    async fn read(&mut self) -> bool {
        match self.session.locked_hint().await {
            Ok(locked) => {
                self.again = None;
                self.attempts = 0;
                locked
            }
            Err(error) => {
                if self.attempts == 0 {
                    eprintln!(
                        "<4>athanor-polkit-agent: logind's LockedHint cannot be read, so the session counts as locked; trying again: {error}"
                    );
                }
                // At most 30 s past now: an Instant does not overflow there.
                self.again = Instant::now().checked_add(network::backoff(self.attempts));
                self.attempts = self.attempts.saturating_add(1);
                true
            }
        }
    }

    /// Returns when the hint is to be read again, never while the last read stands.
    async fn due(&self) {
        match self.again {
            Some(at) => sleep_until(at).await,
            None => std::future::pending().await,
        }
    }
}

/// A connection to the bus with the stream that ends as it does, or `None`, logged, when the bus
/// cannot be reached. The one way the thread opens a connection, so that none ends unnoticed. The
/// stream is of the signals about the connection's own unique name, none of which comes while it
/// lives.
async fn open(
    builder: zbus::connection::Builder<'_>,
) -> Option<(Connection, zbus::fdo::NameOwnerChangedStream)> {
    let opened = async {
        let connection = builder.build().await?;
        let name = connection
            .unique_name()
            .ok_or_else(|| zbus::Error::Failure("the bus gave no unique name".into()))?
            .to_string();
        let end = zbus::fdo::DBusProxy::new(&connection)
            .await?
            .receive_name_owner_changed_with_args(&[(0, name.as_str())])
            .await?;
        Ok::<_, zbus::Error>((connection, end))
    };
    match opened.await {
        Ok(opened) => Some(opened),
        Err(error) => {
            eprintln!("<3>athanor-polkit-agent: cannot connect to the system bus: {error}");
            None
        }
    }
}

/// The end of the thread's connection `name`, logged.
fn lost(name: &str) -> Option<Fatal> {
    eprintln!("<3>athanor-polkit-agent: the connection {name} to the system bus ended");
    Some(Fatal::BusLost)
}

pub(crate) async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// The agent's object.
struct Agent {
    outbox: Outbox,
    /// The polkitd that accepted the registration; unset until then.
    polkitd: Arc<OnceLock<OwnedUniqueName>>,
}

impl Agent {
    /// Refuses a call whose sender is not the polkitd that accepted the registration (T4).
    fn check(&self, header: &Header<'_>) -> Result<(), Refusal> {
        let sender = header.sender();
        match (sender, self.polkitd.get()) {
            (Some(sender), Some(polkitd)) if sender.as_str() == polkitd.as_str() => Ok(()),
            _ => {
                eprintln!(
                    "<4>athanor-polkit-agent: a call from {}, not the registered polkitd, refused",
                    sender.map_or("no sender", |s| s.as_str())
                );
                Err(Refusal::AccessDenied)
            }
        }
    }
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)] // polkit's signature
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<PolkitSubject>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refusal> {
        self.check(&header)?;
        let body = header.primary().body_len();
        if usize::try_from(body).map_or(true, |body| body > MAX_BEGIN_BODY) {
            eprintln!(
                "<4>athanor-polkit-agent: a request of {body} bytes, over LP11's bounds, refused"
            );
            return Err(Refusal::Failed);
        }
        let users = unix_users(&identities);
        if users.len() < identities.len() {
            eprintln!(
                "<4>athanor-polkit-agent: {} of {} identities offered are not a unix-user with a uid, and are not offered",
                identities.len().saturating_sub(users.len()),
                identities.len()
            );
        }
        if users.is_empty() {
            eprintln!("<4>athanor-polkit-agent: a request with no unix-user identity, refused");
            return Err(Refusal::Failed);
        }
        let (reply, answer) = oneshot::channel();
        let request = Request {
            cookie: Cookie::new(cookie),
            action_id,
            message,
            icon_name,
            details,
            identities: users,
        };
        if !self.outbox.send(Report::Begin(Begin {
            request,
            reply: Reply(reply),
        })) {
            return Err(Refusal::Failed);
        }
        match answer.await {
            Ok(Answer::Completed) => Ok(()),
            Ok(Answer::Cancelled) => Err(Refusal::Cancelled),
            // A reply dropped unsent fails the request.
            Ok(Answer::Failed) | Err(_) => Err(Refusal::Failed),
        }
    }

    /// polkitd sends a cancel only for a request whose `BeginAuthentication` it sent earlier on
    /// the same connection, and the bus keeps that order. zbus hands each call to a task of its
    /// own, spawned in arrival order on this one-threaded runtime, and a `BeginAuthentication`
    /// reports its request before its first wait; that a task spawned first runs first is how
    /// Tokio's current-thread scheduler behaves, not a promise it documents; `tests/bus.rs`
    /// sends fifty pairs back to back and checks it. The main loop therefore takes a cancel for a
    /// cookie its queue does not hold as one for a request that has already ended, and drops it.
    async fn cancel_authentication(
        &self,
        cookie: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Refusal> {
        self.check(&header)?;
        if self.outbox.send(Report::Cancel(Cookie::new(cookie))) {
            Ok(())
        } else {
            Err(Refusal::Failed)
        }
    }
}

/// The uids of the `unix-user` identities among `identities`. Any other identity, or one whose
/// `uid` is not polkit's `uint32` (polkitd itself refuses another type), is not offered: the
/// agent authenticates a user, whose name is the helper's first line.
fn unix_users(identities: &[PolkitSubject]) -> Vec<u32> {
    identities
        .iter()
        .filter(|identity| identity.kind == "unix-user")
        .filter_map(|identity| identity.details.get("uid"))
        .filter_map(|uid| u32::try_from(uid).ok())
        .collect()
}

/// The errors the agent's methods answer with, under the names polkitd reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    AccessDenied,
    Failed,
    Cancelled,
}

impl Refusal {
    fn text(&self) -> &'static str {
        match self {
            Refusal::AccessDenied => "only the registered polkitd may call the agent",
            Refusal::Failed => "the authentication failed",
            Refusal::Cancelled => "the user dismissed the authentication",
        }
    }
}

impl zbus::DBusError for Refusal {
    fn name(&self) -> ErrorName<'_> {
        ErrorName::from_static_str_unchecked(match self {
            Refusal::AccessDenied => "org.freedesktop.DBus.Error.AccessDenied",
            Refusal::Failed => "org.freedesktop.PolicyKit1.Error.Failed",
            Refusal::Cancelled => "org.freedesktop.PolicyKit1.Error.Cancelled",
        })
    }

    fn description(&self) -> Option<&str> {
        Some(self.text())
    }

    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<Message> {
        Message::error(call, self.name()).build(&(self.text(),))
    }
}
