//! One connection, the daemon's objects, then its names (doc_bar.md BR1). The names are
//! requested last and without queueing: when another process owns one (a second daemon, or
//! the cosmic-notifications and cosmic-panel that owned them before the switch of stage 2),
//! the start fails at once instead of waiting in line.
//!
//! That one connection serves every object and owns both names. Three more connections serve
//! nothing: the query connection to the session bus, which the watcher and the bar's admission
//! ask, the admission's connection to the system bus ([`crate::sender`]), and the connection to
//! the system bus on which do not disturb hears of resume and of a new time zone
//! ([`crate::clock`]).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zbus::connection::Builder;
use zbus::fdo::RequestNameFlags;
use zbus::Connection;

use crate::clock::{self, Alarm, Wake};
use crate::dnd::Dnd;
use crate::history::History;
use crate::notifications::{self, DndBody, Notifications, Private, Shared, State};
use crate::rules::{Rules, Watch};
use crate::sender::BarUnit;
use crate::watcher::{self, Watcher};

/// The well-known name of the notifications server, which the private interface shares.
pub const NOTIFICATIONS_NAME: &str = "org.freedesktop.Notifications";
/// The object of `org.freedesktop.Notifications`.
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
/// The object of `os.athanor.Notifications1`.
pub const PRIVATE_PATH: &str = athanor_bus_api::notifications1::PATH;
/// The well-known name of the StatusNotifier watcher.
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
/// The object of `org.kde.StatusNotifierWatcher`.
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// What [`start`] needs besides the two connection builders.
pub struct Config {
    /// `$XDG_STATE_HOME/athanor/shelld`: the do-not-disturb state (NC6).
    pub state_dir: PathBuf,
    /// `$XDG_CONFIG_HOME/athanor/notifications`: the rules and settings (NC5).
    pub config_dir: PathBuf,
    /// The address of the system bus the bar's admission asks (BR1), and where logind and
    /// timedated are heard (NC6); `None` is the system's own. Not reachable at start, the
    /// private interface refuses every caller until it is, and do not disturb is evaluated
    /// again only at its own times and when the clock is set.
    pub system_address: Option<String>,
}

/// A started daemon: the serving connection, which must be kept alive, and why it must stop.
pub struct Running {
    /// The serving connection.
    pub connection: Connection,
    /// Answers, once, when the daemon can no longer serve as it should and must end with a
    /// failure, for systemd to start it again: the rules' directory was removed or moved away,
    /// or its watch failed ([`Watch::changed`]).
    pub stop: tokio::sync::oneshot::Receiver<String>,
    /// What the objects share.
    state: Shared,
}

impl Running {
    /// Writes what the history's file still lacks: the daemon is about to end (NC3).
    pub fn save_history(&self) {
        notifications::save_history(&self.state);
    }
}

