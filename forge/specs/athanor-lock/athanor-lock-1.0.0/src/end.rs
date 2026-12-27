//! What ends the lock: its own decision, and nothing it loads (doc_lock_and_prompts.md, LP10).

use std::time::Duration;

use gio::BusType;

/// The most the lock's start waits for each bus.
const BUS_WAIT: Duration = Duration::from_secs(2);

/// The lock alone decides when it ends (LP10): called once, before anything uses GIO.
pub fn decided_by_the_lock() {
    for bus in [BusType::Session, BusType::System] {
        let shared = glib::future_with_timeout(BUS_WAIT, gio::bus_get_future(bus));
        match glib::MainContext::default().block_on(shared) {
            Ok(Ok(connection)) => {
                connection.set_exit_on_close(false);
                // Kept for the life of the process.
                std::mem::forget(connection);
            }
            Ok(Err(error)) => eprintln!("<4>athanor-lock: no shared {bus:?} bus: {error}"),
            Err(_) => eprintln!("<4>athanor-lock: the {bus:?} bus did not answer in time"),
        }
    }
}
