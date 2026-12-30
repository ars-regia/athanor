//! Who a client is, and what that grants it (doc_own_stack.md OS4, C1 task 5). The identity is
//! read once, when the client connects: the peer's pidfd from `SO_PEERPIDFD`, then through its
//! pid the executable and the cgroup, from which the systemd unit is derived. An allow-list
//! under `/usr` maps (executable, unit) pairs to privileged globals. A client that `exec`s after connecting keeps
//! what it connected as; unconfined code running as the user is out of scope (OS4).

use crate::Error;
use smithay::reexports::rustix::fs::{makedev, statx, AtFlags, StatxFlags, CWD};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

/// Where the image installs the allow-list.
pub const ALLOW_LIST: &str = "/usr/share/athanor/sulphur/privileged-clients";

/// A privileged global, named in the allow-list by its interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privilege {
    /// `zwlr_layer_shell_v1`: its top and overlay layers; the bottom and background layers are
    /// every unconfined client's.
    TopLayers,
    ToplevelList,
    ToplevelCaptureSource,
    /// `ext_output_image_capture_source_manager_v1`: a source of an output's pixels, by its
    /// `wl_output`.
    OutputCaptureSource,
    ImageCopyCapture,
    SessionLock,
    /// `ext_workspace_manager_v1`: the workspaces, which a client may switch.
    Workspaces,
    /// `zwlr_output_manager_v1`: the outputs' configuration, the control center's.
    OutputManagement,
    /// `zwlr_output_power_manager_v1`: the outputs turned off and on, the idle daemon's.
    OutputPower,
    /// `zwp_virtual_keyboard_manager_v1`: keys typed as if on the hardware keyboard.
    VirtualKeyboard,
    /// `zwlr_virtual_pointer_manager_v1`: a pointer moved and clicked as if by the hardware one.
    VirtualPointer,
    /// `zwp_input_method_manager_v2`: the seat's input method, which is told the focused text
    /// field's text, commits text into it and may take the keyboard.
    InputMethod,
    /// `athanor_toplevel_manager_v1`: every window's state, read only.
    ToplevelState,
    /// `athanor_toplevel_actions_v1`: every window activated, minimised, restored or closed.
    ToplevelActions,
    /// `athanor_keyboard_group_manager_v1`: the keyboard's layout group, followed; switched
    /// only with [`Privilege::KeyboardGroupSet`].
    KeyboardGroup,
    /// `keyboard-group-set`, a mark and no global: the client's `set_group` switches the layout
    /// group, which without it is ignored (doc_osd.md OD12, as amended at OD17 step 3).
    KeyboardGroupSet,
    /// `athanor_workspace_tiling_manager_v1`: whether each workspace is tiled, read and set.
    WorkspaceTiling,
    /// `athanor_workspace_manager_v1`: each workspace pinned and moved, each window's workspace
    /// and place, and a workspace's capture source, the overview's (doc_own_stack.md decision
    /// 32).
    WorkspaceControls,
    /// `athanor_dock_overlap_manager_v1`: whether a window covers the dock's rectangle, the
    /// dock's (doc_own_stack.md decision 35).
    DockOverlap,
    /// `athanor_material_manager_v1`: each output's material tier, the shell surfaces'
    /// (doc_own_stack.md decision 35, doc_visual_language.md VL13).
    Material,
    /// `athanor_touchpad_switch_v1`: the state of the touchpad key's switch, the on-screen
    /// display's (doc_osd.md K2).
    TouchpadSwitch,
    /// `athanor_a11y_manager_v1`: the magnifier and the colour filters switched, and the
    /// keyboard aids configured (doc_accessibility.md AX10, AX11).
    A11y,
    /// `ext_data_control_manager_v1`: the clipboard and the primary selection, read and set
    /// without the keyboard focus, a clipboard manager's.
    ExtDataControl,
    /// `zwlr_data_control_manager_v1`: the same through the wlroots protocol, which
    /// wl-clipboard 2.2 speaks.
    WlrDataControl,
    /// `trusted-prompt`, a mark and no global: the client's surfaces are trusted prompts, while
    /// one of which has the keyboard focus the keyboard aids tell nothing of the keys typed
    /// (doc_own_stack.md OS4 and OS5, doc_accessibility.md AX11), and those it opens after
    /// Super+Escape have the keyboard (`State::escape_exclusive`).
    TrustedPrompt,
}

impl Privilege {
    const ALL: [(Self, &'static str); 25] = [
        (Self::TopLayers, "zwlr_layer_shell_v1"),
        (Self::ToplevelList, "ext_foreign_toplevel_list_v1"),
        (
            Self::ToplevelCaptureSource,
            "ext_foreign_toplevel_image_capture_source_manager_v1",
        ),
        (
            Self::OutputCaptureSource,
            "ext_output_image_capture_source_manager_v1",
        ),
        (Self::ImageCopyCapture, "ext_image_copy_capture_manager_v1"),
        (Self::SessionLock, "ext_session_lock_manager_v1"),
        (Self::Workspaces, "ext_workspace_manager_v1"),
        (Self::OutputManagement, "zwlr_output_manager_v1"),
        (Self::OutputPower, "zwlr_output_power_manager_v1"),
        (Self::VirtualKeyboard, "zwp_virtual_keyboard_manager_v1"),
        (Self::VirtualPointer, "zwlr_virtual_pointer_manager_v1"),
        (Self::InputMethod, "zwp_input_method_manager_v2"),
        (Self::ToplevelState, "athanor_toplevel_manager_v1"),
        (Self::ToplevelActions, "athanor_toplevel_actions_v1"),
        (Self::KeyboardGroup, "athanor_keyboard_group_manager_v1"),
        (Self::A11y, "athanor_a11y_manager_v1"),
        (Self::ExtDataControl, "ext_data_control_manager_v1"),
        (Self::WlrDataControl, "zwlr_data_control_manager_v1"),
        (Self::WorkspaceTiling, "athanor_workspace_tiling_manager_v1"),
        (Self::WorkspaceControls, "athanor_workspace_manager_v1"),
        (Self::DockOverlap, "athanor_dock_overlap_manager_v1"),
        (Self::Material, "athanor_material_manager_v1"),
        (Self::TouchpadSwitch, "athanor_touchpad_switch_v1"),
        (Self::TrustedPrompt, MARK),
        (Self::KeyboardGroupSet, GROUP_SET),
    ];

    fn named(interface: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, name)| *name == interface)
            .map(|(privilege, _)| *privilege)
    }
}

/// The allow-list's mark of a trusted prompt, a name of a line that is no interface.
pub const MARK: &str = "trusted-prompt";

