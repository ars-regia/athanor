//! The Appearance and Wallpaper pages (doc_settings.md SE13) against a private dconf (SE25):
//! their controls driven as the keyboard and an assistive technology drive them, and the keys
//! they write read back from the user's database, which a dconf service on a private bus writes
//! in a temporary home. A test binary of its own, with one test: GIO reads the backend, the
//! schema directory and the user's configuration directory once per process, from the
//! environment. Appearance writes through the apply function, which writes through dconf's
//! service without GIO (#1877), and Wallpaper through GIO's dconf backend.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::SystemTime;

use athanor_sal::{Event, Kind, Ui, WidgetId};
use athanor_settings::gsettings::Store;
use athanor_settings::info::Info;
use athanor_settings::pages::{appearance, wallpaper, Ctx, Notifier, Page};
use athanor_settings_core::registry::Registry;
use athanor_style::appearance::Appearance;

/// GNOME's schemas the page writes, with the enumerations the interface schema names.
const GNOME: &[&str] = &[
    "org.gnome.desktop.a11y.interface.gschema.xml",
    "org.gnome.desktop.interface.gschema.xml",
    "org.gnome.desktop.enums.xml",
];

/// The private session: its bus, and what must not change outside it.
struct Session {
    bus: Child,
    /// The real user's database, where the user's dconf writes (`$XDG_CONFIG_HOME/dconf/user`),
    /// as [`real`] found it before the run.
    real: Real,
    /// The run's directory: the schemas, the home and the backgrounds, removed with the session.
    dir: PathBuf,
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
        // On every path, a failed assertion's included.
        std::fs::remove_dir_all(&self.dir).ok();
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
    let dir = std::env::temp_dir().join(format!(
        "athanor-settings-appearance-{}",
        std::process::id()
    ));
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
        "org.athanor.desktop.background.gschema.xml",
    ] {
        let athanor = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas")
            .join(name);
        std::fs::copy(&athanor, schemas.join(name)).expect("Athanor's schema");
    }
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
    Session { bus, real, dir }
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

/// Toggles switch `title` to `on` as a click does, and hands the page its event.
fn toggle(window: &Window, page: &mut dyn Page, ui: &mut Ui, title: &str, on: bool) {
    let id = switch(ui, title);
    let event = ui.set_active(id, on).expect("the switch changed");
    page.event(&window.ctx(), ui, &event);
    // The page asks to be drawn again; this test reads the store.
    window.dirty.take();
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
    window.dirty.take();
}

/// What `dconf read` prints for `path`: a GVariant's text, empty when unset.
fn dconf_read(path: &str) -> String {
    let output = Command::new("dconf")
        .args(["read", path])
        .output()
        .expect("dconf on PATH");
    String::from_utf8(output.stdout)
        .expect("UTF-8")
        .trim()
        .to_owned()
}

/// Sets `path` as another tool would.
fn dconf_write(path: &str, value: &str) {
    let status = Command::new("dconf")
        .args(["write", path, value])
        .status()
        .expect("dconf on PATH");
    assert!(status.success(), "dconf write {path}: {status}");
}

/// The tile or drop-down item named `name`, as the page's widgets name it.
fn tile(ui: &Ui, name: &str) -> WidgetId {
    let mut all = Vec::new();
    widgets(ui, Ui::ROOT, &mut all);
    all.into_iter()
        .find(|&id| matches!(&ui.widget(id).kind, Kind::ListRow(text) if text == name))
        .unwrap_or_else(|| panic!("no tile {name:?}"))
}

