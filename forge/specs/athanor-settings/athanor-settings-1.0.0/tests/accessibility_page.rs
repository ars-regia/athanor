//! The Accessibility page (doc_settings.md SE18) against a private keyfile backend (SE25): its
//! controls driven as the keyboard and an assistive technology drive them, and the keys they
//! write read back from the keyfile. A test binary of its own, with one test: GIO reads the
//! backend, the schema directory and the user's configuration directory once per process, from
//! the environment, and the page's writes, high contrast's through the apply function among
//! them, go to the default backend.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use athanor_sal::{Event, Key, Kind, Ui, WidgetId};
use athanor_settings::gsettings::Store;
use athanor_settings::info::Info;
use athanor_settings::pages::{accessibility, Ctx, Notifier, Page};
use athanor_settings_core::registry::Registry;
use athanor_settings_core::writes::{handle, keys_of};
use athanor_style::appearance::Appearance;

/// GNOME's schemas the page writes, with the enumerations the interface schema names.
const GNOME: &[&str] = &[
    "org.gnome.desktop.a11y.gschema.xml",
    "org.gnome.desktop.a11y.applications.gschema.xml",
    "org.gnome.desktop.a11y.interface.gschema.xml",
    "org.gnome.desktop.a11y.keyboard.gschema.xml",
    "org.gnome.desktop.interface.gschema.xml",
    "org.gnome.desktop.enums.xml",
];

/// A fresh directory of this run: GSettings' schemas, the user's configuration with a keyboard
/// record whose repeat the page shows, and the keyfile, set in the environment before anything
/// of GIO runs. Returns the keyfile's path.
fn private_session() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("athanor-settings-a11y-{}", std::process::id()));
    let _stale = std::fs::remove_dir_all(&dir);
    let schemas = dir.join("schemas");
    std::fs::create_dir_all(&schemas).expect("mkdir");
    for name in GNOME {
        let source = Path::new("/usr/share/glib-2.0/schemas").join(name);
        std::fs::copy(&source, schemas.join(name)).unwrap_or_else(|error| {
            panic!(
                "{}: {error}; install gsettings-desktop-schemas",
                source.display()
            )
        });
    }
    let athanor = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.appearance.gschema.xml");
    std::fs::copy(
        &athanor,
        schemas.join("org.athanor.desktop.appearance.gschema.xml"),
    )
    .expect("Athanor's appearance schema");
    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(&schemas)
        .status()
        .expect("glib-compile-schemas");
    assert!(status.success(), "the schemas compile: {status}");
    let config = dir.join("config");
    let xkb = config.join("cosmic/com.system76.CosmicComp/v1");
    std::fs::create_dir_all(&xkb).expect("mkdir");
    std::fs::write(
        xkb.join("xkb_config"),
        "(rules: \"\", model: \"pc105\", layout: \"us\", variant: \"\", options: None, repeat_delay: 250, repeat_rate: 40)",
    )
    .expect("the keyboard record");
    std::env::set_var("GSETTINGS_BACKEND", "keyfile");
    std::env::set_var("GSETTINGS_SCHEMA_DIR", &schemas);
    std::env::set_var("XDG_CONFIG_HOME", &config);
    std::env::set_var("HOME", &dir);
    config.join("glib-2.0/settings/keyfile")
}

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

/// The page's widgets in the order they were added, which is the Tab order.
fn widgets(ui: &Ui, id: WidgetId, out: &mut Vec<WidgetId>) {
    out.push(id);
    for &child in &ui.widget(id).children {
        widgets(ui, child, out);
    }
}

fn switch(ui: &Ui, title: &str) -> WidgetId {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    all.into_iter()
        .find(|&id| matches!(&ui.widget(id).kind, Kind::Switch { label, .. } if label == title))
        .unwrap_or_else(|| panic!("no switch {title:?}"))
}

