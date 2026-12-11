use athanor_unit::dirs;
pub use athanor_unit::sandbox::ensure_single_threaded;
use std::env;
use std::io;
use std::path::{Path, PathBuf};

/// Stops the kernel from writing this process's memory to disk if it dies.
///
/// `panic = "abort"` is set on dev and release: any panic, allocation failure or
/// assertion inside a dependency ends this process with SIGABRT, and systemd-coredump
/// would then write its heap -- the password the user has just typed included -- under
/// /var/lib/systemd/coredump, on the persistent filesystem, outside this sandbox.
/// Landlock does not constrain what the kernel writes on the process's behalf, so the
/// dump has to be refused at the source: `PR_SET_DUMPABLE` to 0 stops the kernel from
/// dumping the process at all, and `RLIMIT_CORE` at 0 covers the ptrace-based paths
/// that ignore it. Both are inherited by nothing this process starts, because it starts
/// nothing.
///
/// Like the Landlock policy this is a hard requirement: a greeter that can dump core is
/// a greeter that can leak a password, so a failure here is fatal rather than logged.
pub fn forbid_core_dumps() -> Result<(), Box<dyn std::error::Error>> {
    nix::sys::prctl::set_dumpable(false)?;
    nix::sys::resource::setrlimit(nix::sys::resource::Resource::RLIMIT_CORE, 0, 0)?;
    Ok(())
}

/// Confines the process's writes with Landlock.
///
/// The greeter runs inside the sandbox athanor-greeter-client builds, where $HOME and
/// the runtime directory are private tmpfs mounts. This ruleset restates in-process what
/// the greeter needs to write, so that the confinement survives a wrapper that lost a
/// line: /tmp and the runtime directory. No device node is granted: Sal draws with
/// `vello_cpu` into `wl_shm` buffers and opens no GPU. It writes no configuration and no
/// state. Reads are left alone: fonts, icons and catalogs come from /usr.
///
/// Each grant is a descriptor `athanor_unit::dirs` opened inside the sandbox without following
/// a link and checked there (#1059): /tmp and the runtime directory, the tmpfs mounts bwrap
/// made, owned by this user (`dirs::owned_dir`). No descriptor crosses bwrap: one opened
/// outside would reach the host's tree through `..`.
///
/// The ruleset is a hard requirement: a kernel without Landlock, or one that cannot
/// enforce every requested right, is an error rather than a best-effort no-op, and so is a
/// grant that fails its check, so the caller can refuse to run unconfined. Call it before any
/// other thread exists (see [`ensure_single_threaded`]).
pub fn apply_landlock_sandbox() -> Result<(), Box<dyn std::error::Error>> {
    let write = opened(&writable_paths(), dirs::owned_dir)?;
    athanor_unit::sandbox::restrict_writes(&write, &[])
}

/// Each of `paths` opened and checked by `open` (`dirs::owned_dir`). A
/// missing one is skipped, as Landlock has nothing to hold on to; one that fails its check is
/// an error naming the path, unlike `dirs::existing`, which leaves it out with a warning: the
/// greeter confines itself before logging exists, so a warning would be lost.
fn opened<T>(paths: &[PathBuf], open: fn(&Path) -> io::Result<T>) -> io::Result<Vec<T>> {
    paths
        .iter()
        .filter_map(|path| match open(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => Some(Err(dirs::not_granted(path, error))),
            Ok(fd) => Some(Ok(fd)),
        })
        .collect()
}

