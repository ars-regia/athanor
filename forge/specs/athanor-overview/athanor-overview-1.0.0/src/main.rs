//! athanor-overview: the workspace overview of doc_overview.md (#1587). It serves
//! `os.athanor.Overview1` and draws, with Sal, one surface per output that shows the output's
//! workspaces as a strip and the windows of one as a grid, the workspace indicator of OV12 on
//! the same surface, and a hot-corner surface per output (OV14).
//!
//! The steps: the panic hook, the journal, the unit's directories, `--record-exit` and the
//! crash-loop record (SH8, as the bar's, OV2), the translations, Landlock while the process has
//! one thread, the Wayland connection, the grant, the Tokio runtime with the bus name and the
//! watch of the session's lock, ready to systemd, then the toolkit's loop on the main thread
//! with GLib's main context in it. A call, a lock and SIGTERM reach the main thread over
//! bounded channels, which tasks of GLib's context drain into the surfaces' queue. Without the
//! compositor's grant the overview keeps its name, answers every call with an error and opens
//! nothing (failure behaviour of section 2). SIGTERM ends it with success.

mod surface;

use std::cell::RefCell;
use std::env;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use athanor_overview::{bus, confine, i18n};
use athanor_sal::{driver, Image};
use athanor_style::appearance::Watch;
use athanor_sulphur_client::glib_loop::GlibSource;
use athanor_sulphur_client::Client;
use athanor_unit::dirs::Dirs;
use athanor_unit::{crash_loop, journal, notify, sandbox};
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

