//! The lock's readiness (doc_session.md, SN4): `READY=1` reaches `$NOTIFY_SOCKET` once, after the
//! fake logind found the session and gave the sleep inhibitor, and only where the compositor
//! offers the session lock. The real logind thread runs against a fake logind on a private
//! `dbus-daemon`; the compositor is a fake that offers the global or not.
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
use common::{Bus, Fake, Lock, Record, Setup};

/// A compositor that offers the session lock, or not, and is asked nothing else here.
struct Offering(bool);

impl Compositor for Offering {
    type Surface = u32;

    fn lock(&mut self) -> Result<(), String> {
        Err("not asked in this test".into())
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

    for offered in [true, false] {
        let bus = Bus::start();
        let fake = Fake::start(&bus, Setup::default());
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
        assert_eq!(found, Report::Ready { locked_hint: false });
        screen.report(&mut shell, found);
        // The session alone is not enough: the screen asked for the inhibitor, nothing more.
        assert!(matches!(fake.record(), Record::Inhibit(_)));
        assert_eq!(sent(&socket), None, "READY=1 before the inhibitor");
        assert_eq!(screen.readiness(), None);

        let held = lock.next();
        assert_eq!(held, Report::Inhibiting);
        screen.report(&mut shell, held);
        let expected = offered.then(|| b"READY=1".to_vec());
        assert_eq!(sent(&socket), expected, "offered: {offered}");
        assert_eq!(screen.readiness(), Some(offered));

        // The inhibitor taken again, as after each sleep, sends nothing more.
        lock.call(Call::TakeInhibitor);
        let again = lock.next();
        assert_eq!(again, Report::Inhibiting);
        screen.report(&mut shell, again);
        assert_eq!(sent(&socket), None, "a second READY=1");
    }
    fs::remove_dir_all(&dir).expect("rmdir");
}
