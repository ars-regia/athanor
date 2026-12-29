//! The greeter's mode, `--greeter <program>` (doc_own_stack.md OS21, decision 41): greetd's
//! greeter session on this compositor. The mode's grant is its own and has no allow-list line:
//! the greeter's executable in the compositor's own logind session scope, read at start. Only
//! the first connection that is the greeter is admitted; every other one is closed at connect,
//! before any global is sent. The compositor starts the program once its socket listens and
//! ends with it.

use crate::identity::{AllowList, Identity, Privilege, Process};
use crate::state::State;
use crate::Error;
use smithay::reexports::calloop::channel;
use std::ffi::OsStr;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};

/// The one executable the mode admits. `verify.py allow-list` holds `OUTSIDE_THE_LIST` to it.
pub const GREETER: &str = "/usr/bin/athanor-greeter-ui";

/// The mode's state: the compositor's own scope, the grant read from it, whether the greeter
/// has connected, and how the program ended.
pub struct Greeter {
    /// The compositor's cgroup, `/user.slice/user-<uid>.slice/session-<id>.scope`.
    cgroup: String,
    /// The grant, checked as OS4 checks an allow-list line: the executable and its very file,
    /// in the unit of the compositor's scope. It is never written to a file.
    grant: AllowList,
    /// Whether a connection was admitted: no later one is, whether or not it is still open
    /// (decision 41, 2026-12-03).
    taken: bool,
    /// The program's end, once the waiter has seen it.
    pub ended: Option<io::Result<ExitStatus>>,
}

/// The cgroup v2 path of a `/proc/<pid>/cgroup` text.
fn path(cgroup: &str) -> Option<&str> {
    cgroup.lines().find_map(|line| line.strip_prefix("0::"))
}

/// The logind session scope of `cgroup`, a `session-<id>.scope` directly beneath
/// `user-<uid>.slice` (OS21): a scope of another user's session, one beneath a user manager,
/// a service or a cgroup v1 file is refused.
pub fn own_scope(cgroup: &str, uid: u32) -> Result<&str, Error> {
    let path = path(cgroup).ok_or("the cgroup names no cgroup v2 path")?;
    let slice = format!("user-{uid}.slice");
    let id = |scope: &str| {
        scope
            .strip_prefix("session-")
            .and_then(|scope| scope.strip_suffix(".scope"))
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
    };
    match path.split('/').collect::<Vec<_>>()[..] {
        ["", "user.slice", user, scope] if user == slice && id(scope) => Ok(scope),
        _ => Err(format!(
            "the cgroup {path} is not a logind session scope of uid {uid}: the greeter's mode \
             admits no client"
        )
        .into()),
    }
}

impl Greeter {
    /// The mode of the process `pid`, run as `uid`, read through `process`; an error, with
    /// nothing started, when its cgroup is not a logind session scope of its own (decision 41,
    /// fail closed).
    pub fn read(process: &dyn Process, pid: i32, uid: u32) -> Result<Self, Error> {
        let cgroup = process.cgroup(pid)?;
        let scope = own_scope(&cgroup, uid)?;
        let grant = AllowList::parse(&format!("{GREETER} {scope} zwlr_layer_shell_v1"))?;
        Ok(Self {
            cgroup: path(&cgroup).unwrap_or_default().to_owned(),
            grant,
            taken: false,
            ended: None,
        })
    }
}

/// The program's command: `program` alone, with the compositor's environment and
/// `WAYLAND_DISPLAY` naming `socket`, no descriptor but 0, 1 and 2, an empty signal mask, and the
/// limit on open files the compositor was given.
pub fn command(program: &Path, socket: &OsStr) -> Command {
    let mut command = Command::new(program);
    command.env("WAYLAND_DISPLAY", socket);
    start_clean(&mut command);
    crate::open_files::give_back(&mut command);
    command
}

/// In the child, before the exec: every descriptor above 2 is marked close-on-exec, one the
/// compositor inherited from greetd or the script included, and the signal mask is emptied.
/// std keeps the spawning thread's mask, in which `shutdown::watch` blocks SIGTERM and SIGINT.
#[allow(unsafe_code)]
fn start_clean(command: &mut Command) {
    // SAFETY: `in_child` runs in the child between fork and exec and calls only close_range,
    // sigemptyset and sigprocmask, which are async-signal-safe; it allocates nothing.
    unsafe {
        command.pre_exec(in_child);
    }
}

