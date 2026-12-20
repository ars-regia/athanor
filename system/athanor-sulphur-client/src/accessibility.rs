//! The magnifier's behaviour, `accessibility.toml` of the preference store (ADR-0150 point 2;
//! doc_accessibility.md AX2, AX10), which athanor-sulphur follows live, and the one-time
//! imports from cosmic-comp: its `accessibility_zoom` into that file (the import's
//! `accessibility` family), and its colour filter, `a11y_screen_filter.ron`, which the bar
//! copies into AX10's keys (`cosmic_screen_filter`). Switching the magnifier on and off is not
//! here: `Client::set_magnifier` does it through the compositor. `write` changes the three keys
//! the Accessibility page owns and keeps every other key, `show_overlay` among them: the
//! compositor draws no zoom overlay (AX10, as amended on 2026-12-19).

use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

use crate::cosmic_config;
use crate::model::ScreenFilter;
use crate::store::{self, Error, Store};

/// The magnifier's file of the preference store (`doc_own_stack.md` decision 38).
pub const FILE: &str = "accessibility.toml";

const COMPONENT: &str = "com.system76.CosmicComp";
const KEY: &str = "accessibility_zoom";
/// cosmic-comp's colour filter, under the state directory (cosmic-comp's `place_state_file`).
const FILTER: &str = "cosmic-comp/a11y_screen_filter.ron";
/// The largest filter file read: a record of two short fields is far below it.
const FILTER_LIMIT: u64 = 64 * 1024;

/// The increment `write` accepts, in percent a zoom step adds. Athanor's bound: athanor-sulphur
/// takes any increment and replaces 0, which never changes the level, with 50, and a step of
/// more than 400 % would jump from the lowest level to the highest in two.
pub const INCREMENT: RangeInclusive<u32> = 1..=400;

/// How the magnified view follows the pointer, cosmic-comp's `ZoomMovement`; in the file by
/// the snake_case name of its variant, as decision 38's files name values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movement {
    /// The view moves once the pointer reaches its edge.
    OnEdge,
    /// The pointer stays at the centre of the output while the view can move.
    Centered,
    /// The point under the pointer stays where it is on the output.
    Continuously,
}

impl Movement {
    /// Each movement with its name in the file and in cosmic-comp's record.
    const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::OnEdge, "on_edge", "OnEdge"),
        (Self::Centered, "centered", "Centered"),
        (Self::Continuously, "continuously", "Continuously"),
    ];

    /// Every movement, in the order a page offers them.
    pub fn all() -> [Self; 3] {
        Self::ALL.map(|(movement, _, _)| movement)
    }

    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find_map(|(movement, name, _)| (*movement == self).then_some(*name))
            .unwrap_or("continuously")
    }

    fn named(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find_map(|(movement, ours, _)| (*ours == name).then_some(*movement))
    }

    fn cosmic(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find_map(|(movement, _, theirs)| (*theirs == name).then_some(*movement))
    }
}

/// What the Accessibility page sets of the magnifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Magnifier {
    /// The percentage a zoom step adds.
    pub increment: u32,
    /// How the view follows the pointer.
    pub movement: Movement,
    /// Whether Super with the scroll wheel zooms.
    pub mouse_shortcuts: bool,
}

/// cosmic-comp's defaults (`ZoomConfig::default`), which athanor-sulphur's are.
impl Default for Magnifier {
    fn default() -> Self {
        Self {
            increment: 50,
            movement: Movement::Continuously,
            mouse_shortcuts: true,
        }
    }
}

/// Why `write` wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("an increment of {0} is not from {min} to {max}", min = INCREMENT.start(), max = INCREMENT.end())]
    /// An increment outside `INCREMENT`.
    Increment(u32),
    #[error(transparent)]
    /// `accessibility.toml` cannot be read or written, or the store has no place.
    Store(#[from] Error),
}

/// The user's magnifier behaviour, from `accessibility.toml`; cosmic-comp's defaults without
/// it, and for a key it lacks or holds a value of another type in.
pub fn read() -> Result<Magnifier, Error> {
    read_in(&Store::from_env()?)
}

