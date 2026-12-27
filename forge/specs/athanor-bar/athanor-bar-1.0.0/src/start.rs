//! What every bar does before it draws (doc_bar.md; doc_shell.md SH8, SH10): the journal,
//! `--record-exit` and the crash-loop record, the layout's source, the favourites file and
//! the first-session pick, Landlock with the bar's write list, the models' runtime and the
//! translations. The GTK bar and the toolkit bar share it, so their inputs and their
//! confinement stay one.

use std::env;
use std::path::{Path, PathBuf};

use athanor_layout::favorites;
use athanor_layout::first_session::{self, Outcome};
use athanor_layout::loader::{self, Paths, Source, VENDOR_DIR};
use athanor_layout::placement::Output;
use athanor_layout::user::write_target;
use athanor_services::audio::ClientIdentity;
use athanor_services::battery::BACKLIGHT_ROOT;
use athanor_services::Runtime;
use athanor_style::appearance::Appearance;
use athanor_sulphur_client::theme;
use athanor_unit::dirs::Dirs;
use athanor_unit::{crash_loop, dirs, journal, sandbox};

use crate::i18n;

/// The outcome of [`prepare`].
pub enum Prepared {
    /// Confined and translated: the bar runs on this layout and these favourites, the
    /// favourites `None` once the bar keeps failing. `first_session` holds the layout paths
    /// and the state directory of the first-session pick, `None` when it is skipped.
    Run {
        source: Source,
        favorites_file: Option<PathBuf>,
        first_session: Option<(Paths, PathBuf)>,
    },
    /// The process ends here: `true` after `--record-exit` recorded the run, `false` on a
    /// failure, already logged.
    Exit(bool),
}

/// Where the battery page reads the backlight. The rig points the bar at a fake sysfs
/// directory; the level still goes through logind, which checks the device itself.
fn backlight_root() -> PathBuf {
    env::var_os("ATHANOR_BAR_BACKLIGHT_DIR")
        .map_or_else(|| PathBuf::from(BACKLIGHT_ROOT), PathBuf::from)
}

