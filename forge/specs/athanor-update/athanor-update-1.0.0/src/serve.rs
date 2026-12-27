//! `athanor-update serve`: the D-Bus service `os.athanor.Update1` (UT6, UT13). Four acting
//! methods and one read method, no property; only `SetAutomaticSecurityUpdates` takes an
//! argument. The subject polkit judges is the bus
//! sender, never a PID; the caller's session, for the count of other sessions, comes from the
//! bus daemon's credentials for that sender, never from the caller. `State` asks no polkit: the state is not secret, and a reader in a
//! user namespace cannot check the file's owner itself, so the service checks it.
use crate::check::Context;
use crate::requests::{self, Caller, Power, RebootError, Refusal};
use crate::tools::System;
use athanor_bus_api::polkit::check_polkit_auth_zbus;
use athanor_trust_state::ReadError;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zbus::message::Header;
use zbus::{interface, Connection};
use zbus::{ObjectPath, OwnedObjectPath, OwnedVariant};

pub const BUS_NAME: &str = "os.athanor.Update1";
pub const OBJECT_PATH: &str = "/os/athanor/Update1";
const ACTION_ROLLBACK: &str = "os.athanor.update.rollback";
/// The service is D-Bus activated: it leaves after this long without a request.
const IDLE: Duration = Duration::from_secs(60);
/// The journal's `MESSAGE_ID` of a change of the opt-out (ADR-0127 point 15). The ADR names
/// it `automatic-changed` in the `os.athanor.update` namespace; it is no polkit action.
const AUTOMATIC_CHANGED: &str = "d479a5966dcf495db2fa18bf983a72ae";
const JOURNAL_SOCKET: &str = "/run/systemd/journal/socket";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "os.athanor.Update1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    NotAuthorized(String),
    Busy(String),
    NothingDownloaded(String),
    NoPreviousVersion(String),
    Blocked(String),
    Failed(String),
    AlreadyPostponed(String),
    NotSecurityClass(String),
    /// `State`: no state is published yet.
    NoState(String),
    /// `State`: the file is not a root-owned regular file others cannot write.
    Untrusted(String),
    /// `State`: the file could not be read or is not schema 2.
    Unreadable(String),
}

impl From<Refusal> for Error {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotAuthorized => Self::NotAuthorized("not authorized".into()),
            Refusal::Busy => Self::Busy("a check or another request is running".into()),
            Refusal::NothingDownloaded => Self::NothingDownloaded(
                "no update is downloaded; the timer downloads at its next run".into(),
            ),
            Refusal::NoPreviousVersion => {
                Self::NoPreviousVersion("there is no previous version to go back to".into())
            }
            Refusal::Blocked => Self::Blocked("a restart is blocked by an inhibitor".into()),
            Refusal::Failed => Self::Failed(
                "the request failed; the journal of athanor-update.service has the detail".into(),
            ),
            Refusal::AlreadyPostponed => Self::AlreadyPostponed(
                "this security update was postponed once already, or can no longer be".into(),
            ),
            Refusal::NotSecurityClass => {
                Self::NotSecurityClass("the downloaded update is not a security update".into())
            }
        }
    }
}

const LOGIND: &str = "org.freedesktop.login1";
/// Bound on one question to the bus daemon or to logind, asked on the query connection.
const ASK: Duration = Duration::from_secs(2);
/// Bound on the polkit check, which may wait for the user to answer a prompt.
const POLKIT_PROMPT: Duration = Duration::from_secs(300);

/// A reply within `limit`, or an error: a call with no answer must not hold a request for good
/// (issue #1035).
async fn within<T>(
    limit: Duration,
    call: impl std::future::Future<Output = zbus::Result<T>>,
) -> zbus::Result<T> {
    tokio::time::timeout(limit, call)
        .await
        .unwrap_or_else(|_| Err(zbus::Error::Failure("no answer in time".into())))
}

struct Logind<'a>(&'a Connection);

impl Logind<'_> {
    /// A query to logind, bounded by `ASK`. Never a state-changing call: see `Power::reboot`.
    async fn call<B: serde::Serialize + zbus::DynamicType>(
        &self,
        method: &str,
        body: &B,
    ) -> zbus::Result<zbus::Message> {
        within(
            ASK,
            self.0.call_method(
                Some(LOGIND),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                method,
                body,
            ),
        )
        .await
    }

    /// A property of one of logind's objects, read with `org.freedesktop.DBus.Properties.Get`.
    async fn property<T: TryFrom<OwnedVariant, Error = zbus::Error>>(
        &self,
        path: &ObjectPath<'_>,
        interface: &str,
        name: &str,
    ) -> zbus::Result<T> {
        let reply = within(
            ASK,
            self.0.call_method(
                Some(LOGIND),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(interface, name),
            ),
        )
        .await?;
        T::try_from(reply.body().deserialize::<OwnedVariant>()?)
    }
}

