//! The origin check of the allow-list (doc_own_stack.md OS4, #1560). A client granted a line
//! outside `identity::TRANSIENT` gets that line's interfaces only once the user's systemd says
//! it is the main process of the line's unit, whose one `ExecStart` runs its executable and
//! whose files lie in the image (`athanor_unit::bus_caller::admit_pidfd`, asked with the pidfd
//! of `SO_PEERPIDFD`). Until then the client is not inserted: nothing of it is served.
//!
//! The event loop never waits on the bus: it hands the client to the `origin` thread through a
//! queue of [`JOBS`], with `try_send`. The thread checks up to [`JOBS`] clients at once, on
//! connections of its own, each question within `eis::ASK`, and sends each verdict back through a
//! calloop channel, where the loop inserts the client. While the buses leave a question without
//! an answer the client waits and the check is asked again, until [`CHECK`] after the client
//! connected or until it leaves: what it is granted is fixed for as long as it lives. A client
//! still without an answer then, one the full queue gives back, one the answers refuse and one
//! whose thread is gone are granted their transient lines alone.

use crate::eis::ASK;
use crate::identity::Peer;
use crate::Error;
use athanor_unit::bus_caller::{self, Credentials, Manager, OnBus, Questions, Service, Unit};
use futures_util::{stream, StreamExt};
use smithay::reexports::calloop::{channel, LoopHandle};
use smithay::reexports::rustix::event::{poll, PollFd, PollFlags, Timespec};
use std::future::Future;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, Receiver, Sender};
use zbus::connection::Builder;
use zbus::fdo::DBusProxy;
use zbus::{OwnedObjectPath, OwnedVariant};

/// The clients checked at once, and as many again that wait in the queue for a place: the
/// shell's clients connect together when the session starts.
pub const JOBS: usize = 16;

/// How long a client waits for its verdict, from its connection on, every attempt included
/// (#1714). An attempt asks eleven questions, each within `ASK`: the handshakes of its two
/// connections, then the nine calls of `bus_caller::admit_pidfd`, `GetNameOwner` and
/// `GetConnectionCredentials` of the user's systemd on the session bus, `GetUnitByPIDFD` and the
/// `MainPID` of its unit of the system's systemd, `GetUnitByPIDFD` of the user's systemd and the
/// four properties of the unit it names; the session bus's proxy is made without waiting on a
/// call. Five times `ASK` lets an attempt finish whose questions answer in about 0.9 s each, as
/// with a slow user manager at session start, and holds four attempts on a silent bus, each cut
/// at its first question.
const CHECK: Duration = ASK.saturating_mul(5);

/// The bounds of a client's check.
#[derive(Clone, Copy)]
pub struct Limits {
    /// From the client's connection to its verdict.
    pub check: Duration,
    /// Between an attempt left without an answer and the next.
    pub pause: Duration,
}

/// The pause is an estimate, not a measure: long enough that a bus that refuses at once is asked
/// about thirty times and no more, short beside a session's start.
pub const LIMITS: Limits = Limits {
    check: CHECK,
    pause: Duration::from_millis(300),
};

/// A client waiting for its check: its connection, and what `identify` read of it.
#[derive(Debug)]
pub struct Job {
    pub stream: UnixStream,
    pub peer: Peer,
    /// When it connected: `Limits::check` counts from here, the wait for a place included.
    pub connected: Instant,
}

/// Why an attempt does not admit a client.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// A question got no value, whatever the reason: asked again, the check may admit.
    Unanswered(String),
    /// The answers, or the client's own data, do not place it in its unit.
    Final(String),
}

/// A checked job: `Ok` admits it, `Err` says why not.
pub struct Verdict {
    pub job: Job,
    pub admitted: Result<(), String>,
}

