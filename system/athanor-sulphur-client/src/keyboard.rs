//! The keyboard layouts of LN9's store, `keyboard.toml` of the preference store, in a
//! directory of its own (ADR-0150 point 2; doc_languages.md LN9), and cosmic-comp's
//! `xkb_config`, which this module imports once and which still names cosmic-comp's keymap.
//! Under cosmic-comp that record names the layouts: a `wl_keyboard.keymap` also brings every
//! virtual keyboard's keymap, such as wtype's, to an unfocused client, and that keymap names
//! no layout. Each name is the English `<description>` of `evdev.xml`, which is the
//! `name[Group]` line of the layout's symbols and athanor-sulphur's `layouts` event.
//! LN9's `read()`, `write()` and `available()` are here for the Settings pages: `write`
//! rewrites the keys it owns (layouts, variants, options, repeat) and keeps every other key of
//! the file, `available` lists what `evdev.xml` offers.

use std::cell::Cell;
use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gio::prelude::*;
use toml::{Table, Value};

use crate::connection::State;
use crate::cosmic_config;
use crate::store;

/// The keyboard family's file of the preference store (`doc_own_stack.md` decision 38).
pub const FILE: &str = "keyboard.toml";
/// Its directory in the store, which holds its lock too: a process granted it alone, such as
/// shelld for LN9's seed, cannot write the files of the other families (ADR-0150 point 2, as
/// amended on 2026-12-19).
pub const DIR: &str = "keyboard";

const COMPONENT: &str = "com.system76.CosmicComp";
const KEY: &str = "xkb_config";
const EVDEV: &str = "/usr/share/X11/xkb/rules/evdev.xml";
/// LN9's layouts at most, as athanor-sulphur's `xkb_config.rs` holds them.
const MAX_LAYOUTS: usize = 4;
/// The gettext domain of the descriptions in `evdev.xml`, as LN9 names it. xkeyboard-config
/// 2.48 (Fedora 45) installs `xkeyboard-config.mo` and `xkeyboard-config-2.mo` in each
/// language's directory; checked there on 2026-12-08, the two are byte-identical, and the msgids
/// of both hold the descriptions of `evdev.xml` (828 of its 1000 distinct ones, the rest having
/// no translation to hold). Which one a later release keeps is not known; the name LN9 gives is
/// used.
const CATALOG: &str = "xkeyboard-config";
/// The largest `evdev.xml` read; the file of xkeyboard-config 2.4x is a quarter of a megabyte.
const EVDEV_LIMIT: u64 = 4 * 1024 * 1024;
/// The repeat delay `write` accepts, in milliseconds, and the rate, in keys per second. These
/// are Athanor's bounds, inside the 0 to `i32::MAX` that athanor-sulphur's `xkb_config.rs`
/// takes (its `Reader::integer`): the compositor refuses nothing narrower, and a delay of 0 or
/// a rate of 0 would make a held key repeat at once or never.
pub const REPEAT_DELAY: RangeInclusive<u32> = 100..=3000;
/// The repeat rate `write` accepts, in keys per second.
pub const REPEAT_RATE: RangeInclusive<u32> = 1..=100;
/// What `keyboard.toml` and `xkb_config` hold where they do not say (cosmic-comp-config's
/// defaults, which athanor-sulphur takes too).
const DEFAULT_DELAY: u32 = 600;
const DEFAULT_RATE: u32 = 25;

/// The store's ordered layouts, and the other fields `write` owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XkbLayouts {
    /// The layouts in group order, at most `MAX_LAYOUTS`.
    pub layouts: Vec<Layout>,
    /// XKB options, comma-separated as the record holds them, such as `compose:ralt`.
    pub options: String,
    /// Milliseconds before a held key repeats.
    pub repeat_delay: u32,
    /// Repeats per second.
    pub repeat_rate: u32,
}

impl Default for XkbLayouts {
    fn default() -> Self {
        Self {
            layouts: Vec::new(),
            options: String::new(),
            repeat_delay: DEFAULT_DELAY,
            repeat_rate: DEFAULT_RATE,
        }
    }
}

impl XkbLayouts {
    /// The key of the `compose:` option, such as `ralt`.
    pub fn compose(&self) -> Option<&str> {
        self.options
            .split(',')
            .find_map(|option| option.strip_prefix("compose:"))
    }

    /// Sets the compose key, or clears it with `None`; the other options stay.
    pub fn set_compose(&mut self, key: Option<&str>) {
        let kept = self
            .options
            .split(',')
            .filter(|option| !option.is_empty() && !option.starts_with("compose:"))
            .map(str::to_owned);
        self.options = kept
            .chain(key.map(|key| format!("compose:{key}")))
            .collect::<Vec<_>>()
            .join(",");
    }
}

/// One layout and its variant, empty for the layout's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    /// The layout's code, as `evdev.xml` names it.
    pub layout: String,
    /// The variant's code, or empty for the layout's own.
    pub variant: String,
}

/// A store that is not cosmic-config's record of `XkbConfig` with at most `MAX_LAYOUTS`.
#[derive(Debug, thiserror::Error)]
#[error("xkb_config is not a record of XkbConfig with at most {MAX_LAYOUTS} layouts")]
pub struct Malformed;

