//! A system bus that accepts the connection and never says a word is a lock that failed: the
//! person is told (doc_session_daemons.md SD4). A process of its own: GIO reads the buses' addresses once.

mod common;

use std::os::unix::net::UnixListener;
use std::time::Duration;

use athanor_bar::{logind, power::Action};
use common::notices_on;

#[test]
fn a_lock_asked_of_a_bus_that_never_answers_is_told() {
    let dir = std::env::temp_dir().join(format!("athanor-bar-mute-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the bus's directory");
    let path = dir.join("bus");
    let _mute = UnixListener::bind(&path).expect("a mute bus");
    let session = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    session.up();
    let address = session.bus_address().expect("a bus");
    std::env::set_var(
        "DBUS_SYSTEM_BUS_ADDRESS",
        format!("unix:path={}", path.display()),
    );
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &address);
    let (_server, notices) = notices_on(&address);
    // The second press, while the first waits, asks nothing more and tells nothing more.
    let asked = glib::MainContext::default().block_on(glib::future_with_timeout(
        Duration::from_secs(10),
        async {
            let other = glib::spawn_future_local(logind::run_or_tell(Action::Lock));
            logind::run_or_tell(Action::Lock).await;
            other.await
        },
    ));
    std::fs::remove_dir_all(&dir).expect("the bus's directory removed");
    assert!(asked.is_ok(), "the request has a deadline");
    assert_eq!(notices.borrow().len(), 1);
    // `down` would wait for the process's own connections, which last as long as it does.
    session.stop();
}
