//! `os.athanor.Switcher1` at `/os/athanor/Switcher1` (doc_overview.md OV20): `Next()` and
//! `Previous()`, without arguments, returning nothing. Any peer of the session bus may call;
//! a call can only show the switcher on the user's own screen (OV26). A method hands its call
//! to the surfaces and returns: it awaits nothing. Without the compositor's grant every call is
//! answered with an error, which the caller logs (failure behaviour of section 8).

use tokio::sync::mpsc::{error::TrySendError, Sender};
use zbus::{connection, fdo, interface, Connection};

use crate::logic::Call;

pub const NAME: &str = "os.athanor.Switcher1";
pub const PATH: &str = "/os/athanor/Switcher1";

/// The calls queued for the surfaces at most: past it, while the main thread is behind, a call
/// is dropped.
pub const CALLS: usize = 16;

struct Switcher {
    calls: Sender<Call>,
    /// `Err` with the globals the compositor does not grant.
    grant: Result<(), String>,
    /// The queue was full at the last call: the drop was logged.
    full: bool,
}

#[interface(name = "os.athanor.Switcher1")]
impl Switcher {
    fn next(&mut self) -> fdo::Result<()> {
        self.call(Call::Next)
    }

    fn previous(&mut self) -> fdo::Result<()> {
        self.call(Call::Previous)
    }
}

impl Switcher {
    fn call(&mut self, call: Call) -> fdo::Result<()> {
        if let Err(missing) = &self.grant {
            return Err(fdo::Error::Failed(format!(
                "the compositor does not grant the window switcher {missing}"
            )));
        }
        match self.calls.try_send(call) {
            Ok(()) => self.full = false,
            Err(TrySendError::Full(_)) => {
                if !std::mem::replace(&mut self.full, true) {
                    tracing::warn!(
                        limit = CALLS,
                        "the switcher is behind; calls are dropped until it catches up"
                    );
                }
            }
            Err(TrySendError::Closed(_)) => {
                tracing::error!(?call, "the switcher's surfaces stopped; the call is lost");
                return Err(fdo::Error::Failed("the window switcher stopped".into()));
            }
        }
        Ok(())
    }
}

/// Serves `os.athanor.Switcher1` and takes its name, which a second instance cannot
/// (`zbus::Error::NameTaken`). The connection must live as long as the service.
pub async fn serve(calls: Sender<Call>, grant: Result<(), String>) -> zbus::Result<Connection> {
    let switcher = Switcher {
        calls,
        grant,
        full: false,
    };
    // The builder requests the name with DoNotQueue: taken, the build fails.
    connection::Builder::session()
        .serve_at(PATH, switcher)
        .name(NAME)
        .build()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn switcher(
        capacity: usize,
        grant: Result<(), String>,
    ) -> (Switcher, tokio::sync::mpsc::Receiver<Call>) {
        let (calls, rx) = tokio::sync::mpsc::channel(capacity);
        (
            Switcher {
                calls,
                grant,
                full: false,
            },
            rx,
        )
    }

    #[test]
    fn a_call_reaches_the_surfaces_and_a_full_queue_drops_it() {
        let (mut s, mut rx) = switcher(1, Ok(()));
        assert!(s.next().is_ok());
        assert!(s.previous().is_ok(), "dropped, not refused");
        assert!(s.full);
        assert_eq!(rx.try_recv(), Ok(Call::Next));
        assert!(rx.try_recv().is_err());
        drop(rx);
        assert!(s.next().is_err(), "the surfaces stopped");
    }

    #[test]
    fn without_the_grant_every_call_is_an_error_naming_the_global() {
        let (mut s, mut rx) = switcher(4, Err("athanor_toplevel_actions_v1".into()));
        let Err(fdo::Error::Failed(text)) = s.next() else {
            panic!("refused");
        };
        assert!(text.contains("athanor_toplevel_actions_v1"));
        assert!(s.previous().is_err());
        assert!(rx.try_recv().is_err(), "nothing reaches the surfaces");
    }
}
