//! `athanor-update-notify`: the user side of updates until the shield exists
//! (docs/architecture/doc_update_trust.md, UT11). It reads the state file, sends
//! notifications, and calls `Apply()`, `GoBack()` and `Postpone()`. Nothing else.
mod i18n;
mod notices;
mod sandbox;
mod text;

use futures_util::StreamExt as _;
use notices::{Notice, Notices, Request, Sent};
use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;
use zbus::Variant;
use zbus::{Connection, MatchRule, MessageStream};

const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";
const UPDATE: &str = "os.athanor.Update1";
const UPDATE_PATH: &str = "/os/athanor/Update1";
// ponytail: the file changes a few times a day and is 1 kB; a poll is enough. Watch the
// directory with inotify if a surface ever needs the change within a second.
const POLL: Duration = Duration::from_secs(30);

async fn send(session: &Connection, notice: &Notice) -> zbus::Result<(u32, String)> {
    let action_pairs = text::actions(notice);
    let actions: Vec<&str> = action_pairs
        .iter()
        .flat_map(|(id, label)| [*id, label.as_str()])
        .collect();
    let (summary, body) = match notice {
        Notice::Ready { .. } => (text::ready_summary(), text::ready_body()),
        Notice::Security { until: None, .. } | Notice::SecurityApplies { .. } => {
            (text::security_title(), text::security_body())
        }
        Notice::Security {
            until: Some(until), ..
        } => (
            text::security_title(),
            text::postponed_until(&text::format_time(*until)),
        ),
        Notice::Running {
            version,
            build_time,
            ..
        } => {
            let date = jiff::Timestamp::from_second(*build_time)
                .map(|time| time.strftime("%Y-%m-%d").to_string())
                .unwrap_or_default();
            // The version comes from a world-readable file: plain text, stripped, truncated.
            let body = text::running_body(&athanor_trust_state::display(version), &date);
            (text::running_summary(), body)
        }
    };
    // The owner is read before the call, so the id returned is tied to the server asked.
    let owner = zbus::fdo::DBusProxy::new(session)
        .await?
        .get_name_owner(zbus::names::BusName::try_from(SERVER)?)
        .await?
        .to_string();
    let hints: HashMap<&str, Variant<'_>> = HashMap::from([
        ("urgency", Variant::U8(1)),
        ("resident", Variant::Bool(true)),
    ]);
    let reply = session
        .call_method(
            Some(SERVER),
            SERVER_PATH,
            Some(SERVER),
            "Notify",
            &(
                "Athanor",
                0u32,
                "software-update-available-symbolic",
                summary.as_str(),
                body.as_str(),
                actions,
                hints,
                0i32,
            ),
        )
        .await?;
    Ok((reply.body().deserialize::<u32>()?, owner))
}

/// Whether `send` failed because no notification server owns its name, before or during the call.
fn server_absent(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::FDO(err) => matches!(
            **err,
            zbus::fdo::Error::NameHasNoOwner(_) | zbus::fdo::Error::ServiceUnknown(_)
        ),
        zbus::Error::MethodError(name, _, _) => {
            matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.NameHasNoOwner"
                    | "org.freedesktop.DBus.Error.ServiceUnknown"
            )
        }
        _ => false,
    }
}

// ponytail: a refused request is logged, not shown. Add a notification for it once UT13 words
// a refusal text (Task 10's `refusal_words` in the shield is the model).
async fn request(system: &Connection, request: Request) {
    let method = match request {
        Request::Apply => "Apply",
        Request::GoBack => "GoBack",
        Request::Postpone => "Postpone",
    };
    if let Err(err) = system
        .call_method(Some(UPDATE), UPDATE_PATH, Some(UPDATE), method, &())
        .await
    {
        tracing::warn!(%err, method, "the request was refused");
    }
}

