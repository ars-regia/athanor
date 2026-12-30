//! The end-of-session dialogs on the Tokio side (doc_osd.md OD18): a call is dropped while the
//! session is locked (M25), the dialog opens with what logind says, counts down, and its answer
//! ends the session through athanor-services' logind module. The rules are `dialog.rs`'s. What
//! takes the person from an open dialog, the lock or a sleep, withdraws it. The
//! headset dialog's call is dropped while locked alike (OD19); the surface runs the rest.

use std::future::Future;
use std::io;
use std::time::Instant;

use athanor_osd::dialog::{Answer, Ask, Dialog, Facts};
use athanor_services::logind::{self, SessionEnd};
use athanor_services::runtime::Buses;
use athanor_unit::crash_loop::boottime;
use tokio::sync::{mpsc, watch};

use crate::surface::Input;

/// What happens to the session's dialogs while nobody answers them.
pub enum Event {
    /// The open dialog closed: the person is no longer there to stop it.
    Withdrawn(Input),
    /// The call of a confirmed dialog failed: the session goes on.
    Failed(SessionEnd),
}

pub struct Session {
    buses: Buses,
    dialog: Option<Dialog>,
    /// When the open dialog opened.
    opened: Option<Clocks>,
    /// logind's `LockedHint`, `None` while unknown ([`logind::follow_locked`]).
    locked: watch::Receiver<Option<bool>>,
    /// The calls that failed, from the tasks that made them.
    failed: mpsc::UnboundedSender<SessionEnd>,
    failures: mpsc::UnboundedReceiver<SessionEnd>,
}

impl Session {
    pub fn new(buses: Buses, locked: watch::Receiver<Option<bool>>) -> Session {
        let (failed, failures) = mpsc::unbounded_channel();
        Session {
            buses,
            dialog: None,
            opened: None,
            locked,
            failed,
            failures,
        }
    }

    /// When the open dialog's view next changes.
    pub fn next(&self) -> Option<Instant> {
        self.dialog.as_ref()?.next(Instant::now())
    }

    /// Opens `ask`, or replaces the open dialog's kind in place. Dropped, with one journal
    /// line, while the session is locked, and when logind cannot tell whether it is (M25); the
    /// error says which, for the caller's reply, and logind's own error stays in the journal
    /// (OD4: the reply reveals no more than the screen). The lock state is read last, so the wait
    /// for the rest of what logind says does not outdate it.
    pub async fn ask(&mut self, ask: Ask) -> Result<Input, String> {
        let mut facts = Facts::default();
        if ask != Ask::LogOut {
            match logind::inhibitors(&self.buses).await {
                Ok(inhibitors) => facts.inhibitors = inhibitors,
                Err(error) => tracing::warn!(%error, "logind listed no inhibitor; none is shown"),
            }
        }
        if ask == Ask::Restart {
            match logind::firmware_setup(&self.buses).await {
                Ok(offered) => facts.firmware = offered,
                Err(error) => tracing::info!(%error, "no firmware setup is offered"),
            }
        }
        unlocked(logind::locked(&self.buses).await, &format!("{ask:?}"))?;
        self.open(ask, facts)
    }

    fn open(&mut self, ask: Ask, facts: Facts) -> Result<Input, String> {
        let opened = clocks().map_err(|error| {
            tracing::error!(%error, ?ask, "the clocks cannot be read; the call is dropped");
            "the clocks cannot be read".to_owned()
        })?;
        let now = opened.0;
        self.opened = Some(opened);
        let mut dialog = Dialog::open(ask, facts, now);
        let announce = dialog.announcement(now, true);
        let view = dialog.view(now);
        self.dialog = Some(dialog);
        Ok(Input::Dialog(Some(view), announce))
    }

    /// The headset question for `card`, for the surfaces to show (OD19), dropped as [`Session::ask`] drops a call
    /// while the session is locked or its lock state is unknown.
    pub async fn headset(&self, card: u32) -> Result<Input, String> {
        unlocked(
            logind::locked(&self.buses).await,
            &format!("ConfirmHeadset({card})"),
        )?;
        Ok(Input::Headset(card))
    }

