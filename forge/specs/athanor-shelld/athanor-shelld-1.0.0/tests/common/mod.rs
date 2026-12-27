//! A private dbus-daemon per test, and fakes of the user's and the system's systemd that put the
//! test process in a unit as the main process of its service.

#![allow(dead_code)] // each test file uses part of it

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, process};

use athanor_shelld::sender::{BAR as BAR_SERVICE, SETTINGS as SETTINGS_SERVICE};
use athanor_shelld::server::{self, Config, Running};
use zbus::connection::Builder;
use zbus::object_server::InterfaceRef;
use zbus::Connection;
use zbus::{Fd, OwnedObjectPath, Proxy, Variant};

pub const BAR: &str = BAR_SERVICE.unit;
pub const SETTINGS: &str = SETTINGS_SERVICE.unit;
pub const APP: &str = "app-athanor-foo@0123.service";

pub struct Bus {
    daemon: Child,
    name: String,
    pub address: String,
    pub dir: PathBuf,
}

impl Bus {
    pub fn start(name: &str) -> Bus {
        let dir = env::temp_dir().join(format!("athanor-shelld-{name}-{}", process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile", "--print-address"])
            .arg(format!("--address=unix:path={}", dir.join("bus").display()))
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().expect("stdout"))
            .read_line(&mut address)
            .expect("address");
        Bus {
            daemon,
            name: name.to_owned(),
            address: address.trim().to_owned(),
            dir,
        }
    }

    pub fn builder(&self) -> Builder<'static> {
        Builder::address(self.address.as_str())
    }

    pub async fn client(&self) -> Connection {
        self.builder().build().await.expect("client")
    }

    /// A daemon whose user systemd places this test process in `unit`, with its state under the
    /// bus directory.
    pub async fn daemon(&self, unit: &str) -> Daemon {
        self.daemon_asking(unit, self).await
    }

    /// Stops the bus daemon: its socket stays open and nothing is answered.
    pub fn freeze(&self) {
        let pid = self.daemon.id().to_string();
        assert!(Command::new("kill")
            .args(["-STOP", &pid])
            .status()
            .expect("kill")
            .success());
    }

    /// As `daemon`, but its query connection is on `query`'s bus.
    pub async fn daemon_asking(&self, unit: &str, query: &Bus) -> Daemon {
        let system_bus = Bus::start(&format!("{}-system", self.name));
        let system = fake_systemd(&system_bus, &user_service(self), process::id()).await;
        let mut daemon = self
            .daemon_on(unit, query, Some(system_bus.address.clone()))
            .await;
        daemon._systemd.push(system);
        daemon._system_bus = Some(system_bus);
        daemon
    }

    /// As `daemon`, but the system bus is at `address`, which may answer nothing yet.
    pub async fn daemon_on(&self, unit: &str, query: &Bus, address: Option<String>) -> Daemon {
        let systemd = fake_systemd(self, unit, process::id()).await;
        let state_dir = self.dir.join("state");
        fs::create_dir_all(&state_dir).expect("state dir");
        let running = server::start(
            self.builder(),
            query.builder(),
            Config {
                state_dir,
                config_dir: self.config_dir(),
                system_address: address,
            },
        )
        .await
        .expect("daemon");
        Daemon {
            running,
            _systemd: vec![systemd],
            _system_bus: None,
        }
    }

    /// The daemon's configuration directory (NC5), beneath the bus directory, where `config`
    /// stands for `~/.config`.
    pub fn config_dir(&self) -> PathBuf {
        self.dir.join("config/athanor/notifications")
    }

    /// The address `Bus::start(name)` will listen on, before it does.
    pub fn planned_address(name: &str) -> String {
        let dir = env::temp_dir().join(format!("athanor-shelld-{name}-{}", process::id()));
        format!("unix:path={}", dir.join("bus").display())
    }

    /// Gives the system bus the user's and the system's systemd, as `daemon` does.
    pub async fn systemd_for(&self, user_bus: &Bus) -> Connection {
        fake_systemd(self, &user_service(user_bus), process::id()).await
    }
}

/// A running daemon and the fakes it asks; dropped together.
pub struct Daemon {
    running: Running,
    pub _systemd: Vec<Connection>,
    _system_bus: Option<Bus>,
}

impl Daemon {
    /// What the daemon's `main` does as it stops.
    pub fn save_history(&self) {
        self.running.save_history();
    }

    /// From now on the user's systemd places every pidfd in `unit`. An identity already proven
    /// for a sender's name stays as it was (NC4); an admission asks again at each call. The unit
    /// runs Settings' executable when it is Settings', else the bar's.
    pub async fn place_in(&self, unit: &str) {
        let exec = if unit == SETTINGS {
            SETTINGS_SERVICE.exec
        } else {
            BAR_SERVICE.exec
        };
        self.place(unit, exec).await;
    }

    /// The unit's service, whose main process the user's systemd does not tell while a `get_mut` of
    /// it is held.
    pub async fn service(&self) -> InterfaceRef<FakeService> {
        self._systemd[0]
            .object_server()
            .interface(UNIT_PATH)
            .await
            .expect("the unit's service")
    }

    /// As `place_in`, the unit running `exec`.
    pub async fn place(&self, unit: &str, exec: &str) {
        let service = self.service().await;
        service.get_mut().await.exec = exec.into();
        let file = self._systemd[0]
            .object_server()
            .interface::<_, FakeUnit>(UNIT_PATH)
            .await
            .expect("the unit");
        file.get_mut().await.unit = unit.into();
        let manager = self._systemd[0]
            .object_server()
            .interface::<_, FakeManager>("/org/freedesktop/systemd1")
            .await
            .expect("the user's systemd");
        manager.get_mut().await.unit = unit.into();
    }

