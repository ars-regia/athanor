//! What the logind tests share: a private `dbus-daemon`, a fake logind on it, and the main
//! loop's side of the logind thread, a calloop loop woken by the thread's ping.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, IoSlice, IoSliceMut};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs, process};

use athanor_lock::logind::{self, Call, Report};
use calloop::EventLoop;
use nix::sys::socket::{recvmsg, sendmsg, ControlMessage, ControlMessageOwned, MsgFlags};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::sync::Notify;
use zbus::OwnedObjectPath;

/// How long a test waits for anything.
pub const WAIT: Duration = Duration::from_secs(10);

const SESSION: &str = "/org/freedesktop/login1/session/c1";

/// A private bus; dropping it stops the daemon and removes its socket.
pub struct Bus {
    daemon: Child,
    pub address: String,
    dir: PathBuf,
}

impl Bus {
    pub fn start() -> Bus {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = env::temp_dir().join(format!(
            "athanor-lock-{}-{}",
            process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        // A configuration of its own: `--session` reads the host's, which on a system running
        // dbus-broker has no <listen> element, and dbus-daemon refuses to start without one.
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
        // dbus-daemon sends its own READY=1 where NOTIFY_SOCKET is set, which tests/ready.rs sets
        // for the lock's.
        let mut daemon = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--print-address"])
            .arg(format!("--config-file={}", config.display()))
            .env_remove("NOTIFY_SOCKET")
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon on PATH");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().expect("stdout"))
            .read_line(&mut address)
            .expect("address");
        assert!(!address.trim().is_empty(), "dbus-daemon printed no address");
        Bus {
            daemon,
            address: address.trim().to_owned(),
            dir,
        }
    }

    /// Ends the daemon, and with it every connection to it.
    #[allow(dead_code)] // each test binary compiles this module
    pub fn kill(&mut self) {
        self.daemon.kill().expect("kill dbus-daemon");
        self.daemon.wait().expect("reap dbus-daemon");
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        // Test teardown: a daemon that already exited, or a directory already gone, is fine.
        self.daemon.kill().ok();
        self.daemon.wait().ok();
        fs::remove_dir_all(&self.dir).ok();
    }
}

/// What a [`Relay`] does with a new connection.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code)] // each test binary compiles this module
pub enum Way {
    #[default]
    Open,
    /// Closed as soon as it comes.
    Closed,
    /// Kept, and never answered.
    Silent,
}

#[derive(Default)]
struct Taken {
    way: Way,
    /// The client's end of every connection kept, in the order they came.
    clients: Vec<UnixStream>,
}

/// A way to the bus that a test can close, one connection or all, and open again.
#[allow(dead_code)] // each test binary compiles this module
pub struct Relay {
    pub address: String,
    taken: Arc<Mutex<Taken>>,
    /// How many connections reach the bus now.
    open: Arc<AtomicUsize>,
}

#[allow(dead_code)] // each test binary compiles this module
impl Relay {
    pub fn start(bus: &Bus) -> Relay {
        let path = bus.dir.join("relay");
        let listener = UnixListener::bind(&path).expect("bind the relay");
        let relay = Relay {
            address: format!("unix:path={}", path.display()),
            taken: Arc::default(),
            open: Arc::default(),
        };
        let (taken, open, bus) = (relay.taken.clone(), relay.open.clone(), bus.dir.join("bus"));
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let client = client.expect("accept");
                let mut taken = taken.lock().expect("taken");
                if taken.way == Way::Closed {
                    continue;
                }
                taken.clients.push(client.try_clone().expect("clone"));
                if taken.way == Way::Silent {
                    continue;
                }
                let server = UnixStream::connect(&bus).expect("connect to the bus");
                open.fetch_add(1, Ordering::SeqCst);
                let from = client.try_clone().expect("clone");
                let to = server.try_clone().expect("clone");
                let open = open.clone();
                std::thread::spawn(move || {
                    hand_on(&from, &to);
                    open.fetch_sub(1, Ordering::SeqCst);
                });
                std::thread::spawn(move || hand_on(&server, &client));
            }
        });
        relay
    }

    /// How many connections it kept, the ones closed since among them.
    pub fn count(&self) -> usize {
        self.taken.lock().expect("taken").clients.len()
    }

    /// Waits until `count` connections reach the bus.
    pub fn wait_open(&self, count: usize) {
        let deadline = Instant::now() + WAIT;
        while self.open.load(Ordering::SeqCst) != count {
            assert!(Instant::now() < deadline, "not {count} open connections");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Closes the connection that came as number `index`, from 0.
    pub fn close_one(&self, index: usize) {
        // One closed already is as the test wants it.
        self.taken.lock().expect("taken").clients[index]
            .shutdown(Shutdown::Both)
            .ok();
    }

    /// Closes every connection; the next ones go as `way` says.
    pub fn close_all(&self, way: Way) {
        let mut taken = self.taken.lock().expect("taken");
        taken.way = way;
        for client in &taken.clients {
            client.shutdown(Shutdown::Both).ok();
        }
    }
}

/// Copies bytes and descriptors from one stream to the other until either ends, then closes both.
#[allow(dead_code)] // each test binary compiles this module
fn hand_on(from: &UnixStream, to: &UnixStream) {
    let mut bytes = vec![0u8; 65536];
    let mut space = nix::cmsg_space!([RawFd; 8]);
    loop {
        let mut held: Vec<RawFd> = Vec::new();
        let read = {
            let mut into = [IoSliceMut::new(&mut bytes)];
            let flags = MsgFlags::MSG_CMSG_CLOEXEC;
            let Ok(message) = recvmsg::<()>(from.as_raw_fd(), &mut into, Some(&mut space), flags)
            else {
                break;
            };
            for control in message.cmsgs().expect("control messages") {
                if let ControlMessageOwned::ScmRights(received) = control {
                    held.extend(received);
                }
            }
            message.bytes
        };
        let sent = send(to, &bytes[..read], &held);
        for descriptor in held {
            nix::unistd::close(descriptor).expect("close the relay's copy");
        }
        if read == 0 || !sent {
            break;
        }
    }
    // Either may be closed already.
    from.shutdown(Shutdown::Both).ok();
    to.shutdown(Shutdown::Both).ok();
}

/// Sends all of `bytes`, `held` with the first of them; false once the stream has ended.
#[allow(dead_code)] // each test binary compiles this module
fn send(to: &UnixStream, mut bytes: &[u8], held: &[RawFd]) -> bool {
    let mut rights = vec![ControlMessage::ScmRights(held)];
    if held.is_empty() {
        rights.clear();
    }
    while !bytes.is_empty() {
        let part = [IoSlice::new(bytes)];
        let sent = sendmsg::<()>(to.as_raw_fd(), &part, &rights, MsgFlags::MSG_NOSIGNAL, None);
        let Ok(sent) = sent else {
            return false;
        };
        bytes = &bytes[sent..];
        rights.clear();
    }
    true
}

/// What the fake logind was asked.
#[derive(Debug, PartialEq, Eq)]
pub enum Record {
    Inhibit([String; 4]),
    SetLockedHint(bool),
    /// The last copy of an inhibitor's descriptor was closed.
    Released,
    /// The answer to `Emit::Settle`.
    Settled,
}

/// What the fake logind does next: a signal it emits, or its own restart.
#[derive(Clone, Copy)]
#[allow(dead_code)] // each test binary compiles this module
pub enum Emit {
    Lock,
    Unlock,
    /// `false` also ends a refusal of `Inhibit` and `PreparingForSleep`, as the end of a sleep.
    PrepareForSleep(bool),
    /// The fake gives its name up, and a new one takes it on a connection of its own, as a
    /// restarted logind does: another unique name, no hint and no sleep in progress.
    Restart,
    /// Records `Record::Settled` once the bus has handed on every signal emitted before it.
    Settle,
}

/// Why the fake logind refuses a call, by the error's name.
#[derive(Clone, Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.login1")]
#[allow(dead_code)] // each test binary compiles this module
pub enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// A sleep or a shutdown is in progress.
    OperationInProgress(String),
    /// Any other reason.
    AccessDenied(String),
}