fn read_in(store: &Store) -> Result<Magnifier, Error> {
    Ok(store
        .read(FILE)?
        .map(|table| from_table(&table))
        .unwrap_or_default())
}

/// Writes the increment, how the view follows and the mouse shortcuts into
/// `accessibility.toml`, which the compositor follows live. An increment outside `INCREMENT`
/// that the file does not already hold is refused and nothing is written. Every other key
/// keeps its value, under the store's lock (ADR-0150 points 3 and 4).
pub fn write(magnifier: &Magnifier) -> Result<(), WriteError> {
    write_in(&Store::from_env()?, magnifier)
}

fn write_in(store: &Store, magnifier: &Magnifier) -> Result<(), WriteError> {
    let held = store.lock()?;
    let stored = held.read(FILE)?.map(|table| from_table(&table).increment);
    if stored != Some(magnifier.increment) && !INCREMENT.contains(&magnifier.increment) {
        return Err(WriteError::Increment(magnifier.increment));
    }
    held.update(FILE, |_, table| {
        table.insert(
            "increment".to_owned(),
            Value::Integer(magnifier.increment.into()),
        );
        table.insert(
            "view_moves".to_owned(),
            Value::String(magnifier.movement.name().to_owned()),
        );
        table.insert(
            "enable_mouse_zoom_shortcuts".to_owned(),
            Value::Boolean(magnifier.mouse_shortcuts),
        );
        Ok(())
    })?;
    Ok(())
}

/// The keys the Accessibility page owns; a value of another type, or an unknown movement, is
/// skipped, logged and takes the default (ADR-0150 point 5).
fn from_table(table: &Table) -> Magnifier {
    let default = Magnifier::default();
    let skipped = |key: &str, value: &Value| {
        tracing::warn!("{FILE}: {key} = {value} is not a value of it: skipped");
    };
    let increment = match table.get("increment") {
        None => default.increment,
        Some(Value::Integer(value)) if u32::try_from(*value).is_ok() => {
            u32::try_from(*value).unwrap_or(default.increment)
        }
        Some(other) => {
            skipped("increment", other);
            default.increment
        }
    };
    let movement = match table.get("view_moves") {
        None => default.movement,
        Some(value) => match value.as_str().and_then(Movement::named) {
            Some(movement) => movement,
            None => {
                skipped("view_moves", value);
                default.movement
            }
        },
    };
    let mouse_shortcuts = match table.get("enable_mouse_zoom_shortcuts") {
        None => default.mouse_shortcuts,
        Some(Value::Boolean(value)) => *value,
        Some(other) => {
            skipped("enable_mouse_zoom_shortcuts", other);
            default.mouse_shortcuts
        }
    };
    Magnifier {
        increment,
        movement,
        mouse_shortcuts,
    }
}

/// The magnifier family of the import (ADR-0150 point 6): `accessibility.toml`, written once
/// from the user's own `accessibility_zoom`, its `increment`, `view_moves`,
/// `enable_mouse_zoom_shortcuts` and `show_overlay`, never `start_on_login`, which the GNOME
/// key replaces (AX10). An increment is imported as written, 0 included, which the compositor
/// replaces when it reads it. `kept` when the file exists; `refused`, writing nothing, when it
/// exists and the store's reader refuses it, when the user's record cannot be read, is not a
/// record, gives a known field twice or of another value, or has no field to import
/// (`zoom_table`); `absent` when the user has none.
pub(crate) fn import(
    locked: &store::Locked<'_>,
    cosmic: Option<&Path>,
) -> Result<&'static str, Error> {
    match locked.read(FILE) {
        Ok(Some(_)) => return Ok("kept"),
        Ok(None) => {}
        Err(err) if crate::import::store_transient(&err) => return Err(err),
        Err(err) => {
            tracing::warn!(%err, "{FILE} cannot be read: the family is refused");
            return Ok("refused");
        }
    }
    let Some(cosmic) = cosmic else {
        return Ok("absent");
    };
    let text = match cosmic_config::key(&[cosmic.to_owned()], COMPONENT, KEY) {
        Ok(Some(text)) => text,
        Ok(None) => return Ok("absent"),
        Err(source) if crate::import::transient(&source) => {
            return Err(Error::Io {
                path: cosmic_config::component(cosmic, COMPONENT).join(KEY),
                source,
            });
        }
        Err(err) => {
            tracing::warn!(%err, "{KEY} cannot be read: the magnifier is refused");
            return Ok("refused");
        }
    };
    let imported = match zoom_table(&text) {
        Ok(table) => table,
        Err(reason) => {
            tracing::warn!("{KEY} is not imported: {reason}");
            return Ok("refused");
        }
    };
    locked.update(FILE, |_, table| {
        table.extend(imported);
        Ok(())
    })?;
    Ok("imported")
}

