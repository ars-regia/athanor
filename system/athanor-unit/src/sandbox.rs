//! Landlock at start, as the greeter and the notifier do: first prove the process is
//! single-threaded, then restrict. A headless unit names the trees it reads and, by an open
//! descriptor, the directories it writes (`restrict`). A GTK program cannot name what it reads (icon themes,
//! fonts, the GL driver, glycin's loaders), so it restricts writes only (`restrict_writes`), by
//! descriptor as well. The descriptors come from `dirs`, which checks each one it opens.
//! Connecting to a bus socket is not a filesystem access Landlock mediates.
//! A program that has no business on the network also calls `deny_tcp` and `deny_abstract_unix_sockets`.

use std::error::Error;
use std::ffi::OsString;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};

use crate::dirs::{Checked, CheckedNode};
use landlock::{
    Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, Scope, ABI,
};

/// The directories a confined unit reads its grants from, resolved from its environment as the
/// XDG base directory specification resolves them. A variable that is unset or not absolute
/// counts as unset, so a relative value grants nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Env {
    /// `$HOME`.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
    pub config: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, else `$HOME/.local/share`.
    pub data: Option<PathBuf>,
    /// The absolute entries of `$XDG_DATA_DIRS`, else `/usr/local/share` and `/usr/share`.
    pub data_dirs: Vec<PathBuf>,
    /// The absolute entries of `$GSETTINGS_SCHEMA_DIR`, which GLib reads besides the data
    /// directories' `glib-2.0/schemas`.
    pub schema_dirs: Vec<PathBuf>,
    /// `$XDG_RUNTIME_DIR`.
    pub runtime: Option<PathBuf>,
}