    /// The next [`Event`]: the open dialog closes once the session is locked, or its lock state
    /// unknown. Pending until then; nothing is lost when it is dropped.
    pub async fn event(&mut self) -> Event {
        loop {
            tokio::select! {
                Some(end) = self.failures.recv() => return Event::Failed(end),
                Ok(()) = self.locked.changed() => {
                    let locked = *self.locked.borrow_and_update();
                    if locked != Some(false) && self.dialog.take().is_some() {
                        tracing::info!(?locked, "the session is locked; the dialog is withdrawn");
                        return Event::Withdrawn(Input::Dialog(None, None));
                    }
                }
                // The follower ends with the runtime, and `end` asks logind itself.
                else => std::future::pending().await,
            }
        }
    }

    /// The countdown's second: the view again, the last call's announcement, or at zero the
    /// call of a confirmation. A dialog open across a sleep of the machine, which its countdown
    /// does not count, closes instead.
    pub fn tick(&mut self) -> Option<Input> {
        let now = Instant::now();
        self.dialog.as_ref()?;
        if self.slept() {
            self.dialog = None;
            tracing::info!("the machine slept; the open dialog is withdrawn");
            return Some(Input::Dialog(None, None));
        }
        let dialog = self.dialog.as_mut()?;
        if dialog.due(now) {
            let id = dialog.id();
            return self.answer(id, Answer::Confirm);
        }
        let announce = dialog.announcement(now, false);
        Some(Input::Dialog(Some(dialog.view(now)), announce))
    }

    /// The person's answer to the dialog `id`: it closes and makes its call, if any. A stale
    /// answer is dropped, and the open dialog stays.
    pub fn answer(&mut self, id: u64, answer: Answer) -> Option<Input> {
        let Some(dialog) = Dialog::answered(&mut self.dialog, id) else {
            tracing::info!(
                ?answer,
                "the answer is for a dialog that is gone; it is dropped"
            );
            return None;
        };
        if let Some(end) = dialog.answer(answer) {
            self.end(end);
        }
        Some(Input::Dialog(None, None))
    }

    fn slept(&self) -> bool {
        match (self.opened, clocks()) {
            (Some(opened), Ok(now)) => slept(opened, now),
            (None, _) => false,
            (_, Err(error)) => {
                tracing::error!(%error, "the clocks cannot be read; taken as a sleep");
                true
            }
        }
    }

    /// Makes the call apart from the keys, since logind answers in its own time and polkit may
    /// ask through its agent first.
    fn end(&self, end: SessionEnd) {
        let buses = self.buses.clone();
        let failed = self.failed.clone();
        tokio::spawn(async move {
            let (locked, call) = (logind::locked(&buses), logind::end(&buses, end));
            carry_out(end, locked, call, &failed).await;
        });
    }
}

/// A moment: the clock that stops while the machine sleeps, and the whole seconds of the one
/// that does not.
type Clocks = (Instant, i64);

fn clocks() -> io::Result<Clocks> {
    Ok((Instant::now(), boottime()?))
}

/// Whether the machine slept between `opened` and `now`, by more than the two seconds that
/// reading whole ones, and one clock after the other, may set them apart.
fn slept(opened: Clocks, now: Clocks) -> bool {
    let awake = now.0.saturating_duration_since(opened.0).as_secs();
    u64::try_from(now.1.saturating_sub(opened.1)).is_ok_and(|all| all > awake.saturating_add(2))
}

