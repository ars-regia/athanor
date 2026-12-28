//! The row drawn with Athanor's own toolkit (doc_bar.md, BR3, BR7): an icon button per
//! entry, its menu of windows, launch and pin, and what a press or a menu row does. The surface that shows it (the dock's island, the bar's module) owns the
//! placement, the menu's popup and its own buttons; this module owns the entries' widgets,
//! so the bar and the dock show one row (CC1).

use std::collections::HashMap;
use std::rc::Rc;

use athanor_layout::favorites;
use athanor_sal::driver::Shell;
use athanor_sal::{IconTheme, Image, Kind, Rgba, Side, Ui, WidgetId};
use athanor_sulphur_client::{Client, Opener, WindowId};
use gio::glib;
use gio_unix::DesktopAppInfo;

use crate::entries::{self, app_name, entry_label, State, FALLBACK_ICON};
use crate::favorites::Store;
use crate::i18n::{tr, tr_with};
use crate::model::{self, Entry, Open, Primary};

/// The size of an entry's icon in the bar.
pub const ENTRY_ICON: u16 = 24;
/// The size of a menu row's icon.
pub const SMALL_ICON: u16 = 16;

/// The images by icon, size and scale, tinted with one ink when symbolic; `None` for one
/// that could not be read, whose button shows its name.
pub struct Icons {
    theme: IconTheme,
    ink: Rgba,
    images: HashMap<(String, u16, u16), Option<Image>>,
}

impl Icons {
    pub fn new(theme: &str, ink: Rgba) -> Icons {
        Icons {
            theme: IconTheme::system(theme),
            ink,
            images: HashMap::new(),
        }
    }

    /// Drops the cached images, and tints the next ones with `ink`: a new look tints them
    /// anew, and an application installed or removed can bring the icon an entry fell back
    /// from.
    pub fn reset(&mut self, ink: Rgba) {
        self.ink = ink;
        self.images.clear();
    }

    pub fn image(&mut self, icon: &str, size: u16, scale: u16) -> Option<Image> {
        let (theme, ink) = (&self.theme, self.ink);
        self.images
            .entry((icon.to_owned(), size, scale))
            .or_insert_with(|| match theme.image(icon, size, scale) {
                Ok(image) if is_symbolic(icon) => Some(image.tinted(ink)),
                Ok(image) => Some(image),
                Err(err) => {
                    tracing::error!(error = %err, icon, "cannot draw the icon; the button shows its name");
                    None
                }
            })
            .clone()
    }

    /// Whether the theme has the icon `icon` itself, not only the fallback [`Icons::image`]
    /// draws in its place.
    pub fn has(&self, icon: &str, size: u16, scale: u16) -> bool {
        self.theme.lookup(icon, size, scale).is_some()
    }

    /// The name `icon` is drawn under in a reading that is right-to-left when `rtl`: the theme's
    /// `-rtl` variant when it has one, as GTK's lookup takes it, so that a directional icon
    /// points along the reading. The theme draws a fallback for a name it lacks, so the variant
    /// is looked up first.
    pub fn reading(&self, icon: &str, size: u16, scale: u16, rtl: bool) -> String {
        let mirrored = format!("{icon}-rtl");
        if rtl && self.theme.lookup(&mirrored, size, scale).is_some() {
            mirrored
        } else {
            icon.to_owned()
        }
    }

    /// A button with the icon `icon` and the name and tooltip `label`; a plain button with
    /// the label when the icon cannot be read.
    #[allow(clippy::too_many_arguments)]
    pub fn button(
        &mut self,
        ui: &mut Ui,
        parent: WidgetId,
        icon: &str,
        size: u16,
        scale: u16,
        label: &str,
        indicator: Option<Side>,
    ) -> WidgetId {
        let button = match self.image(icon, size, scale) {
            Some(image) => ui.icon_button(parent, label, image, f32::from(size), indicator),
            None => ui.add(parent, Kind::Button(label.to_owned())),
        };
        ui.set_tooltip(button, Some(label));
        button
    }
}

