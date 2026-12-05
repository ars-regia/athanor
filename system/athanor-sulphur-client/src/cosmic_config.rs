//! COSMIC's configuration on disk, read without libcosmic. cosmic-config resolves every
//! key on its own, the user's file first, then the system directories; so do we.

use std::env;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The largest key read: cosmic-config's records are a few kilobytes at most.
const LIMIT: u64 = 64 * 1024;

/// `<dir>/cosmic` for every directory in `XDG_DATA_DIRS`: the defaults the packages ship.
pub(crate) fn system_dirs() -> Vec<PathBuf> {
    let data = env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|dirs| !dirs.is_empty());
    let data = data.as_deref().unwrap_or("/usr/local/share:/usr/share");
    data.split(':')
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("cosmic"))
        .collect()
}

/// `$XDG_CONFIG_HOME/cosmic`, the only directory whose keys change while a session runs.
pub(crate) fn user_dir() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|dir| dir.join("cosmic"))
}

/// The directory of a component's keys under a `cosmic` directory.
pub(crate) fn component(dir: &std::path::Path, component: &str) -> PathBuf {
    versioned(dir, component, 1)
}

/// The directory of a component whose keys are at `version`: COSMIC versions each
/// component on its own (the built themes are `v2`, spike VL-S1).
pub(crate) fn versioned(dir: &std::path::Path, component: &str, version: u32) -> PathBuf {
    dir.join(component).join(format!("v{version}"))
}

/// The first copy of a key, highest directory first; `None` where no directory has one. A
/// copy that cannot be read, is not a regular file, is larger than `LIMIT` or is not UTF-8
/// is an error, not an absence, and so is a directory on the way that cannot be searched: the
/// search stops there rather than read a lower copy that the higher one may override.
pub(crate) fn key(
    dirs: &[PathBuf],
    component_name: &str,
    name: &str,
) -> io::Result<Option<String>> {
    key_at(dirs, component_name, 1, name)
}

/// `key` of a component whose keys are at `version`.
pub(crate) fn key_at(
    dirs: &[PathBuf],
    component_name: &str,
    version: u32,
    name: &str,
) -> io::Result<Option<String>> {
    for dir in dirs {
        let path = versioned(dir, component_name, version).join(name);
        match read(&path) {
            Ok(text) => return Ok(Some(text)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(io::Error::new(
                    err.kind(),
                    format!("{}: {err}", path.display()),
                ))
            }
        }
    }
    Ok(None)
}

/// cosmic-comp's component and its key of the touchpad's override (doc_osd.md OD2, M23).
const COMPOSITOR: &str = "com.system76.CosmicComp";
const TOUCHPAD_OVERRIDE: &str = "input_touchpad_override";
/// cosmic-comp's `TouchpadOverride` values as cosmic-config writes them: `ForceDisable` while
/// the touchpad is off, read from cosmic-comp's strings, so inferred (spike O8); `None`, as
/// cosmic-osd writes, while it is not overridden.
const FORCE_DISABLE: &str = "ForceDisable";
const NOT_OVERRIDDEN: &str = "None";

/// The touchpad key in cosmic-comp's session (doc_osd.md OD2, M23): reads cosmic-comp's
/// `input_touchpad_override`, the user's copy first, then each `cosmic` directory of
/// `XDG_DATA_DIRS`, writes the opposite value to the user's copy, as `cosmic-osd touchpad`
/// does, and returns whether the touchpad is now on. A missing key is not overridden.
pub fn toggle_touchpad_override() -> io::Result<bool> {
    let user = user_dir().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "neither XDG_CONFIG_HOME nor HOME is set",
        )
    })?;
    toggle_in(&user, &system_dirs())
}

/// [`toggle_touchpad_override`] with the user's and the system's `cosmic` directories.
fn toggle_in(user: &Path, system: &[PathBuf]) -> io::Result<bool> {
    let dirs: Vec<PathBuf> = std::iter::once(user.to_owned())
        .chain(system.iter().cloned())
        .collect();
    let off = key(&dirs, COMPOSITOR, TOUCHPAD_OVERRIDE)?
        .is_some_and(|value| value.trim() == FORCE_DISABLE);
    let dir = component(user, COMPOSITOR);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(TOUCHPAD_OVERRIDE);
    // A rename over a link would replace it with a file: a link the user made, such as a
    // dotfile manager's, is left as it is and the key does nothing.
    if std::fs::symlink_metadata(&path).is_ok_and(|found| found.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: a symbolic link; left as it is", path.display()),
        ));
    }
    let value = if off { NOT_OVERRIDDEN } else { FORCE_DISABLE };
    athanor_layout::atomic::write_atomically(&path, value)?;
    Ok(off)
}

