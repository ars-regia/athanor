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
//! lock's own calls but the loss of the bus, and a guard dropped as it ends sends
//! `Fatal(LogindEnded)` whatever the cause, so the process exits non-zero and the unit's restart
//! brings the lock back (LP10). A power action logind refuses and a seal that cannot be read end
//! nothing: they are reported.
//!
//! The bus is lost when the connection of the calls or that of the signals closes. The thread
//! then reports `BusLost`, opens all its connections anew until logind answers, and reports
//! [`Report::Ready`] again; meanwhile it answers the main loop without logind, and runs nothing
//! late (LP10).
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
//! only with its connection: the status then hides, and ends nothing else.
//!
//! The manager's watchdog is pinged from here (doc_session.md, SN6), by `athanor-unit`'s helper:
//! each `WATCHDOG=1` waits for an answer of the bus on the connections of the calls and of the
//! signals or, while the bus is away, for the end of an attempt to reach it; and then for a
//! [`Report::Probe`] that this thread's loop sent and the main loop answered.

use std::fmt;
use std::future::{poll_fn, Future};
use std::io;
use std::pin::{pin, Pin};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use athanor_services::{battery, network};
use athanor_trust_state::{
    state_reply, Badge, STATE_METHOD, UPDATE_INTERFACE, UPDATE_NAME, UPDATE_PATH,
};
use athanor_unit::logind::{our_session, session, Refused, SessionProxy};
use athanor_unit::watchdog;
use calloop::ping::Ping;
use tokio::runtime::Handle;
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::sync::{oneshot, watch, Notify};
use tokio::time::timeout;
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

/// How often `SetLockedHint` and `Inhibit` are asked before a refusal is fatal, and the wait in
/// between: a logind that has just taken its name may answer late (LP4).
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
    /// The session is ours and the subscriptions hold; what logind says as read after them. Again
    /// at each return of the bus (LP10).
    Ready {
        /// The session's `LockedHint`.
        locked_hint: bool,
        /// The Manager's `PreparingForSleep`: the signal of a sleep in progress may have been
        /// sent before the subscriptions (LP4).
        preparing_for_sleep: bool,
    },
    /// logind gave the sleep inhibitor that `Call::TakeInhibitor` asked for: the lock now holds
    /// it (LP4), which its readiness waits for (doc_session.md, SN4). Or a sleep in progress
    /// refused a new one while the lock holds the one from before the bus went (LP10).
    Inhibiting,
    /// logind refused the inhibitor because a sleep is in progress, and the lock holds none;
    /// `PrepareForSleep(false)` ends it, and the lock then asks again (LP4).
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
    /// The answer to [`Call::AskBus`]: the bus is there. Its loss answers with
    /// `Event::BusLost` instead.
    BusHeld,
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
    /// Ask whether the bus is there, for an attempt that ended without a verdict (LP10).
    AskBus,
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
    // Until logind has answered once there is no lock to keep: whatever fails is fatal (LP10).
    let mut link = match timeout(ATTEMPT, open(address, handle)).await {
        Ok(Ok(link)) => link,
        Ok(Err(Unreached::Call(error))) => return Err(error),
        Ok(Err(refused @ Unreached::Session(_))) => {
            eprintln!("<3>athanor-lock: {refused}");
            return Ok(Some(Fatal::NotOurSession));
        }
        Ok(Err(refused @ Unreached::Bus(_))) => {
            eprintln!("<3>athanor-lock: {refused}");
            return Ok(Some(Fatal::BusLost));
        }
        Err(_) => {
            eprintln!("<3>athanor-lock: the system bus did not answer in time");
            return Ok(Some(Fatal::BusLost));
        }
    };

    // Held for its descriptor: closing it releases the inhibitor. It outlives the link, so that
    // the next one is taken before it closes (LP10).
    let mut inhibitor: Option<OwnedFd> = None;
    let (held, bus) = watch::channel(None);
    let ended = Arc::new(Notify::new());
    let mut probes = Probes::watched(bus, ended.clone());
    loop {
        held.send_replace(Some([link.query.clone(), link.watch.clone()]));
        if !main.send(Report::Ready {
            locked_hint: link.locked_hint,
            preparing_for_sleep: link.preparing_for_sleep,
        }) {
            return Ok(None);
        }
        let sealing = match serve(&mut link, main, &mut called, &mut inhibitor, &mut probes).await?
        {
            End::Lost { sealing } => sealing,
            End::MainGone => return Ok(None),
        };
        // An attempt that ended before this loss says nothing about now.
        tokio::select! {
            biased;
            () = ended.notified() => {}
            () = std::future::ready(()) => {}
        }
        held.send_replace(None);
        eprintln!("<4>athanor-lock: the system bus is away");
        // What logind sent before the loss comes before it, in order (LP10).
        if !drain(&mut link, main).await?
            || !main.send(Report::Event(Event::BusLost))
            || !main.send(Report::Status(Status::default()))
            || (sealing && !main.send(Report::Seal(Badge::Attention)))
        {
            return Ok(None);
        }
        link.close().await;
        let reopened = reopen(|| open(address, handle), || ended.notify_one());
        let Some(next) = away(reopened, main, &mut called, &mut inhibitor, &mut probes).await
        else {
            return Ok(None);
        };
        eprintln!("<5>athanor-lock: the system bus is back");
        link = next;
    }
}