/// A store that is there and cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("xkb_config cannot be read: {0}")]
    /// cosmic-comp's record cannot be read.
    Unreadable(#[from] std::io::Error),
    #[error(transparent)]
    /// cosmic-comp's record is not a record of `XkbConfig`.
    Malformed(#[from] Malformed),
    #[error(transparent)]
    /// `keyboard.toml` cannot be read, or the store has no place.
    Store(#[from] store::Error),
}

/// The user's layouts, from `keyboard.toml`; none, and the default repeat, without it.
pub fn read() -> Result<XkbLayouts, ReadError> {
    Ok(read_in(&store()?)?.unwrap_or_default())
}

/// The keyboard's store: `keyboard/` of the preference store.
pub fn store() -> Result<store::Store, store::Error> {
    Ok(store::Store::from_env()?.sub(DIR))
}

/// Creates the keyboard's directory if it is absent and returns its canonical path, a link
/// resolved: the one directory athanor-shelld is granted for LN9's seed (ADR-0150 point 2).
pub fn confinement_dir() -> Result<PathBuf, store::Error> {
    store()?.dir_for_confinement()
}

/// The system's keyboard, as systemd-localed's `X11Layout`, `X11Variant`, `X11Model` and
/// `X11Options` hold it: comma-separated lists, empty where unset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct System {
    /// `X11Layout`.
    pub layout: String,
    /// `X11Variant`.
    pub variant: String,
    /// `X11Model`.
    pub model: String,
    /// `X11Options`.
    pub options: String,
}

/// LN9's seed (ADR-0150 point 6): `keyboard.toml` of `store`, the keyboard's directory, made
/// from the system's keyboard, of more than four layouts the first four, logged, with the
/// default repeat. A creation only: the file's absence is checked under the store's lock, so a
/// file Settings or the import wrote meanwhile, or anything else at its name, is kept.
/// `Ok(true)` when it wrote the file, `Ok(false)` when one was there. As the import does, it
/// checks no name against `evdev.xml`: a keymap athanor-sulphur cannot compile leaves its last
/// good one.
pub fn seed(store: &store::Store, system: &System) -> Result<bool, store::Error> {
    let held = store.lock()?;
    let path = store.dir().join(FILE);
    match fs::symlink_metadata(&path) {
        Ok(_) => return Ok(false),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(store::Error::Io { path, source }),
    }
    let mut layouts = layouts(&system.layout, &system.variant);
    if layouts.len() > MAX_LAYOUTS {
        tracing::warn!(
            "localed has {} layouts: the first {MAX_LAYOUTS} are seeded",
            layouts.len()
        );
        layouts.truncate(MAX_LAYOUTS);
    }
    let settings = XkbLayouts {
        layouts,
        options: system.options.clone(),
        ..XkbLayouts::default()
    };
    held.update(FILE, |_, table| {
        table.insert("rules".to_owned(), Value::String(String::new()));
        table.insert("model".to_owned(), Value::String(system.model.clone()));
        fill(table, &settings);
        Ok(())
    })?;
    Ok(true)
}

/// `keyboard.toml` of `store`, `None` when it is absent.
fn read_in(store: &store::Store) -> Result<Option<XkbLayouts>, store::Error> {
    Ok(store.read(FILE)?.map(|table| from_table(&table)))
}

/// A layout or a variant of `evdev.xml`: its code and its description.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Described {
    /// The code the record holds.
    pub name: String,
    /// `evdev.xml`'s English text, translated into the session's language where the
    /// xkeyboard-config catalogue has it.
    pub description: String,
}

/// A layout of `evdev.xml` with its variants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableLayout {
    /// The layout's code.
    pub name: String,
    /// The layout's description, translated where the catalogue has it.
    pub description: String,
    /// The layout's variants, in `evdev.xml`'s order.
    pub variants: Vec<Described>,
}

/// Why `write` wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("{0} layouts, more than {MAX_LAYOUTS}")]
    /// More layouts than `MAX_LAYOUTS`.
    TooManyLayouts(usize),
    #[error("{0:?} is not a layout of evdev.xml")]
    /// A layout that `evdev.xml` does not list.
    UnknownLayout(String),
    #[error("{variant:?} is not a variant of the layout {layout:?}")]
    /// A variant that the layout does not list.
    UnknownVariant { layout: String, variant: String },
    #[error("{0:?} is not an option of evdev.xml")]
    /// An option that `evdev.xml` does not list.
    UnknownOption(String),
    #[error("a repeat delay of {0} ms is not from {min} to {max} ms", min = REPEAT_DELAY.start(), max = REPEAT_DELAY.end())]
    /// A repeat delay outside `REPEAT_DELAY`.
    RepeatDelay(u32),
    #[error("a repeat rate of {0} per second is not from {min} to {max}", min = REPEAT_RATE.start(), max = REPEAT_RATE.end())]
    /// A repeat rate outside `REPEAT_RATE`.
    RepeatRate(u32),
    #[error("evdev.xml cannot be used: {0}")]
    /// `evdev.xml` cannot be read.
    Io(#[from] io::Error),
    #[error(transparent)]
    /// `keyboard.toml` cannot be read or written, or the store has no place.
    Store(#[from] store::Error),
}

/// The layouts and variants `evdev.xml` offers, in its order, with their descriptions
/// translated into the session's language (LN9). A catalogue that is missing or cannot be read
/// leaves the English text, and is logged once at debug level.
pub fn available() -> io::Result<Vec<AvailableLayout>> {
    Store::session().available()
}

/// Writes the layouts, their variants, the options and the repeat into `keyboard.toml`, which
/// athanor-sulphur reads live. At most four layouts, each and each variant one of
/// `available()`'s, each option one of `evdev.xml`'s, the repeat inside `REPEAT_DELAY` and
/// `REPEAT_RATE`: anything else is refused and nothing is written. The file's other keys
/// (`rules`, `model`, and any this module does not know) keep their values, under the store's
/// lock (ADR-0150 points 3 and 4).
pub fn write(settings: &XkbLayouts) -> Result<(), WriteError> {
    write_in(&store()?, Path::new(EVDEV), settings)
}

/// `write`, into `store`, checked against the `evdev.xml` at `evdev`. Only what differs from
/// the file is checked: a value that is already stored is kept as it is.
fn write_in(store: &store::Store, evdev: &Path, settings: &XkbLayouts) -> Result<(), WriteError> {
    let count = settings.layouts.len();
    if count > MAX_LAYOUTS {
        return Err(WriteError::TooManyLayouts(count));
    }
    let held = store.lock()?;
    let current = held
        .read(FILE)?
        .map(|table| from_table(&table))
        .unwrap_or_default();
    if settings.repeat_delay != current.repeat_delay
        && !REPEAT_DELAY.contains(&settings.repeat_delay)
    {
        return Err(WriteError::RepeatDelay(settings.repeat_delay));
    }
    if settings.repeat_rate != current.repeat_rate
        && !REPEAT_RATE.contains(&settings.repeat_rate)
    {
        return Err(WriteError::RepeatRate(settings.repeat_rate));
    }
    let evdev = cosmic_config::read_limited(evdev, EVDEV_LIMIT)?;
    let offered = layouts_of(&evdev, &athanor_i18n::Catalog::empty());
    for chosen in settings
        .layouts
        .iter()
        .filter(|chosen| !current.layouts.contains(chosen))
    {
        let known = offered.iter().find(|offer| offer.name == chosen.layout);
        let known = known.ok_or_else(|| WriteError::UnknownLayout(chosen.layout.clone()))?;
        if !chosen.variant.is_empty() && !known.variants.iter().any(|v| v.name == chosen.variant)
        {
            return Err(WriteError::UnknownVariant {
                layout: chosen.layout.clone(),
                variant: chosen.variant.clone(),
            });
        }
    }
    let options = option_names(&evdev);
    let stored: Vec<&str> = current.options.split(',').collect();
    for option in settings
        .options
        .split(',')
        .filter(|option| !option.is_empty())
    {
        if !stored.contains(&option) && !options.contains(&option) {
            return Err(WriteError::UnknownOption(option.to_owned()));
        }
    }
    held.update(FILE, |_, table| {
        fill(table, settings);
        Ok(())
    })?;
    Ok(())
}

/// Sets the keys `write` owns in `table`.
fn fill(table: &mut Table, settings: &XkbLayouts) {
    let join = |name: fn(&Layout) -> &str| {
        settings
            .layouts
            .iter()
            .map(name)
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut set = |key: &str, value| {
        table.insert(key.to_owned(), value);
    };
    set("layout", Value::String(join(|layout| &layout.layout)));
    set("variant", Value::String(join(|layout| &layout.variant)));
    set("options", Value::String(settings.options.clone()));
    set("repeat_delay", Value::Integer(settings.repeat_delay.into()));
    set("repeat_rate", Value::Integer(settings.repeat_rate.into()));
}

/// The keys of `keyboard.toml` that `write` owns. A key of another type, or a repeat that is
/// not from 0 to `i32::MAX`, is skipped, logged, and its default taken (ADR-0150 point 5); of
/// more than four layouts the first four are kept, as athanor-sulphur keeps them.
fn from_table(table: &Table) -> XkbLayouts {
    let text = |key: &str| match table.get(key) {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => {
            tracing::warn!("keyboard.toml: {key} is a {}, not a string: skipped", other.type_str());
            String::new()
        }
    };
    let number = |key: &str, default: u32| match table.get(key) {
        None => default,
        Some(Value::Integer(value)) => match u32::try_from(*value) {
            Ok(value) if i32::try_from(value).is_ok() => value,
            _ => {
                tracing::warn!("keyboard.toml: {key} is not from 0 to {}: skipped", i32::MAX);
                default
            }
        },
        Some(other) => {
            tracing::warn!("keyboard.toml: {key} is a {}, not an integer: skipped", other.type_str());
            default
        }
    };
    let mut layouts = layouts(&text("layout"), &text("variant"));
    if layouts.len() > MAX_LAYOUTS {
        tracing::warn!(
            "keyboard.toml: {} layouts, the first {MAX_LAYOUTS} are kept",
            layouts.len()
        );
        layouts.truncate(MAX_LAYOUTS);
    }
    XkbLayouts {
        layouts,
        options: text("options"),
        repeat_delay: number("repeat_delay", DEFAULT_DELAY),
        repeat_rate: number("repeat_rate", DEFAULT_RATE),
    }
}

/// The layouts of a comma-separated `layout` list, each with its place in `variant`'s; a
/// variant list shorter than the layouts leaves the rest at the layout's own.
fn layouts(layout: &str, variant: &str) -> Vec<Layout> {
    let mut variants = variant.split(',');
    layout
        .split(',')
        .filter(|_| !layout.is_empty())
        .map(|layout| Layout {
            layout: layout.trim().to_owned(),
            variant: variants.next().unwrap_or("").trim().to_owned(),
        })
        .collect()
}

/// The keyboard family of the import (ADR-0150 point 6): `keyboard.toml`, in its own directory,
/// written once from the user's own `xkb_config`, its seven fields, of more than four layouts
/// the first four. `kept` when the file exists (it is never overwritten), `refused` when it
/// exists and the store's reader refuses it, or when the user's record is not one of
/// `XkbConfig`, `absent` when the user has none.
pub(crate) fn import(
    locked: &store::Locked<'_>,
    cosmic: Option<&Path>,
) -> Result<&'static str, store::Error> {
    let store = locked.store().sub(DIR);
    // Nothing is created when there is nothing to import: the directory is made by the lock.
    let present = fs::symlink_metadata(store.dir().join(FILE)).is_ok();
    let pending = if present {
        None
    } else {
        match cosmic_source(cosmic)? {
            Ok(table) => Some(table),
            Err(outcome) => return Ok(outcome),
        }
    };
    let held = store.lock()?;
    match (held.read(FILE), pending) {
        (Ok(Some(_)), _) => Ok("kept"),
        (Ok(None), Some(source)) => {
            held.update(FILE, |_, table| {
                table.extend(source);
                Ok(())
            })?;
            Ok("imported")
        }
        (Ok(None), None) => Ok("absent"),
        (Err(err), _) if crate::import::store_transient(&err) => Err(err),
        (Err(err), _) => {
            tracing::warn!(%err, "keyboard.toml cannot be read: the family is refused");
            Ok("refused")
        }
    }
}

/// The keys of the user's `xkb_config` under `cosmic`, or the outcome that says why there are
/// none; an error when the failure may pass, a read the kernel failed.
fn cosmic_source(cosmic: Option<&Path>) -> Result<Result<Table, &'static str>, store::Error> {
    let Some(cosmic) = cosmic else {
        return Ok(Err("absent"));
    };
    let text = match cosmic_config::key(&[cosmic.to_owned()], COMPONENT, KEY) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(Err("absent")),
        Err(source) if crate::import::transient(&source) => {
            return Err(store::Error::Io {
                path: cosmic_config::component(cosmic, COMPONENT).join(KEY),
                source,
            })
        }
        Err(err) => {
            tracing::warn!(%err, "xkb_config cannot be read: the keyboard is refused");
            return Ok(Err("refused"));
        }
    };
    match cosmic_table(&text) {
        Ok(table) => Ok(Ok(table)),
        Err(Malformed) => {
            tracing::warn!("xkb_config is not a record of XkbConfig: the keyboard is refused");
            Ok(Err("refused"))
        }
    }
}

