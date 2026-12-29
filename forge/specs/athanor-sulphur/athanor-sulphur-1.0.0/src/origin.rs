//! The origin check of the allow-list (doc_own_stack.md OS4, #1560). A client granted a line
//! outside `identity::TRANSIENT` gets that line's interfaces only once the user's systemd says
//! it is the main process of the line's unit, whose one `ExecStart` runs its executable and
//! whose files lie in the image (`athanor_unit::bus_caller::admit_pidfd`, asked with the pidfd
//! of `SO_PEERPIDFD`). Until then the client is not inserted: nothing of it is served.
//!
//! The event loop never waits on the bus: it hands the client to the `origin` thread through a
//! queue of [`JOBS`], with `try_send`, and the thread asks on connections of its own, each
//! question within `eis::ASK` and the whole check within [`CHECK`], then sends the verdict back
//! through a calloop channel, where the loop inserts the client. A check cut short by a question
//! left unanswered is asked once more. A second timeout, the ceiling or a full queue leaves the
//! client unanswered, and closes its connection: served now, it would go without its lines for as
//! long as it lives; closed, it ends with an error and systemd starts it again. A refusal for any
//! other reason, or a thread that is gone, grants the client its transient lines alone.

use crate::eis::ASK;
use crate::identity::Peer;
use crate::Error;
use athanor_unit::bus_caller::{self, Credentials, Manager, OnBus, Questions, Service, Unit};
use smithay::reexports::calloop::{channel, LoopHandle};
use smithay::reexports::rustix::event::{poll, PollFd, PollFlags, Timespec};
use std::future::Future;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::time::Duration;
use zbus::connection::Builder;
use zbus::fdo::DBusProxy;
use zbus::{OwnedObjectPath, OwnedVariant};

/// The clients the queue holds while one is checked: the shell's clients connect together when
/// the session starts, and a few more wait behind them.
const JOBS: usize = 16;

/// The ceiling of one client's whole check, both attempts included (#1714). An attempt asks
/// eleven questions, each within `ASK`: the handshakes of its two connections, then the nine
/// calls of `bus_caller::admit_pidfd`, `GetNameOwner` and `GetConnectionCredentials` of the
/// user's systemd on the session bus, `GetUnitByPIDFD` and the `MainPID` of its unit of the
/// system's systemd, `GetUnitByPIDFD` of the user's systemd and the four properties of the
/// unit it names; the session bus's proxy is made without waiting on a call. Five times `ASK`
/// lets an attempt finish whose questions answer in about 0.9 s each, together far beyond
/// `ASK`, as with a slow user manager at session start; it holds a silent bus's two attempts,
/// each cut at its first question after `ASK`; and a bus that answers every question just
/// inside `ASK` holds the thread no longer than this before the next queued client.
const CHECK: Duration = ASK.saturating_mul(5);

/// A client waiting for its check: its connection, and what `identify` read of it.
#[derive(Debug)]
pub struct Job {
    pub stream: UnixStream,
    pub peer: Peer,
}

/// Why a client is not admitted.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// A question had no answer in time, or was never asked: asked again, the check may admit.
    Unanswered(String),
    Final(String),
}

/// A checked job: `Ok` admits it, `Err` says why not.
pub struct Verdict {
    pub job: Job,
    pub admitted: Result<(), Refused>,
}

/// Whether the client of `stream` has closed its end. A `poll` that fails, which one that does
/// not wait has no reason to, leaves it to the check.
fn gone(stream: &UnixStream) -> bool {
    let mut end = [PollFd::new(stream, PollFlags::empty())];
    let polled = poll(&mut end, Some(&Timespec::default()));
    polled.is_ok() && end.iter().any(|end| end.revents().contains(PollFlags::HUP))
}

