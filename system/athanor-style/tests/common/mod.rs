//! What the store's tests share: a private home whose dconf database a real dconf service
//! writes, on a private bus, and fixtures compiled by GLib's and dconf's own tools. Never the
//! session's dconf: `HOME` and every `XDG_*` directory point into a temporary directory before
//! the bus starts, since the bus activates dconf's service with its own environment.

#![allow(dead_code)] // each test binary uses its part

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// The repository's schema directory: Athanor's appearance schema and vendor overrides.
pub fn athanor_schemas() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../forge/specs/athanor-system-config/SOURCES/usr/share/glib-2.0/schemas")
}

/// A new empty directory of this test process, under the temporary directory.
pub fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("athanor-style-{name}-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).expect("the old scratch directory removed");
    }
    std::fs::create_dir_all(&dir).expect("the scratch directory");
    dir
}

/// Compiles the schema files `sources` (`.gschema.xml`, `.enums.xml`, `.gschema.override`)
/// into `dir` with `glib-compile-schemas --strict`.
pub fn compile_schemas(dir: &Path, sources: &[PathBuf]) {
    std::fs::create_dir_all(dir).expect("the schema directory");
    for source in sources {
        let name = source.file_name().expect("a file name");
        std::fs::copy(source, dir.join(name))
            .unwrap_or_else(|error| panic!("{}: {error}", source.display()));
    }
    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(dir)
        .status()
        .expect("glib-compile-schemas");
    assert!(status.success(), "glib-compile-schemas: {status}");
}

/// GNOME's installed schemas and Athanor's, with its vendor overrides, as the image compiles
/// them (forge/test/shell/scene.sh does the same).
pub fn system_schemas() -> Vec<PathBuf> {
    let mut sources: Vec<PathBuf> = std::fs::read_dir("/usr/share/glib-2.0/schemas")
        .expect("GNOME's schemas: install gsettings-desktop-schemas")
        .map(|entry| entry.expect("an entry").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "xml"))
        .collect();
    sources.extend(
        std::fs::read_dir(athanor_schemas())
            .expect("Athanor's schemas")
            .map(|entry| entry.expect("an entry").path()),
    );
    sources
}

/// A dconf database at `path`, compiled by `dconf compile` from `keyfile` (groups of
/// `key=value` under `[dir]`) and `locks`, one key path each.
pub fn compile_database(path: &Path, keyfile: &str, locks: &[&str]) {
    let source = path.with_extension("d");
    if source.exists() {
        std::fs::remove_dir_all(&source).expect("the old keyfiles removed");
    }
    std::fs::create_dir_all(source.join("locks")).expect("the keyfile directory");
    std::fs::write(source.join("00-fixture"), keyfile).expect("the keyfile");
    std::fs::write(source.join("locks/00-fixture"), locks.join("\n")).expect("the locks");
    let status = Command::new("dconf")
        .arg("compile")
        .arg(path)
        .arg(&source)
        .status()
        .expect("dconf on PATH");
    assert!(status.success(), "dconf compile: {status}");
}

/// A private home and a private session bus whose dconf service writes there. Dropping it
/// stops the bus.
pub struct Session {
    daemon: Child,
    pub home: PathBuf,
}

impl Session {
    /// Points `HOME` and every `XDG_*` directory of this process into a new directory, makes it
    /// the root of the system's files too, with the system's schemas compiled there and no profile
    /// and no database of the machine's, and only then starts the bus and makes it the session's.
    /// Call it once per test binary, before anything reads the store.
    pub fn start(name: &str) -> Session {
        let home = scratch(name);
        let dirs = [
            ("HOME", home.clone()),
            ("XDG_CONFIG_HOME", home.join("config")),
            ("XDG_DATA_HOME", home.join("data")),
            ("XDG_CACHE_HOME", home.join("cache")),
            ("XDG_STATE_HOME", home.join("state")),
            ("XDG_RUNTIME_DIR", home.join("run")),
            ("XDG_DATA_DIRS", home.join("usr/share")),
            ("XDG_CONFIG_DIRS", home.join("etc")),
        ];
        for (name, dir) in &dirs {
            std::fs::create_dir_all(dir).expect("a directory of the home");
            std::env::set_var(name, dir);
        }
        std::fs::set_permissions(
            home.join("run"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("the runtime directory's mode");
        for name in ["GSETTINGS_SCHEMA_DIR", "GSETTINGS_BACKEND", "DCONF_PROFILE"] {
            std::env::remove_var(name);
        }
        compile_schemas(&home.join("usr/share/glib-2.0/schemas"), &system_schemas());
        athanor_style::dconf::set_system_root(home.clone()).expect("one session");
        let config = home.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <servicedir>/usr/share/dbus-1/services</servicedir>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/>\
                 </policy></busconfig>",
                home.join("bus").display()
            ),
        )
        .expect("bus.conf");
        // The environment set above: dconf's service, which the bus activates, inherits it.
        let mut daemon = Command::new("dbus-daemon")
            .args(["--nofork", "--nopidfile", "--print-address"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon on PATH");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().expect("stdout"))
            .read_line(&mut address)
            .expect("the bus's address");
        assert!(!address.trim().is_empty(), "dbus-daemon printed no address");
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address.trim());
        Session { daemon, home }
    }

    /// The user's database, which dconf's service writes.
    pub fn database(&self) -> PathBuf {
        self.home.join("config/dconf/user")
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Test teardown: a daemon that already exited is fine.
        self.daemon.kill().ok();
        self.daemon.wait().ok();
    }
}

/// `dconf <args>` on the private bus, as another tool runs it; its output, trimmed.
pub fn dconf(args: &[&str]) -> String {
    let output = Command::new("dconf")
        .args(args)
        .output()
        .expect("dconf on PATH");
    assert!(output.status.success(), "dconf {args:?}: {output:?}");
    String::from_utf8(output.stdout)
        .expect("UTF-8")
        .trim()
        .to_owned()
}
