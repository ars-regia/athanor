//! The session lock of doc_lock_and_prompts.md (LP2). It installs athanor-unit's panic hook first,
//! then starts in the order of LP15 and of the plan of LP18 step 2 (task 5): the home held and the
//! system's files alone (LP14), the locale, the confinement while the process has one thread,
//! the logind thread, then Sal's loop, whose `start` makes the process non-dumpable once the
//! compositor has identified it (maintainer decision, 2026-11-21). In the loop it locks the session on
//! logind's `Lock` and before sleep, reading the user's variant again at each lock (LP14), and
//! unlocks it through `athanor-unlockd` or on logind's `Unlock` (`athanor_lock::screen`). It ends
//! non-zero on logind's fatal events, so the unit's restart brings it back, and locks again at
//! start while the session's `LockedHint` is set; the loss of a bus does not end it, and at the
//! return of the system bus it locks (LP10). It tells systemd it is ready once it can
//! lock: its session found, the sleep inhibitor held and the session lock offered
//! (`Screen::report`; doc_session.md, SN4).

use std::process::ExitCode;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use athanor_lock::account::Account;
use athanor_lock::aids::Aids;
use athanor_lock::card::Face;
use athanor_lock::confine::confine;
use athanor_lock::end;
use athanor_lock::group::Group;
use athanor_lock::logind::{self, Report};
use athanor_lock::screen::{Compositor, Screen};
use athanor_lock::system_files;
use athanor_lock::unlock::{Source, SOCKET};
use athanor_sal::driver::{OutputInfo, Role};
use athanor_sal::{Application, Key, KeyModifiers, Shell, SurfaceId, Ui};
use athanor_style::home::Home;
use athanor_style::variant::Variant;
use athanor_unit::{journal, notify};
use calloop::ping::Ping;

/// How long the lock runs before it resets its unit's restart back-off (doc_session.md, SN6).
const HEALTHY_RUN: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    athanor_unit::panic::install();
    // athanor-unit's helpers, notify's restart reset among them, warn through tracing.
    journal::init();
    // The home the user's settings are read in (LP14), held from now on, while the process is
    // dumpable and may read its own `/proc`; then the libraries find the system's files alone.
    let home = Arc::new(Home::open());
    system_files::alone();
    // The time locale of this thread, which draws the screen and formats its dates.
    if let Err(error) = athanor_i18n::use_time_locale() {
        eprintln!(
            "<4>athanor-lock: cannot load the time locale ({error}); dates are formatted in the C locale"
        );
    }
    athanor_lock::i18n::init();
    // Before any other thread, and failing closed: the lock never runs unconfined (LP15).
    if let Err(error) = confine(std::env::var_os("XDG_RUNTIME_DIR").as_deref()) {
        eprintln!(
            "<3>athanor-lock: cannot confine the process, refusing to run unconfined: {error}"
        );
        return ExitCode::FAILURE;
    }
    // After the confinement, which GIO's threads inherit, and before anything uses GIO.
    end::decided_by_the_lock();
    // What the lock shows of its user: the variant, from `color-scheme` and `high-contrast`
    // alone, never the accent, and the name from the passwd entry, read once (LP6).
    let face = Face::new(Variant::Light, Account::of_this_user());
    // The keys of the variant and of the accessibility menu (LP6, AX13). None is read here, only
    // at each lock, once it is asked for and before its first surface is drawn (LP14). After the
    // confinement, which leaves reads open: the menu's threads inherit it.
    let aids = Aids::system(home);
    let (source, ping, watch) = match Source::new() {
        Ok(source) => source,
        Err(error) => {
            eprintln!("<3>athanor-lock: cannot make the main loop's source: {error}");
            return ExitCode::FAILURE;
        }
    };
    let (sender, reports) = channel();
    // After the confinement, which the thread inherits (plan decision M3).
    let calls = match logind::spawn(logind::SYSTEM_BUS, sender, ping.clone()) {
        Ok(calls) => calls,
        Err(error) => {
            eprintln!("<3>athanor-lock: cannot start the logind thread: {error}");
            return ExitCode::FAILURE;
        }
    };
    // A guard that has run healthily resets its restart back-off (doc_session.md, SN6; LP10).
    if let Err(error) = notify::spawn_restart_reset(HEALTHY_RUN) {
        eprintln!("<4>athanor-lock: cannot arm RESTART_RESET=1: {error}");
    }
    let lock = Lock {
        reports,
        screen: Screen::new(calls, watch, SOCKET.into(), face, aids),
        group: None,
        ping,
        failure: None,
    };
    match athanor_sal::run_with(lock, source) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("<3>athanor-lock: {error}");
            ExitCode::FAILURE
        }
    }
}

struct Lock {
    reports: Receiver<Report>,
    /// Holds the sender of logind's calls for the life of the loop: dropping it ends the logind
    /// thread.
    screen: Screen<SurfaceId>,
    /// The seat's layout group, once the screen bound its manager.
    group: Option<Group>,
    /// Wakes the loop, for a failure of `start` to reach the first turn at once.
    ping: Ping,
    /// What `start` could not do, which ends the run at the first turn.
    failure: Option<String>,
}

/// Sal's `Shell` as the screen asks it, with the keyboard group bound on its connection.
struct Sal<'a>(&'a mut Shell, &'a mut Option<Group>);

