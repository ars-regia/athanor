//! A test run in a mount namespace of its own, which touches nothing of the machine, and the
//! mounts it makes there. `athanor-idle`'s tests use it too.

use std::env;
use std::path::Path;
use std::process::Command;

/// Set in the run of a test that has the namespaces.
const ALONE: &str = "ATHANOR_TEST_ALONE";

/// True in the run of the test `name` that has the namespaces; otherwise starts that run and
/// requires that it passed.
pub fn alone(name: &str) -> bool {
    if env::var_os(ALONE).is_some() {
        return true;
    }
    let out = Command::new("unshare")
        .args(["--user", "--map-root-user", "--mount"])
        .arg(env::current_exe().expect("exe"))
        .args([name, "--exact", "--nocapture", "--test-threads=1"])
        .env(ALONE, "1")
        .output()
        .expect("unshare on PATH");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{name}: {stdout}{stderr}"
    );
    false
}

/// Mounts another file system, new and empty, at `dir`.
pub fn mount(dir: &Path) {
    let done = Command::new("mount")
        .args(["-t", "tmpfs", "other"])
        .arg(dir)
        .status();
    assert!(done.expect("mount on PATH").success(), "{dir:?}");
}

/// Takes away what is mounted at `dir`.
pub fn unmount(dir: &Path) {
    let done = Command::new("umount").args(["-i", "-l"]).arg(dir).status();
    assert!(done.expect("umount on PATH").success(), "{dir:?}");
}
