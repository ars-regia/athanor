//! The Keyboard page (doc_settings.md SE15) against private stores (SE25): the user's
//! `keyboard.toml` and `bindings.toml` under a configuration directory of the run, and a fake
//! `org.freedesktop.locale1` on a peer-to-peer D-Bus connection. The controls are driven as the
//! keyboard and an assistive technology drive them, and what they write is read back from the
//! files. The tests share one configuration directory, which the environment names once for
//! the process, and run one at a time.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, OnceLock};

use athanor_sal::{Event, KeyModifiers, Kind, Shortcut, Ui, WidgetId};
use athanor_settings::info::Info;
use athanor_settings::pages::keyboard::Keyboard;
use athanor_settings::pages::{Ctx, Notifier, Page};
use athanor_settings_core::registry::Registry;
use athanor_settings_core::shortcuts::{
    bindings_from, check_new, check_remove, holder_name, Combo, Refusal,
};
use athanor_style::appearance::Appearance;
use athanor_sulphur_client::keyboard::{self, XkbLayouts};
use athanor_sulphur_client::shortcuts::{self, Origin};
use athanor_sulphur_client::store::{self, Store};

static SERIAL: Mutex<()> = Mutex::new(());
static HOME: OnceLock<PathBuf> = OnceLock::new();

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../system/athanor-sulphur-client/tests/fixtures/bindings.toml"
);

/// A fresh configuration directory for one test, named in the environment on the first.
fn session() -> (MutexGuard<'static, ()>, PathBuf) {
    let guard = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = HOME.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("athanor-settings-keyboard-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&dir);
        std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
        std::env::set_var("HOME", &dir);
        dir
    });
    let config = dir.join("config");
    let _fresh = std::fs::remove_dir_all(&config);
    std::fs::create_dir_all(&config).expect("mkdir");
    (guard, config)
}

fn bindings_file(config: &Path) -> PathBuf {
    config.join(store::RELATIVE).join("bindings.toml")
}

fn seed_bindings(config: &Path, text: &str) -> PathBuf {
    let file = bindings_file(config);
    std::fs::create_dir_all(file.parent().expect("a directory")).expect("store");
    std::fs::write(&file, text).expect("seed");
    file
}

/// The compositor's configuration the client writes under `config`, every file with its text,
/// without naming where the client keeps it.
fn snapshot(config: &Path) -> std::collections::BTreeMap<PathBuf, String> {
    fn walk(dir: &Path, out: &mut std::collections::BTreeMap<PathBuf, String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                out.insert(path, text);
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(config, &mut out);
    out
}

/// The keyboard's directory of the preference store, as its writer names it, made if missing.
fn keyboard_dir() -> PathBuf {
    keyboard::store()
        .and_then(|store| store.dir_for_confinement())
        .expect("the keyboard's directory")
}

/// The lines of the record that start with `field`, in every file of `snapshot`.
fn lines(snapshot: &std::collections::BTreeMap<PathBuf, String>, field: &str) -> Vec<String> {
    snapshot
        .values()
        .flat_map(|text| text.lines())
        .filter(|line| line.trim_start().starts_with(field))
        .map(str::to_owned)
        .collect()
}

/// What the page is lent, as the window lends it.
struct Window {
    look: athanor_settings::look::Look,
    registry: Registry,
    info: RefCell<Info>,
    dirty: Notifier,
}

impl Window {
    fn new() -> Self {
        Self {
            look: athanor_settings::look::look(&Appearance::default()),
            registry: Registry::new(),
            info: RefCell::default(),
            dirty: Notifier::default(),
        }
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            look: &self.look,
            registry: &self.registry,
            info: &self.info,
            system: None,
            services: None,
            dirty: &self.dirty,
        }
    }

    fn draw(&self, page: &mut dyn Page) -> Ui {
        let mut ui = Ui::new("Settings", self.look.theme.clone(), false);
        let column = ui.add(Ui::ROOT, Kind::Column);
        page.draw(&self.ctx(), &mut ui, column);
        ui.layout();
        ui
    }
}

fn widgets(ui: &Ui) -> Vec<WidgetId> {
    fn walk(ui: &Ui, id: WidgetId, out: &mut Vec<WidgetId>) {
        out.push(id);
        for &child in &ui.widget(id).children {
            walk(ui, child, out);
        }
    }
    let mut all = Vec::new();
    walk(ui, Ui::ROOT, &mut all);
    all
}

