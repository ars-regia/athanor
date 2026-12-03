//! One connection, the daemon's objects, then its names (doc_bar.md BR1). The names are
//! requested last and without queueing: when another process owns one (a second daemon, or
//! the cosmic-notifications and cosmic-panel that owned them before the switch of stage 2),
//! the start fails at once instead of waiting in line.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use zbus::connection::Builder;
use zbus::fdo::RequestNameFlags;
use zbus::Connection;

use crate::dnd;
use crate::notifications::{Notifications, Private, State};
use crate::sender::BarUnit;
use crate::store::Store;
use crate::watcher::{self, Watcher};

pub const NOTIFICATIONS_NAME: &str = "org.freedesktop.Notifications";
pub const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
pub const PRIVATE_PATH: &str = "/os/athanor/Notifications1";
pub const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
pub const WATCHER_PATH: &str = "/StatusNotifierWatcher";

pub struct Config {
    /// `$XDG_STATE_HOME/athanor/shelld`: the do-not-disturb switch.
    pub state_dir: PathBuf,
    /// The address of the system bus the bar's admission asks (BR1); `None` is the system's
    /// own. Not reachable at start, the private interface refuses every caller until it is.
    pub system_address: Option<String>,
}

/// `query` builds the second connection, the one the watcher asks the bus through (issue #1035).
pub async fn start(
    builder: Builder<'_>,
    query: Builder<'_>,
    config: Config,
) -> zbus::Result<Connection> {
    let dnd = dnd::load(&config.state_dir).map_err(|err| {
        zbus::Error::Failure(format!("cannot read the do-not-disturb switch: {err}"))
    })?;
    let state = Arc::new(Mutex::new(State::new(Store::new(dnd), config.state_dir)));
    let query = query.build().await?;
    let bar = BarUnit::new(&query, config.system_address).await?;
    let conn = builder
        .serve_at(
            NOTIFICATIONS_PATH,
            Notifications {
                state: Arc::clone(&state),
            },
        )
        .serve_at(
            PRIVATE_PATH,
            Private {
                state,
                bar,
            },
        )
        .serve_at(WATCHER_PATH, Watcher::new(query))
        .build()
        .await?;
    let follower = watcher::follow_owners(&conn).await?;
    for name in [NOTIFICATIONS_NAME, WATCHER_NAME] {
        if let Err(err) = conn
            .request_name_with_flags(name, RequestNameFlags::DO_NOT_QUEUE)
            .await
        {
            // The task holds a clone of the connection: abort it, so the connection closes
            // and the bus releases any name already taken (#1727).
            follower.abort();
            return Err(err);
        }
    }
    Ok(conn)
}