/// The keys of `accessibility.toml` from cosmic-config's record of `ZoomConfig`, the fields it
/// holds and no others. A field of an unknown name, which a later cosmic-comp may add, is
/// dropped and logged; a known field of another value, or one given twice, refuses the record,
/// and so does a record with no field to import, which would spend the import on nothing.
fn zoom_table(text: &str) -> Result<Table, String> {
    let record = cosmic_config::record(text).map_err(|_| "not a record".to_owned())?;
    let mut table = Table::new();
    for field in &record.fields {
        let raw = text.get(field.value.clone()).unwrap_or_default();
        let boolean = || match raw {
            "true" => Ok(Value::Boolean(true)),
            "false" => Ok(Value::Boolean(false)),
            _ => Err(format!("{}: {raw} is not a boolean", field.name)),
        };
        let value = match field.name {
            "start_on_login" => continue,
            "show_overlay" | "enable_mouse_zoom_shortcuts" => boolean()?,
            "increment" => raw
                .parse::<u32>()
                .map(|value| Value::Integer(value.into()))
                .map_err(|_| format!("increment: {raw} is not a whole number"))?,
            "view_moves" => Movement::cosmic(raw)
                .map(|movement| Value::String(movement.name().to_owned()))
                .ok_or_else(|| format!("view_moves: {raw} is not a ZoomMovement"))?,
            other => {
                tracing::warn!("{KEY}: {other} is not a field of ZoomConfig: not imported");
                continue;
            }
        };
        if table.insert(field.name.to_owned(), value).is_some() {
            return Err(format!("{} is given twice", field.name));
        }
    }
    if table.is_empty() {
        return Err("no field of ZoomConfig to import".to_owned());
    }
    Ok(table)
}

/// Why cosmic-comp's colour filter cannot be copied.
#[derive(Debug, thiserror::Error)]
pub enum FilterError {
    #[error("{}: {source}", path.display())]
    /// A read the kernel failed, which a later start may not meet: try again then.
    Unreadable {
        /// The file.
        path: PathBuf,
        /// The kernel's error.
        source: io::Error,
    },
    #[error("{}: {reason}", path.display())]
    /// Not a regular file, larger than its bound, not UTF-8 or not cosmic-comp's record: a
    /// later start meets it again.
    Refused {
        /// The file.
        path: PathBuf,
        /// What is wrong with it.
        reason: String,
    },
}

/// cosmic-comp's colour inversion and filter, `$XDG_STATE_HOME/cosmic-comp/
/// a11y_screen_filter.ron`, for the bar's one-time copy into AX10's keys (ADR-0150 point 6);
/// `None` when the file is absent or there is no state directory. A filter Athanor does not
/// offer is `ScreenFilter::None`, logged.
pub fn cosmic_screen_filter() -> Result<Option<(bool, ScreenFilter)>, FilterError> {
    match athanor_layout::loader::state_home() {
        Some(state) => cosmic_screen_filter_at(&state.join(FILTER)),
        None => Ok(None),
    }
}

fn cosmic_screen_filter_at(path: &Path) -> Result<Option<(bool, ScreenFilter)>, FilterError> {
    let text = match cosmic_config::read_limited(path, FILTER_LIMIT) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) if crate::import::transient(&source) => {
            return Err(FilterError::Unreadable {
                path: path.to_owned(),
                source,
            });
        }
        Err(err) => {
            return Err(FilterError::Refused {
                path: path.to_owned(),
                reason: err.to_string(),
            });
        }
    };
    let refused = |reason: String| FilterError::Refused {
        path: path.to_owned(),
        reason,
    };
    parse_filter(&text).map(Some).map_err(refused)
}