/// Runs before any thread starts: Landlock refuses a process that has one.
pub fn prepare() -> Prepared {
    journal::init();
    let Some(dirs) = Dirs::from_vars("athanor-bar", |name| env::var_os(name)) else {
        tracing::error!("no absolute XDG_RUNTIME_DIR, or no absolute HOME to place the configuration and the cache");
        return Prepared::Exit(false);
    };
    let now = match crash_loop::boottime() {
        Ok(now) => now,
        Err(err) => {
            tracing::error!(error = %err, "cannot read CLOCK_BOOTTIME");
            return Prepared::Exit(false);
        }
    };
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--record-exit")
    {
        let result = env::var("SERVICE_RESULT").ok();
        return match crash_loop::record_exit(&dirs.failures, now, result.as_deref()) {
            Ok(()) => Prepared::Exit(true),
            Err(err) => {
                tracing::error!(error = %err, "cannot record the failed run");
                Prepared::Exit(false)
            }
        };
    }
    if let Err(err) = crash_loop::record_start(&dirs.failures, now) {
        tracing::error!(error = %err, "cannot update the crash-loop record");
        return Prepared::Exit(false);
    }
    let favorites_file = favorites::user_file(&dirs.config);
    // SH8: after five failures the bar still runs, on the vendor layout and without the
    // favourites, the two inputs a user can break. The shell is never lost.
    let (source, favorites_file) = match crash_loop::given_up(&dirs.failures, now) {
        Ok(false) => (
            Source::Live(Paths::for_config_home(&dirs.config)),
            Some(favorites_file),
        ),
        Ok(true) => {
            tracing::error!(
                failures = crash_loop::GIVE_UP_AFTER,
                window_seconds = crash_loop::FAILURE_WINDOW_SECONDS,
                "athanor-bar keeps failing; it runs on the vendor layout, without favourites, until the failures leave the window"
            );
            (Source::Vendor(PathBuf::from(VENDOR_DIR)), None)
        }
        Err(err) => {
            tracing::error!(error = %err, "cannot read the crash-loop record");
            return Prepared::Exit(false);
        }
    };
    // SH10: the first-session pick writes the user's layout file and a marker in the state
    // directory. Only on the live source: a bar in give-up mode leaves the user's files alone.
    let first_session = match &source {
        Source::Live(paths) => match loader::state_home() {
            Some(state) => Some((paths.clone(), state.join("athanor"))),
            None => {
                tracing::error!("no state directory; the first-session pick is skipped");
                None
            }
        },
        Source::Vendor(_) => None,
    };
    // Created before the ruleset, so the grant has a directory to hold on to. A layout file
    // that links elsewhere is written where it points, so that directory is granted.
    let bar_dir = dirs.config.join("athanor/bar");
    let first_session_dirs: Vec<PathBuf> = match &first_session {
        Some((paths, state)) => {
            let layout_dir = match write_target(&paths.user_file) {
                Ok(target) => target
                    .parent()
                    .map_or_else(|| bar_dir.clone(), Path::to_path_buf),
                Err(err) => {
                    tracing::warn!(error = %err, "cannot resolve the layout file; it is written in place");
                    bar_dir.clone()
                }
            };
            for dir in [state, &layout_dir] {
                if let Err(err) = std::fs::create_dir_all(dir) {
                    tracing::warn!(error = %err, dir = %dir.display(), "cannot create a first-session directory");
                }
            }
            vec![state.clone(), layout_dir]
        }
        None => Vec::new(),
    };
    // Created before the ruleset, so the grant has a directory to hold on to. A favourites
    // file that links elsewhere is written where it points, so that directory is granted.
    let favorites_dir = match write_target(&favorites::user_file(&dirs.config)) {
        Ok(target) => target
            .parent()
            .map_or_else(|| bar_dir.clone(), Path::to_path_buf),
        Err(err) => {
            tracing::warn!(error = %err, "cannot resolve the favourites file; it is written in place");
            bar_dir
        }
    };
    if let Err(err) = std::fs::create_dir_all(&favorites_dir) {
        tracing::warn!(error = %err, dir = %favorites_dir.display(), "cannot create the favourites directory");
    }
    // The unit's ConfigurationDirectory= creates these; a run outside it, as in the rig,
    // needs them here.
    let cosmic_dirs = theme::theme_dirs();
    for dir in &cosmic_dirs {
        if let Err(err) = std::fs::create_dir_all(dir) {
            tracing::warn!(error = %err, dir = %dir.display(), "cannot create the COSMIC theme directory");
        }
    }
    // The subdirectory of the preference store where the apply function writes
    // `appearance.toml` (ADR-0150), not the store's directory: made here if it is absent, and
    // granted by the directory it resolves to, a link followed. The favourites and layout files
    // live under `~/.config/athanor/bar/`, so this grant does not cover the store's directory.
    let store_dir = theme::confinement_dir()
        .map_err(|err| {
            tracing::warn!(error = %err, "cannot prepare the preference store's appearance directory");
        })
        .ok();
    // Before any thread starts. Writes only (athanor-unit::sandbox): the launch sockets, the
    // bar's own runtime directory and dconf, never the rest of the runtime directory (the
    // compositor's and the bus's sockets); the caches, the favourites, the preference store's
    // appearance subdirectory, the COSMIC theme keys and the first-session layout and marker.
    // No /tmp and no DRM node: Sal draws with vello_cpu into shared memory from memfd_create.
    // Each is granted by the descriptor its check opened: the parent of the launch sockets
    // (BR2.2), made the way launch() makes it, and dconf's are private to the user
    // (`dirs::private_dir`).
    let mut write = dirs::private_dirs(&dirs.runtime, &["athanor", "dconf"]);
    let checked = write_grant_dirs(
        &dirs,
        &favorites_dir,
        store_dir.as_deref(),
        &cosmic_dirs,
        &first_session_dirs,
    );
    let checked_refs: Vec<&Path> = checked.iter().map(PathBuf::as_path).collect();
    write.extend(dirs::existing(&checked_refs, dirs::owned_dir));
    let confined =
        sandbox::ensure_single_threaded().and_then(|()| sandbox::restrict_writes(&write, &[]));
    if let Err(err) = confined {
        tracing::error!(error = %err, "cannot confine the bar with Landlock; refusing to run unconfined");
        return Prepared::Exit(false);
    }
    // `appearance.toml` holds what this image derives from the person's choice, so that a
    // derivation an upgrade changed reaches a choice that did not (#2025). The choice is read
    // under the file's lock. A refused file is logged and the bar runs; the compositor keeps
    // the outline it read.
    match theme::refresh(Appearance::read) {
        Ok(true) => tracing::info!("appearance.toml refreshed from the appearance"),
        Ok(false) => {}
        Err(err) => tracing::warn!(error = %err, "cannot refresh appearance.toml"),
    }
    // After the confinement, which needs a single thread, and before the interface: the
    // models of athanor-services decode the services' replies here, off the interface thread.
    // Without it the modules that read a service are hidden, and the rest of the bar runs.
    const IDENTITY: ClientIdentity = ClientIdentity {
        name: "athanor-bar",
        id: "os.athanor.Bar",
    };
    match Runtime::start() {
        Ok(runtime) => {
            athanor_controls::bridge::install(runtime.handle().clone(), backlight_root(), IDENTITY)
        }
        Err(err) => tracing::error!(error = %err, "cannot start the runtime of the models"),
    }
    i18n::init();
    // The clock and the calendar format on this thread: the names of the months and days, and
    // the 12/24-hour default, in the person's time locale, as the GTK bar's setlocale gave them.
    if let Err(err) = athanor_i18n::use_time_locale() {
        tracing::error!(error = %err, "cannot load the time locale; dates are formatted in the C locale");
    }
    Prepared::Run {
        source,
        favorites_file,
        first_session,
    }
}