#[test]
fn the_pages_write_the_keys_of_se13_and_no_others() {
    let session = private_session();
    let window = Window {
        look: athanor_settings::look::look(&Appearance::default()),
        registry: Registry::new(),
        info: RefCell::default(),
        dirty: Notifier::default(),
    };

    // Appearance: the scheme, the contrast and the accent, each through the apply function.
    let mut page = appearance::new();
    let mut ui = window.draw(page.as_mut());
    let drawn = written();
    assert!(drawn.is_empty(), "drawing writes nothing: {drawn:?}");
    let shown = labels(&ui);
    assert!(
        !shown.iter().any(|text| text.contains("wallpaper")),
        "no accent from the wallpaper: {shown:?}"
    );
    choose(&window, page.as_mut(), &mut ui, "Colour scheme", 1);
    assert_eq!(
        written(),
        BTreeSet::from(["org.gnome.desktop.interface color-scheme".to_owned()])
    );
    assert_eq!(
        dconf_read("/org/gnome/desktop/interface/color-scheme"),
        "'prefer-dark'"
    );
    toggle(&window, page.as_mut(), &mut ui, "High contrast", true);
    assert_eq!(
        dconf_read("/org/gnome/desktop/a11y/interface/high-contrast"),
        "true"
    );
    // An accent picked while another tool left the mode on the wallpaper's sets the fixed mode.
    dconf_write("/org/athanor/desktop/appearance/accent-mode", "'wallpaper'");
    dconf_write(
        "/org/athanor/desktop/appearance/accent-computed",
        "'#336699'",
    );
    let mut ui = window.draw(page.as_mut());
    let teal = tile(&ui, "Teal");
    let event = ui.select_row(teal).expect("the accent changed");
    page.event(&window.ctx(), &mut ui, &event);
    assert!(window.dirty.take(), "the page asks to be drawn again");
    assert_eq!(
        dconf_read("/org/gnome/desktop/interface/accent-color"),
        "'teal'"
    );
    assert_eq!(
        dconf_read("/org/athanor/desktop/appearance/accent-mode"),
        "'fixed'"
    );
    let allowed: BTreeSet<String> = [
        "org.gnome.desktop.interface color-scheme",
        "org.gnome.desktop.interface accent-color",
        "org.gnome.desktop.a11y.interface high-contrast",
        "org.athanor.desktop.appearance accent-mode",
        "org.athanor.desktop.appearance accent-computed",
    ]
    .map(str::to_owned)
    .into();
    let drawn = written();
    assert!(drawn.is_subset(&allowed), "only the keys of VL4: {drawn:?}");
    assert!(!drawn.iter().any(|key| key.contains("Cosmic")), "{drawn:?}");
    assert_eq!(
        Appearance::read().accent,
        athanor_style::appearance::Accent::Teal
    );

    // Wallpaper: the picture, for every output.
    let root = session.dir.join("backgrounds");
    std::fs::create_dir_all(root.join("fedora")).expect("mkdir");
    for name in ["flight_dark.webp", "mermaid_light.webp"] {
        std::fs::write(root.join("fedora").join(name), b"a picture").expect("a picture");
    }
    let mut page = wallpaper::on(root.clone(), Store::default());
    let mut ui = window.draw(page.as_mut());
    let before = written();
    let flight = tile(&ui, "Flight dark");
    let event = ui.select_row(flight).expect("the picture changed");
    page.event(&window.ctx(), &mut ui, &event);
    let path = root.join("fedora/flight_dark.webp");
    assert_eq!(
        dconf_read("/org/athanor/desktop/background/picture"),
        format!("'{}'", path.display())
    );
    let wrote: BTreeSet<String> = written().difference(&before).cloned().collect();
    assert_eq!(
        wrote,
        BTreeSet::from(["org.athanor.desktop.background picture".to_owned()]),
        "same-on-all is already true"
    );
    // One that was turned off, by another tool, is turned on: the picture is for every output.
    dconf_write("/org/athanor/desktop/background/same-on-all", "false");
    let mut ui = window.draw(page.as_mut());
    let mermaid = tile(&ui, "Mermaid light");
    let event = ui.select_row(mermaid).expect("the picture changed");
    page.event(&window.ctx(), &mut ui, &event);
    assert_eq!(
        dconf_read("/org/athanor/desktop/background/same-on-all"),
        "true"
    );
    assert!(
        !written().iter().any(|key| key.ends_with("per-output")),
        "per-output is never written"
    );
}