fn labels(ui: &Ui) -> Vec<String> {
    widgets(ui)
        .into_iter()
        .filter_map(|id| match &ui.widget(id).kind {
            Kind::Label(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn has_label(ui: &Ui, wanted: impl Fn(&str) -> bool) -> bool {
    labels(ui).iter().any(|text| wanted(text))
}

fn drop_down(ui: &Ui, name: &str) -> WidgetId {
    widgets(ui)
        .into_iter()
        .find(|&id| matches!(&ui.widget(id).kind, Kind::DropDown(drop) if drop.name() == name))
        .unwrap_or_else(|| panic!("no drop-down {name:?}"))
}

fn has_drop_down(ui: &Ui, name: &str) -> bool {
    widgets(ui)
        .into_iter()
        .any(|id| matches!(&ui.widget(id).kind, Kind::DropDown(drop) if drop.name() == name))
}

/// Chooses the entry of `name`'s drop-down whose text is `text`, and hands the page the event.
fn choose(window: &Window, page: &mut dyn Page, ui: &mut Ui, name: &str, text: &str) {
    let id = drop_down(ui, name);
    let Kind::DropDown(drop) = &ui.widget(id).kind else {
        unreachable!("a drop-down")
    };
    let items: Vec<String> = drop.items().to_vec();
    let at = items
        .iter()
        .position(|item| item == text)
        .unwrap_or_else(|| panic!("no {text:?} in {name:?}"));
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    ui.set_drop_down(id, &items, at);
    page.event(&window.ctx(), ui, &Event::Changed(id));
}

fn slider(ui: &Ui, title: &str) -> WidgetId {
    // The two sliders follow the compose key's drop-down, delay first.
    let sliders: Vec<WidgetId> = widgets(ui)
        .into_iter()
        .filter(|&id| matches!(ui.widget(id).kind, Kind::Slider(_)))
        .collect();
    sliders[usize::from(title == "Repeat rate")]
}

fn button(ui: &Ui, text: &str) -> Vec<WidgetId> {
    widgets(ui)
        .into_iter()
        .filter(|&id| matches!(&ui.widget(id).kind, Kind::Button(label) if label == text))
        .collect()
}

/// The buttons that remove a layout, not those that remove a shortcut.
fn layout_removes(ui: &Ui) -> Vec<WidgetId> {
    button(ui, "Remove")
        .into_iter()
        .filter(|&id| {
            ui.description(id)
                .is_some_and(|text| text.starts_with("Layout "))
        })
        .collect()
}

fn description(layout: &str) -> String {
    keyboard::available()
        .expect("evdev.xml")
        .into_iter()
        .find(|offered| offered.name == layout)
        .unwrap_or_else(|| panic!("evdev.xml has no {layout}"))
        .description
}

fn held_layouts() -> Vec<(String, String)> {
    keyboard::read()
        .expect("the record")
        .layouts
        .into_iter()
        .map(|layout| (layout.layout, layout.variant))
        .collect()
}

fn super_(key: &str, more: impl FnOnce(&mut KeyModifiers)) -> Shortcut {
    let mut modifiers = KeyModifiers::default();
    modifiers.logo = true;
    more(&mut modifiers);
    Shortcut {
        modifiers,
        key: Some(key.to_owned()),
    }
}

#[test]
fn the_layouts_the_compose_key_and_the_repeat_are_written_through_the_client() {
    let (_serial, config) = session();
    let window = Window::new();
    // A record as the client writes it, with an option the page does not own.
    keyboard::write(&XkbLayouts {
        layouts: vec![keyboard::Layout {
            layout: "us".into(),
            variant: String::new(),
        }],
        options: "grp:alt_shift_toggle".into(),
        ..XkbLayouts::default()
    })
    .expect("the record");
    let seeded = snapshot(&config);
    let mut page = Keyboard::new(None);
    let mut ui = window.draw(&mut page);

    // At most four layouts, each of `available()`: one is held, three can be added.
    assert!(has_drop_down(&ui, "Layout 1"));
    assert!(!has_drop_down(&ui, "Layout 2"));
    assert!(layout_removes(&ui).is_empty(), "a lone layout is kept");
    for (n, code) in ["de", "fr", "it"].into_iter().enumerate() {
        choose(
            &window,
            &mut page,
            &mut ui,
            "Add a layout",
            &description(code),
        );
        assert!(window.dirty.take(), "a layout added draws the page again");
        ui = window.draw(&mut page);
        assert_eq!(held_layouts().len(), n + 2);
    }
    let held: Vec<String> = held_layouts()
        .into_iter()
        .map(|(layout, _)| layout)
        .collect();
    assert_eq!(held, ["us", "de", "fr", "it"]);
    assert!(
        !has_drop_down(&ui, "Add a layout"),
        "a fifth layout is not offered"
    );
    assert_eq!(layout_removes(&ui).len(), 4);

    // A layout changed in place, and one removed.
    choose(&window, &mut page, &mut ui, "Layout 2", &description("es"));
    assert_eq!(held_layouts()[1].0, "es");
    let remove = layout_removes(&ui)[0];
    page.event(&window.ctx(), &mut ui, &Event::Clicked(remove));
    let held: Vec<String> = held_layouts()
        .into_iter()
        .map(|(layout, _)| layout)
        .collect();
    assert_eq!(held, ["es", "fr", "it"]);
    ui = window.draw(&mut page);
    window.dirty.take();

    // The compose key keeps the other options; "None" clears only it.
    choose(&window, &mut page, &mut ui, "Compose key", "Right Alt");
    let options = keyboard::read().expect("the record").options;
    assert_eq!(options, "grp:alt_shift_toggle,compose:ralt");
    choose(&window, &mut page, &mut ui, "Compose key", "None");
    assert_eq!(
        keyboard::read().expect("the record").options,
        "grp:alt_shift_toggle"
    );

    // The repeat is held to the client's bounds, and the record's other fields keep their bytes.
    for (title, value, expected) in [("Repeat delay", 5000.0, 3000), ("Repeat rate", 80.0, 80)] {
        let id = slider(&ui, title);
        let event = ui.set_value(id, value).expect("the slider moved");
        page.event(&window.ctx(), &mut ui, &event);
        let xkb = keyboard::read().expect("the record");
        let got = if title == "Repeat delay" {
            xkb.repeat_delay
        } else {
            xkb.repeat_rate
        };
        assert_eq!(got, expected, "{title}");
    }
    let written = snapshot(&config);
    for field in ["rules", "model"] {
        assert_eq!(
            lines(&written, field),
            lines(&seeded, field),
            "{field} keeps its bytes"
        );
    }
    assert!(!window.dirty.take(), "every write succeeded");

    // A write the client refuses is shown on its row, and the control keeps what is stored.
    // The keyboard's directory is a file for the moment, which no permission of the test's
    // user decides: the client can neither lock nor replace the file under it.
    let dir = keyboard_dir();
    let kept = dir.with_extension("kept");
    ui = window.draw(&mut page);
    std::fs::rename(&dir, &kept).expect("move");
    std::fs::write(&dir, "not a directory").expect("a file in its place");
    choose(&window, &mut page, &mut ui, "Compose key", "Menu");
    std::fs::remove_file(&dir).expect("remove");
    std::fs::rename(&kept, &dir).expect("restore");
    assert!(window.dirty.take(), "the refusal draws the page again");
    assert_eq!(snapshot(&config), written, "nothing was written");
    ui = window.draw(&mut page);
    let id = drop_down(&ui, "Compose key");
    assert_eq!(ui.chosen(id), Some(0), "the control shows what holds");
    assert!(has_label(&ui, |text| text.starts_with("Not saved: ")));
}

/// The listing of the client's fixture, read through `shortcuts::list` from a store of its own.
fn fixture_listing(dir: &Path) -> shortcuts::Listing {
    std::fs::create_dir_all(dir).expect("mkdir");
    std::fs::copy(FIXTURE, dir.join("bindings.toml")).expect("the fixture");
    shortcuts::list(&Store::at(dir.to_owned())).expect("the fixture lists")
}

#[test]
fn collision_is_checked_against_the_bindings_the_client_lists() {
    let (_serial, config) = session();
    let listing = fixture_listing(&config.join("listing"));
    let bindings = bindings_from(&listing);
    let combo = |keys: &str| Combo::from_keys(keys).expect("keys");
    let taken = |action: &str, keys: &str| check_new(&bindings, action, &combo(keys));
    // A user's binding (Super+t runs foot), a default (Alt+F4 closes) and another document's.
    assert_eq!(
        taken("custom", "Super+T"),
        Err(Refusal::Taken("Run foot".into()))
    );
    assert_eq!(
        taken("custom", "alt+f4"),
        Err(Refusal::Taken("Close the window".into()))
    );
    assert_eq!(
        taken("custom", "Super+Space"),
        Err(Refusal::Taken("Switch input source".into()))
    );
    assert_eq!(
        taken("custom", "Super+c"),
        Err(Refusal::Taken("Control center".into()))
    );
    // Keys the fixture leaves free.
    assert_eq!(taken("custom", "Super+Alt+Shift+j"), Ok(()));
    assert_eq!(taken("custom", "Ctrl+Shift+F9"), Ok(()));
    // Another document's binding is reassigned, never removed.
    assert_eq!(
        check_remove(&bindings, "system:input_source_switch"),
        Err(Refusal::Protected("Switch input source".into()))
    );
    assert!(check_remove(&bindings, "control_center").is_err());
    assert_eq!(check_remove(&bindings, "workspace:3"), Ok(()));
}

#[test]
fn shortcuts_are_reassigned_and_removed_through_the_client() {
    let (_serial, config) = session();
    let window = Window::new();
    let file = seed_bindings(
        &config,
        &std::fs::read_to_string(FIXTURE).expect("the fixture"),
    );
    let store = Store::at(config.join(store::RELATIVE));
    let mut page = Keyboard::new(None);
    window.draw(&mut page);
    let at = |keys: &str| {
        shortcuts::list(&store)
            .expect("lists")
            .bindings
            .iter()
            .position(|listed| listed.keys() == keys)
            .unwrap_or_else(|| panic!("{keys} is not listed"))
    };
    let on = |keys: &str| {
        shortcuts::list(&store)
            .expect("lists")
            .bindings
            .into_iter()
            .find(|l| l.keys() == keys)
    };

    // A collision is refused with the holder's name, and the file is unchanged.
    let before = std::fs::read_to_string(&file).expect("bindings.toml");
    page.assign(&window.ctx(), at("Super+t"), &super_("space", |_| {}));
    assert_eq!(
        std::fs::read_to_string(&file).expect("bindings.toml"),
        before
    );
    let ui = {
        assert!(window.dirty.take(), "the refusal draws the page again");
        window.draw(&mut page)
    };
    assert!(
        has_label(&ui, |text| text
            .contains("Super+space is used by Switch input source")),
        "{:?}",
        labels(&ui)
    );

    // A combination of modifiers alone is refused, with a message, and nothing is written.
    let alone = Shortcut {
        modifiers: KeyModifiers::default(),
        key: None,
    };
    page.assign(&window.ctx(), at("Super+t"), &alone);
    assert_eq!(
        std::fs::read_to_string(&file).expect("bindings.toml"),
        before
    );
    let ui = window.draw(&mut page);
    assert!(has_label(&ui, |text| text.contains("needs a key")));

    // A default is reassigned: the action on the new keys, a `disable` on the old, and the
    // action listed once.
    let old = at("Super+space");
    assert!(matches!(
        on("Super+space").map(|l| l.origin),
        Some(Origin::Default)
    ));
    page.assign(&window.ctx(), old, &super_("space", |m| m.shift = true));
    assert!(on("Super+space").is_none(), "the old keys are off");
    let moved = on("Super+Shift+space").expect("the new keys are bound");
    assert_eq!(moved.action(), "system");
    assert_eq!(
        moved.binding.get("system").and_then(|v| v.as_str()),
        Some("input_source_switch")
    );
    let text = std::fs::read_to_string(&file).expect("bindings.toml");
    assert!(
        text.contains("Super+space") && text.contains("disable"),
        "{text}"
    );
    let count = shortcuts::list(&store)
        .expect("lists")
        .bindings
        .iter()
        .filter(|listed| {
            listed.binding.get("system").and_then(|v| v.as_str()) == Some("input_source_switch")
        })
        .count();
    assert_eq!(count, 1, "the action is listed once");

    // Another document's binding is not removed; the user's own is, and the default returns.
    let owned = at("Super+Shift+space");
    let before = std::fs::read_to_string(&file).expect("bindings.toml");
    page.remove(&window.ctx(), owned);
    assert_eq!(
        std::fs::read_to_string(&file).expect("bindings.toml"),
        before
    );
    let ui = window.draw(&mut page);
    assert!(has_label(&ui, |text| text.contains("can be reassigned, not removed")));
    let user = at("Super+q");
    assert_eq!(
        on("Super+q").map(|l| l.action().to_owned()).as_deref(),
        Some("workspace")
    );
    page.remove(&window.ctx(), user);
    let back = on("Super+q").expect("the default returns");
    assert_eq!(back.action(), "close");
    assert!(matches!(back.origin, Origin::Default));
}

/// The window splits its width between the sidebar and the page in equal halves, so the page,
/// with two layouts and the user's shortcuts, fits half of a 1280-pixel output: the window then
/// fits a 1920-pixel output at scale 1.5.
#[test]
fn the_page_fits_half_of_a_1280_pixel_output() {
    let (_serial, config) = session();
    let window = Window::new();
    keyboard::write(&XkbLayouts {
        layouts: ["us", "de"]
            .into_iter()
            .map(|layout| keyboard::Layout {
                layout: layout.into(),
                variant: String::new(),
            })
            .collect(),
        ..XkbLayouts::default()
    })
    .expect("the record");
    seed_bindings(
        &config,
        &std::fs::read_to_string(FIXTURE).expect("the fixture"),
    );
    let mut page = Keyboard::new(None);
    let mut ui = window.draw(&mut page);
    assert_eq!(layout_removes(&ui).len(), 2);
    let (width, _) = ui.layout();
    assert!(width <= 640.0, "the page is {width} pixels wide");
}

/// A write draws the page anew, and the focus stays on the control that made it, which keeps
/// the view on its row and the refusal shown there; a page the window left and shows again
/// takes no focus.
#[test]
fn a_page_drawn_anew_keeps_the_focus_on_the_control_used() {
    let (_serial, config) = session();
    let window = Window::new();
    seed_bindings(
        &config,
        &std::fs::read_to_string(FIXTURE).expect("the fixture"),
    );
    let store = Store::at(config.join(store::RELATIVE));
    let mut page = Keyboard::new(None);
    let mut ui = Ui::new("Settings", window.look.theme.clone(), false);
    let column = ui.add(Ui::ROOT, Kind::Column);
    let draw = |page: &mut Keyboard, ui: &mut Ui| {
        ui.remove_children(column);
        page.draw(&window.ctx(), ui, column);
        ui.layout();
    };
    let capture = |ui: &Ui| {
        ui.focus()
            .filter(|&focus| matches!(ui.widget(focus).kind, Kind::Shortcut(_)))
            .and_then(|focus| ui.description(focus).map(str::to_owned))
    };
    draw(&mut page, &mut ui);
    // The last binding the user can reassign, below the fold of the page's view.
    let listing = shortcuts::list(&store).expect("lists").bindings;
    let at = listing
        .iter()
        .rposition(|listed| !listed.protected && listed.keys() != "Super+space")
        .expect("a binding to reassign");
    let name = Some(holder_name(&listing[at]));
    let used = widgets(&ui)
        .into_iter()
        .find(|&id| {
            matches!(ui.widget(id).kind, Kind::Shortcut(_)) && ui.description(id) == name.as_deref()
        })
        .expect("its capture");
    ui.set_focus(Some(used));
    assert_eq!(capture(&ui), name);

    page.turn(&window.ctx(), &mut ui);
    page.assign(&window.ctx(), at, &super_("space", |_| {}));
    assert!(window.dirty.take(), "the refusal draws the page again");
    draw(&mut page, &mut ui);
    assert_eq!(capture(&ui), name);
    let rect = |id: WidgetId| ui.widget(id).rect;
    let view = widgets(&ui)
        .into_iter()
        .find(|&id| matches!(ui.widget(id).kind, Kind::Scroll { .. }))
        .map(rect)
        .expect("the page's view");
    let refusal = widgets(&ui)
        .into_iter()
        .find(|&id| matches!(&ui.widget(id).kind, Kind::Label(text) if text.contains("is used by")))
        .map(rect)
        .expect("the refusal");
    assert!(
        refusal.y >= view.y && refusal.y + refusal.h <= view.y + view.h,
        "the refusal {refusal:?} is outside the view {view:?}"
    );

    page.turn(&window.ctx(), &mut ui);
    // As the window leaves a page: its column is laid out empty before the next one is drawn.
    page.leave();
    ui.remove_children(column);
    ui.layout();
    draw(&mut page, &mut ui);
    assert_eq!(capture(&ui), None, "a page shown again takes no focus");
}

/// The titles of the layouts are their places: the focus on a Remove stays with its layout
/// when the places change, and a removed layout passes it to no other.
#[test]
fn the_focus_on_remove_follows_its_layout_and_passes_to_no_other() {
    let (_serial, _config) = session();
    let window = Window::new();
    let write = |codes: &[&str]| {
        keyboard::write(&XkbLayouts {
            layouts: codes
                .iter()
                .map(|code| keyboard::Layout {
                    layout: (*code).into(),
                    variant: String::new(),
                })
                .collect(),
            ..XkbLayouts::default()
        })
        .expect("the record");
    };
    let mut page = Keyboard::new(None);
    let mut ui = Ui::new("Settings", window.look.theme.clone(), false);
    let column = ui.add(Ui::ROOT, Kind::Column);
    // As the window draws again after a turn.
    let draw = |page: &mut Keyboard, ui: &mut Ui| {
        page.turn(&window.ctx(), ui);
        ui.remove_children(column);
        page.draw(&window.ctx(), ui, column);
        ui.layout();
    };
    let remove = |ui: &Ui, title: &str| {
        layout_removes(ui)
            .into_iter()
            .find(|&id| ui.description(id) == Some(title))
    };
    write(&["us", "de", "fr"]);
    draw(&mut page, &mut ui);
    let german = remove(&ui, "Layout 2");
    ui.set_focus(german);
    assert!(german.is_some() && ui.focus() == german);

    write(&["de", "fr"]);
    draw(&mut page, &mut ui);
    assert_eq!(
        ui.focus(),
        remove(&ui, "Layout 1"),
        "it moved to the first place"
    );

    write(&["fr", "us"]);
    draw(&mut page, &mut ui);
    let focused = ui.focus();
    assert!(
        !layout_removes(&ui).iter().any(|&id| focused == Some(id)),
        "the focus passed to the Remove of another layout"
    );
}

#[test]
fn absent_rows_have_no_node_and_an_unreadable_file_leaves_one_note() {
    let (_serial, config) = session();
    let window = Window::new();
    let mut page = Keyboard::new(None);
    let ui = window.draw(&mut page);
    let names: Vec<String> = labels(&ui);
    assert!(
        !names
            .iter()
            .any(|text| text.to_lowercase().starts_with("input sources")),
        "no row for the input sources: {names:?}"
    );
    assert!(has_label(&ui, |text| text == "Shortcuts"));
    for id in widgets(&ui) {
        if let Kind::Group(name) = &ui.widget(id).kind {
            assert!(!name.to_lowercase().starts_with("input sources"), "{name}");
        }
    }

    // A newer schema is not read: one note in place of the list, the file unchanged.
    let newer = "schema = 2\n[[binding]]\nkeys = \"Super+t\"\naction = \"close\"\n";
    let file = seed_bindings(&config, newer);
    let ui = window.draw(&mut page);
    assert!(has_label(&ui, |text| text
        .starts_with("The shortcuts cannot be read: ")));
    assert!(
        !widgets(&ui)
            .into_iter()
            .any(|id| matches!(ui.widget(id).kind, Kind::Shortcut(_))),
        "no capture over a file the page cannot read"
    );
    assert_eq!(
        std::fs::read_to_string(&file).expect("bindings.toml"),
        newer
    );
}

/// What `SetX11Keyboard` was called with: layout, model, variant, options, convert, interactive,
/// then whether the message allowed interactive authorisation (its header's flag, which polkit
/// needs to ask for a password).
type Call = (String, String, String, String, bool, bool, bool);

/// The model the fake localed holds, which the page must send back unchanged.
const MODEL: &str = "pc105";

/// A fake `org.freedesktop.locale1` on a peer-to-peer connection, holding `MODEL` as its
/// `X11Model`: what `SetX11Keyboard` was called with, and whether it answers `AccessDenied`.
struct FakeLocaled {
    calls: Rc<RefCell<Vec<Call>>>,
    deny: Rc<Cell<bool>>,
    _server: gio::DBusServer,
    _served: Rc<RefCell<Vec<gio::DBusConnection>>>,
    client: gio::DBusConnection,
}

const LOCALED_XML: &str = r#"<node><interface name="org.freedesktop.locale1">
<method name="SetX11Keyboard">
<arg type="s" name="layout" direction="in"/><arg type="s" name="model" direction="in"/>
<arg type="s" name="variant" direction="in"/><arg type="s" name="options" direction="in"/>
<arg type="b" name="convert" direction="in"/><arg type="b" name="interactive" direction="in"/>
</method><property name="X11Model" type="s" access="read"/></interface></node>"#;

fn fake_localed(dir: &Path) -> FakeLocaled {
    let address = format!("unix:path={}", dir.join("locale1.sock").display());
    let server = gio::DBusServer::new_sync(
        &address,
        gio::DBusServerFlags::AUTHENTICATION_ALLOW_ANONYMOUS,
        &gio::dbus_generate_guid(),
        None,
        gio::Cancellable::NONE,
    )
    .expect("a private bus");
    let calls = Rc::new(RefCell::new(Vec::new()));
    let deny = Rc::new(Cell::new(false));
    let served = Rc::new(RefCell::new(Vec::new()));
    let interface = gio::DBusNodeInfo::for_xml(LOCALED_XML)
        .expect("xml")
        .lookup_interface("org.freedesktop.locale1")
        .expect("the interface");
    {
        let (calls, deny, served) = (calls.clone(), deny.clone(), served.clone());
        server.connect_new_connection(move |_, connection| {
            let (calls, deny) = (calls.clone(), deny.clone());
            connection
                .register_object("/org/freedesktop/locale1", &interface)
                .method_call(move |_, _, _, _, method, parameters, invocation| {
                    assert_eq!(method, "SetX11Keyboard");
                    let text = |at| {
                        parameters
                            .child_value(at)
                            .str()
                            .unwrap_or_default()
                            .to_owned()
                    };
                    let flag = |at| parameters.child_value(at).get::<bool>().unwrap_or_default();
                    let asks = invocation
                        .message()
                        .flags()
                        .contains(gio::DBusMessageFlags::ALLOW_INTERACTIVE_AUTHORIZATION);
                    calls.borrow_mut().push((
                        text(0),
                        text(1),
                        text(2),
                        text(3),
                        flag(4),
                        flag(5),
                        asks,
                    ));
                    if deny.get() {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.AccessDenied",
                            "Interactive authentication required.",
                        );
                    } else {
                        invocation.return_value(None);
                    }
                })
                .property(|_, _, _, _, name| {
                    assert_eq!(name, "X11Model");
                    glib::variant::ToVariant::to_variant(MODEL)
                })
                .build()
                .expect("registered");
            served.borrow_mut().push(connection.clone());
            true
        });
    }
    server.start();
    let client = glib::MainContext::default()
        .block_on(gio::DBusConnection::for_address_future(
            &server.client_address(),
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
            None,
        ))
        .expect("a client");
    FakeLocaled {
        calls,
        deny,
        _server: server,
        _served: served,
        client,
    }
}

/// Runs GLib's main context until `done`, for at most five seconds.
fn pump(done: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    for _ in 0..500 {
        while context.iteration(false) {}
        if done() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("nothing happened in five seconds");
}

/// Draws the page, with GLib's main context run between, until `wanted` holds of it, for at most
/// five seconds.
fn until(window: &Window, page: &mut Keyboard, wanted: impl Fn(&Ui) -> bool) -> Ui {
    let context = glib::MainContext::default();
    for _ in 0..500 {
        while context.iteration(false) {}
        let ui = window.draw(page);
        if wanted(&ui) {
            return ui;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the page never showed what the test waits for");
}

#[test]
fn localed_is_called_once_per_click_with_the_layouts_the_page_holds() {
    let (_serial, config) = session();
    let window = Window::new();
    keyboard::write(&XkbLayouts {
        layouts: vec![
            keyboard::Layout {
                layout: "us".into(),
                variant: "intl".into(),
            },
            keyboard::Layout {
                layout: "de".into(),
                variant: String::new(),
            },
        ],
        options: "compose:ralt".into(),
        ..XkbLayouts::default()
    })
    .expect("the record");
    let fake = fake_localed(&config);
    let mut page = Keyboard::new(Some(fake.client.clone()));
    let mut ui = window.draw(&mut page);
    let apply = button(&ui, "Apply");
    assert_eq!(apply.len(), 1, "one row for the system keyboard");
    window.dirty.take();

    page.event(&window.ctx(), &mut ui, &Event::Clicked(apply[0]));
    // A second click before localed answers is not a second call.
    page.event(&window.ctx(), &mut ui, &Event::Clicked(apply[0]));
    let waiting = window.draw(&mut page);
    assert!(has_label(&waiting, |text| text == "Waiting for the system"));
    pump(|| !fake.calls.borrow().is_empty());
    let ui = until(&window, &mut page, |ui| {
        has_label(ui, |text| text == "Sent to the system")
    });
    assert_eq!(
        *fake.calls.borrow(),
        [(
            "us,de".to_owned(),
            MODEL.to_owned(),
            "intl,".to_owned(),
            "compose:ralt".to_owned(),
            true,
            true,
            true
        )],
        "SetX11Keyboard(layout, model, variant, options, convert, interactive), allowing \
         interactive authorisation"
    );
    assert!(has_label(&ui, |text| text == "Sent to the system"));

    // Layouts changed after the call are not what localed was sent: the row is as before it.
    let sent = keyboard::read().expect("the record");
    keyboard::write(&XkbLayouts {
        layouts: sent.layouts[..1].to_vec(),
        ..sent.clone()
    })
    .expect("one layout");
    let ui = window.draw(&mut page);
    assert!(
        !has_label(&ui, |text| text == "Sent to the system"),
        "{:?}",
        labels(&ui)
    );
    assert!(has_label(&ui, |text| text
        == "Use these layouts and options when you sign in"));
    keyboard::write(&sent).expect("the layouts sent");
    let ui = window.draw(&mut page);
    assert!(
        has_label(&ui, |text| text == "Sent to the system"),
        "the sent keymap again"
    );

    // A refusal is shown on the row and changes nothing else.
    fake.deny.set(true);
    let record = snapshot(&config);
    let mut ui = window.draw(&mut page);
    let apply = button(&ui, "Apply");
    page.event(&window.ctx(), &mut ui, &Event::Clicked(apply[0]));
    let ui = until(&window, &mut page, |ui| {
        has_label(ui, |text| text.starts_with("Not saved: "))
    });
    // The reason as localed gave it, without the remote error's name in front.
    assert!(
        has_label(&ui, |text| text
            == "Not saved: Interactive authentication required."),
        "{:?}",
        labels(&ui)
    );
    // Spoken once, and gone when the page is left.
    assert_eq!(
        page.refusal().as_deref(),
        Some("Not saved: Interactive authentication required.")
    );
    assert_eq!(page.refusal(), None);
    page.leave();
    let ui = window.draw(&mut page);
    assert!(
        !has_label(&ui, |text| text.starts_with("Not saved: ")),
        "{:?}",
        labels(&ui)
    );
    assert_eq!(snapshot(&config), record);
    assert_eq!(fake.calls.borrow().len(), 2, "once per click");
}

#[test]
fn a_refusal_for_layouts_no_longer_held_is_never_spoken() {
    let (_serial, config) = session();
    let window = Window::new();
    let layout = |layout: &str| keyboard::Layout {
        layout: layout.into(),
        variant: String::new(),
    };
    let sent = XkbLayouts {
        layouts: vec![layout("us"), layout("de")],
        ..XkbLayouts::default()
    };
    keyboard::write(&sent).expect("the record");
    let fake = fake_localed(&config);
    fake.deny.set(true);
    let mut page = Keyboard::new(Some(fake.client.clone()));
    let mut ui = window.draw(&mut page);
    let apply = button(&ui, "Apply");
    page.event(&window.ctx(), &mut ui, &Event::Clicked(apply[0]));
    window.dirty.take();

    // The layouts change before localed refuses: the row no longer shows that refusal.
    keyboard::write(&XkbLayouts {
        layouts: vec![layout("us")],
        ..sent.clone()
    })
    .expect("one layout");
    pump(|| window.dirty.take());
    assert_eq!(page.refusal(), None);
    keyboard::write(&sent).expect("the layouts sent");
    assert_eq!(page.refusal(), None, "not spoken later either");
}

#[test]
fn a_record_that_cannot_be_read_sends_nothing_and_leaves_no_refusal_once_it_can() {
    let (_serial, config) = session();
    let window = Window::new();
    keyboard::write(&XkbLayouts {
        layouts: vec![keyboard::Layout {
            layout: "us".into(),
            variant: String::new(),
        }],
        ..XkbLayouts::default()
    })
    .expect("the record");
    let record = keyboard_dir().join(keyboard::FILE);
    let good = std::fs::read_to_string(&record).expect("the record's text");
    let fake = fake_localed(&config);
    let mut page = Keyboard::new(Some(fake.client.clone()));
    let mut ui = window.draw(&mut page);
    let apply = button(&ui, "Apply");

    // Apply while the record cannot be read: nothing is sent, and the page says why.
    std::fs::write(&record, "schema = ").expect("break the record");
    page.event(&window.ctx(), &mut ui, &Event::Clicked(apply[0]));
    let ui = window.draw(&mut page);
    assert!(has_label(&ui, |text| text
        .starts_with("The keyboard settings cannot be read: ")));

    // Readable again: the row is as before any call, with no refusal left from the failure.
    std::fs::write(&record, good).expect("restore the record");
    let ui = window.draw(&mut page);
    assert!(
        !has_label(&ui, |text| text.starts_with("Not saved: ")),
        "{:?}",
        labels(&ui)
    );
    assert!(has_label(&ui, |text| text
        == "Use these layouts and options when you sign in"));
    while glib::MainContext::default().iteration(false) {}
    assert!(fake.calls.borrow().is_empty(), "localed is not called");
}

/// Two shortcuts may have one title: the focus on a Remove stays with its own binding.
#[test]
fn the_focus_on_remove_stays_on_the_second_of_two_rows_with_one_title() {
    let (_serial, config) = session();
    let window = Window::new();
    seed_bindings(
        &config,
        &std::fs::read_to_string(FIXTURE).expect("the fixture"),
    );
    let mut page = Keyboard::new(None);
    let mut ui = Ui::new("Settings", window.look.theme.clone(), false);
    let column = ui.add(Ui::ROOT, Kind::Column);
    let draw = |page: &mut Keyboard, ui: &mut Ui| {
        ui.remove_children(column);
        page.draw(&window.ctx(), ui, column);
        ui.layout();
    };
    // The Removes of the first title that two of them share.
    let twins = |ui: &Ui| {
        let removes = button(ui, "Remove");
        removes
            .iter()
            .map(|&id| {
                removes
                    .iter()
                    .copied()
                    .filter(|&other| ui.description(other) == ui.description(id))
                    .collect::<Vec<_>>()
            })
            .find(|same| same.len() > 1)
            .expect("two rows with one title")
    };
    draw(&mut page, &mut ui);
    let second = twins(&ui)[1];
    ui.set_focus(Some(second));
    assert_eq!(ui.focus(), Some(second));

    draw(&mut page, &mut ui);
    assert_eq!(ui.focus(), Some(twins(&ui)[1]));
}