/// The seven keys of `keyboard.toml` from an `xkb_config` record, of more than four layouts the
/// first four, logged.
fn cosmic_table(text: &str) -> Result<Table, Malformed> {
    let mut settings = parse_any(text)?;
    if settings.layouts.len() > MAX_LAYOUTS {
        tracing::warn!(
            "xkb_config has {} layouts: the first {MAX_LAYOUTS} are imported",
            settings.layouts.len()
        );
        settings.layouts.truncate(MAX_LAYOUTS);
    }
    let record = cosmic_config::record(text).map_err(|_| Malformed)?;
    let mut table = Table::new();
    for name in ["rules", "model"] {
        let value = record
            .value(text, name)
            .map_or(Some(String::new()), unquote)
            .ok_or(Malformed)?;
        table.insert(name.to_owned(), Value::String(value));
    }
    fill(&mut table, &settings);
    Ok(table)
}

/// What the store says of the layouts' names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Names {
    /// The store's, in group order.
    Store(Vec<String>),
    /// No store, or one without a layout: the keymap's (doc_own_stack.md decision 27).
    Keymap,
    /// A store that cannot be used: the names the client holds stay.
    Kept,
}

/// Where cosmic-comp's record and the names are read: under cosmic-comp, whose keymap that
/// record makes, it names the layouts (`watch_keyboard_group`); it leaves with cosmic-comp.
pub(crate) struct Store {
    /// cosmic-config's directories, the user's first where there is one.
    dirs: Vec<PathBuf>,
    /// The user's store, the only one that changes while a session runs; none without
    /// `XDG_CONFIG_HOME` or `HOME`.
    changing: Option<PathBuf>,
    evdev: PathBuf,
}

impl Store {
    pub(crate) fn session() -> Self {
        let user = cosmic_config::user_dir();
        Self {
            changing: user
                .as_deref()
                .map(|dir| cosmic_config::component(dir, COMPONENT).join(KEY)),
            dirs: user
                .into_iter()
                .chain(cosmic_config::system_dirs())
                .collect(),
            evdev: PathBuf::from(EVDEV),
        }
    }

