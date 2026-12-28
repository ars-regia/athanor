//! The person is told when Super+Escape's request to logind fails (`lock.rs`,
//! doc_session_daemons.md SD4): real calls on private buses, the notice read as the
//! notification service gets it.

use super::keyboard_monitor::Bus;
use crate::lock::{lock_session, tell_if_unlocked};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use zbus::zvariant::OwnedValue;
use zbus::Connection;

/// The summary and the urgency of each notice.
#[derive(Clone, Default)]
struct Notices(Arc<Mutex<Vec<(String, Option<u8>)>>>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notices {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        _app_name: &str,
        _replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        _body: &str,
        _actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        _expire_timeout: i32,
    ) -> u32 {
        let urgency = hints.get("urgency").and_then(|v| u8::try_from(v).ok());
        self.0
            .lock()
            .expect("the notices")
            .push((summary.to_owned(), urgency));
        1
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

    let refused = lock_session(system.builder());
    assert!(refused.is_err(), "no logind is on this bus");
    tell_if_unlocked(refused, session.builder());
    assert_eq!(
        told(),
        [("The screen did not lock".to_owned(), Some(2))],
        "a critical notice, which do not disturb does not hide"
    );

    let login = system
        .builder()
        .serve_at("/org/freedesktop/login1/session/auto", Login)
        .name("org.freedesktop.login1");
    let _login = zbus::block_on(login.build()).expect("logind");
    let locked = lock_session(system.builder());
    assert!(locked.is_ok(), "{locked:?}");
    tell_if_unlocked(locked, session.builder());
    assert_eq!(told().len(), 1, "nothing is said of a request logind took");
}
