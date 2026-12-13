//! `athanor-resolver`: the D-Bus activated system service `os.athanor.Resolver1`, which applies
//! the computer's resolver choice (docs/architecture/doc_settings.md SE9, decision 9). One method,
//! `Set(s choice, s address, s tls_name)`, under the polkit action of the same name; it writes
//! or removes one systemd-resolved drop-in and asks systemd to reload systemd-resolved.
mod apply;
mod choice;

use athanor_bus_api::polkit::check_polkit_auth_zbus;
use futures_util::{Stream, StreamExt as _};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;
use tokio::sync::Mutex;
use zbus::fdo::Error;
use zbus::message::Header;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};
use zbus::{interface, Connection, MatchRule, MessageStream};

const BUS_NAME: &str = "os.athanor.Resolver1";
const OBJECT_PATH: &str = "/os/athanor/Resolver1";
/// The only directory the unit may write (`ReadWritePaths=`).
const DROP_INS: &str = "/etc/systemd/resolved.conf.d";
/// Bound on the polkit check, which may wait for the administrator to answer a prompt.
const POLKIT_PROMPT: Duration = Duration::from_secs(300);
/// Bound on the reload of systemd-resolved, from `ReloadUnit` to the end of its job.
const RELOAD: Duration = Duration::from_secs(10);
const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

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
        match tokio::time::timeout(RELOAD, reload_resolved(self.query)).await {
            Ok(result) => result,
            Err(_) => Err("the reload of systemd-resolved did not end in time".into()),
        }
    }
}

/// Asks systemd to reload systemd-resolved and waits for the job to end. ReloadUnit, never a
/// signal: a SIGHUP to systemd-resolve's process needs CAP_KILL.
async fn reload_resolved(query: &Connection) -> Result<(), String> {
    let error = |err: zbus::Error| err.to_string();
    // Opened before the call, so the job cannot end unseen between the reply and the wait; the
    // bus delivers only systemd's own signals to it.
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(SYSTEMD)
        .and_then(|rule| rule.path(SYSTEMD_PATH))
        .and_then(|rule| rule.interface(MANAGER))
        .and_then(|rule| rule.member("JobRemoved"))
        .map_err(error)?
        .build();
    let removed = MessageStream::for_match_rule(rule, query, None)
        .await
        .map_err(error)?;
    let reply = query
        .call_method(
            Some(SYSTEMD),
            SYSTEMD_PATH,
            Some(MANAGER),
            "ReloadUnit",
            &("systemd-resolved.service", "replace"),
        )
        .await
        .map_err(error)?;
    let job: OwnedObjectPath = reply.body().deserialize().map_err(error)?;
    // JobRemoved(u id, o job, s unit, s result); a signal of another shape is not a job's end.
    let removed = removed.filter_map(|message| async move {
        let (_, job, _, result): (u32, OwnedObjectPath, String, String) =
            message.ok()?.body().deserialize().ok()?;
        Some((job, result))
    });
    job_result(removed, &job).await
}

/// The result of `job` among the jobs systemd reports removed, as (job path, result): `done`
/// alone is success; a failed, timed-out or cancelled job, or a stream that ends, is not.
async fn job_result(
    removed: impl Stream<Item = (OwnedObjectPath, String)>,
    job: &ObjectPath<'_>,
) -> Result<(), String> {
    let mut removed = std::pin::pin!(removed);
    while let Some((path, result)) = removed.next().await {
        if path.as_str() == job.as_str() {
            if result == "done" {
                return Ok(());
            }
            return Err(format!(
                "the reload job of systemd-resolved ended with {result}"
            ));
        }
    }
    Err("the bus closed before the reload job of systemd-resolved ended".to_owned())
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
    // systemd emits JobRemoved only while a client is subscribed; this one stays (D-9).
    query
        .call_method(Some(SYSTEMD), SYSTEMD_PATH, Some(MANAGER), "Subscribe", &())
        .await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(text).expect("an object path")
    }

    /// `job_result` for the job `/org/freedesktop/systemd1/job/7` over `removed`.
    fn outcome(removed: &[(&str, &str)]) -> Result<(), String> {
        let removed: Vec<_> = removed
            .iter()
            .map(|(job, result)| (path(job), (*result).to_owned()))
            .collect();
        let job = path("/org/freedesktop/systemd1/job/7");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(job_result(futures_util::stream::iter(removed), &job))
    }

    const OTHER: &str = "/org/freedesktop/systemd1/job/6";
    const JOB: &str = "/org/freedesktop/systemd1/job/7";

    #[test]
    fn the_reload_job_done_is_success_whatever_other_jobs_ended_before_it() {
        assert_eq!(outcome(&[(OTHER, "failed"), (JOB, "done")]), Ok(()));
    }

    #[test]
    fn every_other_result_of_the_reload_job_is_a_failure() {
        for result in ["failed", "timeout", "canceled", "dependency", "skipped"] {
            assert!(outcome(&[(OTHER, "done"), (JOB, result)]).is_err(), "{result}");
        }
    }

    #[test]
    fn a_stream_that_ends_before_the_reload_job_is_a_failure() {
        assert!(outcome(&[]).is_err());
        assert!(outcome(&[(OTHER, "done")]).is_err());
    }
}