/// Whether the theme draws `icon` in one ink: a symbolic icon, or its right-to-left variant,
/// which GTK names `<icon>-symbolic-rtl`.
fn is_symbolic(icon: &str) -> bool {
    icon.ends_with("-symbolic") || icon.ends_with("-symbolic-rtl")
}

/// The icon an entry is drawn with: its desktop entry's, or [`FALLBACK_ICON`].
pub fn entry_icon(info: Option<&DesktopAppInfo>) -> String {
    info.and_then(|info| info.string("Icon"))
        .map_or_else(|| FALLBACK_ICON.to_owned(), |icon| icon.to_string())
}

/// Whether a row drawn from `before` must be drawn again for `now`: an entry changed but for
/// its windows' titles, or what its button shows of the desktop entry, its icon or its name, as
/// when the application of a pinned entry is installed or its desktop entry edited. A title
/// reaches only a button's accessible name and tooltip, which [`Row::relabel`] sets in place.
pub fn redraws<K: Clone + PartialEq>(
    before: &[(Entry<K>, Option<DesktopAppInfo>)],
    now: &[(Entry<K>, Option<DesktopAppInfo>)],
) -> bool {
    let drawn = |states: &[(Entry<K>, Option<DesktopAppInfo>)]| {
        states
            .iter()
            .map(|(entry, info)| {
                let mut untitled = entry.clone();
                for window in &mut untitled.windows {
                    window.title.clear();
                }
                (
                    untitled,
                    entry_icon(info.as_ref()),
                    app_name(entry, info.as_ref()),
                )
            })
            .collect::<Vec<_>>()
    };
    drawn(before) != drawn(now)
}

/// What an entry's button stands for across a redraw ([`Ui::set_key`]): its application, and
/// the window of one that names none. ASCII case is ignored, as when an application is matched
/// to its favourite.
fn identity<K>(entry: &Entry<K>) -> (String, Option<&K>) {
    let app = entry.desktop_id.as_deref().unwrap_or(&entry.app_id);
    let unnamed = entry.windows.first().filter(|_| entry.app_id.is_empty());
    (app.to_ascii_lowercase(), unnamed.map(|window| &window.id))
}

/// The key of the button of the entry at `at`. Favourites that differ in case alone share an
/// identity: the key counts them, to name one button.
fn key(states: &[State], at: usize) -> Option<((String, Option<&WindowId>), usize)> {
    let own = identity(&states.get(at)?.0);
    let before = states.iter().take(at).map(|(entry, _)| identity(entry));
    let nth = before.filter(|other| *other == own).count();
    Some((own, nth))
}

/// The entries' buttons of one surface, with the states they were drawn from.
#[derive(Default)]
pub struct Row {
    buttons: Vec<WidgetId>,
    states: Vec<State>,
}

impl Row {
    /// Appends a button per entry of `states` to `parent`, each with an icon of `size`
    /// pixels. An active entry carries its indicator on `indicator`'s side.
    pub fn build(
        ui: &mut Ui,
        parent: WidgetId,
        states: &[State],
        icons: &mut Icons,
        size: u16,
        scale: u16,
        indicator: Side,
    ) -> Row {
        let mut buttons = Vec::with_capacity(states.len());
        for (at, (entry, info)) in states.iter().enumerate() {
            let label = entry_label(&app_name(entry, info.as_ref()), &entry.windows);
            let icon = entry_icon(info.as_ref());
            let shown = entries::active(entry).then_some(indicator);
            let button = icons.button(ui, parent, &icon, size, scale, &label, shown);
            if !entry.windows.is_empty() {
                ui.set_description(button, Some(&tr("Running")));
            }
            ui.set_has_popup(button, true);
            ui.set_key(button, key(states, at));
            buttons.push(button);
        }
        Row {
            buttons,
            states: states.to_vec(),
        }
    }

    pub fn states(&self) -> &[State] {
        &self.states
    }

