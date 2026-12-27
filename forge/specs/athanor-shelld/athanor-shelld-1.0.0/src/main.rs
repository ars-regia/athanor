//! athanor-shelld: the shell's headless daemon (doc_bar.md BR1). athanor-shelld.service runs
//! it; the bar's unit wants it. `--record-exit` is the unit's ExecStopPost: it counts a failed
//! run towards the crash-loop limit (doc_shell.md SH8).

use std::env;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use athanor_shelld::server::{self, Config};
use athanor_sulphur_client::store::Store;
use athanor_unit::{crash_loop, journal, notify, sandbox};
use tokio::signal::unix::{signal, SignalKind};

/// Installs the panic hook and the journal logger, then either records the exit of a failed
/// run (`--record-exit`, from `SERVICE_RESULT`) or starts the daemon. A start marks the run as
/// started in the crash-loop record, which counts a previous run whose end was never recorded
/// as a failure; once `crash_loop::given_up` holds, it reports ready and exits with success so
/// that the unit settles instead of restarting. Otherwise it creates the state and the
/// configuration directories, checks that the process has one thread, confines it with Landlock
/// (a directory reached through a refused link ends the process, NC3), and runs
/// `serve` on a current-thread runtime. Every failure is logged; each ends the process with
/// `ExitCode::FAILURE`, except a failure to report ready on the give-up path, after which the
/// process still exits with success.
fn main() -> ExitCode {
    athanor_unit::panic::install();
    // Every file the daemon makes is the user's alone, also when started outside its unit,
    // whose `UMask=0077` says the same (doc_notification_center.md NC5).
    nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
    journal::init();
    let Some(Dirs {
        state: state_dir,
        config: config_dir,
        failures,
    }) = dirs()
    else {
        tracing::error!(
            "no absolute XDG_STATE_HOME, XDG_CONFIG_HOME or HOME, or no absolute XDG_RUNTIME_DIR"
        );
        return ExitCode::FAILURE;
    };
    let now = match crash_loop::boottime() {
        Ok(now) => now,
        Err(err) => {
            tracing::error!(error = %err, "cannot read CLOCK_BOOTTIME");
            return ExitCode::FAILURE;
        }
    };
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--record-exit")
    {
        let result = env::var("SERVICE_RESULT").ok();
        return match crash_loop::record_exit(&failures, now, result.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                tracing::error!(error = %err, "cannot record the failed run");
                ExitCode::FAILURE
            }
        };
    }
    if let Err(err) = crash_loop::record_start(&failures, now) {
        tracing::error!(error = %err, "cannot update the crash-loop record");
        return ExitCode::FAILURE;
    }
    match crash_loop::given_up(&failures, now) {
        Ok(false) => {}
        Ok(true) => {
            tracing::error!(
                failures = crash_loop::GIVE_UP_AFTER,
                window_seconds = crash_loop::FAILURE_WINDOW_SECONDS,
                "athanor-shelld keeps failing; notifications and the tray stay off until the next session"
            );
            // Type=notify: exiting without READY=1 is Result=protocol, which Restart=on-failure
            // restarts on same as any other failure. Reporting ready right before this clean
            // exit is what actually lets the unit settle at inactive/Result=success.
            if let Err(err) = notify::notify_ready() {
                tracing::error!(error = %err, "cannot tell systemd the daemon gave up");
            }
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            tracing::error!(error = %err, "cannot read the crash-loop record");
            return ExitCode::FAILURE;
        }
    }
    for dir in [&state_dir, &config_dir] {
        if let Err(err) = std::fs::create_dir_all(dir) {
            tracing::error!(error = %err, dir = %dir.display(), "cannot create the daemon's directory");
            return ExitCode::FAILURE;
        }
    }
    // The unit's ConfigurationDirectory= makes the keyboard's directory; made here too for a run
    // by hand. The seed is optional: a store it cannot use leaves it out, grants included, and
    // the daemon still serves.
    let seed = Store::from_env()
        .map_err(Into::into)
        .and_then(|store| athanor_shelld::seed_dirs(&store));
    let seed = match seed {
        Ok(seed) => Some(seed),
        Err(err) => {
            tracing::warn!(error = %err, "the preference store cannot be used: keyboard.toml is not seeded in this session");
            None
        }
    };
    let seed_root = seed.as_ref().map(|seed| seed.root().to_owned());
    // Before any thread exists: the runtime below starts none, but zbus and tokio must be
    // confined from their first instruction.
    let confined = sandbox::ensure_single_threaded()
        .and_then(|()| athanor_shelld::confine(&state_dir, &config_dir, seed));
    if let Err(err) = confined {
        tracing::error!(error = %err, "cannot confine the daemon with Landlock");
        return ExitCode::FAILURE;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(error = %err, "cannot start the runtime");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(serve(state_dir, config_dir, seed_root))
}