    fn available(&self) -> io::Result<Vec<AvailableLayout>> {
        let catalog = athanor_i18n::Catalog::load(CATALOG).unwrap_or_else(|(path, error)| {
            static LOGGED: std::sync::Once = std::sync::Once::new();
            LOGGED.call_once(|| {
                tracing::debug!(path = %path.display(), "the layouts are described in English: {error}");
            });
            athanor_i18n::Catalog::empty()
        });
        self.available_in(&catalog)
    }

    fn available_in(&self, catalog: &athanor_i18n::Catalog) -> io::Result<Vec<AvailableLayout>> {
        let evdev = cosmic_config::read_limited(&self.evdev, EVDEV_LIMIT)?;
        Ok(layouts_of(&evdev, catalog))
    }

    /// `None` without a store: cosmic-comp's keymap is then the one `XKB_DEFAULT_*` gives
    /// (doc_own_stack.md decision 27).
    fn read(&self) -> Result<Option<XkbLayouts>, ReadError> {
        match cosmic_config::key(&self.dirs, COMPONENT, KEY)? {
            Some(text) => Ok(Some(parse(&text)?)),
            None => Ok(None),
        }
    }

    /// The layouts' names, logged where the store does not give them.
    pub(crate) fn names(&self) -> Names {
        let layouts = match self.read() {
            Ok(Some(layouts)) if !layouts.layouts.is_empty() => layouts,
            Ok(_) => {
                tracing::info!(
                    "no xkb_config with a layout: the keymap names the keyboard layouts"
                );
                return Names::Keymap;
            }
            Err(err) => {
                tracing::warn!("the keyboard layouts are kept: {err}");
                return Names::Kept;
            }
        };
        let evdev = fs::read_to_string(&self.evdev).unwrap_or_else(|err| {
            tracing::warn!(path = %self.evdev.display(), "the layouts are named by their codes: {err}");
            String::new()
        });
        Names::Store(
            layouts
                .layouts
                .iter()
                .map(|layout| layout.name(&evdev))
                .collect(),
        )
    }

    /// Calls `changed`, which reads the store, once the user's store is written, replaced or
    /// removed; without a user store nothing is watched. The events of one change, such as
    /// the created and changes-done pair GLib gives a swap file renamed over the store, make
    /// one call, on the thread's main context. The store is watched by its name: a store that
    /// is a link to a file edited in place is read again only when the link itself is replaced,
    /// as cosmic-settings does, or when the client starts.
    pub(crate) fn follow(
        self: Rc<Self>,
        changed: impl Fn(&Self) + 'static,
    ) -> Result<Option<gio::FileMonitor>, glib::Error> {
        let Some(path) = &self.changing else {
            return Ok(None);
        };
        let monitor = gio::File::for_path(path)
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)?;
        let context = glib::MainContext::ref_thread_default();
        let (store, changed) = (self, Rc::new(changed));
        let pending = Rc::new(Cell::new(false));
        monitor.connect_changed(move |_, _, _, event| {
            use gio::FileMonitorEvent::{ChangesDoneHint, Deleted, MovedIn};
            if matches!(event, ChangesDoneHint | Deleted | MovedIn) && !pending.replace(true) {
                let (store, changed, pending) = (store.clone(), changed.clone(), pending.clone());
                context.spawn_local(async move {
                    pending.set(false);
                    changed(&store);
                });
            }
        });
        Ok(Some(monitor))
    }

    /// A test's user store.
    #[cfg(test)]
    pub(crate) fn changing(&self) -> PathBuf {
        self.changing.clone().expect("a user store")
    }
}

impl Layout {
    /// `evdev.xml`'s description, else the codes, as `us(intl)`.
    fn name(&self, evdev: &str) -> String {
        description(evdev, &self.layout, &self.variant).unwrap_or_else(|| {
            match self.variant.as_str() {
                "" => self.layout.clone(),
                variant => format!("{}({variant})", self.layout),
            }
        })
    }
}

impl State {
    /// Under cosmic-comp a store names the layouts from now on, and a keymap no longer does;
    /// once there is none, the last keymap names them again.
    pub(crate) fn store_layouts(&mut self, names: Names) {
        match names {
            Names::Store(names) => {
                self.layouts_from_store = true;
                self.set_layouts(names);
            }
            Names::Keymap if self.layouts_from_store => {
                self.layouts_from_store = false;
                self.set_layouts(self.keymap_names.clone());
            }
            Names::Keymap | Names::Kept => {}
        }
    }
}

/// The `layout`, `variant`, `options` and repeat fields of cosmic-config's record, at most
/// `MAX_LAYOUTS` layouts, as cosmic-comp takes them.
fn parse(text: &str) -> Result<XkbLayouts, Malformed> {
    let settings = parse_any(text)?;
    if settings.layouts.len() > MAX_LAYOUTS {
        return Err(Malformed);
    }
    Ok(settings)
}

/// The `layout`, `variant`, `options` and repeat fields of cosmic-config's record
/// (`ron::ser::to_string_pretty` of cosmic-comp-config's `XkbConfig`, or the rig's one-line
/// form), with every layout; the other fields are skipped. A repeat that is absent is
/// cosmic-comp's default.
fn parse_any(text: &str) -> Result<XkbLayouts, Malformed> {
    let record = cosmic_config::record(text).map_err(|_| Malformed)?;
    let field = |name| record.value(text, name);
    let layout = field("layout").and_then(unquote).ok_or(Malformed)?;
    let variant = field("variant")
        .map_or(Some(String::new()), unquote)
        .ok_or(Malformed)?;
    let options = match field("options") {
        None | Some("None") => String::new(),
        Some(some) => some
            .strip_prefix("Some(")
            .and_then(|some| some.strip_suffix(')'))
            .and_then(|some| unquote(some.trim()))
            .ok_or(Malformed)?,
    };
    let number =
        |name, default| field(name).map_or(Ok(default), |raw| raw.parse().map_err(|_| Malformed));
    Ok(XkbLayouts {
        layouts: layouts(&layout, &variant),
        options,
        repeat_delay: number("repeat_delay", DEFAULT_DELAY)?,
        repeat_rate: number("repeat_rate", DEFAULT_RATE)?,
    })
}

/// A quoted string of the record, whole.
fn unquote(raw: &str) -> Option<String> {
    let (value, rest) = cosmic_config::string(raw.strip_prefix('"')?).ok()?;
    rest.is_empty().then_some(value)
}