/// Session classes that hold nobody's work: they never count as another session (UT6,
/// ADR-0103 D22). Every other class counts, one this list does not name included.
const UNCOUNTED_CLASSES: [&str; 7] = [
    "greeter",
    "lock-screen",
    "background",
    "background-light",
    "manager",
    "manager-early",
    "none",
];

/// One entry of `login1.Manager.ListSessions`: id, uid, user name, seat, object path.
type Session = (String, u32, String, String, OwnedObjectPath);

/// The caller's logind session: the session of the sender's PID as the bus daemon reports it
/// (`GetConnectionCredentials`), else the display session of the uid of the same credentials,
/// as polkit assigns one to a process of a systemd user unit. Never a value the caller supplies.
async fn caller_session(conn: &Connection, sender: &str) -> zbus::Result<OwnedObjectPath> {
    let name = zbus::names::BusName::try_from(sender)?;
    let credentials = within(ASK, async {
        Ok(zbus::fdo::DBusProxy::new(conn)
            .await?
            .get_connection_credentials(name)
            .await?)
    })
    .await?;
    let logind = Logind(conn);
    // PID 0 would name the service's own process to logind.
    if let Some(pid) = credentials.process_id().filter(|pid| *pid != 0) {
        match logind
            .call("GetSessionByPID", &(pid,))
            .await
            .and_then(|reply| reply.body().deserialize::<OwnedObjectPath>())
        {
            Ok(session) => return Ok(session),
            Err(err) => {
                tracing::info!(%err, pid, "the caller's process has no session: its user's display session is used")
            }
        }
    }
    let uid = credentials.unix_user_id().ok_or_else(|| {
        zbus::Error::Failure("the bus daemon reported no uid for the caller".into())
    })?;
    let user: OwnedObjectPath = logind
        .call("GetUser", &(uid,))
        .await?
        .body()
        .deserialize()?;
    let (id, display): (String, OwnedObjectPath) = logind
        .property(&user, "org.freedesktop.login1.User", "Display")
        .await?;
    if id.is_empty() {
        return Err(zbus::Error::Failure(format!(
            "user {uid} has no display session"
        )));
    }
    Ok(display)
}