/// `query` builds the second connection, the one the watcher asks the bus through (issue #1035).
///
/// Reads the do-not-disturb state, the rules and the history, evaluates do not disturb, builds the
/// query connection and the bar's admission, then builds the serving connection from `builder` with
/// the three objects, subscribes to name owner changes ([`watcher::follow_owners`]), which also
/// forget a sender's identity, watches the rules' directory ([`Watch`]), starts the
/// do-not-disturb driver ([`drive_dnd`]), requests [`NOTIFICATIONS_NAME`] and [`WATCHER_NAME`]
/// without queueing, and starts the history's writer ([`write_history`]); a refused name aborts
/// those tasks, so the connection closes and releases a name already taken. A watch that cannot be set up is logged: the rules
/// then apply as read at start. A watch that ends later is [`Running::stop`].
///
/// # Errors
///
/// When the do-not-disturb alarm cannot be created, a connection cannot be built, the
/// subscription fails, or a name is already owned (`zbus::Error::NameTaken`).
pub async fn start(
    builder: Builder<'_>,
    query: Builder<'_>,
    config: Config,
) -> zbus::Result<Running> {
    let dnd = Dnd::load(config.state_dir.clone(), jiff::Timestamp::now());
    let rules = Rules::load(config.config_dir.clone());
    let history = History::load(
        config.state_dir.clone(),
        jiff::Timestamp::now(),
        rules.global().retention,
    );
    let state = Arc::new(Mutex::new(State::new(history, dnd, rules)));
    // In effect before the first call, not when the driver first runs.
    let (_, dnd, _) = notifications::evaluate_dnd(&state);
    let alarm = Alarm::new().map_err(|err| {
        zbus::Error::Failure(format!("cannot create the do-not-disturb alarm: {err}"))
    })?;
    let query = query.build().await?;
    let bar = Arc::new(BarUnit::new(&query, config.system_address.clone()).await?);
    let conn = builder
        .serve_at(
            NOTIFICATIONS_PATH,
            Notifications {
                state: Arc::clone(&state),
                callers: Arc::clone(&bar),
            },
        )
        .serve_at(
            PRIVATE_PATH,
            Private {
                state: Arc::clone(&state),
                bar,
            },
        )
        .serve_at(WATCHER_PATH, Watcher::new(query))
        .build()
        .await?;
    let senders = Arc::clone(&state);
    let follower = watcher::follow_owners(&conn, move |name| {
        notifications::forget_sender(&senders, name);
    })
    .await?;
    // The driver and the watch emit signals, so they start once there is a connection to emit on.
    let driver = drive_dnd(
        alarm,
        config.system_address,
        Arc::clone(&state),
        conn.clone(),
        dnd,
    );
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let watch = watch_rules(&config.config_dir, Arc::clone(&state), conn.clone(), stop);
    for name in [NOTIFICATIONS_NAME, WATCHER_NAME] {
        if let Err(err) = conn
            .request_name_with_flags(name, RequestNameFlags::DO_NOT_QUEUE)
            .await
        {
            // Each task holds a clone of the connection: abort them, so the connection closes
            // and the bus releases any name already taken (#1727).
            follower.abort();
            driver.abort();
            if let Some(watch) = watch {
                watch.abort();
            }
            return Err(err);
        }
    }
    // Only the daemon that owns the names writes: one refused them would replace the owner's file,
    // or remove the temporary one the owner is writing.
    notifications::remove_history_leftovers(&state);
    write_history(Arc::clone(&state));
    Ok(Running {
        connection: conn,
        stop: stopped,
        state,
    })
}

/// Writes the history's file as [`notifications::keep_history`] says, at each change and as entries
/// grow old, for as long as the daemon runs.
fn write_history(state: Shared) {
    tokio::spawn(async move {
        loop {
            let (wait, wake) = notifications::keep_history(&state);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = wake.notified() => {}
            }
        }
    });
}

/// Reads a rule file again once it changes on disk (NC5), for as long as the daemon runs; `None`,
/// with one journal line, when the directory cannot be watched at start. When the watch ends,
/// the directory removed or moved away or the watch unreadable, one journal line at error and
/// `stop` answers.
fn watch_rules(
    dir: &std::path::Path,
    state: Shared,
    conn: Connection,
    stop: tokio::sync::oneshot::Sender<String>,
) -> Option<tokio::task::JoinHandle<()>> {
    let mut watch = match Watch::new(dir) {
        Ok(watch) => watch,
        Err(err) => {
            tracing::warn!(dir = %dir.display(), error = %err, "cannot watch the notification rules: a hand edit applies after a restart");
            return None;
        }
    };
    Some(tokio::spawn(async move {
        loop {
            match watch.changed().await {
                Ok(changes) => {
                    for changed in &changes {
                        notifications::rules_changed(&state, &conn, changed).await;
                    }
                }
                Err(err) => {
                    let why = format!("the watch of the notification rules ended: {err}");
                    tracing::error!("{why}: stopping, for systemd to start the daemon again");
                    // The receiver is gone only when nothing waits on the daemon's end.
                    stop.send(why).ok();
                    return;
                }
            }
        }
    }))
}