/// The allow-list's mark of a client that may switch the keyboard's layout group, the other
/// name of a line that is no interface.
pub const GROUP_SET: &str = "keyboard-group-set";

/// The interface of every privileged global, as the allow-list names it.
#[cfg(test)]
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    Privilege::ALL
        .iter()
        .map(|(_, name)| *name)
        .filter(|name| ![MARK, GROUP_SET].contains(name))
}

/// A process, as the compositor reads it at connect.
#[derive(Clone, Debug, PartialEq)]
pub struct Identity {
    /// What `/proc/<pid>/exe` names, as the process's own mount namespace has it.
    pub executable: PathBuf,
    /// The systemd unit of its cgroup, if it is in one.
    pub unit: Option<String>,
}

/// A file as `stat` names it, whatever path leads to it: its device and inode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileId {
    pub dev: u64,
    pub ino: u64,
}

/// Reads a process by its pid, and a file by its path in the compositor's own mount namespace:
/// `/proc` and the file system in the compositor, a fake in the fixture.
pub trait Process {
    /// What `/proc/<pid>/exe` names: a `readlink`, which does not reach the file's own file
    /// system.
    fn executable(&self, pid: i32) -> io::Result<PathBuf>;
    /// The contents of `/proc/<pid>/cgroup`.
    fn cgroup(&self, pid: i32) -> io::Result<String>;
    /// The file `/proc/<pid>/exe` opens, whichever mount namespace it is in.
    fn executable_file(&self, pid: i32) -> io::Result<FileId>;
    /// The file at `path`, as the compositor sees it: a `statx` with `AT_STATX_DONT_SYNC`, which
    /// reads what the kernel holds. The process chooses the file system it runs from, and a FUSE
    /// server that stalls would otherwise stop the compositor (OS4).
    fn file(&self, path: &Path) -> io::Result<FileId>;
}

/// The processes of `/proc`.
pub struct Proc;

impl Process for Proc {
    fn executable(&self, pid: i32) -> io::Result<PathBuf> {
        std::fs::read_link(format!("/proc/{pid}/exe"))
    }
    fn executable_file(&self, pid: i32) -> io::Result<FileId> {
        self.file(Path::new(&format!("/proc/{pid}/exe")))
    }
    fn cgroup(&self, pid: i32) -> io::Result<String> {
        std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
    }
    fn file(&self, path: &Path) -> io::Result<FileId> {
        // Follows `/proc/<pid>/exe` to the file itself, across mount namespaces.
        let read = statx(CWD, path, AtFlags::STATX_DONT_SYNC, StatxFlags::INO)?;
        Ok(FileId {
            dev: makedev(read.stx_dev_major, read.stx_dev_minor),
            ino: read.stx_ino,
        })
    }
}

/// A peer as [`identify`] reads it.
#[derive(Debug)]
pub struct Peer {
    pub identity: Identity,
    /// What the allow-list grants it, before the origin check.
    pub grants: Grants,
    /// Its pidfd, and the pid it named when it was read, which the origin check asks the user's
    /// systemd about (`origin.rs`).
    pub pidfd: OwnedFd,
    pub pid: i32,
    /// The contents of its `/proc/<pid>/cgroup`, which the greeter's mode compares whole with
    /// the compositor's own (`greeter_mode.rs`).
    pub cgroup: String,
}

/// The identity of the process at the other end of `socket`, and what `list` grants it. The
/// executable, the cgroup and, for a grant, the executable's file are read through the pid of
/// the peer's pidfd, which is then read again: unless it still names the same live process,
/// the reads may be another process's, and the peer has no identity.
pub fn identify(
    socket: BorrowedFd<'_>,
    process: &dyn Process,
    list: &AllowList,
) -> Result<Peer, Error> {
    let pidfd = so_peerpidfd(socket)?;
    let pid = pidfd_pid(pidfd.as_fd())?;
    let executable = process.executable(pid)?;
    let cgroup = process.cgroup(pid)?;
    let identity = Identity {
        executable,
        unit: unit(&cgroup).map(str::to_owned),
    };
    let grants = list.grants(&identity, pid, process);
    if pidfd_pid(pidfd.as_fd())? != pid {
        return Err("the peer exited while it was read".into());
    }
    Ok(Peer {
        identity,
        grants,
        pidfd,
        pid,
        cgroup,
    })
}

/// The peer's pidfd, from `SO_PEERPIDFD` (Linux 6.5, older than every kernel Athanor ships).
/// There is no fallback: `SO_PEERCRED` names a pid, which can be reused before it is opened,
/// and is 0 for a peer outside the compositor's pid namespace. Without it, no identity.
#[allow(unsafe_code)]
fn so_peerpidfd(socket: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let mut fd: libc::c_int = -1;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: `fd` and `len` are live locals, and `len` is the size of `fd`: getsockopt writes
    // at most that many bytes into it.
    let done = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&raw mut fd).cast(),
            &mut len,
        )
    };
    if done != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ENOPROTOOPT) {
            return Err(io::Error::other(
                "the kernel has no SO_PEERPIDFD (Linux 6.5)",
            ));
        }
        return Err(error);
    }
    if fd < 0 {
        return Err(io::Error::other("SO_PEERPIDFD returned no descriptor"));
    }
    // SAFETY: on success the kernel installed a new pidfd at `fd` that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A pidfd of the process `pid` (`pidfd_open`, Linux 5.3), for a peer known by its pid alone. The
/// pid may name another process by then: AX5's reuse check is the caller's.
#[allow(unsafe_code)]
pub(crate) fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    let pid = libc::pid_t::try_from(pid).map_err(io::Error::other)?;
    // SAFETY: pidfd_open takes a pid and flags by value and touches no memory of this process.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = libc::c_int::try_from(fd).map_err(io::Error::other)?;
    // SAFETY: on success the kernel installed a new pidfd at `fd` that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The pid `pidfd` names in the compositor's pid namespace, from its fdinfo: -1 once the process
/// is reaped (its pid free for reuse), 0 if it is outside the namespace; both are refused.
pub(crate) fn pidfd_pid(pidfd: BorrowedFd<'_>) -> Result<i32, Error> {
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd()))?;
    let pid: i32 = info
        .lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .ok_or("the pidfd's fdinfo names no pid")?
        .trim()
        .parse()?;
    if pid <= 0 {
        return Err(format!("the peer is gone or outside the namespace (pid {pid})").into());
    }
    Ok(pid)
}