/// The session the fake logind names as the user's `Display`.
pub struct Setup {
    /// The session id; empty for a user with no display session.
    pub id: &'static str,
    pub kind: &'static str,
    /// The session belongs to another uid than the test's.
    pub other_uid: bool,
    pub locked_hint: bool,
    pub preparing_for_sleep: bool,
    /// `Inhibit` answers with this error.
    pub refuse_inhibit: Option<Refusal>,
    /// How many calls of `Inhibit` are refused before one is accepted.
    pub refuse_inhibits: u32,
    /// `Inhibit` is refused while a sleep is announced, as logind refuses it.
    pub refuse_in_sleep: bool,
    /// How many calls of `Inhibit` are given an inhibitor only after the lock's `ASK` is over.
    pub late_inhibits: u32,
    /// How many calls of `SetLockedHint` are refused before one is accepted.
    pub refuse_hints: u32,
    /// `SetLockedHint` is recorded and answered once this is notified.
    pub hold_hints: Option<Arc<Notify>>,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            id: "c1",
            kind: "wayland",
            other_uid: false,
            locked_hint: false,
            preparing_for_sleep: false,
            refuse_inhibit: None,
            refuse_inhibits: 0,
            refuse_in_sleep: false,
            late_inhibits: 0,
            refuse_hints: 0,
            hold_hints: None,
        }
    }
}

