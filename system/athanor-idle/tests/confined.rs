//! The daemon's Landlock (SD17) on a real bus with real dconf: under the grants it computes,
//! a write outside `$XDG_RUNTIME_DIR/athanor-idle` is refused, and what the daemon does still
//! works: `inhibitors.json`, the read of the Power page's store, the times read from the user's
//! database, written through dconf's service and read again when they change, the Wayland socket,
//! the session bus and the ScreenSaver interface, which asks the bus and systemd for a caller's
//! unit and reads nothing under `/proc`; and `InhibitSuspend`, which refuses a caller that is
//! not the portal.
//!
//! Landlock binds the thread that applies it, so the test runs itself again as a child with
//! the environment of a session of its own and confines that child's test thread.

mod common;

use std::fs;
use std::io::ErrorKind;
use std::net::{TcpListener, TcpStream};
use std::os::fd::AsFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use athanor_idle::confine;
use athanor_idle::screensaver;
use athanor_style::dconf::{self, Changes, Store, Value};
use athanor_style::home::Home;
use athanor_style::reader::Keys;
use athanor_sulphur_client::idle::{read_in, user_dir, Key};
use common::Session;
use nix::poll::{poll, PollFd, PollFlags};

const CHILD: &str = "ATHANOR_IDLE_CONFINED_CHILD";
/// What the user manager creates in the home before any unit starts.
const FOLDERS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../forge/specs/athanor-system-services/SOURCES/usr/share/user-tmpfiles.d/",
    "athanor-dconf.conf"
);

const KEYS: [(&str, &str); 2] = [
    ("org.athanor.desktop.idle", "blank-after"),
    ("org.athanor.desktop.idle", "suspend-after-ac"),
];

/// The daemon's store, of a system of the session's own: its schema, and a profile with the
/// user's database, read in `home`. Made before the confinement, which grants no such system;
/// the databases are read at each reading.
fn store(base: &Path, home: &Arc<Home>) -> Store {
    let system = base.join("system");
    for (dir, file, holds) in [
        (
            "usr/share/glib-2.0/schemas",
            "gschemas.compiled",
            fs::read(base.join("schemas/gschemas.compiled")).expect("the schemas"),
        ),
        ("etc/dconf/profile", "user", b"user-db:user\n".to_vec()),
    ] {
        fs::create_dir_all(system.join(dir)).expect("the system");
        fs::write(system.join(dir).join(file), holds).expect("a file of the system's");
    }
    dconf::set_system_root(system).expect("one root");
    Store::beneath(home.clone())
}

#[test]
fn the_confined_daemon_writes_only_its_directory_and_still_works() {
    let session = Session::start("confined");
    let base = &session.base;
    session.gsettings(&["set", "org.athanor.desktop.idle", "suspend-after-ac", "77"]);
    let _wayland =
        std::os::unix::net::UnixListener::bind(base.join("runtime/wayland-test")).expect("bind");

    let out = session
        .command(std::env::current_exe().expect("exe"))
        .args(["child", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, base)
        .output()
        .expect("child");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "child: {}{stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    // The InhibitSuspend of a caller that is not the portal: one warning, with its reason.
    let refused: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("InhibitSuspend refused"))
        .collect();
    assert_eq!(refused.len(), 1, "{stderr}");
    eprintln!("{}", refused[0]);
    // The Inhibit of a caller outside any unit: one warning, with its reason, and an empty id.
    let warned: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("cannot tell the caller's unit"))
        .collect();
    assert_eq!(warned.len(), 1, "{stderr}");
    eprintln!("{}", warned[0]);
    assert_eq!(
        session.gsettings(&["get", "org.athanor.desktop.idle", "blank-after"]),
        "uint32 42"
    );
    assert!(base.join("runtime/athanor-idle/inhibitors.json").is_file());
    assert!(!base.join("outside").exists());
    assert!(!base.join("runtime/stray").exists());
}

