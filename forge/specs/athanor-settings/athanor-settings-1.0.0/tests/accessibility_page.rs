//! The Accessibility page (doc_settings.md SE18) against a private dconf (SE25): its controls
//! driven as the keyboard and an assistive technology drive them, and the keys they write read
//! back from the user's database, which a dconf service on a private bus writes in a temporary
//! home. A test binary of its own, with one test: GIO reads the backend, the schema directory and
//! the user's configuration directory once per process, from the environment, and the page's
//! writes go to dconf, GIO's through its dconf backend and high contrast's through the apply
//! function, which writes through dconf's service without GIO (#1877).

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::SystemTime;

use athanor_sal::{Event, Key, Kind, Ui, WidgetId};
use athanor_settings::gsettings::Store;
use athanor_settings::info::Info;
use athanor_settings::pages::{accessibility, Ctx, Notifier, Page};
use athanor_settings_core::registry::Registry;
use athanor_settings_core::writes::{handle, keys_of};
use athanor_style::appearance::Appearance;
use athanor_sulphur_client::{accessibility as magnifier, keyboard};

/// GNOME's schemas the page writes, with the enumerations the interface schema names.
const GNOME: &[&str] = &[
    "org.gnome.desktop.a11y.gschema.xml",
    "org.gnome.desktop.a11y.applications.gschema.xml",
    "org.gnome.desktop.a11y.interface.gschema.xml",
    "org.gnome.desktop.a11y.keyboard.gschema.xml",
    "org.gnome.desktop.interface.gschema.xml",
    "org.gnome.desktop.enums.xml",
];

/// The private session: its bus, and what must not change outside it.
struct Session {
    bus: Child,
    /// The real user's database, where the user's dconf writes (`$XDG_CONFIG_HOME/dconf/user`),
    /// as [`real`] found it before the run.
    real: Real,
}

/// Whether a database's directory exists, and the database's modification time: what a write
/// of the test would change, and the user's own session, writing another database of that
/// directory, would not.
type Real = (PathBuf, bool, Option<SystemTime>);

/// The state of the database `user` now.
fn real(user: PathBuf) -> Real {
    let exists = user.parent().is_some_and(Path::is_dir);
    let time = modified(&user);
    (user, exists, time)
}

impl Drop for Session {
    fn drop(&mut self) {
        // GIO raises SIGTERM when its session connection closes, which would end the run before
        // the harness reports the test.
        if let Ok(connection) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
            connection.set_exit_on_close(false);
        }
        // Test teardown: a daemon that already exited is fine.
        self.bus.kill().ok();
        self.bus.wait().ok();
        // On every path, a failed assertion's included: a write that leaked is reported.
        let now = real(self.real.0.clone());
        if now != self.real {
            let leak = format!("the real user's dconf changed: {:?} to {now:?}", self.real);
            if std::thread::panicking() {
                eprintln!("{leak}");
            } else {
                panic!("{leak}");
            }
        }
    }
}

/// The modification time of `path`, `None` when it does not exist.
fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
}

