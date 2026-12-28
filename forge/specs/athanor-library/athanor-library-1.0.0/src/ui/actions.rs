//! What a tile and its menu do (doc_launcher.md, LA7 and LA8). Every application starts
//! through the compositor client, behind a security context of its own (BR2); a failed start
//! fails closed: a notification names it and the error is logged at err priority (LA10).

use std::collections::HashMap;
use std::future::Future;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use athanor_layout::favorites;
use athanor_library::groups::{self, Group, Unchanged};
use athanor_library::menu::{self, Choice};
use athanor_library::view::View;
use athanor_sal::driver::{Shell, SurfaceId};
use athanor_sal::{Kind, Priority, Side, Ui, WidgetId, Wrap};
use athanor_search::usage::Usage;
use athanor_sulphur_client::Client;
use gio::glib;
use gio::prelude::*;

use super::{Change, Library, Look, Menu, Open};

use crate::i18n::{control_names, tr, tr_with};

/// The most characters a popup's message asks room for before it wraps.
const SAID_CHARS: u32 = 30;

impl Library {
    /// Starts application `app`, records it in the launcher's usage (LA3) with the query that
    /// found it, and hides the library.
    pub(super) fn open(&mut self, shell: &mut Shell, app: usize) {
        self.start(shell, app, None);
    }