/// Takes one from `count`; false once it is zero.
fn one_less(count: &AtomicU32) -> bool {
    let less = |count: u32| count.checked_sub(1);
    count
        .try_update(Ordering::Relaxed, Ordering::Relaxed, less)
        .is_ok()
}

struct Manager {
    preparing_for_sleep: bool,
    refuse: Option<Refusal>,
    refusals: AtomicU32,
    refuse_in_sleep: bool,
    late: AtomicU32,
    records: Sender<Record>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    async fn inhibit(
        &self,
        what: String,
        who: String,
        why: String,
        mode: String,
    ) -> Result<zbus::OwnedFd, Refusal> {
        self.records
            .send(Record::Inhibit([what, who, why, mode]))
            .expect("record");
        if let Some(refusal) = &self.refuse {
            return Err(refusal.clone());
        }
        if self.refuse_in_sleep && self.preparing_for_sleep {
            return Err(Refusal::OperationInProgress("asleep".into()));
        }
        if one_less(&self.refusals) {
            return Err(Refusal::AccessDenied("refused by the test".into()));
        }
        if one_less(&self.late) {
            tokio::time::sleep(logind::ASK + Duration::from_millis(300)).await;
        }
        let (mine, theirs) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        mine.set_nonblocking(true).expect("nonblocking");
        let mut mine = tokio::net::UnixStream::from_std(mine).expect("tokio stream");
        let records = self.records.clone();
        tokio::spawn(async move {
            // Nothing is ever written: the read ends when the lock closes its copy.
            let read = mine.read(&mut [0; 1]).await.expect("read");
            assert_eq!(read, 0);
            records.send(Record::Released).ok();
        });
        Ok(std::os::fd::OwnedFd::from(theirs).into())
    }

    #[zbus(property)]
    fn preparing_for_sleep(&self) -> bool {
        self.preparing_for_sleep
    }
}

struct User {
    display: (String, OwnedObjectPath),
}

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl User {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        self.display.clone()
    }
}

