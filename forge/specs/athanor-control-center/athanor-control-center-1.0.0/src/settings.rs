//! The start of Settings from the footer (CC4).

use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;

use athanor_sulphur_client::Client;
use glib::prelude::ToVariant;

use crate::i18n::{tr, tr_with};

/// Athanor's Settings, since cosmic-settings-daemon, which COSMIC Settings' pages call, left
/// (doc_session_daemons.md SD22 step 8).
const SETTINGS: &str = "os.athanor.Settings.desktop";

/// Starts Settings with the activation token of the press.
pub async fn open(client: Option<Rc<Client>>, token: Option<String>) {
    let app = gio_unix::DesktopAppInfo::new(SETTINGS);
    settle(start(client, app, token).await, notify_failure).await;
}

async fn start(
    client: Option<Rc<Client>>,
    app: Option<gio_unix::DesktopAppInfo>,
    token: Option<String>,
) -> Result<(), String> {
    let client = client.ok_or("no compositor client")?;
    let app = app.ok_or_else(|| format!("{SETTINGS} is not installed"))?;
    let started = client.launch(&app, token.as_deref()).await;
    started.map(|_| ()).map_err(|error| error.to_string())
}

/// Says on screen, through `notify`, that Settings did not start: the panel is closed by then.
async fn settle<N: Future<Output = ()>>(
    started: Result<(), String>,
    notify: impl FnOnce(String) -> N,
) {
    if let Err(error) = started {
        tracing::warn!(error, "Settings did not start");
        notify(tr("Settings")).await;
    }
}

/// The dock's notification of an application that did not start.
async fn notify_failure(name: String) {
    let bus = match gio::bus_get_future(gio::BusType::Session).await {
        Ok(bus) => bus,
        Err(error) => {
            tracing::error!(%error, "no session bus; the failure is only in the journal");
            return;
        }
    };
    let parameters = (
        "Athanor",
        0u32,
        "dialog-error",
        tr_with("{name} could not start", "name", &name),
        tr("The reason is in the system journal."),
        Vec::<String>::new(),
        HashMap::<String, glib::Variant>::new(),
        -1i32,
    )
        .to_variant();
    let sent = bus
        .call_future(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    if let Err(error) = sent {
        tracing::error!(%error, "the failure notification was not shown");
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn a_settings_that_does_not_start_is_said_on_screen() {
        glib::MainContext::new().block_on(async {
            let said = &RefCell::new(Vec::new());
            let say = |name: String| async move { said.borrow_mut().push(name) };
            settle(Ok(()), say).await;
            assert!(said.borrow().is_empty());
            settle(start(None, None, None).await, say).await;
            assert_eq!(*said.borrow(), ["Settings"]);
        });
    }
}