    /// Takes `states`, for which [`redraws`] keeps this row, as the row's, and sets the
    /// accessible name and tooltip of each button whose label they change in place, in `ui`,
    /// the row's widgets, or nowhere for `None`. False, with nothing changed, when such a
    /// button shows its label, as one whose icon could not be read: the row is drawn again.
    pub fn relabel(&mut self, states: &[State], ui: Option<&mut Ui>) -> bool {
        let label =
            |(entry, info): &State| entry_label(&app_name(entry, info.as_ref()), &entry.windows);
        let changed: Vec<(WidgetId, String)> = self
            .buttons
            .iter()
            .zip(&self.states)
            .zip(states)
            .filter_map(|((button, old), new)| {
                let new = label(new);
                (new != label(old)).then_some((*button, new))
            })
            .collect();
        if let Some(ui) = ui {
            let shown = changed
                .iter()
                .any(|(button, _)| matches!(ui.widget(*button).kind, Kind::Button(_)));
            if shown {
                return false;
            }
            for (button, label) in &changed {
                ui.set_accessible_name(*button, Some(label));
                ui.set_tooltip(*button, Some(label));
            }
        }
        self.states = states.to_vec();
        true
    }

    /// The entry whose button is `widget`.
    pub fn entry(&self, widget: WidgetId) -> Option<&State> {
        let index = self.buttons.iter().position(|b| *b == widget)?;
        self.states.get(index)
    }

    /// This row's button for the entry `old`'s `widget` showed (`model::same_entry`).
    pub fn same_entry(&self, old: &Row, widget: WidgetId) -> Option<WidgetId> {
        let (entry, _) = old.entry(widget)?;
        let before = old.states.iter().map(|(entry, _)| entry);
        let index = model::same_entry(entry, before, self.states.iter().map(|(entry, _)| entry))?;
        self.buttons.get(index).copied()
    }

    /// Before this row's widgets replace `ui`, `old`'s: the focused entry takes the key it has
    /// here, as a window that gets the name of its application has another. The focus goes with
    /// it as it is, without its ring while no key has asked for it.
    pub fn follow(&self, old: &Row, ui: &mut Ui) {
        let focused = ui.focus();
        let now = focused.and_then(|focused| self.same_entry(old, focused));
        let at = self.buttons.iter().position(|b| Some(*b) == now);
        let own = at.and_then(|at| key(&self.states, at));
        let (Some(focused), Some(own)) = (focused, own) else {
            return;
        };
        // The button that has that key, as when two entries join, gives it up.
        for (at, button) in old.buttons.iter().enumerate() {
            if key(&old.states, at).as_ref() == Some(&own) {
                ui.set_key(*button, ("gone", at));
            }
        }
        ui.set_key(focused, Some(own));
    }

    /// The desktop id of a pinned entry's button.
    pub fn pinned(&self, widget: WidgetId) -> Option<String> {
        let (entry, _) = self.entry(widget)?;
        entry.pinned.then(|| entry.desktop_id.clone())?
    }
}

/// What a press on an entry's button asks for.
pub enum Press {
    /// Done: the entry was launched, activated or minimised.
    Done,
    /// The entry has several windows: its menu opens to choose one.
    Menu,
}

/// Does what a press on `state`'s button does (`model::primary`). `app` names the program in
/// a failed start's notification.
pub fn press(shell: &mut Shell, client: &Rc<Client>, state: &State, app: &'static str) -> Press {
    let (entry, info) = state;
    match model::primary(entry) {
        Primary::Launch => {
            if let Some(info) = info {
                launch(shell, client, info, app);
            }
        }
        Primary::Activate(id) => {
            if let Some(window) = entry.windows.iter().find(|window| window.id == id) {
                entries::activate(client, window);
            }
        }
        Primary::Minimize(id) => entries::minimize(client, id),
        Primary::Choose => return Press::Menu,
    }
    Press::Done
}

