//! The manager's watchdog for a daemon on the session bus, and for `athanor-lock` on the system
//! bus (doc_session.md SN6): `WATCHDOG=1` only after a call the daemon made to the bus on its own
//! connection has been answered through its own event loop, so that one answer proves that the
//! loop runs and that the connection serves. A timer alone proves only the first. The answer
//! proves nothing of another thread, so `athanor-idle` and the portal backend, whose GLib main
//! loop runs on a thread of its own beside the Tokio thread that serves the bus, pass
//! `spawn_with` a check that only an iteration of the GLib loop answers: a loop that never
//! started, or that hangs, stops the pings. `athanor-lock` outlives the loss of its bus
//! (doc_lock_and_prompts.md LP10), so it passes `spawn_check` a check of its own, which asks the
//! bus while there is one.

use std::convert::Infallible;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::future::Future;
use std::time::Duration;

use tokio::time::{self, MissedTickBehavior};

use crate::notify;

/// Pings the manager's watchdog from a task of the current Tokio runtime, at a third of
/// `WATCHDOG_USEC`, each ping after `org.freedesktop.DBus.GetId` on `connection` has been
/// answered. Spawns nothing without `WatchdogSec=` in the unit or outside systemd, and warns,
/// spawning nothing, when the manager set a watchdog that this process cannot ping. The task runs
/// only while the runtime polls it, so a loop that blocks stops the pings as a wedged
/// connection does.
pub fn spawn(connection: &zbus::Connection) {
    spawn_with(connection, || std::future::ready(Ok::<(), Infallible>(())));
}

/// As `spawn`, and each ping also waits, within the same period, for `check`: for a daemon whose
/// work runs on a loop beside the one that serves the bus, a check that only that loop answers.
pub fn spawn_with<C, R, E>(connection: &zbus::Connection, mut check: C)
where
    C: FnMut() -> R + Send + 'static,
    R: Future<Output = Result<(), E>> + Send + 'static,
    E: Display + Send + 'static,
{
    let connection = connection.clone();
    spawn_check(move || both(roundtrip(connection.clone()), check()));
}

/// As `spawn`, with `check` alone before each ping: for `athanor-lock`, which outlives its
/// connection, and whose check calls `roundtrip` itself on the one it has.
pub fn spawn_check<C, R, E>(check: C)
where
    C: FnMut() -> R + Send + 'static,
    R: Future<Output = Result<(), E>> + Send + 'static,
    E: Display + Send + 'static,
{
    if env::var_os("WATCHDOG_USEC").is_none() {
        return;
    }
    // From here the manager has set a watchdog: one this process cannot ping ends the unit.
    let Some(period) = ping_period(notify::watchdog_timeout()) else {
        tracing::warn!(
            "WATCHDOG_USEC is set but names no timeout for this process (WATCHDOG_PID names another, or the value is not positive): no WATCHDOG=1"
        );
        return;
    };
    let Some(socket) = env::var_os("NOTIFY_SOCKET") else {
        tracing::warn!("WATCHDOG_USEC is set and NOTIFY_SOCKET is not: no WATCHDOG=1");
        return;
    };
    tokio::spawn(serve(period, socket, check));
    tracing::info!(
        ?period,
        "the manager's watchdog is pinged after each roundtrip on the bus"
    );
}

/// One call to the bus itself, not to another service, so that a peer that is down cannot make
/// a healthy daemon fail (SN6).
pub async fn roundtrip(connection: zbus::Connection) -> zbus::Result<()> {
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetId",
            &(),
        )
        .await
        .map(drop)
}

/// `bus`, then `check`; the first that fails names itself.
async fn both<B, C, E>(bus: B, check: C) -> Result<(), String>
where
    B: Future<Output = zbus::Result<()>>,
    C: Future<Output = Result<(), E>>,
    E: Display,
{
    bus.await.map_err(|error| format!("the bus: {error}"))?;
    check.await.map_err(|error| format!("the check: {error}"))
}

