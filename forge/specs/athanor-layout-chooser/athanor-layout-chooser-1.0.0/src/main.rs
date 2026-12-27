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
use athanor_style::appearance::Appearance;
use calloop::ping::{make_ping, Ping};
use zbus::blocking::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::{OwnedValue, Str, Value};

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
    let _bus = match claim(raise, token.as_deref()) {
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
    match athanor_sal::driver::run_with(chooser, pinged) {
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
    fn activate(&self, platform_data: HashMap<String, OwnedValue>) {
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
fn claim(raise: Raise, token: Option<&str>) -> zbus::Result<Claim> {
    let bus = match session(raise) {
        Ok(bus) => bus,
        Err(err) => {
            tracing::warn!(error = %err, "no session bus: another layout chooser may be open");
            return Ok(Claim::First(None));
        }
    };
    claim_on(bus, token)
}

/// The session bus, each call bounded: a first chooser that hangs does not hang the next.
/// `raise` is served from the connection's start, so that no call finds the name without the
/// object, or before the connection listens for it.
fn session(raise: Raise) -> zbus::Result<Connection> {
    zbus::blocking::connection::Builder::session()?
        .serve_at(PATH, raise)?
        .method_timeout(Duration::from_secs(10))
        .build()
}

fn claim_on(bus: Connection, token: Option<&str>) -> zbus::Result<Claim> {
    // zbus answers a name another connection owns with NameTaken, not with Exists.
    match bus.request_name_with_flags(ui::APP_ID, RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            Ok(Claim::First(Some(bus)))
        }
        Ok(RequestNameReply::InQueue | RequestNameReply::Exists) | Err(zbus::Error::NameTaken) => {
            // The first raises its window with this launch's token.
            let data: HashMap<&str, Value<'_>> = token
                .map(|token| (TOKEN, Value::from(Str::from(token))))
                .into_iter()
                .collect();
            let interface = Some("org.freedesktop.Application");
            bus.call_method(Some(ui::APP_ID), PATH, interface, "Activate", &(data,))?;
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
        claim_on(session(raise)?, None)
    }

    fn second(token: Option<&str>) -> zbus::Result<Claim> {
        claim_on(session(raise().0)?, token)
    }

    // It needs a session bus of its own: `dbus-run-session -- cargo test -p
    // athanor-layout-chooser -- --ignored`.
    #[test]
    #[ignore = "needs a session bus"]
    fn a_second_chooser_finds_the_name_taken_until_the_first_leaves() -> zbus::Result<()> {
        // A first chooser that hangs: it owns the name and serves no object, so that no call
        // to it is answered.
        let hung = Connection::session()?;
        hung.request_name(ui::APP_ID)?;
        let (done, outcome) = mpsc::channel();
        std::thread::spawn(move || {
            let claim = first(raise().0);
            let _sent = done.send(claim.is_err());
        });
        let failed = outcome.recv_timeout(Duration::from_secs(20));
        assert_eq!(failed, Ok(true), "the second launch gives up");
        hung.release_name(ui::APP_ID)?;

        let (raise, activations) = raise();
        let Claim::First(Some(first)) = first(raise)? else {
            panic!("the first chooser does not own the name");
        };
        assert!(matches!(second(Some("token"))?, Claim::Taken));
        // M22f: the second launch hands its token to the first, to be raised with.
        let asked = activations.recv_timeout(Duration::from_secs(5));
        assert_eq!(asked, Ok(Some("token".to_owned())));
        // As the first chooser's exit does, without waiting for the bus to see it disconnect.
        first.release_name(ui::APP_ID)?;
        assert!(matches!(second(None)?, Claim::First(Some(_))));
        Ok(())
    }

    #[test]
    #[ignore = "needs a session bus"]
    fn a_call_that_arrives_as_the_name_is_taken_is_answered() -> zbus::Result<()> {
        for round in 0..300 {
            let caller = zbus::blocking::connection::Builder::session()?
                .method_timeout(Duration::from_secs(3))
                .build()?;
            let (done, outcome) = mpsc::channel();
            // It calls until a chooser owns the name, and so arrives with it.
            std::thread::spawn(move || loop {
                let data = HashMap::<&str, Value<'_>>::new();
                let interface = Some("org.freedesktop.Application");
                match caller.call_method(Some(ui::APP_ID), PATH, interface, "Activate", &(data,)) {
                    Err(zbus::Error::MethodError(name, _, _))
                        if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" => {}
                    reply => {
                        let _sent = done.send(reply.map(drop));
                        return;
                    }
                }
            });
            let Claim::First(Some(first)) = first(raise().0)? else {
                panic!("round {round}: the name is not free");
            };
            let answered = outcome.recv_timeout(Duration::from_secs(10));
            assert!(
                matches!(answered, Ok(Ok(()))),
                "round {round}: {answered:?}"
            );
            first.release_name(ui::APP_ID)?;
        }
        Ok(())
    }
}
