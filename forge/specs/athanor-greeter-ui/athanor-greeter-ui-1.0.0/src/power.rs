//! The three logind calls behind the greeter's power buttons. They are also the only
//! three methods athanor-greeter-client's D-Bus filter lets through.

use std::future::Future;
use std::time::Duration;

use zbus::proxy;

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
pub trait Logind {
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
}

/// How long logind and the bus may take to answer a request, before the person is told.
const ANSWER: Duration = Duration::from_secs(5);

/// What a power button asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    /// The suspend button.
    Suspend,
    /// The restart button.
    Restart,
    /// The shut down button.
    ShutDown,
}

/// Why a power request did not succeed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// logind refused it, or the bus did not carry it.
    Refused,
    /// No answer in [`ANSWER`]: logind may still act on it.
    NoAnswer,
}

/// Asks logind for `which` over the bus that `connect` reaches.
pub async fn request(
    which: Power,
    connect: impl Future<Output = zbus::Result<zbus::Connection>>,
) -> Result<(), Failure> {
    let call = async {
        let connection = connect.await?;
        let proxy = LogindProxy::new(&connection).await?;
        match which {
            Power::Suspend => proxy.suspend(true).await,
            Power::Restart => proxy.reboot(true).await,
            Power::ShutDown => proxy.power_off(true).await,
        }
    };
    match tokio::time::timeout(ANSWER, call).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => {
            tracing::error!(%error, request = ?which, "logind refused the power request");
            Err(Failure::Refused)
        }
        Err(_) => {
            tracing::error!(request = ?which, "logind did not answer the power request");
            Err(Failure::NoAnswer)
        }
    }
}
