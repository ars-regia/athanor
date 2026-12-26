//! The bus thread against a private `dbus-daemon`, a fake logind and a fake polkitd (the plan of
//! LP18 step 5, P4): the registration and what it carries, readiness only after it, calls in
//! flight, each answer under the name polkitd reads, the sender check (T4), the exit on a change
//! of polkitd or the end of any connection, and the session's `LockedHint`; and against a fake
//! NetworkManager, the secret agent of LP12: its registration, the sender check and what each
//! request answers.

use std::collections::HashMap;
use std::future::poll_fn;
use std::io::{self, BufRead, BufReader};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{env, fs, process};

use athanor_bus_api::polkit::PolkitSubject;
use athanor_polkit_agent::bus::{
    Answer, Begin, Bus, Fatal, Report, MAX_BEGIN_BODY, OBJECT_PATH, POLKITD,
};
use athanor_polkit_agent::network::{
    Answer as NetworkAnswer, Network, Security, AGENT_ID, AGENT_PATH as SECRET_AGENT_PATH, NM,
};
use tokio::runtime::Runtime;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use zbus::export::futures_core::Stream;
use zbus::message::Header;
use zbus::{Connection, DBusError, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant};
use zeroize::Zeroizing;

const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AGENT: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
const LOCALE: &str = "it_IT.UTF-8";
/// How long a report that must come may take.
const WAIT: Duration = Duration::from_secs(10);

const CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
const FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";
const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// A private `dbus-daemon`, stopped and its directory removed on drop.
struct TestBus {
    daemon: Child,
    address: String,
    dir: PathBuf,
}

impl TestBus {
    fn start() -> TestBus {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = env::temp_dir().join(format!(
            "athanor-polkit-agent-bus-{}-{}",
            process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        // A configuration of its own: `--session` reads the host's, which on a system running
        // dbus-broker has no <listen> element.
        let config = Self::configure(&dir, "");
        let mut daemon = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--print-address"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon on PATH");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().expect("stdout"))
            .read_line(&mut address)
            .expect("address");
        TestBus {
            daemon,
            address: address.trim().to_owned(),
            dir,
        }
    }

    /// Writes the daemon's configuration, with `rule` last in its policy, and returns its path.
    fn configure(dir: &Path, rule: &str) -> PathBuf {
        let config = dir.join("bus.conf");
        fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/>{rule}</policy></busconfig>",
                dir.join("bus").display()
            ),
        )
        .expect("bus.conf");
        config
    }

    fn kill(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

impl Drop for TestBus {
    fn drop(&mut self) {
        self.kill();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A socket in front of the private bus: it forwards every connection byte for byte, in the order
/// they were made, and cuts one when told. The daemon and the other connections stay up.
struct Relay {
    address: String,
    clients: Arc<Mutex<Vec<UnixStream>>>,
}

impl Relay {
    fn start(bus: &TestBus) -> Relay {
        let path = bus.dir.join("relay");
        let listener = UnixListener::bind(&path).expect("the relay's socket");
        let upstream = bus.dir.join("bus");
        let clients = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::clone(&clients);
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let client = client.expect("a connection to the relay");
                let bus = UnixStream::connect(&upstream).expect("the private bus");
                let copy = |stream: &UnixStream| stream.try_clone().expect("a descriptor");
                accepted.lock().expect("clients").push(copy(&client));
                Self::forward(copy(&client), copy(&bus));
                Self::forward(bus, client);
            }
        });
        Relay {
            address: format!("unix:path={}", path.display()),
            clients,
        }
    }

    /// Forwards until either side ends, then ends the other.
    fn forward(mut from: UnixStream, mut to: UnixStream) {
        std::thread::spawn(move || {
            // An end or an error of either side both end the pair.
            let _ = io::copy(&mut from, &mut to);
            let _ = to.shutdown(Shutdown::Both);
        });
    }

    fn connections(&self) -> usize {
        self.clients.lock().expect("clients").len()
    }

    /// Cuts the connection made `n`th, counted from 0.
    fn cut(&self, n: usize) {
        self.clients.lock().expect("clients")[n]
            .shutdown(Shutdown::Both)
            .expect("cut");
    }
}

struct FakeUser;

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl FakeUser {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        (
            "c1".to_owned(),
            OwnedObjectPath::try_from(SESSION_PATH).expect("path"),
        )
    }
}

/// The session `c1`, a Wayland session of the test's uid; `locked` `None` has no `LockedHint`.
struct FakeSession {
    uid: u32,
    locked: Option<bool>,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl FakeSession {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        "wayland".to_owned()
    }

    #[zbus(property)]
    fn user(&self) -> (u32, OwnedObjectPath) {
        (
            self.uid,
            OwnedObjectPath::try_from("/org/freedesktop/login1/user/_1").expect("path"),
        )
    }

    #[zbus(property)]
    fn id(&self) -> String {
        "c1".to_owned()
    }

    #[zbus(property)]
    fn locked_hint(&self) -> zbus::fdo::Result<bool> {
        self.locked
            .ok_or_else(|| zbus::fdo::Error::UnknownProperty("no LockedHint".into()))
    }
}

/// A call the fake polkitd received.
#[derive(Debug, PartialEq)]
struct Seen {
    method: &'static str,
    /// The caller's unique name: the agent's, which polkitd calls back.
    agent: String,
    kind: String,
    session_id: Option<String>,
    object_path: String,
    /// The registration's locale and options; empty for an unregistration.
    locale: String,
    options: Vec<String>,
    fallback: Option<bool>,
}

impl Seen {
    fn new(
        method: &'static str,
        header: &Header<'_>,
        subject: &PolkitSubject,
        path: String,
    ) -> Seen {
        Seen {
            method,
            agent: header.sender().map(|s| s.to_string()).unwrap_or_default(),
            kind: subject.kind.clone(),
            session_id: subject
                .details
                .get("session-id")
                .and_then(|v| <&str>::try_from(v).ok())
                .map(str::to_owned),
            object_path: path,
            locale: String::new(),
            options: Vec::new(),
            fallback: None,
        }
    }
}