/// The signals of logind and of the bus, in the order they were sent.
type Signals = Pin<Box<dyn Stream<Item = Message>>>;

/// What one attempt to reach logind opened, and logind's first answers (LP10).
struct Link {
    /// The lock's own calls. The bus is lost when this connection or `watch` closes.
    query: Connection,
    /// The signals.
    watch: Connection,
    /// Without it the seal backs nothing; the lock itself does not need it.
    trust: Option<Connection>,
    /// Without it the status hides; the lock itself does not need it.
    status: Option<Connection>,
    watched: Option<Watched>,
    signals: Signals,
    session: SessionProxy<'static>,
    manager: ManagerProxy<'static>,
    locked_hint: bool,
    preparing_for_sleep: bool,
}

impl Link {
    /// Closes what is left of the four: the tasks of the battery and of the network hold copies.
    async fn close(self) {
        let four = [Some(self.query), Some(self.watch), self.trust, self.status];
        for connection in four.into_iter().flatten() {
            match timeout(ASK, connection.close()).await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => eprintln!("<6>athanor-lock: closing a connection: {error}"),
                Err(_) => eprintln!("<4>athanor-lock: a connection did not close in time"),
            }
        }
    }
}

/// Why an attempt to reach logind failed.
enum Unreached {
    /// No connection to the bus.
    Bus(zbus::Error),
    /// The user's session is not this process's (LP2).
    Session(Refused),
    /// logind or the bus did not answer, or refused.
    Call(zbus::Error),
}

impl From<zbus::Error> for Unreached {
    fn from(error: zbus::Error) -> Self {
        Unreached::Call(error)
    }
}

impl fmt::Display for Unreached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unreached::Bus(error) => write!(f, "cannot connect to the system bus: {error}"),
            Unreached::Session(refused) => refused.fmt(f),
            Unreached::Call(error) => write!(f, "logind: {error}"),
        }
    }
}

