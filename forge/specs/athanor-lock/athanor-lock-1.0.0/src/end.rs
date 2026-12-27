//! What ends the lock: its own decision, and nothing it loads (doc_lock_and_prompts.md, LP10).

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use gio::{BusType, Cancellable};

/// The most the lock's start waits for each bus.
const BUS_WAIT: Duration = Duration::from_secs(2);

/// The wait before a bus that could not be reached is tried again.
const RETRY: Duration = Duration::from_secs(1);

/// The lock alone decides when it ends (LP10): called once, before anything uses GIO. A bus that
/// refuses or does not answer yet holds the start no longer than [`BUS_WAIT`]; its thread goes on
/// until the connection GIO shares is there.
pub fn decided_by_the_lock() {
    for bus in [BusType::Session, BusType::System] {
        let (tell, told) = mpsc::channel();
        let started = thread::Builder::new()
            .name("bus-exit".into())
            .spawn(move || keep_open(bus, &tell));
        if let Err(error) = started {
            eprintln!("<3>athanor-lock: no thread for the shared {bus:?} bus: {error}");
        } else if told.recv_timeout(BUS_WAIT).is_err() {
            eprintln!("<4>athanor-lock: the {bus:?} bus did not answer in time");
        }
    }
}

/// Makes the connection to `bus` that GIO shares one whose close ends nothing, and tells after
/// the first attempt.
fn keep_open(bus: BusType, tell: &mpsc::Sender<()>) {
    let mut logged = false;
    loop {
        let shared = gio::bus_get_sync(bus, Cancellable::NONE);
        if let Ok(connection) = &shared {
            connection.set_exit_on_close(false);
        }
        // Nobody listens once the start has gone on.
        tell.send(()).ok();
        match shared {
            // Kept for the life of the process.
            Ok(connection) => return std::mem::forget(connection),
            Err(error) if !logged => {
                eprintln!("<4>athanor-lock: no shared {bus:?} bus yet: {error}");
                logged = true;
            }
            Err(_) => {}
        }
        thread::sleep(RETRY);
    }
}