/// The systemd unit of a process from its `/proc/<pid>/cgroup` (cgroup v2): the first component
/// of the path that is not a slice, and under a user manager (`user@<uid>.service`) the first
/// one below it. The first, not the last: a unit with `Delegate=yes` may name its own
/// sub-cgroups as it likes, and one called `athanor-bar.service` stays inside its unit.
pub fn unit(cgroup: &str) -> Option<&str> {
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    let not_slice = |part: &&str| !part.ends_with(".slice");
    let mut unit = parts.find(not_slice)?;
    if unit.starts_with("user@") && unit.ends_with(".service") {
        unit = parts.find(not_slice)?;
    }
    (unit.ends_with(".service") || unit.ends_with(".scope")).then_some(unit)
}

/// How a grant's unit ends when it names the instances of every template with its prefix.
const TEMPLATES: &str = "*@.service";

/// Whether `grant`, a unit of the allow-list, names `unit`: the same name, or an instance of a
/// template with its prefix.
fn names_unit(grant: &str, unit: &str) -> bool {
    match grant.strip_suffix(TEMPLATES) {
        Some(prefix) => unit
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".service"))
            .and_then(|rest| rest.split_once('@'))
            .is_some_and(|(_, instance)| !instance.is_empty()),
        None => grant == unit,
    }
}

/// The lines of the shipped allow-list whose unit is transient: no file of the image defines
/// it, so the origin check (`origin.rs`) could never admit its process. Each is granted on its
/// executable, its unit and its file alone, as every line was before #1560, until its client
/// gets a unit of the image (#1681). Every other line is granted only once the origin check
/// admits the process as the main process of its unit, defined beneath `/usr/lib/systemd/user`
/// (doc_own_stack.md OS4). Each entry is the executable and the unit of its line, then why that
/// unit is transient; a new transient line that is not listed here is refused.
pub(crate) const TRANSIENT: [(&str, &str, &str); 1] = [(
    "/usr/bin/cosmic-randr",
    "app-athanor-com.system76.CosmicSettings*@.service",
    "the launcher starts Settings and each of its pages in a transient unit of its own, in \
         which Settings runs cosmic-randr (privileged-clients, cosmic-randr's line; #880)",
)];

/// Whether the allow-list's line of `executable` and `unit` is one of [`TRANSIENT`].
fn transient(executable: &Path, unit: &str) -> bool {
    TRANSIENT
        .iter()
        .any(|(path, name, _)| executable == Path::new(path) && unit == *name)
}

/// What the allow-list grants a process, in two parts: the interfaces of its lines of
/// [`TRANSIENT`], granted when it connects, and those of its other lines, granted only once the
/// origin check admits it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Grants {
    pub exempt: Vec<Privilege>,
    pub by_origin: Vec<Privilege>,
}

impl Grants {
    /// Both parts, as the fixture grants them: its fake process stands for an admitted one.
    #[cfg(test)]
    pub fn all(&self) -> Vec<Privilege> {
        self.exempt.iter().chain(&self.by_origin).copied().collect()
    }
}

/// The allow-list: which executable in which unit is granted which privileged globals. One
/// grant per line, `<executable> <unit> <interface>...`, separated by spaces; `#` starts a
/// comment line. The executable is an absolute path under `/usr`, the unit a `.service` or
/// `.scope`, or `<prefix>*@.service`, every instance of a template whose name starts with the
/// prefix; each interface one of `Privilege`'s.
#[derive(Debug, Default, PartialEq)]
pub struct AllowList(Vec<(PathBuf, String, Vec<Privilege>)>);

impl AllowList {
    /// The allow-list at `path`; empty, and logged, when it is missing, unreadable or malformed.
    pub fn load(path: &Path) -> Self {
        let parsed = std::fs::read_to_string(path)
            .map_err(Error::from)
            .and_then(|text| Self::parse(&text));
        parsed.unwrap_or_else(|error| {
            tracing::warn!(path = %path.display(), %error, "no privileged global is granted");
            Self::default()
        })
    }