async fn run(state_dir: &Path) -> zbus::Result<()> {
    let (session, system) = (Connection::session().await?, Connection::system().await?);
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(SERVER)
        .member("ActionInvoked")
        .path(SERVER_PATH)
        .build()?;
    let mut invoked = MessageStream::for_match_rule(rule, &session, None).await?;
    let mut notices = Notices::new(notices::announced(state_dir));
    let mut poll = tokio::time::interval(POLL);
    let mut unreadable: Option<athanor_trust_state::ReadError> = None;
    let mut serverless = false;
    loop {
        tokio::select! {
            _ = poll.tick() => {
                let state = match athanor_trust_state::read() {
                    Ok(state) => {
                        unreadable = None;
                        state
                    }
                    Err(err) => {
                        // Once per kind of failure: the poll repeats it every tick.
                        if unreadable.as_ref() != Some(&err) {
                            tracing::warn!(error = ?err, "the trust state cannot be read; no update is offered");
                            unreadable = Some(err);
                        }
                        continue;
                    }
                };
                let seen = notices::seen_booted(state_dir);
                if let Some(notice) = notices.due(&state, seen.as_deref()) {
                    match send(&session, &notice).await {
                        Ok((id, server)) => {
                            serverless = false;
                            match &notice {
                                Notice::Ready { digest } | Notice::Security { digest, .. } | Notice::SecurityApplies { digest } => {
                                    tracing::info!(%digest, "update offered");
                                    if let Err(err) = notices::record_announced(state_dir, digest) {
                                        tracing::warn!(%err, "the announced digest was not recorded; it is offered once per session");
                                    }
                                }
                                Notice::Running { digest, version, .. } => {
                                    tracing::info!(%digest, version = %athanor_trust_state::display(version), "running version announced");
                                }
                            }
                            notices.sent.insert(id, Sent { server, notice });
                        }
                        Err(err) if server_absent(&err) => {
                            // The server starts after us at login: the notice waits for it, and
                            // nothing is recorded, so the booted digest stays unseen and a
                            // running-version notice survives. Only absence is retried: a server
                            // that answers with an error may have shown the notice already.
                            if !serverless {
                                tracing::warn!(%err, "no notification server yet; the notice is sent when one appears");
                                serverless = true;
                            }
                            notices.withdraw(&notice);
                            continue;
                        }
                        Err(err) => tracing::warn!(%err, "the notification was not sent"),
                    }
                }
                if seen.as_deref() != Some(state.booted.digest.as_str()) {
                    if let Err(err) = notices::record_booted(state_dir, &state.booted.digest) {
                        tracing::warn!(%err, "the booted digest was not recorded");
                    }
                }
            }
            Some(Ok(message)) = invoked.next() => {
                let header = message.header();
                let (Some(sender), Ok((id, action))) = (header.sender(), message.body().deserialize::<(u32, String)>()) else { continue };
                if let Some(wanted) = notices.invoked(sender.as_str(), id, &action) {
                    request(&system, wanted).await;
                }
            }
        }
    }
}

fn main() -> ExitCode {
    athanor_unit::panic::install();
    athanor_unit::journal::init();
    i18n::init();
    // The sandbox comes first, while the process has one thread; the runtime is single-threaded too.
    let confined = sandbox::state_dir().and_then(|dir| {
        let grant = athanor_unit::dirs::owned_dir(&dir)?;
        athanor_unit::sandbox::ensure_single_threaded()?;
        athanor_unit::sandbox::restrict(
            &[Path::new("/usr"), Path::new("/run/athanor-update")],
            &[grant],
        )?;
        Ok(dir)
    });
    let state_dir = match confined {
        Ok(dir) => dir,
        Err(err) => {
            tracing::error!(%err, "refusing to run unconfined");
            return ExitCode::FAILURE;
        }
    };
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
    match runtime.block_on(run(&state_dir)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(%err, "the session or system bus is not reachable");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::server_absent;

    #[test]
    fn only_a_missing_server_is_absent() {
        // `GetNameOwner` fails through `fdo::Error`, which `?` turns into `zbus::Error::FDO`.
        assert!(server_absent(
            &zbus::fdo::Error::NameHasNoOwner("no owner".into()).into()
        ));
        assert!(server_absent(
            &zbus::fdo::Error::ServiceUnknown("gone".into()).into()
        ));
        assert!(!server_absent(
            &zbus::fdo::Error::Failed("the server refused".into()).into()
        ));
        assert!(!server_absent(&zbus::Error::InputOutput(
            std::io::Error::other("timed out").into()
        )));
    }
}