impl Compositor for Sal<'_> {
    type Surface = SurfaceId;

    fn lock(&mut self) -> Result<(), String> {
        self.0.lock().map_err(|error| error.to_string())
    }

    fn unlock(&mut self) -> Result<(), String> {
        self.0.unlock().map_err(|error| error.to_string())
    }

    fn fail(&mut self, error: String) {
        self.0.fail(error.into());
    }

    fn ui(&self, surface: SurfaceId) -> Option<&Ui> {
        self.0.ui(surface)
    }

    fn ui_mut(&mut self, surface: SurfaceId) -> Option<&mut Ui> {
        self.0.ui_mut(surface)
    }

    /// Version 2, which names the layouts the chip cycles through.
    fn bind_group(&mut self) -> Result<(), String> {
        let group = Group::bind(self.0).map_err(|error| error.to_string())?;
        *self.1 = Some(group);
        Ok(())
    }

    fn set_group(&mut self, group: u32) {
        if let Some(kept) = self.1 {
            kept.set(group);
        }
    }

    fn offers_session_lock(&self) -> bool {
        self.0.offers("ext_session_lock_manager_v1")
    }

    fn send_keys_to(&mut self, surface: SurfaceId) {
        self.0.send_lock_keys_to(surface);
    }
}

impl Application for Lock {
    /// Sal calls it once, after the connection to the compositor and its first roundtrip and
    /// before any surface opens. Sulphur has read the lock's executable by then, so the process
    /// turns non-dumpable here: no core dump and no ptrace by the user, before any secret
    /// exists (LP1, LP15). A failure is fatal; nothing is locked before the first turn.
    fn start(&mut self) -> Vec<(Ui, Role)> {
        if let Err(error) = nix::sys::prctl::set_dumpable(false) {
            self.failure = Some(format!("cannot make the process non-dumpable: {error}"));
            self.ping.ping();
        }
        Vec::new()
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: athanor_sal::Event) {
        match event {
            athanor_sal::Event::Activated(widget) => {
                self.screen
                    .activated(&mut Sal(shell, &mut self.group), surface, widget);
            }
            athanor_sal::Event::Clicked(widget) => {
                self.screen
                    .clicked(&mut Sal(shell, &mut self.group), surface, widget);
            }
            athanor_sal::Event::Toggled(widget) => {
                self.screen
                    .toggled(&mut Sal(shell, &mut self.group), surface, widget);
            }
            athanor_sal::Event::Edited(widget) => {
                self.screen
                    .edited(&mut Sal(shell, &mut self.group), surface, widget);
            }
            athanor_sal::Event::Resized { .. } => {
                self.screen
                    .resized(&mut Sal(shell, &mut self.group), surface);
            }
            _ => {}
        }
    }

    fn pointer(&mut self, shell: &mut Shell, surface: SurfaceId, inside: bool) {
        self.screen
            .pointer(&mut Sal(shell, &mut self.group), surface, inside);
    }

    fn key(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        key: &Key,
        modifiers: KeyModifiers,
    ) -> bool {
        self.screen
            .pressed(&mut Sal(shell, &mut self.group), surface, key, modifiers)
    }

    fn shortcut(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        key: char,
        modifiers: KeyModifiers,
    ) -> bool {
        self.screen
            .shortcut(&mut Sal(shell, &mut self.group), surface, key, modifiers)
    }

    fn layout_changed(&mut self, shell: &mut Shell) {
        let name = shell.keyboard_layout().map(|(_, name)| name);
        self.screen
            .layout_changed(&mut Sal(shell, &mut self.group), name);
    }

    fn turn(&mut self, shell: &mut Shell) {
        if let Some(failure) = self.failure.take() {
            return shell.fail(failure.into());
        }
        while let Ok(report) = self.reports.try_recv() {
            self.screen.report(&mut Sal(shell, &mut self.group), report);
        }
        // The group's queue, drained after the driver's read, and its object made from the
        // seat's keyboard as Sal holds it now.
        let seen = self
            .group
            .as_mut()
            .and_then(|group| group.follow(shell.wl_keyboard()));
        if let Some(seen) = seen {
            self.screen
                .group(&mut Sal(shell, &mut self.group), seen.group, seen.layouts);
        }
        self.screen
            .turn(&mut Sal(shell, &mut self.group), Instant::now());
    }

    fn lock_surface(&mut self, _output: &OutputInfo) -> Option<Ui> {
        Some(self.screen.lock_surface())
    }

    fn output_changed(&mut self, shell: &mut Shell, surface: SurfaceId, _output: &OutputInfo) {
        self.screen
            .opened(&mut Sal(shell, &mut self.group), surface);
    }

    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.screen
            .closed(&mut Sal(shell, &mut self.group), surface);
    }

    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        self.screen.drawn(&mut Sal(shell, &mut self.group), surface);
    }

    fn locked(&mut self, shell: &mut Shell) {
        self.screen.locked(&mut Sal(shell, &mut self.group));
    }

    fn finished(&mut self, shell: &mut Shell) {
        self.screen.finished(&mut Sal(shell, &mut self.group));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sal's run needs a compositor, so the hook it calls after the connection is driven here
    /// alone: the only test of this binary, as the flag is the process's.
    #[test]
    fn the_lock_is_not_dumpable_once_sal_has_connected() {
        let (_sender, reports) = channel();
        let (calls, _called) = tokio::sync::mpsc::unbounded_channel();
        let (_source, ping, watch) = Source::new().expect("source");
        let face = Face::new(Variant::Light, None);
        let mut lock = Lock {
            reports,
            screen: Screen::new(calls, watch, SOCKET.into(), face, Aids::none()),
            group: None,
            ping,
            failure: None,
        };
        assert!(nix::sys::prctl::get_dumpable().expect("get_dumpable"));
        assert!(
            lock.start().is_empty(),
            "the lock opens no surface at start"
        );
        assert_eq!(lock.failure, None);
        assert!(!nix::sys::prctl::get_dumpable().expect("get_dumpable"));
    }
}
