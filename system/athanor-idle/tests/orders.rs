//! The real `athanor-idle`, confined by its own `main` as in the session, between a fake logind,
//! a fake notification service and a headless compositor: an order to lock reaches a lock that
//! starts late, is repeated until the session's `LockedHint` is true, and a person reads about
//! one that does not arrive in the language of the system (SD4).
//!
//! The daemon takes the system bus, the system's settings, the catalogues and `/etc/locale.conf`
//! at fixed paths, so each test runs itself again in a user and a mount namespace of its own and
//! mounts its own over them: the host's are neither read nor written. It needs `sway`, as the
//! shell rig's build image has it.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::Session;
use zbus::{Connection, OwnedObjectPath, Variant};

const ALONE: &str = "ATHANOR_IDLE_ORDERS_ALONE";
const SYSTEM_BUS_DIR: &str = "/run/dbus";
const CATALOGUES: &str = "/usr/share/locale";
const LOCALE_CONF: &str = "/etc/locale.conf";
const SCHEMAS: &str = "/usr/share/glib-2.0/schemas";
/// Where else the daemon looks for the system's settings.
const OTHER_SETTINGS: [&str; 3] = ["/etc/dconf", "/run/dconf", "/usr/local/share/glib-2.0"];
const PO: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../forge/specs/athanor-idle/athanor-idle-1.0.0/po/it.po"
);

const LOGIN1: &str = "org.freedesktop.login1";
const MANAGER: &str = "/org/freedesktop/login1";
const MANAGER_INTERFACE: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "/org/freedesktop/login1/session/c1";
const SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";

/// True in the run of the test `name` that has the namespaces; otherwise starts that run and
/// requires that it passed.
fn alone(name: &str) -> bool {
    if std::env::var_os(ALONE).is_some() {
        return true;
    }
    let out = Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount"])
        .arg(std::env::current_exe().expect("exe"))
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(ALONE, "1")
        .output()
        .expect("unshare on PATH");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{name}: {stdout}{stderr}"
    );
    false
}

fn mount(args: &[&str], over: &str) {
    let status = Command::new("mount")
        .args(args)
        .arg(over)
        .status()
        .expect("mount on PATH");
    assert!(status.success(), "mount {args:?} {over}");
}

/// A program stopped when the test ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        // Teardown: a program that already exited is fine.
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// What the fake logind was asked, and what it answers.
#[derive(Default)]
struct State {
    calls: AtomicUsize,
    /// The `LockSession` at which the fake lock is there and sets the hint; 0 for never.
    lock_at: AtomicUsize,
    hint: AtomicBool,
    notices: Mutex<Vec<String>>,
}

/// A signal of the session without a body, as logind sends it for any program's call.
async fn signal(logind: &Connection, member: &str) {
    logind
        .emit_signal(None::<&str>, SESSION, SESSION_INTERFACE, member, &())
        .await
        .expect("a signal of the session");
}

async fn set_hint(logind: &Connection, state: &State, locked: bool) {
    state.hint.store(locked, Ordering::SeqCst);
    let changed = HashMap::from([("LockedHint", Variant::from(locked))]);
    logind
        .emit_signal(
            None::<&str>,
            SESSION,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(SESSION_INTERFACE, changed, Vec::<&str>::new()),
        )
        .await
        .expect("PropertiesChanged");
}

struct FakeManager(Arc<State>);

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeManager {
    async fn lock_session(&self, id: &str, #[zbus(connection)] logind: &Connection) {
        assert_eq!(id, "c1");
        let call = self.0.calls.fetch_add(1, Ordering::SeqCst) + 1;
        signal(logind, "Lock").await;
        if call == self.0.lock_at.load(Ordering::SeqCst) {
            set_hint(logind, &self.0, true).await;
        }
    }
}

struct FakeUser;

#[zbus::interface(name = "org.freedesktop.login1.User")]
impl FakeUser {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        let path = OwnedObjectPath::try_from(SESSION).expect("path");
        ("c1".to_owned(), path)
    }
}

struct FakeSession(Arc<State>);

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl FakeSession {
    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        self.0.hint.load(Ordering::SeqCst)
    }
}