/// Serves both names on the session bus, reports ready to systemd, starts the watchdog on the
/// serving connection and, with `seed_root`, LN9's keyboard seed into the store there
/// ([`athanor_shelld::seed`]), then waits until the daemon must stop ([`server::Running::stop`]) or
/// systemd stops it (`SIGTERM`, `ExitCode::SUCCESS`), and writes what the history's file lacks
/// (NC3).
/// Returns `ExitCode::FAILURE` when the daemon cannot start (`server::start`, a name already
/// owned included), cannot report ready, or must stop, so that systemd starts it again
/// (`Restart=on-failure`); the system bus address is the fixed one (`system_address: None`).
async fn serve(state_dir: PathBuf, config_dir: PathBuf, seed_root: Option<PathBuf>) -> ExitCode {
    let builder = zbus::connection::Builder::session();
    let query = zbus::connection::Builder::session();
    let mut running = match server::start(
        builder,
        query,
        Config {
            state_dir,
            config_dir,
            system_address: None,
        },
    )
    .await
    {
        Ok(running) => running,
        Err(err) => {
            tracing::error!(error = %err, "cannot serve the notifications and the tray watcher");
            return ExitCode::FAILURE;
        }
    };
    // Heard before the daemon is ready: from then on a stop writes what the history lacks.
    let mut terminate = match signal(SignalKind::terminate()) {
        Ok(terminate) => terminate,
        Err(err) => {
            tracing::error!(error = %err, "cannot hear SIGTERM");
            return ExitCode::FAILURE;
        }
    };
    if let Err(err) = notify::notify_ready() {
        tracing::error!(error = %err, "cannot tell systemd the daemon is ready");
        return ExitCode::FAILURE;
    }
    // On the connection that owns the names, from this runtime's one thread (doc_session.md SN6).
    athanor_unit::watchdog::spawn(&running.connection);
    // Its own task: a localed that never answers, or a record that never comes, holds nothing.
    if let Some(root) = seed_root {
        tokio::spawn(athanor_shelld::seed::run(root, None));
    }
    tracing::info!("serving org.freedesktop.Notifications and org.kde.StatusNotifierWatcher");
    let ended = tokio::select! {
        // Logged where it was decided. Never sent when the watch was not set up.
        Ok(_why) = &mut running.stop => ExitCode::FAILURE,
        _ = terminate.recv() => ExitCode::SUCCESS,
    };
    running.save_history();
    ended
}

/// `None` if `value` is unset, empty, or relative: the XDG Base Directory spec says a relative
/// value for one of these variables must be treated as though it were not set at all, not
/// resolved as a relative path.
fn xdg_absolute(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|dir| dir.is_absolute())
}

/// The daemon's directories, as [`dirs`] forms them.
struct Dirs {
    /// `$XDG_STATE_HOME/athanor/shelld`: the history and the do-not-disturb state (NC3, NC6).
    state: PathBuf,
    /// `$XDG_CONFIG_HOME/athanor/notifications`: the rules and settings (NC5).
    config: PathBuf,
    /// The crash-loop record in the unit's runtime directory.
    failures: PathBuf,
}

/// The state and configuration directories fall back to `$HOME/.local/state` and
/// `$HOME/.config` when `XDG_STATE_HOME` or `XDG_CONFIG_HOME` is unset, empty or relative; the
/// record is `failures` in `RUNTIME_DIRECTORY`, else in `$XDG_RUNTIME_DIR/athanor-shelld`.
/// `None` when no absolute state, configuration or runtime directory can be formed.
fn dirs() -> Option<Dirs> {
    let home = |xdg: &str, fallback: &str| {
        xdg_absolute(env::var_os(xdg))
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(fallback)))
            .filter(|dir| dir.is_absolute())
    };
    let state = home("XDG_STATE_HOME", ".local/state")?.join("athanor/shelld");
    let config = home("XDG_CONFIG_HOME", ".config")?.join("athanor/notifications");
    let runtime = xdg_absolute(env::var_os("RUNTIME_DIRECTORY")).or_else(|| {
        xdg_absolute(env::var_os("XDG_RUNTIME_DIR")).map(|dir| dir.join("athanor-shelld"))
    })?;
    Some(Dirs {
        state,
        config,
        failures: runtime.join("failures"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_absolute_rejects_missing_empty_and_relative_values() {
        assert_eq!(xdg_absolute(None), None);
        assert_eq!(xdg_absolute(Some(OsString::from(""))), None);
        assert_eq!(xdg_absolute(Some(OsString::from("relative/path"))), None);
        assert_eq!(
            xdg_absolute(Some(OsString::from("/absolute/path"))),
            Some(PathBuf::from("/absolute/path"))
        );
    }
}
