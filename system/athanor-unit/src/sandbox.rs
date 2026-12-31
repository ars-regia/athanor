//! Landlock at start, as the greeter and the notifier do: first prove the process is
//! single-threaded, then restrict. A headless unit names the trees it reads and, by an open
//! descriptor, the directories it writes (`restrict`). A GTK program cannot name what it reads (icon themes,
//! fonts, the GL driver, glycin's loaders), so it restricts writes only (`restrict_writes`), by
//! descriptor as well. The descriptors come from `dirs`, which checks each one it opens.
//! Connecting to a bus socket is not a filesystem access Landlock mediates.
//! A program that has no business on the network also calls `deny_tcp` and
//! `deny_abstract_unix_sockets`, and one that decodes an untrusted file `deny_signals`.

use std::error::Error;
use std::os::fd::AsFd;
use std::path::Path;

use crate::dirs::{not_granted, Checked, CheckedNode};
use landlock::{
    Access, AccessFs, AccessNet, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset,
    RulesetAttr, RulesetCreatedAttr, Scope, ABI,
};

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

/// Read-only beneath each of `read` that is a directory, links followed, read-write beneath each
/// directory `write` holds open, nothing else: a file elsewhere is not truncated either (Landlock
/// ABI 3). A path of `read` that is missing gets no rule, nor does one that is something else, a
/// file the user put there for example, which a warning names (#2151). A write grant is a
/// `dirs::Checked` descriptor, not a path, so the directory granted is the one `dirs` checked,
/// whatever the path names now.
/// A kernel that cannot enforce the ruleset is an error, not a best effort.
pub fn restrict(read: &[&Path], write: &[Checked]) -> Result<(), Box<dyn Error>> {
    restrict_with_read_dirs(read, &[], write)
}

