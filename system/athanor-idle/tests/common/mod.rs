//! A session of its own for a test: a home, compiled schemas and a private `dbus-daemon`.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const SCHEMA: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../forge/specs/athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/",
    "org.athanor.desktop.idle.gschema.xml"
);

/// A session of its own beneath `base`: a home, a runtime directory, compiled schemas and a
/// `dbus-daemon` that activates `dconf-service` with this session's environment.
pub struct Session {
    pub base: PathBuf,
    bus: Child,
    pub address: String,
}

impl Session {
    pub fn start(name: &str) -> Session {
        let base = std::env::temp_dir().join(format!("athanor-idle-{name}-{}", std::process::id()));
        fs::remove_dir_all(&base).ok();
        for dir in ["home/.config", "home/.local/share", "runtime", "schemas"] {
            fs::create_dir_all(base.join(dir)).expect("mkdir");
        }
        fs::set_permissions(
            base.join("runtime"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("chmod");
        fs::copy(
            SCHEMA,
            base.join("schemas/org.athanor.desktop.idle.gschema.xml"),
        )
        .expect("schema");
        let compiled = Command::new("glib-compile-schemas")
            .arg(base.join("schemas"))
            .status()
            .expect("glib-compile-schemas on PATH");
        assert!(compiled.success());
        let config = base.join("bus.conf");
        fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <servicedir>/usr/share/dbus-1/services</servicedir>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/>\
                 </policy></busconfig>",
                base.join("bus").display()
            ),
        )
        .expect("bus.conf");
        // The environment before the bus starts: the dconf-service it activates inherits it, and
        // would otherwise write the database of the user running the test.
        let mut bus = Command::new("dbus-daemon");
        bus.args(["--nofork", "--nopidfile", "--print-address"])
            .arg(format!("--config-file={}", config.display()))
            .stdout(Stdio::piped());
        let mut session = Session {
            bus: Session::env(&base, &mut bus, "")
                .spawn()
                .expect("dbus-daemon on PATH"),
            base,
            address: String::new(),
        };
        BufReader::new(session.bus.stdout.take().expect("stdout"))
            .read_line(&mut session.address)
            .expect("address");
        session.address = session.address.trim().to_owned();
        session
    }

    fn env<'a>(base: &Path, command: &'a mut Command, address: &str) -> &'a mut Command {
        let home = base.join("home");
        command
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_RUNTIME_DIR", base.join("runtime"))
            .env("GSETTINGS_SCHEMA_DIR", base.join("schemas"))
            .env("DBUS_SESSION_BUS_ADDRESS", address)
            .env_remove("GSETTINGS_BACKEND")
            .env_remove("DCONF_PROFILE")
    }

    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut command = Command::new(program);
        Session::env(&self.base, &mut command, &self.address);
        command
    }

    pub fn gsettings(&self, args: &[&str]) -> String {
        let out = self
            .command("gsettings")
            .args(args)
            .output()
            .expect("gsettings on PATH");
        assert!(
            out.status.success(),
            "gsettings {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Teardown: a bus that already exited, or a directory already gone, is fine.
        self.bus.kill().ok();
        self.bus.wait().ok();
        fs::remove_dir_all(&self.base).ok();
    }
}
