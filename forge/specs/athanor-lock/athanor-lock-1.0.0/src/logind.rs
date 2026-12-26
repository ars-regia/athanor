//! logind, the lock's only D-Bus (doc_lock_and_prompts.md, LP2, LP3, LP4). A thread of its own
//! runs a current-thread Tokio runtime, as `athanor-idle` runs its own, and builds both of its
//! connections inside that runtime's `block_on`, so zbus runs on Tokio and starts no runtime of
//! its own (plan decision M3: the thread starts after Landlock).
//!
//! The thread finds the session through `Display` of `/org/freedesktop/login1/user/self` and
//! checks that its `Type` is `wayland` and its `User` this process's uid (LP2), with
//! `athanor_unit::logind::our_session`, the lookup the polkit agent shares. It subscribes to
//! the session's `Lock` and `Unlock`, the Manager's `PrepareForSleep` and the bus's word of a
//! new owner of logind's name, then reads the session's `LockedHint` and the Manager's
//! `PreparingForSleep` and reports them as [`Report::Ready`], for `Machine::start`. From then
//! on it hands each signal to the main loop as an [`Event`] and serves the main loop's
//! [`Call`]s: `SetLockedHint`, the `sleep` inhibitor in `delay` mode of LP4, the three power
//! actions of LP6, and the trust state of LP6's seal.
//!
//! Each report is sent on a channel, then the main loop is woken by the `calloop::ping` of the
//! lock's event source. Neither channel carries any text. The thread ends on any error of the
//! lock's own calls, and a guard dropped as it ends sends `Fatal(LogindEnded)` whatever the
//! cause, so the process exits non-zero and the unit's restart brings the lock back (LP10). A
//! power action logind refuses and a seal that cannot be read end nothing: they are reported.
//!
//! The signals are read on one connection and every call but the watchdog's goes on another,
//! which subscribes to nothing: a reply awaited on a connection whose streams the same task
//! drains can stall behind them (issue #1035). The trust state is asked on a third, whose answer
//! may take as long as the update service's start, and is awaited beside the loop's work, never
//! before it.
//!
//! The status of LP6, the battery's level and how far the network reaches, is read on a
//! fourth, through `athanor-services`' read-only watchers, on this thread's runtime: no command
//! channel exists, and no text but the level and the state reaches the main loop. A watcher ends
//! only with its connection: the status then stops changing, and ends nothing else.
//!
//! The manager's watchdog is pinged from here (doc_session.md, SN6), by `athanor-unit`'s helper:
//! each `WATCHDOG=1` waits for an answer of the bus on the connection the signals arrive on, and
//! for a [`Report::Probe`] that this thread's loop sent and the main loop answered.

use std::future::{poll_fn, Future};
use std::io;
use std::pin::Pin;
use std::sync::mpsc::Sender;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use athanor_services::{battery, network};
use athanor_trust_state::{
    state_reply, Badge, STATE_METHOD, UPDATE_INTERFACE, UPDATE_NAME, UPDATE_PATH,
};
use athanor_unit::logind::{our_session, session, SessionProxy};
use athanor_unit::watchdog;
use calloop::ping::Ping;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch};
use zbus::export::futures_core::Stream;
use zbus::export::ordered_stream::{self, OrderedStreamExt};
use zbus::proxy::CacheProperties;
use zbus::{Connection, Message, OwnedFd};

use crate::state::{Action, Event, Fatal};

/// The system bus socket, fixed: `Builder::system()` would honour `DBUS_SYSTEM_BUS_ADDRESS`,
/// which a process of the user can set for a unit through the user manager's environment, as
/// `athanor-unit`'s `bus_caller` says.
pub const SYSTEM_BUS: &str = "unix:path=/run/dbus/system_bus_socket";

/// How long a call to logind may take, as `athanor-idle` bounds its own.
pub const ASK: Duration = Duration::from_secs(2);

/// How often `SetLockedHint` is asked before its refusal is fatal, and the wait in between: a
/// logind that has just taken its name may answer late (LP4).
pub const HINT_TRIES: u32 = 3;
const HINT_PAUSE: Duration = Duration::from_millis(250);

