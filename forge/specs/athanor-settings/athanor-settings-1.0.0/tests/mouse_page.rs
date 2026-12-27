//! The Mouse and Touchpad page (doc_settings.md SE16) against a private preference store (SE25):
//! its controls driven as the keyboard and an assistive technology drive them, and the keys
//! they write read back from `input.toml`. A test binary of its own, with one test: the page
//! finds the store through `XDG_CONFIG_HOME`, which is set once, before the page is made.

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings::info::Info;
use athanor_settings::pages::{mouse, Ctx, Notifier, Page};
use athanor_settings_core::registry::Registry;
use athanor_style::appearance::Appearance;
use athanor_sulphur_client::input::{self, Input, Setting, MOUSE_DEFAULTS, TOUCHPAD_DEFAULTS};
use athanor_sulphur_client::store::{self, Store};

/// What the page is lent, as the window lends it.
struct Window {
    look: athanor_settings::look::Look,
    registry: Registry,
    info: RefCell<Info>,
    dirty: Notifier,
}

impl Window {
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

fn widgets(ui: &Ui, id: WidgetId, out: &mut Vec<WidgetId>) {
    out.push(id);
    for &child in &ui.widget(id).children {
        widgets(ui, child, out);
    }
}

/// The widgets of the group `group`.
fn within(ui: &Ui, group: &str) -> Vec<WidgetId> {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    let id = all
        .into_iter()
        .find(|&id| matches!(&ui.widget(id).kind, Kind::Group(name) if name == group))
        .unwrap_or_else(|| panic!("no group {group:?}"));
    let mut out = Vec::new();
    widgets(ui, id, &mut out);
    out
}

/// The control of `group` named `name`: a switch, a drop-down or a slider.
fn control(ui: &Ui, group: &str, name: &str) -> WidgetId {
    within(ui, group)
        .into_iter()
        .find(|&id| match &ui.widget(id).kind {
            Kind::Switch { label, .. } => label == name,
            Kind::DropDown(drop) => drop.name() == name,
            // One slider in each group, its speed.
            Kind::Slider(_) => name == "Speed",
            _ => false,
        })
        .unwrap_or_else(|| panic!("no control {name:?} in {group:?}"))
}

fn controls(ui: &Ui) -> usize {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    all.iter()
        .filter(|&&id| {
            matches!(
                ui.widget(id).kind,
                Kind::Switch { .. } | Kind::DropDown(_) | Kind::Slider(_)
            )
        })
        .count()
}

fn labels(ui: &Ui) -> Vec<String> {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    all.into_iter()
        .filter_map(|id| match &ui.widget(id).kind {
            Kind::Label(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn store_dir(config: &Path) -> PathBuf {
    config.join(store::RELATIVE)
}

fn read(config: &Path) -> Input {
    input::read(&Store::at(store_dir(config))).expect("input.toml reads")
}

/// Every key of both sections and its stored value, so a write is seen to change one key only.
fn stored(input: &Input) -> Vec<(&'static str, &'static str, Option<Setting>)> {
    let mut out = Vec::new();
    for (key, _) in MOUSE_DEFAULTS {
        out.push(("mouse", *key, input.mouse.stored(key)));
    }
    for (key, _) in TOUCHPAD_DEFAULTS {
        out.push(("touchpad", *key, input.touchpad.stored(key)));
    }
    out
}

/// Hands the page the event of `id` after `change`, checks the write succeeded, and that
/// `section key` alone changed, to `expected`.
fn drive(
    window: &Window,
    page: &mut dyn Page,
    ui: &mut Ui,
    config: &Path,
    event: Event,
    (section, key, expected): (&str, &str, Setting),
) {
    let before = stored(&read(config));
    page.event(&window.ctx(), ui, &event);
    assert!(!window.dirty.take(), "{section} {key}: the write succeeded");
    let after = stored(&read(config));
    for ((s, k, was), (_, _, now)) in before.iter().zip(&after) {
        if *s == section && *k == key {
            assert_eq!(*now, Some(expected), "{section} {key}");
        } else {
            assert_eq!(was, now, "{s} {k} is left alone by {section} {key}");
        }
    }
}

fn toggle(
    window: &Window,
    page: &mut dyn Page,
    ui: &mut Ui,
    config: &Path,
    at: (&str, &str, &str),
    on: bool,
) {
    let (group, name, key) = at;
    let id = control(ui, group, name);
    let event = ui.set_active(id, on).expect("the switch changed");
    let section = group.to_lowercase();
    drive(
        window,
        page,
        ui,
        config,
        event,
        (&section, key, Setting::Boolean(on)),
    );
}

fn choose(
    window: &Window,
    page: &mut dyn Page,
    ui: &mut Ui,
    config: &Path,
    at: (&str, &str, &str),
    index: usize,
    expected: Setting,
) {
    let (group, name, key) = at;
    let id = control(ui, group, name);
    let Kind::DropDown(drop) = &ui.widget(id).kind else {
        unreachable!("a drop-down")
    };
    let items: Vec<String> = drop.items().to_vec();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    ui.set_drop_down(id, &items, index);
    let section = group.to_lowercase();
    drive(
        window,
        page,
        ui,
        config,
        Event::Changed(id),
        (&section, key, expected),
    );
}

fn chosen(ui: &Ui, group: &str, name: &str) -> Option<usize> {
    ui.chosen(control(ui, group, name))
}

#[test]
fn the_page_writes_its_key_of_input_toml_and_no_other() {
    let dir = std::env::temp_dir().join(format!("athanor-settings-mouse-{}", std::process::id()));
    let _stale = std::fs::remove_dir_all(&dir);
    let config = dir.join("config");
    std::fs::create_dir_all(&config).expect("mkdir");
    std::env::set_var("XDG_CONFIG_HOME", &config);
    std::env::set_var("HOME", &dir);
    let window = Window {
        look: athanor_settings::look::look(&Appearance::default()),
        registry: Registry::new(),
        info: RefCell::default(),
        dirty: Notifier::default(),
    };
    let mut page = mouse::new();
    let file = store_dir(&config).join(input::FILE);

    // No file: every row shows the value the compositor applies (D-4), and drawing writes nothing.
    let mut ui = window.draw(page.as_mut());
    assert_eq!(controls(&ui), 16, "6 mouse rows and 10 touchpad rows");
    assert!(!file.exists(), "drawing writes nothing");
    assert_eq!(chosen(&ui, "Mouse", "Acceleration"), Some(0), "adaptive");
    assert_eq!(chosen(&ui, "Mouse", "Primary button"), Some(0), "left");
    assert_eq!(chosen(&ui, "Mouse", "Scroll speed"), Some(1), "the default");
    assert_eq!(chosen(&ui, "Touchpad", "Touchpad"), Some(0), "on");
    assert_eq!(
        chosen(&ui, "Touchpad", "Click method"),
        Some(0),
        "by fingers"
    );
    assert_eq!(
        chosen(&ui, "Touchpad", "Scroll method"),
        Some(0),
        "two fingers"
    );
    assert!(ui.is_active(control(&ui, "Touchpad", "Tap to click")));
    assert!(ui.is_active(control(&ui, "Touchpad", "Tap and drag")));
    assert!(!ui.is_active(control(&ui, "Touchpad", "Drag lock")));
    assert!(ui.is_active(control(&ui, "Touchpad", "Disable while typing")));
    assert!(!ui.is_active(control(&ui, "Mouse", "Natural scrolling")));
    assert_eq!(ui.value(control(&ui, "Mouse", "Speed")), Some(0.0));

    // A table and a key the page does not write, from a newer image, stay.
    std::fs::create_dir_all(store_dir(&config)).expect("store");
    std::fs::write(
        &file,
        "schema = 1\nfuture = true\n[mouse]\nwheel_tilt = 3\n[gestures]\nthree_finger = \"workspace\"\n",
    )
    .expect("seed");

    let page = page.as_mut();
    let mouse = |name, key| ("Mouse", name, key);
    let pad = |name, key| ("Touchpad", name, key);
    for (at, on) in [
        (mouse("Natural scrolling", "natural_scroll"), true),
        (mouse("Middle click", "middle_button_emulation"), true),
        (pad("Tap to click", "tap_to_click"), false),
        (pad("Tap and drag", "tap_drag"), false),
        (pad("Drag lock", "tap_drag_lock"), true),
        (pad("Natural scrolling", "natural_scroll"), true),
        (pad("Disable while typing", "disable_while_typing"), false),
    ] {
        toggle(&window, page, &mut ui, &config, at, on);
    }
    choose(
        &window,
        page,
        &mut ui,
        &config,
        mouse("Acceleration", "acceleration_profile"),
        1,
        Setting::Choice("flat"),
    );
    choose(
        &window,
        page,
        &mut ui,
        &config,
        mouse("Primary button", "left_handed"),
        1,
        Setting::Boolean(true),
    );
    choose(
        &window,
        page,
        &mut ui,
        &config,
        mouse("Scroll speed", "scroll_factor"),
        4,
        Setting::Number(3.0),
    );
    choose(
        &window,
        page,
        &mut ui,
        &config,
        pad("Touchpad", "state"),
        2,
        Setting::Choice("disabled_on_external_mouse"),
    );
    choose(
        &window,
        page,
        &mut ui,
        &config,
        pad("Tapping with more fingers", "tap_button_map"),
        1,
        Setting::Choice("left_middle_right"),
    );
    choose(
        &window,
        page,
        &mut ui,
        &config,
        pad("Click method", "click_method"),
        1,
        Setting::Choice("button_areas"),
    );
    for (index, method) in [
        (1, "edge"),
        (2, "on_button_down"),
        (3, "no_scroll"),
        (0, "two_finger"),
    ] {
        choose(
            &window,
            page,
            &mut ui,
            &config,
            pad("Scroll method", "scroll_method"),
            index,
            Setting::Choice(method),
        );
    }
    for (group, section) in [("Mouse", "mouse"), ("Touchpad", "touchpad")] {
        let id = control(&ui, group, "Speed");
        let event = ui.set_value(id, -0.5).expect("the slider moved");
        drive(
            &window,
            page,
            &mut ui,
            &config,
            event,
            (section, "speed", Setting::Number(-0.5)),
        );
    }
    let text = std::fs::read_to_string(&file).expect("input.toml");
    assert!(text.contains("future = true"), "{text}");
    assert!(text.contains("wheel_tilt = 3"), "{text}");
    assert!(text.contains("three_finger = \"workspace\""), "{text}");

    // A stored file is shown as stored; a scroll speed between the choices shows the nearest.
    std::fs::write(
        &file,
        "schema = 1\n[mouse]\nscroll_factor = 2.3\nleft_handed = true\n\
         [touchpad]\nstate = \"disabled\"\nclick_method = \"button_areas\"\n",
    )
    .expect("seed");
    let mut ui = window.draw(page);
    assert_eq!(
        chosen(&ui, "Mouse", "Scroll speed"),
        Some(3),
        "2.3 shows as 2"
    );
    assert_eq!(chosen(&ui, "Mouse", "Primary button"), Some(1));
    assert_eq!(chosen(&ui, "Touchpad", "Touchpad"), Some(1));
    assert_eq!(chosen(&ui, "Touchpad", "Click method"), Some(1));

    // A store the writer refuses is left as it is: a newer schema, which the page cannot read
    // either, so it shows why in place of the rows.
    let newer = "schema = 2\n[mouse]\nnatural_scroll = false\n";
    std::fs::write(&file, newer).expect("seed");
    let id = control(&ui, "Mouse", "Natural scrolling");
    let event = ui.set_active(id, true).expect("the switch changed");
    page.event(&window.ctx(), &mut ui, &event);
    assert!(window.dirty.take(), "the refusal redraws the page");
    assert_eq!(std::fs::read_to_string(&file).expect("input.toml"), newer);
    let ui = window.draw(page);
    assert_eq!(controls(&ui), 0, "no row over a file the page cannot read");
    let shown = labels(&ui);
    assert!(
        shown
            .iter()
            .any(|text| text.starts_with("The input settings cannot be read: ")),
        "{shown:?}"
    );

    // A file the reader takes and the writer refuses, a symbolic link, which a rewrite would
    // replace: the row says why, and the file is unchanged.
    let target = dir.join("elsewhere.toml");
    std::fs::write(&target, "schema = 1\n").expect("target");
    std::fs::remove_file(&file).expect("remove");
    std::os::unix::fs::symlink(&target, &file).expect("link");
    let mut ui = window.draw(page);
    let id = control(&ui, "Mouse", "Natural scrolling");
    let event = ui.set_active(id, true).expect("the switch changed");
    page.event(&window.ctx(), &mut ui, &event);
    assert!(window.dirty.take(), "the refusal redraws the page");
    assert_eq!(
        std::fs::read_to_string(&target).expect("target"),
        "schema = 1\n"
    );
    let ui = window.draw(page);
    assert!(
        !ui.is_active(control(&ui, "Mouse", "Natural scrolling")),
        "the switch shows what holds"
    );
    let shown = labels(&ui);
    assert!(
        shown
            .iter()
            .any(|text| text.starts_with("Not saved: ") && text.contains("symbolic link")),
        "{shown:?}"
    );
    std::fs::remove_dir_all(&dir).expect("cleanup");
}
