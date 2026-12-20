//! LN9's seed of `keyboard.toml` from systemd-localed (`doc_languages.md` LN9; ADR-0150 point 6).
//!
//! The seed waits for the import's record. It watches the store's directory, or while that is
//! absent its nearest existing ancestor, moving down as each level appears, and reads the
//! record after each change, so a record written between the watch and the read is not missed.
//! Once the record lists the keyboard as `absent` or `refused`, it reads the system's keyboard
//! from localed and creates `keyboard.toml` through `athanor_sulphur_client::keyboard::seed`,
//! which checks the file's absence under the store's lock. Once the record lists another
//! outcome, or the file is made or found, it stops. With no record it follows until the daemon
//! stops: the import failed, and the next session imports.
//!
//! ADR-0150 point 5 names a `gio::FileMonitor` for the follow; the daemon runs no GLib loop, so
//! the watch is inotify on the runtime's reactor, as the rules' is ([`crate::rules::Watch`]).

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};

use athanor_sulphur_client::keyboard::{self, System};
use athanor_sulphur_client::{import, store::Store};
use nix::errno::Errno;
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};
use zbus::proxy::CacheProperties;

use crate::fd::{self, Owned};
use crate::sender;

/// The keyboard's family in the import's record.
const FAMILY: &str = "keyboard";

/// localed's name, which is also its interface's.
const LOCALE1: &str = "org.freedesktop.locale1";

/// What a watched directory reports: a level or the record made, moved in or written, and the
/// directory itself removed or moved away. Removing it also sends `IN_IGNORED`.
const FLAGS: AddWatchFlags = AddWatchFlags::IN_CREATE
    .union(AddWatchFlags::IN_MOVED_TO)
    .union(AddWatchFlags::IN_CLOSE_WRITE)
    .union(AddWatchFlags::IN_DELETE_SELF)
    .union(AddWatchFlags::IN_MOVE_SELF)
    .union(AddWatchFlags::IN_ONLYDIR);

/// The events after which the watched directory is watched again, or its ancestor.
const GONE: AddWatchFlags = AddWatchFlags::IN_IGNORED
    .union(AddWatchFlags::IN_DELETE_SELF)
    .union(AddWatchFlags::IN_MOVE_SELF);

/// How the seed ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Seeded {
    /// It wrote `keyboard.toml`.
    Written,
    /// A `keyboard.toml` was there, and is kept.
    Kept,
    /// The record lists the keyboard as imported or kept: there is nothing to seed.
    Imported,
    /// localed was not read, or names no layout: nothing is written.
    NoSystem,
}

/// The seed into `keyboard_dir`, the keyboard's directory of the store, reading localed on the
/// system bus at `system_address`, or the system's own; its end logged.
pub async fn run(keyboard_dir: PathBuf, system_address: Option<String>) {
    match follow(&keyboard_dir, || localed(system_address)).await {
        Ok(Seeded::Written) => tracing::info!("keyboard.toml seeded from localed (LN9)"),
        Ok(Seeded::Kept) => tracing::info!("keyboard.toml was there and is kept: nothing seeded"),
        Ok(Seeded::Imported) => {
            tracing::debug!("the import wrote or kept keyboard.toml: nothing seeded")
        }
        // Logged where it was decided.
        Ok(Seeded::NoSystem) => {}
        Err(err) => {
            tracing::warn!(error = %err, "the keyboard seed stopped: keyboard.toml is not seeded in this session")
        }
    }
}