/// Evaluates do not disturb at once, then again at each time it names, when the wall clock is
/// set, when it is asked to ([`State`]'s `wake`, by a call that changes it, a change of the global
/// settings and the bar leaving the bus), on resume and on a new time zone ([`hear_system`]); for
/// as long as the daemon runs. Each evaluation that gives another state than `published`, the one
/// the clients have, is sent to them on `conn` (NC8's `DoNotDisturbChanged`): here alone, so once
/// per change.
/// An alarm that cannot be armed is logged and the driver waits for the next request; one that
/// cannot be read is logged and not used again.
fn drive_dnd(
    alarm: Alarm,
    system_address: Option<String>,
    state: Shared,
    conn: Connection,
    mut published: DndBody,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let (_, _, wake) = notifications::evaluate_dnd(&state);
        // Its own task, so that a system bus that never answers cannot keep the alarm unarmed.
        let _heard = AbortOnDrop(tokio::spawn(hear_system(
            system_address,
            Arc::clone(&wake),
        )));
        // An alarm that cannot be read is dropped for good, so that a broken one never spins.
        let mut alarm = Some(alarm);
        loop {
            let (next, dnd, _) = notifications::evaluate_dnd(&state);
            if dnd != published {
                notifications::emit_dnd_changed(&conn, &state, &dnd).await;
                published = dnd;
            }
            let armed = alarm.as_ref().is_some_and(|alarm| match alarm.arm(next) {
                Ok(()) => true,
                Err(err) => {
                    tracing::warn!(error = %err, "cannot arm the do-not-disturb alarm");
                    false
                }
            });
            tokio::select! {
                woke = wait(alarm.as_ref()), if armed => match woke {
                    Ok(Wake::Due | Wake::ClockSet) => {}
                    Err(err) => {
                        tracing::warn!(error = %err, "cannot read the do-not-disturb alarm: do not disturb follows the clock no more");
                        alarm = None;
                    }
                },
                () = wake.notified() => {}
            }
        }
    })
}

/// Hears resume and a new time zone on the system bus at `address`, or the system's own
/// ([`clock::watch_system`]), notifying `wake` at each. Connecting and subscribing share the
/// bound of [`crate::sender::ASK`]; when that fails at start, one journal line and nothing more.
/// When the subscriptions end, as when the bus drops the connection, they are made once more,
/// with an evaluation, since an event may have been missed; when they end again, or cannot be
/// made, one journal line, and the other events still apply.
async fn hear_system(address: Option<String>, wake: Arc<tokio::sync::Notify>) {
    for attempt in 0..2 {
        let heard = crate::sender::bounded(async {
            let system = crate::sender::connect(address.as_deref())
                .await
                .map_err(|err| format!("no system bus: {err}"))?;
            let task = clock::watch_system(&system, Arc::clone(&wake))
                .await
                .map_err(|err| format!("cannot subscribe: {err}"))?;
            Ok((system, AbortOnDrop(task)))
        })
        .await;
        let (_system, mut task) = match heard {
            Ok(heard) => heard,
            Err(err) => {
                tracing::warn!(error = %err, "cannot hear resume or a new time zone: do not disturb follows them at its next change");
                return;
            }
        };
        if attempt > 0 {
            wake.notify_one();
        }
        if (&mut task.0).await.is_err() {
            return;
        }
    }
    tracing::warn!("logind and timedated are no longer heard: do not disturb follows resume and a new time zone at its next change");
}

/// [`Alarm::wait`] on `alarm`; never ready without one.
async fn wait(alarm: Option<&Alarm>) -> std::io::Result<Wake> {
    match alarm {
        Some(alarm) => alarm.wait().await,
        None => std::future::pending().await,
    }
}

/// A task that ends with its owner: the driver's watch of the system bus ends when the driver
/// does.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
