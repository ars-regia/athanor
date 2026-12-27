//! `os.athanor.Agents1` (doc_session_daemons.md SD24, acceptance item 29) on a private bus,
//! against the fake BlueZ of athanor-services' tests, included by its path, and pairing
//! surfaces that are the surfaces' own client, `athanor_services::agents::surface`. systemd's
//! answer of which unit a peer's main process is comes from a table, [`Units`], since every
//! connection of a test is the same process: the checks of `athanor_unit::bus_caller::admit`
//! themselves are its own tests'.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use athanor_services::agents::{
    self, Admit, Kind, Reason, Request, BAR, NAME, OSD, PATH, PROMPT, PROMPT_PATH, SESSIOND,
    SETTINGS,
};
use athanor_services::bluetooth::{self, BluetoothCommand, BLUEZ, ROOT};
use athanor_services::mirror::{self, Source};
use athanor_services::Buses;
use athanor_sessiond::agents::{serve, supervise, Model};
use athanor_unit::bus_caller::Service;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};
use zbus::connection::Builder;
use zbus::{Connection, DBusError, ObjectPath};

#[path = "../../athanor-services/src/fake_bluez.rs"]
mod fake_bluez;

use fake_bluez::{lock, saw, SharedLog, HEADSET, PHONE};

/// How long a test waits for what it expects.
const WAIT: Duration = Duration::from_secs(10);
/// How long a test waits to see that something does not happen.
const QUIET: Duration = Duration::from_millis(500);

/// A private `dbus-daemon`; dropping it stops the daemon.
struct Bus {
    daemon: Child,
    address: String,
    dir: PathBuf,
}

impl Bus {
    fn start() -> Bus {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-sessiond-agents-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        let config = dir.join("bus.conf");
        fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/>\
                 </policy></busconfig>",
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
        Bus {
            daemon,
            address: address.trim().to_owned(),
            dir,
        }
    }

    fn builder(&self) -> Builder<'static> {
        Builder::address(self.address.as_str())
    }

    async fn connect(&self) -> Connection {
        connect(&self.address).await
    }
}

async fn connect(address: &str) -> Connection {
    tokio::time::timeout(WAIT, Builder::address(address).build())
        .await
        .expect("connected in time")
        .expect("connection")
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.daemon.kill().ok();
        self.daemon.wait().ok();
        fs::remove_dir_all(&self.dir).ok();
    }
}

/// systemd's answer, as a table: the unit whose main process each unique name is.
#[derive(Default)]
struct Units {
    units: Mutex<HashMap<String, &'static str>>,
    /// Every peer asked about, in order.
    asked: Mutex<Vec<String>>,
}

impl Units {
    fn place(&self, connection: &Connection, unit: &'static str) {
        let name = connection.unique_name().expect("unique name").to_string();
        self.units.lock().unwrap().insert(name, unit);
    }

    fn asked_about(&self, connection: &Connection) -> bool {
        let name = connection.unique_name().expect("unique name").to_string();
        self.asked.lock().unwrap().contains(&name)
    }
}

impl Admit for Units {
    async fn admit(
        &self,
        peer: &str,
        services: &'static [Service<'static>],
    ) -> Result<Service<'static>, String> {
        self.asked.lock().unwrap().push(peer.to_owned());
        let unit = self.units.lock().unwrap().get(peer).copied();
        services
            .iter()
            .find(|service| Some(service.unit) == unit)
            .copied()
            .ok_or_else(|| format!("{peer} is in {unit:?}"))
    }
}

/// The error name of a refused call, or `ok`.
fn outcome(result: zbus::Result<zbus::Message>) -> String {
    match result {
        Ok(_) => "ok".into(),
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        Err(zbus::Error::FDO(err)) => err.name().to_string(),
        Err(err) => err.to_string(),
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("in time: {what}"));
}

/// The daemon's side: its connection, which owns `os.athanor.Agents1`, its model's, and the
/// task that serves the name, which ends only when the agent stops.
struct Daemon {
    name: Connection,
    model: Connection,
    served: tokio::task::JoinHandle<()>,
}