const LOGIND: &str = "org.freedesktop.login1";

/// logind's refusal of a delay inhibitor while a sleep or a shutdown is in progress.
const IN_PROGRESS: &str = "org.freedesktop.login1.OperationInProgress";

/// The inhibitor of LP4: what, who, why and mode.
pub const INHIBITOR: [&str; 4] = [
    "sleep",
    "athanor-lock",
    "Lock the screen before sleep",
    "delay",
];

/// How long the update service gets to answer `State`, as the bar and the greeter give it.
pub const ASK_SEAL: Duration = Duration::from_secs(5);

/// What the logind thread tells the main loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Report {
    /// The session is ours and the subscriptions hold; what logind says as read after them.
    Ready {
        /// The session's `LockedHint`.
        locked_hint: bool,
        /// The Manager's `PreparingForSleep`: the signal of a sleep in progress may have been
        /// sent before the subscriptions (LP4).
        preparing_for_sleep: bool,
    },
    /// logind gave the sleep inhibitor that `Call::TakeInhibitor` asked for: the lock now holds
    /// it (LP4), which its readiness waits for (doc_session.md, SN4).
    Inhibiting,
    /// logind refused the inhibitor because a sleep is in progress; `PrepareForSleep(false)`
    /// ends it, and the lock then asks again (LP4).
    InhibitorRefused,
    /// A signal of logind, or the end of the thread.
    Event(Event),
    /// logind refused the power action, or did not answer it (LP6).
    PowerRefused(Power),
    /// The badge the trust state backs (LP6, amended 2026-11-28).
    Seal(Badge),
    /// The battery and the network, at each change (LP6).
    Status(Status),
    /// Whether the main loop turns: it answers with [`Call::Alive`] of the same number, which
    /// the next `WATCHDOG=1` waits for (doc_session.md, SN6).
    Probe(u32),
}

/// What the lock shows of the battery and the network: the level and how far the network
/// reaches, each `None` while its service has not answered or is absent, and then hidden (LP6).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// The battery's level, in whole percent; `None` without a present battery.
    pub battery: Option<u8>,
    /// How far NetworkManager says the machine reaches.
    pub network: Option<network::Reach>,
}

/// The power actions of the lock screen, each logind's under its default polkit action for an
/// active local session (LP6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    /// Suspend the machine.
    Suspend,
    /// Restart the machine.
    Restart,
    /// Power the machine off.
    PowerOff,
}

/// What the main loop asks of logind: the machine's actions that need it, a power action, and
/// the trust state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// Set the session's `LockedHint`.
    SetLockedHint(bool),
    /// Take the sleep inhibitor.
    TakeInhibitor,
    /// Release the sleep inhibitor.
    ReleaseInhibitor,
    /// Ask logind for a power action.
    Power(Power),
    /// Ask the update service for the trust state.
    AskSeal,
    /// The answer to [`Report::Probe`] of the same number.
    Alive(u32),
}

impl Call {
    /// The call that `action` asks for, if it is one of logind's.
    pub fn of(action: Action) -> Option<Call> {
        match action {
            Action::SetLockedHint(hint) => Some(Call::SetLockedHint(hint)),
            Action::TakeInhibitor => Some(Call::TakeInhibitor),
            Action::ReleaseInhibitor => Some(Call::ReleaseInhibitor),
            _ => None,
        }
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<OwnedFd>;
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    #[zbus(name = "Reboot")]
    fn restart(&self, interactive: bool) -> zbus::Result<()>;
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn preparing_for_sleep(&self) -> zbus::Result<bool>;
}

/// Starts the logind thread on the bus at `address`, [`SYSTEM_BUS`] outside the tests. Every
/// report goes on `reports`, followed by `ping`. The main loop's calls go on the sender
/// returned; dropping it ends the thread.
pub fn spawn(
    address: &str,
    reports: Sender<Report>,
    ping: Ping,
) -> io::Result<UnboundedSender<Call>> {
    let (calls, called) = unbounded_channel();
    let address = address.to_owned();
    std::thread::Builder::new()
        .name("logind".into())
        .spawn(move || {
            let main = Main { reports, ping };
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    return eprintln!("<3>athanor-lock: cannot start logind's runtime: {error}")
                }
            };
            match runtime.block_on(run(&address, &main, called, runtime.handle())) {
                Ok(Some(fatal)) => {
                    main.send(Report::Event(Event::Fatal(fatal)));
                }
                Ok(None) => {}
                Err(error) => eprintln!("<3>athanor-lock: logind: {error}"),
            }
        })?;
    Ok(calls)
}