struct FakeAuthority {
    seen: Sender<Seen>,
    refuse: bool,
    /// When set, the reply to the registration waits for a permit.
    hold: Option<Arc<Notify>>,
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
impl FakeAuthority {
    async fn register_authentication_agent_with_options(
        &self,
        subject: PolkitSubject,
        locale: String,
        object_path: String,
        options: HashMap<String, OwnedVariant>,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let mut seen = Seen::new("register", &header, &subject, object_path);
        seen.locale = locale;
        seen.options = options.keys().cloned().collect();
        seen.fallback = options.get("fallback").and_then(|v| bool::try_from(v).ok());
        self.seen.send(seen).expect("the test listens");
        if let Some(hold) = &self.hold {
            hold.notified().await;
        }
        if self.refuse {
            return Err(zbus::fdo::Error::AccessDenied("refused by the test".into()));
        }
        Ok(())
    }

    async fn unregister_authentication_agent(
        &self,
        subject: PolkitSubject,
        object_path: String,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let seen = Seen::new("unregister", &header, &subject, object_path);
        self.seen.send(seen).expect("the test listens");
        Ok(())
    }
}

/// A private bus with a fake logind and a fake polkitd, and the agent's bus thread on it.
struct World {
    agent: Option<Bus>,
    reports: Receiver<Report>,
    seen: Receiver<Seen>,
    logind: Connection,
    polkitd: Connection,
    /// Releases the fake polkitd's reply to a held registration.
    release: Arc<Notify>,
    runtime: Runtime,
    bus: TestBus,
}

impl World {
    /// `locked` is the session's `LockedHint`, `None` for none; `refuse` makes polkitd refuse
    /// the registration; `named` gives polkitd its name before the agent starts.
    fn start(locked: Option<bool>, refuse: bool, named: bool) -> World {
        World::start_held(locked, refuse, named, false)
    }

    /// As `start`; with `hold`, polkitd answers the registration only once `release` is
    /// notified.
    fn start_held(locked: Option<bool>, refuse: bool, named: bool, hold: bool) -> World {
        World::start_at(locked, refuse, named, hold, |bus| bus.address.clone())
    }

    /// An unlocked session and a named polkitd, with the agent alone behind a relay.
    fn start_relayed() -> (World, Relay) {
        let mut relay = None;
        let world = World::start_at(Some(false), false, true, false, |bus| {
            relay.insert(Relay::start(bus)).address.clone()
        });
        (world, relay.expect("the relay"))
    }

    /// As `start_held`, with the agent on the bus's address that `address` gives.
    fn start_at(
        locked: Option<bool>,
        refuse: bool,
        named: bool,
        hold: bool,
        address: impl FnOnce(&TestBus) -> String,
    ) -> World {
        let release = Arc::new(Notify::new());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("runtime");
        let bus = TestBus::start();
        let (seen_tx, seen) = channel();
        let (logind, polkitd) = runtime.block_on(async {
            let logind = Self::connect(&bus).await;
            let server = logind.object_server();
            server
                .at("/org/freedesktop/login1/user/self", FakeUser)
                .await
                .expect("user");
            let uid = nix::unistd::getuid().as_raw();
            server
                .at(SESSION_PATH, FakeSession { uid, locked })
                .await
                .expect("session");
            logind
                .request_name("org.freedesktop.login1")
                .await
                .expect("logind's name");
            let polkitd = Self::connect(&bus).await;
            polkitd
                .object_server()
                .at(
                    AUTHORITY_PATH,
                    FakeAuthority {
                        seen: seen_tx,
                        refuse,
                        hold: hold.then(|| Arc::clone(&release)),
                    },
                )
                .await
                .expect("authority");
            if named {
                polkitd.request_name(POLKITD).await.expect("polkitd's name");
            }
            (logind, polkitd)
        });
        let (reports_tx, reports) = channel();
        let agent = Bus::spawn(&address(&bus), LOCALE, reports_tx, || {}).expect("bus thread");
        World {
            agent: Some(agent),
            reports,
            seen,
            logind,
            polkitd,
            release,
            runtime,
            bus,
        }
    }

    async fn connect(bus: &TestBus) -> Connection {
        zbus::connection::Builder::address(bus.address.as_str())
            .build()
            .await
            .expect("connection")
    }

    fn next(&self) -> Report {
        self.reports.recv_timeout(WAIT).expect("a report")
    }

    /// polkitd cancels a cookie no request holds, and that cancel is the next report: nothing
    /// that came before it reached the main loop. A positive signal in place of a wait for a
    /// report that does not come.
    fn probe(&self, agent: &str) {
        assert_eq!(self.cancel(&self.polkitd, agent, "probe"), Ok(()));
        match self.next() {
            Report::Cancel(cookie) => assert_eq!(cookie.as_str(), "probe"),
            other => panic!("unexpected report: {other:?}"),
        }
    }

    /// logind's `LockedHint` turns `locked`, and that is the next report. Before the
    /// registration, the probe that the thread has handled everything before it.
    fn set_locked(&self, locked: bool) {
        self.change_locked(locked);
        match self.next() {
            Report::Locked(hint) => assert_eq!(hint, locked),
            other => panic!("unexpected report: {other:?}"),
        }
    }

    /// logind's `LockedHint` turns `locked`, with its `PropertiesChanged`.
    fn change_locked(&self, locked: bool) {
        self.write_locked(locked, true);
    }