/// The record cosmic-comp writes (`ron::ser::to_string_pretty` of its `ScreenFilter`):
/// `inverted: bool` and an optional `color_filter`, `Some(<name>)` or `None`, in any order.
fn parse_filter(text: &str) -> Result<(bool, ScreenFilter), String> {
    let record = cosmic_config::record(text).map_err(|_| "not a record".to_owned())?;
    let (mut inverted, mut filter) = (None, None);
    for field in &record.fields {
        let raw = text.get(field.value.clone()).unwrap_or_default();
        let slot = match field.name {
            "inverted" => inverted.replace(match raw {
                "true" => true,
                "false" => false,
                _ => return Err(format!("inverted: {raw} is not a boolean")),
            }),
            "color_filter" => filter
                .replace(cosmic_filter(raw).ok_or_else(|| format!("color_filter: {raw}"))?)
                .map(|_| false),
            other => return Err(format!("{other} is not a field of ScreenFilter")),
        };
        if slot.is_some() {
            return Err(format!("{} is given twice", field.name));
        }
    }
    Ok((
        inverted.ok_or("no field inverted")?,
        filter.unwrap_or_default(),
    ))
}

/// `None`, or `Some(<name>)` of cosmic-comp's `ColorFilter`.
fn cosmic_filter(raw: &str) -> Option<ScreenFilter> {
    if raw == "None" {
        return Some(ScreenFilter::None);
    }
    let name = raw.strip_prefix("Some(")?.strip_suffix(')')?.trim();
    Some(match name {
        "Greyscale" => ScreenFilter::Greyscale,
        "Protanopia" => ScreenFilter::Protanopia,
        "Deuteranopia" => ScreenFilter::Deuteranopia,
        "Tritanopia" => ScreenFilter::Tritanopia,
        other if !other.is_empty() && other.bytes().all(|b| b.is_ascii_alphanumeric()) => {
            tracing::warn!("cosmic-comp's colour filter {other} is not one Athanor offers: none");
            ScreenFilter::None
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::scratch;
    use std::fs;

    fn file(store: &Store) -> String {
        fs::read_to_string(store.dir().join(FILE)).expect("accessibility.toml")
    }

    /// A write makes `accessibility.toml` with `schema = 1` and its three keys, keeps every
    /// other key, `show_overlay` among them, and writes nothing under COSMIC's directory.
    #[test]
    fn magnifier_write_makes_the_file_and_keeps_the_other_keys() {
        let dir = scratch("magnifier-write");
        let store = Store::at(dir.join("athanor/sulphur"));
        let wanted = Magnifier {
            increment: 25,
            movement: Movement::OnEdge,
            mouse_shortcuts: false,
        };
        write_in(&store, &wanted).expect("write");
        let table: Table = toml::from_str(&file(&store)).expect("TOML");
        assert_eq!(table["schema"].as_integer(), Some(1));
        assert_eq!(table["increment"].as_integer(), Some(25));
        assert_eq!(table["view_moves"].as_str(), Some("on_edge"));
        assert_eq!(table["enable_mouse_zoom_shortcuts"].as_bool(), Some(false));
        assert!(
            table.get("show_overlay").is_none(),
            "the page writes no overlay"
        );
        assert_eq!(read_in(&store).expect("read back"), wanted);
        fs::write(
            store.dir().join(FILE),
            "schema = 1\nshow_overlay = false\nfuture = 1\nincrement = 50\n",
        )
        .expect("seed");
        write_in(&store, &Magnifier::default()).expect("write");
        let table: Table = toml::from_str(&file(&store)).expect("TOML");
        assert_eq!(table["show_overlay"].as_bool(), Some(false));
        assert_eq!(table["future"].as_integer(), Some(1));
        assert!(!dir.join("cosmic").exists());
        fs::remove_dir_all(dir).expect("cleanup");
    }

    /// Without a file, and for each key it lacks or holds a value of another type in, the
    /// defaults: AX10's zoom step of 50 is unchanged.
    #[test]
    fn magnifier_read_takes_the_defaults_and_skips_a_wrong_value() {
        let dir = scratch("magnifier-read");
        let store = Store::at(dir.clone());
        assert_eq!(read_in(&store).expect("absent"), Magnifier::default());
        assert_eq!(Magnifier::default().increment, 50);
        fs::write(
            dir.join(FILE),
            "schema = 1\nincrement = -3\nview_moves = \"OnEdge\"\nenable_mouse_zoom_shortcuts = 1\n",
        )
        .expect("seed");
        assert_eq!(read_in(&store).expect("read"), Magnifier::default());
        fs::write(
            dir.join(FILE),
            "schema = 1\nincrement = 0\nview_moves = \"centered\"\n",
        )
        .expect("seed");
        assert_eq!(
            read_in(&store).expect("read"),
            Magnifier {
                increment: 0,
                movement: Movement::Centered,
                ..Magnifier::default()
            }
        );
        fs::write(dir.join(FILE), "schema = 2\n").expect("seed");
        assert!(matches!(
            read_in(&store),
            Err(Error::Newer { found: 2, .. })
        ));
        fs::remove_dir_all(dir).expect("cleanup");
    }

    /// An increment out of `INCREMENT` is refused unless the file holds it already; a refused
    /// write changes nothing.
    #[test]
    fn magnifier_write_checks_the_increment_it_changes() {
        let dir = scratch("magnifier-increment");
        let store = Store::at(dir.clone());
        for increment in [0, 401] {
            let wanted = Magnifier {
                increment,
                ..Magnifier::default()
            };
            assert!(matches!(
                write_in(&store, &wanted),
                Err(WriteError::Increment(_))
            ));
        }
        assert!(!dir.join(FILE).exists());
        let text = "schema = 1\nincrement = 0\n";
        fs::write(dir.join(FILE), text).expect("seed");
        let kept = Magnifier {
            increment: 0,
            movement: Movement::Centered,
            ..Magnifier::default()
        };
        write_in(&store, &kept).expect("the stored increment passes");
        assert_eq!(read_in(&store).expect("read"), kept);
        fs::write(dir.join(FILE), "schema = 1\nincrement = ").expect("seed");
        assert!(matches!(
            write_in(&store, &Magnifier::default()),
            Err(WriteError::Store(Error::Malformed { .. }))
        ));
        assert_eq!(file(&store), "schema = 1\nincrement = ");
        fs::remove_dir_all(dir).expect("cleanup");
    }

    /// A file of a newer schema is refused and left as it is, and nothing is written under
    /// cosmic-config's directory.
    #[test]
    fn magnifier_write_refuses_a_newer_schema_and_writes_nothing() {
        let dir = scratch("magnifier-newer");
        let store = Store::at(dir.join("athanor/sulphur"));
        fs::create_dir_all(store.dir()).expect("dirs");
        fs::write(store.dir().join(FILE), "schema = 2\nincrement = 10\n").expect("seed");
        assert!(matches!(
            write_in(&store, &Magnifier::default()),
            Err(WriteError::Store(Error::Newer { found: 2, .. }))
        ));
        assert_eq!(file(&store), "schema = 2\nincrement = 10\n");
        assert!(!dir.join("cosmic").exists());
        fs::remove_dir_all(dir).expect("cleanup");
    }

    /// cosmic-comp's record, pretty or on one line, gives the keys of the file; each
    /// `view_moves`, `show_overlay` false and an increment of 0 come as written, and
    /// `start_on_login` and a field of an unknown name are dropped. A known field repeated or of
    /// another value refuses the record, and so does one with no field left to import.
    #[test]
    fn magnifier_the_cosmic_record_gives_the_keys_of_the_file() {
        for (name, ours) in [
            ("OnEdge", "on_edge"),
            ("Centered", "centered"),
            ("Continuously", "continuously"),
        ] {
            let text = format!(
                "(\n    start_on_login: true,\n    show_overlay: false,\n    increment: 0,\n    view_moves: {name},\n    enable_mouse_zoom_shortcuts: false,\n)"
            );
            let table = zoom_table(&text).expect("a record");
            assert_eq!(table["view_moves"].as_str(), Some(ours));
            assert_eq!(table["show_overlay"].as_bool(), Some(false));
            assert_eq!(table["increment"].as_integer(), Some(0));
            assert_eq!(table["enable_mouse_zoom_shortcuts"].as_bool(), Some(false));
            assert!(table.get("start_on_login").is_none());
        }
        let line = zoom_table("(increment: 25, view_moves: Centered)").expect("one line");
        assert_eq!(line.len(), 2);
        let later = zoom_table("(increment: 25, future: Some(1))").expect("an unknown field");
        assert_eq!(later.len(), 1);
        assert_eq!(later["increment"].as_integer(), Some(25));
        for refused in [
            "increment: 25",
            "(increment: -1)",
            "(view_moves: Diagonal)",
            "(show_overlay: maybe)",
            "(increment: 1, increment: 2)",
            "(foo: 1)",
            "(start_on_login: true)",
            "()",
        ] {
            assert!(zoom_table(refused).is_err(), "{refused}");
        }
    }

    /// cosmic-comp's filter file with the inversion alone, as cosmic-config writes it.
    #[test]
    fn screen_filter_ron_gives_the_inversion() {
        assert_eq!(
            parse_filter("(\n    inverted: true,\n)"),
            Ok((true, ScreenFilter::None))
        );
        assert_eq!(
            parse_filter("(inverted: false)"),
            Ok((false, ScreenFilter::None))
        );
    }

    /// cosmic-comp's filter file: each filter, and one Athanor does not offer.
    #[test]
    fn screen_filter_ron_gives_each_filter() {
        for (name, filter) in [
            ("Greyscale", ScreenFilter::Greyscale),
            ("Protanopia", ScreenFilter::Protanopia),
            ("Deuteranopia", ScreenFilter::Deuteranopia),
            ("Tritanopia", ScreenFilter::Tritanopia),
        ] {
            let text = format!("(\n    inverted: false,\n    color_filter: Some({name}),\n)");
            assert_eq!(parse_filter(&text), Ok((false, filter)), "{name}");
        }
        assert_eq!(
            parse_filter("(color_filter: None, inverted: false)"),
            Ok((false, ScreenFilter::None))
        );
        assert_eq!(
            parse_filter("(inverted: false, color_filter: Some(Achromatopsia))"),
            Ok((false, ScreenFilter::None))
        );
    }

    #[test]
    fn screen_filter_ron_refuses_what_is_not_the_record() {
        for refused in [
            "",
            "inverted: true",
            "(color_filter: None)",
            "(inverted: yes)",
            "(inverted: true, inverted: false)",
            "(inverted: true, color_filter: Some())",
            "(inverted: true, colour: None)",
        ] {
            assert!(parse_filter(refused).is_err(), "{refused:?}");
        }
    }

    /// The file: absent is `None`, a FIFO or one larger than the bound is refused without
    /// blocking, and a record is read.
    #[test]
    fn screen_filter_ron_file_absent_oversized_or_not_a_file() {
        let dir = scratch("screen-filter-ron");
        let path = dir.join(FILTER);
        assert!(matches!(cosmic_screen_filter_at(&path), Ok(None)));
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(
            &path,
            "(\n    inverted: true,\n    color_filter: Some(Greyscale),\n)",
        )
        .expect("record");
        assert!(matches!(
            cosmic_screen_filter_at(&path),
            Ok(Some((true, ScreenFilter::Greyscale)))
        ));
        fs::write(&path, vec![b' '; FILTER_LIMIT as usize + 1]).expect("large");
        assert!(matches!(
            cosmic_screen_filter_at(&path),
            Err(FilterError::Refused { .. })
        ));
        fs::write(&path, "(inverted: maybe)").expect("malformed");
        assert!(matches!(
            cosmic_screen_filter_at(&path),
            Err(FilterError::Refused { .. })
        ));
        fs::remove_file(&path).expect("remove");
        let made = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("mkfifo");
        assert!(made.success());
        assert!(matches!(
            cosmic_screen_filter_at(&path),
            Err(FilterError::Refused { .. })
        ));
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