fn drop_down(ui: &Ui, name: &str) -> WidgetId {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    all.into_iter()
        .find(|&id| matches!(&ui.widget(id).kind, Kind::DropDown(drop) if drop.name() == name))
        .unwrap_or_else(|| panic!("no drop-down {name:?}"))
}

fn sliders(ui: &Ui) -> Vec<WidgetId> {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    all.into_iter()
        .filter(|&id| matches!(ui.widget(id).kind, Kind::Slider(_)))
        .collect()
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

/// Every `schema key` the keyfile holds: a group is a schema's path, `/` for `.`.
fn written(keyfile: &Path) -> BTreeSet<String> {
    let text = std::fs::read_to_string(keyfile).unwrap_or_default();
    let mut schema = String::new();
    let mut keys = BTreeSet::new();
    for line in text.lines() {
        if let Some(group) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            schema = group.trim_matches('/').replace('/', ".");
        } else if let Some((key, _)) = line.split_once('=') {
            keys.insert(format!("{schema} {key}"));
        }
    }
    keys
}

fn read<T>(schema: &str, key: &str) -> T
where
    T: athanor_settings_core::writes::Value
        + glib::variant::FromVariant
        + glib::variant::StaticVariantType,
{
    let handle = handle::<T>("accessibility", schema, key).expect("in the table");
    Store::default().read(&handle).expect("readable")
}

/// Toggles switch `title` to `on` as a click does, and hands the page its event.
fn toggle(window: &Window, page: &mut dyn Page, ui: &mut Ui, title: &str, on: bool) {
    let id = switch(ui, title);
    let event = ui.set_active(id, on).expect("the switch changed");
    page.event(&window.ctx(), ui, &event);
    assert!(!window.dirty.take(), "{title}: the write succeeded");
}

/// Chooses item `at` of drop-down `name`, as its menu does.
fn choose(window: &Window, page: &mut dyn Page, ui: &mut Ui, name: &str, at: usize) {
    let id = drop_down(ui, name);
    let Kind::DropDown(drop) = &ui.widget(id).kind else {
        unreachable!("a drop-down")
    };
    let items: Vec<String> = drop.items().to_vec();
    let items: Vec<&str> = items.iter().map(String::as_str).collect();
    ui.set_drop_down(id, &items, at);
    page.event(&window.ctx(), ui, &Event::Changed(id));
    assert!(!window.dirty.take(), "{name}: the write succeeded");
}