/// BR2: every start goes through the compositor client, behind a security context
/// (`entries::launch`), with the activation token of the press that started it, so that the
/// application's window takes the focus (BR2.4).
pub fn launch(shell: &mut Shell, client: &Rc<Client>, info: &DesktopAppInfo, app: &'static str) {
    let (client, info) = (client.clone(), info.clone());
    shell.with_activation_token(move |token| {
        glib::spawn_future_local(async move {
            entries::launch(&client, &info, app, token.as_deref()).await;
        });
    });
}

/// Shows the opener's component.
pub fn open(client: &Rc<Client>, opener: Opener) {
    let client = client.clone();
    glib::spawn_future_local(async move {
        entries::open(&client, opener).await;
    });
}

/// What a row of an entry's menu does.
#[derive(Clone)]
pub enum MenuAct {
    Activate(Open<WindowId>),
    Minimize(WindowId),
    Close(WindowId),
    Launch(DesktopAppInfo),
    Pin(String),
    Unpin(String),
}

/// The pin row of the menu of the entry with the desktop id `id`, from the favourites file
/// read as the menu opens rather than from the row as it was last drawn: a menu holds the
/// row, so a change another writer made to the file shows in the next menu all the same.
/// Pinning needs the favourites and a desktop id; without either there is no row.
pub fn pin_act(favourites: Option<Vec<String>>, id: Option<String>) -> Option<MenuAct> {
    let (ids, id) = (favourites?, id?);
    Some(if ids.contains(&id) {
        MenuAct::Unpin(id)
    } else {
        MenuAct::Pin(id)
    })
}

/// An entry's menu: its rows' acts, and whether the favourites file changed since the row
/// was drawn, so that the row is drawn again once the menu closes.
pub struct Menu {
    pub acts: Vec<(WidgetId, MenuAct)>,
    pub stale: bool,
}

impl Menu {
    pub fn act(&self, row: WidgetId) -> Option<MenuAct> {
        self.acts
            .iter()
            .find(|(w, _)| *w == row)
            .map(|(_, act)| act.clone())
    }
}

/// The title of `state`'s menu: the application's name.
pub fn menu_title(state: &State) -> String {
    app_name(&state.0, state.1.as_ref())
}

/// Fills `parent` of `ui` with `state`'s menu: per window, one line of its row, which takes the
/// width, then minimise and close; then a separator, open or a new
/// window, and the pin row labelled by `pin_label(pinned)`.
pub fn menu(
    ui: &mut Ui,
    parent: WidgetId,
    icons: &mut Icons,
    scale: u16,
    state: &State,
    favorites: &Store,
    pin_label: impl Fn(bool) -> String,
) -> Menu {
    let (entry, info) = state;
    let list = ui.add(parent, Kind::Menu);
    let mut acts = Vec::new();
    let mut stale = false;
    for window in &entry.windows {
        let title = entries::window_title(window);
        let line = ui.inline(list, [0.0, 0.0]);
        let row = ui.add(line, Kind::Button(title.clone()));
        ui.set_fill(row, true);
        acts.push((row, MenuAct::Activate(window.clone())));
        let minimise = tr_with("Minimise {title}", "title", &title);
        let row = icons.button(
            ui,
            line,
            "window-minimize-symbolic",
            SMALL_ICON,
            scale,
            &minimise,
            None,
        );
        acts.push((row, MenuAct::Minimize(window.id)));
        let close = tr_with("Close {title}", "title", &title);
        let row = icons.button(
            ui,
            line,
            "window-close-symbolic",
            SMALL_ICON,
            scale,
            &close,
            None,
        );
        acts.push((row, MenuAct::Close(window.id)));
    }
    if let Some(info) = info {
        if !entry.windows.is_empty() {
            ui.add(list, Kind::Separator);
        }
        let open = if entry.windows.is_empty() {
            tr("Open")
        } else {
            tr("New Window")
        };
        let row = ui.add(list, Kind::Button(open));
        acts.push((row, MenuAct::Launch(info.clone())));
        // The file as it is now, not as the watch's debounce last read it: one small read,
        // bounded by favorites::MAX_FILE_BYTES, per menu. A change the watch has not brought
        // yet redraws the row too, once the menu closes.
        stale = favorites.reload();
        if let Some(act) = pin_act(favorites.ids(), entry.desktop_id.clone()) {
            let label = pin_label(matches!(act, MenuAct::Unpin(_)));
            let row = ui.add(list, Kind::Button(label));
            acts.push((row, act));
        }
    }
    Menu { acts, stale }
}

