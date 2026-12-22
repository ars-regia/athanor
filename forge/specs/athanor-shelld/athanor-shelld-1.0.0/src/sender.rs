//! Who may call `os.athanor.Notifications1` (doc_bar.md BR1, doc_notification_center.md NC8):
//! the main process of a unit the called method admits ([`Caller`]), as
//! `athanor_unit::bus_caller::admit` checks it, asked of the bus and of systemd and never read
//! from `/proc` (issue #1047). The same questions prove the identity of
//! a notification's sender (doc_notification_center.md NC4, [`crate::identity`]). Every question
//! goes on connections that serve nothing, subscribe to nothing and own no name, so a handler can
//! await them (#1035).

use std::future::Future;
use std::time::Duration;

use athanor_unit::bus_caller::{self, OnBus, Service};
use tokio::sync::Mutex;

use crate::identity::{self, Identity};
use zbus::fdo::DBusProxy;
use zbus::proxy::CacheProperties;
use zbus::Connection;

/// The bar's unit and the executable of its one `ExecStart`.
pub const BAR: Service<'static> = Service {
    unit: "athanor-bar.service",
    exec: "/usr/bin/athanor-bar",
};

/// Settings' unit and the executable of its one `ExecStart`.
pub const SETTINGS: Service<'static> = Service {
    unit: "athanor-settings.service",
    exec: "/usr/bin/athanor-settings",
};

/// A unit `os.athanor.Notifications1` answers. The control center and the lock are not among
/// them yet: NC8 admits each with its own client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller {
    /// [`BAR`].
    Bar,
    /// [`SETTINGS`].
    Settings,
}

impl Caller {
    /// The unit and the executable its main process must run.
    #[must_use]
    pub fn service(self) -> Service<'static> {
        match self {
            Caller::Bar => BAR,
            Caller::Settings => SETTINGS,
        }
    }
}

/// Bound on a whole admission or identity lookup, every question to the bus and to both systemds
/// included.
pub const ASK: Duration = Duration::from_secs(2);

/// A connection to the system bus that serves nothing: at `address` if given, else at the
/// fixed socket, never at an address from the environment.
pub(crate) async fn connect(address: Option<&str>) -> zbus::Result<Connection> {
    match address {
        Some(address) => zbus::connection::Builder::address(address).build().await,
        None => bus_caller::system_bus().build().await,
    }
}

/// Admits a caller of `os.athanor.Notifications1` only when it is the main process of a
/// [`Caller`] the method allows, and proves a sender's identity, asking the session bus, the
/// user's systemd and the system's systemd.
pub struct BarUnit {
    /// The session bus's own interface, on the query connection, with no property cache.
    bus: DBusProxy<'static>,
    /// The query connection, where the user's systemd is asked.
    session: Connection,
    /// Where the system bus is; `None` is the system's own.
    address: Option<String>,
    /// Built at start if the bus answers within `ASK`, else on the first admission that
    /// finds it missing or closed. Never replaced by anything unverified.
    system: Mutex<Option<Connection>>,
}

impl BarUnit {
    /// Asks on `query`, a session bus connection that serves nothing, and on a system bus
    /// connection of its own, built here under `ASK`. Without one the user's systemd cannot
    /// be verified and every caller is refused, until a later admission builds it.
    ///
    /// # Errors
    ///
    /// Only when the proxy to the session bus cannot be built on `query`; a system bus that
    /// fails or does not answer is logged and is not an error.
    pub async fn new(query: &Connection, address: Option<String>) -> zbus::Result<BarUnit> {
        let bus = DBusProxy::builder(query)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let system = match tokio::time::timeout(ASK, connect(address.as_deref())).await {
            Ok(Ok(system)) => Some(system),
            Ok(Err(err)) => {
                tracing::error!(error = %err, "no system bus: the private interface refuses every caller until it answers");
                None
            }
            Err(_) => {
                tracing::error!("the system bus did not answer in time: the private interface refuses every caller until it does");
                None
            }
        };
        Ok(BarUnit {
            bus,
            session: query.clone(),
            address,
            system: Mutex::new(system),
        })
    }

    /// Which of `allowed` `peer` is the main process of; the error says which check refused it.
    /// The unit systemd names only chooses the client to check: `bus_caller::admit` then runs
    /// every check against that one. The whole admission, a reconnection to the system bus
    /// included, is bound by `ASK`.
    pub async fn admit(&self, peer: &str, allowed: &[Caller]) -> Result<Caller, String> {
        bounded(async {
            let system = self.system().await?;
            let questions = self.questions(&system);
            let unit = bus_caller::verified_unit(&questions, peer).await?;
            let client = allowed
                .iter()
                .copied()
                .find(|client| client.service().unit == unit)
                .ok_or_else(|| format!("{unit} may not call this method"))?;
            bus_caller::admit(&questions, peer, client.service()).await?;
            Ok(client)
        })
        .await
    }

    /// `peer`'s identity (NC4, [`identity::identify`]), bound by `ASK` as an admission is; an
    /// error leaves the sender unproven, and its caller does not keep it.
    pub async fn identity(&self, peer: &str) -> Result<Identity, String> {
        bounded(async {
            let system = self.system().await?;
            identity::identify(&self.questions(&system), peer).await
        })
        .await
    }

    /// The system bus connection, built again when it is missing or closed.
    async fn system(&self) -> Result<Connection, String> {
        let mut slot = self.system.lock().await;
        if slot.as_ref().is_none_or(Connection::is_closed) {
            let system = connect(self.address.as_deref())
                .await
                .map_err(|err| format!("no system bus to verify the user's systemd: {err}"))?;
            *slot = Some(system);
        }
        slot.clone()
            .ok_or_else(|| "no system bus to verify the user's systemd".into())
    }

    /// The questions, asked on the query connection and on `system`.
    fn questions<'a>(&'a self, system: &'a Connection) -> OnBus<'a> {
        OnBus {
            bus: &self.bus,
            session: &self.session,
            system,
        }
    }
}

/// `question`'s answer within `ASK`, else an error that says the bus or systemd did not answer.
pub async fn bounded<T>(question: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    match tokio::time::timeout(ASK, question).await {
        Ok(answer) => answer,
        Err(_) => Err("the bus or systemd did not answer in time".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_question_that_never_answers_ends_within_the_bound() {
        let started = std::time::Instant::now();
        let answer = bounded(std::future::pending::<Result<(), String>>()).await;
        assert!(answer.is_err_and(|e| e.contains("did not answer in time")));
        assert!(started.elapsed() < ASK + Duration::from_secs(1));
    }
}
