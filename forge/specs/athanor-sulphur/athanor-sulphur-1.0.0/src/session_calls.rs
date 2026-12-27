//! The session-bus worker of the key bindings (doc_own_stack.md OS13, plan D5 to D7): one
//! thread, `session-calls`, makes the calls a bound key asks for, each a method without
//! arguments, and asks the user manager to run its commands as transient units, waiting for
//! each reply there, so the event loop never waits on the bus. The loop hands it requests
//! through a bounded queue; a full queue drops the request with a warning. A name with a
//! service file is started by the bus at its first call. A key forks nothing.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::time::Duration;

use athanor_bus_api::{control_center1, osd1};
use zbus::Variant;

/// A method of the session bus without arguments, and how a key's request for it is queued.
#[derive(Debug, PartialEq)]
pub(crate) struct Call {
    pub destination: &'static str,
    pub path: &'static str,
    pub interface: &'static str,
    pub method: &'static str,
    /// Whether the key acts while the session is locked; a request for a call without it,
    /// queued before a lock, is dropped.
    pub while_locked: bool,
    /// Whether requests for the call queued behind one that was just sent are dropped: a
    /// toggle pressed again while its first call waits is not replayed.
    pub coalesce: bool,
}

/// Super alone: the launcher shows, or hides when shown (LA8,
/// `athanor-launcher-1.0.0/src/bus.rs`).
pub(crate) const LAUNCHER: Call = Call {
    destination: "os.athanor.Launcher1",
    path: "/os/athanor/Launcher1",
    interface: "os.athanor.Launcher1",
    method: "Show",
    while_locked: false,
    coalesce: true,
};

/// Super+A: the application library shows, or hides when shown (LA8, LA12 stage 1,
/// `athanor-library-1.0.0/src/bus.rs`).
pub(crate) const LIBRARY: Call = Call {
    destination: "os.athanor.Library1",
    path: "/os/athanor/Library1",
    interface: "os.athanor.Library1",
    ..LAUNCHER
};

/// Super+C: the control center opens, or closes when open (CC9,
/// `athanor-control-center-1.0.0/src/bus.rs`).
pub(crate) const CONTROL_CENTER: Call = Call {
    destination: control_center1::NAME,
    path: control_center1::PATH,
    interface: control_center1::INTERFACE,
    method: "Toggle",
    while_locked: false,
    coalesce: true,
};

/// Super+W and XF86LaunchA: the overview shows, or hides when shown (doc_overview.md OV33,
/// `athanor-overview-1.0.0/src/bus.rs`).
pub(crate) const OVERVIEW: Call = Call {
    destination: "os.athanor.Overview1",
    path: "/os/athanor/Overview1",
    interface: "os.athanor.Overview1",
    method: "Toggle",
    while_locked: false,
    coalesce: true,
};

/// The three-finger swipe up: the overview shows, and stays shown when it is (OV33).
pub(crate) const OVERVIEW_SHOW: Call = Call {
    method: "Show",
    ..OVERVIEW
};

/// The three-finger swipe down: the overview hides, and stays hidden when it is (OV33).
pub(crate) const OVERVIEW_HIDE: Call = Call {
    method: "Hide",
    ..OVERVIEW
};

/// Alt+Tab: the window switcher opens on the window used before, or its selection moves on
/// (doc_overview.md OV21, `athanor-switcher-1.0.0/src/bus.rs`). Every press is sent, held Tabs
/// included, so it is not coalesced.
pub(crate) const SWITCHER_NEXT: Call = Call {
    destination: "os.athanor.Switcher1",
    path: "/os/athanor/Switcher1",
    interface: "os.athanor.Switcher1",
    method: "Next",
    while_locked: false,
    coalesce: false,
};

/// Alt+Shift+Tab: as Alt+Tab, the other way.
pub(crate) const SWITCHER_PREVIOUS: Call = Call {
    method: "Previous",
    ..SWITCHER_NEXT
};