/// One attempt to reach logind: the connections, the session, the subscriptions, and what logind
/// says as read after them.
async fn open(address: &str, handle: &Handle) -> Result<Link, Unreached> {
    let builder = || zbus::connection::Builder::address(address);
    let query = builder().method_timeout(ASK).build().await;
    let query = query.map_err(Unreached::Bus)?;
    let watch = builder().build().await.map_err(Unreached::Bus)?;
    let trust = connect(builder()).await;
    let status = connect(builder()).await;

    let path = our_session(&query).await?.map_err(Unreached::Session)?;
    let manager = manager_on(&watch).await?;
    let watched = session(&watch, path.clone()).await?;
    let bus = zbus::fdo::DBusProxy::new(&watch).await?;
    // One stream in the order logind sent them: the machine's rules depend on it (a `Lock`
    // after an `Unlock` cancels it), and streams polled side by side can swap two.
    let signals = ordered_stream::join(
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
    let manager = manager_on(&query).await?;
    Ok(Link {
        locked_hint: session.locked_hint().await?,
        preparing_for_sleep: manager.preparing_for_sleep().await?,
        signals: Box::pin(signals),
        // The last step: their tasks start with an attempt that succeeded.
        watched: status.clone().map(|connection| {
            (
                battery::level(handle, connection.clone()),
                network::connected(handle, connection),
            )
        }),
        query,
        watch,
        trust,
        status,
        session,
        manager,
    })
}

/// The Manager's proxy on `connection`, uncached: each read asks logind.
async fn manager_on(connection: &Connection) -> zbus::Result<ManagerProxy<'static>> {
    ManagerProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// How [`serve`] ended.
enum End {
    /// The bus went, `sealing` with the trust state asked and not answered.
    Lost { sealing: bool },
    /// Nobody is left to serve.
    MainGone,
}

/// Hands logind's signals to the main loop and serves its calls, until the bus goes.
async fn serve(
    link: &mut Link,
    main: &Main,
    called: &mut UnboundedReceiver<Call>,
    inhibitor: &mut Option<OwnedFd>,
    probes: &mut Probes,
) -> zbus::Result<End> {
    let trust = link.trust.as_ref();
    // The trust state asked last, until it answers; a later ask replaces it.
    let mut seal: Option<Pin<Box<dyn Future<Output = Badge> + '_>>> = None;
    loop {
        let report = tokio::select! {
            () = link.query.closed() => return Ok(End::Lost { sealing: seal.is_some() }),
            () = link.watch.closed() => return Ok(End::Lost { sealing: seal.is_some() }),
            Some(alive) = probes.asked.recv() => probes.ask(alive),
            signal = next(&mut link.signals) => match signal {
                Some(message) => match event(&message)? {
                    Some(event) => Report::Event(event),
                    None => continue,
                },
                // A signal stream ends only with its connection.
                None => return Ok(End::Lost { sealing: seal.is_some() }),
            },
            shown = status_changed(&mut link.watched) => Report::Status(shown),
            badge = answer(&mut seal) => {
                seal = None;
                Report::Seal(badge)
            }
            call = called.recv() => match call {
                Some(Call::SetLockedHint(hint)) => {
                    match set_hint(&link.query, &link.session, hint).await {
                        Ok(()) => continue,
                        Err(error) if lost(&link.query, &error).await => {
                            return Ok(End::Lost { sealing: seal.is_some() });
                        }
                        Err(error) => return Err(error),
                    }
                }
                Some(Call::TakeInhibitor) => {
                    match inhibit(&link.query, &link.manager).await {
                        Ok(held) => {
                            inhibitor.replace(held);
                            Report::Inhibiting
                        }
                        // The sleep waits for the one held: it goes once the lock shows (LP4).
                        Err(error) if in_progress(&error) && inhibitor.is_some() => {
                            Report::Inhibiting
                        }
                        Err(error) if in_progress(&error) => {
                            eprintln!("<5>athanor-lock: a sleep is in progress: the inhibitor is taken after it");
                            Report::InhibitorRefused
                        }
                        Err(error) if lost(&link.query, &error).await => {
                            return Ok(End::Lost { sealing: seal.is_some() });
                        }
                        Err(error) => return Err(error),
                    }
                }
                Some(Call::ReleaseInhibitor) => {
                    drop(inhibitor.take());
                    continue;
                }
                Some(Call::Power(power)) => match act(&link.manager, power).await {
                    Ok(()) => continue,
                    Err(error) => {
                        eprintln!("<4>athanor-lock: logind refused {power:?}: {error}");
                        Report::PowerRefused(power)
                    }
                },
                Some(Call::AskSeal) => {
                    seal = Some(Box::pin(ask_seal(trust)));
                    continue;
                }
                Some(Call::Alive(number)) => {
                    probes.answered(number);
                    continue;
                }
                Some(Call::AskBus) => {
                    let gone = match watchdog::roundtrip(link.query.clone()).await {
                        Ok(()) => link.query.is_closed(),
                        Err(error) => lost(&link.query, &error).await,
                    };
                    if gone || link.watch.is_closed() {
                        return Ok(End::Lost { sealing: seal.is_some() });
                    }
                    Report::BusHeld
                }
                None => return Ok(End::MainGone),
            },
        };
        if !main.send(report) {
            return Ok(End::MainGone);
        }
    }
}

/// Whether `error`, of a call on `connection`, is the loss of the bus and no refusal of logind
/// (LP10). A call can fail a moment before the connection counts as closed.
async fn lost(connection: &Connection, error: &zbus::Error) -> bool {
    match error {
        zbus::Error::InputOutput(error) if error.kind() != io::ErrorKind::TimedOut => {
            timeout(ASK, connection.closed()).await.is_ok()
        }
        _ => connection.is_closed(),
    }
}

/// Hands on the signals sent before the loss: up to the bus's answer to a call made now, or to
/// the end of a connection that closed. False once the main loop has gone.
async fn drain(link: &mut Link, main: &Main) -> zbus::Result<bool> {
    let watch = link.watch.clone();
    let mut answered = pin!(timeout(ASK, async {
        if watchdog::roundtrip(watch).await.is_err() {
            // What came before is still being read, and the stream then ends.
            std::future::pending::<()>().await;
        }
    }));
    loop {
        let message = tokio::select! {
            biased;
            signal = next(&mut link.signals) => match signal {
                Some(message) => message,
                None => return Ok(true),
            },
            _ = &mut answered => return Ok(true),
        };
        if let Some(event) = event(&message)? {
            if !main.send(Report::Event(event)) {
                return Ok(false);
            }
        }
    }
}

/// Waits for `reopened` and answers the main loop without the bus: what needs logind is refused
/// or left to the return, and nothing is run late (LP10). `None` once the main loop has gone.
async fn away(
    reopened: impl Future<Output = Link>,
    main: &Main,
    called: &mut UnboundedReceiver<Call>,
    inhibitor: &mut Option<OwnedFd>,
    probes: &mut Probes,
) -> Option<Link> {
    let mut reopened = pin!(reopened);
    let mut link = None;
    loop {
        let call = match &link {
            None => tokio::select! {
                opened = &mut reopened => {
                    link = Some(opened);
                    continue;
                }
                Some(alive) = probes.asked.recv() => {
                    if !main.send(probes.ask(alive)) {
                        return None;
                    }
                    continue;
                }
                call = called.recv() => call?,
            },
            // What was asked before the return is still answered as without the bus.
            Some(_) => match called.try_recv() {
                Ok(call) => call,
                Err(TryRecvError::Empty) => return link,
                Err(TryRecvError::Disconnected) => return None,
            },
        };
        let report = match call {
            Call::Power(power) => {
                eprintln!("<4>athanor-lock: {power:?} is refused without the system bus");
                Report::PowerRefused(power)
            }
            Call::AskSeal => Report::Seal(Badge::Attention),
            Call::Alive(number) => {
                probes.answered(number);
                continue;
            }
            Call::ReleaseInhibitor => {
                drop(inhibitor.take());
                continue;
            }
            // The return asks for both again, and the loss has already answered the question.
            Call::SetLockedHint(_) | Call::TakeInhibitor | Call::AskBus => continue,
        };
        if !main.send(report) {
            return None;
        }
    }
}

/// The questions behind each `WATCHDOG=1` that the main loop answers (doc_session.md, SN6).
struct Probes {
    /// The watchdog's. Without a watchdog the helper drops the other end, and nothing is asked.
    asked: UnboundedReceiver<oneshot::Sender<()>>,
    /// The question the main loop has not answered yet, and its number.
    unanswered: Option<oneshot::Sender<()>>,
    number: u32,
}

impl Probes {
    /// Starts the watchdog. Each ping needs an answer of the bus on both connections of `bus`
    /// or, while there are none, the end of an attempt to reach it, which `ended` tells; and
    /// then an answer of the main loop (SN6, LP10).
    fn watched(bus: watch::Receiver<Option<[Connection; 2]>>, ended: Arc<Notify>) -> Probes {
        let (ask, asked) = unbounded_channel::<oneshot::Sender<()>>();
        watchdog::spawn_check(move || {
            let (mut bus, ended, ask) = (bus.clone(), ended.clone(), ask.clone());
            async move {
                let open = async {
                    let open = bus.wait_for(Option::is_some).await;
                    open.map(|open| open.clone())
                };
                let open = tokio::select! {
                    // An end from before the return says nothing about the bus.
                    biased;
                    open = open => open.map_err(|_| "the logind thread has ended".to_owned())?,
                    () = ended.notified() => None,
                };
                for connection in open.into_iter().flatten() {
                    let answered = watchdog::roundtrip(connection).await;
                    answered.map_err(|error| format!("the bus: {error}"))?;
                }
                let (alive, answered) = oneshot::channel();
                // A loop that has ended drops `alive`, which `answered` reports.
                drop(ask.send(alive));
                answered
                    .await
                    .map_err(|error| format!("the main loop: {error}"))
            }
        });
        Probes {
            asked,
            unanswered: None,
            number: 0,
        }
    }

    /// The question to the main loop, for the watchdog's `alive`.
    fn ask(&mut self, alive: oneshot::Sender<()>) -> Report {
        if self.unanswered.replace(alive).is_some() {
            eprintln!("<4>athanor-lock: the main loop did not answer in time: no WATCHDOG=1");
        }
        self.number = self.number.wrapping_add(1);
        Report::Probe(self.number)
    }

    /// The main loop's answer to question `number`; one to an older question proves nothing
    /// about now.
    fn answered(&mut self, number: u32) {
        if number != self.number {
            return;
        }
        if let Some(alive) = self.unanswered.take() {
            if alive.send(()).is_err() {
                eprintln!("<4>athanor-lock: the main loop answered late: no WATCHDOG=1");
            }
        }
    }
}

/// The battery's and the network's watchers.
type Watched = (
    watch::Receiver<Option<u8>>,
    watch::Receiver<Option<network::Reach>>,
);

/// The status at the next change of either watcher, and once more, hidden, when one ends; never
/// without them.
async fn status_changed(watched: &mut Option<Watched>) -> Status {
    let ended = match watched {
        Some((battery, network)) => tokio::select! {
            changed = battery.changed() => changed.is_err(),
            changed = network.changed() => changed.is_err(),
        },
        None => return std::future::pending().await,
    };
    // A watcher ends only with its connection: what it said last is no longer known (LP10).
    if ended {
        *watched = None;
    }
    watched
        .as_mut()
        .map(|(battery, network)| Status {
            battery: *battery.borrow_and_update(),
            network: *network.borrow_and_update(),
        })
        .unwrap_or_default()
}

/// The wait before the second attempt to reach logind again, which doubles up to the longest.
const RETRY: Duration = Duration::from_millis(100);
const RETRY_LONGEST: Duration = Duration::from_secs(5);

/// How long one attempt may take in all (LP10).
const ATTEMPT: Duration = Duration::from_secs(10);

/// What the first attempt that succeeds gives; `ended` hears the end of each one, successful or
/// not (LP10).
async fn reopen<T, E, F>(mut attempt: impl FnMut() -> F, ended: impl Fn()) -> T
where
    F: Future<Output = Result<T, E>>,
    E: fmt::Display,
{
    let mut wait = RETRY;
    let mut logged = String::new();
    loop {
        let tried = timeout(ATTEMPT, attempt()).await;
        ended();
        let failed = match tried {
            Ok(Ok(opened)) => return opened,
            Ok(Err(error)) => error.to_string(),
            Err(_) => "no answer in time".to_owned(),
        };
        // One line for a reason that lasts.
        if failed != logged {
            eprintln!("<4>athanor-lock: an attempt to reach logind failed: {failed}");
            logged = failed;
        }
        tokio::time::sleep(wait).await;
        wait = wait.saturating_mul(2).min(RETRY_LONGEST);
    }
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
        Some("PrepareForSleep") => Ok(Some(Event::PrepareForSleep(message.body().deserialize()?))),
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
/// Without the bus there is nobody to ask again.
async fn set_hint(query: &Connection, session: &SessionProxy<'_>, hint: bool) -> zbus::Result<()> {
    for _ in 1..HINT_TRIES {
        match session.set_locked_hint(hint).await {
            Ok(()) => return Ok(()),
            Err(error) if lost(query, &error).await => return Err(error),
            Err(error) => eprintln!("<4>athanor-lock: logind did not take the hint: {error}"),
        }
        tokio::time::sleep(HINT_PAUSE).await;
    }
    session.set_locked_hint(hint).await
}

/// Takes the inhibitor, asked as often as the hint. A sleep in progress is an answer, not asked
/// again. zbus drops an answer that comes too late, which closes the inhibitor it brings.
async fn inhibit(query: &Connection, manager: &ManagerProxy<'_>) -> zbus::Result<OwnedFd> {
    let [what, who, why, mode] = INHIBITOR;
    for _ in 1..HINT_TRIES {
        match manager.inhibit(what, who, why, mode).await {
            Ok(held) => return Ok(held),
            Err(error) if in_progress(&error) || lost(query, &error).await => return Err(error),
            Err(error) => eprintln!("<4>athanor-lock: logind gave no inhibitor: {error}"),
        }
        tokio::time::sleep(HINT_PAUSE).await;
    }
    manager.inhibit(what, who, why, mode).await
}

fn in_progress(error: &zbus::Error) -> bool {
    matches!(error, zbus::Error::MethodError(name, ..) if name.as_str() == IN_PROGRESS)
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
    use std::cell::{Cell, RefCell};

    use super::*;

    const NOW: i64 = 1_765_000_000;

    /// When each attempt started and ended, from the first one's start, while each takes `lasting`
    /// and fails, for `within`.
    async fn attempts(lasting: Duration, within: Duration) -> (Vec<Duration>, Vec<Duration>) {
        let start = tokio::time::Instant::now();
        let (started, ended) = (RefCell::new(Vec::new()), RefCell::new(Vec::new()));
        let tried = reopen(
            || {
                started.borrow_mut().push(start.elapsed());
                async move {
                    tokio::time::sleep(lasting).await;
                    Err::<(), _>("refused")
                }
            },
            || ended.borrow_mut().push(start.elapsed()),
        );
        assert!(tokio::time::timeout(within, tried).await.is_err());
        (started.into_inner(), ended.into_inner())
    }

    /// LP10: at once, then after a wait that doubles from 100 ms to 5 s.
    #[tokio::test(start_paused = true)]
    async fn the_attempts_come_at_once_and_then_ever_later_up_to_five_seconds() {
        let (started, ended) = attempts(Duration::ZERO, Duration::from_secs(20)).await;
        let expected: Vec<Duration> = [0, 100, 300, 700, 1500, 3100, 6300, 11300, 16300]
            .map(Duration::from_millis)
            .into();
        assert_eq!(started, expected);
        assert_eq!(ended, expected);
    }

    /// LP10: an attempt that hangs is given up after 10 s, so with the longest wait one ends every
    /// 15 s, within the 20 s between two pings.
    #[tokio::test(start_paused = true)]
    async fn an_attempt_that_hangs_is_given_up_and_the_next_one_comes() {
        let (started, ended) = attempts(Duration::MAX, Duration::from_secs(300)).await;
        assert!(started.len() > 15, "{started:?}");
        for (started, ended) in started.iter().zip(&ended) {
            assert_eq!(*ended - *started, Duration::from_secs(10));
        }
        for pair in ended.windows(2) {
            assert!(pair[1] - pair[0] <= Duration::from_secs(15), "{pair:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_attempt_that_succeeds_is_the_last() {
        let (tried, ended) = (Cell::new(0), Cell::new(0));
        let opened = tokio::time::timeout(
            Duration::from_secs(60),
            reopen(
                || {
                    tried.set(tried.get() + 1);
                    let number = tried.get();
                    async move {
                        if number < 4 {
                            return Err("refused");
                        }
                        Ok(number)
                    }
                },
                || ended.set(ended.get() + 1),
            ),
        )
        .await;
        assert_eq!(opened, Ok(4));
        assert_eq!((tried.get(), ended.get()), (4, 4));
    }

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