    /// logind's `LockedHint` turns `locked`, with its `PropertiesChanged` if `announced`.
    fn write_locked(&self, locked: bool, announced: bool) {
        self.runtime.block_on(async {
            let session = self
                .logind
                .object_server()
                .interface::<_, FakeSession>(SESSION_PATH)
                .await
                .expect("session");
            session.get_mut().await.locked = Some(locked);
            if !announced {
                return;
            }
            session
                .get()
                .await
                .locked_hint_changed(session.signal_emitter())
                .await
                .expect("PropertiesChanged");
        });
    }

    /// The bus takes `rule` as the last of its policy, for the connections it already has too.
    fn reconfigure(&self, rule: &str) {
        TestBus::configure(&self.bus.dir, rule);
        self.runtime
            .block_on(self.logind.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "ReloadConfig",
                &(),
            ))
            .expect("ReloadConfig");
    }

    /// Every error the bus itself answers from now on, to any connection.
    fn bus_errors(&self) -> MessageStream {
        self.runtime.block_on(async {
            let monitor = Self::connect(&self.bus).await;
            let errors = MessageStream::from(&monitor);
            monitor
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus.Monitoring"),
                    "BecomeMonitor",
                    &(vec!["type='error',sender='org.freedesktop.DBus'"], 0u32),
                )
                .await
                .expect("BecomeMonitor");
            errors
        })
    }

    /// Waits until the bus has refused a subscription, a call of `AddMatch`.
    fn subscription_refused(&self, errors: &mut MessageStream) {
        let refused = async {
            loop {
                let message = poll_fn(|cx| Pin::new(&mut *errors).poll_next(cx))
                    .await
                    .expect("the monitor's connection")
                    .expect("a message");
                let header = message.header();
                if header
                    .error_name()
                    .is_some_and(|name| *name == ACCESS_DENIED)
                {
                    let text: String = message.body().deserialize().expect("the error's text");
                    if text.contains("member=\"AddMatch\"") {
                        return;
                    }
                }
            }
        };
        self.runtime
            .block_on(async { tokio::time::timeout(WAIT, refused).await })
            .expect("no subscription was refused");
    }

    fn seen(&self) -> Seen {
        self.seen.recv_timeout(WAIT).expect("a call to polkitd")
    }

    fn agent(&self) -> &Bus {
        self.agent.as_ref().expect("the agent runs")
    }

    /// Asks the agent to register, and returns its unique name once it reports readiness.
    fn registered(&self) -> String {
        assert!(self.agent().register());
        let seen = self.seen();
        assert_eq!(seen.method, "register");
        // The hint again, then readiness.
        assert!(matches!(self.next(), Report::Locked(_)));
        assert!(matches!(self.next(), Report::Registered));
        seen.agent
    }

    /// `BeginAuthentication` for `cookie` from `from` to the agent `agent`, in flight.
    fn begin(
        &self,
        from: &Connection,
        agent: &str,
        cookie: &str,
    ) -> JoinHandle<zbus::Result<Message>> {
        let identities = vec![
            identity("unix-user", "uid", 1000),
            identity("unix-group", "gid", 10),
            identity("unix-user", "uid", 0),
        ];
        let details = HashMap::from([("polkit.subject-pid".to_owned(), "4242".to_owned())]);
        let texts = [
            "org.example.action",
            "Authentication is required",
            "dialog-password",
            cookie,
        ];
        self.begin_with(from, agent, texts.map(str::to_owned), details, identities)
    }

    /// `BeginAuthentication` with the action id, message, icon name and cookie of `texts`.
    fn begin_with(
        &self,
        from: &Connection,
        agent: &str,
        texts: [String; 4],
        details: HashMap<String, String>,
        identities: Vec<PolkitSubject>,
    ) -> JoinHandle<zbus::Result<Message>> {
        let from = from.clone();
        let agent = agent.to_owned();
        self.runtime.spawn(async move {
            let [action_id, message, icon_name, cookie] = texts;
            from.call_method(
                Some(agent.as_str()),
                OBJECT_PATH,
                Some(AGENT),
                "BeginAuthentication",
                &(action_id, message, icon_name, details, cookie, identities),
            )
            .await
        })
    }

    fn cancel(&self, from: &Connection, agent: &str, cookie: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            from.call_method(
                Some(agent),
                OBJECT_PATH,
                Some(AGENT),
                "CancelAuthentication",
                &(cookie,),
            )
            .await
            .map(drop)
            .map_err(error_name)
        })
    }

    /// The result of a call in flight: `Err` holds the error's name on the wire.
    fn outcome(&self, call: JoinHandle<zbus::Result<Message>>) -> Result<(), String> {
        self.runtime
            .block_on(call)
            .expect("the call's task")
            .map(drop)
            .map_err(error_name)
    }

    /// The next report, which must be a `BeginAuthentication`.
    fn begun(&self) -> Begin {
        match self.next() {
            Report::Begin(begin) => begin,
            other => panic!("expected a BeginAuthentication, got {other:?}"),
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if let Some(agent) = self.agent.take() {
            agent.close();
        }
    }
}

/// Runs a test's body on a thread of its own and fails the test if the body has not ended within
/// 30 s: a call that is never answered fails the test instead of holding the run.
fn within_30s(body: impl FnOnce() + Send + 'static) {
    let (done, ended) = channel();
    let worker = std::thread::spawn(move || {
        body();
        let _ = done.send(());
    });
    match ended.recv_timeout(Duration::from_secs(30)) {
        Ok(()) => {}
        Err(RecvTimeoutError::Disconnected) => {
            if let Err(panic) = worker.join() {
                std::panic::resume_unwind(panic);
            }
        }
        Err(RecvTimeoutError::Timeout) => panic!("the test did not end within 30 s"),
    }
}

fn identity(kind: &str, key: &str, id: u32) -> PolkitSubject {
    PolkitSubject {
        kind: kind.to_owned(),
        details: HashMap::from([(
            key.to_owned(),
            OwnedVariant::try_from(Variant::from(id)).expect("variant"),
        )]),
    }
}

