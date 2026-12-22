//! athanor-shelld (doc_bar.md BR1): the session's notifications server and StatusNotifier
//! watcher, and the private interface the bar and Settings reach them through. Every module but the
//! D-Bus layer is plain Rust, tested without a bus. The bar does not link this crate: it
//! decodes [`wire::WireNotification`] as a plain tuple of its own, and a test on each side
//! pins the field order. `athanor-fuzz-entries` links it for the decoders of `Notify`'s
//! arguments.

/// What makes do not disturb evaluated again: its alarm, resume and a new time zone (NC6).
pub mod clock;
/// Do not disturb: the manual switch, the schedule and the triggers, kept in the state
/// directory (NC6).
pub mod dnd;
/// A descriptor the runtime waits on, registered with its reactor.
mod fd;
/// The hints of `Notify` the daemon reads, decoded without storing the rest.
pub mod hints;
/// The notification history, on disk (NC3), with no D-Bus and no clock.
pub mod history;
/// `app_icon` and `image-path`: an icon name or a local file, never a remote URL.
pub mod icon;
/// Who sent a notification: the unit systemd names for the sender (NC4).
pub mod identity;
/// The `image-data` hint: validated against its length, then scaled down.
pub mod image;
/// `org.freedesktop.Notifications` and the private `os.athanor.Notifications1`.
pub mod notifications;
/// The rules and settings of notifications, their files and the decision they make (NC5).
pub mod rules;
/// LN9's seed of the preference store's `keyboard.toml` from systemd-localed.
pub mod seed;
/// The admission of callers of `os.athanor.Notifications1`: the bar's unit and Settings'.
pub mod sender;
/// Builds the connections, serves the objects and requests the names.
pub mod server;
/// The notifications held in memory, with no D-Bus and no clock.
pub mod store;
/// `org.kde.StatusNotifierWatcher`.
pub mod watcher;
/// The notification as `os.athanor.Notifications1` sends it to the bar.
pub mod wire;

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};

use athanor_sulphur_client::keyboard;
use athanor_sulphur_client::store::Store;
use athanor_unit::dirs::{self, Checked};

/// The two directories LN9's seed is granted ([`seed`]; maintainer decision, 2026-12-20): the
/// preference store's root, read for the import's record, and its keyboard directory, written
/// (ADR-0150 point 2, so never the other families' files). The root is held as
/// `athanor_unit::dirs::owned_dir` checked it, the keyboard's directory as
/// `athanor_unit::dirs::own_dir` checked it.
pub struct SeedDirs {
    /// The store's root, a dotfiles link resolved.
    root: PathBuf,
    /// The root, read.
    read: Checked,
    /// The keyboard's directory, written.
    write: Checked,
}

impl SeedDirs {
    /// The store's root, which the seed follows ([`seed::run`]).
    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// The seed's directories of `store`: its root, made if absent and resolved as the store's other
/// confined writers resolve it (a dotfiles tree may link it), and `keyboard/` beneath it, made if
/// absent. The keyboard's directory must be a directory of this user's alone, never root's and
/// never a link, as `athanor_unit::dirs::own_dir` checks it.
///
/// # Errors
///
/// When the root cannot be made or resolved (a dangling link, a read-only home), `keyboard/`
/// cannot be made, is not a directory, is a link, or is root's or another user's. The daemon
/// then runs without the seed (`main`): the seed is optional, notifications and the tray are
/// not.
pub fn seed_dirs(store: &Store) -> Result<SeedDirs, Box<dyn Error>> {
    let root = store.dir_for_confinement()?;
    let keyboard = root.join(keyboard::DIR);
    match std::fs::create_dir(&keyboard) {
        Ok(()) => {}
        // A link or a file at the name is refused below.
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }
    Ok(SeedDirs {
        read: dirs::owned_dir(&root)?,
        write: dirs::own_dir(&keyboard)?,
        root,
    })
}

/// Landlock (BR1, doc_notification_center.md NC3): reads beneath `/usr` and `/etc`; every
/// access beneath `state_dir` and beneath `config_dir`, each held as
/// `athanor_unit::dirs::owned_dir` checked it (#1052); with `seed`, reading files and listing
/// directories, and nothing else, beneath the preference store's root, and every access beneath
/// its keyboard directory ([`SeedDirs`]); nothing else. No `/proc`: a caller's unit comes from
/// the bus and systemd ([`sender`]). The caller has proved the process single-threaded
/// (`athanor_unit::sandbox::ensure_single_threaded`).
///
/// The ruleset handles the filesystem rights of Landlock ABI 1 and requires the kernel to
/// enforce them; rights of later ABIs, such as `truncate(2)` by path (ABI 3), are not
/// handled, and sockets are left to the unit's `RestrictAddressFamilies=`. A read path that
/// does not exist is skipped.
///
/// # Errors
///
/// When `state_dir` or `config_dir` is not a directory owned by this user or by root, is reached
/// through a link that `athanor_unit::dirs::owned_dir` refuses, or cannot be opened; or when the
/// kernel cannot create or enforce the ruleset. Both directories are checked before the ruleset
/// is built, so a refusal confines nothing.
pub fn confine(
    state_dir: &Path,
    config_dir: &Path,
    seed: Option<SeedDirs>,
) -> Result<(), Box<dyn Error>> {
    let mut write = vec![dirs::owned_dir(state_dir)?, dirs::owned_dir(config_dir)?];
    let mut read_dirs = Vec::new();
    if let Some(seed) = seed {
        read_dirs.push(seed.read);
        write.push(seed.write);
    }
    athanor_unit::sandbox::restrict_with_read_dirs(
        &[Path::new("/usr"), Path::new("/etc")],
        &read_dirs,
        &write,
    )
}
