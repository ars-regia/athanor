//! athanor-switcher: the window switcher on Alt+Tab of doc_overview.md section 8, OV28 step 3.
//! It serves `os.athanor.Switcher1` and shows the windows in order of use on a Sal layer
//! surface. athanor-sulphur calls it on Alt+Tab and Alt+Shift+Tab (OV21, OV28 step 4).
//!
//! Two threads of its own, both started after Landlock: Tokio's, which serves the bus, and the
//! toolkit's loop on the main thread, with GLib's main context in it. A call reaches the main
//! thread over a bounded channel, which a task of GLib's context drains into the surface's
//! queue. Without the compositor's grant the switcher keeps its name, answers every call with
//! an error and opens nothing (failure behaviour of section 8).

mod surface;

use std::cell::RefCell;
use std::env;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use athanor_sal::driver;
use athanor_style::appearance::Watch;
use athanor_sulphur_client::glib_loop::GlibSource;
use athanor_sulphur_client::Client;
use athanor_switcher::{bus, confine, i18n};
use athanor_unit::dirs::Dirs;
use athanor_unit::{journal, sandbox};
use tokio::sync::mpsc;
use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

use surface::{Input, Switcher};

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    let Some(dirs) = Dirs::from_vars("athanor-switcher", |name| env::var_os(name)) else {
        tracing::error!("no absolute XDG_RUNTIME_DIR, or no absolute HOME");
        return ExitCode::FAILURE;
    };
    // Before Landlock, which leaves no read of an ATHANOR_I18N_CATALOG override outside /usr.
    i18n::init();
    let grants = confine::switcher(&dirs, |name| env::var_os(name));
    if let Err(error) = sandbox::ensure_single_threaded().and_then(|()| grants.apply()) {
        tracing::error!(%error, "cannot confine the switcher with Landlock; refusing to run unconfined");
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
        .thread_name("athanor-switcher-bus")
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "cannot start the Tokio runtime");
            return ExitCode::FAILURE;
        }
    };
    let (calls, mut call_rx) = mpsc::channel(bus::CALLS);
    if let Err(missing) = &grant {
        tracing::warn!(globals = %missing, "the compositor does not grant the switcher's globals; every call is refused");
        let served = runtime.block_on(async move {
            let _connection = bus::serve(calls, grant).await?;
            std::future::pending::<zbus::Result<()>>().await
        });
        if let Err(error) = served {
            tracing::error!(%error, "cannot serve {} on the session bus", bus::NAME);
        }
        return ExitCode::FAILURE;
    }
    runtime.spawn(async move {
        match bus::serve(calls, grant).await {
            // Held for the life of the service: dropping it releases the name.
            Ok(_connection) => std::future::pending::<()>().await,
            // The sender is dropped with the interface: the main thread sees the channel close.
            Err(error) => tracing::error!(%error, "cannot serve {} on the session bus", bus::NAME),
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
    {
        let inputs = inputs.clone();
        glib::MainContext::default().spawn_local(async move {
            while let Some(call) = call_rx.recv().await {
                inputs.borrow_mut().push(Input::Call(call));
            }
            inputs
                .borrow_mut()
                .push(Input::Fail(format!("{} is not served", bus::NAME)));
        });
    }
    // Without the workspace manager, which its line of the allow-list does not grant (OV26).
    let client = match Client::connect_without_workspaces(&connection) {
        Ok(client) => client,
        Err(error) => {
            tracing::error!(%error, "no compositor client");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = client.watch_windows() {
        tracing::error!(%error, "cannot follow the windows");
        return ExitCode::FAILURE;
    }
    // The thread's appearance watch, made before any surface calls `appearance::watch`.
    let watch = Watch::new();
    let result = driver::run_with_both(Switcher::new(inputs, client), glib, watch);
    runtime.shutdown_timeout(Duration::from_secs(1));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "the switcher stopped");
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

/// `Ok(Err(missing))` when the compositor does not offer every global the switcher needs, as
/// under athanor-sulphur without the switcher's line of the allow-list.
fn granted(connection: &Connection) -> Result<Result<(), String>, String> {
    let (globals, _queue) =
        registry_queue_init::<Registry>(connection).map_err(|error| error.to_string())?;
    let offered: Vec<String> = globals
        .contents()
        .clone_list()
        .into_iter()
        .map(|global| global.interface)
        .collect();
    let missing = athanor_switcher::missing(&offered);
    Ok(if missing.is_empty() {
        Ok(())
    } else {
        Err(missing.join(", "))
    })
}
