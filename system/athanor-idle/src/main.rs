//! `athanor-idle`, the idle daemon (doc_session_daemons.md, SD3, SD4, SD5).
//!
//! The main thread runs the GLib main loop, on which GSettings reports changes of
//! `org.athanor.desktop.idle` and of `enable-animations`, and on which the store of
//! cosmic-settings' Power page is watched and followed (SD3). The Wayland connection, the
//! sequence and the buses run on a Tokio thread of their own, which the GLib thread tells of
//! every change.

use std::cell::RefCell;
use std::error::Error as StdError;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use athanor_idle::battery::Battery;
use athanor_idle::bus::LOCK_TIMEOUT;
use athanor_idle::confine;
use athanor_idle::i18n::{self, tr};
use athanor_idle::orders::{Heard, Orders};
use athanor_idle::wayland::{Display, Notice, Which};
use athanor_idle::{
    bus, choose, follow, screensaver, Action, Config, Event, Hold, Origin, Sequence, Timeouts,
    Timer,
};
use athanor_sulphur_client::idle as power_page;
use athanor_unit::{journal, notify, sandbox};
use futures_util::StreamExt;
use gio::prelude::*;
use tokio::io::Interest;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::watch;

/// The run after which the manager is told the daemon is healthy (doc_session.md, SN6).
const HEALTHY_RUN: std::time::Duration = std::time::Duration::from_secs(60);

const SCHEMA: &str = "org.athanor.desktop.idle";
const INTERFACE: &str = "org.gnome.desktop.interface";

/// What the GLib thread reads and the sequence needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Prefs {
    config: Config,
    reduced_motion: bool,
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
    else {
        tracing::error!("no absolute XDG_RUNTIME_DIR");
        return ExitCode::FAILURE;
    };
    // Before any GIO object and any thread: GLib's worker threads, zbus and Tokio are confined
    // from their first instruction (SD17).
    let confined = sandbox::ensure_single_threaded().and_then(|()| {
        let (dir, grants) = confine::daemon(&runtime, power_page::user_dir().as_deref(), |name| {
            std::env::var_os(name)
        })?;
        grants.apply()?;
        Ok(dir)
    });
    let dir = match confined {
        Ok(dir) => dir,
        Err(error) => {
            tracing::error!(%error, "refusing to run unconfined");
            return ExitCode::FAILURE;
        }
    };
    i18n::init();
    let Some((_watched, received)) = watch_settings() else {
        return ExitCode::FAILURE;
    };
    std::thread::spawn(move || {
        if let Err(error) = serve(dir, received) {
            tracing::error!(%error, "athanor-idle stopped");
        }
        std::process::exit(1);
    });
    // A guard that has run healthily resets its restart back-off (doc_session.md, SN6).
    if let Err(error) = notify::spawn_restart_reset(HEALTHY_RUN) {
        tracing::warn!(%error, "cannot arm RESTART_RESET=1");
    }
    glib::MainLoop::new(None, false).run();
    ExitCode::SUCCESS
}

/// The schema `id`, or `None` when it is not installed (`Settings::new` would abort).
fn settings(id: &str) -> Option<gio::Settings> {
    let schema = gio::SettingsSchemaSource::default()?.lookup(id, true)?;
    Some(gio::Settings::new_full(
        &schema,
        None::<&gio::SettingsBackend>,
        None,
    ))
}

fn read(idle: &gio::Settings, interface: Option<&gio::Settings>) -> Prefs {
    Prefs {
        config: Config {
            blank_after: idle.uint("blank-after"),
            suspend_after_battery: idle.uint("suspend-after-battery"),
            suspend_after_ac: idle.uint("suspend-after-ac"),
        },
        reduced_motion: interface.is_some_and(|s| !s.boolean("enable-animations")),
    }
}

/// Writes each value; true when every write succeeded.
fn write(idle: &gio::Settings, writes: Vec<(follow::Field, u32)>) -> bool {
    let mut all = true;
    for (field, value) in writes {
        match idle.set_uint(field.key(), value) {
            Ok(()) => tracing::info!(
                "{} is {value}, from the Power page's {}",
                field.key(),
                field.store_key()
            ),
            Err(error) => {
                tracing::warn!(%error, "cannot write {}", field.key());
                all = false;
            }
        }
    }
    all
}

/// What the GLib thread keeps alive while the loop runs.
struct Watched {
    _idle: gio::Settings,
    _interface: Option<gio::Settings>,
    _monitor: Option<gio::FileMonitor>,
}