/// Makes `call`, which ends the session as `end` says, once `locked` says that it is not: read
/// again here, as the session may have locked since the dialog opened. A call that fails, or
/// that an unknown lock state drops, is told to `failed`, for the person; behind the lock
/// nobody is.
async fn carry_out<E: std::fmt::Display>(
    end: SessionEnd,
    locked: impl Future<Output = Result<bool, E>>,
    call: impl Future<Output = Result<(), E>>,
    failed: &mpsc::UnboundedSender<SessionEnd>,
) {
    let locked = locked.await;
    let mut tell = locked.is_err();
    if unlocked(locked, &format!("{end:?}")).is_ok() {
        tracing::info!(?end, "the session ends");
        if let Err(error) = call.await {
            tracing::error!(%error, ?end, "the session could not end");
            tell = true;
        }
    }
    if tell && failed.send(end).is_err() {
        tracing::error!("the overlay stopped; nobody is told");
    }
}

/// Whether a dialog's call goes on, from logind's lock state: dropped, with one journal line,
/// while the session is locked and when logind cannot tell (M25, OD19). The error is the
/// caller's reply, and logind's own error stays in the journal (OD4).
fn unlocked<E: std::fmt::Display>(locked: Result<bool, E>, call: &str) -> Result<(), String> {
    match locked {
        Ok(false) => Ok(()),
        Ok(true) => {
            tracing::info!(call, "the session is locked; the call is dropped");
            Err("the session is locked".into())
        }
        Err(error) => {
            tracing::warn!(%error, call, "the lock state is unknown; the call is dropped");
            Err("the session's lock state is unknown".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    fn session() -> (Session, watch::Sender<Option<bool>>) {
        let (lock, locked) = watch::channel(None);
        let buses = Buses::new(tokio::runtime::Handle::current());
        (Session::new(buses, locked), lock)
    }

    /// What closes the open dialog, if it closes at once.
    async fn withdrawn(session: &mut Session) -> Option<Input> {
        let wait = Duration::from_millis(100);
        match tokio::time::timeout(wait, session.event()).await {
            Ok(Event::Withdrawn(input)) => Some(input),
            Ok(Event::Failed(end)) => panic!("{end:?} failed"),
            Err(_) => None,
        }
    }

    #[tokio::test]
    async fn an_open_dialog_is_withdrawn_when_the_session_locks() {
        for locked in [Some(true), None] {
            let (mut session, lock) = session();
            session.open(Ask::PowerOff, Facts::default()).unwrap();
            lock.send_replace(Some(false));
            assert!(withdrawn(&mut session).await.is_none(), "unlocked");
            assert!(session.next().is_some(), "it counts down");

            lock.send_replace(locked);
            let closed = withdrawn(&mut session).await;
            assert!(
                matches!(closed, Some(Input::Dialog(None, None))),
                "{locked:?}"
            );
            assert_eq!(session.next(), None, "no countdown is left");
        }
    }

    /// logind says that the session locked while the dialog still waited for its facts.
    #[tokio::test]
    async fn a_lock_that_came_while_the_dialog_opened_withdraws_it() {
        let (mut session, lock) = session();
        lock.send_replace(Some(false));
        assert!(withdrawn(&mut session).await.is_none(), "no dialog is open");
        lock.send_replace(Some(true));
        session.open(Ask::Restart, Facts::default()).unwrap();
        let closed = withdrawn(&mut session).await;
        assert!(matches!(closed, Some(Input::Dialog(None, None))));
    }

    const DISPLAY: &str = "/org/freedesktop/login1/session/_31";

    /// A logind whose session locks while it answers for a dialog's facts.
    #[derive(Clone, Default)]
    struct Locking(Arc<AtomicBool>);

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl Locking {
        fn list_inhibitors(&self) -> Vec<(String, String, String, String, u32, u32)> {
            self.0.store(true, Ordering::SeqCst);
            Vec::new()
        }
    }

    struct Hint(Locking);

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl Hint {
        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.0 .0.load(Ordering::SeqCst)
        }
    }

    struct User;

    #[zbus::interface(name = "org.freedesktop.login1.User")]
    impl User {
        #[zbus(property)]
        fn display(&self) -> (String, zbus::OwnedObjectPath) {
            let path = zbus::OwnedObjectPath::try_from(DISPLAY).expect("a path");
            ("_31".into(), path)
        }
    }

    #[tokio::test]
    async fn a_dialog_reads_the_lock_after_the_rest_of_what_logind_says() {
        let logind = Locking::default();
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
        let server = zbus::connection::Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .p2p()
            .serve_at("/org/freedesktop/login1", logind.clone())
            .serve_at("/org/freedesktop/login1/user/self", User)
            .serve_at(DISPLAY, Hint(logind.clone()))
            .build();
        let client = zbus::connection::Builder::unix_stream(ours).p2p().build();
        let (client, _server) = tokio::try_join!(client, server).expect("logind");
        let (_lock, locked) = watch::channel(Some(false));
        let mut session = Session::new(Buses::with(client), locked);

        // A log out asks logind for nothing else, and the session is unlocked.
        assert!(session.ask(Ask::LogOut).await.is_ok());
        let asked = session.ask(Ask::PowerOff).await;
        assert!(logind.0.load(Ordering::SeqCst), "the facts were asked for");
        assert_eq!(asked.err().as_deref(), Some("the session is locked"));
    }

    #[tokio::test]
    async fn the_end_of_the_session_asks_again_whether_it_is_locked() {
        for (locked, made, told) in [
            (Ok(false), true, false),
            (Ok(true), false, false),
            (Err("gone"), false, true),
        ] {
            let called = Cell::new(false);
            let call = async {
                called.set(true);
                Ok(())
            };
            let (failed, mut failures) = mpsc::unbounded_channel();
            let locked_now = std::future::ready(locked);
            carry_out(SessionEnd::PowerOff, locked_now, call, &failed).await;
            assert_eq!(called.get(), made, "{locked:?}");
            assert_eq!(failures.try_recv().is_ok(), told, "{locked:?}");
        }
    }

    #[tokio::test]
    async fn a_session_that_could_not_end_is_told() {
        let (mut session, _lock) = session();
        let call = std::future::ready(Err("refused"));
        let unlocked = std::future::ready(Ok(false));
        carry_out(SessionEnd::Reboot, unlocked, call, &session.failed).await;
        let wait = Duration::from_millis(100);
        let event = tokio::time::timeout(wait, session.event()).await;
        assert!(matches!(event, Ok(Event::Failed(SessionEnd::Reboot))));
    }

    #[tokio::test]
    async fn a_countdown_does_not_go_on_after_a_sleep() {
        let (mut session, _lock) = session();
        session.open(Ask::PowerOff, Facts::default()).unwrap();
        assert!(matches!(session.tick(), Some(Input::Dialog(Some(_), _))));
        // As if the machine slept for a minute since.
        session.opened = session.opened.map(|(awake, all)| (awake, all - 60));
        assert!(matches!(session.tick(), Some(Input::Dialog(None, None))));
        assert_eq!(session.next(), None);
    }

    #[test]
    fn only_a_sleep_sets_the_clocks_apart() {
        let opened = (Instant::now(), 1000);
        let at = |awake, all| (opened.0 + Duration::from_millis(awake), all);
        for now in [
            at(0, 1000),
            at(100, 1001),
            at(59_900, 1060),
            at(59_900, 1061),
        ] {
            assert!(!slept(opened, now), "{now:?}");
        }
        assert!(slept(opened, at(20_000, 1023)));
        assert!(slept(opened, at(20_000, 30_000)));
    }

    #[test]
    fn confirm_headset_while_locked_is_dropped_with_one_journal_line() {
        assert_eq!(
            unlocked(Ok::<_, String>(false), "ConfirmHeadset(3)"),
            Ok(())
        );
        assert_eq!(
            unlocked(Ok::<_, String>(true), "ConfirmHeadset(3)"),
            Err("the session is locked".into())
        );
        assert_eq!(
            unlocked(Err("logind is gone"), "ConfirmHeadset(3)"),
            Err("the session's lock state is unknown".into())
        );
    }
}
