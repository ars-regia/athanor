//! The daemon's Landlock (BR1, NC3) under the grants of `athanor_shelld::confine`: nothing under
//! `/proc` is read, not even this process's environment, a write beneath the configuration
//! directory and the do-not-disturb state's beneath the state directory succeed, a write outside
//! the state and configuration directories is refused, and the bar is still admitted, through
//! the bus and systemd alone (issue #1047), and `apps/` removed is made and watched again. A
//! configuration directory reached through a link the user could have put there is refused
//! before anything is confined.
//!
//! Landlock binds the thread that applies it, so the test runs itself again as a child and
//! confines that child's test thread. The buses and the daemon start first, since dbus-daemon
//! opens `/dev/null`; the runtime runs every task on that one thread, so the call and its
//! admission run confined.

mod common;

use std::env;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::time::{Duration, Instant};

use athanor_shelld::rules::{self, Group};
use athanor_shelld::server::PRIVATE_PATH;
use athanor_shelld::wire::WireNotification;
use athanor_sulphur_client::store::Store;
use athanor_sulphur_client::{import, keyboard};
use common::{applies, public, Bus, APP, BAR};
use zbus::Proxy;

const CHILD: &str = "ATHANOR_SHELLD_CONFINED_CHILD";
const APPS_CHILD: &str = "ATHANOR_SHELLD_CONFINED_APPS_CHILD";
const RAN: &str = "the confined child ran";

#[test]
fn the_confined_daemon_reads_nothing_under_proc_and_still_admits_the_bar() {
    let mut child = Command::new(env::current_exe().expect("exe"));
    child.args(["child", "--exact", "--nocapture", "--test-threads=1"]);
    let out = child.env(CHILD, "1").output().expect("child");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "child: {}{stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(stderr.contains(RAN), "{stderr}");
}

/// The confined half; it does nothing when the test above did not start it.
#[test]
fn child() {
    if env::var_os(CHILD).is_none() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let bus = Bus::start("confined");
    let granted = bus.config_dir();
    fs::create_dir_all(&granted).expect("config dir");
    let _daemon = runtime.block_on(bus.daemon(BAR));
    let store = Store::at(bus.dir.join("store"));
    let keyboard_dir = store
        .sub(keyboard::DIR)
        .dir_for_confinement()
        .expect("keyboard dir");
    let record = "schema = 1\nfrom = \"cosmic\"\n[families]\nkeyboard = \"absent\"\n";
    fs::write(bus.dir.join("store").join(import::RECORD), record).expect("the import's record");
    athanor_shelld::confine(&bus.dir.join("state"), &granted, &keyboard_dir)
        .expect("Landlock must be enforced, not skipped");

    // LN9's seed writes the keyboard's file beneath its grant, and no other file of the store
    // (ADR-0150 point 2, TM3).
    let system = keyboard::System {
        layout: "it".into(),
        ..keyboard::System::default()
    };
    let seeded = keyboard::seed(&Store::at(keyboard_dir.clone()), &system);
    assert!(seeded.expect("the seed beneath its grant"));
    assert!(keyboard_dir.join(keyboard::FILE).is_file());
    let store_dir = keyboard_dir.parent().expect("the store's directory");
    // The store's root is read, for the import's record, and never written (2026-12-20).
    let recorded = import::recorded(&Store::at(store_dir.to_owned()), "keyboard");
    assert_eq!(
        recorded.expect("the record beneath the read grant"),
        Some("absent")
    );
    for name in ["bindings.toml", import::RECORD] {
        let error = fs::write(store_dir.join(name), "x").expect_err(name);
        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{name}: {error}");
    }

    // /proc is not granted: nothing of another process, or of this one, is read there. A read
    // that succeeds is not printed: the environment can hold tokens.
    for path in ["/proc/self/environ", "/proc/self/cgroup"] {
        match fs::read(path) {
            Ok(_) => panic!("{path} is readable: /proc is granted"),
            Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{path}: {error}"),
        }
    }
    let error = fs::write(bus.dir.join("outside"), "x").expect_err("outside the state directory");
    assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{error}");
    // The daemon's own writer: a temporary file, a rename and the directory's fsync, in `apps/`.
    let app = Group::parse("org.example.App").expect("an application id");
    rules::set_rule(&granted, &app, "popups", "false")
        .expect("a write beneath the configuration directory");
    assert!(app.path(&granted).is_file());
    let config = bus.dir.join("config");
    for elsewhere in [config.join("autostart.desktop"), config.join("athanor/other.toml")] {
        let error = fs::write(&elsewhere, "x").expect_err("elsewhere in ~/.config");
        assert_eq!(error.kind(), ErrorKind::PermissionDenied, "{elsewhere:?}: {error}");
    }

    runtime.block_on(async {
        let proxy = Proxy::new(
            &bus.client().await,
            "org.freedesktop.Notifications",
            PRIVATE_PATH,
            "os.athanor.Notifications1",
        )
        .await
        .expect("proxy");
        let (_dnd, listed) = proxy
            .call::<_, _, (bool, Vec<WireNotification>)>("List", &())
            .await
            .expect("the bar is admitted without /proc");
        assert!(listed.is_empty());
        // The do-not-disturb state, written by a temporary file and a rename, then removed.
        let switch = bus.dir.join("state/do-not-disturb");
        for on in [true, false] {
            proxy
                .call::<_, _, ()>("SetDoNotDisturb", &(on,))
                .await
                .expect("a write beneath the state directory");
            assert_eq!(switch.is_file(), on);
        }
    });
    eprintln!("{RAN}");
}