struct Session {
    kind: String,
    uid: u32,
    locked_hint: bool,
    refuse_hints: u32,
    hold_hints: Option<Arc<Notify>>,
    records: Sender<Record>,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        self.kind.clone()
    }

    #[zbus(property)]
    fn user(&self) -> (u32, OwnedObjectPath) {
        (
            self.uid,
            OwnedObjectPath::try_from("/org/freedesktop/login1/user/_1").expect("path"),
        )
    }

    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        self.locked_hint
    }

    async fn set_locked_hint(&mut self, locked: bool) -> Result<(), Refusal> {
        self.records
            .send(Record::SetLockedHint(locked))
            .expect("record");
        if let Some(hold) = &self.hold_hints {
            hold.notified().await;
        }
        if self.refuse_hints > 0 {
            self.refuse_hints -= 1;
            return Err(Refusal::AccessDenied("refused by the test".into()));
        }
        self.locked_hint = locked;
        Ok(())
    }
}

/// A logind that owns its name, on a connection of its own.
async fn serve(address: &str, setup: Setup, records: Sender<Record>) -> zbus::Connection {
    let connection = zbus::connection::Builder::address(address)
        .build()
        .await
        .expect("fake logind's connection");
    let me = connection.unique_name().expect("unique name").clone();
    let mine = zbus::fdo::DBusProxy::new(&connection)
        .await
        .expect("bus proxy")
        .get_connection_unix_user(me.as_ref().into())
        .await
        .expect("own uid");
    let server = connection.object_server();
    server
        .at(
            "/org/freedesktop/login1",
            Manager {
                preparing_for_sleep: setup.preparing_for_sleep,
                refuse: setup.refuse_inhibit,
                refusals: setup.refuse_inhibits.into(),
                refuse_in_sleep: setup.refuse_in_sleep,
                late: setup.late_inhibits.into(),
                records: records.clone(),
            },
        )
        .await
        .expect("manager");
    server
        .at(
            "/org/freedesktop/login1/user/self",
            User {
                display: (
                    setup.id.to_owned(),
                    OwnedObjectPath::try_from(if setup.id.is_empty() { "/" } else { SESSION })
                        .expect("path"),
                ),
            },
        )
        .await
        .expect("user");
    server
        .at(
            SESSION,
            Session {
                kind: setup.kind.to_owned(),
                uid: if setup.other_uid {
                    mine.wrapping_add(1)
                } else {
                    mine
                },
                locked_hint: setup.locked_hint,
                refuse_hints: setup.refuse_hints,
                hold_hints: setup.hold_hints,
                records,
            },
        )
        .await
        .expect("session");
    connection
        .request_name("org.freedesktop.login1")
        .await
        .expect("name");
    connection
}

/// A fake logind on a thread and a current-thread runtime of its own.
pub struct Fake {
    pub records: Receiver<Record>,
    emit: UnboundedSender<Emit>,
}

