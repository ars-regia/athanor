//! The bus thread against a private `dbus-daemon`, a fake logind and a fake polkitd (the plan of
//! LP18 step 5, P4): the registration and what it carries, readiness only after it, calls in
//! flight, each answer under the name polkitd reads, the sender check (T4), the exit on a change
//! of polkitd, and the session's `LockedHint`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;
use std::{env, fs, process};

use athanor_bus_api::polkit::PolkitSubject;
use athanor_polkit_agent::bus::{Answer, Begin, Bus, Fatal, Report, OBJECT_PATH, POLKITD};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use zbus::message::Header;
use zbus::{Connection, DBusError, Message, OwnedObjectPath, OwnedVariant, Variant};

const SESSION_PATH: &str = "/org/freedesktop/login1/session/c1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AGENT: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
const LOCALE: &str = "it_IT.UTF-8";
/// How long a report that must come may take.
const WAIT: Duration = Duration::from_secs(10);
/// How long the tests watch for a report that must not come.
const QUIET: Duration = Duration::from_millis(300);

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
        let config = dir.join("bus.conf");
        fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
                dir.join("bus").display()
            ),
        )
        .expect("bus.conf");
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
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = fs::remove_dir_all(&self.dir);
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
    runtime: Runtime,
    bus: TestBus,
}

impl World {
    /// `locked` is the session's `LockedHint`, `None` for none; `refuse` makes polkitd refuse
    /// the registration; `named` gives polkitd its name before the agent starts.
    fn start(locked: Option<bool>, refuse: bool, named: bool) -> World {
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
        let agent = Bus::spawn(&bus.address, LOCALE, reports_tx, || {}).expect("bus thread");
        World {
            agent: Some(agent),
            reports,
            seen,
            logind,
            polkitd,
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

    /// No report comes.
    fn quiet(&self) {
        if let Ok(report) = self.reports.recv_timeout(QUIET) {
            panic!("unexpected report: {report:?}");
        }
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
        let from = from.clone();
        let agent = agent.to_owned();
        let cookie = cookie.to_owned();
        let identities = vec![
            identity("unix-user", "uid", 1000),
            identity("unix-group", "gid", 10),
            identity("unix-user", "uid", 0),
        ];
        let details = HashMap::from([("polkit.subject-pid", "4242")]);
        self.runtime.spawn(async move {
            from.call_method(
                Some(agent.as_str()),
                OBJECT_PATH,
                Some(AGENT),
                "BeginAuthentication",
                &(
                    "org.example.action",
                    "Authentication is required",
                    "dialog-password",
                    details,
                    cookie.as_str(),
                    identities,
                ),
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
    let world = World::start(Some(false), false, true);
    assert!(matches!(world.next(), Report::Locked(false)));
    // Not dumpable yet, so not registered, and not ready.
    assert!(
        world.seen.recv_timeout(QUIET).is_err(),
        "registered unasked"
    );
    world.quiet();

    assert!(world.agent().register());
    let seen = world.seen();
    assert_eq!(seen.method, "register");
    assert_eq!(seen.kind, "unix-session");
    assert_eq!(seen.session_id.as_deref(), Some("c1"));
    assert_eq!(seen.locale, LOCALE);
    assert_eq!(seen.object_path, OBJECT_PATH);
    assert_eq!(seen.options, vec!["fallback".to_owned()]);
    assert_eq!(seen.fallback, Some(false));
    // Ready only once polkitd has answered the registration.
    assert!(matches!(world.next(), Report::Registered));
}

#[test]
fn a_refused_registration_ends_the_agent_and_it_is_never_ready() {
    let world = World::start(Some(false), true, true);
    assert!(matches!(world.next(), Report::Locked(false)));
    assert!(world.agent().register());
    assert_eq!(world.seen().method, "register");
    assert!(matches!(world.next(), Report::Fatal(Fatal::NotRegistered)));
    assert!(matches!(world.next(), Report::Fatal(Fatal::Ended)));
}

#[test]
fn calls_in_flight_wait_for_their_own_answer_each_under_the_name_polkitd_reads() {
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
}

#[test]
fn a_cancel_reaches_the_main_loop_while_its_request_waits() {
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
}

#[test]
fn a_call_from_another_sender_is_denied_and_reaches_nothing() {
    let world = World::start(Some(false), false, true);
    assert!(matches!(world.next(), Report::Locked(false)));
    let agent = world.registered();
    let rogue = world.runtime.block_on(World::connect(&world.bus));

    let call = world.begin(&rogue, &agent, "forged");
    // Nothing reaches the main loop: checked before the reply is awaited, since a request that
    // reached it would wait for an answer that never comes.
    world.quiet();
    assert_eq!(world.outcome(call), Err(ACCESS_DENIED.to_owned()));
    assert_eq!(
        world.cancel(&rogue, &agent, "forged"),
        Err(ACCESS_DENIED.to_owned())
    );
    world.quiet();
}

#[test]
fn polkitd_losing_its_name_ends_the_agent() {
    let world = World::start(Some(false), false, true);
    assert!(matches!(world.next(), Report::Locked(false)));
    world.registered();
    assert!(world
        .runtime
        .block_on(world.polkitd.release_name(POLKITD))
        .expect("release"));
    assert!(matches!(world.next(), Report::Fatal(Fatal::PolkitdChanged)));
}

#[test]
fn polkitd_taking_its_name_after_the_agent_started_ends_nothing() {
    // As when the registration starts polkitd through bus activation.
    let world = World::start(Some(false), false, false);
    assert!(matches!(world.next(), Report::Locked(false)));
    world
        .runtime
        .block_on(world.polkitd.request_name(POLKITD))
        .expect("polkitd's name");
    world.quiet();
    world.registered();
}

#[test]
fn the_locked_hint_is_read_at_start_and_followed() {
    let world = World::start(Some(false), false, true);
    assert!(matches!(world.next(), Report::Locked(false)));
    world.runtime.block_on(async {
        let session = world
            .logind
            .object_server()
            .interface::<_, FakeSession>(SESSION_PATH)
            .await
            .expect("session");
        session.get_mut().await.locked = Some(true);
        session
            .get()
            .await
            .locked_hint_changed(session.signal_emitter())
            .await
            .expect("PropertiesChanged");
    });
    assert!(matches!(world.next(), Report::Locked(true)));
}

#[test]
fn a_locked_hint_that_cannot_be_read_counts_as_locked() {
    let world = World::start(None, false, true);
    assert!(matches!(world.next(), Report::Locked(true)));
}

#[test]
fn closing_unregisters_the_agent() {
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
}