use surface::{Input, Overview};

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    let Some(dirs) = Dirs::from_vars("athanor-overview", |name| env::var_os(name)) else {
        tracing::error!("no absolute XDG_RUNTIME_DIR, or no absolute HOME");
        return ExitCode::FAILURE;
    };
    let now = match crash_loop::boottime() {
        Ok(now) => now,
        Err(error) => {
            tracing::error!(%error, "cannot read CLOCK_BOOTTIME");
            return ExitCode::FAILURE;
        }
    };
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--record-exit")
    {
        let result = env::var("SERVICE_RESULT").ok();
        return match crash_loop::record_exit(&dirs.failures, now, result.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tracing::error!(%error, "cannot record the failed run");
                ExitCode::FAILURE
            }
        };
    }
    if let Err(error) = crash_loop::record_start(&dirs.failures, now) {
        tracing::error!(%error, "cannot update the crash-loop record");
        return ExitCode::FAILURE;
    }
    match crash_loop::given_up(&dirs.failures, now) {
        Ok(false) => {}
        Ok(true) => {
            tracing::error!(
                failures = crash_loop::GIVE_UP_AFTER,
                window_seconds = crash_loop::FAILURE_WINDOW_SECONDS,
                "athanor-overview keeps failing; it stays off until the failures leave the window"
            );
            // Type=notify: ready before the clean exit, so that the unit settles instead of
            // restarting, as athanor-shelld does.
            if let Err(error) = notify::notify_ready() {
                tracing::error!(%error, "cannot tell systemd the overview gave up");
            }
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            tracing::error!(%error, "cannot read the crash-loop record");
            return ExitCode::FAILURE;
        }
    }
    // Before Landlock, which leaves no read of an ATHANOR_I18N_CATALOG override outside /usr.
    i18n::init();
    let grants = confine::overview(&dirs, |name| env::var_os(name));
    if let Err(error) = sandbox::ensure_single_threaded().and_then(|()| grants.apply()) {
        tracing::error!(%error, "cannot confine the overview with Landlock; refusing to run unconfined");
        return ExitCode::FAILURE;
    }

    let connection = match Connection::connect_to_env() {
        Ok(connection) => connection,
        Err(error) => {
            tracing::error!(%error, "no Wayland compositor");
            return ExitCode::FAILURE;
        }
    };
    let grant = match granted(&connection) {
        Ok(grant) => grant,
        Err(error) => {
            tracing::error!(%error, "cannot read the compositor's globals");
            return ExitCode::FAILURE;
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("athanor-overview-bus")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start the Tokio runtime");
            return ExitCode::FAILURE;
        }
    };
    let ungranted = grant.is_err();
    if let Err(missing) = &grant {
        tracing::warn!(globals = %missing, "the compositor does not grant the overview's globals; every call is refused");
    }
    let (calls, mut call_rx) = mpsc::channel(bus::CALLS);
    // Taken before anything else runs, so that a second instance ends here (NameTaken).
    let session = match runtime.block_on(bus::serve(calls, grant)) {
        Ok(session) => session,
        Err(error) => {
            tracing::error!(%error, "cannot serve {} on the session bus", bus::NAME);
            return ExitCode::FAILURE;
        }
    };
    let mut terminate = match runtime.block_on(async { signal(SignalKind::terminate()) }) {
        Ok(terminate) => terminate,
        Err(error) => {
            tracing::error!(%error, "cannot listen for SIGTERM");
            return ExitCode::FAILURE;
        }
    };
    if ungranted {
        if let Err(error) = notify::notify_ready() {
            tracing::warn!(%error, "cannot tell systemd the overview is ready");
        }
        // Keeps the name and refuses every call until systemd stops it.
        runtime.block_on(terminate.recv());
        drop(session);
        runtime.shutdown_timeout(Duration::from_secs(1));
        return ExitCode::SUCCESS;
    }
    let (locks, mut lock_rx) = mpsc::channel(1);
    runtime.spawn(bus::watch_lock(locks));
    let (stop, mut stop_rx) = mpsc::channel::<()>(1);
    runtime.spawn(async move {
        terminate.recv().await;
        if stop.send(()).await.is_err() {
            tracing::debug!("SIGTERM after the surfaces stopped");
        }
    });

    let glib = match GlibSource::new() {
        Ok(glib) => glib,
        Err(error) => {
            tracing::error!(%error, "cannot run GLib's main context");
            return ExitCode::FAILURE;
        }
    };
    let inputs: Rc<RefCell<Vec<Input>>> = Rc::default();
    let context = glib::MainContext::default();
    {
        let inputs = inputs.clone();
        context.spawn_local(async move {
            while let Some(call) = call_rx.recv().await {
                inputs.borrow_mut().push(Input::Call(call));
            }
            inputs
                .borrow_mut()
                .push(Input::Fail(format!("{} is not served", bus::NAME)));
        });
    }
    {
        let inputs = inputs.clone();
        context.spawn_local(async move {
            while let Some(lock) = lock_rx.recv().await {
                inputs.borrow_mut().push(Input::Lock(lock));
            }
        });
    }
    {
        let inputs = inputs.clone();
        context.spawn_local(async move {
            if stop_rx.recv().await.is_some() {
                inputs.borrow_mut().push(Input::Stop);
            }
        });
    }
    let client = match Client::connect_wayland(&connection) {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "no compositor client");
            return ExitCode::FAILURE;
        }
    };
    match grants.capture.clone() {
        Some(dir) => client.set_capture_dir(dir),
        None => tracing::warn!("no captures' directory; every window is drawn schematically"),
    }
    if let Err(error) = client
        .watch_windows()
        .and_then(|()| client.workspace_controls().map(drop))
    {
        tracing::error!(%error, "cannot follow the windows and workspaces");
        return ExitCode::FAILURE;
    }
    if let Err(error) = notify::notify_ready() {
        tracing::warn!(%error, "cannot tell systemd the overview is ready");
    }
    // The thread's appearance watch, made before any surface calls `appearance::watch`.
    let watch = Watch::new();
    let clear = match Image::from_rgba8(1, 1, vec![0; 4]) {
        Ok(clear) => clear,
        Err(error) => {
            tracing::error!(%error, "cannot make the buttons' transparent image");
            return ExitCode::FAILURE;
        }
    };
    let overview = Overview::new(
        inputs,
        Rc::new(client),
        session,
        runtime.handle().clone(),
        clear,
    );
    let result = driver::run_with_both(overview, glib, watch);
    runtime.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the overview stopped");
            ExitCode::FAILURE
        }
    }
}

/// The registry's listener: the globals are read once, from the initial roundtrip.
struct Registry;

impl Dispatch<WlRegistry, GlobalListContents> for Registry {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// `Ok(Err(missing))` when the compositor does not offer every global the overview needs, as
/// under athanor-sulphur without the overview's line of the allow-list.
fn granted(connection: &Connection) -> Result<Result<(), String>, String> {
    let (globals, _queue) =
        registry_queue_init::<Registry>(connection).map_err(|error| error.to_string())?;
    let offered: Vec<String> = globals
        .contents()
        .clone_list()
        .into_iter()
        .map(|global| global.interface)
        .collect();
    let missing = athanor_overview::missing(&offered);
    Ok(if missing.is_empty() {
        Ok(())
    } else {
        Err(missing.join(", "))
    })
}