/// NC5 under the grants of NC3: `apps/` removed while the daemon runs confined is made again
/// beneath the granted directory and watched again, by the daemon or by hand, and a hand edit in
/// it applies. The directory itself removed ends the daemon instead (`tests/rules.rs`).
#[test]
fn a_removed_applications_rules_directory_is_watched_again_while_confined() {
    let mut child = Command::new(env::current_exe().expect("exe"));
    child.args(["apps_child", "--exact", "--nocapture", "--test-threads=1"]);
    let out = child.env(APPS_CHILD, "1").output().expect("child");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "child: {}{stderr}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(stderr.contains(RAN), "{stderr}");
}

/// The confined half of the test above; it does nothing when that test did not start it.
#[test]
fn apps_child() {
    if env::var_os(APPS_CHILD).is_none() {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let bus = Bus::start("confined-apps");
    let granted = bus.config_dir();
    let apps = granted.join("apps");
    fs::create_dir_all(&apps).expect("config dir");
    let _daemon = runtime.block_on(bus.daemon(APP));
    let keyboard_dir = bus.dir.join("keyboard");
    fs::create_dir_all(&keyboard_dir).expect("keyboard dir");
    athanor_shelld::confine(&bus.dir.join("state"), &granted, &keyboard_dir)
        .expect("Landlock must be enforced, not skipped");
    runtime.block_on(async {
        let public = public(&bus.client().await).await;
        fs::remove_dir_all(&apps).expect("remove apps/ beneath the grant");
        let removed = Instant::now();
        while !apps.is_dir() {
            assert!(removed.elapsed() < Duration::from_secs(1), "not made again");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let rule = apps.join("foo.conf");
        applies(&public, &rule, "allowed=false\n", false).await;
        fs::remove_dir_all(&apps).expect("remove");
        fs::create_dir(&apps).expect("made again by hand");
        applies(&public, &rule, "allowed=true\n", true).await;
    });
    eprintln!("{RAN}");
}

/// NC3, as amended for #1941: the configuration directory is held as `owned_dir` checks it, so a
/// `~/.config` that links into a directory the user writes is refused, the refusal names the
/// link, and nothing is confined (the daemon then exits, `main`).
#[test]
fn a_configuration_directory_through_a_user_s_link_is_refused_and_named() {
    let dir = env::temp_dir().join(format!("athanor-shelld-config-link-{}", std::process::id()));
    let (state, real, link) = (dir.join("state"), dir.join("dotfiles"), dir.join("config"));
    fs::create_dir_all(&state).expect("state");
    fs::create_dir_all(real.join("athanor/notifications")).expect("real");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    // Run as root (the shell rig), a holder root alone writes has its links followed: writable by
    // its group, it is no longer root's alone, as a user's own directory never is.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o770)).expect("chmod");
    let error = athanor_shelld::confine(&state, &link.join("athanor/notifications"), &state)
        .expect_err("a link in a directory the user writes");
    let shown = error.to_string();
    // Test teardown: a directory already gone is fine.
    fs::remove_dir_all(&dir).ok();
    assert!(shown.contains("passes through"), "{shown}");
    assert!(shown.contains(&link.display().to_string()), "{shown}");
}