/// The main loop's side of the channel; dropped as the thread ends, it sends the fatal event.
struct Main {
    reports: Sender<Report>,
    ping: Ping,
}

impl Main {
    /// False once the main loop has gone.
    fn send(&self, report: Report) -> bool {
        let sent = self.reports.send(report).is_ok();
        self.ping.ping();
        sent
    }
}

impl Drop for Main {
    fn drop(&mut self) {
        // The main loop may have gone first, when nothing is left to tell.
        self.send(Report::Event(Event::Fatal(Fatal::LogindEnded)));
    }
}

/// The thread's work. `Some` is a fatal event of its own to send before the guard's; `None` is
/// the main loop gone.
async fn run(
    address: &str,
    main: &Main,
    mut called: UnboundedReceiver<Call>,
    handle: &Handle,
) -> zbus::Result<Option<Fatal>> {
    let Some(query) =
        connect(zbus::connection::Builder::address(address).method_timeout(ASK)).await
    else {
        return Ok(Some(Fatal::BusLost));
    };
    let Some(watch) = connect(zbus::connection::Builder::address(address)).await else {
        return Ok(Some(Fatal::BusLost));
    };
    // Without it the seal backs nothing; the lock itself does not need it.
    let trust = connect(zbus::connection::Builder::address(address)).await;
    // Without it the status hides; the lock itself does not need it.
    let mut status = connect(zbus::connection::Builder::address(address))
        .await
        .map(|connection| {
            (
                battery::level(handle, connection.clone()),
                network::connected(handle, connection),
            )
        });

    let path = match our_session(&query).await? {
        Ok(path) => path,
        Err(refused) => {
            eprintln!("<3>athanor-lock: {refused}");
            return Ok(Some(Fatal::NotOurSession));
        }
    };
    let manager = ManagerProxy::builder(&watch)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let watched = session(&watch, path.clone()).await?;
    let bus = zbus::fdo::DBusProxy::new(&watch).await?;
    // One stream in the order logind sent them: the machine's rules depend on it (a `Lock`
    // after an `Unlock` cancels it), and streams polled side by side can swap two.
    let mut signals = ordered_stream::join(
        ordered_stream::join(
            watched.inner().receive_signal("Lock").await?,
            watched.inner().receive_signal("Unlock").await?,
        ),
        ordered_stream::join(
            manager.inner().receive_signal("PrepareForSleep").await?,
            bus.inner()
                .receive_signal_with_args("NameOwnerChanged", &[(0, LOGIND)])
                .await?,
        ),
    )
    .into_stream();

    let session = session(&query, path).await?;
    let manager = ManagerProxy::builder(&query)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    if !main.send(Report::Ready {
        locked_hint: session.locked_hint().await?,
        preparing_for_sleep: manager.preparing_for_sleep().await?,
    }) {
        return Ok(None);
    }

    // Held for its descriptor: closing it releases the inhibitor.
    let mut inhibitor: Option<OwnedFd> = None;
    // The trust state asked last, until it answers; a later ask replaces it.
    let mut seal: Option<Pin<Box<dyn Future<Output = Badge> + '_>>> = None;
    // SN6: the watchdog's task asks this loop, which asks the main loop. Without a watchdog the
    // helper drops `ask`, and the branch below is off.
    let (ask, mut asked) = unbounded_channel::<oneshot::Sender<()>>();
    watchdog::spawn_with(&watch, move || {
        let (alive, answered) = oneshot::channel();
        // A loop that has ended drops `alive`, which `answered` reports.
        drop(ask.send(alive));
        answered
    });
    // The question the main loop has not answered yet, and its number.
    let mut unanswered: Option<oneshot::Sender<()>> = None;
    let mut probe = 0u32;
    loop {
        let event = tokio::select! {
            Some(alive) = asked.recv() => {
                if unanswered.replace(alive).is_some() {
                    eprintln!("<4>athanor-lock: the main loop did not answer in time: no WATCHDOG=1");
                }
                probe = probe.wrapping_add(1);
                if !main.send(Report::Probe(probe)) {
                    return Ok(None);
                }
                continue;
            }
            signal = next(&mut signals) => match signal {
                Some(message) => match event(&message)? {
                    Some(event) => Some(event),
                    None => continue,
                },
                None => None,
            },
            shown = status_changed(&mut status) => {
                if !main.send(Report::Status(shown)) {
                    return Ok(None);
                }
                continue;
            }
            badge = answer(&mut seal) => {
                seal = None;
                if !main.send(Report::Seal(badge)) {
                    return Ok(None);
                }
                continue;
            }
            call = called.recv() => {
                match call {
                    Some(Call::SetLockedHint(hint)) => set_hint(&session, hint).await?,
                    Some(Call::TakeInhibitor) => {
                        let [what, who, why, mode] = INHIBITOR;
                        let report = match manager.inhibit(what, who, why, mode).await {
                            Ok(held) => {
                                inhibitor.replace(held);
                                Report::Inhibiting
                            }
                            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == IN_PROGRESS => {
                                eprintln!("<5>athanor-lock: a sleep is in progress: the inhibitor is taken after it");
                                Report::InhibitorRefused
                            }
                            Err(error) => return Err(error),
                        };
                        if !main.send(report) {
                            return Ok(None);
                        }
                    }
                    Some(Call::ReleaseInhibitor) => drop(inhibitor.take()),
                    Some(Call::Power(power)) => {
                        if let Err(error) = act(&manager, power).await {
                            eprintln!("<4>athanor-lock: logind refused {power:?}: {error}");
                            if !main.send(Report::PowerRefused(power)) {
                                return Ok(None);
                            }
                        }
                    }
                    Some(Call::AskSeal) => seal = Some(Box::pin(ask_seal(trust.as_ref()))),
                    // An answer to an older question proves nothing about now.
                    Some(Call::Alive(number)) if number == probe => {
                        if let Some(alive) = unanswered.take() {
                            if alive.send(()).is_err() {
                                eprintln!("<4>athanor-lock: the main loop answered late: no WATCHDOG=1");
                            }
                        }
                    }
                    Some(Call::Alive(_)) => {}
                    None => return Ok(None),
                }
                continue;
            }
        };
        // A signal stream ends only with its connection.
        let Some(event) = event else {
            return Ok(Some(Fatal::BusLost));
        };
        if !main.send(Report::Event(event)) {
            return Ok(None);
        }
    }
}