    fn start(&mut self, shell: &mut Shell, app: usize, action: Option<String>) {
        let Some(entry) = self.apps.get(app).map(|app| &app.entry) else {
            return;
        };
        let (id, name) = (entry.id.clone(), entry.name.clone());
        let record = recorder(
            self.usage_path.clone(),
            self.query(shell),
            format!("app:{id}"),
        );
        let parts = match (gio_unix::DesktopAppInfo::new(&id), self.client.clone()) {
            (Some(info), Some(client)) => Ok((client, info)),
            (None, _) => Err("the application's desktop entry is gone"),
            (_, None) => Err("no compositor client"),
        };
        match parts {
            // Asked before the library hides, while its key or click is still the latest input:
            // the application started with the token takes the focus (doc_bar.md BR2.4).
            Ok((client, info)) => shell.with_activation_token(move |token| {
                glib::spawn_future_local(async move {
                    let started = launch(client, info, action, token).await;
                    settle(started, name, record, notify_failure).await;
                });
            }),
            Err(reason) => {
                glib::spawn_future_local(settle(
                    Err(reason.to_owned()),
                    name,
                    record,
                    notify_failure,
                ));
            }
        }
        self.hide(shell);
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
                if let Some(file) = self.favorites_file.as_deref() {
                    pin_into(&mut self.failure, file, &id);
                    self.say(shell);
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
                (self.unread, self.failure) = (false, None);
                self.fill_sidebar(shell);
                self.say(shell);
            }
            Err(unchanged) => {
                tracing::error!(error = ?unchanged, group = name, "the application was not added to the group");
                let said = failure(
                    &unchanged,
                    tr("The application could not be added to the group"),
                );
                self.fail(shell, said);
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
        let typed = group.clone();
        self.rename_popup(shell, surface, row, group, &typed, None);
    }

    /// The popup of [`Library::open_rename`], with `typed` in the field. Opened again over the
    /// one shown to say why a name was refused: a popup keeps the size it was opened with.
    fn rename_popup(
        &mut self,
        shell: &mut Shell,
        surface: SurfaceId,
        row: WidgetId,
        group: String,
        typed: &str,
        said: Option<&str>,
    ) {
        let (ui, field, button, _) = rename_ui(&self.look, self.rtl, &group, typed, said);
        let side = if self.rtl { Side::Left } else { Side::Right };
        match shell.open_popup(surface, row, ui, side) {
            Ok(popup) => {
                self.menu = Some(Menu {
                    popup,
                    open: Open::Rename {
                        row,
                        group,
                        field,
                        button,
                    },
                })
            }
            Err(err) => {
                tracing::error!(error = %err, "cannot open the group's menu");
                if let Some(said) = said {
                    self.fail(shell, said.to_owned());
                }
            }
        }
    }

    /// Renames the group of the open rename menu to its field's text, saves, and closes the
    /// menu. A refused name keeps the menu open and says why.
    pub(super) fn rename(&mut self, shell: &mut Shell) {
        let Some(Menu {
            popup,
            open: Open::Rename {
                row, group, field, ..
            },
        }) = &self.menu
        else {
            return;
        };
        let (popup, row, field, old) = (*popup, *row, *field, group.clone());
        let Some(file) = self.groups_file.clone() else {
            return;
        };
        let Some(new) = shell.ui(popup).and_then(|ui| ui.field_text(field)) else {
            return;
        };
        match rename_group(&mut self.failure, &file, &old, &new) {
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
                if let Some(surface) = self.shown {
                    self.rename_popup(shell, surface, row, old, &new, Some(&said));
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

/// Pins `id`: `failure` says what this attempt left, nothing when it landed.
fn pin_into(failure: &mut Option<String>, file: &Path, id: &str) {
    *failure = pin(file, id);
}

/// Renames a group in `file`; a rename that lands clears what an earlier attempt said.
fn rename_group(
    failure: &mut Option<String>,
    file: &Path,
    old: &str,
    new: &str,
) -> Result<(Vec<Group>, String), Unchanged> {
    let done = groups::rename_in(file, old, new)?;
    *failure = None;
    Ok(done)
}

/// Adds `id` to the dock's favourites in `file`; what to tell the user when it was not.
fn pin(file: &Path, id: &str) -> Option<String> {
    let err = favorites::update(file, |ids| favorites::pinned(ids, id)).err()?;
    tracing::error!(error = %err, "the application was not added to the favourites");
    Some(tr(
        "The application could not be added to the dock favourites",
    ))
}

/// The widgets of a group's popup: the field that renames it, the button, and `said`, why the
/// last name was refused, shown and spoken.
fn rename_ui(
    look: &Look,
    rtl: bool,
    group: &str,
    typed: &str,
    said: Option<&str>,
) -> (Ui, WidgetId, WidgetId, Option<WidgetId>) {
    let mut ui = Ui::new(group, look.menu.clone(), rtl);
    ui.set_control_names(control_names());
    let field = ui.field(Ui::ROOT, &tr("Group name"), typed);
    // A refused name is corrected, not typed again: the caret goes to its end.
    let anchor = if said.is_some() { typed.len() } else { 0 };
    ui.set_field_range(field, (anchor, typed.len()));
    ui.set_focus(Some(field));
    let button = ui.add(Ui::ROOT, Kind::Button(tr("Rename")));
    let line = said.map(|said| {
        let line = ui.add(Ui::ROOT, Kind::Label(said.to_owned()));
        let mut wrap = Wrap::default();
        wrap.max_width_chars = NonZeroU32::new(SAID_CHARS);
        ui.set_wrap(line, Some(wrap));
        ui.announce(said, Priority::Assertive);
        line
    });
    (ui, field, button, line)
}

/// Starts `info`, or its desktop action `action`, behind a security context of its own (BR2),
/// with `token`, the activation token of the input that asked.
async fn launch(
    client: Rc<Client>,
    info: gio_unix::DesktopAppInfo,
    action: Option<String>,
    token: Option<String>,
) -> Result<(), String> {
    let token = token.as_deref();
    match &action {
        None => client.launch(&info, token).await,
        Some(action) => client.launch_action(&info, action, token).await,
    }
    .map(drop)
    .map_err(|err| err.to_string())
}

/// What follows a start: one that worked is counted in the launcher's usage (LA3); one that did
/// not fails closed, is not counted, and a notification names it (LA10).
async fn settle<N: Future<Output = ()>>(
    started: Result<(), String>,
    name: String,
    record: impl FnOnce(),
    notify: impl FnOnce(String) -> N,
) {
    match started {
        Ok(()) => record(),
        Err(error) => {
            tracing::error!(error, app = %name, "the application was not started");
            notify(name).await;
        }
    }
}

/// Counts a start of `entry`, found by `query`, in the usage file at `path`.
fn recorder(path: PathBuf, query: String, entry: String) -> impl FnOnce() {
    move || {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let mut usage = Usage::load(&path);
        usage.record(&query, &entry, now);
        if let Err(err) = usage.save(&path) {
            tracing::warn!(error = %err, path = %path.display(), "usage was not saved");
        }
    }
}

async fn notify_failure(name: String) {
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
    fn an_application_that_cannot_be_pinned_is_said() {
        let file = std::env::temp_dir().join(format!("library-pin-{}", std::process::id()));
        std::fs::write(&file, "not a favourites file").expect("a scratch file");
        let said = pin(&file, "org.example.App.desktop");
        std::fs::remove_file(&file).expect("removed");
        assert_eq!(
            said.as_deref(),
            Some("The application could not be added to the dock favourites")
        );
    }

    #[test]
    fn a_pin_that_lands_clears_the_earlier_failure() {
        let file = std::env::temp_dir().join(format!("library-pinned-{}", std::process::id()));
        let mut failure = Some("an earlier failure".to_owned());
        pin_into(&mut failure, &file, "org.example.App.desktop");
        std::fs::remove_file(&file).expect("written and removed");
        assert_eq!(failure, None);
    }

    #[test]
    fn a_pin_speaks_its_failure_and_not_the_notes_already_on_screen() {
        let file = std::env::temp_dir().join(format!("library-spoken-{}", std::process::id()));
        let look = super::super::look::look(&athanor_style::appearance::Appearance::default());
        let (mut ui, panel) = super::super::panel(&look, false, (1280.0, 800.0));
        let mut failure = None;
        pin_into(&mut failure, &file, "org.example.App.desktop");
        // Unreadable groups and an empty grid stay written under the field.
        super::super::show_note(&mut ui, panel.note, failure.as_deref(), true, true);
        assert!(ui.is_visible(panel.note));
        assert_eq!(ui.announcement(), None);

        std::fs::write(&file, "not a favourites file").expect("a scratch file");
        pin_into(&mut failure, &file, "org.example.App.desktop");
        std::fs::remove_file(&file).expect("removed");
        super::super::show_note(&mut ui, panel.note, failure.as_deref(), true, true);
        let (said, priority) = ui.announcement().expect("a failure is spoken");
        assert!(
            said.contains(failure.as_deref().expect("it failed")),
            "{said}"
        );
        assert_eq!(priority, Priority::Assertive);
    }

    #[test]
    fn a_rename_that_lands_clears_the_earlier_failure() {
        let file = std::env::temp_dir().join(format!("library-renamed-{}", std::process::id()));
        groups::add_in(&file, "Work", "org.example.App.desktop").expect("a group");
        let mut failure = Some("an earlier failure".to_owned());
        let refused = rename_group(&mut failure, &file, "Work", "");
        assert!(refused.is_err() && failure.is_some(), "a refusal leaves it");
        rename_group(&mut failure, &file, "Work", "Games").expect("renamed");
        std::fs::remove_file(&file).expect("removed");
        assert_eq!(failure, None);
    }

    #[test]
    fn a_refused_name_is_written_in_the_popup_that_keeps_it() {
        let look = super::super::look::look(&athanor_style::appearance::Appearance::default());
        let refused = "The name is empty or another group's";
        let (mut ui, field, _, line) = rename_ui(&look, false, "Work", "Games", Some(refused));
        ui.layout();
        assert_eq!(ui.field_text(field).as_deref(), Some("Games"));
        assert_eq!(ui.field_range(field), Some((5, 5)), "the caret at the end");
        let (first, fresh, ..) = rename_ui(&look, false, "Work", "Work", None);
        assert_eq!(
            first.field_range(fresh),
            Some((0, 4)),
            "a fresh name selected whole"
        );
        let line = line.expect("a line that says why");
        assert!(matches!(&ui.widget(line).kind, Kind::Label(t) if t == refused));
        assert!(ui.widget(line).rect.h > 0.0);
    }

    #[test]
    fn a_start_that_fails_is_said_and_not_counted() {
        let path = std::env::temp_dir().join(format!("library-usage-{}", std::process::id()));
        let said = std::cell::RefCell::new(Vec::new());
        let start = |started| {
            let record = recorder(path.clone(), "fi".into(), "app:a.desktop".into());
            glib::MainContext::new().block_on(settle(started, "Files".into(), record, |name| {
                said.borrow_mut().push(name);
                async {}
            }));
        };
        start(Err("the application's desktop entry is gone".to_owned()));
        assert!(!path.exists(), "a failed start was counted");
        assert_eq!(*said.borrow(), ["Files"]);
        start(Ok(()));
        assert!(path.exists());
        std::fs::remove_file(&path).expect("removed");
        assert_eq!(said.borrow().len(), 1);
    }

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
