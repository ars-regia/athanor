//! LN9's seed of `keyboard.toml` from systemd-localed (`doc_languages.md` LN9; ADR-0150 point 6).
//!
//! The seed waits for the import's record. It watches the store's root, or while that is absent
//! its nearest existing ancestor, moving down as each level appears, and reads the record after
//! each change, so a record written between the watch and the read is not missed. Once the
//! record lists the keyboard as `absent` or `refused`, it reads the system's keyboard from
//! localed and creates `keyboard.toml` through `athanor_sulphur_client::keyboard::seed`, which
//! never replaces a file at its name. A localed that does not answer, or a store's lock held
//! elsewhere, is tried [`ATTEMPTS`] times, then the seed gives up for the session with one
//! warning. Once the record lists another outcome, or the file is made or found, it stops. With
//! no record it follows until the daemon stops: the import failed, and the next session imports.
//!
//! ADR-0150 point 5 names a `gio::FileMonitor` for the follow; the daemon runs no GLib loop, so
//! the watch is inotify on the runtime's reactor, as the rules' is ([`crate::rules::Watch`]).

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use athanor_sulphur_client::keyboard::{self, System};
use athanor_sulphur_client::{import, store};
use nix::errno::Errno;
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};
use zbus::proxy::CacheProperties;

use crate::fd::{self, Owned};
use crate::sender;

/// The keyboard's family in the import's record.
const FAMILY: &str = "keyboard";

/// localed's name, which is also its interface's.
const LOCALE1: &str = "org.freedesktop.locale1";

/// How many times the seed asks localed and takes the store's lock before it gives up.
pub const ATTEMPTS: u32 = 3;

/// Between two attempts.
pub const RETRY: Duration = Duration::from_secs(3);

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
    /// localed was not read, or names no layout, or the store's lock stayed held: nothing is
    /// written.
    NoSystem,
}

/// The seed into the keyboard's directory of the store at `root`, reading localed on the system
/// bus at `system_address`, or the system's own; its end logged.
pub async fn run(root: PathBuf, system_address: Option<String>) {
    let ask = || localed(system_address.clone());
    match follow(&root, ask, RETRY).await {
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

/// Waits for the record of the store at `root`, then seeds `keyboard.toml` in its keyboard's
/// directory from `system` when the record lists the keyboard as `absent` or `refused` (module
/// docs). `system` is asked only then, at most [`ATTEMPTS`] times, `retry` apart.
///
/// # Errors
///
/// When inotify cannot be set up or read, a directory cannot be watched, or the seed's write
/// fails other than on a lock held elsewhere.
pub async fn follow<F, Fut>(root: &Path, system: F, retry: Duration) -> io::Result<Seeded>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<System, String>>,
{
    let inotify = fd::register(Inotify::init(
        InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC,
    )?)?;
    let mut watched: Option<(WatchDescriptor, PathBuf)> = None;
    let mut warned = false;
    loop {
        let nearest = nearest(root);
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
        if nearest == root {
            match recorded(root).await? {
                Ok(Some("absent" | "refused")) => return create(root, system, retry).await,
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

/// The keyboard's outcome in the record of the store at `root`, read off the runtime's thread.
async fn recorded(root: &Path) -> io::Result<Result<Option<&'static str>, store::Error>> {
    let record = store::Store::at(root.to_owned());
    tokio::task::spawn_blocking(move || import::recorded(&record, FAMILY))
        .await
        .map_err(io::Error::other)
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

/// Creates `keyboard.toml` in the keyboard's directory of the store at `root` from `system`'s
/// answer, off the runtime's thread, since the store's lock is waited for by polling
/// (`athanor_sulphur_client::store::LOCK_BOUND`). A failed answer or a lock held elsewhere is
/// tried again, `retry` later, up to [`ATTEMPTS`] times, then the last reason is logged once.
async fn create<F, Fut>(root: &Path, mut system: F, retry: Duration) -> io::Result<Seeded>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<System, String>>,
{
    let keyboard_dir = root.join(keyboard::DIR);
    let mut attempt = 1;
    loop {
        let failed = match system().await {
            Ok(system) if system.layout.is_empty() => {
                tracing::info!("localed names no keyboard layout: nothing is seeded");
                return Ok(Seeded::NoSystem);
            }
            Ok(system) => {
                let store = store::Store::at(keyboard_dir.clone());
                let made = tokio::task::spawn_blocking(move || keyboard::seed(&store, &system))
                    .await
                    .map_err(io::Error::other)?;
                match made {
                    Ok(true) => return Ok(Seeded::Written),
                    Ok(false) => return Ok(Seeded::Kept),
                    Err(err @ store::Error::Locked { .. }) => err.to_string(),
                    Err(err) => return Err(io::Error::other(err)),
                }
            }
            Err(reason) => reason,
        };
        if attempt == ATTEMPTS {
            tracing::warn!(error = %failed, attempts = ATTEMPTS, "the keyboard seed gave up: keyboard.toml is not seeded in this session");
            return Ok(Seeded::NoSystem);
        }
        tracing::debug!(error = %failed, attempt, "the keyboard seed tries again");
        attempt += 1;
        tokio::time::sleep(retry).await;
    }
}

/// The system's keyboard from localed's `X11Layout`, `X11Variant`, `X11Model` and `X11Options`,
/// on the system bus at `address`, or the system's own, within [`sender::ASK`].
///
/// # Errors
///
/// Why localed did not answer: no system bus, no localed, a property missing, or the bound
/// passed.
pub async fn localed(address: Option<String>) -> Result<System, String> {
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
    asked.map_err(|err| format!("cannot read the system's keyboard from localed: {err}"))
}