/// Starts the `origin` thread, which runs `check` on each job, and returns its queue; `done`
/// receives each verdict on the loop. A client that has gone while it waited is dropped
/// unchecked: under a bus that does not answer, the programs systemd starts again and again
/// would otherwise fill the queue with connections nobody holds.
pub fn start<D: 'static>(
    handle: &LoopHandle<'static, D>,
    mut check: impl FnMut(&Job) -> Result<(), Refused> + Send + 'static,
    mut done: impl FnMut(&mut D, Verdict) + 'static,
) -> Result<SyncSender<Job>, Error> {
    let (verdicts, received) = channel::channel();
    handle
        .insert_source(received, move |event, _, data| {
            if let channel::Event::Msg(verdict) = event {
                done(data, verdict);
            }
        })
        .map_err(|e| e.error)?;
    let (jobs, queued) = sync_channel::<Job>(JOBS);
    std::thread::Builder::new()
        .name("origin".into())
        .spawn(move || {
            for job in queued {
                if gone(&job.stream) {
                    tracing::debug!(pid = job.peer.pid, "a client left before its origin check");
                    continue;
                }
                let admitted = check(&job);
                if verdicts.send(Verdict { job, admitted }).is_err() {
                    // The loop has ended, and the compositor with it.
                    return;
                }
            }
        })?;
    Ok(jobs)
}

/// Asks the buses whether the job's process is the main process of its unit of the image, on
/// connections made for this one check.
// ponytail: two connections per check, for the few clients that name a line; keep them across
// checks if a session ever starts many.
pub fn ask(job: &Job) -> Result<(), Refused> {
    ask_on(|| (Builder::session(), bus_caller::system_bus()), job)
}

/// `ask` on the session and system buses that each call of `buses` reaches, each attempt on
/// new connections (`retried`).
pub(crate) fn ask_on<'b>(
    mut buses: impl FnMut() -> (Builder<'b>, Builder<'b>),
    job: &Job,
) -> Result<(), Refused> {
    zbus::block_on(retried(job, || {
        let (session, system) = buses();
        attempt(session, system, job)
    }))
}

/// `attempt`, made once more when a question of its first run had no answer within `ASK`;
/// every other refusal is final. Both runs end within [`CHECK`], or the client is left
/// unanswered: a bus or a systemd that does not answer ends the check in a few seconds, and the
/// thread takes the next job.
async fn retried<Fut>(job: &Job, mut attempt: impl FnMut() -> Fut) -> Result<(), Refused>
where
    Fut: Future<Output = Result<(), Refused>>,
{
    let check = async {
        match attempt().await {
            Err(Refused::Unanswered(why)) => {
                tracing::info!(
                    pid = job.peer.pid,
                    refused = why,
                    "a question of the origin check went unanswered: the check is asked once more"
                );
                attempt().await
            }
            first => first,
        }
    };
    tokio::time::timeout(CHECK, check)
        .await
        .unwrap_or_else(|_| {
            Err(Refused::Unanswered(format!(
                "the buses did not answer the whole check within {CHECK:?}"
            )))
        })
}

/// One attempt of the check, on new connections from `session` and `system`, each question
/// within `ASK`.
async fn attempt(session: Builder<'_>, system: Builder<'_>, job: &Job) -> Result<(), Refused> {
    let unanswered = AtomicBool::new(false);
    let connected = async {
        let session = answered(&unanswered, async {
            session
                .build()
                .await
                .map_err(|e| format!("the session bus: {e}"))
        })
        .await?;
        let system = answered(&unanswered, async {
            system
                .build()
                .await
                .map_err(|e| format!("the system bus: {e}"))
        })
        .await?;
        let bus = answered(&unanswered, async {
            DBusProxy::new(&session)
                .await
                .map_err(|e| format!("the session bus: {e}"))
        })
        .await?;
        Ok((session, system, bus))
    }
    .await;
    let (session, system, bus) = connected.map_err(|why| refusal(why, &unanswered))?;
    let questions = OnBus {
        bus: &bus,
        session: &session,
        system: &system,
    };
    admit_within(&questions, job).await
}

/// `admit` on `questions`, each question within `ASK` (`Bounded`).
async fn admit_within(questions: &impl Property, job: &Job) -> Result<(), Refused> {
    let unanswered = AtomicBool::new(false);
    let bounded = Bounded {
        questions,
        unanswered: &unanswered,
    };
    admit(&bounded, job)
        .await
        .map_err(|why| refusal(why, &unanswered))
}

/// `why`, as a refusal for a question left unanswered when `unanswered` says one was.
fn refusal(why: String, unanswered: &AtomicBool) -> Refused {
    match unanswered.load(Ordering::Relaxed) {
        true => Refused::Unanswered(why),
        false => Refused::Final(why),
    }
}

