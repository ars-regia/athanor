//! The lock alone decides when it ends (doc_lock_and_prompts.md, LP10). The addresses of the two
//! buses are the process's: this binary has one test, which sets them before any thread starts.

#[allow(dead_code)] // this binary needs the bus alone
mod common;

use std::env;
use std::time::{Duration, Instant};

use common::{Bus, Relay, Way, WAIT};

#[test]
fn the_lock_alone_decides_when_it_ends() {
    let mut session = Bus::start();
    let mut system = Bus::start();
    // The session bus does not answer at the lock's start, and does later.
    let relay = Relay::start(&session);
    relay.close_all(Way::Silent);
    env::set_var("DBUS_SESSION_BUS_ADDRESS", &relay.address);
    env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &system.address);
    athanor_lock::end::decided_by_the_lock();
    relay.close_all(Way::Open);

    let deadline = Instant::now() + WAIT;
    let shared = [gio::BusType::Session, gio::BusType::System].map(|bus| loop {
        // The attempt that the relay just closed may still be the shared one.
        match gio::bus_get_sync(bus, gio::Cancellable::NONE) {
            Ok(connection) => break connection,
            Err(error) => assert!(Instant::now() < deadline, "the bus: {error}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    });
    while shared.iter().any(gio::DBusConnection::exits_on_close) {
        assert!(Instant::now() < deadline, "a bus still ends the process");
        std::thread::sleep(Duration::from_millis(10));
    }

    // What asks for a bus that is back gets the connection the lock keeps, which ends nothing.
    // This test lets go of its own first: GIO opens a new one when nobody holds the last.
    let [session_bus, system_bus] = shared;
    relay.close_all(Way::Open);
    let deadline = Instant::now() + WAIT;
    while !session_bus.is_closed() {
        assert!(Instant::now() < deadline, "the session bus closes");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(session_bus);
    after_the_close();
    let session_bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .expect("the connection the lock keeps");
    assert!(
        !session_bus.exits_on_close(),
        "the bus that is back ends it"
    );

    session.kill();
    system.kill();
    let deadline = Instant::now() + WAIT;
    while !(session_bus.is_closed() && system_bus.is_closed()) {
        assert!(Instant::now() < deadline, "the connections close");
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(10));
    }
    after_the_close();
}

/// Runs what a close still brings: GIO's own notice of it holds the connection until then.
fn after_the_close() {
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(10));
    }
}