/// Does what a menu row does.
pub fn menu_act(
    shell: &mut Shell,
    client: &Rc<Client>,
    favorites: &Store,
    act: MenuAct,
    app: &'static str,
) {
    match act {
        MenuAct::Activate(window) => entries::activate(client, &window),
        MenuAct::Minimize(id) => entries::minimize(client, id),
        MenuAct::Close(id) => entries::close(client, id),
        MenuAct::Launch(info) => launch(shell, client, &info, app),
        MenuAct::Pin(id) => {
            favorites.change(|ids| favorites::pinned(ids, &id));
        }
        MenuAct::Unpin(id) => {
            favorites.change(|ids| Ok(favorites::unpinned(ids, &id)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use athanor_sal::{Event, PointerButton, Theme};

    #[test]
    fn a_reset_empties_the_cache_and_tints_the_next_images_with_the_new_ink() {
        let (old, new) = (Rgba::rgb(1, 2, 3), Rgba::rgb(4, 5, 6));
        let mut icons = Icons::new("Adwaita", old);
        icons
            .images
            .insert(("mail-client".to_owned(), ENTRY_ICON, 1), None);
        icons.reset(new);
        assert!(icons.images.is_empty(), "the images are read again");
        assert_eq!(icons.ink, new);
    }

    #[test]
    fn the_pin_row_follows_the_favourites_as_they_are_now() {
        let id = "org.athanor.CcWindow1.desktop".to_owned();
        let pinned = Some(vec![id.clone()]);
        assert!(matches!(pin_act(pinned, Some(id.clone())), Some(MenuAct::Unpin(i)) if i == id));
        assert!(
            matches!(pin_act(Some(Vec::new()), Some(id.clone())), Some(MenuAct::Pin(i)) if i == id)
        );
        // Unavailable favourites, or an entry without a desktop id: no row.
        assert!(pin_act(None, Some(id)).is_none());
        assert!(pin_act(Some(Vec::new()), None).is_none());
    }

    /// A pinned entry without windows, installed under `name`.
    fn pinned_state(stem: &str, name: &str) -> State {
        let entry = Entry {
            desktop_id: Some(format!("{stem}.desktop")),
            app_id: stem.to_owned(),
            pinned: true,
            windows: Vec::new(),
        };
        (entry, info("mail-client", name))
    }

    /// The row of `states` on widgets of its own, laid out.
    fn drawn(states: &[State]) -> (Ui, Row) {
        let mut ui = Ui::new("Dock", Theme::default(), false);
        let mut icons = Icons::new("Adwaita", Rgba::rgb(0, 0, 0));
        let row = Row::build(&mut ui, Ui::ROOT, states, &mut icons, 48, 1, Side::Bottom);
        ui.layout();
        (ui, row)
    }

    /// A point of `ui` on `widget`.
    fn point_on(ui: &Ui, widget: WidgetId) -> (f32, f32) {
        let (width, height) = ui.size();
        (0..height as u32)
            .step_by(4)
            .flat_map(|y| {
                (0..width as u32)
                    .step_by(4)
                    .map(move |x| (x as f32, y as f32))
            })
            .find(|&(x, y)| ui.hit(x, y) == Some(widget))
            .expect("the button is on the surface")
    }

    /// An application is pinned before the one the person is on, whose entry is edited too:
    /// the rows before and after, and the button of that application in each.
    fn rebuilt() -> ((Ui, WidgetId), (Ui, WidgetId)) {
        let (old, before) = drawn(&[pinned_state("org.example.Files", "Files")]);
        let (new, after) = drawn(&[
            pinned_state("org.example.Mail", "Mail"),
            pinned_state("org.example.Files", "Document Files"),
        ]);
        ((old, before.buttons[0]), (new, after.buttons[1]))
    }

    #[test]
    fn the_focus_stays_on_its_application_when_the_row_is_drawn_again() {
        let ((mut old, on), (mut new, now)) = rebuilt();
        old.set_focus(Some(on));
        new.carry(&old);
        assert_eq!(new.focus(), Some(now));
    }

    #[test]
    fn a_click_under_way_stays_on_its_application_when_the_row_is_drawn_again() {
        let ((mut old, on), (mut new, now)) = rebuilt();
        let (x, y) = point_on(&old, on);
        old.pointer_press(x, y, PointerButton::Primary);
        new.carry(&old);
        let (x, y) = point_on(&new, now);
        assert_eq!(
            new.pointer_release(x, y, PointerButton::Primary),
            Some(Event::Clicked(now))
        );
    }

    /// Favourites whose ids differ only in case, as a list edited by hand can have: each
    /// keeps the focus on its own button, the second also when the first leaves the list.
    #[test]
    fn two_favourites_that_differ_in_case_are_two_buttons() {
        let [mail, upper, lower] = ["Mail", "Files", "files"].map(|stem| pinned_state(stem, stem));
        let (mut old, before) = drawn(&[upper.clone(), lower.clone()]);
        let (mut new, after) = drawn(&[mail, upper, lower.clone()]);
        let mut wrong = Vec::new();
        for at in [0, 1] {
            let (on, now) = (before.buttons[at], after.buttons[at + 1]);
            old.set_focus(Some(on));
            new.carry(&old);
            if new.focus() != Some(now) {
                wrong.push(format!("{at}, by its key"));
            }
            if after.same_entry(&before, on) != Some(now) {
                wrong.push(format!("{at}, by its entry"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
        let (_, left) = drawn(&[lower]);
        assert_eq!(
            left.same_entry(&before, before.buttons[1]),
            Some(left.buttons[0])
        );
    }

    /// An application takes another name, as a window that names it late: the focus stays on it,
    /// and the ring shows only once a key is pressed, as before. An entry that had that name
    /// does not take the focus from it.
    #[test]
    fn the_focus_goes_with_an_entry_that_takes_another_name() {
        let mut unnamed = pinned_state("late", "Files");
        (unnamed.0.desktop_id, unnamed.0.pinned) = (None, false);
        let mut named = pinned_state("Files", "Files");
        named.0.app_id = "late".to_owned();
        let mail = pinned_state("Mail", "Mail");
        let (mut old, before) = drawn(&[unnamed, mail.clone()]);
        let (mut new, after) = drawn(&[named, mail]);
        let (x, y) = point_on(&old, before.buttons[0]);
        old.pointer_press(x, y, PointerButton::Primary);
        old.pointer_release(x, y, PointerButton::Primary);
        after.follow(&before, &mut old);
        new.carry(&old);
        assert_eq!(new.focus(), Some(after.buttons[0]));
        let quiet = athanor_sal::render(&mut new, 1.0).expect("drawn");
        new.set_focus(None);
        new.set_focus(Some(after.buttons[0]));
        let ring = athanor_sal::render(&mut new, 1.0).expect("drawn");
        assert!(quiet.data() != ring.data(), "a click shows no ring");

        let [upper, lower] = ["Files", "files"].map(|stem| pinned_state(stem, stem));
        let (mut old, before) = drawn(&[upper.clone(), lower.clone()]);
        let (mut new, after) = drawn(&[lower, upper]);
        old.set_focus(Some(before.buttons[0]));
        after.follow(&before, &mut old);
        new.carry(&old);
        assert_eq!(new.focus(), Some(after.buttons[1]), "two traded places");
        let kept = athanor_sal::render(&mut new, 1.0).expect("drawn");
        new.set_focus(None);
        new.set_focus(Some(after.buttons[1]));
        let ring = athanor_sal::render(&mut new, 1.0).expect("drawn");
        assert!(kept.data() == ring.data(), "the keyboard's ring stays");
    }

    #[test]
    fn a_window_that_names_no_application_is_told_apart_by_its_id() {
        let unnamed = |id: u32| {
            let window = Open {
                id,
                app_id: String::new(),
                title: String::new(),
                activated: false,
                minimized: false,
            };
            Entry {
                desktop_id: None,
                app_id: String::new(),
                pinned: false,
                windows: vec![window],
            }
        };
        assert_ne!(identity(&unnamed(1)), identity(&unnamed(2)));
    }

    #[test]
    fn a_favourite_written_in_another_case_is_the_same_application() {
        let entry = |id: &str, pinned| Entry::<u32> {
            desktop_id: Some(id.to_owned()),
            app_id: "org.example.files".to_owned(),
            pinned,
            windows: Vec::new(),
        };
        assert_eq!(
            identity(&entry("Org.Example.Files.desktop", true)),
            identity(&entry("org.example.files.desktop", false))
        );
    }

    fn info(icon: &str, name: &str) -> Option<DesktopAppInfo> {
        let file = glib::KeyFile::new();
        let data =
            format!("[Desktop Entry]\nType=Application\nName={name}\nIcon={icon}\nExec=true\n");
        file.load_from_data(&data, glib::KeyFileFlags::NONE).ok()?;
        DesktopAppInfo::from_keyfile(&file)
    }

    #[test]
    fn a_pinned_entry_is_drawn_again_when_its_application_comes_or_its_desktop_entry_changes() {
        let entry = model::Entry {
            desktop_id: Some("org.example.Mail.desktop".to_owned()),
            app_id: "org.example.Mail".to_owned(),
            pinned: true,
            windows: Vec::new(),
        };
        let missing: Vec<State> = vec![(entry.clone(), None)];
        let installed: Vec<State> = vec![(entry.clone(), info("mail-client", "Mail"))];
        assert!(installed[0].1.is_some(), "the fixture is a desktop entry");
        assert!(!redraws(&missing, &missing));
        assert!(!redraws(&installed, &installed));
        // The same entry: the fallback icon and the app id give way to the desktop entry's.
        assert!(redraws(&missing, &installed));
        let renamed: Vec<State> = vec![(entry.clone(), info("mail-client", "Post"))];
        let new_icon: Vec<State> = vec![(entry, info("mail-new", "Mail"))];
        assert!(redraws(&installed, &renamed));
        assert!(redraws(&installed, &new_icon));
    }

    fn window(id: u32, title: &str) -> Open<u32> {
        Open {
            id,
            app_id: "org.example.Term".to_owned(),
            title: title.to_owned(),
            activated: false,
            minimized: false,
        }
    }

    fn term(windows: Vec<Open<u32>>) -> Vec<(Entry<u32>, Option<DesktopAppInfo>)> {
        let entry = Entry {
            desktop_id: None,
            app_id: "org.example.Term".to_owned(),
            pinned: false,
            windows,
        };
        vec![(entry, None)]
    }

    #[test]
    fn a_window_s_new_title_alone_does_not_draw_the_row_again() {
        let before = term(vec![window(1, "~")]);
        assert!(!redraws(&before, &term(vec![window(1, "vim")])));
        assert!(
            !redraws(&before, &term(vec![window(1, "")])),
            "an empty title changes the label alone"
        );
        let mut focused = window(1, "~");
        focused.activated = true;
        assert!(
            redraws(&before, &term(vec![focused])),
            "the indicator shows"
        );
        assert!(
            redraws(&before, &term(vec![window(1, "~"), window(2, "~")])),
            "another window"
        );
        assert!(
            redraws(&before, &term(vec![window(2, "~")])),
            "another window in its place"
        );
    }

    /// A row of the one pinned Mail entry, drawn with `image` as its icon.
    fn mail_row(ui: &mut Ui, image: Option<Image>) -> (Row, WidgetId, Vec<State>) {
        let entry = model::Entry {
            desktop_id: Some("org.example.Mail.desktop".to_owned()),
            app_id: "org.example.Mail".to_owned(),
            pinned: true,
            windows: Vec::new(),
        };
        let states: Vec<State> = vec![(entry, info("mail-client", "Mail"))];
        let parent = ui.add(Ui::ROOT, Kind::Column);
        let mut icons = Icons::new("Adwaita", Rgba([0, 0, 0, 255]));
        icons
            .images
            .insert(("mail-client".to_owned(), ENTRY_ICON, 1), image);
        let row = Row::build(ui, parent, &states, &mut icons, ENTRY_ICON, 1, Side::Bottom);
        let button = ui.widget(parent).children[0];
        (row, button, states)
    }

    fn renamed(states: &[State], name: &str) -> Vec<State> {
        vec![(states[0].0.clone(), info("mail-client", name))]
    }

    #[test]
    fn a_relabel_sets_the_name_and_the_tooltip_in_place() {
        let mut ui = Ui::new("Row", athanor_sal::Theme::default(), false);
        let image = Image::from_rgba8(1, 1, vec![0, 0, 0, 255]).ok();
        assert!(image.is_some(), "the fixture is an image");
        let (mut row, button, states) = mail_row(&mut ui, image);
        assert!(matches!(ui.widget(button).kind, Kind::IconButton { .. }));
        let post = renamed(&states, "Post");
        assert!(row.relabel(&post, Some(&mut ui)));
        assert_eq!(ui.accessible_name(button), Some("Post"));
        assert_eq!(ui.tooltip(button), Some("Post"));
        assert_eq!(
            menu_title(&row.states()[0]),
            "Post",
            "the row takes the states"
        );
    }

    #[test]
    fn a_button_that_shows_its_label_is_not_relabelled_in_place() {
        let mut ui = Ui::new("Row", athanor_sal::Theme::default(), false);
        let (mut row, button, states) = mail_row(&mut ui, None);
        assert!(matches!(ui.widget(button).kind, Kind::Button(_)));
        assert!(!row.relabel(&renamed(&states, "Post"), Some(&mut ui)));
        assert_eq!(ui.accessible_name(button), None);
        assert_eq!(ui.tooltip(button), Some("Mail"));
        assert_eq!(
            menu_title(&row.states()[0]),
            "Mail",
            "the row keeps its states"
        );
    }

    #[test]
    fn a_button_names_the_entry_it_was_drawn_for() {
        let entry = |id: &str, pinned| model::Entry {
            desktop_id: Some(format!("{id}.desktop")),
            app_id: id.to_owned(),
            pinned,
            windows: Vec::new(),
        };
        let states: Vec<State> = vec![
            (entry("org.a.A", true), None),
            (entry("org.b.B", false), None),
        ];
        let mut ui = Ui::new("Row", athanor_sal::Theme::default(), false);
        let parent = ui.add(Ui::ROOT, Kind::Column);
        let mut icons = Icons::new("Adwaita", Rgba([0, 0, 0, 255]));
        let row = Row::build(
            &mut ui,
            parent,
            &states,
            &mut icons,
            ENTRY_ICON,
            1,
            Side::Bottom,
        );
        let buttons = ui.widget(parent).children.clone();
        assert_eq!(buttons.len(), 2);
        assert_eq!(
            row.entry(buttons[1]).map(|(e, _)| e.app_id.as_str()),
            Some("org.b.B")
        );
        assert_eq!(row.pinned(buttons[0]).as_deref(), Some("org.a.A.desktop"));
        assert_eq!(
            row.pinned(buttons[1]),
            None,
            "an entry not pinned does not drag"
        );
        assert!(row.entry(parent).is_none());
    }
}
