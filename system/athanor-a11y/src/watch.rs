//! `athanor-a11y watch` (doc_accessibility.md, AX3): reads the screen reader's key at start and
//! at every change, and starts or stops `orca.service` through the user manager's
//! `StartUnit` and `StopUnit`. It holds no other state: the key decides, and the user manager
//! keeps the one instance of Orca and restarts it.

use gio::prelude::*;
use tokio::sync::watch;
use zbus::proxy::CacheProperties;
use zbus::OwnedObjectPath;

use crate::KEY;

/// The only unit `watch` starts and stops.
pub const ORCA: &str = "orca.service";
/// A start replaces a pending stop and a stop a pending start, so the last change wins.
const MODE: &str = "replace";

/// A job of the user manager as `ListJobs` lists it: its id, unit, type and state, and the
/// paths of the job and the unit.
pub type Job = (
    u32,
    String,
    String,
    String,
    OwnedObjectPath,
    OwnedObjectPath,
);

#[zbus::proxy(
    interface = "org.freedesktop.systemd1.Manager",
    default_service = "org.freedesktop.systemd1",
    default_path = "/org/freedesktop/systemd1"
)]
trait Manager {
    fn start_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;
    fn stop_unit(&self, name: &str, mode: &str) -> zbus::Result<OwnedObjectPath>;
    fn list_jobs(&self) -> zbus::Result<Vec<Job>>;
}

/// The jobs the user manager on `connection` holds now.
pub async fn jobs(connection: &zbus::Connection) -> zbus::Result<Vec<Job>> {
    ManagerProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .list_jobs()
        .await
}

/// The key on `settings` now and at every change, which `settings`' main context reports.
pub fn states(settings: &gio::Settings) -> watch::Receiver<bool> {
    let (sender, states) = watch::channel(false);
    let changed = sender.clone();
    settings.connect_changed(Some(KEY), move |settings, key| {
        changed.send_replace(settings.boolean(key));
    });
    // GSettings reports a change only of a key read since a handler connected.
    sender.send_replace(settings.boolean(KEY));
    states
}

/// Starts or stops Orca as `states` says, at once and after every change, through the user
/// manager on `connection`. A call the manager refuses is logged and the watch goes on; a
/// manager that is gone ends it with the error. It ends with `Ok` only when `states` has no
/// sender left.
pub async fn follow(
    connection: &zbus::Connection,
    mut states: watch::Receiver<bool>,
) -> zbus::Result<()> {
    let manager = ManagerProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    loop {
        let on = *states.borrow_and_update();
        let queued = if on {
            manager.start_unit(ORCA, MODE).await
        } else {
            manager.stop_unit(ORCA, MODE).await
        };
        match queued {
            Ok(job) => tracing::info!(
                unit = ORCA,
                on,
                job = job.as_str(),
                "the screen reader follows its key"
            ),
            Err(error) if lost(&error) => return Err(error),
            Err(error) => tracing::error!("{}", refusal(on, &error)),
        }
        if states.changed().await.is_err() {
            return Ok(());
        }
    }
}

/// What a refused start or stop logs: the call, the unit and the user manager's answer.
fn refusal(on: bool, error: &zbus::Error) -> String {
    let call = if on { "StartUnit" } else { "StopUnit" };
    format!("the user manager refused {call} of {ORCA}: {error}; still watching the key")
}

