//! The polkit authentication agent of doc_lock_and_prompts.md (LP11). It installs athanor-unit's
//! panic hook first, then starts in the order of LP11, D42 and the plan of LP18 step 5 (section
//! 3.2): the locale from `LANG`, the confinement while the process has one thread, the event
//! source, the bus thread, which inherits the confinement, then Sal's loop, whose `start` makes
//! the process non-dumpable once the compositor has identified it and only then asks the bus
//! thread to register with polkitd (`athanor_polkit_agent::agent`). Any failure ends it
//! non-zero, and the guard's restart brings it back (SN6).

use std::process::ExitCode;
use std::sync::mpsc::channel;
use std::time::Duration;

use athanor_polkit_agent::agent::Agent;
use athanor_polkit_agent::bus::{Bus, SYSTEM_BUS};
use athanor_polkit_agent::confine::confine;
use athanor_polkit_agent::i18n;
use athanor_polkit_agent::source::Source;
use athanor_unit::{journal, notify};

/// How long the agent runs before it resets its unit's restart back-off (doc_session.md, SN6).
const HEALTHY_RUN: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    athanor_unit::panic::install();
    // athanor-unit's helpers, notify's restart reset among them, warn through tracing.
    journal::init();
    // LP11: the user's locale, for the registration and for the dialog's own texts; PAM's come
    // in the system's language (D32).
    let locale = std::env::var("LANG")
        .ok()
        .filter(|lang| !lang.is_empty())
        .unwrap_or_else(|| "C".to_owned());
    i18n::init();
    // Before any other thread, and failing closed: the agent never runs unconfined (LP11).
    if let Err(error) = confine(std::env::var_os("XDG_RUNTIME_DIR").as_deref()) {
        eprintln!(
            "<3>athanor-polkit-agent: cannot confine the process, refusing to run unconfined: {error}"
        );
        return ExitCode::FAILURE;
    }
    let (source, ping, watch) = match Source::new() {
        Ok(source) => source,
        Err(error) => {
            eprintln!("<3>athanor-polkit-agent: cannot make the main loop's source: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (reports, received) = channel();
    let wake = ping.clone();
    // After the confinement, which the thread inherits (plan, section 3.2).
    let bus = match Bus::spawn(SYSTEM_BUS, &locale, reports, move || wake.ping()) {
        Ok(bus) => bus,
        Err(error) => {
            eprintln!("<3>athanor-polkit-agent: cannot start the bus thread: {error}");
            return ExitCode::FAILURE;
        }
    };
    // A guard that has run healthily resets its restart back-off (doc_session.md, SN6).
    if let Err(error) = notify::spawn_restart_reset(HEALTHY_RUN) {
        eprintln!("<4>athanor-polkit-agent: cannot arm RESTART_RESET=1: {error}");
    }
    match athanor_sal::run_with(Agent::new(received, bus, ping, watch), source) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("<3>athanor-polkit-agent: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use athanor_sal::Application;

    use super::*;

    /// Sal's run needs a compositor, so the hook it calls after the connection is driven here
    /// alone: the only test of this binary, as the flag is the process's. The bus thread, on a
    /// bus that does not exist, may have ended by the time `start` asks it to register: the
    /// process turns non-dumpable whatever the bus does, and before it asks.
    #[test]
    fn the_agent_is_not_dumpable_once_sal_has_connected() {
        let (_source, ping, watch) = Source::new().expect("source");
        let (reports, received) = channel();
        let bus = Bus::spawn("unix:path=/nonexistent/bus", "C", reports, || {}).expect("bus");
        let mut agent = Agent::new(received, bus, ping, watch);
        assert!(nix::sys::prctl::get_dumpable().expect("get_dumpable"));
        assert!(
            agent.start().is_empty(),
            "the agent opens no surface at start"
        );
        assert!(!nix::sys::prctl::get_dumpable().expect("get_dumpable"));
        assert!(
            !agent
                .failure()
                .is_some_and(|failure| failure.contains("dumpable")),
            "{:?}",
            agent.failure()
        );
    }
}