/// `question`'s answer, or a refusal once it has none within `ASK`, which `unanswered` records.
async fn answered<T>(
    unanswered: &AtomicBool,
    question: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(ASK, question)
        .await
        .unwrap_or_else(|_| {
            unanswered.store(true, Ordering::Relaxed);
            Err(format!(
                "the buses did not answer a question within {ASK:?}"
            ))
        })
}

/// [`Questions`] whose unit's properties are asked one at a time, as [`OnBus`] asks them.
trait Property: Questions + Sync {
    /// One property of the object at `path` of `manager` (`OnBus::property`).
    fn property(
        &self,
        manager: Manager<'_>,
        path: &OwnedObjectPath,
        interface: &'static str,
        name: &'static str,
    ) -> impl Future<Output = Result<OwnedVariant, String>> + Send;
}

impl Property for OnBus<'_> {
    fn property(
        &self,
        manager: Manager<'_>,
        path: &OwnedObjectPath,
        interface: &'static str,
        name: &'static str,
    ) -> impl Future<Output = Result<OwnedVariant, String>> + Send {
        OnBus::property(self, manager, path, interface, name)
    }
}

/// The questions of `questions`, each call with its answer within `ASK` (`answered`), as
/// doc_own_stack.md OS4 says: the four properties of a unit are four questions.
struct Bounded<'a, Q> {
    questions: &'a Q,
    unanswered: &'a AtomicBool,
}

impl<Q: Property> Questions for Bounded<'_, Q> {
    async fn user_manager(&self) -> Result<String, String> {
        answered(self.unanswered, self.questions.user_manager()).await
    }

    async fn credentials(&self, peer: &str) -> Result<Credentials, String> {
        answered(self.unanswered, self.questions.credentials(peer)).await
    }

    async fn unit_by_pidfd(
        &self,
        manager: Manager<'_>,
        pidfd: BorrowedFd<'_>,
    ) -> Result<(OwnedObjectPath, String), String> {
        answered(
            self.unanswered,
            self.questions.unit_by_pidfd(manager, pidfd),
        )
        .await
    }

    async fn main_pid(&self, manager: Manager<'_>, path: &OwnedObjectPath) -> Result<u32, String> {
        answered(self.unanswered, self.questions.main_pid(manager, path)).await
    }

    async fn unit(&self, manager: Manager<'_>, path: &OwnedObjectPath) -> Result<Unit, String> {
        bus_caller::unit_from(|interface, name| {
            answered(
                self.unanswered,
                self.questions.property(manager, path, interface, name),
            )
        })
        .await
    }
}

/// Whether `questions` place the job's process as the main process of the unit its identity
/// names, run by its executable, as `ask` asks the buses.
async fn admit(questions: &impl Questions, job: &Job) -> Result<(), String> {
    let identity = &job.peer.identity;
    let unit = identity.unit.as_deref().ok_or("the client is in no unit")?;
    let exec = identity
        .executable
        .to_str()
        .ok_or("the executable's path is not UTF-8")?;
    let pid = u32::try_from(job.peer.pid).map_err(|e| e.to_string())?;
    bus_caller::admit_pidfd(
        questions,
        job.peer.pidfd.as_fd(),
        pid,
        Service { unit, exec },
    )
    .await
}