fn error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        zbus::Error::FDO(error) => error.name().to_string(),
        other => format!("not a D-Bus error: {other}"),
    }
}

#[test]
fn registration_waits_for_the_main_loop_and_names_the_session_the_locale_and_no_fallback() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        // Not dumpable yet, so not registered, and not ready: the thread has handled a later change
        // of the hint, and polkitd has seen no registration.
        world.set_locked(true);
        assert!(world.seen.try_recv().is_err(), "registered unasked");

        assert!(world.agent().register());
        let seen = world.seen();
        assert_eq!(seen.method, "register");
        assert_eq!(seen.kind, "unix-session");
        assert_eq!(seen.session_id.as_deref(), Some("c1"));
        assert_eq!(seen.locale, LOCALE);
        assert_eq!(seen.object_path, OBJECT_PATH);
        assert_eq!(seen.options, vec!["fallback".to_owned()]);
        assert_eq!(seen.fallback, Some(false));
        // Ready only once polkitd has answered the registration, and after the hint read again.
        assert!(matches!(world.next(), Report::Locked(true)));
        assert!(matches!(world.next(), Report::Registered));
    });
}

#[test]
fn a_refused_registration_ends_the_agent_and_it_is_never_ready() {
    within_30s(|| {
        let world = World::start(Some(false), true, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        assert!(world.agent().register());
        assert_eq!(world.seen().method, "register");
        assert!(matches!(world.next(), Report::Fatal(Fatal::NotRegistered)));
        assert!(matches!(world.next(), Report::Fatal(Fatal::Ended)));
    });
}

#[test]
fn calls_in_flight_wait_for_their_own_answer_each_under_the_name_polkitd_reads() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();

        let calls: HashMap<&str, _> = ["a", "b", "c", "d"]
            .into_iter()
            .map(|cookie| (cookie, world.begin(&world.polkitd, &agent, cookie)))
            .collect();
        let mut begun: HashMap<String, Begin> = (0..4)
            .map(|_| {
                let begin = world.begun();
                (begin.request.cookie.as_str().to_owned(), begin)
            })
            .collect();

        let a = &begun["a"].request;
        assert_eq!(a.action_id, "org.example.action");
        assert_eq!(a.message, "Authentication is required");
        assert_eq!(a.icon_name, "dialog-password");
        assert_eq!(
            a.details.get("polkit.subject-pid").map(String::as_str),
            Some("4242")
        );
        // The unix-group identity is not offered.
        assert_eq!(a.identities, vec![1000, 0]);

        let mut take = |cookie: &str| begun.remove(cookie).expect("begun").reply;
        let mut calls = calls;
        let mut outcome = |cookie: &str| world.outcome(calls.remove(cookie).expect("call"));
        // "b" completes while "a", begun first, still waits.
        assert!(take("b").send(Answer::Completed));
        assert_eq!(outcome("b"), Ok(()));
        assert!(take("a").send(Answer::Cancelled));
        assert_eq!(outcome("a"), Err(CANCELLED.to_owned()));
        assert!(take("c").send(Answer::Failed));
        assert_eq!(outcome("c"), Err(FAILED.to_owned()));
        // A reply dropped unsent fails the request; it never completes it.
        drop(take("d"));
        assert_eq!(outcome("d"), Err(FAILED.to_owned()));
    });
}

#[test]
fn a_cancel_reaches_the_main_loop_while_its_request_waits() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let call = world.begin(&world.polkitd, &agent, "a");
        let begin = world.begun();

        assert_eq!(world.cancel(&world.polkitd, &agent, "a"), Ok(()));
        match world.next() {
            Report::Cancel(cookie) => assert_eq!(cookie.as_str(), "a"),
            other => panic!("expected a CancelAuthentication, got {other:?}"),
        }
        assert!(begin.reply.send(Answer::Cancelled));
        assert_eq!(world.outcome(call), Err(CANCELLED.to_owned()));
    });
}

#[test]
fn a_call_from_another_sender_is_denied_and_reaches_nothing() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let rogue = world.runtime.block_on(World::connect(&world.bus));

        let call = world.begin(&rogue, &agent, "forged");
        // Nothing reaches the main loop: probed before the reply is awaited, since a request that
        // reached it would wait for an answer that never comes.
        world.probe(&agent);
        assert_eq!(world.outcome(call), Err(ACCESS_DENIED.to_owned()));
        assert_eq!(
            world.cancel(&rogue, &agent, "forged"),
            Err(ACCESS_DENIED.to_owned())
        );
        world.probe(&agent);
    });
}

#[test]
fn a_call_before_the_registration_is_denied_even_from_polkitd() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        // The agent's connections: the unique names that are not the fakes'.
        let fakes =
            [&world.logind, &world.polkitd].map(|c| c.unique_name().expect("name").to_string());
        let names = world.runtime.block_on(async {
            zbus::fdo::DBusProxy::new(&world.polkitd)
                .await
                .expect("bus proxy")
                .list_names()
                .await
                .expect("ListNames")
        });
        let agents: Vec<String> = names
            .iter()
            .map(ToString::to_string)
            .filter(|name| name.starts_with(':') && !fakes.contains(name))
            .collect();
        assert_eq!(agents.len(), 3, "{agents:?}");
        // The connection that serves the object refuses; the other two run no object server, so
        // zbus never answers them, and their calls are given up after a while.
        let outcomes: Vec<Option<Result<(), String>>> = agents
            .iter()
            .map(|agent| {
                let call = world.begin(&world.polkitd, agent, "early");
                world
                    .runtime
                    .block_on(async { tokio::time::timeout(Duration::from_secs(2), call).await })
                    .ok()
                    .map(|joined| {
                        joined
                            .expect("the call's task")
                            .map(drop)
                            .map_err(error_name)
                    })
            })
            .collect();
        let denied = outcomes
            .iter()
            .filter(|outcome| **outcome == Some(Err(ACCESS_DENIED.to_owned())))
            .count();
        assert_eq!(denied, 1, "{outcomes:?}");
        world.set_locked(true);
    });
}

