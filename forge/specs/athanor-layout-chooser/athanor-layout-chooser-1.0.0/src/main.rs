//! athanor-layout-chooser: the layout chooser of doc_shell.md, stage 1c. A small window
//! that writes the user's layout document; athanor-bar and athanor-dock apply it. It draws
//! with Athanor's toolkit, athanor-sal.

mod i18n;
mod look;
mod sandbox;
mod ui;

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::Duration;

use athanor_layout::loader::Paths;
use athanor_style::appearance::{self, Appearance, Watch};
use calloop::ping::{make_ping, Ping};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::{Connection, OwnedVariant, Str, Variant};

/// Where the first chooser answers `Activate`, as GApplication's path for the name.
const PATH: &str = "/os/athanor/Layout";
/// The key of `Activate`'s platform data that carries the caller's activation token.
const TOKEN: &str = "activation-token";

fn main() -> ExitCode {
    athanor_unit::panic::install();
    // Confinement next, after the panic hook, which starts no thread and opens nothing, while
    // this is the only thread; logging is not set up yet.
    let Some(paths) = Paths::from_env() else {
        eprintln!("athanor-layout-chooser: no absolute XDG_CONFIG_HOME or HOME");
        return ExitCode::FAILURE;
    };
    if let Err(err) =
        sandbox::ensure_single_threaded().and_then(|()| sandbox::apply(&paths.user_file))
    {
        eprintln!(
            "athanor-layout-chooser: cannot confine the process, refusing to run unconfined: {err}"
        );
        return ExitCode::FAILURE;
    }
    athanor_unit::journal::init_stdout();
    i18n::init();

    let (ping, pinged) = match make_ping() {
        Ok(pair) => pair,
        Err(err) => {
            tracing::error!(error = %err, "cannot make the loop's ping");
            return ExitCode::FAILURE;
        }
    };
    let (sender, activations) = mpsc::channel();
    let raise = Raise { sender, ping };
    let token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    // Held until the window closes: the bus releases the name with the connection.
    // Its calls are answered on the runtime's worker threads (`tokio-multithread`), which
    // inherit the sandbox applied above.
    let _bus = match zbus::block_on(claim(raise, token.as_deref())) {
        Ok(Claim::First(bus)) => bus,
        Ok(Claim::Taken) => {
            tracing::info!("a layout chooser is already open: asked to show itself");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            tracing::error!(error = %err, "cannot register {} on the session bus", ui::APP_ID);
            return ExitCode::FAILURE;
        }
    };
    let look = look::look(&Appearance::read());
    let chooser = ui::Chooser::new(paths, look, i18n::is_rtl(), activations);
    // The thread's appearance watch, made before `appearance::watch` is called.
    let watch = Watch::new();
    appearance::watch(chooser.follow());
    match athanor_sal::driver::run_with_both(chooser, pinged, watch) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "the layout chooser stopped");
            ExitCode::FAILURE
        }
    }
}

