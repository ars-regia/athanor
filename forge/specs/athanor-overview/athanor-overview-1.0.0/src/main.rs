//! athanor-overview: the workspace overview of doc_overview.md, the second step of #1587. It
//! serves `os.athanor.Overview1` and follows the windows and workspaces of every output through
//! the compositor client; its surfaces, drawn with Sal, come with the next step. Until then every
//! call that passes the grant, the lock and the argument checks is answered `NotSupported`, and
//! nothing calls or enables the unit.
//!
//! The steps: the panic hook, the journal, the unit's directories, `--record-exit` and the
//! crash-loop record (SH8, as the bar's, OV2), Landlock while the process has one thread, the
//! Wayland connection, the grant, the Tokio runtime and the bus name, ready to systemd, then the
//! compositor client in GLib's main context on the main thread. Without the compositor's grant
//! the overview keeps its name, answers every call with an error and binds nothing more
//! (failure behaviour of section 2). SIGTERM ends it with success.

use std::cell::RefCell;
use std::env;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use athanor_overview::{bus, confine, model};
use athanor_sulphur_client::Client;
use athanor_unit::dirs::Dirs;
use athanor_unit::{crash_loop, journal, notify, sandbox};
use tokio::signal::unix::{signal, SignalKind};
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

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
    // Taken before anything else runs, so that a second instance ends here (NameTaken).
    let _bus = match runtime.block_on(bus::serve(grant)) {
        Ok(bus) => bus,
        Err(error) => {
            tracing::error!(%error, "cannot serve {} on the session bus", bus::NAME);
            return ExitCode::FAILURE;
        }
    };
    let main_loop = glib::MainLoop::new(None, false);
    let mut terminate = match runtime.block_on(async { signal(SignalKind::terminate()) }) {
        Ok(terminate) => terminate,
        Err(error) => {
            tracing::error!(%error, "cannot listen for SIGTERM");
            return ExitCode::FAILURE;
        }
    };
    let quit = main_loop.clone();
    runtime.spawn(async move {
        terminate.recv().await;
        quit.quit();
    });

    // Held until the loop ends: dropping the client stops its reading.
    let _client = if ungranted {
        None
    } else {
        match follow(&connection) {
            Ok(client) => Some(client),
            Err(error) => {
                tracing::error!(%error, "cannot follow the windows and workspaces");
                return ExitCode::FAILURE;
            }
        }
    };
    if let Err(error) = notify::notify_ready() {
        tracing::warn!(%error, "cannot tell systemd the overview is ready");
    }
    main_loop.run();
    runtime.shutdown_timeout(Duration::from_secs(1));
    ExitCode::SUCCESS
}

/// The compositor client with the windows and the workspaces' control, which binds
/// `athanor_workspace_manager_v1`, and the model of every output kept from its events.
fn follow(connection: &Connection) -> Result<Client, athanor_sulphur_client::Error> {
    let client = Client::connect_wayland(connection)?;
    client.watch_windows()?;
    client.workspace_controls()?;
    let strips = Rc::new(RefCell::new(read(&client)));
    client.connect_events(move |client, _| {
        let now = read(client);
        tracing::debug!(outputs = now.len(), "the windows or workspaces changed");
        strips.replace(now);
    });
    Ok(client)
}

/// The model of every output, as the client reports it now.
fn read(
    client: &Client,
) -> Vec<model::Strip<athanor_sulphur_client::WindowId, athanor_sulphur_client::WorkspaceId>> {
    let windows: Vec<_> = client.windows().iter().map(model::Window::from).collect();
    let workspaces: Vec<_> = client
        .workspaces()
        .iter()
        .map(model::Workspace::from)
        .collect();
    model::strips(&windows, &workspaces)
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