    /// The allow-list in `text`, or an error naming the first line that is not a grant.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let mut grants = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = |what: &str| format!("line {}: {what}: {line}", number + 1);
            let mut fields = line.split_whitespace();
            let (Some(executable), Some(unit)) = (fields.next(), fields.next()) else {
                return Err(bad("an executable and a unit").into());
            };
            if !executable.starts_with("/usr/")
                || Path::new(executable)
                    .components()
                    .any(|c| c == Component::ParentDir)
            {
                return Err(bad("the executable is not a path under /usr").into());
            }
            if !(unit.ends_with(".service") || unit.ends_with(".scope")) || unit.contains('/') {
                return Err(bad("the unit is not a service or a scope").into());
            }
            let named = match unit.strip_suffix(TEMPLATES) {
                Some(prefix) => !prefix.is_empty() && !prefix.contains(['*', '@']),
                None => !unit.contains('*'),
            };
            if !named {
                return Err(bad("a star ends a prefix, before @.service").into());
            }
            let privileges = fields
                .map(|name| {
                    Privilege::named(name).ok_or_else(|| bad(&format!("{name} is not privileged")))
                })
                .collect::<Result<Vec<_>, _>>()?;
            if privileges.is_empty() {
                return Err(bad("no interface").into());
            }
            grants.push((PathBuf::from(executable), unit.to_owned(), privileges));
        }
        Ok(Self(grants))
    }

    /// What `identity`, the process `pid`, is granted: the interfaces of every line naming its
    /// executable and unit, where the executable's path, read by `process` in the compositor's
    /// mount namespace, is the very file the process runs. A path alone is not enough: a
    /// sandbox whose own `/usr` holds a file at the bar's path reads back the bar's path. The
    /// interfaces of a line of [`TRANSIENT`] are `exempt`, those of any other `by_origin`.
    pub fn grants(&self, identity: &Identity, pid: i32, process: &dyn Process) -> Grants {
        let mut grants = Grants::default();
        let Some(unit) = &identity.unit else {
            return grants;
        };
        let named: Vec<_> = self
            .0
            .iter()
            .filter(|(executable, u, _)| *executable == identity.executable && names_unit(u, unit))
            .collect();
        if named.is_empty() {
            return grants;
        }
        let Ok(file) = process.executable_file(pid) else {
            return grants;
        };
        for (executable, line_unit, privileges) in named {
            if !process.file(executable).is_ok_and(|f| f == file) {
                continue;
            }
            let part = if transient(executable, line_unit) {
                &mut grants.exempt
            } else {
                &mut grants.by_origin
            };
            part.extend(privileges.iter().copied());
        }
        grants
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    const BAR: &str = "/usr/bin/athanor-bar athanor-bar.service zwlr_layer_shell_v1 ext_foreign_toplevel_list_v1\n";

    /// The bar's executable file, as the compositor sees it.
    const BAR_FILE: FileId = FileId { dev: 1, ino: 1 };

    fn bar() -> Identity {
        Identity {
            executable: "/usr/bin/athanor-bar".into(),
            unit: Some("athanor-bar.service".into()),
        }
    }

    /// The bar's process, and one that runs another file at the bar's path.
    const BAR_PID: i32 = 1;
    const IMPOSTOR_PID: i32 = 2;

    /// The compositor's file system, the bar's executable and nothing else, and the files of the
    /// bar's process and of the impostor's.
    struct Files;

    impl Process for Files {
        fn executable(&self, _: i32) -> io::Result<PathBuf> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn cgroup(&self, _: i32) -> io::Result<String> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn executable_file(&self, pid: i32) -> io::Result<FileId> {
            if pid == BAR_PID {
                Ok(BAR_FILE)
            } else {
                Ok(FileId { dev: 1, ino: 2 })
            }
        }
        fn file(&self, path: &Path) -> io::Result<FileId> {
            if path == Path::new("/usr/bin/athanor-bar") {
                Ok(BAR_FILE)
            } else {
                Err(io::ErrorKind::NotFound.into())
            }
        }
    }

    /// A file on a FUSE file system whose server answers nothing is read at once. The mount is a
    /// real one, in namespaces of its own, reached through the process's root as `/proc/<pid>/exe`
    /// reaches a program there.
    #[test]
    fn a_file_whose_server_stalls_is_read_at_once() {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        const MOUNT: &str = "exec 3<>/dev/fuse \
             && mount -i -t fuse -o fd=3,rootmode=40000,user_id=0,group_id=0 stalled /tmp \
             && echo mounted && exec sleep 60";
        let mut server = Command::new("unshare")
            .args(["--user", "--map-root-user", "--mount", "sh", "-c", MOUNT])
            .stdout(Stdio::piped())
            .spawn()
            .expect("unshare on PATH");
        let mut line = String::new();
        io::BufReader::new(server.stdout.take().expect("its output"))
            .read_line(&mut line)
            .expect("its first line");
        let path = format!("/proc/{}/root/tmp", server.id());
        let (sent, read) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // The test may have given up waiting.
            sent.send(Proc.file(Path::new(&path)).map(|file| file.ino))
                .ok();
        });
        let read = read.recv_timeout(std::time::Duration::from_secs(5));
        // Its end aborts the mount's requests, and with them a read still waiting.
        server.kill().expect("the server is killed");
        server.wait().expect("the server ended");
        assert_eq!(line, "mounted\n", "the FUSE mount, which needs /dev/fuse");
        let ino = read.expect("the read waits for the server");
        assert_eq!(ino.expect("the file is read"), 1, "the mount's root");
    }

    #[test]
    fn a_family_of_units_names_the_instances_of_its_templates() {
        const FAMILY: &str = "app-athanor-com.example.Settings*@.service";
        for unit in [
            "app-athanor-com.example.Settings@0123.service",
            "app-athanor-com.example.Settings.Displays@0123.service",
        ] {
            assert!(names_unit(FAMILY, unit), "{unit}");
        }
        for unit in [
            "app-athanor-com.example.Settings.service",
            "app-athanor-com.example.Settings@.service",
            "app-athanor-com.example.Settings@0123.scope",
            "app-athanor-org.gnome.Nautilus@0123.service",
        ] {
            assert!(!names_unit(FAMILY, unit), "{unit}");
        }
        // Only a family is one: a name with a star is otherwise an ordinary, unmatched name.
        assert!(!names_unit("a*.service", "ab.service"));
    }

    #[test]
    fn a_star_stands_only_for_the_end_of_a_prefix() {
        for unit in [
            "*@.service",
            "a*b@.service",
            "a@*@.service",
            "a*.service",
            "a*.scope",
        ] {
            let line = format!("/usr/bin/x {unit} zwlr_output_manager_v1\n");
            assert!(AllowList::parse(&line).is_err(), "{unit}");
        }
    }

    #[test]
    fn the_unit_is_the_first_below_the_slices_and_the_user_manager() {
        let user =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/athanor-bar.service\n";
        assert_eq!(unit(user), Some("athanor-bar.service"));
        let system = "0::/system.slice/greetd.service\n";
        assert_eq!(unit(system), Some("greetd.service"));
        let session = "0::/user.slice/user-1000.slice/session-2.scope\n";
        assert_eq!(unit(session), Some("session-2.scope"));
        // A delegated unit naming its sub-cgroup after the bar is still itself.
        let delegated = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x.service/athanor-bar.service\n";
        assert_eq!(unit(delegated), Some("x.service"));
        // cgroup v1 only, the root, a container's namespace, or a slice alone: no unit.
        assert_eq!(unit("1:name=systemd:/athanor-bar.service\n"), None);
        assert_eq!(unit("0::/\n"), None);
        assert_eq!(unit("0::/user.slice\n"), None);
        assert_eq!(
            unit("0::/user.slice/user-1000.slice/user@1000.service\n"),
            None
        );
    }

    #[test]
    fn a_grant_needs_both_the_executable_and_the_unit() {
        let list = AllowList::parse(BAR).expect("allow-list");
        assert_eq!(
            list.grants(&bar(), BAR_PID, &Files).all(),
            [Privilege::TopLayers, Privilege::ToplevelList]
        );
        let other_executable = Identity {
            executable: "/usr/bin/sh".into(),
            ..bar()
        };
        assert!(list
            .grants(&other_executable, BAR_PID, &Files)
            .all()
            .is_empty());
        let other_unit = Identity {
            unit: Some("app-sh.scope".into()),
            ..bar()
        };
        assert!(list.grants(&other_unit, BAR_PID, &Files).all().is_empty());
        let no_unit = Identity {
            unit: None,
            ..bar()
        };
        assert!(list.grants(&no_unit, BAR_PID, &Files).all().is_empty());
    }

    /// The mark of a trusted prompt is granted as an interface is, on its line alone.
    #[test]
    fn the_trusted_prompt_mark_is_read_on_its_line() {
        let line = "/usr/bin/athanor-bar athanor-bar.service trusted-prompt\n";
        let list = AllowList::parse(line).expect("allow-list");
        assert_eq!(
            list.grants(&bar(), BAR_PID, &Files).all(),
            [Privilege::TrustedPrompt]
        );
        let other = AllowList::parse(BAR).expect("allow-list");
        assert!(!other
            .grants(&bar(), BAR_PID, &Files)
            .all()
            .contains(&Privilege::TrustedPrompt));
    }

    /// A file at the bar's path that is not the bar's file, as in a sandbox with its own `/usr`,
    /// is granted nothing.
    #[test]
    fn a_grant_needs_the_very_file_at_the_executable_s_path() {
        let list = AllowList::parse(BAR).expect("allow-list");
        assert!(list.grants(&bar(), IMPOSTOR_PID, &Files).all().is_empty());
    }

    #[test]
    fn a_missing_or_unreadable_allow_list_grants_nothing() {
        let missing = Path::new("/nonexistent/athanor/privileged-clients");
        assert!(AllowList::load(missing)
            .grants(&bar(), BAR_PID, &Files)
            .all()
            .is_empty());
        // A directory cannot be read as a file.
        assert!(AllowList::load(Path::new("/"))
            .grants(&bar(), BAR_PID, &Files)
            .all()
            .is_empty());
    }

    #[test]
    fn a_malformed_allow_list_grants_nothing() {
        for bad in [
            "/usr/bin/athanor-bar\n",
            "/usr/bin/athanor-bar athanor-bar.service\n",
            "/home/u/bar athanor-bar.service zwlr_layer_shell_v1\n",
            "/usr/../home/u/bar athanor-bar.service zwlr_layer_shell_v1\n",
            "/usr/bin/.. athanor-bar.service zwlr_layer_shell_v1\n",
            "/usr/bin/athanor-bar athanor-bar zwlr_layer_shell_v1\n",
            "/usr/bin/athanor-bar app.slice/athanor-bar.service zwlr_layer_shell_v1\n",
            "/usr/bin/athanor-bar athanor-bar.service wl_compositor\n",
        ] {
            assert!(AllowList::parse(&format!("{BAR}{bad}")).is_err(), "{bad}");
            let path =
                std::env::temp_dir().join(format!("athanor-allow-list-{}", std::process::id()));
            std::fs::write(&path, format!("{BAR}{bad}")).expect("write");
            let loaded = AllowList::load(&path);
            std::fs::remove_file(&path).expect("remove");
            assert!(
                loaded.grants(&bar(), BAR_PID, &Files).all().is_empty(),
                "{bad}"
            );
        }
    }

    /// The allow-list the image installs parses.
    #[test]
    fn the_shipped_allow_list_parses() {
        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        assert!(!shipped.grants(&bar(), BAR_PID, &Files).all().is_empty());
    }

    /// The shipped allow-list lets the bar, the dock, the launcher, the control center, the
    /// window switcher and the overview read every window's state, and all but the control
    /// center act on windows.
    #[test]
    fn only_the_bar_the_dock_the_launcher_the_switcher_and_the_overview_act_on_windows() {
        /// Every path is the file of every process.
        struct Any;
        impl Process for Any {
            fn executable(&self, _: i32) -> io::Result<PathBuf> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn cgroup(&self, _: i32) -> io::Result<String> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn executable_file(&self, _: i32) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
            fn file(&self, _: &Path) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
        }
        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        for (name, acts) in [
            ("athanor-bar", true),
            ("athanor-control-center", false),
            ("athanor-dock", true),
            ("athanor-launcher", true),
            ("athanor-switcher", true),
            ("athanor-overview", true),
        ] {
            let client = Identity {
                executable: format!("/usr/bin/{name}").into(),
                unit: Some(format!("{name}.service")),
            };
            let granted = shipped.grants(&client, BAR_PID, &Any).all();
            assert!(granted.contains(&Privilege::ToplevelState), "{name} reads");
            assert_eq!(
                granted.contains(&Privilege::ToplevelActions),
                acts,
                "{name} acts"
            );
        }
    }

    /// The overview's line alone grants athanor_workspace_manager_v1, the control and capture of
    /// the workspaces (doc_overview.md OV32, acceptance item 15), and the compiled list grants it
    /// to the overview's unit.
    #[test]
    fn only_the_overview_controls_the_workspaces() {
        /// Every path is the file of every process.
        struct Any;
        impl Process for Any {
            fn executable(&self, _: i32) -> io::Result<PathBuf> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn cgroup(&self, _: i32) -> io::Result<String> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn executable_file(&self, _: i32) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
            fn file(&self, _: &Path) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
        }
        let text = include_str!("../data/privileged-clients");
        let lines: Vec<(&str, &str)> = text
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                let (executable, unit) = (words.next()?, words.next()?);
                words
                    .any(|word| word == "athanor_workspace_manager_v1")
                    .then_some((executable, unit))
            })
            .collect();
        assert_eq!(
            lines,
            [("/usr/bin/athanor-overview", "athanor-overview.service")]
        );
        let shipped = AllowList::parse(text).expect("allow-list");
        let overview = Identity {
            executable: "/usr/bin/athanor-overview".into(),
            unit: Some("athanor-overview.service".into()),
        };
        assert!(shipped
            .grants(&overview, BAR_PID, &Any)
            .all()
            .contains(&Privilege::WorkspaceControls));
    }

    /// The shipped allow-list lets the bar alone switch the accessibility features, and the bar
    /// and the on-screen display alone follow the keyboard group (doc_osd.md OD6): the dock,
    /// the launcher and the control center never call `watch_keyboard_group`, `set_magnifier`
    /// or `set_screen_filter`. The on-screen display alone follows the touchpad switch (K2).
    #[test]
    fn only_the_bar_and_the_osd_follow_the_keyboard_group() {
        /// Every path is the file of every process.
        struct Any;
        impl Process for Any {
            fn executable(&self, _: i32) -> io::Result<PathBuf> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn cgroup(&self, _: i32) -> io::Result<String> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn executable_file(&self, _: i32) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
            fn file(&self, _: &Path) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
        }
        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        // The bar switches the group, and the lock from its chip and at unlock: the on-screen
        // display follows it (OD12, as amended at OD17 step 3 and for doc_lock_and_prompts.md
        // LP14).
        for (name, follows, switches, a11y, touchpad) in [
            ("athanor-bar", true, true, true, false),
            ("athanor-control-center", false, false, false, false),
            ("athanor-dock", false, false, false, false),
            ("athanor-launcher", false, false, false, false),
            ("athanor-lock", true, true, false, false),
            ("athanor-osd", true, false, false, true),
        ] {
            let client = Identity {
                executable: format!("/usr/bin/{name}").into(),
                unit: Some(format!("{name}.service")),
            };
            let granted = shipped.grants(&client, BAR_PID, &Any).all();
            assert_eq!(
                granted.contains(&Privilege::KeyboardGroup),
                follows,
                "{name} follows the keyboard group"
            );
            assert_eq!(
                granted.contains(&Privilege::KeyboardGroupSet),
                switches,
                "{name} switches the keyboard group"
            );
            assert_eq!(
                granted.contains(&Privilege::A11y),
                a11y,
                "{name} binds the accessibility manager"
            );
            assert_eq!(
                granted.contains(&Privilege::TouchpadSwitch),
                touchpad,
                "{name} follows the touchpad switch"
            );
        }
    }

    /// A process whose pid cannot be read has no identity.
    #[test]
    fn an_unreadable_peer_has_no_identity() {
        struct Unreadable;
        impl Process for Unreadable {
            fn executable(&self, _: i32) -> io::Result<PathBuf> {
                Err(io::ErrorKind::PermissionDenied.into())
            }
            fn executable_file(&self, pid: i32) -> io::Result<FileId> {
                Files.executable_file(pid)
            }
            fn file(&self, path: &Path) -> io::Result<FileId> {
                Files.file(path)
            }
            fn cgroup(&self, _: i32) -> io::Result<String> {
                Ok("0::/app.slice/athanor-bar.service\n".into())
            }
        }
        let (server, _client) = UnixStream::pair().expect("socket pair");
        assert!(identify(server.as_fd(), &Unreadable, &AllowList::default()).is_err());
    }

    /// A peer killed and reaped from inside one of the reads of its pid.
    struct Exits {
        child: std::sync::Mutex<std::process::Child>,
        /// Killed in the `stat` of its executable, which runs only for a grant; otherwise in the
        /// `readlink`.
        at_the_stat: bool,
    }

    impl Exits {
        fn exit(&self) -> io::Result<()> {
            let mut child = self.child.lock().expect("child");
            child.kill()?;
            child.wait().map(drop)
        }
    }

    impl Process for Exits {
        fn executable(&self, _: i32) -> io::Result<PathBuf> {
            if !self.at_the_stat {
                self.exit()?;
            }
            Ok("/usr/bin/athanor-bar".into())
        }
        fn executable_file(&self, _: i32) -> io::Result<FileId> {
            if self.at_the_stat {
                self.exit()?;
            }
            Ok(BAR_FILE)
        }
        fn file(&self, path: &Path) -> io::Result<FileId> {
            Files.file(path)
        }
        fn cgroup(&self, _: i32) -> io::Result<String> {
            Ok("0::/app.slice/athanor-bar.service\n".into())
        }
    }

    /// What `identify` reads of a peer that `Exits` kills.
    fn read_a_peer_that_exits(at_the_stat: bool) -> Result<Peer, Error> {
        let path = std::env::temp_dir().join(format!(
            "athanor-identity-{}-{at_the_stat}.sock",
            std::process::id()
        ));
        let listener = std::os::unix::net::UnixListener::bind(&path).expect("listen");
        let child = std::process::Command::new(std::env::current_exe().expect("executable"))
            .args(["--exact", "identity::tests::peer", "--ignored", "--quiet"])
            .env("ATHANOR_IDENTITY_PEER", &path)
            .spawn()
            .expect("the peer");
        let (server, _) = listener.accept().expect("the peer connects");
        std::fs::remove_file(&path).expect("remove");
        let exits = Exits {
            child: std::sync::Mutex::new(child),
            at_the_stat,
        };
        identify(
            server.as_fd(),
            &exits,
            &AllowList::parse(BAR).expect("allow-list"),
        )
    }

    /// A peer that exits, and is reaped, between the pidfd and the reads of its pid: what was
    /// read may be another process's, so it has no identity.
    #[test]
    fn a_peer_that_exits_while_it_is_read_has_no_identity() {
        let read = read_a_peer_that_exits(false);
        assert!(read.is_err(), "{read:?}");
    }

    /// The same, when it exits in the `stat` of its executable, after its path and unit matched
    /// a line: the pid is read again after the `stat` too.
    #[test]
    fn a_peer_that_exits_while_its_file_is_read_has_no_identity() {
        let read = read_a_peer_that_exits(true);
        assert!(read.is_err(), "{read:?}");
    }

    /// The peer of `read_a_peer_that_exits`: it connects and waits to be killed.
    #[test]
    #[ignore = "run by read_a_peer_that_exits"]
    fn peer() {
        use std::io::Read;
        if let Some(path) = std::env::var_os("ATHANOR_IDENTITY_PEER") {
            let mut stream = UnixStream::connect(path).expect("connect");
            stream.read_exact(&mut [0]).expect("killed before any byte");
        }
    }

    /// A socket with no peer has no pidfd, and so no identity: no other way to a pid is tried.
    #[test]
    fn a_socket_with_no_peer_has_no_identity() {
        let unbound = std::os::unix::net::UnixDatagram::unbound().expect("socket");
        assert!(identify(unbound.as_fd(), &Proc, &AllowList::default()).is_err());
    }

    /// The production path, on the test's own process at the other end of a socket pair.
    #[test]
    fn the_identity_of_this_process_is_read_through_its_pidfd() {
        let (server, _client) = UnixStream::pair().expect("socket pair");
        // SO_PEERPIDFD is the only way to the peer's pidfd: an identity proves the kernel has it.
        let identity = identify(server.as_fd(), &Proc, &AllowList::default())
            .expect("identity through SO_PEERPIDFD")
            .identity;
        eprintln!("peer identity through SO_PEERPIDFD: {identity:?}");
        let executable = std::env::current_exe().expect("executable");
        assert_eq!(
            identity.executable,
            executable.canonicalize().expect("canonical")
        );
        // The file /proc/<pid>/exe opens is the one at the executable's path.
        let pid = i32::try_from(std::process::id()).expect("pid");
        assert_eq!(
            Proc.executable_file(pid).expect("stat"),
            Proc.file(&executable).expect("stat")
        );
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").expect("cgroup");
        assert_eq!(identity.unit.as_deref(), unit(&cgroup));
    }

    /// The shell clients the shipped allow-list grants, by crate under `forge/specs`, with the
    /// interfaces each uses (doc_session.md, SN12; #683, widened). `Client::connect` binds every
    /// privileged global the compositor offers it; a client is granted only the ones it uses:
    /// the dock lists windows, the launcher lists and captures them, the library and the control
    /// center only draw on the overlay layer; athanor-idle blanks the outputs and draws its fade
    /// (doc_session_daemons.md, SD22). Then the upstream client of doc_session.md revision 4,
    /// SN12, which no crate of the tree builds: cosmic-randr; then the
    /// window switcher, which lists and activates windows (doc_overview.md, OV26); the overview,
    /// which also captures them and controls and captures the workspaces (OV31, OV32); last the
    /// lock.
    const SHELL_CLIENTS: [(&str, &str, &[&str]); 14] = [
        (
            "athanor-bar",
            "athanor-bar.service",
            &[
                "zwlr_layer_shell_v1",
                "ext_foreign_toplevel_list_v1",
                "ext_workspace_manager_v1",
                "athanor_toplevel_manager_v1",
                "athanor_toplevel_actions_v1",
                "athanor_keyboard_group_manager_v1",
                "keyboard-group-set",
                "athanor_a11y_manager_v1",
                "athanor_workspace_tiling_manager_v1",
                "athanor_material_manager_v1",
            ],
        ),
        (
            "athanor-launcher",
            "athanor-launcher.service",
            &[
                "zwlr_layer_shell_v1",
                "ext_foreign_toplevel_list_v1",
                "ext_foreign_toplevel_image_capture_source_manager_v1",
                "ext_image_copy_capture_manager_v1",
                "ext_workspace_manager_v1",
                "athanor_toplevel_manager_v1",
                "athanor_toplevel_actions_v1",
                "athanor_material_manager_v1",
            ],
        ),
        (
            "athanor-dock",
            "athanor-dock.service",
            &[
                "zwlr_layer_shell_v1",
                "ext_foreign_toplevel_list_v1",
                "ext_workspace_manager_v1",
                "athanor_toplevel_manager_v1",
                "athanor_toplevel_actions_v1",
                "athanor_dock_overlap_manager_v1",
                "athanor_material_manager_v1",
            ],
        ),
        (
            "athanor-control-center",
            "athanor-control-center.service",
            &[
                "zwlr_layer_shell_v1",
                "zwlr_output_manager_v1",
                "ext_workspace_manager_v1",
                "ext_foreign_toplevel_list_v1",
                "athanor_toplevel_manager_v1",
                "athanor_material_manager_v1",
            ],
        ),
        (
            "athanor-osd",
            "athanor-osd.service",
            &[
                "zwlr_layer_shell_v1",
                "ext_workspace_manager_v1",
                "athanor_material_manager_v1",
                "athanor_keyboard_group_manager_v1",
                "athanor_touchpad_switch_v1",
            ],
        ),
        (
            "athanor-idle",
            "athanor-idle.service",
            &["zwlr_output_power_manager_v1", "zwlr_layer_shell_v1"],
        ),
        (
            "cosmic-randr",
            "app-athanor-com.system76.CosmicSettings*@.service",
            &["zwlr_output_manager_v1"],
        ),
        (
            "athanor-settings",
            "athanor-settings.service",
            &["zwlr_output_manager_v1"],
        ),
        (
            "athanor-library",
            "athanor-library.service",
            &["zwlr_layer_shell_v1"],
        ),
        (
            "athanor-xdg-desktop-portal-athanor",
            "xdg-desktop-portal-athanor.service",
            &[
                "ext_output_image_capture_source_manager_v1",
                "ext_image_copy_capture_manager_v1",
            ],
        ),
        (
            "athanor-switcher",
            "athanor-switcher.service",
            &[
                "zwlr_layer_shell_v1",
                "ext_foreign_toplevel_list_v1",
                "athanor_toplevel_manager_v1",
                "athanor_toplevel_actions_v1",
            ],
        ),
        (
            "athanor-overview",
            "athanor-overview.service",
            &[
                "zwlr_layer_shell_v1",
                "ext_foreign_toplevel_list_v1",
                "athanor_toplevel_manager_v1",
                "athanor_toplevel_actions_v1",
                "ext_workspace_manager_v1",
                "athanor_workspace_manager_v1",
                "ext_foreign_toplevel_image_capture_source_manager_v1",
                "ext_image_copy_capture_manager_v1",
            ],
        ),
        (
            "athanor-lock",
            "athanor-lock.service",
            &[
                "ext_session_lock_manager_v1",
                "athanor_keyboard_group_manager_v1",
                "keyboard-group-set",
            ],
        ),
        (
            "athanor-polkit-agent",
            "athanor-polkit-agent.service",
            &["zwlr_layer_shell_v1", "trusted-prompt"],
        ),
    ];

    /// Crates that draw on the top or overlay layer without a line: the compositor itself, and
    /// the greeter, granted the top layers by the greeter's mode, which has no line
    /// (doc_own_stack.md OS21 and decision 41; `greeter_mode.rs`).
    const OUTSIDE_THE_LIST: [&str; 2] = ["athanor-sulphur", "athanor-greeter-ui"];

    /// The clients installed outside `/usr/bin`, by crate, with their executable, which must be
    /// the one their unit starts: the portal's backend (doc_portal.md, PT3).
    const LIBEXEC_CLIENTS: [(&str, &str, &str); 1] = [(
        "athanor-xdg-desktop-portal-athanor",
        "/usr/libexec/xdg-desktop-portal-athanor",
        "../../athanor-xdg-desktop-portal-athanor/xdg-desktop-portal-athanor-1.0.0/xdg-desktop-portal-athanor.service",
    )];

    /// Where the client `name` of `SHELL_CLIENTS` is installed.
    fn executable(name: &str) -> PathBuf {
        LIBEXEC_CLIENTS
            .iter()
            .find(|(client, _, _)| *client == name)
            .map_or_else(
                || PathBuf::from(format!("/usr/bin/{name}")),
                |(_, path, _)| PathBuf::from(path),
            )
    }

    #[test]
    fn a_client_outside_usr_bin_is_the_executable_its_unit_starts() {
        for (client, path, unit) in LIBEXEC_CLIENTS {
            let unit = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(unit))
                .expect("unit");
            assert!(
                unit.lines().any(|line| line == format!("ExecStart={path}")),
                "{client}: its unit does not start {path}"
            );
            assert!(
                SHELL_CLIENTS.iter().any(|(name, _, _)| *name == client),
                "{client}"
            );
        }
    }

    /// Every `.rs` file under `dir`.
    fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read_dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                sources(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs") {
                found.push(path);
            }
        }
    }

    /// The packages under `forge/specs` whose crates' sources contain one of `needles`, by the
    /// package's name. A package's crate is any `*-1.0.0` directory of it with a `src`: the
    /// portal's backend is `xdg-desktop-portal-athanor-1.0.0` in its package.
    fn crates_with(needles: &[&str]) -> Vec<String> {
        let specs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut crates = Vec::new();
        for package in std::fs::read_dir(&specs).expect("forge/specs") {
            let package = package.expect("entry").path();
            let name = package
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned();
            if !package.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            for crate_dir in std::fs::read_dir(&package).expect("package") {
                let src = crate_dir.expect("entry").path().join("src");
                let versioned = src
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|dir| dir.to_string_lossy().ends_with("-1.0.0"));
                if versioned && src.is_dir() {
                    sources(&src, &mut files);
                }
            }
            let uses = files.iter().any(|file| {
                let text = std::fs::read_to_string(file).expect("source");
                needles.iter().any(|needle| text.contains(needle))
            });
            if uses {
                crates.push(name);
            }
        }
        crates.sort();
        crates
    }

    #[test]
    fn every_shipped_shell_client_on_the_upper_layers_or_privileged_globals_has_its_line() {
        let found = crates_with(&["Layer::Top", "Layer::Overlay", "Client::connect"]);
        // The scan must see the clients it is about, or it proves nothing.
        assert!(found.iter().any(|name| name == "athanor-bar"), "{found:?}");
        assert!(
            found
                .iter()
                .any(|name| name == "athanor-xdg-desktop-portal-athanor"),
            "{found:?}"
        );
        for name in found {
            assert!(
                OUTSIDE_THE_LIST.contains(&name.as_str())
                    || SHELL_CLIENTS.iter().any(|(client, _, _)| *client == name),
                "{name} draws on the top or overlay layer or connects to the compositor's \
                 privileged globals, and has no line in data/privileged-clients"
            );
        }

        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        let expected: Vec<_> = SHELL_CLIENTS
            .iter()
            .map(|(name, unit, interfaces)| {
                let privileges = interfaces
                    .iter()
                    .map(|interface| Privilege::named(interface).expect("privileged"))
                    .collect::<Vec<_>>();
                (executable(name), unit.to_string(), privileges)
            })
            .collect();
        assert_eq!(shipped.0, expected);
        // Only the lock locks the session: athanor-lock in its unit, the one grant since LP18
        // step 3 (doc_lock_and_prompts.md, LP3).
        let lockers: Vec<_> = shipped
            .0
            .iter()
            .filter(|(_, _, privileges)| privileges.contains(&Privilege::SessionLock))
            .map(|(path, unit, _)| (path.as_path(), unit.as_str()))
            .collect();
        assert_eq!(
            lockers,
            [(Path::new("/usr/bin/athanor-lock"), "athanor-lock.service")]
        );
    }

    /// The transient line is granted when its client connects; every other line, the bar's
    /// here, waits for the origin check. The old locker, cosmic-greeter in the scope its
    /// supervisor started it in, is granted nothing, and no entry makes it transient: a hand-run
    /// copy cannot lock the session (doc_lock_and_prompts.md, LP18 step 3).
    #[test]
    fn a_transient_line_is_granted_at_once_and_any_other_after_the_origin_check() {
        /// Every path is the file of every process.
        struct Any;
        impl Process for Any {
            fn executable(&self, _: i32) -> io::Result<PathBuf> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn cgroup(&self, _: i32) -> io::Result<String> {
                Err(io::ErrorKind::NotFound.into())
            }
            fn executable_file(&self, _: i32) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
            fn file(&self, _: &Path) -> io::Result<FileId> {
                Ok(BAR_FILE)
            }
        }
        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        let locker = Identity {
            executable: "/usr/bin/cosmic-greeter".into(),
            unit: Some("cosmic-greeter-locker.scope".into()),
        };
        assert!(!transient(
            &locker.executable,
            "cosmic-greeter-locker.scope"
        ));
        assert_eq!(shipped.grants(&locker, BAR_PID, &Any), Grants::default());
        let randr = Identity {
            executable: "/usr/bin/cosmic-randr".into(),
            unit: Some("app-athanor-com.system76.CosmicSettings@0123abcd.service".into()),
        };
        let granted = shipped.grants(&randr, BAR_PID, &Any);
        assert!(!granted.exempt.is_empty() && granted.by_origin.is_empty());
        let granted = shipped.grants(&bar(), BAR_PID, &Any);
        assert!(granted.exempt.is_empty() && !granted.by_origin.is_empty());
        // The same executable and unit on a line of another list is not exempt: an entry names
        // its line, the unit as the line writes it.
        let other = AllowList::parse(
            "/usr/bin/cosmic-randr app-athanor-com.system76.CosmicSettings@0123abcd.service \
             zwlr_output_manager_v1\n",
        )
        .expect("allow-list");
        assert!(other.grants(&randr, BAR_PID, &Any).exempt.is_empty());
    }

    /// Every entry of `TRANSIENT` is a line the image ships, with a reason: an entry outlives
    /// its line only as a blind spot.
    #[test]
    fn every_transient_entry_is_a_shipped_line() {
        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        for (executable, unit, reason) in TRANSIENT {
            assert!(
                shipped
                    .0
                    .iter()
                    .any(|(path, name, _)| path == Path::new(executable) && name == unit),
                "{executable} {unit} is not a shipped line"
            );
            assert!(!reason.is_empty(), "{unit} has no reason");
        }
    }

    /// The unit files under `dir`, with the `ExecStart=` lines of each.
    fn unit_files(dir: &Path, found: &mut Vec<(String, Vec<String>)>) {
        for entry in std::fs::read_dir(dir).expect("read_dir") {
            let path = entry.expect("entry").path();
            let name = path
                .file_name()
                .expect("name")
                .to_string_lossy()
                .into_owned();
            if path.is_dir() {
                // Build output and scratch: no file of the image is there.
                if !matches!(
                    name.as_str(),
                    "target" | ".git" | ".scratch" | "node_modules"
                ) {
                    unit_files(&path, found);
                }
            } else if name.ends_with(".service") {
                let text = std::fs::read_to_string(&path).expect("unit");
                let starts = text
                    .lines()
                    .filter_map(|line| line.strip_prefix("ExecStart="))
                    .map(str::to_owned)
                    .collect();
                found.push((name, starts));
            }
        }
    }

    /// Every shipped line outside `TRANSIENT` names a unit file of the tree whose one
    /// `ExecStart` runs the line's executable, as the origin check asks of the unit's systemd;
    /// for a family of templates, a template with its prefix. A line for a transient unit that
    /// is not listed would never be admitted, and fails here first.
    #[test]
    fn every_line_outside_the_transient_list_names_a_unit_file_of_the_tree() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
        let mut units = Vec::new();
        for top in ["forge/specs", "system"] {
            unit_files(&root.join(top), &mut units);
        }
        // The scan must see the units it is about, or it proves nothing.
        assert!(units.iter().any(|(name, _)| name == "athanor-bar.service"));
        let shipped =
            AllowList::parse(include_str!("../data/privileged-clients")).expect("allow-list");
        for (executable, unit, _) in &shipped.0 {
            if transient(executable, unit) {
                continue;
            }
            let file = |name: &str| match unit.strip_suffix(TEMPLATES) {
                Some(prefix) => name.starts_with(prefix) && name.ends_with("@.service"),
                None => name == unit,
            };
            let executable = executable.to_string_lossy();
            assert!(
                units
                    .iter()
                    .any(|(name, starts)| file(name) && *starts == [executable.as_ref()]),
                "{executable} {unit}: no unit file of the tree runs it as its one ExecStart, and \
                 the line is not in TRANSIENT"
            );
        }
    }
}