/// The first chooser's `org.freedesktop.Application`: a second launch's token reaches the
/// window's next turn.
struct Raise {
    sender: mpsc::Sender<Option<String>>,
    ping: Ping,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl Raise {
    fn activate(&self, platform_data: HashMap<String, OwnedVariant>) {
        let token = platform_data
            .get(TOKEN)
            .and_then(|value| <&str>::try_from(value).ok())
            .map(str::to_owned);
        if self.sender.send(token).is_ok() {
            self.ping.ping();
        }
    }
}

/// Whether this chooser is the only one.
enum Claim {
    /// It owns the chooser's name on the session bus, through this connection, or there is no
    /// session bus to ask.
    First(Option<Connection>),
    /// Another chooser owns the name.
    Taken,
}

/// Owns [`ui::APP_ID`] on the session bus, as GTK's GApplication registered the GTK chooser,
/// so that a second chooser finds the first and leaves: two would both write the layout
/// document. Without a session bus the chooser runs alone, as GApplication does.
async fn claim(raise: Raise, token: Option<&str>) -> zbus::Result<Claim> {
    let bus = match session(raise).await {
        Ok(bus) => bus,
        Err(err) => {
            tracing::warn!(error = %err, "no session bus: another layout chooser may be open");
            return Ok(Claim::First(None));
        }
    };
    claim_on(bus, token).await
}

/// The session bus, each call bounded: a first chooser that hangs does not hang the next.
/// `raise` is served from the connection's start, so that no call finds the name without the
/// object, or before the connection listens for it.
async fn session(raise: Raise) -> zbus::Result<Connection> {
    zbus::connection::Builder::session()
        .serve_at(PATH, raise)
        .method_timeout(Duration::from_secs(10))
        .build()
        .await
}

async fn claim_on(bus: Connection, token: Option<&str>) -> zbus::Result<Claim> {
    // zbus answers a name another connection owns with NameTaken, not with Exists.
    let flags = RequestNameFlags::DO_NOT_QUEUE;
    match bus.request_name_with_flags(ui::APP_ID, flags).await {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            Ok(Claim::First(Some(bus)))
        }
        Ok(RequestNameReply::InQueue | RequestNameReply::Exists) | Err(zbus::Error::NameTaken) => {
            // The first raises its window with this launch's token.
            let data: HashMap<&str, Variant<'_>> = token
                .map(|token| (TOKEN, Variant::from(Str::from(token))))
                .into_iter()
                .collect();
            let interface = Some("org.freedesktop.Application");
            bus.call_method(Some(ui::APP_ID), PATH, interface, "Activate", &(data,))
                .await?;
            Ok(Claim::Taken)
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raise() -> (Raise, mpsc::Receiver<Option<String>>) {
        let (sender, activations) = mpsc::channel();
        let (ping, _) = make_ping().expect("a ping");
        (Raise { sender, ping }, activations)
    }

    fn first(raise: Raise) -> zbus::Result<Claim> {
        zbus::block_on(async { claim_on(session(raise).await?, None).await })
    }

    fn second(token: Option<&str>) -> zbus::Result<Claim> {
        zbus::block_on(async { claim_on(session(raise().0).await?, token).await })
    }

    /// The bus tests run one at a time: one test's `block_on` would serve another's calls.
    fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
        static BUS: std::sync::Mutex<()> = std::sync::Mutex::new(());
        BUS.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // A second launch is another process: nothing in this one calls `block_on` while it waits.
    // On zbus's default current-thread runtime the call got no answer in 10 s, while the test
    // below, whose two choosers share one runtime, passed.
    #[test]
    #[ignore = "needs a session bus"]
    fn another_process_is_answered_after_the_start_returns() -> zbus::Result<()> {
        let _turn = one_at_a_time();
        let (raise, activations) = raise();
        let bus = zbus::block_on(session(raise))?;
        let name = bus.unique_name().expect("a unique name").to_string();
        let mut child = std::process::Command::new("gdbus")
            .args(["call", "--session", "--timeout", "10", "--dest", &name])
            .args(["--object-path", PATH, "--method"])
            .arg("org.freedesktop.Application.Activate")
            .arg("{'activation-token': <'token'>}")
            .spawn()?;
        let asked = activations.recv_timeout(Duration::from_secs(10));
        if asked.is_err() {
            // Still waiting for its answer, or failed on its own: say which.
            let exited = child.try_wait()?;
            child.kill()?;
            child.wait()?;
            panic!("no activation within 10 s ({asked:?}), gdbus exit: {exited:?}");
        }
        assert_eq!(asked, Ok(Some("token".to_owned())));
        let status = child.wait()?;
        assert!(status.success(), "gdbus: {status}");
        Ok(())
    }

    // These need a session bus of their own: `dbus-run-session -- cargo test -p
    // athanor-layout-chooser -- --ignored`.
    #[test]
    #[ignore = "needs a session bus"]
    fn a_second_chooser_finds_the_name_taken_until_the_first_leaves() -> zbus::Result<()> {
        let _turn = one_at_a_time();
        // A first chooser that hangs: it owns the name and serves no object, so that no call
        // to it is answered.
        let hung = zbus::block_on(Connection::session())?;
        zbus::block_on(hung.request_name(ui::APP_ID))?;
        let (done, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let claim = first(raise().0);
            let _sent = done.send(claim.is_err());
        });
        let failed = outcome.recv_timeout(Duration::from_secs(20));
        assert_eq!(failed, Ok(true), "the second launch gives up");
        zbus::block_on(hung.release_name(ui::APP_ID))?;

        let (raise, activations) = raise();
        let Claim::First(Some(first)) = first(raise)? else {
            panic!("the first chooser does not own the name");
        };
        assert!(matches!(second(Some("token"))?, Claim::Taken));
        // M22f: the second launch hands its token to the first, to be raised with.
        let asked = activations.recv_timeout(Duration::from_secs(5));
        assert_eq!(asked, Ok(Some("token".to_owned())));
        // As the first chooser's exit does, without waiting for the bus to see it disconnect.
        zbus::block_on(first.release_name(ui::APP_ID))?;
        assert!(matches!(second(None)?, Claim::First(Some(_))));
        Ok(())
    }
}
