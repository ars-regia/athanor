//! The lock's start opens no settings file before a lock is asked for (LP14). The real program
//! runs with a home of its own, never the user's, and no bus, so nothing asks it for a lock here:
//! that the variant is read after the request is `screen`'s test,
//! `a_lock_is_asked_for_before_the_variant_is_read`.

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use nix::errno::Errno;
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify};

/// How long a start may take to connect to the compositor.
const WAIT: Duration = Duration::from_secs(60);

/// The settings files of a home: the user's database, profile and schemas.
const FILES: [&str; 3] = [
    "config/dconf/user",
    "run/dconf/profile",
    "data/glib-2.0/schemas/gschemas.compiled",
];

/// Whether the lock, started in the home `home`, connects to the compositor within [`WAIT`].
fn connects(home: &Path) -> bool {
    let run = home.join("run");
    fs::create_dir_all(&run).expect("the runtime directory");
    fs::set_permissions(&run, fs::Permissions::from_mode(0o700)).expect("its mode");
    let compositor = UnixListener::bind(run.join("wayland-test")).expect("the socket");
    compositor.set_nonblocking(true).expect("nonblocking");
    let nowhere = format!("unix:path={}", run.join("no-bus").display());
    let mut lock = Command::new(env!("CARGO_BIN_EXE_athanor-lock"))
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_RUNTIME_DIR", &run)
        .env("WAYLAND_DISPLAY", "wayland-test")
        .env("GSETTINGS_BACKEND", "dconf")
        .env("DBUS_SESSION_BUS_ADDRESS", &nowhere)
        .env("DBUS_SYSTEM_BUS_ADDRESS", &nowhere)
        .env_remove("DCONF_PROFILE")
        .env_remove("GSETTINGS_SCHEMA_DIR")
        .stdin(Stdio::null())
        .spawn()
        .expect("athanor-lock");
    let deadline = Instant::now() + WAIT;
    let connected = loop {
        match compositor.accept() {
            Ok(_) => break true,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            Err(error) => panic!("accept: {error}"),
        }
        if Instant::now() > deadline || lock.try_wait().expect("the lock's status").is_some() {
            break false;
        }
        thread::sleep(Duration::from_millis(20));
    };
    // One that already ended is fine.
    lock.kill().ok();
    lock.wait().expect("the lock reaped");
    connected
}

/// The compositor has the lock's connection before any settings file is opened.
#[test]
fn the_start_opens_no_settings_file() {
    let home = env::temp_dir().join(format!("athanor-lock-order-{}", process::id()));
    let opened = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC).expect("inotify");
    for file in FILES {
        let path = home.join(file);
        fs::create_dir_all(path.parent().expect("a parent")).expect("the directory");
        fs::write(&path, "").expect("the file");
        opened
            .add_watch(&path, AddWatchFlags::IN_OPEN)
            .expect("the watch");
    }
    assert!(connects(&home), "the start");
    let events = opened.read_events();
    // The watch does see an open.
    fs::read(home.join(FILES[0])).expect("the file read");
    let seen = opened.read_events();
    fs::remove_dir_all(&home).expect("the home removed");
    assert_eq!(events.map(|events| events.len()), Err(Errno::EAGAIN));
    assert_eq!(seen.map(|events| events.len()), Ok(1));
}
