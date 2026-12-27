//! The lock alone decides when it ends (doc_lock_and_prompts.md, LP10). The addresses of the two
//! buses are the process's: this binary has one test, which sets them before any thread starts.

#[allow(dead_code)] // this binary needs the bus alone
mod common;

use std::env;
use std::time::{Duration, Instant};

use common::{Bus, WAIT};

#[test]
fn the_lock_alone_decides_when_it_ends() {
    let mut session = Bus::start();
    let mut system = Bus::start();
    env::set_var("DBUS_SESSION_BUS_ADDRESS", &session.address);
    env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &system.address);
    athanor_lock::end::decided_by_the_lock();

    let shared = [gio::BusType::Session, gio::BusType::System]
        .map(|bus| gio::bus_get_sync(bus, gio::Cancellable::NONE).expect("the bus"));
    for connection in &shared {
        assert!(!connection.exits_on_close());
    }

    session.kill();
    system.kill();
    let deadline = Instant::now() + WAIT;
    while !shared.iter().all(gio::DBusConnection::is_closed) {
        assert!(Instant::now() < deadline, "the connections close");
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(10));
    }
    // What the close still brings.
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(10));
    }
}
