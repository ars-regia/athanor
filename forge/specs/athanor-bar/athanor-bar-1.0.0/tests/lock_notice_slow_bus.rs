//! The lock has one deadline for the connection and the answer: a system bus that is slow to let
//! the bar in, and then a logind that says nothing, are told as soon as either alone
//! (doc_session_daemons.md SD4). A process of its own: GIO reads the buses' addresses once.

mod common;

use std::io::copy;
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::{Duration, Instant};

use athanor_bar::logind;
use common::{notices_on, serve, LOGIN_SESSION};

/// Less than the 5 s of the deadline, so the connection alone does not end it.
const SLOW: Duration = Duration::from_secs(4);

/// Hands the first connection to `listener` over to the bus at `path`, after `SLOW`.
fn slow_door(listener: UnixListener, path: String) {
    std::thread::spawn(move || {
        let (client, _) = listener.accept().expect("the bar's connection");
        std::thread::sleep(SLOW);
        let bus = UnixStream::connect(path).expect("the bus");
        let (mut from, mut to) = (
            client.try_clone().expect("the client's end"),
            bus.try_clone().expect("the bus's end"),
        );
        std::thread::spawn(move || copy(&mut from, &mut to));
        copy(&mut &bus, &mut &client)
    });
}

#[test]
fn a_slow_bus_and_a_silent_logind_share_one_deadline() {
    let buses = [(); 2].map(|()| gio::TestDBus::new(gio::TestDBusFlags::NONE));
    let [system, session] = buses.each_ref().map(|bus| {
        bus.up();
        bus.bus_address().expect("a bus")
    });
    let real = system
        .split([':', ','])
        .find_map(|part| part.strip_prefix("path="))
        .expect("a bus with a path")
        .to_owned();
    let door = std::env::temp_dir().join(format!("athanor-bar-slow-{}", std::process::id()));
    slow_door(UnixListener::bind(&door).expect("the slow door"), real);
    std::env::set_var(
        "DBUS_SYSTEM_BUS_ADDRESS",
        format!("unix:path={}", door.display()),
    );
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &session);
    let (_server, notices) = notices_on(&session);
    let (_login, locks) = serve(
        &system,
        "org.freedesktop.login1",
        "/org/freedesktop/login1/session/auto",
        LOGIN_SESSION,
        None,
        Duration::from_secs(60),
    );

    let asked = Instant::now();
    // The second press, while the first waits, asks nothing more.
    glib::MainContext::default().block_on(async {
        let other = glib::spawn_future_local(logind::lock_or_tell());
        logind::lock_or_tell().await;
        other.await.expect("the other press ends");
    });
    let waited = asked.elapsed();
    std::fs::remove_file(&door).expect("the slow door removed");
    assert_eq!(locks.borrow().len(), 1, "one request for the two presses");
    assert_eq!(notices.borrow().len(), 1, "the person is told");
    // Two deadlines, one after the other, would take 9 s.
    assert!(waited < Duration::from_secs(7), "told after {waited:?}");
    // `down` would wait for the process's own connections, which last as long as it does.
    buses.iter().for_each(gio::TestDBus::stop);
}