/// The battery's and the network's watchers.
type Watched = (
    watch::Receiver<Option<u8>>,
    watch::Receiver<Option<network::Reach>>,
);

/// The status at the next change of either watcher; never, without them or once one ended.
async fn status_changed(watched: &mut Option<Watched>) -> Status {
    let ended = match watched {
        Some((battery, network)) => tokio::select! {
            changed = battery.changed() => changed.is_err(),
            changed = network.changed() => changed.is_err(),
        },
        None => return std::future::pending().await,
    };
    // A watcher ends only with its connection, which the logind connection's loss reports as
    // fatal: nothing more is shown.
    if ended {
        *watched = None;
        return std::future::pending().await;
    }
    watched
        .as_mut()
        .map(|(battery, network)| Status {
            battery: *battery.borrow_and_update(),
            network: *network.borrow_and_update(),
        })
        .unwrap_or_default()
}

/// A connection to the bus, or `None`, logged, when the bus cannot be reached.
async fn connect(builder: zbus::connection::Builder<'static>) -> Option<Connection> {
    match builder.build().await {
        Ok(connection) => Some(connection),
        Err(error) => {
            eprintln!("<3>athanor-lock: cannot connect to the system bus: {error}");
            None
        }
    }
}

/// The event of one of the four signals `run` subscribes to; none for logind's name given up,
/// which its next owner follows.
fn event(message: &Message) -> zbus::Result<Option<Event>> {
    let header = message.header();
    match header.member().map(|member| member.as_str()) {
        Some("Lock") => Ok(Some(Event::Lock)),
        Some("Unlock") => {
            eprintln!("<5>athanor-lock: logind's Unlock for the session");
            Ok(Some(Event::Unlock))
        }
        Some("PrepareForSleep") => {
            Ok(Some(Event::PrepareForSleep(message.body().deserialize()?)))
        }
        Some("NameOwnerChanged") => {
            let (_, _, owner): (String, String, String) = message.body().deserialize()?;
            Ok((!owner.is_empty()).then(|| {
                eprintln!("<5>athanor-lock: logind is back on the bus");
                Event::LogindRestarted
            }))
        }
        member => Err(zbus::Error::Failure(format!(
            "a signal not subscribed to: {member:?}"
        ))),
    }
}