    /// How many times the user's systemd was asked which unit a pidfd is in.
    pub async fn asked(&self) -> u32 {
        let manager = self._systemd[0]
            .object_server()
            .interface::<_, FakeManager>("/org/freedesktop/systemd1")
            .await
            .expect("the user's systemd");
        let asked = manager.get().await.asked;
        asked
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

const UNIT_PATH: &str = "/org/freedesktop/systemd1/unit/x";

/// A systemd's manager that places every pidfd in `unit`, or answers an error while `unit` is
/// [`NO_UNIT`], and counts the questions.
struct FakeManager {
    unit: String,
    asked: u32,
}

/// The unit of a manager that answers every question with an error.
pub const NO_UNIT: &str = "";

#[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
impl FakeManager {
    #[zbus(name = "GetUnitByPIDFD")]
    fn get_unit_by_pidfd(
        &mut self,
        _pidfd: Fd<'_>,
    ) -> zbus::fdo::Result<(OwnedObjectPath, String, Vec<u8>)> {
        self.asked = self.asked.saturating_add(1);
        if self.unit == NO_UNIT {
            return Err(zbus::fdo::Error::Failed("no unit".into()));
        }
        let path = OwnedObjectPath::try_from(UNIT_PATH).expect("path");
        Ok((path, self.unit.clone(), Vec::new()))
    }
}

/// The unit's service, as a unit file in the image defines it, whose main process is `pid`,
/// running `exec`.
pub struct FakeService {
    pid: u32,
    exec: String,
}

#[zbus::interface(name = "org.freedesktop.systemd1.Service")]
impl FakeService {
    #[zbus(property, name = "MainPID")]
    fn main_pid(&self) -> u32 {
        self.pid
    }

    #[zbus(property, name = "ExecStart")]
    #[allow(clippy::type_complexity)]
    fn exec_start(&self) -> Vec<(String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32)> {
        vec![(
            self.exec.clone(),
            vec![self.exec.clone()],
            false,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        )]
    }
}

/// The unit's file, in the image's directory.
struct FakeUnit {
    unit: String,
}

#[zbus::interface(name = "org.freedesktop.systemd1.Unit")]
impl FakeUnit {
    #[zbus(property, name = "FragmentPath")]
    fn fragment_path(&self) -> String {
        format!("/usr/lib/systemd/user/{}", self.unit)
    }

    #[zbus(property, name = "DropInPaths")]
    fn drop_in_paths(&self) -> Vec<String> {
        Vec::new()
    }
}

/// A systemd on `bus` that places every pidfd in `unit`, whose main process is `pid`. This
/// process owns its name, so it is that main process too: on the session bus the user's
/// systemd, on the stand-in for the system bus the system's.
async fn fake_systemd(bus: &Bus, unit: &str, pid: u32) -> Connection {
    let c = bus.client().await;
    let server = c.object_server();
    let manager = FakeManager {
        unit: unit.into(),
        asked: 0,
    };
    server
        .at("/org/freedesktop/systemd1", manager)
        .await
        .expect("manager");
    server
        .at(
            UNIT_PATH,
            FakeService {
                pid,
                exec: BAR_SERVICE.exec.into(),
            },
        )
        .await
        .expect("service");
    server
        .at(UNIT_PATH, FakeUnit { unit: unit.into() })
        .await
        .expect("unit");
    c.request_name("org.freedesktop.systemd1")
        .await
        .expect("name");
    c
}

/// `user@<uid>.service` of the user who owns `bus`'s directory: this process's.
fn user_service(bus: &Bus) -> String {
    let uid = fs::metadata(&bus.dir).expect("bus directory").uid();
    format!("user@{uid}.service")
}

pub async fn proxy(
    conn: &Connection,
    path: &'static str,
    interface: &'static str,
) -> Proxy<'static> {
    Proxy::new(conn, server::NOTIFICATIONS_NAME, path, interface)
        .await
        .expect("proxy")
}

pub async fn public(conn: &Connection) -> Proxy<'static> {
    proxy(
        conn,
        server::NOTIFICATIONS_PATH,
        "org.freedesktop.Notifications",
    )
    .await
}

pub async fn notify(proxy: &Proxy<'_>, summary: &str) -> u32 {
    let hints: HashMap<&str, Variant<'_>> = HashMap::new();
    proxy
        .call(
            "Notify",
            &(
                "app",
                0u32,
                "",
                summary,
                "",
                Vec::<&str>::new(),
                hints,
                -1i32,
            ),
        )
        .await
        .expect("Notify")
}

/// Whether notification `id` is held: `CloseNotification` closes a held one and refuses any
/// other.
pub async fn held(proxy: &Proxy<'_>, id: u32) -> bool {
    proxy
        .call::<_, _, ()>("CloseNotification", &(id,))
        .await
        .is_ok()
}

/// Writes `rule` to `file` until a notification from `public` is held or not as `held_after`
/// says, for at most a second (NC5).
pub async fn applies(public: &Proxy<'_>, file: &Path, rule: &str, held_after: bool) {
    let edited = Instant::now();
    loop {
        fs::write(file, rule).expect("hand edit");
        if held(public, notify(public, "after").await).await == held_after {
            return;
        }
        assert!(
            edited.elapsed() < Duration::from_secs(1),
            "{rule:?} did not apply within a second"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