#[test]
fn the_page_writes_the_keys_of_ax2_and_no_others() {
    let keyfile = private_session();
    let window = Window {
        look: athanor_settings::look::look(&Appearance::default()),
        registry: Registry::new(),
        info: RefCell::default(),
        dirty: Notifier::default(),
    };
    let mut page = accessibility::new();
    let mut ui = window.draw(page.as_mut());

    // Criterion 8: every control is named, and Tab reaches each once, in order, then wraps.
    let switches = [
        "Always show the accessibility menu",
        "Screen reader",
        "Magnifier",
        "High contrast",
        "Reduce motion",
        "Status shapes",
        "On-screen keyboard",
        "Sticky keys",
        "Slow keys",
        "Bounce keys",
    ];
    let mut controls: Vec<WidgetId> = switches.iter().map(|title| switch(&ui, title)).collect();
    controls.push(drop_down(&ui, "Text size"));
    controls.push(drop_down(&ui, "Cursor size"));
    let delays = sliders(&ui);
    assert_eq!(delays.len(), 2, "the delays of slow and bounce keys");
    controls.extend(&delays);
    let mut order = Vec::new();
    widgets(&ui, Ui::ROOT, &mut order);
    order.retain(|id| controls.contains(id));
    assert_eq!(order.len(), controls.len(), "no control is twice");
    for &expected in &order {
        ui.key(Key::Tab);
        assert_eq!(ui.focus(), Some(expected), "the Tab order is the page's");
    }
    ui.key(Key::Tab);
    assert_eq!(
        ui.focus(),
        order.first().copied(),
        "Tab comes back round to the first"
    );

    // Criterion 7: keyboard repeat as the Keyboard page's store holds it, shown and not written.
    let shown = labels(&ui);
    assert!(shown.iter().any(|text| text == "250 ms"), "{shown:?}");
    assert!(
        shown.iter().any(|text| text == "40 per second"),
        "{shown:?}"
    );
    // Criterion 4: AX9's note under the cursor size.
    assert!(
        shown
            .iter()
            .any(|text| text.contains("changes at the next login")),
        "{shown:?}"
    );
    assert!(written(&keyfile).is_empty(), "drawing writes nothing");

    // Criteria 2 and 9: each switch writes its key; reduced motion is the key's inverse.
    let page = page.as_mut();
    for (title, schema, key) in [
        (
            "Always show the accessibility menu",
            "org.gnome.desktop.a11y",
            "always-show-universal-access-status",
        ),
        (
            "Screen reader",
            "org.gnome.desktop.a11y.applications",
            "screen-reader-enabled",
        ),
        (
            "Magnifier",
            "org.gnome.desktop.a11y.applications",
            "screen-magnifier-enabled",
        ),
        (
            "High contrast",
            "org.gnome.desktop.a11y.interface",
            "high-contrast",
        ),
        (
            "Status shapes",
            "org.gnome.desktop.a11y.interface",
            "show-status-shapes",
        ),
        (
            "On-screen keyboard",
            "org.gnome.desktop.a11y.applications",
            "screen-keyboard-enabled",
        ),
        (
            "Sticky keys",
            "org.gnome.desktop.a11y.keyboard",
            "stickykeys-enable",
        ),
        (
            "Slow keys",
            "org.gnome.desktop.a11y.keyboard",
            "slowkeys-enable",
        ),
        (
            "Bounce keys",
            "org.gnome.desktop.a11y.keyboard",
            "bouncekeys-enable",
        ),
    ] {
        toggle(&window, page, &mut ui, title, true);
        assert!(read::<bool>(schema, key), "{title} on");
        toggle(&window, page, &mut ui, title, false);
        assert!(!read::<bool>(schema, key), "{title} off");
    }
    let interface = "org.gnome.desktop.interface";
    toggle(&window, page, &mut ui, "Reduce motion", true);
    assert!(!read::<bool>(interface, "enable-animations"));
    toggle(&window, page, &mut ui, "Reduce motion", false);
    assert!(read::<bool>(interface, "enable-animations"));
    // The reader turns every toolkit's accessibility on, and leaves it on when it stops.
    assert!(read::<bool>(interface, "toolkit-accessibility"));

    // Criterion 3: large text at AX9's three factors.
    for (at, factor) in [(2, 1.5), (1, 1.25), (0, 1.0)] {
        choose(&window, page, &mut ui, "Text size", at);
        assert_eq!(read::<f64>(interface, "text-scaling-factor"), factor);
    }
    choose(&window, page, &mut ui, "Cursor size", 2);
    assert_eq!(read::<i32>(interface, "cursor-size"), 48);

    // Criterion 5: the delays, held to 0 to 2000 ms.
    let keyboard = "org.gnome.desktop.a11y.keyboard";
    for (slider, key) in delays.iter().zip(["slowkeys-delay", "bouncekeys-delay"]) {
        for (value, stored) in [(2000.0, 2000), (0.0, 0), (450.0, 450)] {
            if let Some(event) = ui.set_value(*slider, value) {
                page.event(&window.ctx(), &mut ui, &event);
            }
            assert_eq!(read::<i32>(keyboard, key), stored, "{key}");
        }
    }

    // Criterion 1: what was written is the table's Accessibility keys, all of them and no other.
    let expected: BTreeSet<String> = keys_of("accessibility").into_iter().collect();
    assert_eq!(written(&keyfile), expected);
}