/// The directories the greeter writes to.
fn writable_paths() -> Vec<PathBuf> {
    let mut paths = vec![PathBuf::from("/tmp")];
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        paths.push(PathBuf::from(dir));
    }
    paths.retain(|path| Path::new(path).is_absolute());
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_unit::sandbox::restrict_writes;

    #[test]
    fn writable_set_is_tmp_and_the_runtime_directory() {
        // Environment variables are process-wide; keep the test to a single thread of use.
        env::set_var("HOME", "/var/home/tester");
        env::set_var("XDG_CONFIG_HOME", "/var/home/tester/.config");
        env::set_var("XDG_RUNTIME_DIR", "/run/user/1000");
        assert_eq!(
            writable_paths(),
            vec![PathBuf::from("/tmp"), PathBuf::from("/run/user/1000")]
        );
    }

    /// Two sibling directories made for one test: `allowed` is granted, `denied` is not
    /// and can never be beneath `allowed`, wherever the temporary directory lives.
    fn probe_dirs(test: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = env::temp_dir().join(format!("athanor-landlock-{}-{test}", std::process::id()));
        let (allowed, denied) = (base.join("allowed"), base.join("denied"));
        std::fs::create_dir_all(&allowed).expect("create allowed dir");
        std::fs::create_dir_all(&denied).expect("create denied dir");
        (base, allowed, denied)
    }

    fn assert_denied(path: &Path) {
        let err = std::fs::write(path, b"x").expect_err("write outside the set must fail");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn sandbox_is_enforced_on_writes_outside_the_allowed_set() {
        let (base, allowed, denied) = probe_dirs("enforced");
        // Landlock confines the calling thread and its future children only, so the
        // restriction stays inside this thread and the rest of the test binary is free.
        std::thread::spawn(move || {
            let write = opened(std::slice::from_ref(&allowed), dirs::owned_dir).expect("checked");
            restrict_writes(&write, &[]).expect("Landlock must be enforced, not skipped");
            assert_denied(&denied.join("probe"));
            std::fs::write(allowed.join("probe"), b"x")
                .expect("write in the allowed set must succeed");
        })
        .join()
        .expect("sandbox test thread");
        std::fs::remove_dir_all(base).expect("cleanup outside the sandboxed thread");
    }

    #[test]
    fn threads_created_after_the_sandbox_inherit_it() {
        let (base, allowed, denied) = probe_dirs("inherit");
        std::thread::spawn(move || {
            let write = opened(&[allowed], dirs::owned_dir).expect("checked");
            restrict_writes(&write, &[]).expect("Landlock must be enforced, not skipped");
            std::thread::spawn(move || assert_denied(&denied.join("probe")))
                .join()
                .expect("child thread");
        })
        .join()
        .expect("sandbox test thread");
        std::fs::remove_dir_all(base).expect("cleanup outside the sandboxed thread");
    }

    #[test]
    fn no_device_node_opens_for_writing() {
        // The greeter's ruleset passes no WriteFile grant (`apply_landlock_sandbox`): a device
        // node, here /dev/null, does not open read-write, as /dev/dri's nodes would not.
        let (base, allowed, _) = probe_dirs("devices");
        std::thread::spawn(move || {
            let write = opened(&[allowed], dirs::owned_dir).expect("checked");
            restrict_writes(&write, &[]).expect("Landlock must be enforced, not skipped");
            let err = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/null")
                .expect_err("a device node must not open for writing");
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        })
        .join()
        .expect("sandbox test thread");
        std::fs::remove_dir_all(base).expect("cleanup outside the sandboxed thread");
    }

    #[test]
    fn a_link_at_a_granted_directory_stops_the_greeter() {
        let (base, allowed, _) = probe_dirs("link");
        let link = base.join("runtime");
        std::os::unix::fs::symlink(&allowed, &link).expect("symlink");
        let error = opened(&[link], dirs::owned_dir).expect_err("a link to a directory");
        // O_DIRECTORY with O_NOFOLLOW makes the kernel answer ENOTDIR for a link: an error,
        // not the NotFound that is skipped.
        assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory, "{error}");
        assert!(
            error.to_string().contains("runtime is not granted"),
            "{error}"
        );
        std::fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn a_missing_directory_is_skipped() {
        let (base, allowed, _) = probe_dirs("missing");
        let found = opened(&[base.join("absent"), allowed], dirs::owned_dir)
            .expect("a missing directory is skipped, not refused");
        assert_eq!(found.len(), 1);
        std::fs::remove_dir_all(base).expect("cleanup");
    }

    #[test]
    fn core_dumps_are_refused_by_the_kernel_and_by_the_limit() {
        // This makes the whole test binary non-dumpable, which is harmless: nothing
        // here inspects a core file, and /proc/self stays readable for what the other
        // tests read from it.
        forbid_core_dumps().expect("the greeter must be able to refuse core dumps");
        assert!(
            !nix::sys::prctl::get_dumpable().expect("PR_GET_DUMPABLE"),
            "the kernel must refuse to dump this process"
        );
        assert_eq!(
            nix::sys::resource::getrlimit(nix::sys::resource::Resource::RLIMIT_CORE)
                .expect("getrlimit(RLIMIT_CORE)"),
            (0, 0),
            "no core file may be written, by any path"
        );
    }

    #[test]
    fn a_second_thread_fails_the_single_thread_check() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || wait.recv());
        assert!(
            ensure_single_threaded().is_err(),
            "a live second thread must be detected"
        );
        release.send(()).expect("release the second thread");
        other.join().expect("second thread").expect("released");
    }
}