/// Runs SD16's migration once, follows the Power page, and sends the preferences at once and
/// at every change. `None` when the schema is not installed.
///
/// Every message is the whole current preferences, never a delta, so a newer one makes an older
/// one redundant: the channel keeps only the latest value and a burst of GSettings changes
/// (the GLib thread is not ours to slow down) costs no memory and loses nothing the daemon needs.
fn watch_settings() -> Option<(Watched, watch::Receiver<Prefs>)> {
    let Some(idle) = settings(SCHEMA) else {
        tracing::error!("the schema {SCHEMA} is not installed");
        return None;
    };
    let interface = settings(INTERFACE).filter(|s| {
        s.settings_schema()
            .is_some_and(|schema| schema.has_key("enable-animations"))
    });
    if interface.is_none() {
        tracing::warn!("{INTERFACE} enable-animations is not installed; the blank fades");
    }

    // A failed write leaves `migrated` false, so the next start copies again.
    if !idle.boolean("migrated") && write(&idle, follow::migrate(&power_page::read_user())) {
        if let Err(error) = idle.set_boolean("migrated", true) {
            tracing::warn!(%error, "cannot set migrated");
        }
    }

    let monitor = match power_page::user_dir() {
        None => {
            tracing::warn!("no home directory; the Power page is not followed");
            None
        }
        Some(dir) => match gio::File::for_path(&dir)
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            Err(error) => {
                tracing::warn!(%error, "cannot watch the Power page's store; it is not followed");
                None
            }
            Ok(monitor) => {
                let follow = RefCell::new(follow::Follow::start(&power_page::read_in(&dir)));
                let idle = idle.clone();
                monitor.connect_changed(move |_, _, _, _| {
                    let writes = follow.borrow_mut().changed(&power_page::read_in(&dir));
                    // A failed write is in the journal; the page's next change writes again.
                    write(&idle, writes);
                });
                Some(monitor)
            }
        },
    };

    let (send, received) = {
        let (idle, interface) = (idle.clone(), interface.clone());
        prefs_channel(move || read(&idle, interface.as_ref()))
    };
    let on_idle = send.clone();
    idle.connect_changed(None, move |_, _| on_idle());
    if let Some(interface) = &interface {
        interface.connect_changed(Some("enable-animations"), move |_, _| send());
    }
    Some((
        Watched {
            _idle: idle,
            _interface: interface,
            _monitor: monitor,
        },
        received,
    ))
}

/// The channel from the GLib thread to the daemon, and the call that publishes `read()`'s value
/// on it. It holds the latest value only; see `watch_settings`.
fn prefs_channel(
    read: impl Fn() -> Prefs + Clone,
) -> (impl Fn() + Clone, watch::Receiver<Prefs>) {
    let (changes, received) = watch::channel(read());
    // `send_replace` stores the value even when the daemon thread has stopped; the process is
    // then exiting.
    (
        move || {
            changes.send_replace(read());
        },
        received,
    )
}

fn serve(dir: PathBuf, received: watch::Receiver<Prefs>) -> Result<(), Box<dyn StdError>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(daemon(dir, received))
}

/// Which slot of `Driver::deadlines` a timer has.
fn slot(timer: Timer) -> usize {
    match timer {
        Timer::Fade => 0,
        Timer::LockDelay => 1,
        Timer::LockCheck => 2,
        Timer::LockLimit => 3,
    }
}

const TIMERS: [Timer; 4] = [
    Timer::Fade,
    Timer::LockDelay,
    Timer::LockCheck,
    Timer::LockLimit,
];

/// The sequence and what it acts on.
struct Driver {
    display: Display,
    sequence: Sequence,
    deadlines: [Option<Instant>; 4],
    /// The blank notification idled and has not resumed.
    blank_idle: bool,
    reduced_motion: bool,
    system: bus::System,
    /// The session bus, for the notice; it serves nothing.
    notices: zbus::Connection,
    answers: UnboundedSender<Event>,
}