/// The layouts of `evdev.xml` and their variants, as `description` finds them one by one.
fn layouts_of(evdev: &str, catalog: &athanor_i18n::Catalog) -> Vec<AvailableLayout> {
    let list = evdev
        .split_once("<layoutList>")
        .and_then(|(_, rest)| rest.split_once("</layoutList>"))
        .map_or("", |(list, _)| list);
    let described = |item: &str| {
        let name = element(item, "name")?.to_owned();
        let description = element(item, "description").map_or_else(
            || name.clone(),
            |text| catalog.tr(&unescape(text)).to_owned(),
        );
        Some(Described { name, description })
    };
    list.split("<layout>")
        .skip(1)
        .filter_map(|block| {
            let (item, variants) = block.split_once("<variantList>").unwrap_or((block, ""));
            let Described { name, description } = described(item)?;
            let variants = variants.split("<variant>").skip(1).filter_map(described);
            Some(AvailableLayout {
                name,
                description,
                variants: variants.collect(),
            })
        })
        .collect()
}

/// The names of `evdev.xml`'s options, such as `compose:ralt`, and not of their groups.
fn option_names(evdev: &str) -> Vec<&str> {
    let list = evdev
        .split_once("<optionList>")
        .map_or("", |(_, list)| list);
    list.split("<option>")
        .skip(1)
        .filter_map(|block| element(block, "name"))
        .collect()
}

/// The English description `evdev.xml` gives a layout, or one of its variants.
fn description(evdev: &str, layout: &str, variant: &str) -> Option<String> {
    let list = evdev
        .split_once("<layoutList>")?
        .1
        .split_once("</layoutList>")?
        .0;
    let (item, variants) = list
        .split("<layout>")
        .skip(1)
        .map(|block| block.split_once("<variantList>").unwrap_or((block, "")))
        .find(|(item, _)| element(item, "name") == Some(layout))?;
    let item = match variant {
        "" => item,
        variant => variants
            .split("<variant>")
            .skip(1)
            .find(|item| element(item, "name") == Some(variant))?,
    };
    element(item, "description").map(unescape)
}

/// The text of the first `<tag>` element.
fn element<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let start = text.split_once(&format!("<{tag}>"))?.1;
    Some(start.split_once(&format!("</{tag}>"))?.0.trim())
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The store and `evdev.xml` of a test, in a directory of its own.
#[cfg(test)]
pub(crate) fn test_store(name: &str, record: Option<&str>) -> Store {
    let dir = std::env::temp_dir().join(format!("athanor-xkb-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("test directory");
    let evdev = dir.join("evdev.xml");
    fs::write(&evdev, TEST_EVDEV).expect("evdev.xml");
    let store = Store {
        changing: Some(cosmic_config::component(&dir.join("user"), COMPONENT).join(KEY)),
        dirs: vec![dir.join("user"), dir.join("system")],
        evdev,
    };
    if let Some(record) = record {
        replace(&store.changing(), record);
    }
    store
}

/// Replaces a test's store as cosmic-config and the rig do: a swap file renamed over it.
#[cfg(test)]
pub(crate) fn replace(path: &std::path::Path, record: &str) {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).expect("store directory");
    }
    let swap = path.with_extension("swap");
    fs::write(&swap, record).expect("swap");
    fs::rename(&swap, path).expect("rename");
}

/// The shape of xkeyboard-config's `evdev.xml`, with its names.
#[cfg(test)]
const TEST_EVDEV: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xkbConfigRegistry version="1.1">
  <modelList><model><configItem><name>pc105</name><description>Generic 105-key PC</description></configItem></model></modelList>
  <layoutList>
    <layout>
      <configItem>
        <name>us</name>
        <shortDescription>en</shortDescription>
        <description>English (US)</description>
        <languageList><iso639Id>eng</iso639Id></languageList>
      </configItem>
      <variantList>
        <variant>
          <configItem>
            <name>intl</name>
            <shortDescription>en</shortDescription>
            <description>English (US, intl., with dead keys)</description>
          </configItem>
        </variant>
      </variantList>
    </layout>
    <layout>
      <configItem popularity="exotic">
        <name>it</name>
        <shortDescription>it</shortDescription>
        <description>Italian</description>
      </configItem>
    </layout>
  </layoutList>
  <optionList>
    <group allowMultipleSelection="true"><configItem><name>grp</name><description>Switching &amp; more</description></configItem>
      <option><configItem><name>grp:alt_shift_toggle</name><description>Alt+Shift</description></configItem></option>
    </group>
    <group allowMultipleSelection="false"><configItem><name>compose</name><description>Compose key</description></configItem>
      <option><configItem><name>compose:ralt</name><description>Right Alt</description></configItem></option>
      <option><configItem><name>compose:caps</name><description>Caps Lock</description></configItem></option>
    </group>
  </optionList>
</xkbConfigRegistry>
"#;

#[cfg(test)]
mod tests {
    use super::*;


    const PRETTY: &str = "(\n    rules: \"\",\n    model: \"pc105\",\n    layout: \"us,it\",\n    variant: \"intl,\",\n    options: Some(\"grp:a,b\"),\n    repeat_delay: 600,\n    repeat_rate: 25,\n)";

    fn layout(layout: &str, variant: &str) -> Layout {
        Layout {
            layout: layout.into(),
            variant: variant.into(),
        }
    }

    #[test]
    fn the_record_gives_its_layouts_and_variants() {
        assert_eq!(
            parse(PRETTY).expect("pretty").layouts,
            [layout("us", "intl"), layout("it", "")]
        );
        let line = "(rules: \"\", model: \"pc105\", layout: \"us,it\", variant: \",\", options: None, repeat_delay: 600, repeat_rate: 25)";
        assert_eq!(
            parse(line).expect("line").layouts,
            [layout("us", ""), layout("it", "")]
        );
        let short = "(rules: \"\", model: \"\", layout: \"us,it\", variant: \"\")";
        assert_eq!(
            parse(short).expect("short").layouts,
            [layout("us", ""), layout("it", "")]
        );
        assert_eq!(
            parse("(layout: \"\", variant: \"\")")
                .expect("empty")
                .layouts,
            Vec::<Layout>::new()
        );
    }