impl Fake {
    /// Returns once the fake owns `org.freedesktop.login1`.
    pub fn start(bus: &Bus, setup: Setup) -> Fake {
        let (records, recorded) = channel();
        let (emit, mut emitted) = unbounded_channel();
        let (ready, started) = channel();
        let address = bus.address.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime");
            runtime.block_on(async move {
                let (id, kind, other_uid) = (setup.id, setup.kind, setup.other_uid);
                let mut connection = serve(&address, setup, records.clone()).await;
                ready.send(()).expect("ready");
                while let Some(next) = emitted.recv().await {
                    let sent = match next {
                        Emit::Lock => signal(&connection, SESSION, "Session", "Lock", &()).await,
                        Emit::Unlock => {
                            signal(&connection, SESSION, "Session", "Unlock", &()).await
                        }
                        Emit::Settle => {
                            let bus = zbus::fdo::DBusProxy::new(&connection).await;
                            bus.expect("bus proxy").get_id().await.expect("an answer");
                            records.send(Record::Settled).expect("record");
                            Ok(())
                        }
                        Emit::Restart => {
                            let name = "org.freedesktop.login1";
                            assert!(connection.release_name(name).await.expect("release"));
                            let setup = Setup {
                                id,
                                kind,
                                other_uid,
                                ..Setup::default()
                            };
                            let next = serve(&address, setup, records.clone()).await;
                            assert_ne!(next.unique_name(), connection.unique_name());
                            connection = next;
                            Ok(())
                        }
                        Emit::PrepareForSleep(start) => {
                            let manager = connection
                                .object_server()
                                .interface::<_, Manager>("/org/freedesktop/login1")
                                .await
                                .expect("manager");
                            let mut state = manager.get_mut().await;
                            state.preparing_for_sleep = start;
                            if !start {
                                state.refuse = None;
                            }
                            drop(state);
                            signal(
                                &connection,
                                "/org/freedesktop/login1",
                                "Manager",
                                "PrepareForSleep",
                                &start,
                            )
                            .await
                        }
                    };
                    sent.expect("emit");
                }
            });
        });
        started.recv_timeout(WAIT).expect("the fake logind started");
        Fake {
            records: recorded,
            emit,
        }
    }

    #[allow(dead_code)] // each test binary compiles this module
    pub fn emit(&self, signal: Emit) {
        self.emit.send(signal).expect("the fake logind runs");
    }

    #[allow(dead_code)] // each test binary compiles this module
    pub fn record(&self) -> Record {
        self.records.recv_timeout(WAIT).expect("a record")
    }
}

async fn signal(
    connection: &zbus::Connection,
    path: &str,
    interface: &str,
    name: &str,
    body: &(impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType),
) -> zbus::Result<()> {
    connection
        .emit_signal(
            None::<zbus::names::BusName<'_>>,
            path,
            format!("org.freedesktop.login1.{interface}").as_str(),
            name,
            body,
        )
        .await
}

/// The main loop's side of the logind thread: a calloop loop with the thread's ping in it.
pub struct Lock {
    event_loop: EventLoop<'static, bool>,
    reports: Receiver<Report>,
    queue: VecDeque<Report>,
    pub calls: UnboundedSender<Call>,
}

impl Lock {
    #[allow(dead_code)] // each test binary compiles this module
    pub fn start(bus: &Bus) -> Lock {
        Lock::at(&bus.address)
    }

    /// As [`Lock::start`], on the bus at `address`.
    pub fn at(address: &str) -> Lock {
        let (ping, source) = calloop::ping::make_ping().expect("ping");
        let event_loop = EventLoop::try_new().expect("event loop");
        event_loop
            .handle()
            .insert_source(source, |_, _, woken: &mut bool| *woken = true)
            .expect("ping source");
        let (sender, reports) = channel();
        let calls = logind::spawn(address, sender, ping).expect("logind thread");
        Lock {
            event_loop,
            reports,
            queue: VecDeque::new(),
            calls,
        }
    }

    /// The next report, read only once the ping has woken the loop.
    pub fn next(&mut self) -> Report {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(report) = self.queue.pop_front() {
                return report;
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .expect("a report within the wait");
            let mut woken = false;
            self.event_loop
                .dispatch(Some(left), &mut woken)
                .expect("dispatch");
            if woken {
                self.queue.extend(self.reports.try_iter());
            }
        }
    }

    /// Answers the probes that came, and waits for none.
    #[allow(dead_code)] // each test binary compiles this module
    pub fn answer_the_probes(&mut self) {
        for report in self.queue.drain(..).chain(self.reports.try_iter()) {
            if let Report::Probe(number) = report {
                self.calls
                    .send(Call::Alive(number))
                    .expect("the logind thread runs");
            }
        }
    }

    /// The next report that is not the battery's and the network's.
    #[allow(dead_code)] // each test binary compiles this module
    pub fn next_but_status(&mut self) -> Report {
        loop {
            match self.next() {
                Report::Status(_) => {}
                report => return report,
            }
        }
    }

    #[allow(dead_code)] // each test binary compiles this module
    pub fn call(&self, call: Call) {
        self.calls.send(call).expect("the logind thread runs");
    }
}
