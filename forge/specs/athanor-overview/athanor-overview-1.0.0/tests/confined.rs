//! The overview's Landlock (doc_overview.md OV16, OV30) under the grants it computes: it reads
//! the desktop entries, icons and dconf database it is granted and nothing else beneath the
//! home directory, writes beneath dconf's runtime directory and its captures' directory
//! alone, where an unlinked capture buffer is made as the compositor client makes one, reads
//! nothing beneath
//! `/proc` (maintainer decision, 2026-11-07), and reaches no TCP socket while Unix sockets
//! still work.
//!
//! Landlock binds the thread that applies it, so the test runs itself again as a child with
//! directories of its own and confines that child's test thread.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;

use athanor_overview::confine;
use athanor_unit::dirs::Dirs;

const CHILD: &str = "ATHANOR_OVERVIEW_CONFINED_CHILD";

#[test]
fn the_confined_overview_reads_and_writes_only_its_grants() {
    let base =
        std::env::temp_dir().join(format!("athanor-overview-confined-{}", std::process::id()));
    fs::remove_dir_all(&base).ok();
    for dir in [
        "home/.config/dconf",
        "home/.icons/hicolor",
        "home/.local/share/applications",
        "home/.local/share/other",
        "runtime/athanor-overview",
    ] {
        fs::create_dir_all(base.join(dir)).expect("mkdir");
    }
    for (file, text) in [
        ("home/.config/dconf/user", "dconf"),
        ("home/.icons/hicolor/icon.svg", "<svg/>"),
        (
            "home/.local/share/applications/app.desktop",
            "[Desktop Entry]",
        ),
        ("home/.local/share/other/x", "other"),
        ("home/secret", "secret"),
    ] {
        fs::write(base.join(file), text).expect("write");
    }
    for dir in ["runtime", "runtime/athanor-overview"] {
        fs::set_permissions(base.join(dir), fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    let out = Command::new(std::env::current_exe().expect("exe"))
        .args(["child", "--exact", "--nocapture", "--test-threads=1"])
        .env(CHILD, &base)
        .env("HOME", base.join("home"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .env("XDG_DATA_DIRS", "/usr/share")
        .env("XDG_RUNTIME_DIR", base.join("runtime"))
        .output()
        .expect("child");
    let result = (
        out.status.success(),
        base.join("runtime/dconf/user").is_file(),
        base.join("home/x").exists(),
        base.join("runtime/stray").exists(),
        base.join("runtime/athanor-overview/stray").exists(),
    );
    // Teardown: a directory already gone is fine.
    fs::remove_dir_all(&base).ok();
    assert_eq!(
        result,
        (true, true, false, false, false),
        "child: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The confined half; it does nothing when the test above did not start it.
#[test]
fn child() {
    let Some(base) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    let home = base.join("home");
    let dirs = Dirs::from_vars("athanor-overview", |name| std::env::var_os(name)).expect("dirs");
    let grants = confine::overview(&dirs, |name| std::env::var_os(name));
    assert_eq!(
        grants.write.len(),
        2,
        "dconf's and the captures': {grants:?}"
    );
    let capture = grants.capture.clone().expect("the captures' directory");
    // Bound before the ruleset: only the connection is refused after it.
    let tcp = TcpListener::bind("127.0.0.1:0").expect("bind before the ruleset");
    let port = tcp.local_addr().expect("address").port();
    grants.apply().expect("confine");

    for path in [
        home.join(".local/share/applications/app.desktop"),
        home.join(".icons/hicolor/icon.svg"),
        home.join(".config/dconf/user"),
    ] {
        fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    }
    fs::write(dirs.runtime.join("dconf/user"), b"x").expect("dconf's flag");
    // A capture buffer, as the compositor client's `shm_file` makes it: created, unlinked, sized.
    let buffer = capture.join("capture-test");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&buffer)
        .expect("a capture buffer");
    fs::remove_file(&buffer).expect("unlinked");
    file.set_len(4096).expect("sized");

    let refused = |path: &Path, error: std::io::Error| {
        assert_eq!(
            error.kind(),
            ErrorKind::PermissionDenied,
            "{}",
            path.display()
        );
    };
    for path in [home.join("secret"), home.join(".local/share/other/x")] {
        match fs::read(&path) {
            Ok(_) => panic!("{} was read", path.display()),
            Err(error) => refused(&path, error),
        }
    }
    for path in ["/proc/self/environ", "/proc/self/cgroup", "/proc/1/environ"] {
        // Never print what was read: it is a process's environment.
        match fs::read(path) {
            Ok(_) => panic!("{path} was read: /proc is not granted"),
            Err(error) => refused(Path::new(path), error),
        }
    }
    for path in [
        home.join("x"),
        dirs.runtime.join("stray"),
        // Beside the captures', where the crash-loop record lives.
        dirs.unit_runtime.join("stray"),
        // The temporary directory, outside the base the test made in it.
        std::env::temp_dir().join(format!("athanor-overview-stray-{}", std::process::id())),
    ] {
        let error = fs::write(&path, b"x").expect_err("a write outside the grants");
        refused(&path, error);
    }

    assert!(
        TcpStream::connect(("127.0.0.1", port)).is_err(),
        "TCP is denied"
    );
    let (mut a, mut b) = UnixStream::pair().expect("a Unix socket pair");
    a.write_all(b"ok").expect("send");
    let mut got = [0; 2];
    b.read_exact(&mut got).expect("receive");
    assert_eq!(&got, b"ok");
}
