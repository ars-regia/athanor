//! What a tile and its menu do (doc_launcher.md, LA7 and LA8). Every application starts
//! through the compositor client, behind a security context of its own (BR2); a failed start
//! fails closed: a notification names it and the error is logged at err priority (LA10).

use std::collections::HashMap;
use std::rc::Rc;

use athanor_layout::favorites;
use athanor_library::groups::{self, Unchanged};
use athanor_library::menu::{self, Choice};
use athanor_library::view::View;
use athanor_sal::driver::Shell;
use athanor_sal::{Kind, Priority, Side, Ui, WidgetId};
use athanor_sulphur_client::Client;
use gio::glib;
use gio::prelude::*;

use super::{Change, Library, Menu, Open};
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
        let Some(info) = gio_unix::DesktopAppInfo::new(&id) else {
            self.hide(shell);
            tracing::error!(id, "the application's desktop entry is gone");
            return;
        };
        let Some(client) = self.client.clone() else {
            self.hide(shell);
            tracing::error!(id, "no compositor client; the application cannot start");
            return;
        };
        // Asked before the library hides, while its key or click is still the latest input:
        // the application started with the token takes the focus (doc_bar.md BR2.4).
        shell.with_activation_token(move |token| {
            glib::spawn_future_local(launch(client, info, action, token));
        });
        self.hide(shell);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.usage.record(&query, &format!("app:{id}"), now);
        if let Err(err) = self.usage.save(&self.usage_path) {
            tracing::warn!(error = %err, path = %self.usage_path.display(), "usage was not saved");
        }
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
            Ok(popup) => {
                self.menu = Some(Menu {
                    popup,
                    open: Open::App { app, items },
                })
            }
            Err(err) => tracing::error!(error = %err, "cannot open the application's menu"),
        }
    }

    /// Runs the choice of menu item `item`.
    pub(super) fn choose(&mut self, shell: &mut Shell, item: WidgetId) {
        let Some(Menu {
            open: Open::App { app, items },
            ..
        }) = &self.menu
        else {
            return;
        };
        let Some(choice) = items
            .iter()
            .find(|(id, _)| *id == item)
            .map(|(_, c)| c.clone())
        else {
            return;
        };
        let app = *app;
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
        // A file that cannot be read is left as it is.
        match groups::add_in(file, name, id) {
            Ok(next) => {
                self.groups = next;
                self.fill_sidebar(shell);
            }
            Err(unchanged) => {
                tracing::error!(error = ?unchanged, group = name, "the application was not added to the group");
                let said = failure(
                    &unchanged,
                    tr("The application could not be added to the group"),
                );
                if let Some((ui, _)) = self.shown_ui(shell) {
                    ui.announce(&said, Priority::Assertive);
                }
            }
        }
    }

    /// Opens the menu of the group of sidebar row `row`: a field that renames it, filled with
    /// its name and selected, and a button that does what Enter does.
    pub(super) fn open_rename(&mut self, shell: &mut Shell, row: WidgetId, group: String) {
        let Some(surface) = self.shown else { return };
        if self.groups_file.is_none() {
            return;
        }
        self.close_menu(shell);
        let mut ui = Ui::new(&group, self.look.menu.clone(), self.rtl);
        let field = ui.field(Ui::ROOT, &tr("Group name"), &group);
        ui.set_field_range(field, (0, group.len()));
        ui.set_focus(Some(field));
        let button = ui.add(Ui::ROOT, Kind::Button(tr("Rename")));
        let side = if self.rtl { Side::Left } else { Side::Right };
        match shell.open_popup(surface, row, ui, side) {
            Ok(popup) => {
                self.menu = Some(Menu {
                    popup,
                    open: Open::Rename {
                        group,
                        field,
                        button,
                    },
                })
            }
            Err(err) => tracing::error!(error = %err, "cannot open the group's menu"),
        }
    }

    /// Renames the group of the open rename menu to its field's text, saves, and closes the
    /// menu. A refused name keeps the menu open and says why.
    pub(super) fn rename(&mut self, shell: &mut Shell) {
        let Some(Menu {
            popup,
            open: Open::Rename { group, field, .. },
        }) = &self.menu
        else {
            return;
        };
        let (popup, field, old) = (*popup, *field, group.clone());
        let Some(file) = self.groups_file.clone() else {
            return;
        };
        let Some(new) = shell.ui(popup).and_then(|ui| ui.field_text(field)) else {
            return;
        };
        match groups::rename_in(&file, &old, &new) {
            Ok((next, name)) => {
                if self.view == View::Group(old.clone()) {
                    self.view = View::Group(name);
                }
                self.groups = next;
                self.queue.borrow_mut().push(Change::CloseMenu);
                self.fill_sidebar(shell);
                self.fill_grid(shell);
            }
            Err(unchanged) => {
                tracing::warn!(error = ?unchanged, group = old, "the group was not renamed");
                let said = failure(&unchanged, tr("The name is empty or another group's"));
                if let Some(ui) = shell.ui_mut(popup) {
                    ui.announce(&said, Priority::Assertive);
                }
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

/// What the user is told when the groups file was left as it was: `refused` when the change
/// itself is refused, and that the groups could not be saved when the file could not be read or
/// written, whatever the change.
fn failure(unchanged: &Unchanged, refused: String) -> String {
    match unchanged {
        Unchanged::Refused(_) => refused,
        Unchanged::Unsaved(_) => tr("The groups could not be saved"),
    }
}

/// Starts `info`, or its desktop action `action`, behind a security context of its own (BR2),
/// with `token`, the activation token of the input that asked. A failed start fails closed and
/// says so (LA10).
async fn launch(
    client: Rc<Client>,
    info: gio_unix::DesktopAppInfo,
    action: Option<String>,
    token: Option<String>,
) {
    let token = token.as_deref();
    let started = match &action {
        None => client.launch(&info, token).await,
        Some(action) => client.launch_action(&info, action, token).await,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_keeps_its_message_and_a_failed_read_or_write_says_the_groups_were_not_saved() {
        let refused = || "The name is empty or another group's".to_owned();
        assert_eq!(
            failure(&Unchanged::Refused("taken".into()), refused()),
            "The name is empty or another group's"
        );
        assert_eq!(
            failure(&Unchanged::Unsaved("no space left".into()), refused()),
            "The groups could not be saved"
        );
        let added = || "The application could not be added to the group".to_owned();
        assert_eq!(
            failure(&Unchanged::Refused("full".into()), added()),
            "The application could not be added to the group"
        );
        assert_eq!(
            failure(&Unchanged::Unsaved("read-only".into()), added()),
            "The groups could not be saved"
        );
    }
}
