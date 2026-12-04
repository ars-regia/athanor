//! What a tile and its menu do (doc_launcher.md, LA7 and LA8). Every application starts
//! through the compositor client, behind a security context of its own (BR2); a failed start
//! fails closed: a notification names it and the error is logged at err priority (LA10).

use std::collections::HashMap;
use std::rc::Rc;

use athanor_layout::favorites;
use athanor_library::groups;
use athanor_library::menu::{self, Choice};
use athanor_sal::driver::Shell;
use athanor_sal::{Kind, Side, Ui, WidgetId};
use athanor_sulphur_client::Client;
use gio::glib;
use gio::prelude::*;

use super::{Change, Library, Menu};
use crate::i18n::{tr, tr_with};

impl Library {
    /// Starts application `app`, records it in the launcher's usage (LA3) with the query that
    /// found it, and hides the library.
    pub(super) fn open(&mut self, shell: &mut Shell, app: usize) {
        self.start(shell, app, None);
    }

    fn start(&mut self, shell: &mut Shell, app: usize, action: Option<String>) {
        let Some(id) = self.apps.get(app).map(|app| app.entry.id.clone()) else {
            return;
        };
        let query = self.query(shell);
        self.hide(shell);
        let Some(info) = gio_unix::DesktopAppInfo::new(&id) else {
            tracing::error!(id, "the application's desktop entry is gone");
            return;
        };
        let Some(client) = self.client.clone() else {
            tracing::error!(id, "no compositor client; the application cannot start");
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.usage.record(&query, &format!("app:{id}"), now);
        if let Err(err) = self.usage.save(&self.usage_path) {
            tracing::warn!(error = %err, path = %self.usage_path.display(), "usage was not saved");
        }
        glib::spawn_future_local(launch(client, info, action));
    }

    /// Opens the menu of application `app` beside its tile.
    pub(super) fn open_menu(&mut self, shell: &mut Shell, app: usize) {
        let (Some(surface), Some(tile)) = (self.shown, self.tile_of(app)) else {
            return;
        };
        let Some(id) = self.apps.get(app).map(|app| app.entry.id.clone()) else {
            return;
        };
        let info = gio_unix::DesktopAppInfo::new(&id);
        let actions: Vec<String> = info
            .as_ref()
            .map(|info| {
                info.list_actions()
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        // The file as it is now: the dock may have pinned it since. An absent file is the
        // dock's to create, by its import (BR7), so nothing is pinned before it.
        let pinned = self.favorites_file.as_deref().map(favorites::read);
        let pinnable = match pinned {
            Some(Ok(Some(ids))) => !ids.contains(&id) && favorites::is_desktop_id(&id),
            Some(Err(err)) => {
                tracing::error!(error = %err, "the favourites are unavailable; the file is left as it is");
                false
            }
            _ => false,
        };
        let free: Vec<String> = if self.groups_file.is_some() {
            self.groups
                .iter()
                .filter(|group| !group.apps.contains(&id))
                .map(|group| group.name.clone())
                .collect()
        } else {
            Vec::new()
        };
        let mut choices = menu::choices(&actions, pinnable, &free);
        if self.groups_file.is_none() {
            choices.retain(|choice| *choice != Choice::NewGroup);
        }
        self.close_menu(shell);
        let mut ui = Ui::new(&self.apps[app].entry.name, self.look.menu.clone(), self.rtl);
        let list = ui.add(Ui::ROOT, Kind::Menu);
        let items = choices
            .into_iter()
            .map(|choice| {
                let label = label(&choice, info.as_ref());
                (ui.add(list, Kind::MenuItem(label)), choice)
            })
            .collect();
        let side = if self.rtl { Side::Left } else { Side::Right };
        match shell.open_popup(surface, tile, ui, side) {
            Ok(popup) => self.menu = Some(Menu { popup, app, items }),
            Err(err) => tracing::error!(error = %err, "cannot open the application's menu"),
        }
    }

    /// Runs the choice of menu item `item`.
    pub(super) fn choose(&mut self, shell: &mut Shell, item: WidgetId) {
        let Some(menu) = &self.menu else { return };
        let Some(choice) = menu
            .items
            .iter()
            .find(|(id, _)| *id == item)
            .map(|(_, c)| c.clone())
        else {
            return;
        };
        let app = menu.app;
        // Closed at the turn, once the click is served.
        self.queue.borrow_mut().push(Change::CloseMenu);
        let Some(id) = self.apps.get(app).map(|app| app.entry.id.clone()) else {
            return;
        };
        match choice {
            Choice::Open => self.start(shell, app, None),
            Choice::Action(action) => self.start(shell, app, Some(action)),
            Choice::Pin => {
                let pinned = self
                    .favorites_file
                    .as_deref()
                    .map(|file| favorites::update(file, |ids| favorites::pinned(ids, &id)));
                if let Some(Err(err)) = pinned {
                    tracing::error!(error = %err, "the application was not added to the favourites");
                }
            }
            Choice::AddTo(name) => self.add_to_group(shell, app, &name),
            Choice::NewGroup => {
                let name = groups::free_name(&self.groups, &tr("New group"));
                self.add_to_group(shell, app, &name);
            }
        }
    }

    /// Adds application `app` to the group `name`, created when there is none, and saves.
    pub(super) fn add_to_group(&mut self, shell: &mut Shell, app: usize, name: &str) {
        let (Some(file), Some(id)) = (&self.groups_file, self.apps.get(app).map(|a| &a.entry.id))
        else {
            return;
        };
        // The file as it is now, so that a change made since start is kept.
        let current = groups::read(file).unwrap_or_else(|err| {
            tracing::error!(error = %err, "the groups are unavailable; nothing is added");
            Vec::new()
        });
        let saved = groups::added(&current, name, id).and_then(|next| {
            groups::save(file, &next)
                .map(|()| next)
                .map_err(|err| err.to_string())
        });
        match saved {
            Ok(next) => {
                self.groups = next;
                self.fill_sidebar(shell);
            }
            Err(err) => {
                tracing::error!(error = %err, group = name, "the application was not added to the group")
            }
        }
    }

    /// Closes the menu, if one is open; the focus goes back to the field.
    pub(super) fn close_menu(&mut self, shell: &mut Shell) {
        if self.menu.take().is_some() {
            shell.close_popup();
            self.focus_field(shell);
        }
    }

    pub(super) fn focus_field(&self, shell: &mut Shell) {
        if let Some((ui, panel)) = self.shown_ui(shell) {
            ui.set_focus(Some(panel.field));
        }
    }
}

/// Starts `info`, or its desktop action `action`, behind a security context of its own (BR2).
/// A failed start fails closed and says so (LA10).
async fn launch(client: Rc<Client>, info: gio_unix::DesktopAppInfo, action: Option<String>) {
    let started = match &action {
        None => client.launch(&info).await,
        Some(action) => client.launch_action(&info, action).await,
    };
    if let Err(err) = started {
        let name = info.name().to_string();
        tracing::error!(error = %err, app = %name, action, "the application was not started");
        notify_failure(&name).await;
    }
}

async fn notify_failure(name: &str) {
    let bus = match gio::bus_get_future(gio::BusType::Session).await {
        Ok(bus) => bus,
        Err(err) => {
            tracing::error!(error = %err, "no session bus; the failure is only in the journal");
            return;
        }
    };
    let parameters = (
        "Athanor",
        0u32,
        "dialog-error",
        tr_with("{name} could not be opened", "name", name),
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
    if let Err(err) = sent {
        tracing::error!(error = %err, "the failure notification was not shown");
    }
}

fn label(choice: &Choice, info: Option<&gio_unix::DesktopAppInfo>) -> String {
    match choice {
        Choice::Open => tr("Open"),
        Choice::Action(action) if action == menu::NEW_WINDOW => tr("New window"),
        Choice::Action(action) => info.map_or_else(
            || action.clone(),
            |info| {
                athanor_unit::text::line(&info.action_name(action), athanor_unit::text::NAME_CHARS)
            },
        ),
        Choice::Pin => tr("Add to dock favourites"),
        Choice::AddTo(name) => tr_with("Add to group {group}", "group", name),
        Choice::NewGroup => tr("Add to a new group"),
    }
}
