//! One connection, the daemon's objects, then its names (doc_bar.md BR1). The names are
//! requested last and without queueing: when another process owns one (a second daemon, or
//! the cosmic-notifications and cosmic-panel that owned them before the switch of stage 2),
//! the start fails at once instead of waiting in line.
//!
//! That one connection serves every object and owns both names. Two more connections serve
//! nothing: the query connection to the session bus, which the watcher and the bar's admission
//! ask, and the admission's connection to the system bus ([`crate::sender`]).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zbus::connection::Builder;
use zbus::fdo::RequestNameFlags;
use zbus::Connection;

use crate::dnd;
use crate::notifications::{self, Notifications, Private, Shared, State};
use crate::rules::{Rules, Watch};
use crate::sender::BarUnit;
use crate::store::Store;
use crate::watcher::{self, Watcher};

/// The well-known name of the notifications server, which the private interface shares.
pub const NOTIFICATIONS_NAME: &str = "org.freedesktop.Notifications";
/// The object of `org.freedesktop.Notifications`.
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
/// The object of `os.athanor.Notifications1`.
pub const PRIVATE_PATH: &str = "/os/athanor/Notifications1";
/// The well-known name of the StatusNotifier watcher.
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
/// The object of `org.kde.StatusNotifierWatcher`.
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

/// What [`start`] needs besides the two connection builders.
pub struct Config {
    /// `$XDG_STATE_HOME/athanor/shelld`: the do-not-disturb switch.
    pub state_dir: PathBuf,
    /// `$XDG_CONFIG_HOME/athanor/notifications`: the rules and settings (NC5).
    pub config_dir: PathBuf,
    /// The address of the system bus the bar's admission asks (BR1); `None` is the system's
    /// own. Not reachable at start, the private interface refuses every caller until it is.
    pub system_address: Option<String>,
}

/// `query` builds the second connection, the one the watcher asks the bus through (issue #1035).
///
/// Reads the do-not-disturb switch and the rules, builds the query connection and the bar's
/// admission, then builds the serving connection from `builder` with the three objects,
/// subscribes to name owner changes ([`watcher::follow_owners`]), which also forget a sender's
/// identity, watches the rules' directory ([`Watch`]), and requests [`NOTIFICATIONS_NAME`] and
/// [`WATCHER_NAME`] without queueing; a refused name aborts the follower and the watch, so the
/// connection closes and releases a name already taken. A watch that cannot be set up is logged:
/// the rules then apply as read at start. Returns the serving connection, which must be kept
/// alive.
///
/// # Errors
///
/// When the switch cannot be read, a connection cannot be built, the subscription fails, or a
/// name is already owned (`zbus::Error::NameTaken`).
pub async fn start(
    builder: Builder<'_>,
    query: Builder<'_>,
    config: Config,
) -> zbus::Result<Connection> {
    let dnd = dnd::load(&config.state_dir).map_err(|err| {
        zbus::Error::Failure(format!("cannot read the do-not-disturb switch: {err}"))
    })?;
    let rules = Rules::load(config.config_dir.clone());
    let state = Arc::new(Mutex::new(State::new(
        Store::new(dnd),
        config.state_dir,
        rules,
    )));
    let query = query.build().await?;
    let bar = Arc::new(BarUnit::new(&query, config.system_address).await?);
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
    let watch = watch_rules(&config.config_dir, state);
    for name in [NOTIFICATIONS_NAME, WATCHER_NAME] {
        if let Err(err) = conn
            .request_name_with_flags(name, RequestNameFlags::DO_NOT_QUEUE)
            .await
        {
            // The task holds a clone of the connection: abort it, so the connection closes
            // and the bus releases any name already taken (#1727).
            follower.abort();
            if let Some(watch) = watch {
                watch.abort();
            }
            return Err(err);
        }
    }
    Ok(conn)
}

/// Reads a rule file again once it changes on disk (NC5), for as long as the daemon runs; `None`,
/// with one journal line, when the directory cannot be watched. A failed read of the watch ends
/// it with one journal line: the rules then stay as last read.
fn watch_rules(dir: &std::path::Path, state: Shared) -> Option<tokio::task::JoinHandle<()>> {
    let watch = match Watch::new(dir) {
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
                        notifications::rules_changed(&state, changed);
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "the watch of the notification rules ended: a hand edit applies after a restart");
                    return;
                }
            }
        }
    }))
}
