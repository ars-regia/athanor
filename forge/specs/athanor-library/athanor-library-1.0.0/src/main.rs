//! athanor-library: the application library of doc_launcher.md, LA7. athanor-library.service
//! runs it, and the session bus starts that unit when `os.athanor.Library1` is called (LA8).
//! `--record-exit` is the unit's ExecStopPost: it counts a failed run towards the crash-loop
//! limit (doc_shell.md SH8).

mod bus;
mod i18n;
mod ui;

use std::env;
use std::path::{Path, PathBuf};

use athanor_layout::favorites;
use athanor_layout::loader;
use athanor_layout::user::write_target;
use athanor_sal::driver;
use athanor_style::appearance::Watch;
use athanor_sulphur_client::glib_loop::GlibSource;
use athanor_sulphur_client::Client;
use athanor_unit::dirs::Dirs;
use athanor_unit::{crash_loop, dirs, journal, sandbox};
use gio::glib;
use wayland_client::Connection;

fn main() -> glib::ExitCode {
    athanor_unit::panic::install();
    journal::init();
    let Some(dirs) = Dirs::from_vars("athanor-library", |name| env::var_os(name)) else {
        tracing::error!("no absolute XDG_RUNTIME_DIR, or no absolute HOME to place the configuration and the cache");
        return glib::ExitCode::FAILURE;
    };
    // `now`, `--record-exit` and `record_start` exactly as in athanor-launcher's main.rs.
    let now = match crash_loop::boottime() {
        Ok(now) => now,
        Err(err) => {
            tracing::error!(error = %err, "cannot read CLOCK_BOOTTIME");
            return glib::ExitCode::FAILURE;
        }
    };
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--record-exit")
    {
        let result = env::var("SERVICE_RESULT").ok();
        return match crash_loop::record_exit(&dirs.failures, now, result.as_deref()) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "cannot record the failed run");
                glib::ExitCode::FAILURE
            }
        };
    }
    if let Err(err) = crash_loop::record_start(&dirs.failures, now) {
        tracing::error!(error = %err, "cannot update the crash-loop record");
        return glib::ExitCode::FAILURE;
    }
    // SH8: after five failures the library still runs, without the inputs a user can break:
    // no groups, no favourites and a usage file of its own for this session.
    let given_up = match crash_loop::given_up(&dirs.failures, now) {
        Ok(given_up) => given_up,
        Err(err) => {
            tracing::error!(error = %err, "cannot read the crash-loop record");
            return glib::ExitCode::FAILURE;
        }
    };
    if given_up {
        tracing::error!(
            failures = crash_loop::GIVE_UP_AFTER,
            window_seconds = crash_loop::FAILURE_WINDOW_SECONDS,
            "athanor-library keeps failing; it runs without groups, favourites and usage until the failures leave the window"
        );
    }
    let session_usage = dirs.unit_runtime.join("usage.json");
    // The launcher's usage (LA3): a launch from the library shows in Frequent and ranks the
    // launcher's results too.
    let usage_path = match (given_up, loader::state_home()) {
        (false, Some(state)) => state.join("athanor/search/usage.json"),
        (false, None) => {
            tracing::error!("no state directory; usage is kept for this session only");
            session_usage
        }
        (true, _) => session_usage,
    };
    let usage_dir = usage_path
        .parent()
        .map_or_else(|| dirs.unit_runtime.clone(), Path::to_path_buf);
    // The favourites (BR7) live under ~/.config/athanor/bar and the groups under
    // ~/.config/athanor/library. A favourites file that links elsewhere is written where it
    // points, so that directory is granted.
    let bar_dir = dirs.config.join("athanor/bar");
    let favorites_dir = match write_target(&favorites::user_file(&dirs.config)) {
        Ok(target) => target
            .parent()
            .map_or_else(|| bar_dir.clone(), Path::to_path_buf),
        Err(err) => {
            tracing::warn!(error = %err, "cannot resolve the favourites file; it is written in place");
            bar_dir
        }
    };
    let groups_file = athanor_library::groups::file(&dirs.config);
    let groups_dir = groups_file
        .parent()
        .map_or_else(|| dirs.config.join("athanor/library"), Path::to_path_buf);
    // Created before the ruleset, so each grant has a directory to hold on to.
    for dir in [&usage_dir, &favorites_dir, &groups_dir] {
        if let Err(err) = std::fs::create_dir_all(dir) {
            tracing::warn!(error = %err, dir = %dir.display(), "cannot create a directory the library writes");
        }
    }
    // Before GLib starts a thread (LA9). Writes: the launch sockets, the unit's runtime
    // directory, dconf, the cache, usage, the favourites, the groups and /tmp. No TCP.
    let mut write = dirs::private_dirs(&dirs.runtime, &["athanor", "dconf"]);
    write.extend(dirs::existing(
        &[
            dirs.unit_runtime.as_path(),
            dirs.cache.as_path(),
            usage_dir.as_path(),
            favorites_dir.as_path(),
            groups_dir.as_path(),
            Path::new("/tmp"),
        ],
        dirs::owned_dir,
    ));
    let confined = sandbox::ensure_single_threaded()
        .and_then(|()| sandbox::restrict_writes(&write, &[]))
        .and_then(|()| sandbox::deny_tcp());
    if let Err(err) = confined {
        tracing::error!(error = %err, "cannot confine the library with Landlock; refusing to run unconfined");
        return glib::ExitCode::FAILURE;
    }
    i18n::init();
    if let Err(err) = athanor_search::collate::use_locale(c"") {
        tracing::warn!(error = %err, "the library orders names without the locale's collation");
    }

    let glib = match GlibSource::new() {
        Ok(glib) => glib,
        Err(err) => {
            tracing::error!(error = %err, "cannot run GLib's main context");
            return glib::ExitCode::FAILURE;
        }
    };
    // Only to launch: the library reads no window and no workspace (LA7, its allow-list line).
    let client = Connection::connect_to_env()
        .map_err(|err| err.to_string())
        .and_then(|connection| {
            Client::connect_without_workspaces(&connection).map_err(|err| err.to_string())
        });
    let client = match client {
        Ok(client) => Some(client),
        Err(err) => {
            tracing::error!(error = %err, "the library cannot connect to the compositor");
            return glib::ExitCode::FAILURE;
        }
    };
    let (groups_file, favorites_file): (Option<PathBuf>, Option<PathBuf>) = if given_up {
        (None, None)
    } else {
        (Some(groups_file), Some(favorites::user_file(&dirs.config)))
    };
    let options = ui::Options {
        usage_path,
        groups_file,
        favorites_file,
        show: env::var("ATHANOR_LIBRARY_SHOW").ok(),
    };
    // The thread's appearance watch, made before any surface calls `appearance::watch`.
    let watch = Watch::new();
    match driver::run_with_both(ui::Library::new(options, client), glib, watch) {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "the library stopped");
            glib::ExitCode::FAILURE
        }
    }
}