impl Driver {
    fn handle(&mut self, event: Event) {
        let actions = self.sequence.handle(event);
        for action in actions {
            self.act(action);
        }
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::ShowOverlay { fade } => self.display.show_overlay(fade),
            Action::RemoveOverlay => self.display.remove_overlay(),
            Action::OutputsOff => self.display.set_outputs_off(true),
            Action::OutputsOn => self.display.set_outputs_off(false),
            Action::Arm { timer, after } => {
                self.deadlines[slot(timer)] = Some(Instant::now() + after);
            }
            Action::Cancel(timer) => self.deadlines[slot(timer)] = None,
            Action::LockSession => {
                let (system, answers) = (self.system.clone(), self.answers.clone());
                tokio::spawn(async move {
                    let Err(error) = system.lock().await else {
                        return;
                    };
                    tracing::warn!(%error, "LockSession failed");
                    if answers.send(Event::LockFailed).is_err() {
                        tracing::debug!("the daemon loop has stopped; the answer is dropped");
                    }
                });
            }
            Action::Suspend => {
                let system = self.system.clone();
                tokio::spawn(async move {
                    if let Err(error) = system.suspend().await {
                        // Not retried until the next idle period (SD4).
                        tracing::info!(%error, "the automatic suspend failed");
                    }
                });
            }
            Action::LogLockFailure => {
                tracing::warn!(
                    "the session is not locked about 14 s after the order; it is ordered again"
                );
            }
            Action::Notify(origin) => {
                let notices = self.notices.clone();
                let summary = match origin {
                    Origin::Idle => tr("Automatic lock failed"),
                    Origin::Person | Origin::Sleep => tr("The screen did not lock"),
                };
                tokio::spawn(async move {
                    if let Err(error) = bus::notify(&notices, &summary).await {
                        tracing::warn!(%error, "cannot show the notice {summary:?}");
                    }
                });
            }
        }
    }

    /// logind is on the bus, at the start or again: the hint is read now.
    async fn logind(&mut self) {
        let hint = self.system.hint().await;
        self.handle(Event::Logind { hint });
    }

    /// The timeouts in force; a changed blank timeout that had idled is withdrawn first.
    async fn apply(&mut self, timeouts: Timeouts) {
        if self.display.timeout(Which::Blank) != timeouts.blank && self.blank_idle {
            self.blank_idle = false;
            let hint = self.system.hint().await;
            self.handle(Event::Withdrawn { hint });
        }
        self.display.set_timeout(Which::Blank, timeouts.blank);
        self.display.set_timeout(Which::Suspend, timeouts.suspend);
    }

    /// `hold` is what the inhibitor table holds now, which a queued `idled` must respect.
    async fn notice(&mut self, notice: Notice, hold: Hold) {
        match notice {
            Notice::Idled(Which::Blank) => {
                self.blank_idle = true;
                let hint = self.system.hint().await;
                self.handle(Event::BlankIdled {
                    hint,
                    reduced_motion: self.reduced_motion,
                });
            }
            Notice::Resumed(Which::Blank) => {
                self.blank_idle = false;
                self.handle(Event::Resumed);
            }
            Notice::Idled(Which::Suspend) => self.handle(Event::SuspendIdled { hold }),
            Notice::Resumed(Which::Suspend) => {}
        }
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.deadlines.iter().flatten().min().copied()
    }

    /// The timers that are due, each checked again after the one before it acted.
    async fn expire(&mut self) {
        for timer in TIMERS {
            if !self.deadlines[slot(timer)].is_some_and(|at| at <= Instant::now()) {
                continue;
            }
            self.deadlines[slot(timer)] = None;
            let event = match timer {
                Timer::Fade => Event::FadeDone,
                Timer::LockDelay => Event::LockDue {
                    hint: self.system.hint().await,
                },
                Timer::LockCheck => Event::LockCheckDue {
                    hint: self.system.hint().await,
                },
                Timer::LockLimit => Event::LockLimit,
            };
            self.handle(event);
        }
    }
}