#[test]
fn a_request_over_lp11s_bounds_is_refused_and_reaches_nothing() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let texts = ["org.example.action", "m", "i", "big"].map(str::to_owned);
        let details = HashMap::from([("big".to_owned(), "x".repeat(512 * 1024))]);
        let call = world.begin_with(
            &world.polkitd,
            &agent,
            texts,
            details,
            vec![identity("unix-user", "uid", 1000)],
        );
        world.probe(&agent);
        assert_eq!(world.outcome(call), Err(FAILED.to_owned()));
    });
}

#[test]
fn a_request_at_lp11s_bounds_passes_the_size_gate() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let text = |c: char| c.to_string().repeat(4096);
        let texts = [text('a'), text('m'), text('i'), text('c')];
        let details = (0..32)
            .map(|n| (format!("{n:0>4096}"), text('v')))
            .collect();
        let identities = (0..32)
            .map(|uid| identity("unix-user", "uid", uid))
            .collect();
        let call = world.begin_with(&world.polkitd, &agent, texts, details, identities);
        let begin = world.begun();
        assert_eq!(begin.request.identities.len(), 32);
        assert!(begin.reply.send(Answer::Failed));
        assert_eq!(world.outcome(call), Err(FAILED.to_owned()));
    });
}

#[test]
fn a_request_with_no_unix_user_is_refused_and_reaches_nothing() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let texts = ["org.example.action", "m", "i", "none"].map(str::to_owned);
        let int32_uid = PolkitSubject {
            kind: "unix-user".to_owned(),
            details: HashMap::from([(
                "uid".to_owned(),
                OwnedVariant::try_from(Variant::from(1000_i32)).expect("variant"),
            )]),
        };
        let identities = vec![identity("unix-group", "gid", 10), int32_uid];
        let call = world.begin_with(&world.polkitd, &agent, texts, HashMap::new(), identities);
        world.probe(&agent);
        assert_eq!(world.outcome(call), Err(FAILED.to_owned()));
    });
}

#[test]
fn polkitd_losing_its_name_ends_the_agent() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        world.registered();
        assert!(world
            .runtime
            .block_on(world.polkitd.release_name(POLKITD))
            .expect("release"));
        assert!(matches!(world.next(), Report::Fatal(Fatal::PolkitdChanged)));
    });
}

#[test]
fn polkitd_passing_its_name_to_a_new_owner_ends_the_agent() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        world.registered();
        let successor = world.runtime.block_on(async {
            let successor = World::connect(&world.bus).await;
            // zbus requests with ALLOW_REPLACEMENT and REPLACE_EXISTING by default, so the name
            // passes from the fake polkitd straight to its successor.
            successor
                .request_name(POLKITD)
                .await
                .expect("polkitd's name");
            successor
        });
        assert!(matches!(world.next(), Report::Fatal(Fatal::PolkitdChanged)));
        drop(successor);
    });
}

#[test]
fn polkitd_taking_its_name_after_the_agent_started_ends_nothing() {
    within_30s(|| {
        // As when the registration starts polkitd through bus activation.
        let world = World::start(Some(false), false, false);
        assert!(matches!(world.next(), Report::Locked(false)));
        world
            .runtime
            .block_on(world.polkitd.request_name(POLKITD))
            .expect("polkitd's name");
        // The thread has handled a change after the name's, and is still running.
        world.set_locked(true);
        world.registered();
    });
}

/// Any connection that ends, ends the agent, whatever still works on the others: its restart opens
/// them all again. The relay counts what the agent opens, so this test fails for a connection added
/// later until it is cut here too.
#[test]
fn each_connection_the_agent_holds_ends_it_when_it_is_cut() {
    within_30s(|| {
        let ended = [0, 1, 2].map(|n| {
            let (world, relay) = World::start_relayed();
            assert!(matches!(world.next(), Report::Locked(false)));
            let agent = world.registered();
            // With nothing cut, the agent answers.
            world.probe(&agent);
            assert_eq!(relay.connections(), 3);
            relay.cut(n);
            let report = world.reports.recv_timeout(Duration::from_secs(5));
            matches!(report, Ok(Report::Fatal(Fatal::BusLost)))
        });
        assert_eq!(
            ended, [true; 3],
            "ended by the cut of each connection, in the order the agent opens them"
        );
    });
}

#[test]
fn a_lost_bus_ends_the_agent() {
    within_30s(|| {
        let mut world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        world.registered();
        world.bus.kill();
        assert!(matches!(world.next(), Report::Fatal(Fatal::BusLost)));
    });
}

/// polkitd's call ends with an error, never with a completion, and the answer the main loop gives
/// afterwards reaches no one.
#[test]
fn a_request_open_when_the_connection_is_cut_is_refused_once() {
    within_30s(|| {
        let (world, relay) = World::start_relayed();
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let call = world.begin(&world.polkitd, &agent, "a");
        let begin = world.begun();
        relay.cut(0);
        assert!(matches!(world.next(), Report::Fatal(Fatal::BusLost)));
        assert!(matches!(world.next(), Report::Fatal(Fatal::Ended)));
        assert!(world.outcome(call).is_err());
        assert!(!begin.reply.send(Answer::Completed), "someone still waits");
    });
}

#[test]
fn the_locked_hint_is_read_at_start_and_followed() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        world.set_locked(true);
        world.set_locked(false);
    });
}

#[test]
fn a_locked_hint_that_cannot_be_read_counts_as_locked() {
    within_30s(|| {
        let world = World::start(None, false, true);
        assert!(matches!(world.next(), Report::Locked(true)));
    });
}