/// Opened without blocking, so that a FIFO or a device never hangs the client.
fn read(path: &Path) -> io::Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOCTTY)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    if text.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("larger than {LIMIT} bytes"),
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The touchpad key in cosmic-comp's session turns a missing override into the off value
    /// and back, and reads the user's copy before the system's (doc_osd.md acceptance item 20).
    #[test]
    fn the_touchpad_override_toggles_from_the_users_copy_first() {
        let root =
            std::env::temp_dir().join(format!("athanor-touchpad-override-{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let (user, system) = (root.join("config/cosmic"), root.join("data/cosmic"));
        let user_key = component(&user, COMPOSITOR).join(TOUCHPAD_OVERRIDE);
        let read = |path: &Path| std::fs::read_to_string(path).expect("the user's copy");
        let system_dirs = [system.clone()];
        assert!(!toggle_in(&user, &system_dirs).expect("toggle"), "a missing key: off");
        assert_eq!(read(&user_key), FORCE_DISABLE);
        assert!(toggle_in(&user, &system_dirs).expect("toggle"), "and on again");
        assert_eq!(read(&user_key), NOT_OVERRIDDEN);
        // The system's copy says off; the user's, read first, says not overridden.
        let system_key = component(&system, COMPOSITOR).join(TOUCHPAD_OVERRIDE);
        std::fs::create_dir_all(system_key.parent().expect("parent")).expect("system");
        std::fs::write(&system_key, FORCE_DISABLE).expect("system key");
        assert!(!toggle_in(&user, &system_dirs).expect("toggle"), "the user's copy wins");
        std::fs::remove_file(&user_key).expect("remove the user's copy");
        assert!(toggle_in(&user, &system_dirs).expect("toggle"), "the system's copy, off");
        assert_eq!(read(&user_key), NOT_OVERRIDDEN);
        // A user's copy that is a link is neither followed for the write nor replaced.
        let target = root.join("dotfiles-override");
        std::fs::write(&target, NOT_OVERRIDDEN).expect("target");
        std::fs::remove_file(&user_key).expect("remove the user's copy");
        std::os::unix::fs::symlink(&target, &user_key).expect("link");
        assert!(toggle_in(&user, &system_dirs).is_err(), "a link is refused");
        let kept = std::fs::symlink_metadata(&user_key).expect("link");
        assert!(kept.file_type().is_symlink(), "the link is kept");
        assert_eq!(read(&target), NOT_OVERRIDDEN);
        std::fs::remove_dir_all(&root).ok();
    }

    /// Only a missing copy lets a lower directory answer; any other failure is the caller's.
    #[test]
    fn only_a_missing_copy_is_absent() {
        let root = std::env::temp_dir().join(format!("athanor-cosmic-key-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        let at = |dir: &Path| component(dir, "c").join("k");
        std::fs::create_dir_all(at(&system).parent().expect("parent")).expect("system");
        std::fs::write(at(&system), "system").expect("system key");
        let dirs = [user.clone(), system];
        assert_eq!(
            key(&dirs, "c", "k").expect("system copy").as_deref(),
            Some("system")
        );
        assert_eq!(key(&dirs, "c", "none").expect("no copy"), None);
        std::fs::create_dir_all(at(&user)).expect("a directory where the key is");
        assert!(key(&dirs, "c", "k").is_err(), "a directory");
        std::fs::remove_dir(at(&user)).expect("remove");
        let made = std::process::Command::new("mkfifo")
            .arg(at(&user))
            .status()
            .expect("mkfifo");
        assert!(made.success(), "mkfifo");
        assert!(
            key(&dirs, "c", "k").is_err(),
            "a FIFO, refused without blocking"
        );
        std::fs::remove_file(at(&user)).expect("remove");
        std::fs::write(at(&user), vec![b' '; LIMIT as usize + 1]).expect("large");
        assert!(key(&dirs, "c", "k").is_err(), "too large");
        std::fs::write(at(&user), [0xff, 0xfe]).expect("not UTF-8");
        assert!(key(&dirs, "c", "k").is_err(), "not UTF-8");
        std::fs::write(at(&user), "user").expect("user key");
        assert_eq!(
            key(&dirs, "c", "k").expect("user copy").as_deref(),
            Some("user")
        );
        std::fs::remove_dir_all(&root).expect("cleanup");
    }
}