struct FakeNotifications(Arc<State>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl FakeNotifications {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app: &str,
        _replaces: u32,
        _icon: &str,
        summary: String,
        _body: &str,
        _actions: Vec<String>,
        _hints: HashMap<String, zbus::OwnedVariant>,
        _expire: i32,
    ) -> u32 {
        self.0.notices.lock().expect("notices").push(summary);
        1
    }
}

/// The session the daemon runs in. The programs stop before the session's directory goes.
struct World {
    state: Arc<State>,
    logind: Connection,
    _notifications: Connection,
    _daemon: Running,
    _compositor: Running,
    _system_bus: Running,
    session: Session,
}

/// A connection to the private system bus.
fn system() -> zbus::connection::Builder<'static> {
    zbus::connection::Builder::address("unix:path=/run/dbus/system_bus_socket")
}

impl World {
    /// The world with `blank-after` at `blank_after` seconds.
    async fn start(blank_after: u32) -> World {
        World::with(|session| blank(session, blank_after)).await
    }

    /// Starts everything, the daemon last, once `prepare` has made its settings, and with an
    /// environment without a locale, so the daemon takes the system's.
    async fn with(prepare: impl FnOnce(&Session)) -> World {
        let session = Session::start("orders");
        let base = session.base.clone();
        let state = Arc::new(State::default());

        fs::create_dir_all(SYSTEM_BUS_DIR).expect("the mount point of the system bus");
        mount(&["-t", "tmpfs", "tmpfs"], SYSTEM_BUS_DIR);
        // The system's settings are the test's schemas alone.
        let schemas = base.join("schemas");
        mount(&["--bind", schemas.to_str().expect("UTF-8")], SCHEMAS);
        let of_the_machine = OTHER_SETTINGS.iter().filter(|dir| Path::new(dir).is_dir());
        of_the_machine.for_each(|dir| mount(&["-t", "tmpfs", "tmpfs"], dir));
        let config = base.join("system.conf");
        fs::write(
            &config,
            format!(
                "<busconfig><type>session</type>\
                 <listen>unix:path={SYSTEM_BUS_DIR}/system_bus_socket</listen>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>"
            ),
        )
        .expect("system.conf");
        let system_bus = Running(
            Command::new("dbus-daemon")
                .args(["--nofork", "--nopidfile"])
                .arg(format!("--config-file={}", config.display()))
                .spawn()
                .expect("dbus-daemon on PATH"),
        );
        until("the system bus", Duration::from_secs(10), || {
            Path::new(SYSTEM_BUS_DIR).join("system_bus_socket").exists()
        })
        .await;
        let logind = system()
            .serve_at(MANAGER, FakeManager(state.clone()))
            .serve_at("/org/freedesktop/login1/user/self", FakeUser)
            .serve_at(SESSION, FakeSession(state.clone()))
            .name(LOGIN1)
            .build()
            .await
            .expect("the fake logind");
        let notifications = zbus::connection::Builder::address(session.address.as_str())
            .serve_at(
                "/org/freedesktop/Notifications",
                FakeNotifications(state.clone()),
            )
            .name("org.freedesktop.Notifications")
            .build()
            .await
            .expect("the fake notification service");

        let config = base.join("sway.conf");
        fs::write(&config, "output HEADLESS-1 mode 1280x800\n").expect("sway.conf");
        let compositor = Running(
            session
                .command("sway")
                .arg("-c")
                .arg(&config)
                .env("WLR_BACKENDS", "headless")
                .env("WLR_RENDERER", "pixman")
                .env("WLR_LIBINPUT_NO_DEVICES", "1")
                .spawn()
                .expect("sway on PATH"),
        );
        let display = base.join("runtime/wayland-1");
        until("the compositor", Duration::from_secs(20), || {
            display.exists()
        })
        .await;

        prepare(&session);
        let daemon = Running(
            session
                .command(env!("CARGO_BIN_EXE_athanor-idle"))
                .env("WAYLAND_DISPLAY", "wayland-1")
                .env_remove("LANGUAGE")
                .env_remove("LC_ALL")
                .env_remove("LC_MESSAGES")
                .env_remove("LANG")
                .spawn()
                .expect("athanor-idle"),
        );
        let bus = zbus::connection::Builder::address(session.address.as_str())
            .build()
            .await
            .expect("a client");
        let dbus = zbus::fdo::DBusProxy::new(&bus).await.expect("proxy");
        let start = Instant::now();
        while !dbus
            .name_has_owner("org.freedesktop.ScreenSaver".try_into().expect("name"))
            .await
            .expect("the bus")
        {
            assert!(start.elapsed() < Duration::from_secs(20), "athanor-idle");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // From its names to its loop: the rest of the daemon's start.
        tokio::time::sleep(Duration::from_secs(1)).await;
        World {
            state,
            logind,
            _notifications: notifications,
            _daemon: daemon,
            _compositor: compositor,
            _system_bus: system_bus,
            session,
        }
    }

    async fn signal(&self, member: &str) {
        signal(&self.logind, member).await;
    }

    async fn sleep_signal(&self, begins: bool) {
        self.logind
            .emit_signal(
                None::<&str>,
                MANAGER,
                MANAGER_INTERFACE,
                "PrepareForSleep",
                &begins,
            )
            .await
            .expect("PrepareForSleep");
    }

    async fn hint(&self, locked: bool) {
        set_hint(&self.logind, &self.state, locked).await;
    }

    fn calls(&self) -> usize {
        self.state.calls.load(Ordering::SeqCst)
    }

    fn notices(&self) -> Vec<String> {
        self.state.notices.lock().expect("notices").clone()
    }

    /// Waits for the `LockSession` number `calls`, and requires that it is the last so far.
    async fn asked(&self, calls: usize, within: u64) {
        let what = format!("LockSession number {calls}");
        until(&what, Duration::from_secs(within), || self.calls() >= calls).await;
        assert_eq!(self.calls(), calls);
    }

    /// Requires that no `LockSession` comes in the next `secs` seconds.
    async fn quiet(&self, secs: u64, why: &str) {
        let before = self.calls();
        tokio::time::sleep(Duration::from_secs(secs)).await;
        assert_eq!(self.calls(), before, "{why}");
    }
}

fn blank(session: &Session, after: u32) {
    let after = after.to_string();
    session.gsettings(&["set", "org.athanor.desktop.idle", "blank-after", &after]);
}

async fn until(what: &str, limit: Duration, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "not within {limit:?}: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn run(test: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(test);
}

/// The order of another program is asked again until the hint is true; a hint that is true
/// already, and an unlock, are followed by no order. `blank-after` is 0: no blank is in play.
#[test]
fn lock_signals_reach_the_sequence() {
    if !alone("lock_signals_reach_the_sequence") {
        return;
    }
    run(async {
        let world = World::start(0).await;
        world.quiet(3, "nobody ordered a lock").await;

        world.signal("Lock").await;
        world.asked(1, 4).await;
        world.hint(true).await;
        world.quiet(6, "the session is locked").await;
        world.signal("Lock").await;
        world.quiet(3, "a locked session was ordered to lock").await;
        world.hint(false).await;
        world.quiet(3, "a person unlocked").await;

        world.signal("Lock").await;
        world.signal("Unlock").await;
        world.quiet(4, "logind's Unlock ended the order").await;

        // Only logind's own signals count, also one sent to the daemon alone.
        world.signal("Lock").await;
        let other = system().build().await.expect("another program");
        let dbus = zbus::fdo::DBusProxy::new(&other).await.expect("proxy");
        for name in dbus.list_names().await.expect("ListNames") {
            if name.starts_with(':') {
                other
                    .emit_signal(
                        Some(name.as_str()),
                        SESSION,
                        SESSION_INTERFACE,
                        "Unlock",
                        &(),
                    )
                    .await
                    .expect("Unlock from another program");
            }
        }
        world.asked(2, 4).await;
        assert_eq!(world.notices(), Vec::<String>::new());
    });
}

/// The idle order goes out while no lock listens; the lock that starts afterwards gets it.
#[test]
fn the_order_reaches_a_lock_that_starts_late() {
    if !alone("the_order_reaches_a_lock_that_starts_late") {
        return;
    }
    run(async {
        let world = World::start(1).await;
        world.state.lock_at.store(2, Ordering::SeqCst);
        world.asked(1, 12).await;
        world.asked(2, 5).await;
        world.quiet(6, "the session is locked").await;
        assert_eq!(world.notices(), Vec::<String>::new());
    });
}

/// The daemon orders the lock at the schema's time when the user's settings are not read (SD4); a
/// settings file made later is followed.
#[test]
fn the_default_times_hold_when_the_settings_cannot_be_read() {
    if !alone("the_default_times_hold_when_the_settings_cannot_be_read") {
        return;
    }
    run(async {
        let world = World::with(|session| {
            // The schema's own time, one second here.
            let schemas = session.base.join("schemas");
            let schema = schemas.join("org.athanor.desktop.idle.gschema.xml");
            let text = fs::read_to_string(&schema).expect("the schema");
            let short = text.replace("<default>300</default>", "<default>1</default>");
            assert_ne!(text, short, "blank-after's default");
            fs::write(&schema, short).expect("the schema");
            let compiled = Command::new("glib-compile-schemas").arg(&schemas).status();
            assert!(compiled.expect("glib-compile-schemas on PATH").success());
            let user = session.base.join("home/.config/dconf/user");
            fs::create_dir_all(user).expect("a directory in its place");
        })
        .await;
        world.asked(1, 12).await;
        world.hint(true).await;
        world.hint(false).await;
        // A database that can be read, with another time: the seat is idle for that time too.
        let user = world.session.base.join("home/.config/dconf/user");
        fs::remove_dir(user).expect("the directory removed");
        blank(&world.session, 2);
        world.asked(2, 12).await;
    });
}

/// A resume orders the lock the sleep did not see, and leaves alone a session that was locked
/// before the sleep and unlocked at the resume. `blank-after` is 0.
#[test]
fn a_resume_locks_only_a_session_the_sleep_left_open() {
    if !alone("a_resume_locks_only_a_session_the_sleep_left_open") {
        return;
    }
    run(async {
        let world = World::start(0).await;
        world.sleep_signal(true).await;
        world.quiet(4, "a call during the sleep").await;
        world.sleep_signal(false).await;
        world.asked(1, 2).await;
        world.hint(true).await;

        world.sleep_signal(true).await;
        world.hint(false).await;
        world.sleep_signal(false).await;
        world.quiet(4, "the owner has unlocked").await;
    });
}

/// The notice of an idle order, then of another program's, as the notification service receives
/// them, with the system in Italian; `catalogue`: with the package's catalogue installed.
fn notices(catalogue: bool) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("athanor-idle-locale-{}", std::process::id()));
    let messages = dir.join("it/LC_MESSAGES");
    fs::create_dir_all(&messages).expect("mkdir");
    if catalogue {
        // As athanor-idle.spec compiles it, and where it installs it.
        let compiled = messages.join("athanor-idle.mo");
        let status = Command::new("msgfmt")
            .arg("--check")
            .arg(format!("--output-file={}", compiled.display()))
            .arg(PO)
            .status()
            .expect("msgfmt on PATH");
        assert!(status.success(), "msgfmt --check {PO}");
    }
    mount(&["--bind", dir.to_str().expect("UTF-8")], CATALOGUES);
    let conf = dir.join("locale.conf");
    fs::write(&conf, "LANG=it_IT.UTF-8\n").expect("locale.conf");
    mount(&["--bind", conf.to_str().expect("UTF-8")], LOCALE_CONF);

    let mut shown = Vec::new();
    run(async {
        let world = World::start(1).await;
        world.asked(1, 12).await;
        // The outputs come back on, and the order goes on.
        blank(&world.session, 0);
        let within = Duration::from_secs(20);
        until("the first notice", within, || !world.notices().is_empty()).await;
        world.hint(true).await;
        world.hint(false).await;
        world.signal("Lock").await;
        until("the second notice", within, || world.notices().len() > 1).await;
        shown = world.notices();
    });
    fs::remove_dir_all(&dir).ok();
    shown
}

#[test]
fn the_notices_are_in_the_language_of_the_system() {
    if alone("the_notices_are_in_the_language_of_the_system") {
        assert_eq!(
            notices(true),
            [
                "Blocco automatico non riuscito",
                "Lo schermo non si è bloccato"
            ]
        );
    }
}

/// The other half of the proof: with no catalogue installed, nothing else gives the Italian.
#[test]
fn without_the_catalogue_the_notices_are_in_english() {
    if alone("without_the_catalogue_the_notices_are_in_english") {
        assert_eq!(
            notices(false),
            ["Automatic lock failed", "The screen did not lock"]
        );
    }
}