/// A fresh directory of this run: GSettings' schemas, and a home with the user's configuration
/// and a keyboard record whose repeat the page shows, set in the environment before anything of
/// GIO runs and before the private bus starts, whose dconf service inherits it. Never the real
/// session's bus: the bus is the test's own or the test fails.
fn private_session() -> Session {
    let real = real(
        athanor_style::dconf::user_dir()
            .expect("HOME or XDG_CONFIG_HOME is set")
            .join("user"),
    );
    let dir = std::env::temp_dir().join(format!("athanor-settings-a11y-{}", std::process::id()));
    let _stale = std::fs::remove_dir_all(&dir);
    // The system's files are the test's own, never the machine's.
    athanor_style::dconf::set_system_root(dir.clone()).expect("one session");
    let schemas = dir.join("usr/share/glib-2.0/schemas");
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
    for name in [
        "org.athanor.desktop.appearance.gschema.xml",
        "org.athanor.desktop.a11y.gschema.xml",
    ] {
        let athanor = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas")
            .join(name);
        std::fs::copy(&athanor, schemas.join(name)).expect("Athanor's schema");
    }
    let audio = "org.athanor.desktop.audio.gschema.xml";
    let sessiond = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../athanor-sessiond/athanor-sessiond-1.0.0/data")
        .join(audio);
    std::fs::copy(&sessiond, schemas.join(audio)).expect("athanor-sessiond's schema");
    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(&schemas)
        .status()
        .expect("glib-compile-schemas");
    assert!(status.success(), "the schemas compile: {status}");
    std::env::set_var("GSETTINGS_BACKEND", "dconf");
    std::env::set_var("GSETTINGS_SCHEMA_DIR", &schemas);
    // The user's database alone: a system database of the machine, which `dconf dump` and
    // GSettings would merge in, is not the page's write.
    let profile = dir.join("profile");
    std::fs::write(&profile, "user-db:user\n").expect("dconf's profile");
    std::env::set_var("DCONF_PROFILE", &profile);
    for (name, sub) in [
        ("HOME", ""),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "run"),
    ] {
        let path = dir.join(sub);
        std::fs::create_dir_all(&path).expect("a directory of the home");
        std::env::set_var(name, &path);
    }
    std::fs::set_permissions(
        dir.join("run"),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .expect("the runtime directory's mode");
    let socket = dir.join("bus");
    let bus_config = dir.join("bus.conf");
    std::fs::write(
        &bus_config,
        format!(
            "<busconfig><type>session</type><listen>unix:path={}</listen>\
             <servicedir>/usr/share/dbus-1/services</servicedir>\
             <policy context=\"default\"><allow send_destination=\"*\"/>\
             <allow receive_sender=\"*\"/><allow own=\"*\"/>\
             </policy></busconfig>",
            socket.display()
        ),
    )
    .expect("bus.conf");
    let mut bus = Command::new("dbus-daemon")
        .args(["--nofork", "--nopidfile", "--print-address"])
        .arg(format!("--config-file={}", bus_config.display()))
        .stdout(Stdio::piped())
        .spawn()
        .expect("dbus-daemon on PATH: the test never falls back to the session's bus");
    let mut address = String::new();
    BufReader::new(bus.stdout.take().expect("stdout"))
        .read_line(&mut address)
        .expect("the bus's address");
    let address = address.trim();
    assert!(
        address.starts_with(&format!("unix:path={}", socket.display())),
        "the private bus, never the session's: {address:?}"
    );
    std::env::set_var("DBUS_SESSION_BUS_ADDRESS", address);
    // The keyboard record, written by the client that owns it, as the Keyboard page writes it.
    keyboard::write(&keyboard::XkbLayouts {
        repeat_delay: 250,
        repeat_rate: 40,
        ..keyboard::XkbLayouts::default()
    })
    .expect("the keyboard record");
    Session { bus, real }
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

/// Every `schema key` the user's database holds, from `dconf dump /` on the private bus: a
/// group is a schema's path, `/` for `.`.
fn written() -> BTreeSet<String> {
    // GIO's dconf backend writes in the background: what it holds reaches the database first.
    gio::Settings::sync();
    let dump = Command::new("dconf")
        .args(["dump", "/"])
        .output()
        .expect("dconf on PATH");
    assert!(dump.status.success(), "dconf dump: {dump:?}");
    let text = String::from_utf8(dump.stdout).expect("UTF-8");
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
    let session = private_session();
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
        "Zoom with the mouse",
        "Invert colours",
        "High contrast",
        "Reduce motion",
        "Status shapes",
        "Mono audio",
        "On-screen keyboard",
        "Sticky keys",
        "Slow keys",
        "Bounce keys",
    ];
    let mut controls: Vec<WidgetId> = switches.iter().map(|title| switch(&ui, title)).collect();
    controls.push(drop_down(&ui, "Magnified view"));
    controls.push(drop_down(&ui, "Colour filter"));
    controls.push(drop_down(&ui, "Text size"));
    controls.push(drop_down(&ui, "Cursor size"));
    let all = sliders(&ui);
    assert_eq!(
        all.len(),
        3,
        "the zoom step and the delays of slow and bounce keys"
    );
    controls.extend(&all);
    let (step, delays) = (all[0], &all[1..]);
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

    // AX19: mono audio is the one row of the hearing group, between seeing and typing.
    let groups: Vec<(String, Vec<WidgetId>)> = {
        let mut all = Vec::new();
        widgets(&ui, Ui::ROOT, &mut all);
        all.into_iter()
            .filter_map(|id| match &ui.widget(id).kind {
                Kind::Group(name) => {
                    let mut held = Vec::new();
                    widgets(&ui, id, &mut held);
                    held.retain(|id| controls.contains(id));
                    Some((name.clone(), held))
                }
                _ => None,
            })
            .filter(|(name, _)| ["Seeing", "Hearing", "Typing"].contains(&name.as_str()))
            .collect()
    };
    let names: Vec<&str> = groups.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["Seeing", "Hearing", "Typing"]);
    assert_eq!(groups[1].1, [switch(&ui, "Mono audio")]);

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
    let drawn = written();
    assert!(drawn.is_empty(), "drawing writes nothing: {drawn:?}");
    let file = athanor_sulphur_client::store::Store::from_env()
        .and_then(|store| store.dir_for_confinement())
        .expect("the store")
        .join(magnifier::FILE);
    assert!(!file.exists(), "drawing writes no magnifier file");
    // #2134: the compositor draws no zoom overlay, and no row offers one.
    assert!(
        !shown
            .iter()
            .any(|text| text.to_lowercase().contains("overlay")),
        "{shown:?}"
    );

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
            "Invert colours",
            "org.athanor.desktop.a11y",
            "color-inversion",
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
        ("Mono audio", "org.athanor.desktop.audio", "mono"),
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

    // AX10: the colour filter by its nick, and the magnifier's behaviour in the store's file,
    // through its writer, with no overlay key.
    for (at, nick) in [(4, "tritanopia"), (1, "greyscale"), (0, "none")] {
        choose(&window, page, &mut ui, "Colour filter", at);
        assert_eq!(
            read::<String>("org.athanor.desktop.a11y", "color-filter"),
            nick
        );
    }
    if let Some(event) = ui.set_value(step, 25.0) {
        page.event(&window.ctx(), &mut ui, &event);
    }
    choose(&window, page, &mut ui, "Magnified view", 0);
    toggle(&window, page, &mut ui, "Zoom with the mouse", false);
    assert_eq!(
        magnifier::read().expect("the magnifier's file"),
        magnifier::Magnifier {
            increment: 25,
            movement: magnifier::Movement::all()[0],
            mouse_shortcuts: false,
        }
    );
    let text = std::fs::read_to_string(&file).expect("the magnifier's file");
    assert!(!text.contains("show_overlay"), "{text}");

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
    assert_eq!(written(), expected);
    // The real database is compared when the session ends.
    drop(session);
}