/// Sets the session's `LockedHint`, [`HINT_TRIES`] times before a refusal is fatal: a lock that
/// ended here would come back without the hint that makes it lock again (LP10).
async fn set_hint(session: &SessionProxy<'_>, hint: bool) -> zbus::Result<()> {
    for _ in 1..HINT_TRIES {
        match session.set_locked_hint(hint).await {
            Ok(()) => return Ok(()),
            Err(error) => eprintln!("<4>athanor-lock: logind did not take the hint: {error}"),
        }
        tokio::time::sleep(HINT_PAUSE).await;
    }
    session.set_locked_hint(hint).await
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// `power` through logind, never interactive: the lock runs no polkit agent, and a session
/// whose policy asks for authentication is refused (LP6).
async fn act(manager: &ManagerProxy<'_>, power: Power) -> zbus::Result<()> {
    match power {
        Power::Suspend => manager.suspend(false).await,
        Power::Restart => manager.restart(false).await,
        Power::PowerOff => manager.power_off(false).await,
    }
}

/// The badge of the trust state asked last, once it answers; pending while none is asked.
async fn answer(seal: &mut Option<Pin<Box<dyn Future<Output = Badge> + '_>>>) -> Badge {
    match seal {
        Some(asked) => asked.await,
        None => std::future::pending().await,
    }
}

/// The trust state asked of the update service, which the call starts, and the badge it backs
/// (LP6, amended 2026-11-28), as the greeter decides it (`athanor-greeter-ui`'s `seal.rs`).
async fn ask_seal(trust: Option<&Connection>) -> Badge {
    let Some(connection) = trust else {
        return seal_badge(Err(None), None, now());
    };
    let asked = tokio::time::timeout(
        ASK_SEAL,
        connection.call_method(
            Some(UPDATE_NAME),
            UPDATE_PATH,
            Some(UPDATE_INTERFACE),
            STATE_METHOD,
            &(),
        ),
    )
    .await;
    let reply = match asked {
        Ok(reply) => reply,
        Err(_) => {
            eprintln!("<4>athanor-lock: the update service did not answer State in time");
            return seal_badge(Err(None), None, now());
        }
    };
    let (message, answer) = match &reply {
        // A body that is not one string is not a state: it parses as nothing.
        Ok(message) => (
            message,
            Ok(message.body().deserialize::<String>().unwrap_or_default()),
        ),
        Err(zbus::Error::MethodError(name, _, message)) => (message, Err(name.as_str())),
        Err(error) => {
            eprintln!("<4>athanor-lock: the update service did not answer State: {error}");
            return seal_badge(Err(None), None, now());
        }
    };
    let sender_uid = match message.header().sender() {
        Some(sender) => uid_of(connection, sender).await,
        None => None,
    };
    match &answer {
        Ok(json) => seal_badge(Ok(json), sender_uid, now()),
        Err(name) => seal_badge(Err(Some(name)), sender_uid, now()),
    }
}

/// The badge an answer backs: only a state root sent backs more than the exclamation mark.
pub fn seal_badge(answer: Result<&str, Option<&str>>, sender_uid: Option<u32>, now: i64) -> Badge {
    match state_reply(answer, sender_uid) {
        Ok(state) => athanor_trust_state::badge(&state, now),
        Err(error) => {
            eprintln!("<4>athanor-lock: the trust state backs nothing: {error:?}");
            Badge::Attention
        }
    }
}

/// The uid the bus daemon recorded for the connection that sent the reply: the bus sets the
/// sender, so this is who answered, not whoever owns the name by now.
async fn uid_of(connection: &Connection, sender: &zbus::names::UniqueName<'_>) -> Option<u32> {
    let uid = async {
        zbus::fdo::DBusProxy::new(connection)
            .await?
            .get_connection_unix_user(sender.clone().into())
            .await
    };
    match uid.await {
        Ok(uid) => Some(uid),
        Err(error) => {
            eprintln!("<4>athanor-lock: the bus did not say who answered State: {error}");
            None
        }
    }
}

/// The wall clock in seconds since the epoch, for the badge's freshness.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_765_000_000;

    #[test]
    fn no_answer_backs_nothing() {
        assert_eq!(seal_badge(Err(None), None, NOW), Badge::Attention);
    }

    /// A state that backs the check at `NOW`, as athanor-trust-state's tests write one.
    fn verified() -> String {
        use athanor_trust_state::{
            Deployment, ErrorCode, Policy, Reason, SecureBoot, State, UpdateState, SCHEMA,
        };
        let booted = Deployment {
            image: "registry.example/athanor-system:stable".into(),
            digest: format!("sha256:{}", "1".repeat(64)),
            version: "43.20260915.2".into(),
            build_time: NOW - 3 * 86_400,
        };
        let state = State {
            schema: SCHEMA,
            booted: booted.clone(),
            downloaded: None,
            previous: None,
            verified: Reason::Signature.into(),
            update: UpdateState::None,
            policy: Policy {
                path: "/etc/containers/policy.json".into(),
                sha256: "ab".repeat(32),
                shipped: true,
            },
            secure_boot: SecureBoot {
                secure_boot: Some(1),
                setup_mode: Some(0),
                mok_sb_state: None,
                lockdown: Some("integrity".into()),
            },
            newest_booted_build_time: booted.build_time,
            last_successful_check: Some(NOW - 3600),
            last_error: ErrorCode::None,
            last_error_host: None,
            automatic_security_updates: true,
            postpone: None,
        };
        serde_json::to_string(&state).expect("a state serialises")
    }

    #[test]
    fn a_verified_state_from_root_is_the_check() {
        assert_eq!(seal_badge(Ok(&verified()), Some(0), NOW), Badge::Check);
    }

    #[test]
    fn another_sender_backs_nothing() {
        let state = verified();
        assert_eq!(seal_badge(Ok(&state), Some(1000), NOW), Badge::Attention);
        assert_eq!(
            seal_badge(Ok(&state), None, NOW),
            Badge::Attention,
            "no uid named"
        );
    }

    #[test]
    fn an_error_or_a_reply_that_is_not_a_state_backs_nothing() {
        for name in [
            "os.athanor.Update1.Error.NoState",
            "os.athanor.Update1.Error.Untrusted",
            "org.freedesktop.DBus.Error.ServiceUnknown",
        ] {
            assert_eq!(
                seal_badge(Err(Some(name)), Some(0), NOW),
                Badge::Attention,
                "{name}"
            );
        }
        assert_eq!(seal_badge(Ok("{}"), Some(0), NOW), Badge::Attention);
        assert_eq!(seal_badge(Ok(""), Some(0), NOW), Badge::Attention);
    }
}