/// SH10, one attempt at the first-session pick on `outputs`: the preset they suit, written
/// to the user's layout file once, under the marker the translator used until the switch of
/// stage 2, so a desktop upgraded from it never picks again. True when nothing is left to
/// do in this process; false while no output is sized yet.
pub fn pick_first_layout(paths: &Paths, marker: &Path, outputs: &[Output]) -> bool {
    match first_session::run(&loader::resolve(paths), &paths.user_file, marker, outputs) {
        Ok(Outcome::NotYet) => false,
        Ok(Outcome::Wrote(preset)) => {
            tracing::info!(preset = preset.id(), "first session: default layout picked");
            true
        }
        Ok(Outcome::AlreadyRan | Outcome::LeftToPolicyOrUser) => true,
        Err(err) => {
            tracing::error!(error = %err, "cannot record the first-session layout; the vendor layout applies");
            true
        }
    }
}

/// The marker of the first-session pick in `state`, the bar's state directory.
pub fn first_session_marker(state: &Path) -> PathBuf {
    state.join("layout-first-session")
}

fn write_grant_dirs(
    dirs: &Dirs,
    favorites_dir: &Path,
    store_dir: Option<&Path>,
    cosmic_dirs: &[PathBuf],
    first_session_dirs: &[PathBuf],
) -> Vec<PathBuf> {
    let mut granted = vec![
        dirs.unit_runtime.clone(),
        dirs.cache.clone(),
        favorites_dir.to_path_buf(),
    ];
    if let Some(dir) = store_dir {
        granted.push(dir.to_path_buf());
    }
    granted.extend_from_slice(cosmic_dirs);
    granted.extend_from_slice(first_session_dirs);
    granted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landlock_grants_do_not_cover_the_preference_store() {
        let base = std::env::temp_dir().join(format!("athanor-bar-grants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dirs = Dirs {
            config: base.join("config"),
            cache: base.join("cache"),
            runtime: base.join("runtime"),
            unit_runtime: base.join("runtime/athanor-bar"),
            failures: base.join("runtime/athanor-bar/failures"),
        };
        let paths = Paths::for_config_home(&dirs.config);
        let favorites_dir = write_target(&favorites::user_file(&dirs.config))
            .expect("favorites")
            .parent()
            .expect("parent")
            .to_path_buf();
        let layout_dir = write_target(&paths.user_file)
            .expect("layout")
            .parent()
            .expect("parent")
            .to_path_buf();
        let preference_store = dirs.config.join(athanor_sulphur_client::store::RELATIVE);
        let appearance_dir = preference_store.join(athanor_sulphur_client::theme::DIR);
        let cosmic_dirs = athanor_sulphur_client::theme::theme_dirs_in(&dirs.config.join("cosmic"));
        let state_dir = base.join("state/athanor");
        let grants = write_grant_dirs(
            &dirs,
            &favorites_dir,
            Some(&appearance_dir),
            &cosmic_dirs,
            &[state_dir, layout_dir],
        );
        for grant in &grants {
            assert!(
                !preference_store.starts_with(grant),
                "bar Landlock grant {} covers preference store {}",
                grant.display(),
                preference_store.display()
            );
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