impl Env {
    /// From the environment as `var` reads it.
    pub fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Env {
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let list = |name: &str| -> Vec<PathBuf> {
            var(name)
                .map(|value| {
                    std::env::split_paths(&value)
                        .filter(|p| p.is_absolute())
                        .collect()
                })
                .unwrap_or_default()
        };
        let home = absolute("HOME");
        let config =
            absolute("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
        let data =
            absolute("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let mut data_dirs = list("XDG_DATA_DIRS");
        if data_dirs.is_empty() {
            data_dirs = vec!["/usr/local/share".into(), "/usr/share".into()];
        }
        Env {
            home,
            config,
            data,
            data_dirs,
            schema_dirs: list("GSETTINGS_SCHEMA_DIR"),
            runtime: absolute("XDG_RUNTIME_DIR"),
        }
    }

    /// The user's data directory, then each of the data directories.
    pub fn data_trees(&self) -> impl Iterator<Item = &PathBuf> {
        self.data.iter().chain(&self.data_dirs)
    }
}

/// Each of `subdirs` beneath each of `trees`, tree by tree.
pub fn reads<'a>(trees: impl IntoIterator<Item = &'a PathBuf>, subdirs: &[&str]) -> Vec<PathBuf> {
    trees
        .into_iter()
        .flat_map(|tree| subdirs.iter().map(move |sub| tree.join(sub)))
        .collect()
}

/// `/usr` and `/etc`, then `read` without the paths beneath `/usr`, which `/usr` already
/// grants, and without a path that repeats the one before it.
pub fn beside_system(read: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = vec!["/usr".into(), "/etc".into()];
    all.extend(read.into_iter().filter(|p| !p.starts_with("/usr")));
    all.dedup();
    all
}

/// Fails unless the calling process has exactly one thread: Landlock confines the calling
/// thread and those it creates afterwards, not threads that already exist.
pub fn ensure_single_threaded() -> Result<(), Box<dyn Error>> {
    let threads = std::fs::read_dir("/proc/self/task")?.count();
    if threads != 1 {
        return Err(format!(
            "{threads} threads exist; Landlock would leave all but one unconfined"
        )
        .into());
    }
    Ok(())
}

/// Read-only beneath each of `read` that exists, read-write beneath each directory `write`
/// holds open, nothing else. A write grant is a `dirs::Checked` descriptor, not a path, so the
/// directory granted is the one `dirs` checked, whatever the path names now.
/// A kernel that cannot enforce the ruleset is an error, not a best effort.
pub fn restrict(read: &[&Path], write: &[Checked]) -> Result<(), Box<dyn Error>> {
    let all = AccessFs::from_all(ABI::V1);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(all)?
        .create()?;
    for path in read.iter().filter(|path| path.exists()) {
        ruleset = ruleset.add_rule(PathBeneath::new(
            PathFd::new(path)?,
            AccessFs::from_read(ABI::V1),
        ))?;
    }
    for dir in write {
        ruleset = ruleset.add_rule(PathBeneath::new(dir.as_fd(), all))?;
    }
    ruleset.restrict_self()?;
    Ok(())
}

/// Reads stay open. Every write access beneath each directory `write` holds open; writing to
/// existing files, and nothing else, beneath each of `write_file` (a device directory such as
/// `/dev/dri`, or a node). No other write anywhere, truncation included (Landlock ABI 3). As for
/// `restrict`, a grant is a descriptor, not a path: a `dirs::Checked` (`dirs::owned_dir`,
/// `dirs::private_dir`) for `write`, a `dirs::CheckedNode` (`dirs::owned_node`, whose owner is
/// not checked) for `write_file`. A kernel that cannot enforce the ruleset is an error, not a
/// best effort.
pub fn restrict_writes(
    write: &[Checked],
    write_file: &[CheckedNode],
) -> Result<(), Box<dyn Error>> {
    restrict_writes_and_replace(write, write_file, &[])
}

/// `restrict_writes`, and beneath each directory `replace` the three rights that replacing a file
/// by a rename within it takes (`athanor_layout::atomic::write_atomically`): creating a regular
/// file, writing it, and removing a file, which the rename over the old copy and the cleanup of a
/// failed temporary need. Landlock grants them to the whole hierarchy beneath the directory, so
/// in a subdirectory that already exists files are created, written and removed as in the
/// directory itself, and a hard link within one directory or an unnamed file (`O_TMPFILE`) is
/// made. Making a directory is not granted, so no subdirectory appears after the grant; nor is
/// making a symbolic link, truncating a file, or renaming one in from outside the grant.
pub fn restrict_writes_and_replace(
    write: &[Checked],
    write_file: &[CheckedNode],
    replace: &[Checked],
) -> Result<(), Box<dyn Error>> {
    let writes = AccessFs::from_write(ABI::V3);
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(writes)?
        .create()?;
    for dir in write {
        ruleset = ruleset.add_rule(PathBeneath::new(dir.as_fd(), writes))?;
    }
    for dir in replace {
        ruleset = ruleset.add_rule(PathBeneath::new(
            dir.as_fd(),
            AccessFs::MakeReg | AccessFs::WriteFile | AccessFs::RemoveFile,
        ))?;
    }
    for node in write_file {
        ruleset = ruleset.add_rule(PathBeneath::new(node.as_fd(), AccessFs::WriteFile))?;
    }
    ruleset.restrict_self()?;
    Ok(())
}

/// Denies binding and connecting TCP sockets to the calling thread and every thread and
/// process it starts afterwards (Landlock ABI 4). Unix sockets are not affected. Landlock
/// does not mediate UDP, raw or ICMP sockets: the unit's `RestrictAddressFamilies` closes those,
/// with `SystemCallArchitectures=native`, without which a 32-bit `socketcall` is not filtered.
pub fn deny_tcp() -> Result<(), Box<dyn Error>> {
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessNet::from_all(ABI::V4))?
        .create()?
        .restrict_self()?;
    Ok(())
}