/// Waits for the record of the store that holds `keyboard_dir`, then seeds `keyboard.toml` in
/// it from `system` when the record lists the keyboard as `absent` or `refused` (module docs).
/// `system` is asked at most once, and only then.
///
/// # Errors
///
/// When inotify cannot be set up or read, a directory cannot be watched, or the seed's write
/// fails.
pub async fn follow<F, Fut>(keyboard_dir: &Path, system: F) -> io::Result<Seeded>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Option<System>>,
{
    let store_dir = keyboard_dir
        .parent()
        .ok_or_else(|| io::Error::other("the keyboard's directory has no parent"))?;
    let record = Store::at(store_dir.to_owned());
    let inotify = fd::register(Inotify::init(
        InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC,
    )?)?;
    let mut watched: Option<(WatchDescriptor, PathBuf)> = None;
    let mut warned = false;
    loop {
        let nearest = nearest(store_dir);
        if watched.as_ref().map(|(_, at)| at.as_path()) != Some(nearest) {
            if let Some((old, _)) = watched.take() {
                forget(&inotify, old);
            }
            match inotify.get_ref().get().add_watch(nearest, FLAGS) {
                Ok(wd) => watched = Some((wd, nearest.to_owned())),
                // Removed between the look and the watch: look again.
                Err(Errno::ENOENT | Errno::ENOTDIR) => {}
                Err(err) => return Err(err.into()),
            }
            // A level made before the watch was set is found by looking again.
            continue;
        }
        if nearest == store_dir {
            match import::recorded(&record, FAMILY) {
                Ok(Some("absent" | "refused")) => return create(keyboard_dir, system).await,
                Ok(Some(_)) => return Ok(Seeded::Imported),
                Ok(None) => {}
                Err(err) if !warned => {
                    warned = true;
                    tracing::warn!(error = %err, "the import's record cannot be read: no keyboard seed until it can");
                }
                Err(_) => {}
            }
        }
        let mut ready = inotify.readable().await?;
        let events = match inotify.get_ref().get().read_events() {
            Ok(events) => events,
            Err(Errno::EAGAIN) => {
                ready.clear_ready();
                continue;
            }
            Err(err) => return Err(err.into()),
        };
        drop(ready);
        // Only the current watch's end counts: ending an old one sends its own `IN_IGNORED`.
        let current = watched.as_ref().map(|(wd, _)| *wd);
        let gone = |event: &nix::sys::inotify::InotifyEvent| {
            Some(event.wd) == current && event.mask.intersects(GONE)
        };
        if events.iter().any(gone) {
            if let Some((old, _)) = watched.take() {
                forget(&inotify, old);
            }
        }
    }
}

/// The nearest of `dir` and its ancestors that is a directory; `/` at worst.
fn nearest(dir: &Path) -> &Path {
    dir.ancestors()
        .find(|level| level.is_dir())
        .unwrap_or(Path::new("/"))
}

/// Ends a watch. One whose directory is gone has ended already, and the kernel says so with
/// `EINVAL`: that is the expected end, logged at debug level.
fn forget(inotify: &tokio::io::unix::AsyncFd<Owned<Inotify>>, wd: WatchDescriptor) {
    if let Err(err) = inotify.get_ref().get().rm_watch(wd) {
        tracing::debug!(error = %err, "the keyboard seed's watch had ended already");
    }
}

/// Creates `keyboard.toml` in `keyboard_dir` from `system`'s answer, off the runtime's thread,
/// since the store's lock is waited for by polling (`athanor_sulphur_client::store::LOCK_BOUND`).
async fn create<F, Fut>(keyboard_dir: &Path, system: F) -> io::Result<Seeded>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Option<System>>,
{
    let Some(system) = system().await else {
        return Ok(Seeded::NoSystem);
    };
    if system.layout.is_empty() {
        tracing::info!("localed names no keyboard layout: nothing is seeded");
        return Ok(Seeded::NoSystem);
    }
    let store = Store::at(keyboard_dir.to_owned());
    let made = tokio::task::spawn_blocking(move || keyboard::seed(&store, &system))
        .await
        .map_err(io::Error::other)?
        .map_err(io::Error::other)?;
    Ok(if made { Seeded::Written } else { Seeded::Kept })
}

/// The system's keyboard from localed's `X11Layout`, `X11Variant`, `X11Model` and `X11Options`,
/// on the system bus at `address`, or the system's own, within [`sender::ASK`]; `None`, logged,
/// when localed does not answer.
pub async fn localed(address: Option<String>) -> Option<System> {
    let asked = sender::bounded(async {
        let system = sender::connect(address.as_deref())
            .await
            .map_err(|err| format!("no system bus: {err}"))?;
        let proxy = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(&system)
            .destination(LOCALE1)
            .path("/org/freedesktop/locale1")
            .interface(LOCALE1)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(|err| err.to_string())?;
        let get = |name: &'static str| {
            let proxy = &proxy;
            async move {
                proxy
                    .get_property::<String>(name)
                    .await
                    .map_err(|err| format!("{name}: {err}"))
            }
        };
        Ok(System {
            layout: get("X11Layout").await?,
            variant: get("X11Variant").await?,
            model: get("X11Model").await?,
            options: get("X11Options").await?,
        })
    })
    .await;
    match asked {
        Ok(system) => Some(system),
        Err(err) => {
            tracing::warn!(error = %err, "cannot read the system's keyboard from localed: nothing is seeded");
            None
        }
    }
}
