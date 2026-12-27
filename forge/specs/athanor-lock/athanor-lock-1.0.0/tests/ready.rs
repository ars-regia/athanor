//! The lock's readiness (doc_session.md, SN4): `READY=1` reaches `$NOTIFY_SOCKET` once, after the
//! fake logind found the session and gave the sleep inhibitor, and only where the compositor
//! offers the session lock, a session already locked at the start included (a restart while
//! locked). An inhibitor logind refuses because a sleep is in progress is an answer too (LP4).
//! The real logind thread runs against a fake logind on a private `dbus-daemon`; the
//! compositor is a fake that offers the global or not.
//!
//! `NOTIFY_SOCKET` is the process's: this binary has one test, which sets it before any thread
//! starts.

mod common;

use std::io::ErrorKind;
use std::os::unix::net::UnixDatagram;
use std::{env, fs, process};

use athanor_lock::aids::Aids;
use athanor_lock::card::Face;
use athanor_lock::logind::{Call, Report};
use athanor_lock::screen::{Compositor, Screen};
use athanor_lock::unlock::{Source, SOCKET};
use athanor_sal::Ui;
use athanor_style::variant::Variant;
use common::{Bus, Fake, Lock, Record, Refusal, Setup};

/// A compositor that offers the session lock, or not, and is asked nothing else here.
struct Offering(bool);

impl Compositor for Offering {
    type Surface = u32;

    fn lock(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn unlock(&mut self) -> Result<(), String> {
        Err("not asked in this test".into())
    }

    fn fail(&mut self, error: String) {
        panic!("the screen failed: {error}");
    }

    fn ui(&self, _: u32) -> Option<&Ui> {
        None
    }

    fn ui_mut(&mut self, _: u32) -> Option<&mut Ui> {
        None
    }

    fn bind_group(&mut self) -> Result<(), String> {
        Err("not asked in this test".into())
    }

    fn set_group(&mut self, _: u32) {}

    fn offers_session_lock(&self) -> bool {
        self.0
    }

    fn send_keys_to(&mut self, _: Self::Surface) {}
}

/// The next report that is not the trust state, which a lock asks for alongside.
fn next_not_seal(lock: &mut Lock) -> Report {
    loop {
        match lock.next() {
            Report::Seal(_) => continue,
            report => return report,
        }
    }
}

/// What the socket holds now, without waiting: `None` when nothing was sent.
fn sent(socket: &UnixDatagram) -> Option<Vec<u8>> {
    let mut buffer = [0u8; 64];
    match socket.recv(&mut buffer) {
        Ok(read) => Some(buffer[..read].to_vec()),
        Err(error) if error.kind() == ErrorKind::WouldBlock => None,
        Err(error) => panic!("recv: {error}"),
    }
}

#[test]
fn ready_is_sent_once_after_the_session_and_the_inhibitor_and_never_without_the_global() {
    let dir = env::temp_dir().join(format!("athanor-lock-ready-{}", process::id()));
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("notify");
    let socket = UnixDatagram::bind(&path).expect("bind");
    socket.set_nonblocking(true).expect("nonblocking");
    env::set_var("NOTIFY_SOCKET", &path);

    for (offered, locked_hint, asleep) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let bus = Bus::start();
        let setup = Setup {
            locked_hint,
            preparing_for_sleep: asleep,
            refuse_inhibit: asleep.then(|| Refusal::OperationInProgress("asleep".into())),
            ..Setup::default()
        };
        let inhibited = if asleep {
            Report::InhibitorRefused
        } else {
            Report::Inhibiting
        };
        let locks = locked_hint || asleep;
        let fake = Fake::start(&bus, setup);
        let mut lock = Lock::start(&bus);
        let (_source, _ping, watch) = Source::new().expect("source");
        let mut screen: Screen<u32> = Screen::new(
            lock.calls.clone(),
            watch,
            SOCKET.into(),
            Face::new(Variant::Light, None),
            Aids::none(),
            Box::new(|last| last),
        );
        let mut shell = Offering(offered);

        let found = lock.next();
        assert_eq!(
            found,
            Report::Ready {
                locked_hint,
                preparing_for_sleep: asleep
            }
        );
        screen.report(&mut shell, found);
        // The session alone is not enough: the screen asked for the inhibitor and, on a locked
        // session or during a sleep, for the lock.
        let records: Vec<Record> = (0..1 + usize::from(locks)).map(|_| fake.record()).collect();
        assert!(
            records
                .iter()
                .any(|record| matches!(record, Record::Inhibit(_))),
            "{records:?}"
        );
        assert_eq!(
            records
                .iter()
                .any(|record| matches!(record, Record::SetLockedHint(true))),
            locks,
            "{records:?}"
        );
        assert_eq!(sent(&socket), None, "READY=1 before the inhibitor");
        assert_eq!(screen.readiness(), None);

        let held = next_not_seal(&mut lock);
        assert_eq!(held, inhibited);
        screen.report(&mut shell, held);
        let expected = offered.then(|| b"READY=1".to_vec());
        assert_eq!(
            sent(&socket),
            expected,
            "offered: {offered}, locked: {locked_hint}"
        );
        assert_eq!(screen.readiness(), Some(offered));

        // The inhibitor taken again, as after each sleep, sends nothing more.
        lock.call(Call::TakeInhibitor);
        let again = next_not_seal(&mut lock);
        assert_eq!(again, inhibited);
        screen.report(&mut shell, again);
        assert_eq!(sent(&socket), None, "a second READY=1");
    }
    fs::remove_dir_all(&dir).expect("rmdir");
}