/// Starts the daemon's agent on `bus`, as `main` does: the model registers the default agent,
/// and `os.athanor.Agents1` is served. Its name connection is placed in athanor-sessiond.service.
async fn daemon(
    address: &str,
    units: &Arc<Units>,
    lock: watch::Receiver<Option<bool>>,
    answer: Duration,
) -> Daemon {
    let handle = Handle::current();
    let model = connect(address).await;
    let name = connect(address).await;
    units.place(&name, SESSIOND.unit);
    let (_state, commands, requests) = bluetooth::spawn(&handle, Buses::with(model.clone()));
    commands.send(BluetoothCommand::RegisterAgent).unwrap();
    let objects = mirror::spawn(&handle, model.clone(), BLUEZ, Source::Managed(ROOT));
    let served = Model {
        commands,
        requests,
        objects,
    };
    let task_name = name.clone();
    let admit = units.clone();
    let served = handle.spawn(async move {
        let handle = Handle::current();
        if let Err(err) = serve(&handle, task_name, admit, served, lock, answer).await {
            eprintln!("the agent stopped: {err}");
        }
    });
    Daemon {
        name,
        model,
        served,
    }
}

struct Rig {
    bus: Bus,
    log: SharedLog,
    bluez: Connection,
    units: Arc<Units>,
    lock: watch::Sender<Option<bool>>,
    daemon: Daemon,
}

impl Rig {
    async fn start(answer: Duration, setup: impl FnOnce(&mut fake_bluez::Log)) -> Rig {
        let bus = Bus::start();
        let log = SharedLog::default();
        setup(&mut lock(&log));
        let bluez = tokio::time::timeout(WAIT, fake_bluez::serve(bus.builder(), &log))
            .await
            .expect("bluez in time")
            .expect("bluez");
        let units = Arc::new(Units::default());
        let (lock_tx, lock_rx) = watch::channel(Some(false));
        let daemon = daemon(&bus.address, &units, lock_rx, answer).await;
        let rig = Rig {
            bus,
            log,
            bluez,
            units,
            lock: lock_tx,
            daemon,
        };
        rig.registered().await;
        rig.owned().await;
        rig
    }

    async fn registered(&self) {
        let model = self.daemon.model.unique_name().unwrap().to_string();
        until("the daemon registered its agent", || {
            lock(&self.log)
                .registered
                .as_ref()
                .is_some_and(|(sender, _, _)| *sender == model)
        })
        .await;
        until("the agent is the default", || {
            saw(&self.log, "RequestDefaultAgent")
        })
        .await;
    }

