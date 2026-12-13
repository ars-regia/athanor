//! `athanor-resolver`: the D-Bus activated system service `os.athanor.Resolver1`, which applies
//! the computer's resolver choice (docs/architecture/doc_settings.md SE9, decision 9). One method,
//! `Set(s choice, s address, s tls_name)`, under the polkit action of the same name; it writes
//! or removes one systemd-resolved drop-in and asks systemd to reload systemd-resolved.
mod apply;
mod choice;

use athanor_bus_api::polkit::check_polkit_auth_zbus;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;
use tokio::sync::Mutex;
use zbus::fdo::Error;
use zbus::message::Header;
use zbus::{interface, Connection};

const BUS_NAME: &str = "os.athanor.Resolver1";
const OBJECT_PATH: &str = "/os/athanor/Resolver1";
/// The only directory the unit may write (`ReadWritePaths=`).
const DROP_INS: &str = "/etc/systemd/resolved.conf.d";
/// Bound on the polkit check, which may wait for the administrator to answer a prompt.
const POLKIT_PROMPT: Duration = Duration::from_secs(300);
/// Bound on systemd's answer to `ReloadUnit`, which queues the job and returns.
const RELOAD: Duration = Duration::from_secs(10);

/// polkit and systemd, reached over the query connection for one caller.
struct Bus<'a> {
    query: &'a Connection,
    sender: &'a str,
}

impl apply::System for Bus<'_> {
    async fn authorize(&self) -> Result<(), Error> {
        match tokio::time::timeout(
            POLKIT_PROMPT,
            check_polkit_auth_zbus(self.query, self.sender, "os.athanor.resolver.set", true),
        )
        .await
        {
            Ok(Ok(true)) => Ok(()),
            Ok(Ok(false)) => Err(Error::AccessDenied("not authorized".into())),
            Ok(Err(err)) => {
                tracing::error!(%err, "polkit could not be asked: the request is refused");
                Err(Error::AccessDenied("polkit could not be asked".into()))
            }
            Err(_) => {
                tracing::error!("polkit did not answer in time: the request is refused");
                Err(Error::AccessDenied("polkit did not answer in time".into()))
            }
        }
    }

    async fn reload(&self) -> Result<(), String> {
        // ReloadUnit, never a signal: a SIGHUP to systemd-resolve's process needs CAP_KILL.
        let call = self.query.call_method(
            Some("org.freedesktop.systemd1"),
            "/org/freedesktop/systemd1",
            Some("org.freedesktop.systemd1.Manager"),
            "ReloadUnit",
            &("systemd-resolved.service", "replace"),
        );
        match tokio::time::timeout(RELOAD, call).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(err)) => Err(err.to_string()),
            Err(_) => Err("systemd did not answer in time".into()),
        }
    }
}

struct Resolver1 {
    /// The query connection: it serves no object and owns no name, so polkit's and systemd's
    /// replies are never queued behind the requests the serving connection delivers (#1035).
    query: Connection,
    lock: Mutex<()>,
}

#[interface(name = "os.athanor.Resolver1")]
impl Resolver1 {
    /// Applies `choice`: `quad9`, `cloudflare`, `network`, or `custom` with an IP address and a
    /// TLS name. Errors: `InvalidArgs`, `AccessDenied` (polkit), `Failed` (the write or the reload).
    async fn set(
        &self,
        choice: String,
        address: String,
        tls_name: String,
        #[zbus(header)] header: Header<'_>,
    ) -> zbus::fdo::Result<()> {
        let sender = header
            .sender()
            .ok_or_else(|| Error::AccessDenied("the call has no sender".into()))?
            .to_string();
        let bus = Bus {
            query: &self.query,
            sender: &sender,
        };
        apply::set(
            &bus,
            &self.lock,
            Path::new(DROP_INS),
            &choice,
            &address,
            &tls_name,
        )
        .await?;
        tracing::info!(choice, address, tls_name, "the resolver choice was applied");
        Ok(())
    }
}

/// Serves until stopped (decision D-9: no idle exit).
async fn serve() -> zbus::Result<()> {
    let query = zbus::connection::Builder::system().build().await?;
    let _serving = zbus::connection::Builder::system()
        .name(BUS_NAME)
        .serve_at(
            OBJECT_PATH,
            Resolver1 {
                query,
                lock: Mutex::new(()),
            },
        )
        .build()
        .await?;
    std::future::pending().await
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    athanor_unit::journal::init();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            tracing::error!(%err, "cannot start the runtime");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(%err, "cannot serve {BUS_NAME}");
            ExitCode::FAILURE
        }
    }
}