/// Whether the client of `stream` has closed its end. A `poll` that fails, which one that does
/// not wait has no reason to, leaves it to the check.
fn gone(stream: &UnixStream) -> bool {
    let mut end = [PollFd::new(stream, PollFlags::empty())];
    let polled = poll(&mut end, Some(&Timespec::default()));
    polled.is_ok() && end.iter().any(|end| end.revents().contains(PollFlags::HUP))
}

/// Starts the `origin` thread, which makes `attempt` on each job within `limits`, and returns its
/// queue; `done` receives each verdict on the loop.
pub fn start<D: 'static>(
    handle: &LoopHandle<'static, D>,
    limits: Limits,
    attempt: impl AsyncFn(&Job) -> Result<(), Refused> + Send + 'static,
    mut done: impl FnMut(&mut D, Verdict) + 'static,
) -> Result<Sender<Job>, Error> {
    let (verdicts, received) = channel::channel();
    handle
        .insert_source(received, move |event, _, data| {
            if let channel::Event::Msg(verdict) = event {
                done(data, verdict);
            }
        })
        .map_err(|e| e.error)?;
    let (jobs, queued) = mpsc::channel::<Job>(JOBS);
    std::thread::Builder::new()
        .name("origin".into())
        .spawn(move || zbus::block_on(check(limits, attempt, queued, verdicts)))?;
    Ok(jobs)
}

/// Checks the jobs of `queued`, up to [`JOBS`] at once so that one whose questions hang holds up
/// no other, and sends each verdict to `verdicts` as it comes, until the event loop ends.
async fn check(
    limits: Limits,
    attempt: impl AsyncFn(&Job) -> Result<(), Refused>,
    queued: Receiver<Job>,
    verdicts: channel::Sender<Verdict>,
) {
    let jobs = stream::unfold(queued, async |mut queued| {
        queued.recv().await.map(|job| (job, queued))
    });
    let mut settled = pin!(jobs
        .map(|job| settle(limits, &attempt, job))
        .buffer_unordered(JOBS));
    while let Some(settled) = settled.next().await {
        if settled.is_some_and(|verdict| verdicts.send(verdict).is_err()) {
            // The loop has ended, and the compositor with it.
            return;
        }
    }
}

/// The verdict of `job`: `attempt`, made again after each run left without an answer until
/// `limits.check` after the client connected. There is none for a client that has gone, which
/// frees its place: under a bus that does not answer, the programs systemd starts again and
/// again would otherwise fill the places with connections nobody holds.
async fn settle(
    limits: Limits,
    attempt: &impl AsyncFn(&Job) -> Result<(), Refused>,
    job: Job,
) -> Option<Verdict> {
    let pid = job.peer.pid;
    let mut unanswered = None;
    let answer = async {
        while !gone(&job.stream) {
            match attempt(&job).await {
                Ok(()) => return Some(Ok(())),
                Err(Refused::Final(why)) => return Some(Err(why)),
                Err(Refused::Unanswered(why)) => {
                    if unanswered.is_none() {
                        tracing::info!(pid, %why, "the origin check has no answer: asked again");
                    }
                    unanswered = Some(why);
                }
            }
            tokio::time::sleep(limits.pause).await;
        }
        None
    };
    let left = limits.check.saturating_sub(job.connected.elapsed());
    let answer = tokio::time::timeout(left, answer).await;
    let admitted = match answer {
        Ok(Some(admitted)) => admitted,
        Ok(None) => {
            tracing::debug!(pid, "a client left before the verdict of its origin check");
            return None;
        }
        Err(_) => Err(format!(
            "the buses gave no answer within {:?} of its connection: {}",
            limits.check,
            unanswered.as_deref().unwrap_or("no attempt ended")
        )),
    };
    Some(Verdict { job, admitted })
}

/// Asks the buses whether the job's process is the main process of its unit of the image, on
/// connections made for this one attempt.
// ponytail: two connections per attempt, for the few clients that name a line; keep them across
// checks if a session ever starts many.
pub async fn ask(job: &Job) -> Result<(), Refused> {
    ask_on(Builder::session(), bus_caller::system_bus(), ASK, job).await
}