/// On a new account the directories of the image's tmpfiles.d file, made before any unit starts,
/// are enough: the daemon reads a time written after its confinement, in dconf's database and in
/// the Power page's store, and is not started again.
#[test]
fn a_time_written_later_on_a_new_account_is_read() {
    let session = Session::start("account");
    let config = session.base.join("home/.config");
    let made = session
        .command("systemd-tmpfiles")
        .args(["--user", "--create", FOLDERS])
        .status()
        .expect("systemd-tmpfiles on PATH");
    assert!(made.success(), "{made}");
    let mut folders: Vec<_> = fs::read_dir(&config)
        .expect("the configuration directory")
        .map(|entry| {
            let entry = entry.expect("an entry");
            let mode = entry.metadata().expect("its mode").permissions().mode();
            (entry.file_name(), mode & 0o7777)
        })
        .collect();
    folders.sort();
    assert_eq!(folders, [("cosmic".into(), 0o700), ("dconf".into(), 0o700)]);

    let out = session
        .command(std::env::current_exe().expect("exe"))
        .args(["account", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, &session.base)
        .output()
        .expect("child");
    assert!(
        out.status.success(),
        "child: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The confined half of the test above; it does nothing when that one did not start it.
#[test]
fn account() {
    let Some(base) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    let home = Arc::new(Home::open());
    let store = store(&base, &home);
    let page = user_dir().expect("the Power page's store");
    // Another program, which the confinement of this thread does not bind.
    let (confined, begin) = std::sync::mpsc::channel();
    let other = std::thread::spawn({
        let page = page.clone();
        move || {
            begin.recv().expect("the confinement");
            fs::create_dir_all(&page).expect("the store");
            fs::write(page.join("screen_off_time"), "Some(60000)").expect("a key");
            let path = "/org/athanor/desktop/idle/blank-after";
            dconf::write_to("user", &[(path, Some(&Value::Whole(42)))]).expect("dconf's service");
        }
    });
    let (_, grants) = confine::daemon(&base.join("runtime"), &home).expect("the grants");
    grants.apply().expect("the confinement");
    confined.send(()).expect("the other program");
    other.join().expect("the times written");
    assert_eq!(read_in(&page).screen_off_time, Key::Millis(60000));
    let Keys { complete, keys } = Keys::read(&store, &KEYS);
    assert!(complete, "the user's database is read");
    let blank = keys.into_iter().next().flatten().expect("the schema");
    assert_eq!(blank.value, Value::Whole(42));
}

/// The confined half; it does nothing when the first test did not start it.
#[test]
fn child() {
    let Some(base) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    let runtime = base.join("runtime");
    // The Power page's store, beneath this session's XDG_CONFIG_HOME.
    athanor_unit::journal::init();
    let page = user_dir().expect("the Power page's store");
    fs::create_dir_all(&page).expect("mkdir");
    fs::write(page.join("screen_off_time"), "Some(60000)").expect("store");
    let tcp = TcpListener::bind("127.0.0.1:0").expect("tcp");

    let home = Arc::new(Home::open());
    let store = store(&base, &home);
    let (dir, grants) = confine::daemon(&runtime, &home).expect("grants");
    assert_eq!(grants.write.len(), 1, "athanor-idle's: {grants:?}");
    fs::create_dir_all(runtime.join("dconf")).expect("dconf's runtime directory");
    grants.apply().expect("confine");
    eprintln!("grants: {grants:?}");

    let refused = |path: &Path| {
        let error = fs::write(path, b"x").expect_err("a write outside the grants");
        assert_eq!(
            error.kind(),
            ErrorKind::PermissionDenied,
            "{}",
            path.display()
        );
    };
    refused(&base.join("outside"));
    refused(&runtime.join("stray"));
    refused(&runtime.join("dconf/stray"));
    refused(&page.join("screen_off_time"));
    let error = TcpStream::connect(tcp.local_addr().expect("addr")).expect_err("TCP");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied);

    // /proc is not granted: nothing of another process, or of this one, is read there.
    for path in ["/proc/self/environ", "/proc/self/cgroup"] {
        let error = fs::read(path).expect_err("/proc is not granted");
        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{path}");
    }
    assert_eq!(read_in(&page).screen_off_time, Key::Millis(60000));
    UnixStream::connect(runtime.join("wayland-test")).expect("the Wayland socket");

    // The user's database, read, then written through dconf's service, which is seen.
    let changes = Changes::beneath(home.clone(), "dconf".into()).expect("a watch");
    let keys = || {
        let Keys { complete, keys } = Keys::read(&store, &KEYS);
        assert!(complete, "the user's database is read");
        let value = |key: Option<dconf::Key>| key.expect("the schema").value;
        keys.into_iter().map(value).collect::<Vec<_>>()
    };
    assert_eq!(keys()[1], Value::Whole(77));
    let path = "/org/athanor/desktop/idle/blank-after";
    dconf::write_to("user", &[(path, Some(&Value::Whole(42)))]).expect("dconf's service");
    let mut ready = [PollFd::new(changes.as_fd(), PollFlags::POLLIN)];
    assert_eq!(poll(&mut ready, 30_000u16), Ok(1), "the change is not seen");
    assert!(changes.take().expect("the change"));
    assert_eq!(keys(), [Value::Whole(42), Value::Whole(77)]);

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async {
            let bus = zbus::Connection::session().await.expect("the session bus");
            let dbus = zbus::fdo::DBusProxy::new(&bus).await.expect("proxy");
            dbus.get_id().await.expect("GetId");

            // The ScreenSaver interface keeps its table in inhibitors.json (SN7).
            let query = zbus::Connection::session()
                .await
                .expect("the query connection");
            // The test has no system bus: a second session connection stands in, where no
            // systemd answers.
            let system = zbus::Connection::session()
                .await
                .expect("the stand-in system connection");
            let (_hold, _end) =
                screensaver::serve(&bus, &query, &system, dir.join("inhibitors.json"))
                    .await
                    .expect("the ScreenSaver interface");
            let client = zbus::Connection::session().await.expect("a client");
            let reply = client
                .call_method(
                    Some(screensaver::NAME),
                    screensaver::PATHS[0],
                    Some(screensaver::NAME),
                    "Inhibit",
                    &("app", "confined"),
                )
                .await
                .expect("Inhibit");
            let _cookie: u32 = reply.body().deserialize().expect("a cookie");
            let saved = fs::read_to_string(dir.join("inhibitors.json")).expect("inhibitors.json");
            assert!(saved.contains("confined"), "{saved}");
            // The private bus has no systemd to name the caller's unit: the id is empty, and
            // the journal says why (the parent reads it).
            assert!(saved.contains(r#""app_id":"""#), "{saved}");

            // The test child is not the portal: InhibitSuspend is refused and adds nothing.
            let error = client
                .call_method(
                    Some(screensaver::IDLE_NAME),
                    screensaver::IDLE_PATH,
                    Some(screensaver::IDLE_NAME),
                    "InhibitSuspend",
                    &("org.example.App", "not the portal"),
                )
                .await
                .expect_err("InhibitSuspend from a peer that is not the portal");
            assert!(error.to_string().contains("AccessDenied"), "{error}");
            let saved = fs::read_to_string(dir.join("inhibitors.json")).expect("inhibitors.json");
            assert!(!saved.contains("not the portal"), "{saved}");
        });
}
