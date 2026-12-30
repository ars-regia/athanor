//! The person is told when Super+Escape's request to logind fails (`lock.rs`,
//! doc_session_daemons.md SD4): real calls on private buses, the notice read as the
//! notification service gets it.

use super::keyboard_monitor::Bus;
use crate::lock::{lock_session, tell_if_unlocked, LOCK_TIMEOUT, NOTICE_CATALOG};
use athanor_i18n::Catalog;
use std::collections::HashMap;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use zbus::connection::Builder;
use zbus::Connection;
use zbus::OwnedVariant;

/// The notice a notice replaces, its summary and its urgency.
type Notice = (u32, String, Option<u8>);

#[derive(Clone, Default)]
struct Notices(Arc<Mutex<Vec<Notice>>>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notices {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        _body: &str,
        _actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        _expire_timeout: i32,
    ) -> u32 {
        let urgency = hints.get("urgency").and_then(|v| u8::try_from(v).ok());
        self.0
            .lock()
            .expect("the notices")
            .push((replaces_id, summary.to_owned(), urgency));
        7
    }
}

struct Login;

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Login {
    fn lock(&self) {}
}

fn notices_on(bus: &Bus) -> (Notices, Connection) {
    let notices = Notices::default();
    let server = bus
        .builder()
        .serve_at("/org/freedesktop/Notifications", notices.clone())
        .name("org.freedesktop.Notifications");
    let server = zbus::block_on(server.build()).expect("the notification service");
    (notices, server)
}

#[test]
fn a_lock_request_that_fails_is_told_and_one_that_is_answered_is_not() {
    let (system, session) = (Bus::start(), Bus::start());
    let (notices, _server) = notices_on(&session);
    let told = || notices.0.lock().expect("the notices").clone();

    // In the language of the PC the test runs on, as the notice is.
    let summary = Catalog::load(NOTICE_CATALOG).map_or_else(
        |_| "The screen did not lock".to_owned(),
        |catalog| catalog.tr("The screen did not lock").to_owned(),
    );
    let last = Mutex::new(0);
    let refused = lock_session(system.builder());
    assert!(refused.is_err(), "no logind is on this bus");
    tell_if_unlocked(refused, session.builder(), &last);
    assert_eq!(
        told(),
        [(0, summary.clone(), Some(2))],
        "a critical notice, which do not disturb does not hide"
    );
    let sending = last.lock().expect("the last notice");
    tell_if_unlocked(lock_session(system.builder()), session.builder(), &last);
    assert_eq!(told().len(), 1, "not while the same words are being sent");
    drop(sending);
    tell_if_unlocked(lock_session(system.builder()), session.builder(), &last);
    assert_eq!(
        told()[1..],
        [(7, summary, Some(2))],
        "in place of the first"
    );

    let login = system
        .builder()
        .serve_at("/org/freedesktop/login1/session/auto", Login)
        .name("org.freedesktop.login1");
    let _login = zbus::block_on(login.build()).expect("logind");
    let locked = lock_session(system.builder());
    assert!(locked.is_ok(), "{locked:?}");
    tell_if_unlocked(locked, session.builder(), &last);
    assert_eq!(told().len(), 2, "nothing is said of a request logind took");
}

/// A bus that accepts the connection and never says a word holds neither the request nor the
/// notice past the deadline, so no thread is left behind.
#[test]
fn a_bus_that_never_answers_holds_neither_the_request_nor_the_notice() {
    let dir = std::env::temp_dir().join(format!("athanor-sulphur-mute-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the bus's directory");
    let path = dir.join("bus");
    let _mute = UnixListener::bind(&path).expect("a mute bus");
    let address = format!("unix:path={}", path.display());
    let (ended, end) = mpsc::channel();
    let (asking, telling) = ((ended.clone(), address.clone()), (ended, address));
    std::thread::spawn(move || {
        let locked = lock_session(Builder::address(asking.1.as_str()));
        asking.0.send(("request", locked.is_err()))
    });
    std::thread::spawn(move || {
        let failed = Err(zbus::Error::Failure("no logind".into()));
        tell_if_unlocked(failed, Builder::address(telling.1.as_str()), &Mutex::new(0));
        telling.0.send(("notice", true))
    });
    let within = LOCK_TIMEOUT + Duration::from_secs(5);
    let mut over: Vec<_> = (0..2)
        .filter_map(|_| end.recv_timeout(within).ok())
        .collect();
    over.sort_unstable();
    std::fs::remove_dir_all(&dir).expect("the bus's directory removed");
    assert_eq!(over, [("notice", true), ("request", true)]);
}

/// The words are athanor-idle's, so its catalog translates them: they change together.
#[test]
fn the_catalog_of_the_notice_translates_its_words() {
    let po = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("../../{NOTICE_CATALOG}/{NOTICE_CATALOG}-1.0.0/po"));
    let read = |name: &str| std::fs::read_to_string(po.join(name)).expect("a catalog");
    let words = "msgid \"The screen did not lock\"\nmsgstr \"";
    assert!(read(&format!("{NOTICE_CATALOG}.pot")).contains(words));
    let italian = read("it.po");
    let (_, translated) = italian.split_once(words).expect("the words");
    assert!(!translated.starts_with('"'), "translated");
}