// Test-only code comes last: `verify.py panics` stops reading a file where it begins.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{Grants, Identity, Privilege};
    use smithay::reexports::calloop::EventLoop;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::TrySendError;
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};
    use zbus::OwnedObjectPath;

    /// A job for the test's own process at the other end of a socket pair.
    fn job(by_origin: Vec<Privilege>) -> (Job, UnixStream) {
        let (server, client) = UnixStream::pair().expect("socket pair");
        let peer = crate::identity::identify(
            server.as_fd(),
            &crate::identity::Proc,
            &crate::identity::AllowList::default(),
        )
        .expect("identity");
        let peer = Peer {
            identity: Identity {
                unit: Some("athanor-bar.service".into()),
                ..peer.identity
            },
            grants: Grants {
                exempt: Vec::new(),
                by_origin,
            },
            ..peer
        };
        (
            Job {
                stream: server,
                peer,
            },
            client,
        )
    }

    /// Dispatches `event_loop` until `verdicts` holds `count`, for thirty seconds at most.
    fn wait(
        event_loop: &mut EventLoop<'static, Vec<Verdict>>,
        verdicts: &mut Vec<Verdict>,
        count: usize,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while verdicts.len() < count && Instant::now() < deadline {
            event_loop
                .dispatch(Some(Duration::from_millis(50)), verdicts)
                .expect("dispatch");
        }
    }

    /// Each job comes back to the loop with the verdict of its check, its connection and grants
    /// with it; the loop never runs the check.
    #[test]
    fn each_job_comes_back_to_the_loop_with_its_verdict() {
        let mut event_loop = EventLoop::try_new().expect("loop");
        let looping = std::thread::current().id();
        let jobs = start(
            &event_loop.handle(),
            move |job: &Job| {
                assert_ne!(std::thread::current().id(), looping);
                if job.peer.grants.by_origin.contains(&Privilege::TopLayers) {
                    Ok(())
                } else {
                    Err(Refused::Final("refused".into()))
                }
            },
            |verdicts: &mut Vec<Verdict>, verdict| verdicts.push(verdict),
        )
        .expect("origin thread");
        let (admitted, _a) = job(vec![Privilege::TopLayers]);
        let (refused, _r) = job(vec![Privilege::ToplevelList]);
        jobs.try_send(admitted).expect("queued");
        jobs.try_send(refused).expect("queued");
        let mut verdicts = Vec::new();
        wait(&mut event_loop, &mut verdicts, 2);
        assert_eq!(verdicts.len(), 2);
        assert_eq!(verdicts[0].admitted, Ok(()));
        assert_eq!(
            verdicts[0].job.peer.grants.by_origin,
            [Privilege::TopLayers]
        );
        assert_eq!(verdicts[1].admitted, Err(Refused::Final("refused".into())));
    }

    /// While a check hangs, the queue takes `JOBS` clients and gives the next one back at once:
    /// the loop never waits for it.
    #[test]
    fn a_full_queue_gives_the_job_back_at_once() {
        let mut event_loop = EventLoop::try_new().expect("loop");
        let hold = Arc::new(Barrier::new(2));
        let held = hold.clone();
        let mut first = true;
        let jobs = start(
            &event_loop.handle(),
            move |_: &Job| {
                if std::mem::take(&mut first) {
                    held.wait();
                }
                Ok(())
            },
            |verdicts: &mut Vec<Verdict>, verdict| verdicts.push(verdict),
        )
        .expect("origin thread");
        let mut clients = Vec::new();
        // The first is taken by the thread, which then holds it; `JOBS` more fill the queue.
        let mut queued = 0;
        let started = Instant::now();
        let overflow = loop {
            let (job, client) = job(vec![Privilege::TopLayers]);
            clients.push(client);
            match jobs.try_send(job) {
                Ok(()) => queued += 1,
                Err(TrySendError::Full(job)) => break job,
                Err(TrySendError::Disconnected(_)) => panic!("the thread is gone"),
            }
            assert!(queued <= JOBS + 1, "the queue is not bounded");
        };
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(queued >= JOBS);
        assert!(overflow.peer.pid > 0);
        hold.wait();
        let mut verdicts = Vec::new();
        wait(&mut event_loop, &mut verdicts, queued);
        assert_eq!(verdicts.len(), queued);
    }

    /// A client that has gone while it waited is not checked: under a bus that does not answer,
    /// the clients systemd stopped and started again would otherwise fill the queue.
    #[test]
    fn a_client_that_has_gone_is_not_checked() {
        let mut event_loop = EventLoop::try_new().expect("loop");
        let jobs = start(
            &event_loop.handle(),
            |_: &Job| Ok(()),
            |verdicts: &mut Vec<Verdict>, verdict| verdicts.push(verdict),
        )
        .expect("origin thread");
        let (gone, mut client) = job(vec![Privilege::TopLayers]);
        // What it sent before it went does not keep it.
        std::io::Write::write_all(&mut client, b"request").expect("sent");
        drop(client);
        let (living, _client) = job(vec![Privilege::ToplevelList]);
        jobs.try_send(gone).expect("queued");
        jobs.try_send(living).expect("queued");
        let mut verdicts = Vec::new();
        wait(&mut event_loop, &mut verdicts, 1);
        let first = verdicts.first().expect("a verdict");
        assert_eq!(first.job.peer.grants.by_origin, [Privilege::ToplevelList]);
    }

    /// A user's systemd that answers for the test's own process as the main process of
    /// athanor-bar.service, its manager the main process of user@<uid>.service, with the unit
    /// file at `fragment`.
    struct Systemd {
        fragment: String,
        exec: String,
        pid: u32,
        pidfd: std::os::fd::OwnedFd,
    }

    impl Questions for Systemd {
        fn user_manager(&self) -> impl std::future::Future<Output = Result<String, String>> + Send {
            std::future::ready(Ok(":1.1".to_owned()))
        }

        fn credentials(
            &self,
            _peer: &str,
        ) -> impl std::future::Future<Output = Result<bus_caller::Credentials, String>> + Send
        {
            std::future::ready(Ok(bus_caller::Credentials {
                uid: Some(nix::unistd::getuid().as_raw()),
                pid: Some(self.pid),
                pidfd: Some(self.pidfd.try_clone().expect("pidfd")),
            }))
        }

        fn unit_by_pidfd(
            &self,
            manager: bus_caller::Manager<'_>,
            _pidfd: std::os::fd::BorrowedFd<'_>,
        ) -> impl std::future::Future<Output = Result<(OwnedObjectPath, String), String>> + Send
        {
            let unit = match manager {
                bus_caller::Manager::System => format!("user@{}.service", nix::unistd::getuid()),
                bus_caller::Manager::User(_) => "athanor-bar.service".to_owned(),
            };
            let path = OwnedObjectPath::try_from("/org/freedesktop/systemd1/unit/u").expect("path");
            std::future::ready(Ok((path, unit)))
        }

        fn main_pid(
            &self,
            _manager: bus_caller::Manager<'_>,
            _path: &OwnedObjectPath,
        ) -> impl std::future::Future<Output = Result<u32, String>> + Send {
            std::future::ready(Ok(self.pid))
        }

        fn unit(
            &self,
            _manager: bus_caller::Manager<'_>,
            _path: &OwnedObjectPath,
        ) -> impl std::future::Future<Output = Result<bus_caller::Unit, String>> + Send {
            std::future::ready(Ok(bus_caller::Unit {
                main_pid: self.pid,
                exec_start: vec![self.exec.clone()],
                fragment_path: self.fragment.clone(),
                drop_in_paths: Vec::new(),
            }))
        }
    }

    impl Property for Systemd {
        async fn property(
            &self,
            manager: Manager<'_>,
            path: &OwnedObjectPath,
            _interface: &'static str,
            name: &'static str,
        ) -> Result<OwnedVariant, String> {
            let unit = self.unit(manager, path).await?;
            let variant = match name {
                "MainPID" => zbus::Variant::from(unit.main_pid),
                "ExecStart" => zbus::Variant::from(
                    unit.exec_start
                        .into_iter()
                        .map(|exec| {
                            (
                                exec,
                                Vec::<String>::new(),
                                false,
                                0u64,
                                0u64,
                                0u64,
                                0u64,
                                0u32,
                                0i32,
                                0i32,
                            )
                        })
                        .collect::<Vec<_>>(),
                ),
                "FragmentPath" => zbus::Variant::from(unit.fragment_path),
                "DropInPaths" => zbus::Variant::from(unit.drop_in_paths),
                other => return Err(format!("no property {other}")),
            };
            OwnedVariant::try_from(variant).map_err(|e| e.to_string())
        }
    }

    /// The `Systemd` of the test's process as the bar's main process, its unit file in the image.
    fn systemd(job: &Job) -> Systemd {
        Systemd {
            fragment: "/usr/lib/systemd/user/athanor-bar.service".to_owned(),
            exec: job
                .peer
                .identity
                .executable
                .to_str()
                .expect("UTF-8")
                .to_owned(),
            pid: u32::try_from(job.peer.pid).expect("pid"),
            pidfd: job.peer.pidfd.try_clone().expect("pidfd"),
        }
    }

    /// `Systemd`, whose question `hang` (a method of `Questions` or a property of the unit) has
    /// no answer the first `hangs` times it is asked.
    struct Slow {
        systemd: Systemd,
        hang: &'static str,
        hangs: usize,
        asked: AtomicUsize,
    }

    impl Slow {
        async fn ask(&self, question: &str) {
            if question == self.hang && self.asked.fetch_add(1, Ordering::Relaxed) < self.hangs {
                std::future::pending::<()>().await;
            }
        }
    }

    impl Questions for Slow {
        async fn user_manager(&self) -> Result<String, String> {
            self.ask("user_manager").await;
            self.systemd.user_manager().await
        }

        async fn credentials(&self, peer: &str) -> Result<Credentials, String> {
            self.ask("credentials").await;
            self.systemd.credentials(peer).await
        }

        async fn unit_by_pidfd(
            &self,
            manager: Manager<'_>,
            pidfd: BorrowedFd<'_>,
        ) -> Result<(OwnedObjectPath, String), String> {
            self.ask("unit_by_pidfd").await;
            self.systemd.unit_by_pidfd(manager, pidfd).await
        }

        async fn main_pid(
            &self,
            manager: Manager<'_>,
            path: &OwnedObjectPath,
        ) -> Result<u32, String> {
            self.ask("main_pid").await;
            self.systemd.main_pid(manager, path).await
        }

        async fn unit(
            &self,
            _manager: Manager<'_>,
            _path: &OwnedObjectPath,
        ) -> Result<Unit, String> {
            Err("the check asks a unit's properties one at a time".into())
        }
    }

    impl Property for Slow {
        async fn property(
            &self,
            manager: Manager<'_>,
            path: &OwnedObjectPath,
            interface: &'static str,
            name: &'static str,
        ) -> Result<OwnedVariant, String> {
            self.ask(name).await;
            self.systemd.property(manager, path, interface, name).await
        }
    }

    /// The check of `job` on `questions`, as `ask_on` makes it on the buses.
    fn checked(job: &Job, questions: &Slow) -> Result<(), Refused> {
        zbus::block_on(retried(job, || admit_within(questions, job)))
    }

    /// An attempt cut by a question left unanswered is asked once more, and admits the client
    /// when the second attempt has every answer (#1714).
    #[test]
    fn a_first_attempt_cut_by_a_timeout_is_asked_again_and_admits() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let slow = Slow {
            systemd: systemd(&job),
            hang: "user_manager",
            hangs: 1,
            asked: AtomicUsize::new(0),
        };
        let started = Instant::now();
        assert_eq!(checked(&job, &slow), Ok(()));
        assert_eq!(slow.asked.load(Ordering::Relaxed), 2, "asked once more");
        assert!(started.elapsed() >= ASK);
    }

    /// Every question has its own bound, a later one and each of a unit's four properties too:
    /// one that hangs cuts its attempt after `ASK`, not the ceiling after `CHECK`, so the retry
    /// admits; one that never answers refuses the client after the two attempts (OS4, #1714).
    #[test]
    fn each_question_left_unanswered_is_cut_after_its_own_bound() {
        let questions = [
            "user_manager",
            "credentials",
            "unit_by_pidfd",
            "main_pid",
            "MainPID",
            "ExecStart",
            "FragmentPath",
            "DropInPaths",
        ];
        std::thread::scope(|scope| {
            for hang in questions {
                scope.spawn(move || {
                    let (job, _client) = job(vec![Privilege::TopLayers]);
                    let once = Slow {
                        systemd: systemd(&job),
                        hang,
                        hangs: 1,
                        asked: AtomicUsize::new(0),
                    };
                    assert_eq!(checked(&job, &once), Ok(()), "{hang}");
                    // Asked again: GetUnitByPIDFD is asked of both systemds in an attempt.
                    assert!(once.asked.load(Ordering::Relaxed) >= 2, "{hang}");
                    let never = Slow {
                        hangs: usize::MAX,
                        asked: AtomicUsize::new(0),
                        ..once
                    };
                    let refused = checked(&job, &never);
                    assert!(
                        matches!(&refused, Err(Refused::Unanswered(why))
                            if why.contains("did not answer a question")),
                        "{hang}: {refused:?}"
                    );
                    assert_eq!(never.asked.load(Ordering::Relaxed), 2, "{hang}");
                });
            }
        });
    }

    /// The check admits the main process of a unit whose file lies in the image, and refuses
    /// the same process when its unit is one the user defined under ~/.config/systemd/user, a
    /// unit any process of the user can write (OS4, #1560).
    #[test]
    fn a_unit_the_user_defined_is_refused_and_one_of_the_image_admitted() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let systemd = |fragment: &str| Systemd {
            fragment: fragment.to_owned(),
            exec: job
                .peer
                .identity
                .executable
                .to_str()
                .expect("UTF-8")
                .to_owned(),
            pid: u32::try_from(job.peer.pid).expect("pid"),
            pidfd: job.peer.pidfd.try_clone().expect("pidfd"),
        };
        let image = systemd("/usr/lib/systemd/user/athanor-bar.service");
        assert_eq!(zbus::block_on(admit(&image, &job)), Ok(()));
        let home = systemd("/home/user/.config/systemd/user/athanor-bar.service");
        let refused = zbus::block_on(admit(&home, &job));
        assert!(
            refused.as_ref().is_err_and(
                |why| why.contains("is defined by") && why.contains("/.config/systemd/user/")
            ),
            "{refused:?}"
        );
    }

    /// The production check refuses a process that no systemd places in the unit: here, wherever
    /// the test runs, no user manager answers for the test's process as the bar's main process.
    #[test]
    fn the_check_on_the_buses_refuses_a_process_outside_its_unit() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let asked = ask(&job);
        eprintln!("the origin check of the test's process: {asked:?}");
        assert!(asked.is_err());
    }

    /// A bus that takes the connection and never answers, not even the handshake, ends each
    /// attempt at its first question after `eis::ASK`, and the check after its one retry with a
    /// refusal, well inside `CHECK`; the thread then takes the next job: a silent bus never
    /// holds the queue (OS4, #1560, #1714).
    #[test]
    fn a_bus_that_never_answers_refuses_within_the_bound_and_frees_the_thread() {
        let mut event_loop = EventLoop::try_new().expect("loop");
        // The far ends stay open and silent for as long as the thread runs.
        let mut silent = Vec::new();
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = attempts.clone();
        let jobs = start(
            &event_loop.handle(),
            move |job: &Job| {
                ask_on(
                    || {
                        counted.fetch_add(1, Ordering::Relaxed);
                        let (session, session_end) = UnixStream::pair().expect("socket pair");
                        let (system, system_end) = UnixStream::pair().expect("socket pair");
                        silent.extend([session_end, system_end]);
                        (Builder::unix_stream(session), Builder::unix_stream(system))
                    },
                    job,
                )
            },
            |verdicts: &mut Vec<Verdict>, verdict| verdicts.push(verdict),
        )
        .expect("origin thread");
        let (first, _a) = job(vec![Privilege::TopLayers]);
        let (second, _b) = job(vec![Privilege::TopLayers]);
        let started = Instant::now();
        jobs.try_send(first).expect("queued");
        jobs.try_send(second).expect("queued");
        let mut verdicts = Vec::new();
        wait(&mut event_loop, &mut verdicts, 2);
        assert_eq!(verdicts.len(), 2, "a silent bus held the thread");
        // Two jobs, each asked twice, each attempt cut after `ASK`: no timer fires early, and
        // the ceiling ends each job's check by `CHECK`, however loaded the machine.
        let elapsed = started.elapsed();
        assert!(elapsed >= ASK * 4, "{elapsed:?}");
        assert!(elapsed < CHECK * 2, "{elapsed:?}");
        assert_eq!(
            attempts.load(Ordering::Relaxed),
            4,
            "each check is asked twice"
        );
        for verdict in &verdicts {
            assert!(
                matches!(verdict.admitted, Err(Refused::Unanswered(_))),
                "{:?}",
                verdict.admitted
            );
        }
    }

    /// A refusal that is not a timeout is final: a bus that closes the connection refuses the
    /// client at once, and the check is not asked again (#1714).
    #[test]
    fn a_refusal_other_than_a_timeout_is_not_asked_again() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let mut attempts = 0;
        let started = Instant::now();
        let refused = ask_on(
            || {
                attempts += 1;
                // The far ends close at once: the handshake fails, it does not time out.
                let (session, _) = UnixStream::pair().expect("socket pair");
                let (system, _) = UnixStream::pair().expect("socket pair");
                (Builder::unix_stream(session), Builder::unix_stream(system))
            },
            &job,
        );
        assert!(
            matches!(&refused, Err(Refused::Final(why)) if why.contains("the session bus")),
            "{refused:?}"
        );
        assert_eq!(attempts, 1);
        assert!(started.elapsed() < ASK);
    }
}
