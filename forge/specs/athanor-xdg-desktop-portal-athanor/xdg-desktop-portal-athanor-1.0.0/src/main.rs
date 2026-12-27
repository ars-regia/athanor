//! xdg-desktop-portal-athanor, Athanor's backend for xdg-desktop-portal (doc_portal.md).
//!
//! It serves `org.freedesktop.impl.portal.Settings` (PT5) and the silent
//! `org.freedesktop.impl.portal.Screenshot` (PT8). The main thread runs the GLib main loop
//! that GSettings reports changes on and the compositor's client captures on; D-Bus runs on a
//! Tokio thread of its own (PT2). Landlock confines the process before either thread starts
//! (PT3).

mod caller;
mod screenshot;
mod settings;

use std::env;
use std::error::Error as StdError;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, RwLock};

use athanor_unit::{dirs, journal, sandbox};
use tokio::sync::mpsc::UnboundedReceiver;

const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.athanor";
const PATH: &str = "/org/freedesktop/portal/desktop";
/// The unit's runtime directory beneath `$XDG_RUNTIME_DIR`: the screenshots in flight and
/// their capture buffers (PT3, PT8).
const RUNTIME_DIR: &str = "xdg-desktop-portal-athanor";

/// The errors the backend answers with.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The caller is not the frontend (PT3).
    #[zbus(name = "DBus.Error.AccessDenied")]
    AccessDenied(String),
    /// A setting that is not served; the frontend then asks the next backend.
    #[zbus(name = "portal.Error.NotFound")]
    NotFound(String),
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    journal::init();
    let Some(runtime) = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
    else {
        tracing::error!("no absolute XDG_RUNTIME_DIR");
        return ExitCode::FAILURE;
    };
    if let Err(err) = confine(&runtime) {
        tracing::error!(error = %err, "cannot confine the portal with Landlock; refusing to run unconfined");
        return ExitCode::FAILURE;
    }

    let (changes, received) = tokio::sync::mpsc::unbounded_channel();
    let (store, _watched) = settings::watch(changes, None, None);
    std::thread::spawn(move || {
        if let Err(err) = serve(store, received, runtime.join(RUNTIME_DIR)) {
            tracing::error!(error = %err, "the portal's D-Bus service ended");
            std::process::exit(1);
        }
    });
    glib::MainLoop::new(None, false).run();
    ExitCode::SUCCESS
}

/// Before any thread starts. Reads stay open (PT3); the writes are dconf's shared-memory
/// flag beneath `$XDG_RUNTIME_DIR/dconf`, which GSettings maps to learn that a value changed,
/// and the screenshots in flight beneath the unit's runtime directory (PT8), each granted by
/// the descriptor `dirs::private_dir` checked. No TCP. The chooser's grants of PT3 join with
/// the first window.
fn confine(runtime: &Path) -> Result<(), Box<dyn StdError>> {
    sandbox::ensure_single_threaded()?;
    sandbox::restrict_writes(
        &[
            dirs::private_dir(runtime, "dconf")?,
            dirs::private_dir(runtime, RUNTIME_DIR)?,
        ],
        &[],
    )?;
    sandbox::deny_tcp()
}

/// Serves the Settings and Screenshot interfaces on the session bus and forwards every
/// change the GLib thread reports as `SettingChanged`. Returns only on failure.
fn serve(
    store: Arc<RwLock<settings::Store>>,
    mut received: UnboundedReceiver<settings::Change>,
    dir: PathBuf,
) -> Result<(), Box<dyn StdError>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let query = zbus::connection::Builder::session().build().await?;
        let frontend = Arc::new(caller::Frontend::new(query).await?);
        let outputs = screenshot::Outputs::new(frontend.clone(), dir.clone());
        let conn = zbus::connection::Builder::session()
            .serve_at(PATH, settings::Portal::new(store, frontend))
            .serve_at(
                PATH,
                athanor_portal::screenshot::Screenshot::new(outputs, dir),
            )
            .name(BUS_NAME)
            .build()
            .await?;
        tracing::info!("serving {BUS_NAME}");
        // On the connection that owns the name, from this runtime's one thread, and through the
        // GLib main loop, which runs on the main thread (PT3, SN6).
        athanor_unit::watchdog::spawn_with(&conn, glib_loop_answers);
        let portal = conn
            .object_server()
            .interface::<_, settings::Portal>(PATH)
            .await?;
        while let Some(change) = received.recv().await {
            settings::emit(portal.signal_emitter(), &change).await;
        }
        Err("the settings watcher stopped".into())
    })
}

/// An empty task spawned on GLib's default context at the default priority, for the watchdog's
/// check (doc_session.md SN6). A spawned task never runs in place, even before the main loop of
/// `main` starts: only an iteration of that context runs it, so its completion proves that the
/// loop runs. A task left by a period that timed out runs once the loop resumes, and answers no one.
fn glib_loop_answers() -> glib::JoinHandle<()> {
    glib::MainContext::default().spawn(async {})
}