/// Whether a counting session other than `caller` is open. Any error is the caller's to
/// read as "open": a class that cannot be read is never taken as one that does not count.
/// The one exception is a session logind no longer has: it ended between `ListSessions` and
/// the read of its class, typically an SSH login closing, and is not open.
async fn others_open(conn: &Connection, caller: &ObjectPath<'_>) -> zbus::Result<bool> {
    let logind = Logind(conn);
    let sessions: Vec<Session> = logind
        .call("ListSessions", &())
        .await?
        .body()
        .deserialize()?;
    for (_, _, _, _, path) in sessions
        .iter()
        .filter(|session| session.4.as_str() != caller.as_str())
    {
        match logind
            .property::<String>(path, "org.freedesktop.login1.Session", "Class")
            .await
        {
            Ok(class) if !UNCOUNTED_CLASSES.contains(&class.as_str()) => return Ok(true),
            Ok(_) => {}
            Err(zbus::Error::FDO(err)) if matches!(*err, zbus::fdo::Error::UnknownObject(_)) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

/// The sender of `Apply()`, with its session found once when the request arrives.
struct Sender<'a> {
    conn: &'a Connection,
    name: String,
    session: Option<OwnedObjectPath>,
}

impl<'a> Sender<'a> {
    async fn new(conn: &'a Connection, name: String) -> Sender<'a> {
        let session = match caller_session(conn, &name).await {
            Ok(session) => Some(session),
            Err(err) => {
                tracing::warn!(%err, "the caller's session could not be determined: other sessions are assumed open");
                None
            }
        };
        Sender {
            conn,
            name,
            session,
        }
    }
}

impl Caller for Sender<'_> {
    async fn others_open(&self) -> bool {
        let Some(session) = &self.session else {
            return true;
        };
        match others_open(self.conn, session).await {
            Ok(open) => open,
            Err(err) => {
                tracing::warn!(%err, "logind's sessions could not be counted: other sessions are assumed open");
                true
            }
        }
    }

    async fn authorize(&self, action: &str) -> Result<(), Refusal> {
        polkit(self.conn, &self.name, action).await
    }
}

/// One entry of `login1.Manager.ListInhibitors`: what, who, why, mode, uid, pid.
type Inhibitor = (String, String, String, String, u32, u32);

/// Whether the inhibitors logind listed block a shutdown. A list that could not be had
/// refuses the request as failed: it never goes ahead on a question logind did not answer,
/// and it never claims an inhibitor nobody saw (ADR-0103 D22).
fn blocks_shutdown(listed: zbus::Result<Vec<Inhibitor>>) -> Result<bool, Refusal> {
    match listed {
        Ok(inhibitors) => Ok(inhibitors.iter().any(|(what, _, _, mode, _, _)| {
            mode == "block" && what.split(':').any(|kind| kind == "shutdown")
        })),
        Err(err) => {
            tracing::error!(%err, "logind's inhibitors could not be listed: the request is refused");
            Err(Refusal::Failed)
        }
    }
}

impl Power for Logind<'_> {
    async fn blocked(&self) -> Result<bool, Refusal> {
        blocks_shutdown(
            self.call("ListInhibitors", &())
                .await
                .and_then(|reply| reply.body().deserialize()),
        )
    }

    async fn reboot(&self) -> Result<(), RebootError> {
        // Reboot(interactive = false). Never RebootWithFlags: flag 16 skips the inhibitors.
        // Not bounded by ASK: Reboot changes state, and a reply later than ASK would be reported
        // as a failure while the machine reboots anyway. Only the queries above are bounded.
        match self
            .0
            .call_method(
                Some(LOGIND),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "Reboot",
                &(false,),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "org.freedesktop.login1.BlockedByInhibitorLock" =>
            {
                Err(RebootError::Blocked)
            }
            Err(err) => {
                tracing::error!(%err, "logind refused the reboot");
                Err(RebootError::Failed)
            }
        }
    }
}

/// Counts the requests in flight, so the idle exit never cuts a polkit prompt short.
#[derive(Default)]
struct Activity {
    in_flight: AtomicUsize,
    last: Mutex<Option<Instant>>,
}

struct InFlight(Arc<Activity>);

impl Activity {
    fn enter(self: &Arc<Self>) -> InFlight {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        InFlight(Arc::clone(self))
    }

    fn idle_for(&self, started: Instant) -> Option<Duration> {
        let last = self.last.lock().map(|last| *last).unwrap_or(None);
        (self.in_flight.load(Ordering::SeqCst) == 0).then(|| last.unwrap_or(started).elapsed())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        if let Ok(mut last) = self.0.last.lock() {
            *last = Some(Instant::now());
        }
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Update1 {
    activity: Arc<Activity>,
    /// The query connection: it serves no object, subscribes to no signal and owns no name, so
    /// the replies to the polkit, bus daemon and logind calls are never queued behind the
    /// requests the serving connection delivers (issue #1035).
    query: Connection,
}

/// The unique name the bus daemon stamped on the call: the subject polkit judges.
fn sender_of(header: &Header<'_>) -> Result<String, Error> {
    Ok(header
        .sender()
        .ok_or_else(|| Error::NotAuthorized("the call has no sender".into()))?
        .to_string())
}

async fn polkit(conn: &Connection, sender: &str, action: &str) -> Result<(), Refusal> {
    polkit_within(conn, sender, action, POLKIT_PROMPT).await
}

async fn polkit_within(
    conn: &Connection,
    sender: &str,
    action: &str,
    limit: Duration,
) -> Result<(), Refusal> {
    match tokio::time::timeout(limit, check_polkit_auth_zbus(conn, sender, action, true)).await {
        Ok(Ok(true)) => Ok(()),
        Ok(Ok(false)) => Err(Refusal::NotAuthorized),
        Ok(Err(err)) => {
            tracing::error!(%err, action, "polkit could not be asked");
            Err(Refusal::NotAuthorized)
        }
        Err(_) => {
            tracing::error!(
                action,
                "polkit did not answer in time: the request is refused"
            );
            Err(Refusal::NotAuthorized)
        }
    }
}

async fn uid_of(conn: &Connection, sender: &str) -> Option<u32> {
    let name = zbus::names::BusName::try_from(sender).ok()?;
    within(ASK, async {
        Ok(zbus::fdo::DBusProxy::new(conn)
            .await?
            .get_connection_unix_user(name)
            .await?)
    })
    .await
    .ok()
}

/// The journal entry of a change of the opt-out, in the journal's native protocol: notice
/// priority, the fixed `MESSAGE_ID`, the caller's uid and the new value.
fn automatic_changed_entry(uid: Option<u32>, enabled: bool) -> String {
    let (uid, value) = (
        uid.map_or_else(|| "unknown".to_owned(), |uid| uid.to_string()),
        if enabled { "on" } else { "off" },
    );
    format!("PRIORITY=5\nSYSLOG_IDENTIFIER=athanor-update\nMESSAGE_ID={AUTOMATIC_CHANGED}\nMESSAGE=automatic security updates turned {value} by uid {uid}\nCALLER_UID={uid}\nAUTOMATIC_SECURITY_UPDATES={value}\n")
}

/// Logs a change of the opt-out to the journal with its `MESSAGE_ID`, which stderr cannot
/// carry. Without the journal the line goes to stderr, without the field.
fn log_automatic_changed(uid: Option<u32>, enabled: bool) {
    let entry = automatic_changed_entry(uid, enabled);
    let sent = std::os::unix::net::UnixDatagram::unbound()
        .and_then(|socket| socket.send_to(entry.as_bytes(), JOURNAL_SOCKET));
    if let Err(err) = sent {
        tracing::warn!(%err, ?uid, enabled, message_id = AUTOMATIC_CHANGED, "automatic security updates changed; the journal did not take the entry");
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// The state file at `path`, checked as owned by `owner` (root in the service), returned as
/// the validated document serialised again: never bytes the reader has not parsed.
fn state_json(path: &Path, owner: u32) -> Result<String, Error> {
    let state = athanor_trust_state::read_owned_by(path, owner).map_err(|err| match err {
        ReadError::Missing => Error::NoState("no trust state is published yet".into()),
        ReadError::Untrusted => {
            Error::Untrusted("the trust state file is not a root-owned regular file".into())
        }
        ReadError::Malformed | ReadError::Io(_) => {
            tracing::error!(?err, "the trust state file could not be read");
            Error::Unreadable("the trust state file could not be read".into())
        }
    })?;
    serde_json::to_string(&state).map_err(|err| Error::Unreadable(err.to_string()))
}

impl Update1 {
    /// `State()` on the file at `path` owned by `owner`: an activity, so the idle exit waits.
    fn state_at(&self, path: &Path, owner: u32) -> Result<String, Error> {
        let _in_flight = self.activity.enter();
        state_json(path, owner)
    }
}

#[interface(name = "os.athanor.Update1")]
impl Update1 {
    async fn apply(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let _in_flight = self.activity.enter();
        let caller = Sender::new(&self.query, sender_of(&header)?).await;
        let (tools, store) = (System, crate::store::Store::system());
        let ctx = Context::system(&tools, &store, now());
        Ok(requests::apply(&ctx, &Logind(&self.query), &caller).await?)
    }

    async fn go_back(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let _in_flight = self.activity.enter();
        let sender = sender_of(&header)?;
        polkit(&self.query, &sender, ACTION_ROLLBACK).await?;
        // UT6: the caller's uid at notice. It identifies who asked; polkit already decided.
        let uid = uid_of(&self.query, &sender).await;
        tracing::info!(
            ?uid,
            "going back to the previous version was requested and authorized"
        );
        let (tools, store) = (System, crate::store::Store::system());
        let ctx = Context::system(&tools, &store, now());
        Ok(requests::go_back(&ctx, &Logind(&self.query)).await?)
    }

    /// Postpones the security update that would apply at the next shutdown, once per lineage
    /// (UT13).
    async fn postpone(&self, #[zbus(header)] header: Header<'_>) -> Result<(), Error> {
        let _in_flight = self.activity.enter();
        let sender = sender_of(&header)?;
        polkit(&self.query, &sender, requests::ACTION_POSTPONE).await?;
        // UT6: the caller's uid at notice, read while the caller is still on the bus.
        let uid = uid_of(&self.query, &sender).await;
        let (tools, store) = (System, crate::store::Store::system());
        // Made after the prompt: the budget is judged at the time of the answer.
        let ctx = Context::system(&tools, &store, now());
        let until = requests::postpone(&ctx)?;
        tracing::info!(?uid, until, "the security update was postponed");
        Ok(())
    }

    /// The opt-out of UT13. polkit asks for an administrator every time.
    async fn set_automatic_security_updates(
        &self,
        enabled: bool,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        let _in_flight = self.activity.enter();
        let sender = sender_of(&header)?;
        polkit(&self.query, &sender, requests::ACTION_SET_AUTOMATIC).await?;
        let uid = uid_of(&self.query, &sender).await;
        let (tools, store) = (System, crate::store::Store::system());
        let ctx = Context::system(&tools, &store, now());
        let (changed, result) = requests::set_automatic(&ctx, enabled);
        if changed {
            log_automatic_changed(uid, enabled);
        }
        Ok(result?)
    }

    /// The published trust state (UT7) as JSON, for readers that cannot check its owner.
    async fn state(&self) -> Result<String, Error> {
        self.state_at(Path::new(athanor_trust_state::STATE_PATH), 0)
    }
}

/// Serves until idle, then releases the name and returns; the bus starts it again on demand.
///
/// # Errors
/// The name cannot be owned: the `system.d` policy file is missing, or another owner exists.
pub async fn run() -> zbus::Result<()> {
    let activity = Arc::new(Activity::default());
    let query = zbus::connection::Builder::system().build().await?;
    let conn = zbus::connection::Builder::system()
        .name(BUS_NAME)
        .serve_at(
            OBJECT_PATH,
            Update1 {
                activity: Arc::clone(&activity),
                query,
            },
        )
        .build()
        .await?;
    let started = Instant::now();
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if activity.idle_for(started).is_some_and(|idle| idle >= IDLE) {
            conn.release_name(BUS_NAME).await?;
            // A call that raced the release is answered before leaving.
            if activity.idle_for(started).is_some() {
                return Ok(());
            }
            conn.request_name(BUS_NAME).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::PathBuf;

    fn scratch(test: &str) -> (PathBuf, u32) {
        let dir = std::env::temp_dir().join(format!(
            "athanor-update-serve-{}-{test}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let owner = std::fs::metadata(&dir).expect("meta").uid();
        (dir.join("state.json"), owner)
    }

    fn published(path: &Path) -> athanor_trust_state::State {
        let store = crate::store::Store {
            run: path.parent().expect("dir").into(),
            var: path.parent().expect("dir").join("var"),
        };
        let state: athanor_trust_state::State =
            serde_json::from_str(include_str!("../tests/state-verified.json")).expect("fixture");
        store.publish(&state).expect("publish");
        state
    }

    #[test]
    fn a_change_of_the_opt_out_is_a_journal_entry_with_its_message_id() {
        let entry = automatic_changed_entry(Some(1000), false);
        for field in [
            "PRIORITY=5",
            "MESSAGE_ID=d479a5966dcf495db2fa18bf983a72ae",
            "CALLER_UID=1000",
            "AUTOMATIC_SECURITY_UPDATES=off",
        ] {
            assert!(
                entry.lines().any(|line| line == field),
                "{field} in {entry}"
            );
        }
        assert!(automatic_changed_entry(None, true)
            .lines()
            .any(|line| line == "CALLER_UID=unknown"));
        assert!(
            entry.lines().all(|line| line.contains('=')),
            "one field per line, no multi-line value"
        );
    }

    #[test]
    fn the_refusals_of_postpone_have_their_error_names() {
        use zbus::DBusError;
        assert_eq!(
            Error::from(Refusal::AlreadyPostponed).name().as_str(),
            "os.athanor.Update1.Error.AlreadyPostponed"
        );
        assert_eq!(
            Error::from(Refusal::NotSecurityClass).name().as_str(),
            "os.athanor.Update1.Error.NotSecurityClass"
        );
    }

    #[test]
    fn a_missing_state_is_a_named_error() {
        let (path, owner) = scratch("missing");
        assert!(matches!(state_json(&path, owner), Err(Error::NoState(_))));
    }

    #[test]
    fn a_refused_state_is_a_named_error() {
        let (path, owner) = scratch("refused");
        published(&path);
        assert!(
            matches!(
                state_json(&path, owner.wrapping_add(1)),
                Err(Error::Untrusted(_))
            ),
            "another owner"
        );
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).expect("chmod");
        assert!(
            matches!(state_json(&path, owner), Err(Error::Untrusted(_))),
            "writable by others"
        );
    }

    #[test]
    fn an_unparsable_state_is_a_named_error() {
        let (path, owner) = scratch("malformed");
        std::fs::write(&path, "{\"schema\": 2}").expect("write");
        assert!(matches!(
            state_json(&path, owner),
            Err(Error::Unreadable(_))
        ));
    }

    #[test]
    fn a_valid_state_is_returned_as_the_validated_document() {
        let (path, owner) = scratch("valid");
        let state = published(&path);
        let json = state_json(&path, owner).expect("state");
        assert_eq!(athanor_trust_state::parse(&json), Ok(state));
    }

    fn inhibitor(what: &str, mode: &str) -> Inhibitor {
        (
            what.into(),
            "who".into(),
            "why".into(),
            mode.into(),
            1000,
            4242,
        )
    }

    #[test]
    fn a_failing_inhibitor_query_refuses_as_failed() {
        assert_eq!(
            blocks_shutdown(Err(zbus::Error::Failure("logind did not answer".into()))),
            Err(Refusal::Failed)
        );
    }

    #[test]
    fn only_a_block_inhibitor_on_shutdown_blocks() {
        assert_eq!(blocks_shutdown(Ok(vec![])), Ok(false), "no inhibitor");
        assert_eq!(
            blocks_shutdown(Ok(vec![
                inhibitor("shutdown", "delay"),
                inhibitor("sleep:idle", "block")
            ])),
            Ok(false),
            "delay, or not shutdown"
        );
        assert_eq!(
            blocks_shutdown(Ok(vec![inhibitor("sleep:shutdown", "block")])),
            Ok(true),
            "shutdown among several kinds"
        );
    }

    /// `login1.Manager.ListInhibitors` on a private bus, with a well-formed answer.
    struct Inhibits(Vec<Inhibitor>);

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl Inhibits {
        fn list_inhibitors(&self) -> Vec<Inhibitor> {
            self.0.clone()
        }
    }

    /// The same method answering with a body of the wrong signature.
    struct Garbled;

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl Garbled {
        fn list_inhibitors(&self) -> String {
            "not a list".into()
        }
    }

    async fn ask_logind<I: zbus::object_server::Interface>(
        name: &str,
        logind: Option<I>,
    ) -> Result<bool, Refusal> {
        let bus = crate::goback::tests::Bus::start(name);
        let mut service = None;
        if let Some(logind) = logind {
            let builder = bus
                .builder()
                .name("org.freedesktop.login1")
                .serve_at("/org/freedesktop/login1", logind);
            service = Some(builder.build().await.expect("logind"));
        }
        let client = bus.builder().build().await.expect("client");
        let answer = Logind(&client).blocked().await;
        drop(service);
        answer
    }

    #[tokio::test]
    async fn logind_is_asked_and_its_answer_read() {
        assert_eq!(
            ask_logind(
                "logind-block",
                Some(Inhibits(vec![inhibitor("shutdown", "block")]))
            )
            .await,
            Ok(true)
        );
        assert_eq!(
            ask_logind("logind-none", Some(Inhibits(vec![]))).await,
            Ok(false)
        );
    }

    #[tokio::test]
    async fn an_unreadable_or_missing_logind_refuses_as_failed() {
        assert_eq!(
            ask_logind("logind-garbled", Some(Garbled)).await,
            Err(Refusal::Failed),
            "a reply of the wrong signature"
        );
        assert_eq!(
            ask_logind::<Garbled>("logind-absent", None).await,
            Err(Refusal::Failed),
            "no logind on the bus"
        );
    }

    /// logind on a private bus, as the count of other sessions reads it. Every connection of
    /// a test shares this process's PID, so `GetSessionByPID` answers for the caller.
    #[derive(Clone, Default)]
    struct Seats {
        /// Listed sessions: id and class; a class of `None` has no object, as for a session
        /// that ended after `ListSessions`, and `UNREADABLE` an object whose class read fails.
        sessions: Vec<(&'static str, u32, Option<&'static str>)>,
        /// The session of the caller's process; `None` for a process of a systemd user unit.
        by_pid: Option<&'static str>,
        /// The display session of the caller's user.
        display: Option<&'static str>,
        list_fails: bool,
    }

    fn session_path(id: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(format!("/org/freedesktop/login1/session/s{id}")).expect("path")
    }

    const USER_PATH: &str = "/org/freedesktop/login1/user/u1000";

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl Seats {
        fn list_sessions(&self) -> zbus::fdo::Result<Vec<Session>> {
            if self.list_fails {
                return Err(zbus::fdo::Error::Failed("ListSessions failed".into()));
            }
            Ok(self
                .sessions
                .iter()
                .map(|(id, uid, _)| {
                    (
                        (*id).into(),
                        *uid,
                        format!("user{uid}"),
                        "seat0".into(),
                        session_path(id),
                    )
                })
                .collect())
        }

        #[zbus(name = "GetSessionByPID")]
        fn get_session_by_pid(&self, pid: u32) -> zbus::fdo::Result<OwnedObjectPath> {
            match self.by_pid {
                Some(id) if pid == std::process::id() => Ok(session_path(id)),
                _ => Err(zbus::fdo::Error::Failed("no session for this PID".into())),
            }
        }

        fn get_user(&self, _uid: u32) -> OwnedObjectPath {
            OwnedObjectPath::try_from(USER_PATH).expect("path")
        }
    }

    struct SessionObject(&'static str);

    const UNREADABLE: &str = "unreadable";

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl SessionObject {
        #[zbus(property)]
        fn class(&self) -> zbus::fdo::Result<String> {
            if self.0 == UNREADABLE {
                return Err(zbus::fdo::Error::AccessDenied(
                    "the class cannot be read".into(),
                ));
            }
            Ok(self.0.into())
        }
    }

    struct UserObject(Option<&'static str>);

    #[zbus::interface(name = "org.freedesktop.login1.User")]
    impl UserObject {
        #[zbus(property)]
        fn display(&self) -> (String, OwnedObjectPath) {
            // logind's answer for a user without a display session: an empty id and "/".
            self.0.map_or_else(
                || (String::new(), OwnedObjectPath::try_from("/").expect("path")),
                |id| (id.into(), session_path(id)),
            )
        }
    }

    /// The first count of `Apply()` for a caller on `seats`, through the bus daemon's
    /// credentials of the caller's unique name, as the service makes it.
    async fn count(name: &str, seats: Seats) -> bool {
        let bus = crate::goback::tests::Bus::start(name);
        let mut builder = bus
            .builder()
            .name(LOGIND)
            .serve_at("/org/freedesktop/login1", seats.clone());
        for (id, _, class) in &seats.sessions {
            if let Some(class) = class {
                builder = builder.serve_at(session_path(id), SessionObject(class));
            }
        }
        let logind = builder
            .serve_at(USER_PATH, UserObject(seats.display))
            .build()
            .await
            .expect("logind");
        let client = bus.builder().build().await.expect("client");
        let sender = client.unique_name().expect("unique name").to_string();
        let open = Sender::new(&client, sender).await.others_open().await;
        drop(logind);
        open
    }

    fn alone() -> Seats {
        Seats {
            sessions: vec![("2", 1000, Some("user"))],
            by_pid: Some("2"),
            display: None,
            list_fails: false,
        }
    }

    #[tokio::test]
    async fn the_caller_alone_counts_no_other_session() {
        assert!(!count("count-alone", alone()).await);
    }

    #[tokio::test]
    async fn a_user_unit_caller_resolves_to_its_display_session() {
        assert!(
            !count(
                "count-user-unit",
                Seats {
                    by_pid: None,
                    display: Some("2"),
                    ..alone()
                }
            )
            .await
        );
    }

    #[tokio::test]
    async fn another_session_counts_whatever_its_uid() {
        let other_user = Seats {
            sessions: vec![("2", 1000, Some("user")), ("3", 1001, Some("user"))],
            ..alone()
        };
        assert!(
            count("count-other-user", other_user).await,
            "another user behind a fast user switch"
        );
        let same_user = Seats {
            sessions: vec![("2", 1000, Some("user")), ("c1", 1000, Some("user"))],
            ..alone()
        };
        assert!(
            count("count-same-user", same_user).await,
            "a second session of the caller's own user"
        );
    }

    #[tokio::test]
    async fn only_uncounted_classes_count_no_other_session() {
        let mut sessions = vec![("2", 1000, Some("user"))];
        sessions.extend(
            UNCOUNTED_CLASSES
                .iter()
                .zip(["g", "l", "b", "bl", "m", "me", "n"])
                .map(|(class, id)| (id, 0, Some(*class))),
        );
        assert!(
            !count(
                "count-uncounted",
                Seats {
                    sessions,
                    ..alone()
                }
            )
            .await
        );
    }

    #[tokio::test]
    async fn every_other_class_counts_an_unknown_one_included() {
        for class in [
            "user",
            "user-early",
            "user-incomplete",
            "user-light",
            "a-class-logind-adds-later",
        ] {
            let seats = Seats {
                sessions: vec![("2", 1000, Some("user")), ("3", 1001, Some(class))],
                ..alone()
            };
            assert!(
                count(&format!("count-class-{class}"), seats).await,
                "{class}"
            );
        }
    }

    #[tokio::test]
    async fn a_session_that_ended_during_the_count_does_not_count() {
        let ended = Seats {
            sessions: vec![("2", 1000, Some("user")), ("3", 1000, None)],
            ..alone()
        };
        assert!(
            !count("count-ended", ended).await,
            "only the caller is left"
        );
        let ended_then_open = Seats {
            sessions: vec![
                ("2", 1000, Some("user")),
                ("3", 1000, None),
                ("4", 1001, Some("user")),
            ],
            ..alone()
        };
        assert!(
            count("count-ended-then-open", ended_then_open).await,
            "the sessions after it are still counted"
        );
    }

    #[tokio::test]
    async fn the_count_fails_closed() {
        assert!(
            count(
                "count-list-fails",
                Seats {
                    list_fails: true,
                    ..alone()
                }
            )
            .await,
            "ListSessions failing"
        );
        assert!(
            count(
                "count-unreadable",
                Seats {
                    sessions: vec![("2", 1000, Some("user")), ("3", 1001, Some(UNREADABLE))],
                    ..alone()
                }
            )
            .await,
            "a class that cannot be read"
        );
        assert!(
            count(
                "count-undetermined",
                Seats {
                    by_pid: None,
                    ..alone()
                }
            )
            .await,
            "a caller without a session"
        );
    }

    /// polkit answering every check with an error, not a "no".
    struct BrokenPolkit;

    #[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
    impl BrokenPolkit {
        fn check_authorization(
            &self,
            _subject: (String, std::collections::HashMap<String, OwnedVariant>),
            _action: String,
            _details: std::collections::HashMap<String, String>,
            _flags: u32,
            _cancellation: String,
        ) -> zbus::fdo::Result<(bool, bool, std::collections::HashMap<String, String>)> {
            Err(zbus::fdo::Error::Failed("polkit failed".into()))
        }
    }

    #[tokio::test]
    async fn a_polkit_that_errs_or_is_absent_does_not_authorize() {
        for (name, broken) in [("polkit-errs", true), ("polkit-absent", false)] {
            let bus = crate::goback::tests::Bus::start(name);
            let mut service = None;
            if broken {
                let builder = bus
                    .builder()
                    .name("org.freedesktop.PolicyKit1")
                    .serve_at("/org/freedesktop/PolicyKit1/Authority", BrokenPolkit);
                service = Some(builder.build().await.expect("polkit"));
            }
            let client = bus.builder().build().await.expect("client");
            let caller = Sender {
                conn: &client,
                name: client.unique_name().expect("unique name").to_string(),
                session: None,
            };
            assert_eq!(
                caller.authorize(requests::ACTION_APPLY).await,
                Err(Refusal::NotAuthorized),
                "{name}"
            );
            drop(service);
        }
    }

    /// polkit that never answers.
    struct SilentPolkit;

    #[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
    impl SilentPolkit {
        async fn check_authorization(
            &self,
            _subject: (String, std::collections::HashMap<String, OwnedVariant>),
            _action: String,
            _details: std::collections::HashMap<String, String>,
            _flags: u32,
            _cancellation: String,
        ) -> zbus::fdo::Result<(bool, bool, std::collections::HashMap<String, String>)> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn a_polkit_that_never_answers_refuses_the_request() {
        let bus = crate::goback::tests::Bus::start("polkit-silent");
        let _polkit = bus
            .builder()
            .name("org.freedesktop.PolicyKit1")
            .serve_at("/org/freedesktop/PolicyKit1/Authority", SilentPolkit)
            .build()
            .await
            .expect("polkit");
        let client = bus.builder().build().await.expect("client");
        let sender = client.unique_name().expect("unique name").to_string();
        let refused = polkit_within(
            &client,
            &sender,
            requests::ACTION_APPLY,
            Duration::from_millis(300),
        )
        .await;
        assert_eq!(refused, Err(Refusal::NotAuthorized));
    }

    /// polkit recording each action and its flags, and answering every check with a "no".
    #[derive(Clone, Default)]
    struct RecordingPolkit(Arc<Mutex<Vec<(String, u32)>>>);

    #[zbus::interface(name = "org.freedesktop.PolicyKit1.Authority")]
    impl RecordingPolkit {
        fn check_authorization(
            &self,
            _subject: (String, std::collections::HashMap<String, OwnedVariant>),
            action: String,
            _details: std::collections::HashMap<String, String>,
            flags: u32,
            _cancellation: String,
        ) -> (bool, bool, std::collections::HashMap<String, String>) {
            self.0.lock().expect("lock").push((action, flags));
            (false, false, std::collections::HashMap::new())
        }
    }

    #[tokio::test]
    async fn each_request_asks_polkit_for_its_own_action_with_a_prompt() {
        let bus = crate::goback::tests::Bus::start("polkit-actions");
        let polkit = RecordingPolkit::default();
        let _polkit = bus
            .builder()
            .name("org.freedesktop.PolicyKit1")
            .serve_at("/org/freedesktop/PolicyKit1/Authority", polkit.clone())
            .build()
            .await
            .expect("polkit");
        let query = bus.builder().build().await.expect("query");
        let service = bus
            .builder()
            .serve_at(
                OBJECT_PATH,
                Update1 {
                    activity: Arc::new(Activity::default()),
                    query,
                },
            )
            .build()
            .await
            .expect("service");
        let client = bus.builder().build().await.expect("client");
        let destination = service.unique_name().expect("unique name").to_owned();
        let not_authorized = |reply: zbus::Result<zbus::Message>| matches!(reply, Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == "os.athanor.Update1.Error.NotAuthorized");
        assert!(not_authorized(
            client
                .call_method(
                    Some(&destination),
                    OBJECT_PATH,
                    Some(BUS_NAME),
                    "Postpone",
                    &()
                )
                .await
        ));
        assert!(not_authorized(
            client
                .call_method(
                    Some(&destination),
                    OBJECT_PATH,
                    Some(BUS_NAME),
                    "SetAutomaticSecurityUpdates",
                    &(true,)
                )
                .await
        ));
        assert!(not_authorized(
            client
                .call_method(
                    Some(&destination),
                    OBJECT_PATH,
                    Some(BUS_NAME),
                    "GoBack",
                    &()
                )
                .await
        ));
        // 1 is AllowUserInteraction: the user is asked, not refused outright.
        let asked = polkit.0.lock().expect("lock").clone();
        assert_eq!(
            asked,
            [
                (requests::ACTION_POSTPONE.to_owned(), 1),
                (requests::ACTION_SET_AUTOMATIC.to_owned(), 1),
                (ACTION_ROLLBACK.to_owned(), 1)
            ]
        );
        assert_eq!(
            [
                requests::ACTION_POSTPONE,
                requests::ACTION_SET_AUTOMATIC,
                ACTION_ROLLBACK
            ],
            [
                "os.athanor.update.postpone",
                "os.athanor.update.set-automatic",
                "os.athanor.update.rollback"
            ]
        );
    }

    #[test]
    fn an_activity_is_busy_until_its_call_ends() {
        let activity = Arc::new(Activity::default());
        let started = Instant::now();
        {
            let _in_flight = activity.enter();
            assert_eq!(activity.idle_for(started), None, "busy while the call runs");
        }
        assert!(
            activity.idle_for(started).is_some_and(|idle| idle < IDLE),
            "idle again, counted from the call"
        );
    }

    #[tokio::test]
    async fn a_state_call_leaves_the_service_idle_afterwards() {
        let (path, owner) = scratch("activity");
        published(&path);
        let bus = crate::goback::tests::Bus::start("state-idle");
        let query = bus.builder().build().await.expect("query");
        let service = Update1 {
            activity: Arc::new(Activity::default()),
            query,
        };
        let long_ago = Instant::now()
            .checked_sub(IDLE * 2)
            .expect("the clock has run for two idle periods");
        assert!(
            service
                .activity
                .idle_for(long_ago)
                .is_some_and(|idle| idle >= IDLE),
            "idle before the call"
        );
        assert!(service.state_at(&path, owner).is_ok());
        assert!(
            service
                .activity
                .idle_for(long_ago)
                .is_some_and(|idle| idle < IDLE),
            "idle again, counted from the call"
        );
    }
}
