//! `athanor-a11y` (doc_accessibility.md, AX3): `watch`, run as `athanor-a11y.service`, and
//! `toggle screen-reader`.
//!
//! `watch` reads the key on the GLib main loop of the main thread, where GSettings reports its
//! changes, and calls the user manager from a Tokio thread of its own.

use std::process::ExitCode;
use std::time::Duration;

use athanor_a11y::cli::{self, Command};
use athanor_a11y::{toggle, watch};
use athanor_unit::journal;

/// How long the toggle waits for the user manager's jobs before it flips the key without them.
const JOBS: Duration = Duration::from_secs(1);

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    // A word that is not UTF-8 becomes one that no subcommand matches.
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let command = match cli::parse(&args) {
        Ok(command) => command,
        Err(usage) => {
            eprintln!("athanor-a11y: {usage}");
            return ExitCode::from(cli::USAGE);
        }
    };
    let settings = match athanor_a11y::open() {
        Ok(settings) => settings,
        Err(error) => {
            tracing::error!(%error, "the screen reader's key cannot be read");
            return ExitCode::FAILURE;
        }
    };
    match command {
        Command::ToggleScreenReader => match toggle::flip(&settings, orca_starting) {
            Ok(Some(on)) => {
                tracing::info!(on, "the screen reader's key flipped");
                ExitCode::SUCCESS
            }
            Ok(None) => {
                tracing::info!(
                    unit = watch::ORCA,
                    "the screen reader is still starting: the toggle is ignored"
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                tracing::error!(%error, "the screen reader's key cannot be written");
                ExitCode::FAILURE
            }
        },
        Command::Watch => run_watch(&settings),
    }
}

/// Whether the user manager holds a start job of Orca. A query that fails or takes longer than
/// `JOBS` is logged and counts as none, so the key still turns the reader off.
fn orca_starting() -> bool {
    let listed = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("no Tokio runtime: {error}"))
        .and_then(|runtime| {
            runtime.block_on(async {
                let jobs = async {
                    let session = zbus::Connection::session().await?;
                    watch::jobs(&session).await
                };
                match tokio::time::timeout(JOBS, jobs).await {
                    Ok(listed) => listed.map_err(|error| error.to_string()),
                    Err(_) => Err(format!("no answer within {JOBS:?}")),
                }
            })
        });
    match listed {
        Ok(jobs) => toggle::starting(&jobs),
        Err(error) => {
            tracing::warn!(%error, "the user manager's jobs cannot be read; the key flips");
            false
        }
    }
}

/// Watches until the user manager is lost, and then fails, so `Restart=on-failure` restarts it.
fn run_watch(settings: &gio::Settings) -> ExitCode {
    let states = watch::states(settings);
    let main_loop = glib::MainLoop::new(None, false);
    let quit = main_loop.clone();
    let follower = std::thread::spawn(move || {
        let ended = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("no Tokio runtime: {error}"))
            .and_then(|runtime| {
                runtime
                    .block_on(async {
                        let session = zbus::Connection::session().await?;
                        watch::follow(&session, states).await
                    })
                    .map_err(|error| format!("the user manager is lost: {error}"))
            });
        // Queued on the loop's context: a quit made before `run` starts would be lost.
        glib::MainContext::default().invoke(move || quit.quit());
        ended
    });
    main_loop.run();
    match follower.join() {
        Ok(Ok(())) => tracing::error!("the key's watch ended"),
        Ok(Err(error)) => tracing::error!(%error, "the watch ended"),
        Err(_) => tracing::error!("the watch's thread ended without an answer"),
    }
    ExitCode::FAILURE
}