/// Whether `path` is a directory, links followed; a warning when it is something else. A rule for
/// a file would need rights of its own, and the user would choose the file those rights reach.
fn is_read_tree(path: &Path) -> bool {
    let tree = path.is_dir();
    if !tree && path.exists() {
        let error = not_granted(path, std::io::ErrorKind::NotADirectory.into());
        tracing::warn!(%error, "a read tree is skipped until the next start");
    }
    tree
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

/// `restrict`, and beneath each directory `read_dirs` holds open, reading files and listing
/// directories and nothing else: no file there is executed, nothing is made, renamed or removed.
/// A grant is a `dirs::Checked` descriptor, as for `write`, so the directory read is the one
/// `dirs` checked. For a tree the user writes that a daemon reads and never runs, such as the
/// preference store's root, which athanor-shelld reads for the import's record.
pub fn restrict_with_read_dirs(
    read: &[&Path],
    read_dirs: &[Checked],
    write: &[Checked],
) -> Result<(), Box<dyn Error>> {
    restrict_all(read, read_dirs, write, &[])
}

/// `restrict`, and reading and writing each of `nodes`, a device the program commands
/// (`/dev/rfkill`), and nothing else: it is not truncated or executed. A grant is a
/// `dirs::CheckedNode` (`dirs::owned_node`), as for `restrict_writes`, so a node that is missing
/// has none.
pub fn restrict_with_nodes(
    read: &[&Path],
    write: &[Checked],
    nodes: &[CheckedNode],
) -> Result<(), Box<dyn Error>> {
    restrict_all(read, &[], write, nodes)
}

fn restrict_all(
    read: &[&Path],
    read_dirs: &[Checked],
    write: &[Checked],
    nodes: &[CheckedNode],
) -> Result<(), Box<dyn Error>> {
    // ABI 1 leaves truncation by path open everywhere: `Truncate` needs ABI 3 (Linux 6.2), and an
    // older kernel fails the start. `Refer` (ABI 2) is not taken: it alone is denied when it is not
    // handled, and beneath `write` it would allow moves between the granted directories.
    let all = AccessFs::from_all(ABI::V1) | AccessFs::Truncate;
    let mut ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(all)?
        .create()?;
    for path in read.iter().filter(|path| is_read_tree(path)) {
        ruleset = ruleset.add_rule(PathBeneath::new(
            PathFd::new(path)?,
            AccessFs::from_read(ABI::V1),
        ))?;
    }
    for dir in read_dirs {
        ruleset = ruleset.add_rule(PathBeneath::new(
            dir.as_fd(),
            AccessFs::ReadFile | AccessFs::ReadDir,
        ))?;
    }
    for dir in write {
        ruleset = ruleset.add_rule(PathBeneath::new(dir.as_fd(), all))?;
    }
    for node in nodes {
        ruleset = ruleset.add_rule(PathBeneath::new(
            node.as_fd(),
            AccessFs::ReadFile | AccessFs::WriteFile,
        ))?;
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

/// Denies signalling a process outside the calling thread's Landlock domain, by its pid, its
/// pidfd or as the owner of a file, to the calling thread and every thread and process it starts
/// afterwards (Landlock ABI 6). Its own children are signalled as before, and it still receives
/// signals from outside. Landlock does not mediate the calls that set scheduling and resource
/// limits: a unit's `SystemCallFilter=` refuses them.
pub fn deny_signals() -> Result<(), Box<dyn Error>> {
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .scope(Scope::Signal)?
        .create()?
        .restrict_self()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn deny_signals_refuses_a_process_outside_and_keeps_the_children() {
        let sleeper = || std::process::Command::new("sleep").arg("60").spawn();
        let mut outside = sleeper().expect("started before the scope");
        let (mut outside, refused) = std::thread::spawn(move || {
            deny_signals().expect("Landlock ABI 6 must be enforced, not skipped");
            let mut inside = sleeper().expect("a process is still started");
            inside.kill().expect("a child is signalled");
            inside.wait().expect("reaped");
            let refused = outside.kill();
            (outside, refused)
        })
        .join()
        .expect("sandboxed thread");
        let still_runs = outside.try_wait().expect("asked");
        outside.kill().expect("signalled from outside the domain");
        outside.wait().expect("reaped");
        assert_eq!(
            refused.expect_err("a process outside is refused").kind(),
            std::io::ErrorKind::PermissionDenied
        );
        assert_eq!(still_runs, None, "the process outside still runs");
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
    fn a_file_is_truncated_only_beneath_the_write_directory() {
        use nix::unistd::truncate;

        let base =
            std::env::temp_dir().join(format!("athanor-unit-truncate-{}", std::process::id()));
        let (readable, writable, hidden) = (
            base.join("readable"),
            base.join("writable"),
            base.join("hidden"),
        );
        for dir in [&readable, &writable, &hidden] {
            std::fs::create_dir_all(dir).expect("mkdir");
            std::fs::write(dir.join("file"), b"kept").expect("write");
            std::fs::write(dir.join("open"), b"kept").expect("write");
        }
        let length = |dir: &Path, name: &str| {
            std::fs::metadata(dir.join(name))
                .expect("metadata is not mediated")
                .len()
        };
        std::thread::spawn(move || {
            let write = crate::dirs::owned_dir(&writable).expect("open");
            let read = crate::dirs::owned_dir(&readable).expect("open");
            let open = std::fs::OpenOptions::new()
                .write(true)
                .open(hidden.join("open"))
                .expect("opened before the ruleset");
            restrict_with_read_dirs(&[Path::new("/usr")], &[read], &[write])
                .expect("Landlock must be enforced, not skipped");
            for dir in [&readable, &hidden] {
                let result = truncate(&dir.join("file"), 0);
                assert_eq!(length(dir, "file"), 4, "{} is kept", dir.display());
                assert_eq!(result, Err(nix::Error::EACCES), "{}", dir.display());
            }
            truncate(&writable.join("file"), 0).expect("truncated by path");
            assert_eq!(length(&writable, "file"), 0);
            std::fs::write(writable.join("open"), b"y").expect("opened with O_TRUNC");
            assert_eq!(length(&writable, "open"), 1);
            open.set_len(0)
                .expect("a file opened before the ruleset keeps its rights");
            // Shared memory for the compositor: a new file of the write directory, or a memfd.
            let made = std::fs::File::create_new(writable.join("new")).expect("created");
            made.set_len(8).expect("a new file is sized");
            let flags = nix::sys::memfd::MFdFlags::MFD_CLOEXEC;
            let memory = nix::sys::memfd::memfd_create("test", flags).expect("memfd");
            std::fs::File::from(memory)
                .set_len(8)
                .expect("a memfd is sized");
        })
        .join()
        .expect("sandboxed thread");
        std::fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn a_node_is_read_and_written_and_nothing_beside_it_is() {
        use std::io::{Read, Write};

        let base = std::env::temp_dir().join(format!("athanor-unit-node-{}", std::process::id()));
        std::fs::create_dir_all(&base).expect("mkdir");
        let (node, beside) = (base.join("node"), base.join("beside"));
        for file in [&node, &beside] {
            std::fs::write(file, b"kept").expect("write");
        }
        std::thread::spawn(move || {
            let nodes = [&*node, &base.join("missing")];
            let nodes = crate::dirs::existing(&nodes, crate::dirs::owned_node);
            assert_eq!(nodes.len(), 1, "the missing one has no grant");
            restrict_with_nodes(&[], &[], &nodes).expect("Landlock must be enforced, not skipped");
            let open = |path: &Path| std::fs::File::options().read(true).write(true).open(path);
            let mut opened = open(&node).expect("opened for both");
            opened.write_all(b"made").expect("written");
            let mut rest = String::new();
            opened.read_to_string(&mut rest).expect("read");
            let denied = |error: std::io::Error| {
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            };
            denied(std::fs::write(&node, b"").expect_err("truncated"));
            denied(open(&beside).expect_err("beside it"));
            denied(std::fs::read(&beside).expect_err("beside it"));
            base
        })
        .join()
        .map(std::fs::remove_dir_all)
        .expect("sandboxed thread")
        .expect("cleanup");
    }

    /// #2151: a regular file, or a link to one, where a read tree goes gets no rule and a warning,
    /// and the ruleset still applies, with the directory beside it granted.
    #[test]
    fn a_file_in_a_read_tree_is_not_granted_and_does_not_stop_the_sandbox() {
        let base =
            std::env::temp_dir().join(format!("athanor-unit-landlock-file-{}", std::process::id()));
        for with_read_dirs in [false, true] {
            let (tree, file, link) = (base.join("tree"), base.join("file"), base.join("link"));
            std::fs::create_dir_all(&tree).expect("mkdir");
            std::fs::write(tree.join("file"), b"x").expect("write");
            std::fs::write(&file, b"x").expect("write");
            std::os::unix::fs::symlink(&file, &link).expect("symlink");
            // Opened before the ruleset, so the confined thread can still log to it.
            let log =
                std::sync::Arc::new(std::fs::File::create(base.join("log")).expect("the log"));
            std::thread::spawn(move || {
                let read = [tree.as_path(), file.as_path(), link.as_path()];
                tracing::subscriber::with_default(crate::journal::subscriber(log), || {
                    if with_read_dirs {
                        restrict_with_read_dirs(&read, &[], &[])
                    } else {
                        restrict(&read, &[])
                    }
                })
                .expect("a file does not stop the sandbox");
                assert!(std::fs::read(tree.join("file")).is_ok(), "the tree is read");
                for path in [&file, &link] {
                    assert_eq!(
                        std::fs::read(path).expect_err("not granted").kind(),
                        std::io::ErrorKind::PermissionDenied
                    );
                }
            })
            .join()
            .expect("sandboxed thread");
            let log = std::fs::read_to_string(base.join("log")).expect("the log");
            let named = |name: &str| {
                let kind = std::io::ErrorKind::NotADirectory;
                let refusal = not_granted(&base.join(name), kind.into()).to_string();
                log.lines()
                    .any(|line| line.starts_with("<4>") && line.contains(&refusal))
            };
            assert!(named("file") && named("link") && !named("tree"), "{log}");
            std::fs::remove_dir_all(&base).expect("cleanup");
        }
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
    fn a_read_dir_grant_reads_and_lists_and_runs_and_changes_nothing() {
        use std::os::unix::fs::PermissionsExt;

        let data = std::env::temp_dir().join(format!(
            "athanor-unit-landlock-read-dir-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&data).expect("mkdir");
        let program = data.join("true");
        std::fs::copy("/usr/bin/true", &program).expect("copy");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        // The control: outside Landlock the copy runs.
        assert!(std::process::Command::new(&program)
            .status()
            .expect("runs unconfined")
            .success());
        let path = data.clone();
        std::thread::spawn(move || {
            let read = crate::dirs::owned_dir(&path).expect("open");
            restrict_with_read_dirs(&[Path::new("/usr")], &[read], &[])
                .expect("Landlock must be enforced, not skipped");
            assert!(std::fs::read(path.join("true")).is_ok(), "read");
            assert!(std::fs::read_dir(&path).is_ok(), "listed");
            assert_eq!(
                std::process::Command::new(path.join("true"))
                    .status()
                    .expect_err("not executed")
                    .kind(),
                std::io::ErrorKind::PermissionDenied
            );
            for (what, done) in [
                ("mkdir", std::fs::create_dir(path.join("made"))),
                (
                    "rename",
                    std::fs::rename(path.join("true"), path.join("renamed")),
                ),
                ("remove", std::fs::remove_file(path.join("true"))),
            ] {
                let error = done.expect_err(what);
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied, "{what}");
            }
            assert!(std::process::Command::new("/usr/bin/true")
                .status()
                .expect("a read grant still runs")
                .success());
        })
        .join()
        .expect("sandboxed thread");
        std::fs::remove_dir_all(data).expect("cleanup");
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