/// Denies connecting to an abstract Unix socket that a process outside the calling thread's
/// Landlock domain created, to the calling thread and every thread and process it starts
/// afterwards (Landlock ABI 6). Sockets bound to a path are not affected, nor are abstract
/// sockets created inside the domain.
pub fn deny_abstract_unix_sockets() -> Result<(), Box<dyn Error>> {
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .scope(Scope::AbstractUnixSocket)?
        .create()?
        .restrict_self()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn the_environment_falls_back_as_xdg_says_and_drops_relative_values() {
        let found = Env::from_vars(env(&[
            ("HOME", "/home/u"),
            ("XDG_DATA_DIRS", "relative"),
            ("GSETTINGS_SCHEMA_DIR", "/opt/a:rel:/opt/b"),
            ("XDG_RUNTIME_DIR", "run"),
        ]));
        assert_eq!(
            found,
            Env {
                home: Some("/home/u".into()),
                config: Some("/home/u/.config".into()),
                data: Some("/home/u/.local/share".into()),
                data_dirs: vec!["/usr/local/share".into(), "/usr/share".into()],
                schema_dirs: vec!["/opt/a".into(), "/opt/b".into()],
                runtime: None,
            }
        );
        let set = Env::from_vars(env(&[
            ("HOME", "relative"),
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_DATA_HOME", "/d"),
            ("XDG_DATA_DIRS", "/x:/y"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
        ]));
        assert_eq!(set.home, None);
        assert_eq!(
            (set.config, set.data, set.data_dirs, set.runtime),
            (
                Some("/c".into()),
                Some("/d".into()),
                vec!["/x".into(), "/y".into()],
                Some("/run/user/1".into())
            )
        );
        assert_eq!(Env::from_vars(env(&[])).config, None);
    }

    #[test]
    fn reads_join_each_subdirectory_tree_by_tree_beside_the_system() {
        let trees = [PathBuf::from("/a"), PathBuf::from("/usr/share")];
        let read = beside_system(reads(&trees, &["x", "y"]));
        let read: Vec<&str> = read.iter().filter_map(|p| p.to_str()).collect();
        assert_eq!(read, ["/usr", "/etc", "/a/x", "/a/y"]);
        assert_eq!(
            beside_system(["/etc", "/o", "/o"].map(PathBuf::from)),
            ["/usr", "/etc", "/o"].map(PathBuf::from)
        );
    }

    #[test]
    fn deny_tcp_refuses_tcp_and_keeps_unix_sockets() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind before the ruleset");
        let port = listener.local_addr().expect("address").port();
        let socket =
            std::env::temp_dir().join(format!("athanor-unit-tcp-{}.sock", std::process::id()));
        let unix = std::os::unix::net::UnixListener::bind(&socket).expect("unix bind");
        let path = socket.clone();
        std::thread::spawn(move || {
            deny_tcp().expect("Landlock ABI 4 must be enforced, not skipped");
            assert_eq!(
                std::net::TcpStream::connect(("127.0.0.1", port))
                    .expect_err("connect is denied")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert!(
                std::net::TcpListener::bind("127.0.0.1:0").is_err(),
                "bind is denied"
            );
            assert!(
                std::os::unix::net::UnixStream::connect(&path).is_ok(),
                "Unix sockets stay open"
            );
        })
        .join()
        .expect("sandboxed thread");
        drop((listener, unix));
        std::fs::remove_file(socket).expect("cleanup");
    }

    #[test]
    fn deny_abstract_unix_sockets_refuses_outside_abstract_sockets_and_keeps_paths() {
        use std::os::linux::net::SocketAddrExt;
        use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};

        let name = format!("athanor-unit-abstract-{}", std::process::id());
        let address = SocketAddr::from_abstract_name(name.as_bytes()).expect("abstract name");
        let outside = UnixListener::bind_addr(&address).expect("abstract bind before the scope");
        assert!(
            UnixStream::connect_addr(&address).is_ok(),
            "the abstract socket answers before the scope"
        );
        let socket =
            std::env::temp_dir().join(format!("athanor-unit-abstract-{}.sock", std::process::id()));
        let unix = UnixListener::bind(&socket).expect("unix bind");
        let path = socket.clone();
        std::thread::spawn(move || {
            deny_abstract_unix_sockets().expect("Landlock ABI 6 must be enforced, not skipped");
            assert_eq!(
                UnixStream::connect_addr(&address)
                    .expect_err("an abstract socket from outside the domain is refused")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert!(UnixStream::connect(&path).is_ok(), "path sockets stay open");
        })
        .join()
        .expect("sandboxed thread");
        drop((outside, unix));
        std::fs::remove_file(socket).expect("cleanup");
    }

    #[test]
    fn reads_outside_the_grants_and_writes_outside_the_write_directory_are_denied() {
        let base =
            std::env::temp_dir().join(format!("athanor-unit-landlock-{}", std::process::id()));
        let (readable, writable, hidden) = (
            base.join("readable"),
            base.join("writable"),
            base.join("hidden"),
        );
        for dir in [&readable, &writable, &hidden] {
            std::fs::create_dir_all(dir).expect("mkdir");
            std::fs::write(dir.join("file"), b"x").expect("write");
        }
        // Landlock confines the calling thread and its children: the test binary stays free.
        std::thread::spawn(move || {
            let writable_dir = crate::dirs::owned_dir(&writable).expect("open");
            restrict(&[&readable], &[writable_dir])
                .expect("Landlock must be enforced, not skipped");
            assert!(std::fs::read(readable.join("file")).is_ok());
            assert_eq!(
                std::fs::write(readable.join("new"), b"x")
                    .expect_err("read-only")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert!(std::fs::write(writable.join("new"), b"x").is_ok());
            assert_eq!(
                std::fs::read(hidden.join("file"))
                    .expect_err("not granted")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
        })
        .join()
        .expect("sandboxed thread");
        std::fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn a_replace_grant_covers_the_files_beneath_and_makes_no_directory() {
        use std::os::unix::fs::OpenOptionsExt;

        let base = std::env::temp_dir().join(format!(
            "athanor-unit-landlock-replace-{}",
            std::process::id()
        ));
        let (replace, sibling, parent) =
            (base.join("replace"), base.join("sibling"), base.join("new"));
        for dir in [&replace, &sibling] {
            std::fs::create_dir_all(dir).expect("mkdir");
            std::fs::write(dir.join("file"), b"old").expect("write");
        }
        let existing = replace.join("existing");
        std::fs::create_dir(&existing).expect("a subdirectory before the grant");
        let denied = |result: std::io::Result<()>, what: &str| {
            assert_eq!(
                result.expect_err(what).kind(),
                std::io::ErrorKind::PermissionDenied,
                "{what}"
            );
        };
        std::thread::spawn(move || {
            let dir = crate::dirs::owned_dir(&replace).expect("open");
            restrict_writes_and_replace(&[], &[], &[dir])
                .expect("Landlock must be enforced, not skipped");
            // A temporary written and renamed over the file, as `write_atomically` does.
            let temporary = replace.join(".file.tmp");
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .open(&temporary)
                .and_then(|mut file| std::io::Write::write_all(&mut file, b"new"))
                .expect("a new file is created and written");
            std::fs::rename(&temporary, replace.join("file")).expect("renamed over the file");
            assert_eq!(std::fs::read(replace.join("file")).expect("read"), b"new");
            std::fs::write(replace.join("gone"), b"x").expect("created");
            std::fs::remove_file(replace.join("gone")).expect("a file is removed");
            // The grant is hierarchical: a subdirectory made before it is covered too.
            std::fs::write(existing.join("file"), b"x").expect("created in a subdirectory");
            std::fs::remove_file(existing.join("file")).expect("removed in a subdirectory");
            std::fs::hard_link(replace.join("file"), replace.join("hard"))
                .expect("a hard link within the directory");
            std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(nix::libc::O_TMPFILE)
                .mode(0o600)
                .open(&replace)
                .expect("an unnamed file");
            denied(std::fs::create_dir(replace.join("sub")), "no directory");
            denied(
                std::fs::create_dir(existing.join("sub")),
                "no directory in a subdirectory",
            );
            denied(
                std::os::unix::fs::symlink("/etc", replace.join("link")),
                "no link",
            );
            denied(
                std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(replace.join("file"))
                    .map(drop),
                "no truncation",
            );
            denied(
                std::fs::rename(sibling.join("file"), replace.join("moved")),
                "nothing renamed in from another directory",
            );
            denied(
                std::fs::write(sibling.join("new"), b"x"),
                "no write beside it",
            );
            denied(std::fs::write(parent, b"x"), "no write in its parent");
        })
        .join()
        .expect("sandboxed thread");
        std::fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn a_second_thread_fails_the_single_thread_check() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || wait.recv());
        assert!(ensure_single_threaded().is_err());
        release.send(()).expect("release");
        other.join().expect("join").expect("released");
    }

    #[test]
    fn restrict_writes_leaves_reads_open_and_grants_writes_by_kind() {
        let base = std::env::temp_dir().join(format!(
            "athanor-unit-landlock-writes-{}",
            std::process::id()
        ));
        let (writable, device, closed, missing) = (
            base.join("writable"),
            base.join("device"),
            base.join("closed"),
            base.join("missing"),
        );
        for dir in [&writable, &device, &closed] {
            std::fs::create_dir_all(dir).expect("mkdir");
            std::fs::write(dir.join("file"), b"x").expect("write");
        }
        std::thread::spawn(move || {
            let write = crate::dirs::existing(&[&writable, &missing], crate::dirs::owned_dir);
            assert_eq!(write.len(), 1, "a missing directory is skipped");
            let write_file = crate::dirs::existing(&[&device], crate::dirs::owned_node);
            restrict_writes(&write, &write_file).expect("Landlock must be enforced, not skipped");
            assert!(
                std::fs::read(closed.join("file")).is_ok(),
                "reads stay open"
            );
            assert_eq!(
                std::fs::write(closed.join("new"), b"x")
                    .expect_err("not granted")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert!(std::fs::write(writable.join("new"), b"x").is_ok());
            assert!(
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(device.join("file"))
                    .is_ok(),
                "an existing file under a file grant opens for writing"
            );
            assert_eq!(
                std::fs::write(device.join("new"), b"x")
                    .expect_err("a file grant creates nothing")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert_eq!(
                std::fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(device.join("file"))
                    .expect_err("a file grant truncates nothing")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            assert!(
                std::fs::write(writable.join("file"), b"y").is_ok(),
                "a write grant truncates"
            );
        })
        .join()
        .expect("sandboxed thread");
        std::fs::remove_dir_all(base).expect("cleanup");
    }
}