/// A command the user manager runs as a transient unit (plan D6): a short name for the unit
/// and a fixed argument vector, whose first element is an absolute path; no shell reads it.
#[derive(Debug, PartialEq)]
pub(crate) struct Command {
    pub name: &'static str,
    pub argv: &'static [&'static str],
    /// Whether the key acts while the session is locked, as `Call::while_locked`.
    pub while_locked: bool,
    /// Whether a repeat queued while the command's request waits is dropped, as
    /// `Call::coalesce`: a toggle or a dialog, never a step.
    pub coalesce: bool,
}

/// A method of `os.athanor.Osd1`, which carries the key out and shows it (doc_osd.md OD3, OD4);
/// the bus starts athanor-osd through its service file when it is down. Each row keeps the
/// `while_locked` and `coalesce` of the row it replaced: a step is never coalesced, so five
/// presses are five steps (OD6).
const fn osd(method: &'static str, while_locked: bool, coalesce: bool) -> Call {
    Call {
        destination: osd1::NAME,
        path: osd1::PATH,
        interface: osd1::INTERFACE,
        method,
        while_locked,
        coalesce,
    }
}

/// `XF86AudioRaiseVolume`; also while locked (doc_lock_and_prompts.md section 1).
pub(crate) const VOLUME_UP: Call = osd("VolumeUp", true, false);
/// `XF86AudioLowerVolume`; also while locked.
pub(crate) const VOLUME_DOWN: Call = osd("VolumeDown", true, false);
/// `XF86MonBrightnessUp`; also while locked.
pub(crate) const BRIGHTNESS_UP: Call = osd("BrightnessUp", true, false);
/// `XF86MonBrightnessDown`; also while locked.
pub(crate) const BRIGHTNESS_DOWN: Call = osd("BrightnessDown", true, false);
/// `XF86AudioMute`; also while locked.
pub(crate) const MUTE: Call = osd("ToggleMute", true, true);
/// `XF86AudioMicMute`.
pub(crate) const MIC_MUTE: Call = osd("ToggleMicMute", false, true);
/// `XF86AudioPlay`.
pub(crate) const PLAY_PAUSE: Call = osd("PlayPause", false, true);
/// `XF86AudioNext`: a step.
pub(crate) const NEXT: Call = osd("Next", false, false);
/// `XF86AudioPrev`: a step.
pub(crate) const PREVIOUS: Call = osd("Previous", false, false);
/// Super+Shift+Escape: the log-out dialog (OD18).
pub(crate) const LOG_OUT: Call = osd("AskLogOut", false, true);
/// `XF86PowerOff`: the shut-down dialog (OD18).
pub(crate) const POWER_OFF: Call = osd("AskPowerOff", false, true);
/// `XF86KbdBrightnessUp`, a new row of OD3: a step.
pub(crate) const KEYBOARD_BRIGHTNESS_UP: Call = osd("KeyboardBrightnessUp", false, false);
/// `XF86KbdBrightnessDown`: a step.
pub(crate) const KEYBOARD_BRIGHTNESS_DOWN: Call = osd("KeyboardBrightnessDown", false, false);
/// `XF86KbdLightOnOff`: the keyboard backlight's next level.
pub(crate) const CYCLE_KEYBOARD_BRIGHTNESS: Call = osd("CycleKeyboardBrightness", false, true);
/// `XF86WLAN` and `XF86RFKill`: airplane mode.
pub(crate) const AIRPLANE: Call = osd("ToggleAirplane", false, true);

/// Super+Alt+S: `athanor-a11y toggle screen-reader` flips the screen reader's key, which
/// `athanor-a11y watch` follows (doc_accessibility.md AX3); a toggle, so a press repeated while
/// its request waits is not replayed. Not while locked (doc_lock_and_prompts.md section 1).
pub(crate) const SCREEN_READER: Command = Command {
    name: "screen-reader",
    argv: &["/usr/bin/athanor-a11y", "toggle", "screen-reader"],
    while_locked: false,
    coalesce: true,
};