    #[test]
    fn a_malformed_record_is_refused() {
        for text in [
            "",
            "layout: \"us\"",
            "(variant: \"\")",
            "(layout: \"us\" variant: \"\")",
            "(layout: \"us)",
            "(layout: \"us\") trailing",
            "(layout: \"us,it,de,fr,es\", variant: \"\")",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn evdev_names_layouts_and_variants_as_their_symbols_do() {
        assert_eq!(
            description(TEST_EVDEV, "us", "").as_deref(),
            Some("English (US)")
        );
        assert_eq!(
            description(TEST_EVDEV, "us", "intl").as_deref(),
            Some("English (US, intl., with dead keys)")
        );
        assert_eq!(
            description(TEST_EVDEV, "it", "").as_deref(),
            Some("Italian")
        );
        assert_eq!(description(TEST_EVDEV, "it", "intl"), None);
        assert_eq!(description(TEST_EVDEV, "grp", ""), None);
        assert_eq!(layout("xx", "yy").name(TEST_EVDEV), "xx(yy)");
        assert_eq!(
            unescape("The &quot;&lt; &gt;&quot; key &amp;"),
            "The \"< >\" key &"
        );
    }

    /// The names each read of the watch of `store` gives after `change`: up to `wait` for the
    /// first, and half a second more for any other.
    fn followed(store: Store, change: impl FnOnce(&std::path::Path), wait: u64) -> Vec<Names> {
        use std::time::{Duration, Instant};
        let path = store.changing();
        let context = glib::MainContext::new();
        let seen = Rc::new(std::cell::RefCell::new(Vec::new()));
        let _monitor = context
            .with_thread_default(|| {
                let seen = seen.clone();
                Rc::new(store).follow(move |store| seen.borrow_mut().push(store.names()))
            })
            .expect("thread default")
            .expect("monitor")
            .expect("a user store");
        change(&path);
        let mut deadline = Instant::now() + Duration::from_secs(wait);
        let mut first = true;
        while Instant::now() < deadline {
            context.iteration(false);
            if first && !seen.borrow().is_empty() {
                first = false;
                deadline = Instant::now() + Duration::from_millis(500);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        seen.take()
    }

    /// A store replaced as cosmic-config replaces it reaches the watch, in one read, as does
    /// the first one, written where no store was (athanor-shelld's seed, LN9), its directory
    /// included.
    #[test]
    fn a_store_change_is_followed_live() {
        let two = Names::Store(vec!["English (US)".to_owned(), "Italian".to_owned()]);
        let record = "(layout: \"us,it\", variant: \",\")";
        let replaced = test_store("live", Some("(layout: \"us\", variant: \"\")"));
        assert_eq!(
            followed(replaced, |path| replace(path, record), 5),
            std::slice::from_ref(&two)
        );
        let first = test_store("first", None);
        fs::create_dir_all(first.changing().parent().expect("parent")).expect("directory");
        assert_eq!(
            followed(first, |path| replace(path, record), 5).last(),
            Some(&two)
        );
        // GLib looks for a missing directory every few seconds.
        let seeded = test_store("seeded", None);
        assert_eq!(
            followed(seeded, |path| replace(path, record), 15).last(),
            Some(&two)
        );
    }

    /// A store removed while a session runs gives the layouts back to the last keymap, as an
    /// event, without a restart; a system store, where there is one, names them instead.
    #[test]
    fn a_removed_store_gives_the_layouts_back_to_the_keymap() {
        let store = test_store("removed", Some("(layout: \"us,it\", variant: \",\")"));
        let mut state = State::default();
        state.store_layouts(store.names());
        state.keymap_layouts(vec!["English (US)".to_owned()]);
        assert_eq!(state.keyboard_layouts, ["English (US)", "Italian"]);
        let names = followed(store, |path| fs::remove_file(path).expect("remove"), 5);
        assert_eq!(names, [Names::Keymap]);
        state.events.clear();
        names
            .into_iter()
            .for_each(|names| state.store_layouts(names));
        assert_eq!(state.keyboard_layouts, ["English (US)"]);
        assert_eq!(
            state.events,
            [crate::model::Event::KeyboardLayouts(vec![
                "English (US)".to_owned()
            ])]
        );
        state.keymap_layouts(vec!["Italian".to_owned()]);
        assert_eq!(
            state.keyboard_layouts,
            ["Italian"],
            "the keymap names them again"
        );
        let system = test_store("removed", None);
        replace(
            &cosmic_config::component(&system.dirs[1], COMPONENT).join(KEY),
            "(layout: \"it\", variant: \"\")",
        );
        assert_eq!(system.names(), Names::Store(vec!["Italian".to_owned()]));
    }

    #[test]
    fn without_a_store_the_keymap_names_the_layouts() {
        let store = test_store("none", None);
        assert_eq!(store.names(), Names::Keymap);
        let mut state = State::default();
        state.store_layouts(store.names());
        state.keymap_layouts(vec!["English (US)".to_owned(), "Italian".to_owned()]);
        assert_eq!(state.keyboard_layouts, ["English (US)", "Italian"]);
        let empty = test_store("empty", Some("(layout: \"\", variant: \"\")"));
        assert_eq!(
            empty.names(),
            Names::Keymap,
            "a store without a layout is none"
        );
    }

    /// Without a configuration directory there is no store to read nor to watch.
    #[test]
    fn without_a_directory_nothing_is_read_or_watched() {
        let store = Store {
            dirs: Vec::new(),
            changing: None,
            evdev: PathBuf::from("/nonexistent/evdev.xml"),
        };
        assert_eq!(store.names(), Names::Keymap);
        assert!(Rc::new(store).follow(|_| {}).expect("no watch").is_none());
    }

    #[test]
    fn the_store_names_its_layouts_and_a_malformed_one_keeps_them() {
        let store = test_store("named", Some("(layout: \"us,it\", variant: \"intl,\")"));
        assert_eq!(
            store.names(),
            Names::Store(vec![
                "English (US, intl., with dead keys)".to_owned(),
                "Italian".to_owned()
            ])
        );
        replace(&store.changing(), "(layout: \"us\"");
        assert_eq!(
            store.names(),
            Names::Kept,
            "a malformed store keeps the layouts"
        );
        replace(
            &store.changing(),
            "(layout: \"us,it,de,fr,es\", variant: \"\")",
        );
        assert_eq!(store.names(), Names::Kept, "more layouts than LN9 holds");
        fs::remove_file(store.changing()).expect("remove");
        fs::create_dir(store.changing()).expect("a directory where the store is");
        assert_eq!(
            store.names(),
            Names::Kept,
            "an unreadable store keeps the layouts"
        );
    }

    fn settings(layouts: &[(&str, &str)]) -> XkbLayouts {
        XkbLayouts {
            layouts: layouts.iter().map(|(l, v)| layout(l, v)).collect(),
            ..XkbLayouts::default()
        }
    }

    #[test]
    fn evdev_lists_its_layouts_variants_and_options() {
        let store = test_store("available", None);
        let offered = store
            .available_in(&athanor_i18n::Catalog::empty())
            .expect("evdev.xml");
        assert_eq!(offered.len(), 2);
        assert_eq!(offered[0].name, "us");
        assert_eq!(offered[0].description, "English (US)");
        assert_eq!(
            offered[0].variants,
            [Described {
                name: "intl".into(),
                description: "English (US, intl., with dead keys)".into()
            }]
        );
        assert_eq!(
            (offered[1].name.as_str(), offered[1].variants.len()),
            ("it", 0)
        );
        assert_eq!(
            option_names(TEST_EVDEV),
            ["grp:alt_shift_toggle", "compose:ralt", "compose:caps"]
        );
        let missing = Store {
            evdev: PathBuf::from("/nonexistent/evdev.xml"),
            ..test_store("available", None)
        };
        assert!(missing
            .available_in(&athanor_i18n::Catalog::empty())
            .is_err());
    }

    /// A `.mo` file of `pairs`, `(msgid, msgstr)` sorted by msgid, in the byte order of this host.
    fn mo(pairs: &[(&str, &str)]) -> Vec<u8> {
        let n = pairs.len();
        let (originals, translations) = (28, 28 + 8 * n);
        let mut strings = Vec::new();
        let mut table = |texts: Vec<&str>, base: usize| -> Vec<u8> {
            let mut out = Vec::new();
            for text in texts {
                out.extend((text.len() as u32).to_le_bytes());
                out.extend(((base + strings.len()) as u32).to_le_bytes());
                strings.extend(text.bytes());
                strings.push(0);
            }
            out
        };
        let base = 28 + 16 * n;
        let first = table(pairs.iter().map(|p| p.0).collect(), base);
        let second = table(pairs.iter().map(|p| p.1).collect(), base);
        let mut out = Vec::new();
        for word in [
            0x9504_12de_u32,
            0,
            n as u32,
            originals as u32,
            translations as u32,
            0,
            0,
        ] {
            out.extend(word.to_le_bytes());
        }
        [out, first, second, strings].concat()
    }

    /// The descriptions come back in the catalogue's language where it has them, and in
    /// English where it does not, without a catalogue of the host.
    #[test]
    fn the_descriptions_are_translated_where_the_catalogue_has_them() {
        let bytes = mo(&[("English (US)", "Inglese (USA)"), ("Italian", "Italiano")]);
        let catalog = athanor_i18n::Catalog::parse(&bytes).expect("a catalogue");
        let offered = layouts_of(TEST_EVDEV, &catalog);
        assert_eq!(offered[0].description, "Inglese (USA)");
        assert_eq!(
            offered[0].variants[0].description, "English (US, intl., with dead keys)",
            "no msgid: English"
        );
        assert_eq!(offered[1].description, "Italiano");
        let english = layouts_of(TEST_EVDEV, &athanor_i18n::Catalog::empty());
        assert_eq!(english[1].description, "Italian");
    }

    /// The keyboard's store of a test, beside its `evdev.xml`, empty, and the test's directory.
    fn prefs(name: &str) -> (store::Store, PathBuf, PathBuf) {
        let evdev = test_store(name, None).evdev;
        let root = evdev.parent().expect("the test's directory").to_owned();
        let _fresh = fs::remove_dir_all(root.join("athanor"));
        let store = store::Store::at(root.join("athanor/sulphur")).sub(DIR);
        (store, evdev, root)
    }

    fn file(store: &store::Store) -> String {
        fs::read_to_string(store.dir().join(FILE)).expect("keyboard.toml")
    }

    fn seed(store: &store::Store, text: &str) {
        fs::create_dir_all(store.dir()).expect("the store's directory");
        fs::write(store.dir().join(FILE), text).expect("seed");
    }

    /// A write makes `keyboard.toml` with `schema = 1` and the keys it owns, in the keyboard's
    /// own directory, writes nothing of COSMIC's, and reads back as it was written.
    #[test]
    fn store_write_makes_keyboard_toml_with_schema_1() {
        let (store, evdev, root) = prefs("store-make");
        let mut wanted = settings(&[("us", "intl"), ("it", "")]);
        wanted.repeat_delay = 250;
        wanted.repeat_rate = 40;
        wanted.set_compose(Some("ralt"));
        write_in(&store, &evdev, &wanted).expect("write");
        let table: Table = toml::from_str(&file(&store)).expect("TOML");
        assert_eq!(table["schema"].as_integer(), Some(1));
        assert_eq!(table["layout"].as_str(), Some("us,it"));
        assert_eq!(table["variant"].as_str(), Some("intl,"));
        assert_eq!(table["options"].as_str(), Some("compose:ralt"));
        assert_eq!(table["repeat_delay"].as_integer(), Some(250));
        assert_eq!(table["repeat_rate"].as_integer(), Some(40));
        assert!(store.dir().ends_with("athanor/sulphur/keyboard"));
        assert!(!root.join("user").exists(), "nothing of COSMIC's is written");
        assert_eq!(read_in(&store).expect("read"), Some(wanted.clone()));
        // Compose is cleared, another option stays.
        wanted.options = "grp:alt_shift_toggle,compose:caps".into();
        wanted.set_compose(None);
        assert_eq!(wanted.options, "grp:alt_shift_toggle");
        assert_eq!(wanted.compose(), None);
        write_in(&store, &evdev, &wanted).expect("write");
        assert_eq!(read_in(&store).expect("read"), Some(wanted.clone()));
        wanted.set_compose(Some("caps"));
        assert_eq!(wanted.compose(), Some("caps"));
        wanted.options.clear();
        write_in(&store, &evdev, &wanted).expect("write");
        assert_eq!(read_in(&store).expect("read").map(|read| read.options), Some(String::new()));
    }

    /// The keys a write does not own, `rules`, `model` and a key or table of a newer image, keep
    /// their values (ADR-0150 point 3); a file of a newer schema is not written over.
    #[test]
    fn store_write_keeps_the_keys_it_does_not_own_and_refuses_a_newer_schema() {
        let (store, evdev, _root) = prefs("store-keep");
        seed(
            &store,
            "schema = 1\nrules = \"evdev\"\nmodel = \"pc105\"\nlayout = \"us\"\nfuture = 3\n[later]\nkey = \"a\"\n",
        );
        write_in(&store, &evdev, &settings(&[("it", "")])).expect("write");
        let table: Table = toml::from_str(&file(&store)).expect("TOML");
        assert_eq!(table["rules"].as_str(), Some("evdev"));
        assert_eq!(table["model"].as_str(), Some("pc105"));
        assert_eq!(table["future"].as_integer(), Some(3));
        assert_eq!(table["later"]["key"].as_str(), Some("a"));
        assert_eq!(table["layout"].as_str(), Some("it"));
        let newer = "schema = 2\nlayout = \"us\"\n";
        seed(&store, newer);
        assert!(matches!(
            write_in(&store, &evdev, &settings(&[("it", "")])),
            Err(WriteError::Store(store::Error::Newer { found: 2, .. }))
        ));
        assert_eq!(file(&store), newer);
    }

    /// What is stored and unchanged passes as it is; what is set is checked.
    #[test]
    fn store_write_checks_only_what_it_changes() {
        let (store, evdev, _root) = prefs("store-changes");
        seed(
            &store,
            "schema = 1\nlayout = \"foo\"\nvariant = \"\"\noptions = \"grp:odd\"\nrepeat_delay = 50\n",
        );
        let mut kept = read_in(&store).expect("read").expect("a file");
        assert_eq!(kept.repeat_delay, 50);
        kept.set_compose(Some("ralt"));
        write_in(&store, &evdev, &kept).expect("only compose changes");
        assert_eq!(read_in(&store).expect("read back"), Some(kept.clone()));
        kept.repeat_delay = 51;
        assert!(matches!(
            write_in(&store, &evdev, &kept),
            Err(WriteError::RepeatDelay(51))
        ));
        kept.repeat_delay = 50;
        kept.layouts.push(layout("xx", ""));
        assert!(matches!(
            write_in(&store, &evdev, &kept),
            Err(WriteError::UnknownLayout(_))
        ));
        let (fresh, evdev, _root) = prefs("store-changes-fresh");
        let wanted = XkbLayouts {
            repeat_delay: 50,
            ..settings(&[("us", "")])
        };
        assert!(matches!(
            write_in(&fresh, &evdev, &wanted),
            Err(WriteError::RepeatDelay(50))
        ));
        assert!(!fresh.dir().join(FILE).exists());
    }

    /// Every refusal leaves the file as it was.
    #[test]
    fn store_write_that_is_refused_changes_nothing() {
        let (store, evdev, _root) = prefs("store-refused");
        let text = "schema = 1\nlayout = \"us\"\nvariant = \"\"\n";
        seed(&store, text);
        let refused = |wanted: XkbLayouts| write_in(&store, &evdev, &wanted).expect_err("refused");
        assert!(matches!(
            refused(settings(&[
                ("us", ""),
                ("it", ""),
                ("us", ""),
                ("it", ""),
                ("us", "")
            ])),
            WriteError::TooManyLayouts(5)
        ));
        assert!(matches!(
            refused(settings(&[("xx", "")])),
            WriteError::UnknownLayout(_)
        ));
        assert!(matches!(
            refused(settings(&[("it", "intl")])),
            WriteError::UnknownVariant { .. }
        ));
        for (delay, rate) in [
            (99, 25),
            (3001, 25),
            (0, 25),
            (600, 0),
            (600, 101),
            (u32::MAX, 25),
        ] {
            let wanted = XkbLayouts {
                repeat_delay: delay,
                repeat_rate: rate,
                ..settings(&[("us", "")])
            };
            assert!(
                matches!(
                    refused(wanted),
                    WriteError::RepeatDelay(_) | WriteError::RepeatRate(_)
                ),
                "{delay} {rate}"
            );
        }
        let mut odd = settings(&[("us", "")]);
        for options in ["compose:nope", "compose:ralt,\"", "a\"b"] {
            odd.options = options.into();
            assert!(
                matches!(refused(odd.clone()), WriteError::UnknownOption(_)),
                "{options}"
            );
        }
        assert_eq!(file(&store), text);
        // A file that is not TOML is not written over.
        seed(&store, "layout = ");
        assert!(matches!(
            refused(settings(&[("us", "")])),
            WriteError::Store(store::Error::Malformed { .. })
        ));
        assert_eq!(file(&store), "layout = ");
    }

    /// A key of another type, or a repeat out of range, is skipped and takes its default; of
    /// more than four layouts the first four are read, as athanor-sulphur reads them.
    #[test]
    fn store_read_skips_a_wrong_key_and_keeps_four_layouts() {
        let (store, _evdev, _root) = prefs("store-read");
        assert_eq!(read_in(&store).expect("absent"), None);
        seed(&store, "schema = 1\n");
        assert_eq!(read_in(&store).expect("read"), Some(XkbLayouts::default()));
        seed(
            &store,
            "schema = 1\nlayout = \"us,it,us,it,us\"\nvariant = \"intl,,,,\"\nrepeat_delay = \"x\"\nrepeat_rate = -1\n",
        );
        let read = read_in(&store).expect("read").expect("a file");
        assert_eq!(read.layouts.len(), 4);
        assert_eq!(read.layouts[0], layout("us", "intl"));
        assert_eq!((read.repeat_delay, read.repeat_rate), (DEFAULT_DELAY, DEFAULT_RATE));
        seed(&store, "schema = 1\nlayout = 3\noptions = false\n");
        assert_eq!(read_in(&store).expect("read"), Some(XkbLayouts::default()));
        seed(&store, "schema = 2\n");
        assert!(matches!(
            read_in(&store),
            Err(store::Error::Newer { found: 2, .. })
        ));
    }

    /// A `keyboard.toml` that is a symbolic link is read, as Sulphur reads it, and not written
    /// over, since the write's rename would replace the link with a file.
    #[test]
    fn store_a_symbolic_link_is_read_and_not_written_over() {
        let (store, evdev, root) = prefs("store-link");
        let target = root.join("dotfiles-keyboard.toml");
        fs::write(&target, "schema = 1\nlayout = \"it\"\n").expect("target");
        fs::create_dir_all(store.dir()).expect("directory");
        std::os::unix::fs::symlink(&target, store.dir().join(FILE)).expect("link");
        assert_eq!(
            read_in(&store).expect("read").map(|read| read.layouts),
            Some(vec![layout("it", "")])
        );
        assert!(matches!(
            write_in(&store, &evdev, &settings(&[("us", "")])),
            Err(WriteError::Store(store::Error::Link { .. }))
        ));
        let kept = fs::symlink_metadata(store.dir().join(FILE)).expect("link");
        assert!(kept.file_type().is_symlink());
        fs::remove_file(&target).expect("cleanup");
    }

    fn system(layout: &str, variant: &str) -> System {
        System {
            layout: layout.into(),
            variant: variant.into(),
            model: "pc105".into(),
            options: "grp:alt_shift_toggle".into(),
        }
    }

    /// The seed writes the system's keyboard once, with the default repeat and the first four
    /// of five layouts, and keeps a file that is there, a link included, byte for byte.
    #[test]
    fn seed_creates_the_file_once_and_keeps_one_that_is_there() {
        let (store, _evdev, root) = prefs("seed-once");
        let five = system("it,us,de,fr,es", "nodeadkeys,intl");
        assert!(super::seed(&store, &five).expect("seed"));
        let table: Table = toml::from_str(&file(&store)).expect("TOML");
        assert_eq!(table["schema"].as_integer(), Some(1));
        assert_eq!(table["rules"].as_str(), Some(""));
        assert_eq!(table["model"].as_str(), Some("pc105"));
        assert_eq!(table["layout"].as_str(), Some("it,us,de,fr"));
        assert_eq!(table["variant"].as_str(), Some("nodeadkeys,intl,,"));
        assert_eq!(table["options"].as_str(), Some("grp:alt_shift_toggle"));
        assert_eq!(
            table["repeat_delay"].as_integer(),
            Some(DEFAULT_DELAY.into())
        );
        assert_eq!(table["repeat_rate"].as_integer(), Some(DEFAULT_RATE.into()));
        let written = file(&store);
        assert!(!super::seed(&store, &system("us", "")).expect("seed again"));
        assert_eq!(file(&store), written, "a file that is there is kept");
        fs::remove_file(store.dir().join(FILE)).expect("remove");
        let target = root.join("dotfiles-seed.toml");
        fs::write(&target, "schema = 1\nlayout = \"de\"\n").expect("target");
        std::os::unix::fs::symlink(&target, store.dir().join(FILE)).expect("link");
        assert!(!super::seed(&store, &system("us", "")).expect("a link"));
        assert_eq!(
            fs::read_to_string(&target).expect("read"),
            "schema = 1\nlayout = \"de\"\n"
        );
        fs::remove_file(&target).expect("cleanup");
    }
}