/// `start_clean`'s work in the child. CLOSE_RANGE_CLOEXEC closes nothing before the exec, so
/// std's pipe that reports a failed exec still works.
#[allow(unsafe_code)]
fn in_child() -> io::Result<()> {
    let flags = libc::CLOSE_RANGE_CLOEXEC as libc::c_int;
    // SAFETY: close_range takes integers and touches no memory of the process.
    if unsafe { libc::close_range(3, libc::c_uint::MAX, flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut empty = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: sigemptyset writes the set it is given, on this function's stack.
    if unsafe { libc::sigemptyset(empty.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: sigemptyset initialised the set; the old mask is not asked for.
    if unsafe { libc::sigprocmask(libc::SIG_SETMASK, empty.as_ptr(), std::ptr::null_mut()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Starts the mode's program with `spawn`, once the socket listens: the loop stops when it
/// exits, and its status is kept in `Greeter::ended`. A program that cannot start, or cannot be
/// waited for, is an error, and the compositor ends with status 1.
pub fn start(state: &mut State, spawn: impl FnOnce() -> io::Result<Child>) -> Result<(), Error> {
    let (exits, exited) = channel::channel();
    state
        .loop_handle
        .insert_source(exited, |event, _, state| {
            if let channel::Event::Msg(status) = event {
                if let Some(greeter) = state.greeter.as_mut() {
                    greeter.ended = Some(status);
                }
                state.loop_signal.stop();
            }
        })
        .map_err(|e| e.error)?;
    // The waiter first, so that the program never runs unwaited.
    let (give, take) = std::sync::mpsc::channel::<Child>();
    std::thread::Builder::new()
        .name("greeter".into())
        .spawn(move || {
            // No child comes when the start fails, and the thread ends.
            if let Ok(mut child) = take.recv() {
                // The receiver lives as long as the event loop.
                drop(exits.send(child.wait()));
            }
        })
        .map_err(|error| format!("the greeter's program cannot be waited for: {error}"))?;
    let child =
        spawn().map_err(|error| format!("the greeter's program could not start: {error}"))?;
    let pid = child.id();
    give.send(child)
        .map_err(|std::sync::mpsc::SendError(mut child)| {
            if let Err(error) = child.kill().and_then(|()| child.wait().map(drop)) {
                tracing::error!(pid, %error, "the greeter's program could not be stopped");
            }
            "the greeter's program cannot be waited for"
        })?;
    tracing::info!(pid, "the greeter's program started");
    Ok(())
}

/// How the compositor ends in the mode, once its loop has: with the program, status 0 for 0
/// and 1 for any other end, a signal's included; with no end of the program, as at SIGTERM,
/// status 0 (OS21).
pub fn exit(ended: Option<io::Result<ExitStatus>>) -> Result<(), Error> {
    match ended {
        None => Ok(()),
        Some(Ok(status)) if status.success() => {
            tracing::info!(%status, "the greeter's program exited");
            Ok(())
        }
        Some(Ok(status)) => Err(format!("the greeter's program exited: {status}").into()),
        Some(Err(error)) => {
            Err(format!("the greeter's program could not be waited for: {error}").into())
        }
    }
}

impl State {
    /// A connection in the greeter's mode: the first that is the greeter's executable in the
    /// compositor's own scope is admitted with the top layers and nothing privileged beside
    /// them; any other is closed before any global is sent, never inserted, and logged once at
    /// `warning` with what was read of it.
    pub(crate) fn greeter_connect(&mut self, stream: UnixStream) {
        let Some(greeter) = &self.greeter else {
            return;
        };
        let peer = crate::identity::identify(stream.as_fd(), self.process.as_ref(), &greeter.grant);
        let refused = match &peer {
            Err(error) => Some(format!("its identity cannot be read: {error}")),
            Ok(_) if greeter.taken => Some("the greeter has connected already".into()),
            Ok(peer) if !peer.grants.by_origin.contains(&Privilege::TopLayers) => {
                Some(format!("not {GREETER} in the compositor's scope"))
            }
            Ok(peer) if path(&peer.cgroup) != Some(greeter.cgroup.as_str()) => {
                Some(format!("not in the compositor's cgroup {}", greeter.cgroup))
            }
            Ok(_) => None,
        };
        let identity = peer.ok().map(|peer| peer.identity);
        if let Some(why) = refused {
            let Identity { executable, unit } = identity.unwrap_or(Identity {
                executable: "(unreadable)".into(),
                unit: None,
            });
            tracing::warn!(
                executable = %executable.display(),
                unit = %unit.as_deref().unwrap_or("(none)"),
                why,
                "a connection to the greeter's mode is closed"
            );
            return;
        }
        tracing::info!(?identity, "the greeter connected");
        let data = self.greeter_state(identity);
        let inserted = self.display_handle.insert_client(stream, data);
        self.greeter_inserted(inserted.map(drop));
    }

    /// The mode is taken once the greeter's client is in. One that cannot be inserted ends the
    /// compositor with an error, as no other client may take its place.
    fn greeter_inserted(&mut self, inserted: io::Result<()>) {
        match inserted {
            Ok(()) => {
                if let Some(greeter) = self.greeter.as_mut() {
                    greeter.taken = true;
                }
            }
            Err(error) => self.fail(format!("the greeter's client cannot be inserted: {error}")),
        }
    }
}

// Test-only code comes last: `verify.py panics` stops reading a file where it begins.
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const UID: u32 = 1000;

    impl Greeter {
        /// Whether a connection was admitted.
        pub(crate) fn taken(&self) -> bool {
            self.taken
        }
    }

    #[test]
    fn greeter_scope_is_a_logind_session_scope_of_the_compositor_s_uid() {
        for (cgroup, scope) in [
            (
                "0::/user.slice/user-1000.slice/session-c1.scope\n",
                "session-c1.scope",
            ),
            (
                "0::/user.slice/user-1000.slice/session-7.scope\n",
                "session-7.scope",
            ),
            // A hybrid file: its v2 line.
            (
                "1:name=systemd:/user.slice/user-1000.slice/session-c1.scope\n\
                 0::/user.slice/user-1000.slice/session-c1.scope\n",
                "session-c1.scope",
            ),
        ] {
            assert_eq!(own_scope(cgroup, UID).ok(), Some(scope), "{cgroup}");
        }
        for refused in [
            "0::/user.slice/user-1001.slice/session-c1.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/session-c1.scope\n",
            "0::/user.slice/user-1000.slice/user@1000.service/session-c1.scope\n",
            "0::/system.slice/greetd.service\n",
            "0::/user.slice/user-1000.slice/session-c1.scope/child\n",
            "0::/user.slice/user-1000.slice/session-.scope\n",
            "0::/user.slice/user-1000.slice/session-c1/x.scope\n",
            "0::/\n",
            "1:name=systemd:/user.slice/user-1000.slice/session-c1.scope\n",
            "",
        ] {
            assert!(own_scope(refused, UID).is_err(), "{refused:?}");
        }
    }

    /// A process whose cgroup is `cgroup`.
    struct Cgroup(&'static str);

    impl Process for Cgroup {
        fn executable(&self, _: i32) -> io::Result<std::path::PathBuf> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn cgroup(&self, _: i32) -> io::Result<String> {
            Ok(self.0.into())
        }
        fn executable_file(&self, _: i32) -> io::Result<crate::identity::FileId> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn file(&self, _: &Path) -> io::Result<crate::identity::FileId> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    /// A refused cgroup gives no mode: `run` returns its error before the backend, the socket
    /// and the program, and `main` logs it and exits 1.
    #[test]
    fn greeter_fail_closed_on_a_cgroup_that_is_no_session_scope() {
        let refused = Greeter::read(&Cgroup("0::/system.slice/greetd.service\n"), 1, UID);
        let error = refused
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(error.contains("not a logind session scope"), "{error}");
        let read = Greeter::read(
            &Cgroup("0::/user.slice/user-1000.slice/session-c1.scope\n"),
            1,
            UID,
        )
        .expect("the greeter's scope");
        assert_eq!(read.cgroup, "/user.slice/user-1000.slice/session-c1.scope");
        assert!(!read.taken && read.ended.is_none());
    }

    /// A compositor on Pixman, in the greeter's mode, with no client.
    fn mode() -> (
        smithay::reexports::calloop::EventLoop<'static, State>,
        State,
    ) {
        let mut event_loop = smithay::reexports::calloop::EventLoop::try_new().expect("loop");
        let display = smithay::reexports::wayland_server::Display::new().expect("display");
        let output = crate::headless::VirtualOutput {
            width: 320,
            height: 200,
            scale: 1.0,
        };
        let mut state =
            crate::headless::start(&mut event_loop, display, None, &[output]).expect("headless");
        state.greeter = Some(
            Greeter::read(
                &Cgroup("0::/user.slice/user-1000.slice/session-c1.scope\n"),
                1,
                UID,
            )
            .expect("the mode"),
        );
        (event_loop, state)
    }

    /// A greeter's client the display refuses ends the mode with an error, the mode not taken;
    /// one it inserts takes it.
    #[test]
    fn greeter_admission_a_client_not_inserted_ends_the_mode() {
        let (_event_loop, mut state) = mode();
        state.greeter_inserted(Err(io::Error::other("refused")));
        let fatal = state.fatal.clone().expect("the compositor fails");
        assert!(fatal.contains("cannot be inserted: refused"), "{fatal}");
        assert!(!state.greeter.as_ref().expect("the mode").taken());
        let (_event_loop, mut state) = mode();
        state.greeter_inserted(Ok(()));
        assert!(state.fatal.is_none());
        assert!(state.greeter.as_ref().expect("the mode").taken());
    }

    /// Runs the loop until it stops, at most 20 s, and returns how the compositor ends.
    fn ends(
        event_loop: &mut smithay::reexports::calloop::EventLoop<'static, State>,
        state: &mut State,
    ) -> Result<(), String> {
        let stop = state.loop_signal.clone();
        let started = Instant::now();
        event_loop
            .run(Duration::from_millis(5), state, |_| {
                if started.elapsed() > Duration::from_secs(20) {
                    stop.stop();
                }
            })
            .expect("the loop");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the loop did not stop in time"
        );
        exit(state.greeter.as_mut().and_then(|g| g.ended.take())).map_err(|e| e.to_string())
    }

    fn sh(script: &str) -> io::Result<Child> {
        Command::new("/bin/sh").args(["-c", script]).spawn()
    }

    #[test]
    fn greeter_lifecycle_the_compositor_ends_as_its_program_does() {
        let (mut event_loop, mut state) = mode();
        start(&mut state, || sh("exit 0")).expect("started");
        assert_eq!(ends(&mut event_loop, &mut state), Ok(()), "exit 0 gives 0");

        let (mut event_loop, mut state) = mode();
        start(&mut state, || sh("exit 3")).expect("started");
        let ended = ends(&mut event_loop, &mut state);
        assert!(
            ended.as_ref().is_err_and(|e| e.contains("exit status: 3")),
            "{ended:?}"
        );

        let (mut event_loop, mut state) = mode();
        start(&mut state, || sh("kill -TERM $$")).expect("started");
        let ended = ends(&mut event_loop, &mut state);
        assert!(
            ended.as_ref().is_err_and(|e| e.contains("SIGTERM")),
            "{ended:?}"
        );

        // SIGTERM to the compositor stops its loop with the program still running: status 0.
        let (mut event_loop, mut state) = mode();
        let mut pid = None;
        start(&mut state, || {
            let child = sh("sleep 30")?;
            pid = Some(child.id());
            Ok(child)
        })
        .expect("started");
        // As `shutdown::watch` stops it at SIGTERM, from inside the running loop.
        use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
        event_loop
            .handle()
            .insert_source(
                Timer::from_duration(Duration::from_millis(50)),
                |_, _, state| {
                    state.loop_signal.stop();
                    TimeoutAction::Drop
                },
            )
            .expect("the timer");
        assert_eq!(ends(&mut event_loop, &mut state), Ok(()), "SIGTERM gives 0");
        let pid = pid.expect("a pid").to_string();
        assert!(Command::new("kill")
            .arg(&pid)
            .status()
            .expect("kill")
            .success());

        // A program that cannot start is an error before the loop runs.
        let (_, mut state) = mode();
        let failed = start(&mut state, || Command::new("/nonexistent/greeter").spawn());
        assert!(failed.is_err_and(|e| e.to_string().contains("could not start")));
    }

    /// The program starts once the socket listens: `WAYLAND_DISPLAY` names it, in the
    /// command `run` spawns after `state::listen`.
    #[test]
    fn greeter_lifecycle_the_program_is_told_the_socket() {
        let command = command(
            Path::new("/usr/libexec/athanor-greeter-client"),
            OsStr::new("wayland-1"),
        );
        assert_eq!(command.get_program(), "/usr/libexec/athanor-greeter-client");
        assert_eq!(command.get_args().count(), 0);
        let display = command
            .get_envs()
            .find(|(name, _)| *name == "WAYLAND_DISPLAY")
            .and_then(|(_, value)| value);
        assert_eq!(display, Some(OsStr::new("wayland-1")));
    }

    /// The program holds no descriptor of the compositor's but 0, 1 and 2, even one open
    /// without close-on-exec, an empty signal mask though the spawning thread blocks SIGTERM, as
    /// the compositor's does, and the compositor's own cgroup.
    #[test]
    fn greeter_child_holds_only_stdio_and_no_blocked_signal() {
        let marker =
            std::env::temp_dir().join(format!("athanor-greeter-fd-{}", std::process::id()));
        let file = std::fs::File::create(&marker).expect("marker");
        // dup's copy is not close-on-exec, as a descriptor greetd's script left open.
        let inherited = smithay::reexports::rustix::io::dup(&file).expect("dup");
        let read = std::thread::spawn(|| {
            // Blocks SIGTERM and SIGINT in this thread, as `shutdown::watch` does.
            let _signals = smithay::reexports::calloop::signals::Signals::new(&[
                smithay::reexports::calloop::signals::Signal::SIGTERM,
                smithay::reexports::calloop::signals::Signal::SIGINT,
            ])
            .expect("signals");
            let own = std::fs::read_to_string("/proc/thread-self/status").expect("status");
            assert!(
                !own.contains("SigBlk:\t0000000000000000"),
                "the thread blocks no signal"
            );
            // sleep opens nothing it keeps: its loader's and locale's descriptors close before it
            // sleeps, an inherited one never does.
            let mut child = command(Path::new("/usr/bin/sleep"), OsStr::new("wayland-1"))
                .arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .expect("sleep");
            let pid = child.id();
            let held = || -> Vec<(String, std::path::PathBuf)> {
                let mut fds: Vec<_> = std::fs::read_dir(format!("/proc/{pid}/fd"))
                    .expect("fds")
                    .filter_map(|e| {
                        let e = e.ok()?;
                        let to = std::fs::read_link(e.path()).ok()?;
                        Some((e.file_name().to_string_lossy().into_owned(), to))
                    })
                    .collect();
                fds.sort();
                fds
            };
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut fds = held();
            while fds.len() != 3 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
                fds = held();
            }
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).expect("status");
            let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).expect("cgroup");
            child.kill().expect("kill");
            child.wait().expect("wait");
            (fds, status, cgroup)
        });
        let (fds, status, cgroup) = read.join().expect("the spawning thread");
        // The descriptor the program must not hold is the marker's, in the compositor.
        let own = std::fs::read_link(format!("/proc/self/fd/{}", inherited.as_raw_fd()));
        assert_eq!(
            own.expect("the inherited descriptor"),
            marker.canonicalize().expect("marker")
        );
        drop(inherited);
        drop(file);
        std::fs::remove_file(&marker).expect("cleanup");
        let numbers: Vec<&str> = fds.iter().map(|(fd, _)| fd.as_str()).collect();
        assert_eq!(numbers, ["0", "1", "2"], "{fds:?}");
        assert!(status.contains("SigBlk:\t0000000000000000"), "{status}");
        assert_eq!(
            cgroup,
            std::fs::read_to_string("/proc/self/cgroup").expect("cgroup")
        );
    }

    /// G2(a) (decision 41): a non-dumpable process that bubblewrap runs in a user namespace this
    /// uid owns, as `athanor-greeter-client` runs the greeter, has its executable read and its
    /// file checked at connect, so the greeter keeps its order, non-dumpable before anything.
    /// It needs a user namespace: where none can be made it fails, and the check is the
    /// development VM's (#2095).
    #[test]
    fn greeter_dumpable_a_non_dumpable_process_in_a_user_namespace_is_read() {
        let script = "import ctypes, os, sys\n\
                      libc = ctypes.CDLL(None)\n\
                      libc.prctl(4, 0, 0, 0, 0)\n\
                      print(os.getpid(), libc.prctl(3, 0, 0, 0, 0), os.readlink('/proc/self/ns/user'), flush=True)\n\
                      sys.stdin.read()\n";
        let mut bwrap = Command::new("bwrap")
            .args([
                "--unshare-user",
                "--die-with-parent",
                "--dev-bind",
                "/",
                "/",
                "--",
            ])
            .args(["/usr/bin/python3", "-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("bubblewrap");
        let mut line = String::new();
        io::BufReader::new(bwrap.stdout.take().expect("stdout"))
            .read_line(&mut line)
            .expect("the stand-in's line");
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [pid, dumpable, namespace] = fields[..] else {
            panic!("no user namespace: {line:?}");
        };
        let pid: i32 = pid.parse().expect("a pid");
        assert_eq!(dumpable, "0", "the stand-in is not dumpable");
        let own = std::fs::read_link("/proc/self/ns/user").expect("own namespace");
        assert_ne!(
            Path::new(namespace),
            own,
            "the stand-in shares this user namespace"
        );
        let process = crate::identity::Proc;
        let executable = process.executable(pid).expect("its executable is read");
        assert_eq!(
            process.executable_file(pid).expect("its file is read"),
            process.file(&executable).expect("the file"),
        );
        drop(bwrap.stdin.take());
        assert!(bwrap.wait().expect("bubblewrap").success());
    }
}
