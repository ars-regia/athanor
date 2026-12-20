//! athanor-shelld (doc_bar.md BR1): the session's notifications server and StatusNotifier
//! watcher, and the private interface the bar reads them through. Every module but the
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
/// `app_icon` and `image-path`: an icon name or a local file, never a remote URL.
pub mod icon;
/// Who sent a notification: the unit systemd names for the sender (NC4).
pub mod identity;
/// The `image-data` hint: validated against its length, then scaled down.
pub mod image;
/// `org.freedesktop.Notifications` and the bar's `os.athanor.Notifications1`.
pub mod notifications;
/// The rules and settings of notifications, their files and the decision they make (NC5).
pub mod rules;
/// LN9's seed of the preference store's `keyboard.toml` from systemd-localed.
pub mod seed;
/// The admission of callers of `os.athanor.Notifications1`: the bar's unit only.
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
use std::path::Path;

/// Landlock (BR1, doc_notification_center.md NC3): reads beneath `/usr` and `/etc`, and beneath
/// the preference store's root, `keyboard_dir`'s parent, where LN9's seed reads the import's
/// record (maintainer decision, 2026-12-20); every access beneath `state_dir`, beneath
/// `config_dir` and beneath `keyboard_dir`, the store's keyboard directory that the seed writes
/// ([`seed`]; ADR-0150 point 2, so never the other families' files), each held as
/// `athanor_unit::dirs::owned_dir` checked it (#1052), nothing else. No `/proc`: a caller's unit comes from the bus and systemd
/// ([`sender`]). The caller has proved the process single-threaded
/// (`athanor_unit::sandbox::ensure_single_threaded`).
///
/// The ruleset handles the filesystem rights of Landlock ABI 1 and requires the kernel to
/// enforce them; rights of later ABIs, such as `truncate(2)` by path (ABI 3), are not
/// handled, and sockets are left to the unit's `RestrictAddressFamilies=`. A read path that
/// does not exist is skipped.
///
/// # Errors
///
/// When a directory is not one owned by this user or by root, is reached through a link that
/// `athanor_unit::dirs::owned_dir` refuses, or cannot be opened; when `keyboard_dir` has no
/// parent; or when the kernel cannot create or enforce the ruleset. Every directory is checked
/// before the ruleset is built, so a refusal confines nothing.
pub fn confine(
    state_dir: &Path,
    config_dir: &Path,
    keyboard_dir: &Path,
) -> Result<(), Box<dyn Error>> {
    let store = keyboard_dir
        .parent()
        .ok_or("the keyboard's directory has no parent: no store to read")?;
    athanor_unit::sandbox::restrict(
        &[Path::new("/usr"), Path::new("/etc"), store],
        &[
            athanor_unit::dirs::owned_dir(state_dir)?,
            athanor_unit::dirs::owned_dir(config_dir)?,
            athanor_unit::dirs::owned_dir(keyboard_dir)?,
        ],
    )
}