async fn daemon(
    dir: PathBuf,
    mut received: watch::Receiver<Prefs>,
) -> Result<(), Box<dyn StdError>> {
    let session = zbus::connection::Builder::session().build().await?;
    let session_query = zbus::connection::Builder::session().build().await?;
    let system_query = athanor_unit::bus_caller::system_bus()
        .method_timeout(LOCK_TIMEOUT)
        .build()
        .await?;
    let system_watch = athanor_unit::bus_caller::system_bus().build().await?;
    let (mut hold, mut ended) = screensaver::serve(
        &session,
        &session_query,
        &system_query,
        dir.join("inhibitors.json"),
    )
    .await?;
    let system = bus::System::new(system_query);
    // On the connection that owns the names, from this runtime's one thread, and through the GLib
    // main loop, which runs on the main thread (doc_session.md SN6).
    athanor_unit::watchdog::spawn_with(&session, glib_loop_answers);

    let mut changes = bus::upower_changes(&system_watch).await?;
    let mut owners = bus::upower_owners(&system_watch).await?;
    let mut orders = Orders::follow(&system_watch, &system).await?;
    let mut battery = Battery::new();
    let mut retry = read_battery(&system, &mut battery).await;

    let display = Display::connect()?;
    // A duplicate of the display's socket, which only tells when it is readable; it shares the
    // open file, so the display's own reads are non-blocking too.
    let socket = std::os::unix::net::UnixStream::from(display.fd()?);
    socket.set_nonblocking(true)?;
    let socket = tokio::net::UnixStream::from_std(socket)?;
    let mut prefs = *received.borrow_and_update();
    let (answers, mut answered) = mpsc::unbounded_channel();
    let mut driver = Driver {
        display,
        sequence: Sequence::new(),
        deadlines: [None; 4],
        blank_idle: false,
        reduced_motion: prefs.reduced_motion,
        system: system.clone(),
        notices: session_query,
        answers,
    };
    driver.logind().await;
    // Every read of `hold` is copied out before an await: a `watch::Ref` kept across one holds
    // the channel's read lock, and the drain's `send_replace` on this one thread then blocks it
    // for good (#2038; `await-holding-invalid-types` in clippy.toml).
    let held = *hold.borrow();
    driver
        .apply(choose(&prefs.config, battery.on_battery(), held))
        .await;
    driver.display.flush()?;
    tracing::info!("athanor-idle is running");

    loop {
        let deadline = driver.next_deadline();
        tokio::select! {
            changed = received.changed() => {
                changed.map_err(|_| "the settings thread stopped")?;
                prefs = *received.borrow_and_update();
                driver.reduced_motion = prefs.reduced_motion;
            }
            changed = hold.changed() => changed?,
            changed = changes.next() => {
                changed.ok_or("UPower's property stream ended")?;
                retry = read_battery(&system, &mut battery).await;
            }
            gained = owners.next() => {
                if gained.ok_or("UPower's owner stream ended")? {
                    retry = read_battery(&system, &mut battery).await;
                }
            }
            () = sleep_until(retry), if retry.is_some() => {
                retry = read_battery(&system, &mut battery).await;
            }
            ready = socket.readable() => {
                ready?;
                // A `WouldBlock` read clears the readiness until the next event.
                match socket.try_io(Interest::READABLE, || driver.display.read()) {
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    read => read?,
                }
                for notice in driver.display.dispatch()? {
                    let held = *hold.borrow();
                    driver.notice(notice, held).await;
                }
            }
            heard = orders.next() => match heard? {
                Heard::Said(event) => driver.handle(event),
                Heard::NewLogind => driver.logind().await,
            },
            () = sleep_until(deadline), if deadline.is_some() => driver.expire().await,
            Some(answer) = answered.recv() => driver.handle(answer),
            _ = &mut ended => return Err("the bus is no longer followed".into()),
        }
        let held = *hold.borrow();
        driver
            .apply(choose(&prefs.config, battery.on_battery(), held))
            .await;
        driver.display.flush()?;
    }
}

/// Reads `OnBattery` into `battery`: when to read again after a failure, `None` after a
/// success. A failure keeps what was known, mains before the first success.
async fn read_battery(system: &bus::System, battery: &mut Battery) -> Option<Instant> {
    let read = match system.on_battery().await {
        Ok(now) => Some(now),
        Err(error) => {
            tracing::warn!(%error, "cannot read UPower's OnBattery; kept as it was, read again later");
            None
        }
    };
    battery.answer(read).map(|wait| Instant::now() + wait)
}

async fn sleep_until(deadline: Option<Instant>) {
    if let Some(at) = deadline {
        tokio::time::sleep_until(at.into()).await;
    }
}

/// An empty task spawned on GLib's default context at the default priority, for the watchdog's
/// check (doc_session.md SN6). A spawned task never runs in place, even before the main loop of
/// `main` starts: only an iteration of that context runs it, so its completion proves that the
/// loop runs. A task left by a period that timed out runs once the loop resumes, and answers no one.
fn glib_loop_answers() -> glib::JoinHandle<()> {
    glib::MainContext::default().spawn(async {})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The watchdog's check answers only through an iteration of GLib's default context, never
    /// in place before the main loop runs (doc_session.md SN6).
    #[test]
    fn the_glib_check_answers_only_through_the_loop() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        let within = std::time::Duration::from_millis(100);
        let unanswered =
            runtime.block_on(async { tokio::time::timeout(within, glib_loop_answers()).await });
        assert!(unanswered.is_err(), "answered with no loop running");
        let answer = glib_loop_answers();
        let context = glib::MainContext::default();
        while context.iteration(false) {}
        let answered = runtime.block_on(async { tokio::time::timeout(within, answer).await });
        assert!(
            matches!(answered, Ok(Ok(()))),
            "no answer after the loop ran"
        );
    }

    fn prefs(blank_after: u32) -> Prefs {
        Prefs {
            config: Config {
                blank_after,
                suspend_after_battery: 0,
                suspend_after_ac: 0,
            },
            reduced_motion: false,
        }
    }

    /// A burst of changes faster than the daemon drains ends on the latest preferences. The
    /// channel is the production one: its type holds a single value.
    #[test]
    fn a_flood_of_changes_ends_on_the_latest() {
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (send, mut received) = {
            let counter = counter.clone();
            prefs_channel(move || {
                prefs(counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst))
            })
        };
        assert_eq!(*received.borrow_and_update(), prefs(0));
        for _ in 0..100_000 {
            send();
        }
        assert!(received.has_changed().is_ok_and(|changed| changed));
        assert_eq!(*received.borrow_and_update(), prefs(100_000));
        assert!(!received.has_changed().is_ok_and(|changed| changed));
    }
}