/// What a key asks the worker for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Job {
    Call(&'static Call),
    Run(&'static Command),
    /// A command line of the user's (decision 38), run as `/bin/sh -c <line>`: never while
    /// the session is locked, and every press runs it.
    Shell(String),
}

/// The name of a user's command in its unit's name.
const USER_COMMAND: &str = "command";

impl Job {
    fn while_locked(&self) -> bool {
        match self {
            Self::Call(call) => call.while_locked,
            Self::Run(command) => command.while_locked,
            Self::Shell(_) => false,
        }
    }

    fn coalesce(&self) -> bool {
        match self {
            Self::Call(call) => call.coalesce,
            Self::Run(command) => command.coalesce,
            Self::Shell(_) => false,
        }
    }
}

/// A job a key asked for, stamped with the lock epoch it was asked in (`State::lock_epoch`).
#[derive(Debug, PartialEq)]
pub(crate) struct Request {
    pub job: Job,
    pub epoch: u64,
}

/// The requests the queue holds; the worker holds as many again that it took to coalesce.
const QUEUE: usize = 8;

/// How long a call waits for its reply, as logind's `Lock` (`lock.rs`).
const CALL_TIMEOUT: Duration = Duration::from_secs(5);

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// The loop's end of the worker's queue.
pub(crate) struct SessionCalls {
    queue: SyncSender<Request>,
}

impl SessionCalls {
    /// Queues `request` without waiting: a full queue, or a worker that has ended, drops it
    /// with a warning, and the next press asks again.
    pub(crate) fn send(&self, request: Request) {
        match self.queue.try_send(request) {
            Ok(()) => {}
            Err(TrySendError::Full(Request { job, .. })) => {
                tracing::warn!(
                    ?job,
                    "the session-bus queue is full; the key's job is dropped"
                );
            }
            Err(TrySendError::Disconnected(Request { job, .. })) => {
                tracing::warn!(
                    ?job,
                    "the session-bus worker has ended; the key's job is dropped"
                );
            }
        }
    }
}

/// Starts the worker, which reads the lock epoch from `epoch`; `None`, logged, when the thread
/// cannot start, and the keys of the bus then do nothing.
pub(crate) fn start(epoch: Arc<AtomicU64>) -> Option<SessionCalls> {
    let (queue, requests) = sync_channel(QUEUE);
    let spawned = std::thread::Builder::new()
        .name("session-calls".into())
        .spawn(move || work(&requests, &epoch, &mut SessionBus::default()));
    match spawned {
        Ok(_) => Some(SessionCalls { queue }),
        Err(error) => {
            tracing::error!(%error, "the session-bus worker did not start; the keys of the bus do nothing");
            None
        }
    }
}

/// The unit a command runs as: `app-athanor\x2dcompositor-<name>-<pid>x<n>.service`, systemd's
/// naming of an application's units, with `-` inside a component escaped as `\x2d`, `n` the
/// command's count in this run of the compositor.
fn unit_name(name: &str, pid: u32, n: u64) -> String {
    format!(
        r"app-athanor\x2dcompositor-{}-{pid}x{n}.service",
        name.replace('-', r"\x2d")
    )
}

/// The properties of the transient service that runs `argv`: its first element is executed
/// with the vector as is, by the user manager, which starts no shell, and the program gains no
/// privilege. With `Type=exec` a program that cannot be executed fails its unit, which the user
/// manager's journal records; the call's reply only says the job was queued.
fn transient_properties(argv: &[&str]) -> Vec<(&'static str, Variant<'static>)> {
    let args: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let program = args.first().cloned().unwrap_or_default();
    vec![
        ("ExecStart", Variant::from(vec![(program, args, false)])),
        ("Type", Variant::from("exec")),
        ("NoNewPrivileges", Variant::from(true)),
        ("CollectMode", Variant::from("inactive-or-failed")),
        ("Slice", Variant::from("app.slice")),
    ]
}

/// Where the worker sends a job; the bus, or a test's record.
trait Bus {
    /// Opens the connection when there is none, before the job's epoch is read: false, logged,
    /// when it cannot be opened.
    fn connect(&mut self) -> bool;
    fn call(&mut self, call: &Call);
    /// Starts `argv` as the transient unit `unit`; `name` names the command in the log.
    fn run(&mut self, unit: &str, name: &'static str, argv: &[&str]);
}

/// The session bus, connected at the first call and again after an error.
#[derive(Default)]
struct SessionBus {
    connection: Option<zbus::Connection>,
}

impl SessionBus {
    /// Sends `send` on the connection `Bus::connect` opened; it is dropped, and opened again
    /// before the next job, when the call failed for another reason than an error reply.
    fn send(
        &mut self,
        send: impl FnOnce(&zbus::Connection) -> zbus::Result<zbus::Message>,
    ) -> zbus::Result<()> {
        let connection = self
            .connection
            .take()
            .ok_or_else(|| zbus::Error::Failure("no session bus connection".into()))?;
        match send(&connection) {
            Ok(_) => {
                self.connection = Some(connection);
                Ok(())
            }
            Err(error @ (zbus::Error::MethodError(..) | zbus::Error::FDO(..))) => {
                self.connection = Some(connection);
                Err(error)
            }
            Err(error) => Err(error),
        }
    }
}

impl Bus for SessionBus {
    fn connect(&mut self) -> bool {
        if self.connection.is_some() {
            return true;
        }
        let opened = zbus::block_on(
            zbus::connection::Builder::session()
                .method_timeout(CALL_TIMEOUT)
                .build(),
        );
        match opened {
            Ok(connection) => {
                self.connection = Some(connection);
                true
            }
            Err(error) => {
                tracing::warn!(%error, "the session bus cannot be reached; the key's job is dropped");
                false
            }
        }
    }

    fn call(&mut self, call: &Call) {
        let sent = self.send(|connection| {
            zbus::block_on(connection.call_method(
                Some(call.destination),
                call.path,
                Some(call.interface),
                call.method,
                &(),
            ))
        });
        if let Err(error) = sent {
            tracing::warn!(
                %error,
                destination = call.destination,
                method = call.method,
                "a key's call on the session bus failed"
            );
        }
    }

    fn run(&mut self, unit: &str, name: &'static str, argv: &[&str]) {
        let auxiliary: Vec<(&str, Vec<(&str, Variant)>)> = Vec::new();
        let mut properties = transient_properties(argv);
        if name == USER_COMMAND {
            // A user's line may start a program in the background and let the shell exit, as
            // `foot &` does: the program outlives the unit's main process.
            properties.push(("KillMode", Variant::from("process")));
        }
        let body = (unit, "fail", properties, auxiliary);
        let sent = self.send(|connection| {
            zbus::block_on(connection.call_method(
                Some(SYSTEMD),
                SYSTEMD_PATH,
                Some(MANAGER),
                "StartTransientUnit",
                &body,
            ))
        });
        match sent {
            Ok(()) => tracing::debug!(unit, "the user manager queued a key's command"),
            Err(error) => tracing::warn!(
                %error,
                unit,
                command = name,
                "the user manager did not start a key's command"
            ),
        }
    }
}

/// Sends each request of `requests` in order until the loop's end goes: a request asked
/// before the session locked is dropped unless its key acts while locked, and after each
/// call the run of identical requests queued behind it is dropped when its call coalesces.
fn work(requests: &Receiver<Request>, epoch: &AtomicU64, bus: &mut impl Bus) {
    let pid = std::process::id();
    let mut runs = 0;
    let mut pending = VecDeque::new();
    loop {
        let request = match pending.pop_front() {
            Some(request) => request,
            None => match requests.recv() {
                Ok(request) => request,
                Err(_) => return,
            },
        };
        let Request { job, epoch: asked } = request;
        // The connection is opened first, which may take a while: a lock that starts meanwhile
        // still drops the job.
        if !bus.connect() {
            continue;
        }
        if asked != epoch.load(Ordering::SeqCst) && !job.while_locked() {
            tracing::info!(?job, "the session locked after the key; its job is dropped");
            continue;
        }
        match &job {
            Job::Call(call) => bus.call(call),
            Job::Run(command) => {
                runs += 1;
                bus.run(
                    &unit_name(command.name, pid, runs),
                    command.name,
                    command.argv,
                );
            }
            Job::Shell(line) => {
                runs = runs.wrapping_add(1);
                let unit = unit_name(USER_COMMAND, pid, runs);
                // The user manager expands `$` in each word of `ExecStart` and turns `$$` into
                // `$`: doubled, every `$` reaches the shell as the user wrote it.
                let line = line.replace('$', "$$");
                bus.run(&unit, USER_COMMAND, &["/bin/sh", "-c", &line]);
            }
        }
        while pending.len() < QUEUE {
            match requests.try_recv() {
                Ok(request) => pending.push_back(request),
                Err(_) => break,
            }
        }
        if job.coalesce() {
            // A press from another lock epoch is not a repeat: a mute on the lock surface after
            // one sent before the lock is a second press.
            while pending
                .front()
                .is_some_and(|next| next.job == job && next.epoch == asked)
            {
                pending.pop_front();
                tracing::debug!(
                    ?job,
                    "a repeat queued while the key's job waited is dropped"
                );
            }
        }
    }
}

#[cfg(test)]
impl SessionCalls {
    /// A queue no worker reads: the test reads it.
    pub(crate) fn detached() -> (Self, Receiver<Request>) {
        let (queue, requests) = sync_channel(QUEUE);
        (Self { queue }, requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the worker sent, by method or command name; `lock_on` locks the session while
    /// that method's call waits for its reply, or, named `CONNECT`, while each connection step
    /// waits.
    struct Record<'a> {
        sent: Vec<&'static str>,
        lock_on: Option<(&'static str, &'a AtomicU64)>,
    }

    const CONNECT: &str = "connect";

    impl Bus for Record<'_> {
        fn connect(&mut self) -> bool {
            if let Some((CONNECT, epoch)) = self.lock_on {
                epoch.fetch_add(1, Ordering::SeqCst);
            }
            true
        }

        fn call(&mut self, call: &Call) {
            self.sent.push(call.method);
            if let Some((method, epoch)) = self.lock_on {
                if method == call.method {
                    epoch.fetch_add(1, Ordering::SeqCst);
                }
            }
        }

        fn run(&mut self, unit: &str, name: &'static str, argv: &[&str]) {
            assert!(unit.contains(&name.replace('-', r"\x2d")), "{unit}");
            if name == USER_COMMAND {
                assert_eq!(argv, ["/bin/sh", "-c", "foot --title $$HOME"]);
            }
            self.sent.push(name);
        }
    }

    /// Runs the worker over `requests`, the lock epoch then being `now`, the session locking
    /// while `lock_on`'s call waits: what it sent.
    fn worked(
        requests: Vec<Request>,
        now: u64,
        lock_on: Option<&'static str>,
    ) -> Vec<&'static str> {
        let (queue, receiver) = sync_channel(requests.len());
        for request in requests {
            queue.try_send(request).expect("room");
        }
        drop(queue);
        let epoch = AtomicU64::new(now);
        let mut bus = Record {
            sent: Vec::new(),
            lock_on: lock_on.map(|method| (method, &epoch)),
        };
        work(&receiver, &epoch, &mut bus);
        bus.sent
    }

    fn at(job: Job, epoch: u64) -> Request {
        Request { job, epoch }
    }

    #[test]
    fn the_epoch_is_read_after_the_connection_is_opened() {
        assert_eq!(
            worked(
                vec![at(Job::Call(&LOG_OUT), 0), at(Job::Call(&MUTE), 0)],
                0,
                Some(CONNECT)
            ),
            ["ToggleMute"],
            "a lock that starts while the bus connects drops the log-out"
        );
    }

    /// A user's command runs through `/bin/sh -c` at each press, its `$` doubled for the user
    /// manager, and one asked before the session locked is dropped.
    #[test]
    fn a_users_command_runs_each_press_and_never_from_before_a_lock() {
        let shell = |epoch| at(Job::Shell("foot --title $HOME".to_owned()), epoch);
        assert_eq!(
            worked(vec![shell(1), shell(1)], 1, None),
            [USER_COMMAND, USER_COMMAND]
        );
        assert_eq!(worked(vec![shell(0), shell(1)], 1, None), [USER_COMMAND]);
    }

    #[test]
    fn a_repeat_from_another_lock_epoch_is_not_coalesced() {
        let mute = |epoch| at(Job::Call(&MUTE), epoch);
        assert_eq!(
            worked(vec![mute(0), mute(1)], 1, None),
            ["ToggleMute", "ToggleMute"]
        );
        assert_eq!(worked(vec![mute(1), mute(1)], 1, None), ["ToggleMute"]);
    }

    #[test]
    fn the_launcher_call_is_its_programs() {
        let launcher = include_str!("../../../athanor-launcher/athanor-launcher-1.0.0/src/bus.rs");
        for needle in [
            format!("NAME: &str = \"{}\"", LAUNCHER.destination),
            format!("PATH: &str = \"{}\"", LAUNCHER.path),
            format!(
                "<interface name=\"{}\"><method name=\"{}\"/>",
                LAUNCHER.interface, LAUNCHER.method
            ),
        ] {
            assert!(launcher.contains(&needle), "{needle}");
        }
    }

    /// The control center's call names what athanor-control-center serves: its name and path,
    /// both taken from `athanor_bus_api::control_center1`, its interface and the method.
    #[test]
    fn the_control_center_call_is_its_programs() {
        let control_center =
            include_str!("../../../athanor-control-center/athanor-control-center-1.0.0/src/bus.rs");
        assert_eq!(
            (CONTROL_CENTER.destination, CONTROL_CENTER.path),
            (control_center1::NAME, control_center1::PATH)
        );
        for needle in [
            "pub use athanor_bus_api::control_center1::{NAME, PATH};".to_owned(),
            format!("<interface name=\"{}\">", CONTROL_CENTER.interface),
            format!("<method name=\"{}\"/>", CONTROL_CENTER.method),
        ] {
            assert!(control_center.contains(&needle), "{needle}");
        }
    }

    /// The overview's calls name what athanor-overview serves (doc_overview.md OV33): its name,
    /// path and interface, and a method for each.
    #[test]
    fn the_overview_calls_are_its_programs() {
        let overview = include_str!("../../../athanor-overview/athanor-overview-1.0.0/src/bus.rs");
        for (call, function) in [
            (&OVERVIEW, "toggle"),
            (&OVERVIEW_SHOW, "show"),
            (&OVERVIEW_HIDE, "hide"),
        ] {
            assert_eq!(call.method.to_ascii_lowercase(), function, "{call:?}");
            for needle in [
                format!("NAME: &str = \"{}\"", call.destination),
                format!("PATH: &str = \"{}\"", call.path),
                format!("#[interface(name = \"{}\")]", call.interface),
                format!("async fn {function}(&self)"),
            ] {
                assert!(overview.contains(&needle), "{call:?}: {needle}");
            }
            assert!(!call.while_locked && call.coalesce, "{call:?}");
        }
    }

    /// The keys' calls of `os.athanor.Osd1` name what athanor-osd serves (doc_osd.md OD3, OD4):
    /// its name and path, both taken from `athanor_bus_api::osd1`, its interface, and a method
    /// for each.
    #[test]
    fn the_osd_calls_are_its_programs() {
        let osd = include_str!("../../../athanor-osd/athanor-osd-1.0.0/src/bus.rs");
        let calls = [
            (&VOLUME_UP, "volume_up"),
            (&VOLUME_DOWN, "volume_down"),
            (&BRIGHTNESS_UP, "brightness_up"),
            (&BRIGHTNESS_DOWN, "brightness_down"),
            (&MUTE, "toggle_mute"),
            (&MIC_MUTE, "toggle_mic_mute"),
            (&PLAY_PAUSE, "play_pause"),
            (&NEXT, "next"),
            (&PREVIOUS, "previous"),
            (&LOG_OUT, "ask_log_out"),
            (&POWER_OFF, "ask_power_off"),
            (&KEYBOARD_BRIGHTNESS_UP, "keyboard_brightness_up"),
            (&KEYBOARD_BRIGHTNESS_DOWN, "keyboard_brightness_down"),
            (&CYCLE_KEYBOARD_BRIGHTNESS, "cycle_keyboard_brightness"),
            (&AIRPLANE, "toggle_airplane"),
        ];
        assert!(osd.contains("pub use athanor_bus_api::osd1::{NAME, PATH};"));
        for (call, function) in calls {
            assert_eq!(
                (call.destination, call.path),
                (osd1::NAME, osd1::PATH),
                "{call:?}"
            );
            for needle in [
                format!("#[interface(name = \"{}\")]", call.interface),
                format!("fn {function}(&self"),
            ] {
                assert!(osd.contains(&needle), "{call:?}: {needle}");
            }
            let snake: String = call
                .method
                .chars()
                .enumerate()
                .flat_map(|(at, c)| {
                    let lower = c.to_ascii_lowercase();
                    (c.is_ascii_uppercase() && at > 0)
                        .then_some('_')
                        .into_iter()
                        .chain(std::iter::once(lower))
                })
                .collect();
            assert_eq!(
                snake, function,
                "{call:?}: zbus names the method from the function"
            );
        }
    }

    /// The switcher's calls name what its program serves.
    #[test]
    fn the_switcher_calls_are_its_programs() {
        let switcher = include_str!("../../../athanor-switcher/athanor-switcher-1.0.0/src/bus.rs");
        for needle in [
            format!("NAME: &str = \"{}\"", SWITCHER_NEXT.destination),
            format!("PATH: &str = \"{}\"", SWITCHER_NEXT.path),
            format!("#[interface(name = \"{}\")]", SWITCHER_NEXT.interface),
            "async fn next(".to_owned(),
            "async fn previous(".to_owned(),
        ] {
            assert!(switcher.contains(&needle), "{needle}");
        }
    }

    /// The library's call names what its program serves.
    #[test]
    fn the_library_call_is_its_program() {
        let library = include_str!("../../../athanor-library/athanor-library-1.0.0/src/bus.rs");
        for needle in [
            format!("NAME: &str = \"{}\"", LIBRARY.destination),
            format!("PATH: &str = \"{}\"", LIBRARY.path),
            format!(
                "<interface name=\"{}\"><method name=\"{}\"/>",
                LIBRARY.interface, LIBRARY.method
            ),
        ] {
            assert!(library.contains(&needle), "{needle}");
        }
    }

    /// Every Alt+Tab is sent, one queued behind another's call too: the switcher counts them.
    #[test]
    fn every_switcher_press_is_sent() {
        let next = || at(Job::Call(&SWITCHER_NEXT), 0);
        assert_eq!(
            worked(
                vec![next(), next(), at(Job::Call(&SWITCHER_PREVIOUS), 0)],
                0,
                None
            ),
            ["Next", "Next", "Previous"]
        );
    }

    #[test]
    fn a_full_queue_drops_without_waiting() {
        let (calls, requests) = SessionCalls::detached();
        for _ in 0..QUEUE + 1 {
            calls.send(at(Job::Call(&LAUNCHER), 0));
        }
        assert_eq!(requests.try_iter().count(), QUEUE, "the ninth is dropped");
        let (calls, requests) = SessionCalls::detached();
        drop(requests);
        calls.send(at(Job::Call(&LAUNCHER), 0));
    }

    #[test]
    fn a_request_from_before_the_lock_is_dropped_unless_it_acts_locked() {
        assert_eq!(
            worked(
                vec![
                    at(Job::Call(&LAUNCHER), 0),
                    at(Job::Call(&LIBRARY), 0),
                    at(Job::Call(&MUTE), 0),
                    at(Job::Call(&CONTROL_CENTER), 1),
                ],
                1,
                None
            ),
            ["ToggleMute", "Toggle"],
            "the Shows asked before the lock are not sent after it"
        );
        // A log-out queued behind a slow Show(), then Super+Escape: the session locks while
        // the Show waits, and the log-out is not run on the lock.
        assert_eq!(
            worked(
                vec![
                    at(Job::Call(&LAUNCHER), 0),
                    at(Job::Call(&LOG_OUT), 0),
                    at(Job::Call(&MUTE), 0),
                ],
                0,
                Some("Show")
            ),
            ["Show", "ToggleMute"]
        );
    }

    #[test]
    fn only_the_run_behind_a_sent_toggle_is_coalesced() {
        let launcher = || at(Job::Call(&LAUNCHER), 0);
        assert_eq!(
            worked(
                vec![
                    launcher(),
                    launcher(),
                    at(Job::Call(&CONTROL_CENTER), 0),
                    launcher(),
                ],
                0,
                None
            ),
            ["Show", "Toggle", "Show"],
            "Show, Toggle, Show: the third Show is still sent"
        );
        let next = || at(Job::Call(&NEXT), 0);
        assert_eq!(
            worked(vec![next(), next(), next()], 0, None),
            ["Next", "Next", "Next"],
            "a step is sent every time"
        );
        let mute = || at(Job::Call(&MUTE), 0);
        assert_eq!(
            worked(
                vec![mute(), mute(), at(Job::Call(&NEXT), 0), mute()],
                0,
                None
            ),
            ["ToggleMute", "Next", "ToggleMute"],
            "a toggle's repeat is dropped"
        );
        let reader = || at(Job::Run(&SCREEN_READER), 0);
        assert_eq!(
            worked(vec![reader(), reader()], 0, None),
            ["screen-reader"],
            "a command's repeat is dropped, as a call's"
        );
    }

    #[test]
    fn the_unit_name_is_escaped_and_unique() {
        assert_eq!(
            unit_name("mute", 4242, 1),
            r"app-athanor\x2dcompositor-mute-4242x1.service"
        );
        assert_eq!(
            unit_name("log-out", 4242, 2),
            r"app-athanor\x2dcompositor-log\x2dout-4242x2.service"
        );
        assert_ne!(unit_name("mute", 4242, 1), unit_name("mute", 4242, 2));
    }

    /// The argument vector is the one `athanor_a11y::cli::parse` takes: one that drifts from it
    /// exits 2, which shows only in the transient unit's journal. Not while locked, where the
    /// lock surface gets the key, and a toggle is not replayed.
    #[test]
    fn the_screen_reader_runs_athanor_a11y_toggle() {
        assert_eq!(
            SCREEN_READER,
            Command {
                name: "screen-reader",
                argv: &["/usr/bin/athanor-a11y", "toggle", "screen-reader"],
                while_locked: false,
                coalesce: true,
            }
        );
    }

    #[test]
    fn the_properties_run_the_vector_without_a_shell() {
        let command = &SCREEN_READER;
        assert!(
            command
                .argv
                .first()
                .is_some_and(|program| program.starts_with('/')),
            "{command:?} runs an absolute path"
        );
        assert!(
            command
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'-'),
            "{command:?}: a name of a unit's component"
        );
        let properties = transient_properties(command.argv);
        let argv: Vec<String> = command.argv.iter().map(|arg| arg.to_string()).collect();
        assert_eq!(
            properties,
            [
                (
                    "ExecStart",
                    Variant::from(vec![(argv[0].clone(), argv.clone(), false)])
                ),
                ("Type", Variant::from("exec")),
                ("NoNewPrivileges", Variant::from(true)),
                ("CollectMode", Variant::from("inactive-or-failed")),
                ("Slice", Variant::from("app.slice")),
            ]
        );
        assert!(
            !format!("{properties:?}").contains("/bin/sh"),
            "{command:?}: no shell"
        );
    }
}