/// A failed read is tried again: the hint logind then has is reported, with no signal of a change.
#[test]
fn a_locked_hint_read_again_after_a_failure_is_reported() {
    within_30s(|| {
        let world = World::start(None, false, true);
        assert!(matches!(world.next(), Report::Locked(true)));
        world.write_locked(false, false);
        assert!(matches!(world.next(), Report::Locked(false)));
    });
}

#[test]
fn closing_unregisters_the_agent() {
    within_30s(|| {
        let mut world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        world.agent.take().expect("the agent runs").close();
        let seen = world.seen();
        assert_eq!(seen.method, "unregister");
        assert_eq!(seen.agent, agent);
        assert_eq!(seen.kind, "unix-session");
        assert_eq!(seen.session_id.as_deref(), Some("c1"));
        assert_eq!(seen.object_path, OBJECT_PATH);
    });
}

#[test]
fn a_lock_while_the_registration_is_answered_is_reported_before_readiness() {
    within_30s(|| {
        let world = World::start_held(Some(false), false, true, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        assert!(world.agent().register());
        assert_eq!(world.seen().method, "register");
        // polkitd holds its reply while the session locks.
        world.change_locked(true);
        world.release.notify_one();
        assert!(matches!(world.next(), Report::Locked(true)));
        assert!(matches!(world.next(), Report::Registered));
    });
}

/// The texts, details and identities of a request whose one detail value is `filler` bytes.
fn sized(
    cookie: &str,
    filler: usize,
) -> ([String; 4], HashMap<String, String>, Vec<PolkitSubject>) {
    let texts = ["org.example.action", "m", "i", cookie].map(str::to_owned);
    let details = HashMap::from([("filler".to_owned(), "x".repeat(filler))]);
    (texts, details, vec![identity("unix-user", "uid", 1000)])
}

/// The body length on the wire of `sized(cookie, filler)`'s `BeginAuthentication`.
fn body_len(cookie: &str, filler: usize) -> usize {
    let ([action_id, message, icon_name, cookie], details, identities) = sized(cookie, filler);
    let body = &(action_id, message, icon_name, details, cookie, identities);
    let message = Message::method_call(OBJECT_PATH, "BeginAuthentication")
        .interface(AGENT)
        .build(body)
        .expect("message");
    usize::try_from(message.primary_header().body_len()).expect("usize")
}

#[test]
fn the_size_gate_accepts_a_body_at_its_bound_and_refuses_one_just_over() {
    within_30s(|| {
        // Both cookies have one length, so the filler alone sets the body's length.
        let estimate = MAX_BEGIN_BODY - body_len("below", 0);
        let fillers = (estimate - 16)..(estimate + 16);
        let below = fillers
            .clone()
            .filter(|&f| body_len("below", f) <= MAX_BEGIN_BODY)
            .max()
            .expect("a filler within the bound");
        let above = fillers
            .filter(|&f| body_len("above", f) > MAX_BEGIN_BODY)
            .min()
            .expect("a filler over the bound");
        assert!(body_len("below", below) > MAX_BEGIN_BODY - 8);
        assert!(body_len("above", above) <= MAX_BEGIN_BODY + 8);

        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();

        let (texts, details, identities) = sized("above", above);
        let call = world.begin_with(&world.polkitd, &agent, texts, details, identities);
        world.probe(&agent);
        assert_eq!(world.outcome(call), Err(FAILED.to_owned()));

        let (texts, details, identities) = sized("below", below);
        let call = world.begin_with(&world.polkitd, &agent, texts, details, identities);
        let begin = world.begun();
        assert_eq!(begin.request.cookie.as_str(), "below");
        assert!(begin.reply.send(Answer::Failed));
        assert_eq!(world.outcome(call), Err(FAILED.to_owned()));
    });
}

#[test]
fn a_cancel_sent_right_after_its_begin_reaches_the_main_loop_after_it() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        // Each pair goes out back to back on polkitd's connection, its Begin unanswered.
        world.runtime.block_on(async {
            for n in 0..50 {
                let cookie = format!("c{n}");
                let details: HashMap<&str, &str> = HashMap::new();
                let begin = Message::method_call(OBJECT_PATH, "BeginAuthentication")
                    .destination(agent.as_str())
                    .interface(AGENT)
                    .build(&(
                        "org.example.action",
                        "m",
                        "i",
                        details,
                        cookie.as_str(),
                        vec![identity("unix-user", "uid", 1000)],
                    ))
                    .expect("begin");
                let cancel = Message::method_call(OBJECT_PATH, "CancelAuthentication")
                    .destination(agent.as_str())
                    .interface(AGENT)
                    .build(&(cookie.as_str(),))
                    .expect("cancel");
                world.polkitd.send(&begin).await.expect("send begin");
                world.polkitd.send(&cancel).await.expect("send cancel");
            }
        });
        let mut begun = HashMap::new();
        for _ in 0..100 {
            match world.next() {
                Report::Begin(begin) => {
                    begun.insert(begin.request.cookie.as_str().to_owned(), begin);
                }
                Report::Cancel(cookie) => assert!(
                    begun.contains_key(cookie.as_str()),
                    "the cancel of {} overtook its begin",
                    cookie.as_str()
                ),
                other => panic!("unexpected report: {other:?}"),
            }
        }
        assert_eq!(begun.len(), 50);
        for begin in begun.into_values() {
            assert!(begin.reply.send(Answer::Cancelled));
        }
    });
}

// ---- NetworkManager's secret agent (doc_lock_and_prompts.md, LP12) ----