/// Every `period`, one roundtrip, and `WATCHDOG=1` to `socket` once it has succeeded. A roundtrip
/// that fails, or that has not returned when the next ping is due, sends no ping for that period.
async fn serve<F, R, E>(period: Duration, socket: OsString, mut roundtrip: F)
where
    F: FnMut() -> R,
    R: Future<Output = Result<(), E>>,
    E: Display,
{
    let mut ticks = time::interval(period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        match time::timeout(period, roundtrip()).await {
            Ok(Ok(())) => ping(&socket),
            Ok(Err(error)) => {
                tracing::warn!(%error, "the roundtrip failed: no WATCHDOG=1")
            }
            Err(_) => tracing::warn!(?period, "the roundtrip did not return: no WATCHDOG=1"),
        }
    }
}

/// A third of the manager's timeout (#2046): a roundtrip that stalls one period after the last
/// ping is reported after two, and the next, sent at once, has a third period to answer in. A
/// second stall in a row reaches the timeout.
fn ping_period(timeout: Option<Duration>) -> Option<Duration> {
    timeout.and_then(|timeout| timeout.checked_div(3))
}

fn ping(socket: &OsStr) {
    if let Err(error) = notify::notify_to(socket, b"WATCHDOG=1") {
        tracing::warn!(%error, "cannot send WATCHDOG=1");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::{fs, process};
    use tokio::net::UnixDatagram;

    const PERIOD: Duration = Duration::from_millis(100);

    /// A test `NOTIFY_SOCKET`: a datagram socket of its own in a fresh directory.
    fn notify_socket(name: &str) -> (PathBuf, UnixDatagram) {
        let dir = env::temp_dir().join(format!("athanor-unit-watchdog-{}-{name}", process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("notify");
        let _ = fs::remove_file(&path);
        let listener = UnixDatagram::bind(&path).expect("bind");
        (path, listener)
    }

    /// The next datagram within `within`, or `None`.
    async fn next(listener: &UnixDatagram, within: Duration) -> Option<Vec<u8>> {
        let mut buffer = [0u8; 32];
        let read = time::timeout(within, listener.recv(&mut buffer))
            .await
            .ok()?;
        Some(buffer[..read.expect("recv")].to_vec())
    }

    /// Drops every datagram already queued.
    async fn drain(listener: &UnixDatagram) {
        while next(listener, Duration::ZERO).await.is_some() {}
    }

    /// A private `dbus-daemon`, stopped and its directory removed on drop.
    struct Bus {
        daemon: Child,
        address: String,
        dir: PathBuf,
    }

    impl Bus {
        fn start(dir: &Path) -> Bus {
            // A configuration of its own: `--session` reads the host's, which on a system
            // running dbus-broker has no <listen> element.
            let config = dir.join("bus.conf");
            fs::write(
                &config,
                format!(
                    "<busconfig><type>session</type><listen>unix:path={}</listen>\
                     <policy context=\"default\"><allow send_destination=\"*\"/>\
                     <allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>",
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
                dir: dir.to_owned(),
            }
        }

        fn signal(&self, signal: &str) {
            let status = Command::new("kill")
                .args([signal, &self.daemon.id().to_string()])
                .status()
                .expect("kill");
            assert!(status.success(), "kill {signal}");
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_ping_comes_at_a_third_of_the_managers_timeout() {
        assert_eq!(
            ping_period(Some(Duration::from_secs(30))),
            Some(Duration::from_secs(10))
        );
        assert_eq!(ping_period(None), None);
    }

    /// The bus of the test below, for the process it starts.
    const CHILD_BUS: &str = "ATHANOR_UNIT_WATCHDOG_BUS";
    /// The manager's timeout in that process.
    const TIMEOUT: Duration = Duration::from_secs(3);

    /// #2046, through `spawn_with` in a process of its own, whose environment names the watchdog
    /// and whose log is its stderr.
    #[tokio::test]
    async fn a_single_stalled_roundtrip_is_logged_and_the_next_ping_beats_the_deadline() {
        let (path, listener) = notify_socket("stall");
        let bus = Bus::start(path.parent().expect("dir"));
        let child = Command::new(env::current_exe().expect("the test binary"))
            .args(["--exact", "watchdog::tests::stalls_once", "--ignored"])
            .arg("--nocapture")
            .env(CHILD_BUS, &bus.address)
            .env("NOTIFY_SOCKET", &path)
            .env("WATCHDOG_USEC", TIMEOUT.as_micros().to_string())
            .env_remove("WATCHDOG_PID")
            .env_remove("RUST_LOG")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the child");
        let first = next(&listener, Duration::from_secs(30)).await;
        // A sixth of the timeout is the margin: at half of the timeout the ping lands on it.
        let second = next(&listener, TIMEOUT * 5 / 6).await;
        let out = child.wait_with_output().expect("the child ends");
        let log = String::from_utf8_lossy(&out.stderr);
        assert_eq!(first.as_deref(), Some(&b"WATCHDOG=1"[..]), "{log}");
        assert_eq!(
            second.as_deref(),
            Some(&b"WATCHDOG=1"[..]),
            "no ping before the deadline: {log}"
        );
        assert_eq!(log.matches("did not return").count(), 1, "{log}");
    }

    /// The process of the test above: its second check never answers, every other one does.
    #[tokio::test]
    #[ignore = "run by the test above in a process of its own"]
    async fn stalls_once() {
        let Ok(address) = env::var(CHILD_BUS) else {
            return;
        };
        crate::journal::init();
        let connection = zbus::connection::Builder::address(address.as_str())
            .build()
            .await
            .expect("connect");
        let mut calls = 0;
        spawn_with(&connection, move || {
            calls += 1;
            let stalled = calls == 2;
            async move {
                if stalled {
                    std::future::pending::<()>().await;
                }
                Ok::<(), Infallible>(())
            }
        });
        // Long enough for the ping after the stall, and an end if the parent is gone.
        time::sleep(TIMEOUT).await;
    }

    #[tokio::test]
    async fn a_ping_follows_an_answered_roundtrip_and_none_a_stalled_bus() {
        let (path, listener) = notify_socket("bus");
        let bus = Bus::start(path.parent().expect("dir"));
        let connection = zbus::connection::Builder::address(bus.address.as_str())
            .build()
            .await
            .expect("connect");
        tokio::spawn(serve(PERIOD, path.clone().into(), move || {
            roundtrip(connection.clone())
        }));
        assert_eq!(
            next(&listener, PERIOD * 5).await.as_deref(),
            Some(&b"WATCHDOG=1"[..])
        );

        // The bus stops reading: the connection is wedged while the loop runs.
        bus.signal("-STOP");
        time::sleep(PERIOD * 2).await;
        drain(&listener).await;
        assert_eq!(
            next(&listener, PERIOD * 5).await,
            None,
            "a ping while the bus is stopped"
        );

        bus.signal("-CONT");
        assert_eq!(
            next(&listener, PERIOD * 5).await.as_deref(),
            Some(&b"WATCHDOG=1"[..])
        );
    }

    #[tokio::test]
    async fn a_check_that_does_not_answer_stops_the_pings_of_an_answered_bus() {
        let (path, listener) = notify_socket("check");
        let bus = Bus::start(path.parent().expect("dir"));
        let connection = zbus::connection::Builder::address(bus.address.as_str())
            .build()
            .await
            .expect("connect");
        let answered = connection.clone();
        tokio::spawn(serve(PERIOD, path.clone().into(), move || {
            both(
                roundtrip(answered.clone()),
                std::future::ready(Ok::<(), Infallible>(())),
            )
        }));
        assert_eq!(
            next(&listener, PERIOD * 5).await.as_deref(),
            Some(&b"WATCHDOG=1"[..])
        );

        let (path, listener) = notify_socket("hung");
        tokio::spawn(serve(PERIOD, path.clone().into(), move || {
            both(
                roundtrip(connection.clone()),
                std::future::pending::<Result<(), Infallible>>(),
            )
        }));
        assert_eq!(
            next(&listener, PERIOD * 5).await,
            None,
            "a ping while the check does not answer"
        );
    }

    #[tokio::test]
    async fn a_failed_or_unanswered_roundtrip_sends_no_ping() {
        let (failed, listener) = notify_socket("failed");
        tokio::spawn(serve(PERIOD, failed.clone().into(), || async {
            Err::<(), _>("refused")
        }));
        assert_eq!(
            next(&listener, PERIOD * 5).await,
            None,
            "a ping after a failed roundtrip"
        );

        let (path, listener) = notify_socket("pending");
        tokio::spawn(serve(
            PERIOD,
            path.clone().into(),
            std::future::pending::<Result<(), &str>>,
        ));
        assert_eq!(
            next(&listener, PERIOD * 5).await,
            None,
            "a ping without an answer"
        );
        for socket in [failed, path] {
            let _ = fs::remove_dir_all(socket.parent().expect("dir"));
        }
    }
}