/// Whether `error` says that the user manager is gone, rather than that it refused the call or
/// answered oddly. zbus reports a reply named by the bus's own errors as `Error::FDO`, and a
/// failure of the connection's socket as `Error::InputOutput` or `Error::Connection`; every
/// other error, a reply of the wrong type included, is the manager's answer to this call.
fn lost(error: &zbus::Error) -> bool {
    use zbus::fdo::Error as Bus;
    match error {
        zbus::Error::FDO(reply) => matches!(
            **reply,
            Bus::ServiceUnknown(_)
                | Bus::NameHasNoOwner(_)
                | Bus::NoReply(_)
                | Bus::Disconnected(_)
        ),
        zbus::Error::InputOutput(_) | zbus::Error::Connection(..) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::io::{BufRead, BufReader};
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use tokio::sync::Semaphore;

    use super::*;
    use crate::testing;

    const WAIT: Duration = Duration::from_secs(10);
    const SYSTEMD: &str = "org.freedesktop.systemd1";
    const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";

    /// A private session bus; dropping it stops the daemon and removes its socket.
    struct Bus {
        daemon: Child,
        address: String,
        dir: PathBuf,
    }

    impl Bus {
        fn start() -> Bus {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "athanor-a11y-bus-{}-{}",
                std::process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).expect("mkdir");
            // A configuration of its own: `--session` reads the host's, which on a system
            // running dbus-broker has no <listen> element.
            let config = dir.join("bus.conf");
            std::fs::write(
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
                dir,
            }
        }

        async fn connect(&self) -> zbus::Connection {
            zbus::connection::Builder::address(self.address.as_str())
                .build()
                .await
                .expect("a connection")
        }

        /// Kills the daemon, which drops every connection to it.
        fn stop(&mut self) {
            self.daemon.kill().expect("kill");
            self.daemon.wait().expect("wait");
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    type Calls = Arc<Mutex<Vec<(String, String, String)>>>;

    /// The user manager's refusal of a masked unit, with its own error name.
    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.freedesktop.systemd1")]
    enum Refusal {
        #[zbus(error)]
        ZBus(zbus::Error),
        UnitMasked(String),
    }

    /// The user manager's two calls, each recorded as it arrives. A start waits for a permit
    /// of `starting` when there is one, and `ListJobs` lists its start job while it waits;
    /// every call is refused when `refuse` is set.
    struct FakeManager {
        calls: Calls,
        starting: Option<Arc<Semaphore>>,
        refuse: bool,
        pending: AtomicBool,
    }

    impl FakeManager {
        fn answer(&self) -> Result<OwnedObjectPath, Refusal> {
            if self.refuse {
                return Err(Refusal::UnitMasked("the unit is masked".into()));
            }
            Ok(OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").expect("a path"))
        }

        fn record(&self, call: &str, name: String, mode: String) {
            self.calls
                .lock()
                .expect("the calls")
                .push((call.into(), name, mode));
        }
    }

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl FakeManager {
        async fn start_unit(&self, name: String, mode: String) -> Result<OwnedObjectPath, Refusal> {
            self.record("StartUnit", name, mode);
            if let Some(starting) = &self.starting {
                self.pending.store(true, Ordering::SeqCst);
                starting.acquire().await.expect("open").forget();
                self.pending.store(false, Ordering::SeqCst);
            }
            self.answer()
        }

        async fn list_jobs(&self) -> Vec<Job> {
            let path =
                OwnedObjectPath::try_from("/org/freedesktop/systemd1/job/1").expect("a path");
            let unit = OwnedObjectPath::try_from("/org/freedesktop/systemd1/unit/orca_2eservice")
                .expect("a path");
            let start = (1, ORCA.into(), "start".into(), "running".into(), path, unit);
            Vec::from_iter(self.pending.load(Ordering::SeqCst).then_some(start))
        }

        async fn stop_unit(&self, name: String, mode: String) -> Result<OwnedObjectPath, Refusal> {
            self.record("StopUnit", name, mode);
            self.answer()
        }
    }

    /// A user manager that answers both calls with a type they do not declare.
    struct OddManager {
        calls: Calls,
    }

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl OddManager {
        async fn start_unit(&self, name: String, mode: String) -> u32 {
            self.calls
                .lock()
                .expect("the calls")
                .push(("StartUnit".into(), name, mode));
            1
        }

        async fn stop_unit(&self, name: String, mode: String) -> u32 {
            self.calls
                .lock()
                .expect("the calls")
                .push(("StopUnit".into(), name, mode));
            1
        }
    }

    /// A user manager that never answers `ListJobs`.
    struct SilentManager;

    #[zbus::interface(name = "org.freedesktop.systemd1.Manager")]
    impl SilentManager {
        async fn list_jobs(&self) -> Vec<Job> {
            std::future::pending().await
        }
    }

    /// A bus with the fake user manager on it and a client connection.
    struct Session {
        bus: Bus,
        calls: Calls,
        manager: zbus::Connection,
        client: zbus::Connection,
    }

    async fn session(starting: Option<Arc<Semaphore>>, refuse: bool) -> Session {
        let calls = Calls::default();
        let manager = FakeManager {
            calls: calls.clone(),
            starting,
            refuse,
            pending: AtomicBool::new(false),
        };
        serve(manager, calls).await
    }

    /// A session whose user manager is `manager`, recording its calls in `calls`.
    async fn serve(manager: impl zbus::object_server::Interface, calls: Calls) -> Session {
        let bus = Bus::start();
        let manager = zbus::connection::Builder::address(bus.address.as_str())
            .serve_at(SYSTEMD_PATH, manager)
            .name(SYSTEMD)
            .build()
            .await
            .expect("the user manager");
        let client = bus.connect().await;
        Session {
            bus,
            calls,
            manager,
            client,
        }
    }

    /// `test` on a main context of its own, as `watch` runs on the GLib main loop's.
    fn run<F: Future<Output = ()>>(test: impl FnOnce() -> F) {
        glib::MainContext::new()
            .with_thread_default(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("a runtime")
                    .block_on(async {
                        tokio::time::timeout(WAIT, test()).await.expect("in time");
                    })
            })
            .expect("the context");
    }

    /// Sets the key and lets the main context report the change.
    fn set(key: &gio::Settings, on: bool) {
        key.set_boolean(KEY, on).expect("writable");
        report();
    }

    /// Lets the main context report the changes of the key made so far.
    fn report() {
        let context = glib::MainContext::ref_thread_default();
        while context.iteration(false) {}
    }

    /// The calls, once there are at least `count` of them, as (call, unit, mode).
    async fn calls(calls: &Calls, count: usize) -> Vec<(String, String, String)> {
        loop {
            let now = calls.lock().expect("the calls").clone();
            if now.len() >= count {
                return now;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn names(calls: &[(String, String, String)]) -> Vec<&str> {
        calls.iter().map(|(call, _, _)| call.as_str()).collect()
    }

    fn watching(
        session: &Session,
        key: &gio::Settings,
    ) -> tokio::task::JoinHandle<zbus::Result<()>> {
        let client = session.client.clone();
        let states = states(key);
        tokio::spawn(async move { follow(&client, states).await })
    }

    #[test]
    fn starts_orca_when_the_key_is_true_at_start() {
        run(|| async {
            let session = session(None, false).await;
            let key = testing::key(true);
            let _watch = watching(&session, &key);
            assert_eq!(names(&calls(&session.calls, 1).await), ["StartUnit"]);
        });
    }

    #[test]
    fn stops_orca_when_the_key_is_false_at_start() {
        run(|| async {
            let session = session(None, false).await;
            let key = testing::key(false);
            let _watch = watching(&session, &key);
            assert_eq!(names(&calls(&session.calls, 1).await), ["StopUnit"]);
        });
    }

    #[test]
    fn a_change_to_true_starts_and_to_false_stops_orca() {
        run(|| async {
            let session = session(None, false).await;
            let key = testing::key(false);
            let _watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            set(&key, true);
            calls(&session.calls, 2).await;
            set(&key, false);
            assert_eq!(
                names(&calls(&session.calls, 3).await),
                ["StopUnit", "StartUnit", "StopUnit"]
            );
        });
    }

    #[test]
    fn a_change_while_orca_is_starting_ends_in_the_last_state() {
        run(|| async {
            let starting = Arc::new(Semaphore::new(0));
            let session = session(Some(starting.clone()), false).await;
            let key = testing::key(true);
            let _watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            // The start is not answered yet: three changes, the last one off.
            set(&key, false);
            set(&key, true);
            set(&key, false);
            starting.add_permits(1);
            calls(&session.calls, 2).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(
                names(&calls(&session.calls, 2).await),
                ["StartUnit", "StopUnit"],
                "the changes made while a call runs end in one call for the last state"
            );
        });
    }

    #[test]
    fn a_toggle_while_orca_starts_queues_no_stop() {
        run(|| async {
            let starting = Arc::new(Semaphore::new(0));
            let session = session(Some(starting.clone()), false).await;
            let key = testing::key(false);
            let _watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            set(&key, true);
            calls(&session.calls, 2).await;
            // Orca's start job is pending: the second press is ignored.
            let pending = crate::toggle::starting(&jobs(&session.client).await.expect("the jobs"));
            assert_eq!(
                crate::toggle::flip(&key, || pending).expect("no write"),
                None
            );
            report();
            assert!(key.boolean(KEY));
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(
                names(&calls(&session.calls, 2).await),
                ["StopUnit", "StartUnit"],
                "a toggle during the start job queued a stop"
            );
            // Once the start has completed, the toggle stops Orca.
            starting.add_permits(1);
            while crate::toggle::starting(&jobs(&session.client).await.expect("the jobs")) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let pending = crate::toggle::starting(&jobs(&session.client).await.expect("the jobs"));
            assert_eq!(
                crate::toggle::flip(&key, || pending).expect("written"),
                Some(false)
            );
            report();
            assert_eq!(
                names(&calls(&session.calls, 3).await),
                ["StopUnit", "StartUnit", "StopUnit"]
            );
        });
    }

    #[test]
    fn names_only_orca_service_with_mode_replace() {
        run(|| async {
            let session = session(None, false).await;
            let key = testing::key(true);
            let _watch = watching(&session, &key);
            for (count, on) in [(2, false), (3, true), (4, false)] {
                calls(&session.calls, count - 1).await;
                set(&key, on);
            }
            for (call, unit, mode) in calls(&session.calls, 4).await {
                assert_eq!((unit.as_str(), mode.as_str()), (ORCA, "replace"), "{call}");
            }
        });
    }

    #[test]
    fn a_refused_start_unit_is_logged_and_the_watcher_keeps_watching() {
        run(|| async {
            let session = session(None, true).await;
            let key = testing::key(true);
            let watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            set(&key, false);
            assert_eq!(
                names(&calls(&session.calls, 2).await),
                ["StartUnit", "StopUnit"]
            );
            assert!(!watch.is_finished(), "a refusal ended the watch");

            // What the watcher logs for the manager's refusal names the unit and the answer.
            let refused = ManagerProxy::new(&session.client)
                .await
                .expect("a proxy")
                .start_unit(ORCA, MODE)
                .await
                .expect_err("refused");
            assert!(!lost(&refused), "{refused}");
            // The bus's own refusals are not a lost manager either; its unknown name is.
            let denied = zbus::fdo::Error::AccessDenied("denied".into());
            assert!(!lost(&zbus::Error::FDO(Box::new(denied))));
            let unknown = zbus::fdo::Error::ServiceUnknown("gone".into());
            assert!(lost(&zbus::Error::FDO(Box::new(unknown))));
            let logged = refusal(true, &refused);
            assert!(
                logged.contains("StartUnit of orca.service")
                    && logged.contains("the unit is masked"),
                "{logged}"
            );
        });
    }

    #[test]
    fn a_lost_user_manager_ends_watch_with_failure() {
        run(|| async {
            let session = session(None, false).await;
            let key = testing::key(false);
            let watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            session.manager.clone().close().await.expect("closed");
            set(&key, true);
            let ended = watch.await.expect("the watch task");
            let error = ended.expect_err("the watch ends with an error, so the unit restarts it");
            assert!(lost(&error), "{error}");
        });
    }

    #[test]
    fn an_odd_reply_is_logged_and_the_watcher_keeps_watching() {
        run(|| async {
            let recorded = Calls::default();
            let manager = OddManager {
                calls: recorded.clone(),
            };
            let session = serve(manager, recorded).await;
            let key = testing::key(true);
            let watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            set(&key, false);
            assert_eq!(
                names(&calls(&session.calls, 2).await),
                ["StartUnit", "StopUnit"]
            );
            assert!(!watch.is_finished(), "an odd reply ended the watch");
            let odd = ManagerProxy::new(&session.client)
                .await
                .expect("a proxy")
                .start_unit(ORCA, MODE)
                .await
                .expect_err("a reply of the wrong type");
            assert!(!lost(&odd), "{odd}");
        });
    }

    #[test]
    fn a_manager_that_never_lists_its_jobs_lets_the_toggle_flip_after_the_limit() {
        run(|| async {
            let session = serve(SilentManager, Calls::default()).await;
            let limit = Duration::from_millis(200);
            let asked = Instant::now();
            let starting = crate::toggle::starting_within(jobs(&session.client), limit).await;
            let took = asked.elapsed();
            assert!(!starting, "a silent user manager held the toggle back");
            assert!(took >= limit, "answered in {took:?}, before the limit");
            assert!(
                took < limit * 5,
                "answered in {took:?}, long after the limit"
            );
        });
    }

    #[test]
    fn a_manager_that_refuses_to_list_its_jobs_lets_the_toggle_flip() {
        run(|| async {
            // OddManager has no ListJobs: the call fails with UnknownMethod.
            let session = serve(
                OddManager {
                    calls: Calls::default(),
                },
                Calls::default(),
            )
            .await;
            let limit = Duration::from_secs(5);
            let asked = Instant::now();
            let starting = crate::toggle::starting_within(jobs(&session.client), limit).await;
            let took = asked.elapsed();
            assert!(!starting, "a failing user manager held the toggle back");
            assert!(
                took < limit,
                "a failure took {took:?}, as long as the limit"
            );
        });
    }

    #[test]
    fn a_listed_start_job_of_orca_holds_the_toggle_back() {
        run(|| async {
            let starting = Arc::new(Semaphore::new(0));
            let session = session(Some(starting.clone()), false).await;
            let client = ManagerProxy::new(&session.client).await.expect("a proxy");
            let start = tokio::spawn(async move { client.start_unit(ORCA, MODE).await });
            calls(&session.calls, 1).await;
            assert!(crate::toggle::starting_within(jobs(&session.client), WAIT).await);
            starting.add_permits(1);
            start.await.expect("the start task").expect("started");
        });
    }

    #[test]
    fn a_dropped_connection_ends_watch_with_failure() {
        run(|| async {
            let mut session = session(None, false).await;
            let key = testing::key(false);
            let watch = watching(&session, &key);
            calls(&session.calls, 1).await;
            session.bus.stop();
            set(&key, true);
            let ended = watch.await.expect("the watch task");
            let error = ended.expect_err("the watch ends with an error, so the unit restarts it");
            assert!(lost(&error), "{error}");
        });
    }
}