const NM_AGENT: &str = "org.freedesktop.NetworkManager.SecretAgent";
const NM_AGENT_MANAGER_PATH: &str = "/org/freedesktop/NetworkManager/AgentManager";
const LAB: &str = "/org/freedesktop/NetworkManager/Settings/1";
const PERMISSION_DENIED: &str = "org.freedesktop.NetworkManager.SecretAgent.PermissionDenied";
const NO_SECRETS: &str = "org.freedesktop.NetworkManager.SecretAgent.NoSecrets";
const AGENT_CANCELED: &str = "org.freedesktop.NetworkManager.SecretAgent.AgentCanceled";

/// A fake NetworkManager's agent manager: it reports each registration's sender and identifier,
/// and refuses the first `refusals` of them.
struct FakeAgentManager {
    seen: Sender<(String, String)>,
    refusals: AtomicU32,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.AgentManager")]
impl FakeAgentManager {
    fn register_with_capabilities(
        &self,
        identifier: String,
        _capabilities: u32,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        self.seen
            .send((sender, identifier))
            .expect("the test listens");
        let refused = self
            .refusals
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
            .is_ok();
        if refused {
            return Err(zbus::fdo::Error::Failed("not yet".into()));
        }
        Ok(())
    }
}

/// A fake NetworkManager on the world's bus, owning its name.
struct FakeNm {
    connection: Connection,
    registered: Receiver<(String, String)>,
}

impl World {
    fn networkmanager(&self, refusals: u32) -> FakeNm {
        let (seen, registered) = channel();
        let connection = self.runtime.block_on(async {
            let connection = Self::connect(&self.bus).await;
            connection
                .object_server()
                .at(
                    NM_AGENT_MANAGER_PATH,
                    FakeAgentManager {
                        seen,
                        refusals: AtomicU32::new(refusals),
                    },
                )
                .await
                .expect("agent manager");
            connection
                .request_name(NM)
                .await
                .expect("NetworkManager's name");
            connection
        });
        FakeNm {
            connection,
            registered,
        }
    }

    /// `GetSecrets` for `setting` of a network named `id` from `from` to `agent`, in flight. The
    /// settings carry a `psk` the agent must never read.
    fn get_secrets(
        &self,
        from: &Connection,
        agent: &str,
        id: &str,
        setting: &str,
    ) -> JoinHandle<zbus::Result<Message>> {
        let (from, agent, id, setting) = (
            from.clone(),
            agent.to_owned(),
            id.to_owned(),
            setting.to_owned(),
        );
        self.runtime.spawn(async move {
            let settings: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::from([
                (
                    "connection",
                    HashMap::from([("id", Variant::from(id.as_str()))]),
                ),
                (
                    "802-11-wireless-security",
                    HashMap::from([
                        ("key-mgmt", Variant::from("wpa-psk")),
                        ("psk", Variant::from("old-password")),
                    ]),
                ),
            ]);
            let path = zbus::ObjectPath::try_from(LAB).expect("path");
            from.call_method(
                Some(agent.as_str()),
                SECRET_AGENT_PATH,
                Some(NM_AGENT),
                "GetSecrets",
                &(settings, path, setting, Vec::<String>::new(), 1u32),
            )
            .await
        })
    }

    fn cancel_secrets(&self, from: &Connection, agent: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            let path = zbus::ObjectPath::try_from(LAB).expect("path");
            from.call_method(
                Some(agent),
                SECRET_AGENT_PATH,
                Some(NM_AGENT),
                "CancelGetSecrets",
                &(path, "802-11-wireless-security"),
            )
            .await
            .map(drop)
            .map_err(error_name)
        })
    }

    /// `SaveSecrets` or `DeleteSecrets`, `method`, from `from` to `agent`, with a `psk`.
    fn keep_or_forget(&self, from: &Connection, agent: &str, method: &str) -> Result<(), String> {
        self.runtime.block_on(async {
            let settings: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::from([(
                "802-11-wireless-security",
                HashMap::from([("psk", Variant::from("old-password"))]),
            )]);
            let path = zbus::ObjectPath::try_from(LAB).expect("path");
            from.call_method(
                Some(agent),
                SECRET_AGENT_PATH,
                Some(NM_AGENT),
                method,
                &(settings, path),
            )
            .await
            .map(drop)
            .map_err(error_name)
        })
    }

    /// The next report, which must be a network request.
    fn asked(&self) -> Network {
        match self.next() {
            Report::Network(network) => network,
            other => panic!("expected a GetSecrets, got {other:?}"),
        }
    }

    /// The next report, which must withdraw network request `id`.
    fn withdrawn(&self, id: u64) {
        match self.next() {
            Report::NetworkWithdrawn(withdrawn) => assert_eq!(withdrawn, id),
            other => panic!("expected a withdrawal of {id}, got {other:?}"),
        }
    }
}

impl FakeNm {
    fn registration(&self) -> (String, String) {
        self.registered.recv_timeout(WAIT).expect("a registration")
    }
}

/// LP12: the agent registers with NetworkManager only once the main loop has asked for polkit's
/// registration, which it does once the process is non-dumpable (`main.rs`'s test), and after
/// polkitd accepted it; from the connection polkitd calls back, under its own identifier, and
/// again with each new owner of NetworkManager's name, whose requests in flight it withdraws.
#[test]
fn the_network_agent_registers_after_polkit_and_with_every_new_networkmanager() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let nm = world.networkmanager(0);
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            nm.registered.try_recv().is_err(),
            "registered before polkit"
        );
        let agent = world.registered();
        assert_eq!(nm.registration(), (agent.clone(), AGENT_ID.to_owned()));

        let call = world.get_secrets(&nm.connection, &agent, "Home", "802-11-wireless-security");
        let asked = world.asked();
        world.runtime.block_on(async {
            nm.connection.release_name(NM).await.expect("release");
        });
        world.withdrawn(asked.request.id);
        assert_eq!(world.outcome(call), Err(AGENT_CANCELED.to_owned()));
        // The old owner is no longer admitted.
        let late = world.get_secrets(&nm.connection, &agent, "Home", "802-11-wireless-security");
        assert_eq!(world.outcome(late), Err(PERMISSION_DENIED.to_owned()));

        let again = world.networkmanager(0);
        assert_eq!(again.registration(), (agent, AGENT_ID.to_owned()));
    });
}