/// `ask` on the buses `session` and `system` connect to, each question within `within`.
async fn ask_on(
    session: Builder<'_>,
    system: Builder<'_>,
    within: Duration,
    job: &Job,
) -> Result<(), Refused> {
    let unanswered = AtomicBool::new(false);
    let connected = async {
        let session = answered(within, &unanswered, async {
            session
                .build()
                .await
                .map_err(|e| format!("the session bus: {e}"))
        })
        .await?;
        let system = answered(within, &unanswered, async {
            system
                .build()
                .await
                .map_err(|e| format!("the system bus: {e}"))
        })
        .await?;
        let bus = answered(within, &unanswered, async {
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
    admit_within(within, &questions, job).await
}

/// `admit` on `questions`, each question within `within` (`Bounded`).
async fn admit_within(
    within: Duration,
    questions: &impl Property,
    job: &Job,
) -> Result<(), Refused> {
    let unanswered = AtomicBool::new(false);
    let bounded = Bounded {
        questions,
        within,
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

/// `question`'s value. `unanswered` records that it got none: by the bound `within`, an error the
/// bus answered, as for a name with no owner yet, or a connection that failed.
async fn answered<T>(
    within: Duration,
    unanswered: &AtomicBool,
    question: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::time::timeout(within, question)
        .await
        .unwrap_or_else(|_| {
            Err(format!(
                "the buses did not answer a question within {within:?}"
            ))
        })
        .inspect_err(|_| unanswered.store(true, Ordering::Relaxed))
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

/// The questions of `questions`, each call with its answer within `within` (`answered`), as
/// doc_own_stack.md OS4 says: the four properties of a unit are four questions.
struct Bounded<'a, Q> {
    questions: &'a Q,
    within: Duration,
    unanswered: &'a AtomicBool,
}

impl<Q> Bounded<'_, Q> {
    async fn ask<T>(&self, question: impl Future<Output = Result<T, String>>) -> Result<T, String> {
        answered(self.within, self.unanswered, question).await
    }
}

impl<Q: Property> Questions for Bounded<'_, Q> {
    async fn user_manager(&self) -> Result<String, String> {
        self.ask(self.questions.user_manager()).await
    }

    async fn credentials(&self, peer: &str) -> Result<Credentials, String> {
        self.ask(self.questions.credentials(peer)).await
    }

    async fn unit_by_pidfd(
        &self,
        manager: Manager<'_>,
        pidfd: BorrowedFd<'_>,
    ) -> Result<(OwnedObjectPath, String), String> {
        self.ask(self.questions.unit_by_pidfd(manager, pidfd)).await
    }

    async fn main_pid(&self, manager: Manager<'_>, path: &OwnedObjectPath) -> Result<u32, String> {
        self.ask(self.questions.main_pid(manager, path)).await
    }

    async fn unit(&self, manager: Manager<'_>, path: &OwnedObjectPath) -> Result<Unit, String> {
        bus_caller::unit_from(|interface, name| {
            self.ask(self.questions.property(manager, path, interface, name))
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
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc::error::TrySendError;
    use tokio::sync::Semaphore;

    /// The bound of a question, in the tests.
    const WITHIN: Duration = Duration::from_millis(20);
    /// Limits no test reaches, with a short pause.
    const LONG: Limits = Limits {
        check: Duration::from_secs(3600),
        pause: Duration::from_millis(5),
    };
    /// Limits every test that waits for them reaches.
    const SHORT: Limits = Limits {
        check: Duration::from_millis(500),
        ..LONG
    };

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
                connected: Instant::now(),
            },
            client,
        )
    }

    /// The `origin` thread of `attempt`, and the loop its verdicts come to.
    struct Thread {
        event_loop: EventLoop<'static, Vec<Verdict>>,
        jobs: Sender<Job>,
        verdicts: Vec<Verdict>,
    }

    impl Thread {
        fn start(
            limits: Limits,
            attempt: impl AsyncFn(&Job) -> Result<(), Refused> + Send + 'static,
        ) -> Self {
            let event_loop = EventLoop::try_new().expect("loop");
            let done = |verdicts: &mut Vec<Verdict>, verdict| verdicts.push(verdict);
            let jobs = start(&event_loop.handle(), limits, attempt, done).expect("origin thread");
            Self {
                event_loop,
                jobs,
                verdicts: Vec::new(),
            }
        }

        /// The first `count` verdicts, or those that came in thirty seconds.
        fn wait(&mut self, count: usize) -> &[Verdict] {
            let deadline = Instant::now() + Duration::from_secs(30);
            while self.verdicts.len() < count && Instant::now() < deadline {
                self.event_loop
                    .dispatch(Some(Duration::from_millis(5)), &mut self.verdicts)
                    .expect("dispatch");
            }
            &self.verdicts
        }
    }

    /// Whether `job` is one of the clients a test sets apart from the others.
    fn apart(job: &Job) -> bool {
        job.peer.grants.by_origin == [Privilege::ToplevelList]
    }

    /// Each job comes back to the loop with the verdict of its check, its connection and grants
    /// with it; the loop never runs the check.
    #[test]
    fn each_job_comes_back_to_the_loop_with_its_verdict() {
        let looping = std::thread::current().id();
        let mut thread = Thread::start(LONG, async move |job: &Job| {
            assert_ne!(std::thread::current().id(), looping);
            match apart(job) {
                true => Err(Refused::Final("refused".into())),
                false => Ok(()),
            }
        });
        let (admitted, _a) = job(vec![Privilege::TopLayers]);
        let (refused, _r) = job(vec![Privilege::ToplevelList]);
        thread.jobs.try_send(admitted).expect("queued");
        thread.jobs.try_send(refused).expect("queued");
        let verdicts = thread.wait(2);
        assert_eq!(verdicts.len(), 2);
        for verdict in verdicts {
            let expected = match apart(&verdict.job) {
                true => Err("refused".to_owned()),
                false => Ok(()),
            };
            assert_eq!(verdict.admitted, expected);
        }
    }

    /// While the checks hang, `JOBS` clients have a place, the queue takes `JOBS` more and gives
    /// the next one back at once: the loop never waits for it. Once the checks answer, those that
    /// waited for a place have their verdicts too.
    #[test]
    fn a_full_queue_gives_the_job_back_at_once() {
        let hold = Arc::new(Semaphore::new(0));
        let held = hold.clone();
        let mut thread = Thread::start(LONG, async move |_: &Job| {
            held.acquire().await.expect("the semaphore").forget();
            Ok(())
        });
        let mut clients = Vec::new();
        let started = Instant::now();
        let overflow = loop {
            let (job, client) = job(vec![Privilege::TopLayers]);
            match thread.jobs.try_send(job) {
                Ok(()) => clients.push(client),
                Err(TrySendError::Full(job)) => break job,
                Err(TrySendError::Closed(_)) => panic!("the thread is gone"),
            }
            assert!(clients.len() <= 2 * JOBS, "the queue is not bounded");
        };
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(clients.len() >= JOBS);
        assert!(overflow.peer.pid > 0);
        hold.add_permits(clients.len());
        assert_eq!(thread.wait(clients.len()).len(), clients.len());
    }

    /// A client that has gone while it waited is not checked: under a bus that does not answer,
    /// the clients systemd stopped and started again would otherwise fill the queue.
    #[test]
    fn a_client_that_has_gone_is_not_checked() {
        let mut thread = Thread::start(LONG, async |job: &Job| {
            assert!(apart(job), "a client that has gone is checked");
            Ok(())
        });
        let (gone, mut client) = job(vec![Privilege::TopLayers]);
        // What it sent before it went does not keep it.
        std::io::Write::write_all(&mut client, b"request").expect("sent");
        drop(client);
        let (living, _client) = job(vec![Privilege::ToplevelList]);
        thread.jobs.try_send(gone).expect("queued");
        thread.jobs.try_send(living).expect("queued");
        let first = thread.wait(1).first().expect("a verdict");
        assert!(apart(&first.job));
    }

    /// A client whose check hangs holds up no other: the second one's verdict comes while the
    /// first still waits for its own.
    #[test]
    fn a_check_that_hangs_holds_up_no_other_client() {
        let mut thread = Thread::start(LONG, async |job: &Job| match apart(job) {
            true => Ok(()),
            false => std::future::pending().await,
        });
        let (hangs, _a) = job(vec![Privilege::TopLayers]);
        let (answered, _b) = job(vec![Privilege::ToplevelList]);
        thread.jobs.try_send(hangs).expect("queued");
        thread.jobs.try_send(answered).expect("queued");
        let first = thread.wait(1).first().expect("a verdict");
        assert!(apart(&first.job));
        assert_eq!(first.admitted, Ok(()));
    }

    /// The limit counts from the connection of a client that waited for a place too: with every
    /// place held to the limit, the client behind them has its verdict at its own limit, not a
    /// second limit later.
    #[test]
    fn the_limit_counts_from_the_connection() {
        let mut thread = Thread::start(SHORT, async |_: &Job| std::future::pending().await);
        let started = Instant::now();
        let mut clients = Vec::new();
        for _ in 0..=JOBS {
            let (job, client) = job(vec![Privilege::TopLayers]);
            clients.push(client);
            // The thread may not have taken the first jobs from the queue yet.
            zbus::block_on(thread.jobs.send(job)).expect("queued");
        }
        let verdicts = thread.wait(clients.len());
        let elapsed = started.elapsed();
        assert_eq!(verdicts.len(), clients.len());
        assert!(verdicts.iter().all(|verdict| verdict.admitted.is_err()));
        assert!(elapsed >= SHORT.check, "{elapsed:?}");
        assert!(elapsed < SHORT.check * 2, "{elapsed:?}");
    }

    /// A client that leaves while its check is asked again is asked about no more, and frees its
    /// place: with every place taken by such clients, one that waits behind them is admitted.
    #[test]
    fn a_client_that_leaves_while_asked_again_frees_its_place() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = attempts.clone();
        let clients = Arc::new(Mutex::new(Vec::new()));
        let leaving = clients.clone();
        let mut thread = Thread::start(LONG, async move |job: &Job| {
            if apart(job) {
                return Ok(());
            }
            // The clients leave together, during the second attempt on the last of them.
            if counted.fetch_add(1, Ordering::Relaxed) + 1 == 2 * JOBS {
                leaving.lock().expect("clients").clear();
            }
            Err(Refused::Unanswered("no answer".into()))
        });
        let mut leaving = Vec::new();
        for _ in 0..JOBS {
            let (job, client) = job(vec![Privilege::TopLayers]);
            clients.lock().expect("clients").push(client);
            leaving.push(job);
        }
        for job in leaving {
            thread.jobs.try_send(job).expect("queued");
        }
        let (waiting, _client) = job(vec![Privilege::ToplevelList]);
        zbus::block_on(thread.jobs.send(waiting)).expect("queued");
        let first = thread.wait(1).first().expect("a verdict");
        assert!(apart(&first.job), "a client that left has a verdict");
        assert_eq!(first.admitted, Ok(()));
        // Each has at most the attempt that was under way when it left.
        let made = attempts.load(Ordering::Relaxed);
        assert!((2 * JOBS..=3 * JOBS).contains(&made), "{made} attempts");
        std::thread::sleep(LONG.pause * 10);
        assert_eq!(attempts.load(Ordering::Relaxed), made, "asked again");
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
    /// no value the first `hangs` times it is asked: the error `error`, or no answer at all.
    struct Slow {
        systemd: Systemd,
        hang: &'static str,
        hangs: usize,
        error: Option<&'static str>,
        asked: AtomicUsize,
    }

    impl Slow {
        fn new(job: &Job, hang: &'static str, hangs: usize, error: Option<&'static str>) -> Self {
            Self {
                systemd: systemd(job),
                hang,
                hangs,
                error,
                asked: AtomicUsize::new(0),
            }
        }

        async fn ask(&self, question: &str) -> Result<(), String> {
            if question == self.hang && self.asked.fetch_add(1, Ordering::Relaxed) < self.hangs {
                match self.error {
                    Some(error) => return Err(error.into()),
                    None => std::future::pending().await,
                }
            }
            Ok(())
        }
    }

    impl Questions for Slow {
        async fn user_manager(&self) -> Result<String, String> {
            self.ask("user_manager").await?;
            self.systemd.user_manager().await
        }

        async fn credentials(&self, peer: &str) -> Result<Credentials, String> {
            self.ask("credentials").await?;
            self.systemd.credentials(peer).await
        }

        async fn unit_by_pidfd(
            &self,
            manager: Manager<'_>,
            pidfd: BorrowedFd<'_>,
        ) -> Result<(OwnedObjectPath, String), String> {
            self.ask("unit_by_pidfd").await?;
            self.systemd.unit_by_pidfd(manager, pidfd).await
        }

        async fn main_pid(
            &self,
            manager: Manager<'_>,
            path: &OwnedObjectPath,
        ) -> Result<u32, String> {
            self.ask("main_pid").await?;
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
            self.ask(name).await?;
            self.systemd.property(manager, path, interface, name).await
        }
    }

    /// The verdict on `job` of `questions`, asked as `ask` asks the buses.
    fn settled(limits: Limits, job: Job, questions: &Slow) -> Result<(), String> {
        let attempt = async |job: &Job| admit_within(WITHIN, questions, job).await;
        let verdict = zbus::block_on(settle(limits, &attempt, job));
        verdict.expect("the client has not gone").admitted
    }

    /// Attempts cut by a question left unanswered are asked again, and the client is admitted
    /// once one has every answer (#1714).
    #[test]
    fn attempts_cut_by_a_timeout_are_asked_again_until_one_admits() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let slow = Slow::new(&job, "user_manager", 3, None);
        let started = Instant::now();
        assert_eq!(settled(LONG, job, &slow), Ok(()));
        assert_eq!(slow.asked.load(Ordering::Relaxed), 4);
        assert!(started.elapsed() >= WITHIN * 3);
    }

    /// An error the bus answers at once is no answer to the question either: a user manager that
    /// has no name on the bus yet has one a moment later.
    #[test]
    fn an_error_answered_at_once_is_asked_again() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let error = "org.freedesktop.DBus.Error.NameHasNoOwner";
        let slow = Slow::new(&job, "user_manager", 1, Some(error));
        assert_eq!(settled(LONG, job, &slow), Ok(()));
        assert_eq!(slow.asked.load(Ordering::Relaxed), 2);
    }

    /// Answers that place the client elsewhere refuse it at once, and are not asked again.
    #[test]
    fn a_refusal_is_not_asked_again() {
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let mut slow = Slow::new(&job, "user_manager", 0, None);
        slow.systemd.fragment = "/home/user/.config/systemd/user/athanor-bar.service".into();
        let refused = settled(LONG, job, &slow);
        assert!(
            refused
                .as_ref()
                .is_err_and(|why| why.contains("is defined by")),
            "{refused:?}"
        );
        assert_eq!(slow.asked.load(Ordering::Relaxed), 1);
    }

    /// Every question has its own bound, a later one and each of a unit's four properties too:
    /// one that hangs, or fails, ends its attempt and not the check, so the next admits; one that
    /// never has a value leaves the client without an answer at the limit (OS4, #1714).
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
                    for (error, says) in [
                        (None, "did not answer a question"),
                        (Some("no such object"), "no such object"),
                    ] {
                        let (first, _a) = job(vec![Privilege::TopLayers]);
                        let once = Slow::new(&first, hang, 1, error);
                        assert_eq!(settled(LONG, first, &once), Ok(()), "{hang}");
                        // Asked again: GetUnitByPIDFD is asked of both systemds in an attempt.
                        assert!(once.asked.load(Ordering::Relaxed) >= 2, "{hang}");
                        let (second, _b) = job(vec![Privilege::TopLayers]);
                        let never = Slow::new(&second, hang, usize::MAX, error);
                        let refused = settled(SHORT, second, &never);
                        assert!(
                            refused.as_ref().is_err_and(|why| why.contains(says)),
                            "{hang}: {refused:?}"
                        );
                        assert!(never.asked.load(Ordering::Relaxed) > 2, "{hang}");
                    }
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
        let asked = zbus::block_on(ask(&job));
        eprintln!("the origin check of the test's process: {asked:?}");
        assert!(asked.is_err());
    }

    /// A bus that takes the connection and never answers, not even the handshake: six clients
    /// that connect together, as the shell's do, are asked about again and again, and all have
    /// their verdict at the limit, none of them admitted (OS4, #1560, #1714).
    #[test]
    fn a_bus_that_never_answers_gives_every_client_its_verdict_at_the_limit() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = attempts.clone();
        let mut thread = Thread::start(SHORT, async move |job: &Job| {
            counted.fetch_add(1, Ordering::Relaxed);
            // The far ends stay open and silent until the attempt ends.
            let (session, _session_end) = UnixStream::pair().expect("socket pair");
            let (system, _system_end) = UnixStream::pair().expect("socket pair");
            let (session, system) = (Builder::unix_stream(session), Builder::unix_stream(system));
            ask_on(session, system, WITHIN, job).await
        });
        let started = Instant::now();
        let mut clients = Vec::new();
        for _ in 0..6 {
            let (job, client) = job(vec![Privilege::TopLayers]);
            clients.push(client);
            thread.jobs.try_send(job).expect("queued");
        }
        let verdicts = thread.wait(6);
        let elapsed = started.elapsed();
        assert_eq!(verdicts.len(), 6, "a silent bus held the thread");
        assert!(elapsed >= SHORT.check, "{elapsed:?}");
        assert!(elapsed < SHORT.check * 2, "{elapsed:?}");
        assert!(attempts.load(Ordering::Relaxed) > 6 * 2, "asked again");
        for verdict in verdicts {
            assert!(verdict.admitted.is_err(), "{:?}", verdict.admitted);
        }
    }

    /// A bus that closes the connection gave no answer: the check is asked again at once, not
    /// after the bound of a question, until the limit (#1714).
    #[test]
    fn a_bus_that_closes_the_connection_is_asked_again() {
        let attempts = AtomicUsize::new(0);
        let attempt = async |job: &Job| {
            attempts.fetch_add(1, Ordering::Relaxed);
            // The far ends close at once: the handshake fails, it does not time out.
            let (session, _) = UnixStream::pair().expect("socket pair");
            let (system, _) = UnixStream::pair().expect("socket pair");
            let (session, system) = (Builder::unix_stream(session), Builder::unix_stream(system));
            ask_on(session, system, ASK, job).await
        };
        let (job, _client) = job(vec![Privilege::TopLayers]);
        let verdict = zbus::block_on(settle(SHORT, &attempt, job)).expect("a verdict");
        assert!(
            verdict
                .admitted
                .as_ref()
                .is_err_and(|why| why.contains("the session bus")),
            "{:?}",
            verdict.admitted
        );
        assert!(attempts.load(Ordering::Relaxed) > 2);
    }
}