    async fn owned(&self) {
        let probe = self.bus.connect().await;
        let dbus = zbus::fdo::DBusProxy::new(&probe).await.unwrap();
        tokio::time::timeout(WAIT, async {
            while !dbus.name_has_owner(NAME.try_into().unwrap()).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the daemon owns its name in time");
    }

    /// A process of `unit` on the bus.
    async fn process(&self, unit: &'static str) -> Connection {
        let connection = self.bus.connect().await;
        self.units.place(&connection, unit);
        connection
    }

    /// A pairing surface of `unit`, the surfaces' own client, attached to the daemon, whose
    /// systemd vouches for the daemon.
    async fn surface(&self, unit: &'static str) -> (Connection, mpsc::Receiver<Request>) {
        let connection = self.process(unit).await;
        let requests = agents::surface_with(
            &Handle::current(),
            connection.clone(),
            self.units.clone(),
            WAIT,
        );
        until("the daemon admitted the surface", || {
            self.units.asked_about(&connection)
        })
        .await;
        // The daemon takes the attachment after its admission.
        tokio::time::sleep(Duration::from_millis(100)).await;
        (connection, requests)
    }

    async fn pair(&self, caller: &Connection, device: &str) -> String {
        let device = ObjectPath::try_from(device).unwrap();
        outcome(
            caller
                .call_method(Some(NAME), PATH, Some(NAME), "PairDevice", &(device,))
                .await,
        )
    }

    fn paired_nothing(&self) -> bool {
        let log = lock(&self.log);
        !log.calls.iter().any(|call| {
            call == &format!("Pair {PHONE}")
                || call == &format!("Pair started {PHONE}")
                || call.starts_with("Trusted")
                || call == &format!("Connect {PHONE}")
        })
    }
}

async fn next(requests: &mut mpsc::Receiver<Request>) -> Request {
    tokio::time::timeout(WAIT, requests.recv())
        .await
        .expect("a request in time")
        .expect("the surface runs")
}

async fn ask(
    requests: &mut mpsc::Receiver<Request>,
) -> (agents::Prompt, tokio::sync::oneshot::Sender<bool>) {
    match next(requests).await {
        Request::Ask(prompt, reply) => (prompt, reply),
        Request::Withdraw(id, reason) => panic!("withdrawn {id} ({reason:?}), expected a prompt"),
    }
}

async fn quiet(requests: &mut mpsc::Receiver<Request>) -> bool {
    tokio::time::timeout(QUIET, requests.recv()).await.is_err()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_daemon_registers_the_default_agent_and_closes_the_adapter() {
    let rig = Rig::start(WAIT, |log| log.start_pairable = true).await;
    let (_, path, capability) = lock(&rig.log).registered.clone().unwrap();
    assert_eq!(path, bluetooth::AGENT_PATH);
    assert_eq!(capability, bluetooth::CAPABILITY);
    until("Pairable is turned off", || saw(&rig.log, "Pairable false")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_bluez_the_agent_keeps_its_name_and_finds_no_device() {
    let bus = Bus::start();
    let units = Arc::new(Units::default());
    let (_lock, lock) = watch::channel(Some(false));
    let daemon = daemon(&bus.address, &units, lock, WAIT).await;
    let probe = bus.connect().await;
    let dbus = zbus::fdo::DBusProxy::new(&probe).await.unwrap();
    tokio::time::timeout(WAIT, async {
        while !dbus.name_has_owner(NAME.try_into().unwrap()).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the daemon owns its name in time");
    let settings = bus.connect().await;
    units.place(&settings, SETTINGS.unit);
    let device = ObjectPath::try_from(PHONE).unwrap();
    let asked = settings
        .call_method(Some(NAME), PATH, Some(NAME), "PairDevice", &(device,))
        .await;
    assert_eq!(outcome(asked), "org.freedesktop.DBus.Error.InvalidArgs");
    tokio::time::sleep(QUIET).await;
    assert!(!daemon.served.is_finished(), "the agent waits for BlueZ");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_process_takes_the_name_from_the_daemon() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let thief = rig.bus.connect().await;
    let flags =
        zbus::fdo::RequestNameFlags::REPLACE_EXISTING | zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    let taken = thief.request_name_with_flags(NAME, flags).await;
    assert!(taken.is_err(), "{taken:?}");
    let dbus = zbus::fdo::DBusProxy::new(&thief).await.unwrap();
    let owner = dbus.get_name_owner(NAME.try_into().unwrap()).await.unwrap();
    assert_eq!(
        owner.as_str(),
        rig.daemon.name.unique_name().unwrap().as_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_caller_outside_settings_and_the_bar_is_refused_and_no_surface_is_asked() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    for unit in [OSD.unit, "athanor-control-center.service", SESSIOND.unit] {
        let caller = rig.process(unit).await;
        assert_eq!(
            rig.pair(&caller, PHONE).await,
            "org.freedesktop.DBus.Error.AccessDenied",
            "{unit}"
        );
    }
    let stranger = rig.bus.connect().await;
    assert_eq!(
        rig.pair(&stranger, PHONE).await,
        "org.freedesktop.DBus.Error.AccessDenied"
    );
    assert!(quiet(&mut surface).await, "no surface is asked");
    assert!(rig.paired_nothing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_surface_outside_the_bar_and_osd_is_refused() {
    let rig = Rig::start(WAIT, |_| {}).await;
    for unit in [SETTINGS.unit, "athanor-control-center.service"] {
        let impostor = rig.process(unit).await;
        let attached = impostor
            .call_method(Some(NAME), PATH, Some(NAME), "AttachPrompt", &())
            .await;
        assert_eq!(
            outcome(attached),
            "org.freedesktop.DBus.Error.AccessDenied",
            "{unit}"
        );
    }
    // No surface was attached: a request finds none.
    let settings = rig.process(SETTINGS.unit).await;
    assert_eq!(
        rig.pair(&settings, PHONE).await,
        "os.athanor.Agents1.Error.NoPrompt"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_surface_refuses_an_owner_outside_sessiond_and_draws_nothing() {
    let rig = Rig::start(WAIT, |_| {}).await;
    // A surface whose systemd does not vouch for the owner of the name never attaches.
    let connection = rig.process(BAR.unit).await;
    let doubting = Arc::new(Units::default());
    let mut requests = agents::surface_with(
        &Handle::current(),
        connection.clone(),
        doubting.clone(),
        WAIT,
    );
    until("the surface asked about the owner", || {
        doubting.asked_about(&rig.daemon.name)
    })
    .await;
    let settings = rig.process(SETTINGS.unit).await;
    assert_eq!(
        rig.pair(&settings, PHONE).await,
        "os.athanor.Agents1.Error.NoPrompt"
    );
    // A prompt from any process but the admitted owner is refused before anything is drawn.
    let impostor = rig.process(SESSIOND.unit).await;
    let to = connection.unique_name().unwrap().to_string();
    let asked = impostor
        .call_method(
            Some(to.as_str()),
            PROMPT_PATH,
            Some(PROMPT),
            "Ask",
            &(1u32, "confirm-pair", "Phone", ""),
        )
        .await;
    assert_eq!(outcome(asked), "org.freedesktop.DBus.Error.AccessDenied");
    assert!(quiet(&mut requests).await, "nothing is drawn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_is_asked_first_and_no_or_a_dismissal_pairs_nothing() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    let settings = rig.process(SETTINGS.unit).await;
    // No, then a dismissal: the surface's dropped answer.
    for answer in [Some(false), None] {
        assert_eq!(rig.pair(&settings, PHONE).await, "ok");
        let (prompt, reply) = ask(&mut surface).await;
        assert_eq!(prompt.kind, Kind::Pair);
        assert_eq!(
            (prompt.device.as_str(), prompt.code.as_str()),
            ("Phone", "")
        );
        match answer {
            Some(no) => reply.send(no).unwrap(),
            None => drop(reply),
        }
        // The next request is taken once this one is closed.
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(rig.paired_nothing(), "{:?}", lock(&rig.log).calls);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_answer_in_time_withdraws_the_question_and_pairs_nothing() {
    let rig = Rig::start(Duration::from_millis(300), |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    let settings = rig.process(SETTINGS.unit).await;
    assert_eq!(rig.pair(&settings, PHONE).await, "ok");
    let (prompt, _held) = ask(&mut surface).await;
    match next(&mut surface).await {
        Request::Withdraw(id, reason) => assert_eq!((id, reason), (prompt.id, Reason::Timeout)),
        Request::Ask(..) => panic!("a second prompt"),
    }
    tokio::time::sleep(QUIET).await;
    assert!(rig.paired_nothing());
    // The request is closed: a new one is taken.
    assert_eq!(rig.pair(&settings, PHONE).await, "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn yes_pairs_with_the_adapter_bondable_only_around_pair() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    let settings = rig.process(SETTINGS.unit).await;
    assert_eq!(rig.pair(&settings, PHONE).await, "ok");
    let (question, yes) = ask(&mut surface).await;
    assert_eq!(question.kind, Kind::Pair);
    yes.send(true).unwrap();
    let (digits, same) = ask(&mut surface).await;
    assert_eq!(digits.kind, Kind::ConfirmPasskey);
    assert_eq!(digits.code, "123456");
    same.send(true).unwrap();
    until("the device is connected", || {
        saw(&rig.log, &format!("Connect {PHONE}"))
    })
    .await;
    until("the adapter is closed again", || {
        let calls = lock(&rig.log).calls.clone();
        let at = |what: &str| calls.iter().rposition(|call| call == what);
        at("Pairable false") > at(&format!("Pair {PHONE}"))
    })
    .await;
    let calls = lock(&rig.log).calls.clone();
    let at = |what: &str| calls.iter().position(|call| call == what).expect(what);
    let pair = at(&format!("Pair {PHONE}"));
    let opened = calls[..pair]
        .iter()
        .rposition(|call| call.starts_with("Pairable"))
        .expect("Pairable set before Pair");
    assert_eq!(calls[opened], "Pairable true", "{calls:?}");
    assert!(at("Trusted true") > pair);
    assert_eq!(lock(&rig.log).agent_results, ["ok"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_in_the_bar_pairs_with_no_question() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (prompt, same) = ask(&mut surface).await;
    assert_eq!(prompt.kind, Kind::ConfirmPasskey, "no question first");
    same.send(true).unwrap();
    until("the device is connected", || {
        saw(&rig.log, &format!("Connect {PHONE}"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_shown_again_at_each_key_keeps_its_prompt_and_the_pairing() {
    let rig = Rig::start(WAIT, |log| log.display = vec![fake_bluez::PASSKEY; 3]).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (prompt, _held) = ask(&mut surface).await;
    assert_eq!(
        (prompt.kind, prompt.code.as_str()),
        (Kind::DisplayCode, "123456")
    );
    // Until the requests stop, a second prompt is answered no, as the bar and athanor-osd do.
    let mut again = 0;
    while let Ok(Some(request)) = tokio::time::timeout(QUIET, surface.recv()).await {
        if let Request::Ask(_, no) = request {
            again += 1;
            no.send(false).ok();
        }
    }
    assert_eq!(again, 0, "the code was asked again");
    until("the device is connected", || {
        saw(&rig.log, &format!("Connect {PHONE}"))
    })
    .await;
    assert!(!saw(&rig.log, &format!("CancelPairing {PHONE}")));
    assert_eq!(lock(&rig.log).agent_results, ["ok", "ok", "ok"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_cancelled_while_queued_never_reaches_bluez() {
    let rig = Rig::start(WAIT, |log| {
        log.start_pairable = true;
        log.pairable_delay = Some((false, Duration::from_secs(2)));
    })
    .await;
    // The model's first job, closing the adapter, holds the queue.
    until("the adapter's first write is held", || {
        saw(&rig.log, "Pairable false held")
    })
    .await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    rig.lock.send_replace(Some(true));
    until("the held write ended", || saw(&rig.log, "Pairable false")).await;
    tokio::time::sleep(QUIET).await;
    assert!(rig.paired_nothing(), "{:?}", lock(&rig.log).calls);
    assert!(quiet(&mut surface).await, "nothing is asked");
    // The dropped pairing finished: the next request is taken.
    rig.lock.send_replace(Some(false));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pairing_bluez_fails_after_the_yes_is_withdrawn_as_failed() {
    let rig = Rig::start(WAIT, |log| log.fail_pair = true).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    let (_, yes) = question(&rig, &mut surface).await;
    yes.send(true).unwrap();
    let (digits, same) = ask(&mut surface).await;
    assert_eq!(digits.kind, Kind::ConfirmPasskey);
    same.send(true).unwrap();
    // No prompt is open once the digits are answered: the surface learns of the failure
    // under an id no prompt has.
    match next(&mut surface).await {
        Request::Withdraw(id, reason) => {
            assert_eq!(reason, Reason::Failed);
            assert_ne!(id, digits.id);
        }
        Request::Ask(..) => panic!("a prompt, expected the failure"),
    }
    assert!(!saw(&rig.log, &format!("Connect {PHONE}")));
    // The request is closed: a new one is taken.
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_no_to_the_digits_is_no_failure() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (_, same) = ask(&mut surface).await;
    same.send(false).unwrap();
    until("BlueZ got the agent's refusal", || {
        !lock(&rig.log).agent_results.is_empty()
    })
    .await;
    assert!(quiet(&mut surface).await, "nothing is said of a no");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_to_type_is_withdrawn_as_finished_once_paired() {
    let rig = Rig::start(WAIT, |log| log.display = vec![fake_bluez::PASSKEY]).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (prompt, _held) = ask(&mut surface).await;
    assert_eq!(prompt.kind, Kind::DisplayCode);
    withdrawn(&mut surface, prompt.id, Reason::Finished).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_that_paired_and_did_not_connect_is_withdrawn_as_failed() {
    let rig = Rig::start(WAIT, |log| log.fail_connect = true).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (digits, same) = ask(&mut surface).await;
    same.send(true).unwrap();
    match next(&mut surface).await {
        Request::Withdraw(id, reason) => {
            assert_eq!(reason, Reason::Failed);
            assert_ne!(id, digits.id);
        }
        Request::Ask(..) => panic!("a prompt, expected the failure"),
    }
    assert!(saw(&rig.log, &format!("Connect {PHONE}")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_of_bluez_after_the_lock_is_declined_and_never_asked() {
    let rig = Rig::start(WAIT, |log| {
        log.confirm_delay = Some(Duration::from_millis(500));
    })
    .await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    until("BlueZ pairs", || saw(&rig.log, &format!("Pair {PHONE}"))).await;
    // The pairing is cancelled before BlueZ asks for the six digits.
    rig.lock.send_replace(Some(true));
    until("BlueZ got the agent's answer", || {
        !lock(&rig.log).agent_results.is_empty()
    })
    .await;
    assert_eq!(lock(&rig.log).agent_results, ["org.bluez.Error.Rejected"]);
    assert!(quiet(&mut surface).await, "nothing is asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_code_to_type_is_asked_once_the_old_is_withdrawn() {
    let rig = Rig::start(WAIT, |log| {
        log.display = vec![fake_bluez::PASSKEY, 654_321];
    })
    .await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (old, _held) = ask(&mut surface).await;
    assert_eq!(old.code, "123456");
    withdrawn(&mut surface, old.id, Reason::Cancelled).await;
    let (new, _held) = ask(&mut surface).await;
    assert_eq!((new.kind, new.code.as_str()), (Kind::DisplayCode, "654321"));
    withdrawn(&mut surface, new.id, Reason::Finished).await;
    assert!(!saw(&rig.log, &format!("CancelPairing {PHONE}")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_request_is_busy_and_the_first_goes_on() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    let settings = rig.process(SETTINGS.unit).await;
    assert_eq!(rig.pair(&settings, PHONE).await, "ok");
    let (_, yes) = ask(&mut surface).await;
    // While the question is open, and while the pairing runs.
    assert_eq!(rig.pair(&bar, PHONE).await, "os.athanor.Agents1.Error.Busy");
    yes.send(true).unwrap();
    let (_, same) = ask(&mut surface).await;
    assert_eq!(
        rig.pair(&settings, PHONE).await,
        "os.athanor.Agents1.Error.Busy"
    );
    same.send(true).unwrap();
    until("the first request paired", || {
        saw(&rig.log, &format!("Connect {PHONE}"))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_locked_or_unknown_session_is_refused_and_no_surface_is_asked() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    let settings = rig.process(SETTINGS.unit).await;
    for state in [Some(true), None] {
        rig.lock.send_replace(state);
        tokio::time::sleep(Duration::from_millis(50)).await;
        for caller in [&settings, &bar] {
            assert_eq!(
                rig.pair(caller, PHONE).await,
                "org.freedesktop.DBus.Error.AccessDenied",
                "{state:?}"
            );
        }
    }
    assert!(quiet(&mut surface).await);
    assert!(rig.paired_nothing());
}

/// Opens a question of Settings on `surface` and returns its id.
async fn question(
    rig: &Rig,
    surface: &mut mpsc::Receiver<Request>,
) -> (u32, tokio::sync::oneshot::Sender<bool>) {
    let settings = rig.process(SETTINGS.unit).await;
    assert_eq!(rig.pair(&settings, PHONE).await, "ok");
    let (prompt, reply) = ask(surface).await;
    (prompt.id, reply)
}

async fn withdrawn(surface: &mut mpsc::Receiver<Request>, id: u32, reason: Reason) {
    match next(surface).await {
        Request::Withdraw(withdrawn, why) => assert_eq!((withdrawn, why), (id, reason)),
        Request::Ask(..) => panic!("a prompt, expected the withdrawal of {id}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_question_is_withdrawn_when_the_lock_starts() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    let (id, reply) = question(&rig, &mut surface).await;
    rig.lock.send_replace(Some(true));
    withdrawn(&mut surface, id, Reason::Locked).await;
    // A yes that comes after the withdrawal pairs nothing.
    reply.send(true).ok();
    tokio::time::sleep(QUIET).await;
    assert!(rig.paired_nothing());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_yes_that_meets_the_lock_pairs_nothing() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    let (_, reply) = question(&rig, &mut surface).await;
    // The session is locked and the daemon has not taken the change yet when the yes comes.
    rig.lock.send_if_modified(|locked| {
        *locked = Some(true);
        false
    });
    reply.send(true).unwrap();
    tokio::time::sleep(QUIET).await;
    assert!(rig.paired_nothing(), "{:?}", lock(&rig.log).calls);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_question_is_withdrawn_when_its_device_leaves_or_is_renamed() {
    for leaves in [false, true] {
        let rig = Rig::start(WAIT, |_| {}).await;
        let (_bar, mut surface) = rig.surface(BAR.unit).await;
        let (id, reply) = question(&rig, &mut surface).await;
        if leaves {
            assert!(fake_bluez::remove(&rig.bluez, PHONE).await.unwrap());
        } else {
            fake_bluez::rename(&rig.bluez, PHONE, "Phone 2")
                .await
                .unwrap();
        }
        withdrawn(&mut surface, id, Reason::DeviceGone).await;
        reply.send(true).ok();
        tokio::time::sleep(QUIET).await;
        assert!(rig.paired_nothing(), "leaves: {leaves}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_passkey_is_withdrawn_when_the_lock_starts_and_pairs_nothing() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (bar, mut surface) = rig.surface(BAR.unit).await;
    assert_eq!(rig.pair(&bar, PHONE).await, "ok");
    let (prompt, _held) = ask(&mut surface).await;
    assert_eq!(prompt.kind, Kind::ConfirmPasskey);
    rig.lock.send_replace(Some(true));
    withdrawn(&mut surface, prompt.id, Reason::Locked).await;
    until("BlueZ got the agent's refusal", || {
        !lock(&rig.log).agent_results.is_empty()
    })
    .await;
    assert_ne!(lock(&rig.log).agent_results, ["ok"]);
    tokio::time::sleep(QUIET).await;
    assert!(!saw(&rig.log, &format!("Connect {PHONE}")));
    assert!(!saw(&rig.log, "Trusted true"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_passkey_whose_device_or_surface_leaves_pairs_nothing() {
    for device_leaves in [true, false] {
        let rig = Rig::start(WAIT, |_| {}).await;
        let (bar, mut surface) = rig.surface(BAR.unit).await;
        assert_eq!(rig.pair(&bar, PHONE).await, "ok");
        let (prompt, _held) = ask(&mut surface).await;
        assert_eq!(prompt.kind, Kind::ConfirmPasskey);
        if device_leaves {
            assert!(fake_bluez::remove(&rig.bluez, PHONE).await.unwrap());
            withdrawn(&mut surface, prompt.id, Reason::DeviceGone).await;
        } else {
            bar.close().await.unwrap();
        }
        until("BlueZ got the agent's refusal", || {
            !lock(&rig.log).agent_results.is_empty()
        })
        .await;
        assert_ne!(
            lock(&rig.log).agent_results,
            ["ok"],
            "device leaves: {device_leaves}"
        );
        tokio::time::sleep(QUIET).await;
        assert!(!saw(&rig.log, &format!("Connect {PHONE}")));
        assert!(!saw(&rig.log, "Trusted true"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_whose_surface_leaves_pairs_nothing_and_the_next_goes_to_osd() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (bar, mut bar_requests) = rig.surface(BAR.unit).await;
    let (_osd, mut osd_requests) = rig.surface(OSD.unit).await;
    // The bar is preferred while it is attached.
    let (_, reply) = question(&rig, &mut bar_requests).await;
    assert!(quiet(&mut osd_requests).await);
    bar.close().await.unwrap();
    drop(reply);
    tokio::time::sleep(QUIET).await;
    assert!(rig.paired_nothing());
    // The bar is gone: athanor-osd is asked.
    let (prompt, no) = question(&rig, &mut osd_requests).await;
    assert!(prompt > 0);
    no.send(false).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_that_is_not_an_unpaired_device_is_invalid() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (_bar, mut surface) = rig.surface(BAR.unit).await;
    let settings = rig.process(SETTINGS.unit).await;
    for path in [HEADSET, "/org/bluez/hci0", "/org/bluez/hci0/dev_9", "/"] {
        assert_eq!(
            rig.pair(&settings, path).await,
            "org.freedesktop.DBus.Error.InvalidArgs",
            "{path}"
        );
    }
    assert!(quiet(&mut surface).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_no_surface_a_request_gets_no_prompt_and_bluez_no_pair() {
    let rig = Rig::start(WAIT, |_| {}).await;
    let (osd, _requests) = rig.surface(OSD.unit).await;
    osd.close().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let bar = rig.process(BAR.unit).await;
    for caller in [rig.process(SETTINGS.unit).await, bar] {
        assert_eq!(
            rig.pair(&caller, PHONE).await,
            "os.athanor.Agents1.Error.NoPrompt"
        );
    }
    tokio::time::sleep(QUIET).await;
    assert!(rig.paired_nothing());
}

/// One start of the daemon's agent on `name`, as `main` builds it, against no BlueZ: returns
/// why it stopped.
async fn agent(address: String, units: Arc<Units>, name: Connection) -> String {
    let handle = Handle::current();
    let model = connect(&address).await;
    let (_state, commands, requests) = bluetooth::spawn(&handle, Buses::with(model.clone()));
    commands.send(BluetoothCommand::RegisterAgent).unwrap();
    let objects = mirror::spawn(&handle, model, BLUEZ, Source::Managed(ROOT));
    let (_unlocked, lock) = watch::channel(Some(false));
    let model = Model {
        commands,
        requests,
        objects,
    };
    match serve(&handle, name, units, model, lock, WAIT).await {
        Ok(()) => "stopped".into(),
        Err(err) => err,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_already_taken_leaves_the_daemon_running_and_is_taken_once_free() {
    let bus = Bus::start();
    let squatter = bus.connect().await;
    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    squatter.request_name_with_flags(NAME, flags).await.unwrap();
    let units = Arc::new(Units::default());
    let name = bus.connect().await;
    units.place(&name, SESSIOND.unit);
    let (address, admit) = (bus.address.clone(), units.clone());
    let supervised = tokio::spawn(supervise(name.clone(), move |name| {
        agent(address.clone(), admit.clone(), name)
    }));
    tokio::time::sleep(QUIET).await;
    assert!(
        !supervised.is_finished(),
        "the daemon goes on without its name"
    );
    squatter.release_name(NAME).await.unwrap();
    let dbus = zbus::fdo::DBusProxy::new(&squatter).await.unwrap();
    let daemon = name.unique_name().unwrap().to_string();
    tokio::time::timeout(WAIT, async {
        loop {
            let owner = dbus.get_name_owner(NAME.try_into().unwrap()).await;
            if owner.is_ok_and(|owner| owner.as_str() == daemon) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the agent owns its name once free");
    // The agent serves anew: a request is answered, not refused as from a stopped agent.
    let settings = bus.connect().await;
    units.place(&settings, SETTINGS.unit);
    let device = ObjectPath::try_from(PHONE).unwrap();
    let asked = settings
        .call_method(Some(NAME), PATH, Some(NAME), "PairDevice", &(device,))
        .await;
    assert_eq!(outcome(asked), "org.freedesktop.DBus.Error.InvalidArgs");
    supervised.abort();
}

/// Runs the daemon's agent on a runtime of its own thread, so the test can end it as a kill
/// does: its tasks stop where they are, with no cleanup, and its connections close.
fn killable(
    address: String,
    units: Arc<Units>,
) -> (
    std::sync::mpsc::Receiver<(String, String)>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (names, names_rx) = std::sync::mpsc::channel();
    let (kill, killed) = tokio::sync::oneshot::channel::<()>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let (_lock, lock) = watch::channel(Some(false));
            let daemon = daemon(&address, &units, lock, WAIT).await;
            names
                .send((
                    daemon.name.unique_name().unwrap().to_string(),
                    daemon.model.unique_name().unwrap().to_string(),
                ))
                .unwrap();
            killed.await.ok();
        });
        runtime.shutdown_background();
    });
    (names_rx, kill)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_registers_again_closes_the_adapter_and_the_open_pairing_pairs_nothing() {
    let bus = Bus::start();
    let log = SharedLog::default();
    let bluez = fake_bluez::serve(bus.builder(), &log).await.unwrap();
    let units = Arc::new(Units::default());
    let (names, kill) = killable(bus.address.clone(), units.clone());
    let (_, first_model) = tokio::task::spawn_blocking(move || names.recv().unwrap())
        .await
        .unwrap();
    until("the first agent registered", || {
        lock(&log)
            .registered
            .as_ref()
            .is_some_and(|(sender, _, _)| *sender == first_model)
    })
    .await;
    let surface = bus.connect().await;
    units.place(&surface, BAR.unit);
    let mut requests =
        agents::surface_with(&Handle::current(), surface.clone(), units.clone(), WAIT);
    until("the bar attached", || units.asked_about(&surface)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    // The bar's press starts a pairing, and BlueZ asks for the six digits.
    let device = ObjectPath::try_from(PHONE).unwrap();
    let pressed = surface
        .call_method(Some(NAME), PATH, Some(NAME), "PairDevice", &(device,))
        .await;
    assert_eq!(outcome(pressed), "ok");
    let (prompt, _held) = ask(&mut requests).await;
    assert_eq!(prompt.kind, Kind::ConfirmPasskey);
    until("the adapter is bondable", || saw(&log, "Pairable true")).await;
    kill.send(()).unwrap();
    until("BlueZ's request failed with the daemon", || {
        !lock(&log).agent_results.is_empty()
    })
    .await;
    let before = lock(&log).calls.len();
    let (names, _kill) = killable(bus.address.clone(), units.clone());
    let (_, second_model) = tokio::task::spawn_blocking(move || names.recv().unwrap())
        .await
        .unwrap();
    until("the restart registered again", || {
        lock(&log)
            .registered
            .as_ref()
            .is_some_and(|(sender, _, _)| *sender == second_model)
    })
    .await;
    until("the restart turned Pairable off", || {
        lock(&log).calls[before..]
            .iter()
            .any(|call| call == "Pairable false")
    })
    .await;
    tokio::time::sleep(QUIET).await;
    assert_ne!(lock(&log).agent_results, ["ok"]);
    assert!(!saw(&log, "Trusted true") && !saw(&log, &format!("Connect {PHONE}")));
    drop(bluez);
}