/// LP12: polkit never depends on NetworkManager. Without it the agent is still ready; it
/// registers once NetworkManager comes, and a refusal is tried again after the back-off.
#[test]
fn without_networkmanager_polkit_is_ready_and_a_refused_registration_is_tried_again() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let nm = world.networkmanager(1);
        assert_eq!(nm.registration().0, agent, "the refused one");
        assert_eq!(nm.registration().0, agent, "tried again");
        // Still polkit's agent: a cancel reaches the main loop.
        world.probe(&agent);
    });
}

/// LP12: a failure of the agent's own side is tried again too. Here the bus refuses the
/// subscription to NetworkManager's owner, then allows it.
#[test]
fn the_network_agent_registers_again_after_its_task_failed() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let nm = world.networkmanager(0);
        let mut errors = world.bus_errors();
        world.reconfigure(
            "<deny send_interface=\"org.freedesktop.DBus\" send_member=\"AddMatch\"/>",
        );
        let agent = world.registered();
        world.subscription_refused(&mut errors);
        assert!(nm.registered.try_recv().is_err(), "the task did not fail");
        world.reconfigure("");
        assert_eq!(nm.registration(), (agent.clone(), AGENT_ID.to_owned()));
        // polkit was served all along.
        world.probe(&agent);
    });
}

#[test]
fn a_get_secrets_from_another_sender_is_refused_and_reaches_nothing() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let nm = world.networkmanager(0);
        nm.registration();
        let rogue = world.runtime.block_on(World::connect(&world.bus));
        let call = world.get_secrets(&rogue, &agent, "Home", "802-11-wireless-security");
        assert_eq!(world.outcome(call), Err(PERMISSION_DENIED.to_owned()));
        assert_eq!(
            world.cancel_secrets(&rogue, &agent),
            Err(PERMISSION_DENIED.to_owned())
        );
        for method in ["SaveSecrets", "DeleteSecrets"] {
            assert_eq!(
                world.keep_or_forget(&rogue, &agent, method),
                Err(PERMISSION_DENIED.to_owned()),
                "{method}"
            );
        }
        // NetworkManager itself: nothing is saved, and there is nothing to delete.
        assert!(world
            .keep_or_forget(&nm.connection, &agent, "SaveSecrets")
            .is_err());
        assert_eq!(
            world.keep_or_forget(&nm.connection, &agent, "DeleteSecrets"),
            Ok(())
        );
        world.probe(&agent);
    });
}

/// The request reaches the main loop with the network's name bounded and stripped, and the
/// password the main loop answers is the reply's `psk` and its only value.
#[test]
fn a_get_secrets_is_shown_bounded_and_answered_with_the_password() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let nm = world.networkmanager(0);
        nm.registration();
        let hostile = format!("\u{202E}{}\u{2066}\n", "w".repeat(300));
        let call = world.get_secrets(&nm.connection, &agent, &hostile, "802-11-wireless-security");
        let asked = world.asked();
        assert_eq!(asked.request.network, "w".repeat(64));
        assert_eq!(asked.request.security, Security::Wpa);
        assert!(asked.reply.send(NetworkAnswer::Password(Zeroizing::new(
            "correct horse".to_owned()
        ))));
        let reply = world
            .runtime
            .block_on(call)
            .expect("the call's task")
            .expect("a reply");
        let settings: HashMap<String, HashMap<String, OwnedVariant>> =
            reply.body().deserialize().expect("a{sa{sv}}");
        assert_eq!(settings.len(), 1);
        let security = &settings["802-11-wireless-security"];
        assert_eq!(security.len(), 1);
        assert_eq!(
            <&str>::try_from(&security["psk"]).expect("a string"),
            "correct horse"
        );
        // The call has ended: the main loop, which no longer holds it, is told.
        world.withdrawn(asked.request.id);
    });
}

#[test]
fn cancel_get_secrets_withdraws_the_request() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let nm = world.networkmanager(0);
        nm.registration();
        let call = world.get_secrets(&nm.connection, &agent, "Home", "802-11-wireless-security");
        let asked = world.asked();
        assert_eq!(world.cancel_secrets(&nm.connection, &agent), Ok(()));
        world.withdrawn(asked.request.id);
        assert_eq!(world.outcome(call), Err(AGENT_CANCELED.to_owned()));
        assert!(
            !asked.reply.send(NetworkAnswer::Cancelled),
            "no one waits any more"
        );
    });
}

/// 802.1X is not asked here: it is answered `NoSecrets`, with nothing shown.
#[test]
fn an_8021x_request_is_answered_no_secrets_and_reaches_nothing() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let nm = world.networkmanager(0);
        nm.registration();
        let call = world.get_secrets(&nm.connection, &agent, "Campus", "802-1x");
        assert_eq!(world.outcome(call), Err(NO_SECRETS.to_owned()));
        world.probe(&agent);
    });
}

/// A request the main loop refuses, as its queue does when full, is answered `NoSecrets`.
#[test]
fn a_request_the_main_loop_drops_is_answered_no_secrets() {
    within_30s(|| {
        let world = World::start(Some(false), false, true);
        assert!(matches!(world.next(), Report::Locked(false)));
        let agent = world.registered();
        let nm = world.networkmanager(0);
        nm.registration();
        let call = world.get_secrets(&nm.connection, &agent, "Home", "802-11-wireless-security");
        let asked = world.asked();
        drop(asked.reply);
        assert_eq!(world.outcome(call), Err(NO_SECRETS.to_owned()));
        world.withdrawn(asked.request.id);
    });
}
