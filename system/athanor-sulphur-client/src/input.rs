//! The writer of `input.toml` (`doc_own_stack.md` decision 38, SE15, SE16): the one module that
//! writes the file, through the store's lock and atomic write (`store`). A key and its value
//! are checked against `KEYS`, the list of Sulphur's README that its reader matches; a key or a
//! table the list does not name, already in the file, is kept (ADR-0150 point 3). `read` gives
//! `[mouse]` and `[touchpad]` back as typed values, with the defaults the compositor applies to
//! a key the file leaves out.

use crate::store::{self, Error, Store};
use std::path::Path;
use toml::{Table, Value};

/// The file, in the store's directory.
pub const FILE: &str = "input.toml";

/// Where a key is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section<'a> {
    /// `[mouse]`.
    Mouse,
    /// `[touchpad]`.
    Touchpad,
    /// `[keyboard]`.
    Keyboard,
    /// The `[[device]]` whose `name` is the libinput device's name.
    Device(&'a str),
}

/// What a key accepts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Accepts {
    Boolean,
    /// A number from the first to the second, both included.
    Number(f64, f64),
    /// One of these strings.
    OneOf(&'static [&'static str]),
    /// A name that is not empty: an output's.
    Name,
}

const MOUSE: u8 = 1;
const TOUCHPAD: u8 = 2;
const DEVICE: u8 = 4;
const KEYBOARD: u8 = 8;

/// Each key, the sections it is written in, and what it accepts: the table of
/// `forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/README.md`, which a test compares.
pub(crate) const KEYS: &[(&str, u8, Accepts)] = &[
    (
        "speed",
        MOUSE | TOUCHPAD | DEVICE,
        Accepts::Number(-1.0, 1.0),
    ),
    (
        "acceleration_profile",
        MOUSE | DEVICE,
        Accepts::OneOf(&["flat", "adaptive"]),
    ),
    ("left_handed", MOUSE | DEVICE, Accepts::Boolean),
    (
        "natural_scroll",
        MOUSE | TOUCHPAD | DEVICE,
        Accepts::Boolean,
    ),
    ("scroll_factor", MOUSE | DEVICE, Accepts::Number(0.1, 10.0)),
    ("middle_button_emulation", MOUSE | DEVICE, Accepts::Boolean),
    (
        "state",
        TOUCHPAD | DEVICE,
        Accepts::OneOf(&["enabled", "disabled", "disabled_on_external_mouse"]),
    ),
    ("tap_to_click", TOUCHPAD | DEVICE, Accepts::Boolean),
    ("tap_drag", TOUCHPAD | DEVICE, Accepts::Boolean),
    ("tap_drag_lock", TOUCHPAD | DEVICE, Accepts::Boolean),
    (
        "tap_button_map",
        TOUCHPAD | DEVICE,
        Accepts::OneOf(&["left_right_middle", "left_middle_right"]),
    ),
    (
        "click_method",
        TOUCHPAD | DEVICE,
        Accepts::OneOf(&["button_areas", "clickfinger"]),
    ),
    (
        "scroll_method",
        TOUCHPAD | DEVICE,
        Accepts::OneOf(&["no_scroll", "two_finger", "edge", "on_button_down"]),
    ),
    ("disable_while_typing", TOUCHPAD | DEVICE, Accepts::Boolean),
    ("map_to_output", DEVICE, Accepts::Name),
    (
        "numlock_state",
        KEYBOARD,
        Accepts::OneOf(&["boot_on", "boot_off"]),
    ),
];

/// Sets `key` of `section` to `value`, or removes it with `None`, so that the default applies.
/// A key the section does not take, or a value the key does not accept, is refused and nothing
/// is written.
pub fn set(
    store: &Store,
    section: Section<'_>,
    key: &str,
    value: Option<Value>,
) -> Result<(), Error> {
    store.update(FILE, |path, table| apply(path, table, section, key, value))
}

fn apply(
    path: &Path,
    table: &mut Table,
    section: Section<'_>,
    key: &str,
    value: Option<Value>,
) -> Result<(), Error> {
    let bit = match section {
        Section::Mouse => MOUSE,
        Section::Touchpad => TOUCHPAD,
        Section::Keyboard => KEYBOARD,
        Section::Device(_) => DEVICE,
    };
    let refuse = |reason: String| Error::Refused {
        path: path.to_owned(),
        reason,
    };
    let Some(&(_, _, accepts)) = KEYS
        .iter()
        .find(|(name, sections, _)| *name == key && sections & bit != 0)
    else {
        return Err(refuse(format!("{key} is not a key of {section:?}")));
    };
    if let Some(value) = &value {
        check(accepts, value).map_err(|why| refuse(format!("{key}: {why}")))?;
    }
    match section {
        Section::Mouse => write_key(store::table_mut(path, table, "mouse")?, key, value),
        Section::Touchpad => write_key(store::table_mut(path, table, "touchpad")?, key, value),
        Section::Keyboard => write_key(store::table_mut(path, table, "keyboard")?, key, value),
        Section::Device(name) => device(path, table, name, key, value)?,
    }
    Ok(())
}

fn write_key(table: &mut Table, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            table.insert(key.to_owned(), value);
        }
        None => {
            table.remove(key);
        }
    }
}

/// The key of the `[[device]]` named `name`, which is made for a value and left out once only
/// its name is left.
fn device(
    path: &Path,
    table: &mut Table,
    name: &str,
    key: &str,
    value: Option<Value>,
) -> Result<(), Error> {
    let refuse = |reason: &str| Error::Refused {
        path: path.to_owned(),
        reason: reason.to_owned(),
    };
    if name.is_empty() {
        return Err(refuse("a device's name is empty"));
    }
    let Value::Array(devices) = table
        .entry("device")
        .or_insert_with(|| Value::Array(Vec::new()))
    else {
        return Err(refuse("device is not an array of tables"));
    };
    let mut found = None;
    for (at, entry) in devices.iter().enumerate() {
        let Value::Table(entry) = entry else {
            return Err(refuse("device is not an array of tables"));
        };
        if entry.get("name").and_then(Value::as_str) == Some(name) {
            found = Some(at);
        }
    }
    let at = match (found, &value) {
        (Some(at), _) => at,
        (None, None) => return Ok(()),
        (None, Some(_)) => {
            let mut entry = Table::new();
            entry.insert("name".to_owned(), Value::String(name.to_owned()));
            devices.push(Value::Table(entry));
            devices.len().saturating_sub(1)
        }
    };
    let Some(Value::Table(entry)) = devices.get_mut(at) else {
        return Err(refuse("device is not an array of tables"));
    };
    write_key(entry, key, value);
    if entry.len() == 1 {
        devices.remove(at);
    }
    Ok(())
}

/// A key's value, typed as [`KEYS`] types it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Setting {
    /// `true` or `false`.
    Boolean(bool),
    /// A number within the key's range.
    Number(f64),
    /// One of the strings the key accepts.
    Choice(&'static str),
}

impl Setting {
    /// The boolean, if it is one.
    pub fn as_bool(self) -> Option<bool> {
        match self {
            Setting::Boolean(value) => Some(value),
            _ => None,
        }
    }

    /// The number, if it is one.
    pub fn as_number(self) -> Option<f64> {
        match self {
            Setting::Number(value) => Some(value),
            _ => None,
        }
    }

    /// The choice, if it is one.
    pub fn as_choice(self) -> Option<&'static str> {
        match self {
            Setting::Choice(value) => Some(value),
            _ => None,
        }
    }

    /// The value as [`set`] takes it.
    pub fn to_toml(self) -> Value {
        match self {
            Setting::Boolean(value) => Value::Boolean(value),
            Setting::Number(value) => Value::Float(value),
            Setting::Choice(value) => Value::String(value.to_owned()),
        }
    }
}

/// What the compositor applies to a mouse for a key `[mouse]` leaves out: libinput's usual
/// default. libinput turns middle-button emulation on for some devices without a middle button,
/// which this list cannot know.
pub const MOUSE_DEFAULTS: &[(&str, Setting)] = &[
    ("speed", Setting::Number(0.0)),
    ("acceleration_profile", Setting::Choice("adaptive")),
    ("left_handed", Setting::Boolean(false)),
    ("natural_scroll", Setting::Boolean(false)),
    ("scroll_factor", Setting::Number(1.0)),
    ("middle_button_emulation", Setting::Boolean(false)),
];

/// What the compositor applies to a touchpad for a key `[touchpad]` leaves out: the values
/// cosmic-comp shipped, which Sulphur's README names (click method by finger count, two-finger
/// scrolling, tap and tap-and-drag on, drag lock off, SE16), and libinput's usual default for
/// the rest.
pub const TOUCHPAD_DEFAULTS: &[(&str, Setting)] = &[
    ("speed", Setting::Number(0.0)),
    ("natural_scroll", Setting::Boolean(false)),
    ("state", Setting::Choice("enabled")),
    ("tap_to_click", Setting::Boolean(true)),
    ("tap_drag", Setting::Boolean(true)),
    ("tap_drag_lock", Setting::Boolean(false)),
    ("tap_button_map", Setting::Choice("left_right_middle")),
    ("click_method", Setting::Choice("clickfinger")),
    ("scroll_method", Setting::Choice("two_finger")),
    ("disable_while_typing", Setting::Boolean(true)),
];

/// One section of `input.toml` as stored, each key checked against [`KEYS`].
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    values: Vec<(&'static str, Setting)>,
    defaults: &'static [(&'static str, Setting)],
    /// The keys of the section that were not read, each with its reason.
    pub skipped: Vec<String>,
}

impl Stored {
    fn empty(defaults: &'static [(&'static str, Setting)]) -> Stored {
        Stored {
            values: Vec::new(),
            defaults,
            skipped: Vec::new(),
        }
    }

    /// The value the file holds for `key`, if it holds an accepted one.
    pub fn stored(&self, key: &str) -> Option<Setting> {
        find(&self.values, key)
    }

    /// The value the compositor applies for `key`: the stored one, else the default.
    pub fn value(&self, key: &str) -> Option<Setting> {
        self.stored(key).or_else(|| find(self.defaults, key))
    }
}

fn find(values: &[(&'static str, Setting)], key: &str) -> Option<Setting> {
    values
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| *value)
}

/// `[mouse]` and `[touchpad]` of `input.toml`.
#[derive(Clone, Debug, PartialEq)]
pub struct Input {
    /// `[mouse]`: every mouse.
    pub mouse: Stored,
    /// `[touchpad]`: every touchpad.
    pub touchpad: Stored,
}

impl Default for Input {
    /// No file: every key absent, so every default applies.
    fn default() -> Input {
        Input {
            mouse: Stored::empty(MOUSE_DEFAULTS),
            touchpad: Stored::empty(TOUCHPAD_DEFAULTS),
        }
    }
}

/// Reads `[mouse]` and `[touchpad]` of `input.toml`, without the lock, as Sulphur reads it. A
/// key the section does not take, or a value the key does not accept, is skipped alone and
/// named in `skipped`; a file that is not the store's (`store::Error`) is refused whole.
pub fn read(store: &Store) -> Result<Input, Error> {
    let mut input = Input::default();
    let Some(table) = store.read(FILE)? else {
        return Ok(input);
    };
    for (name, bit, stored) in [
        ("mouse", MOUSE, &mut input.mouse),
        ("touchpad", TOUCHPAD, &mut input.touchpad),
    ] {
        match table.get(name) {
            None => {}
            Some(Value::Table(section)) => {
                for (key, value) in section {
                    match typed(key, bit, value) {
                        Ok((key, setting)) => stored.values.push((key, setting)),
                        Err(why) => stored.skipped.push(format!("{key}: {why}")),
                    }
                }
            }
            Some(other) => stored
                .skipped
                .push(format!("{name}: a {}, not a table", other.type_str())),
        }
    }
    Ok(input)
}

/// `value` of `key` in the section `bit`, typed, when the section takes the key and the key
/// accepts the value.
fn typed(key: &str, bit: u8, value: &Value) -> Result<(&'static str, Setting), String> {
    let Some(&(name, _, accepts)) = KEYS
        .iter()
        .find(|(name, sections, _)| *name == key && sections & bit != 0)
    else {
        return Err("not a key of the section".to_owned());
    };
    check(accepts, value)?;
    let setting = match (accepts, value) {
        (Accepts::Boolean, Value::Boolean(value)) => Setting::Boolean(*value),
        (Accepts::Number(..), Value::Float(value)) => Setting::Number(*value),
        (Accepts::Number(..), Value::Integer(value)) => Setting::Number(*value as f64),
        (Accepts::OneOf(choices), Value::String(text)) => {
            match choices.iter().find(|choice| **choice == text.as_str()) {
                Some(choice) => Setting::Choice(choice),
                None => return Err("not one of the choices".to_owned()),
            }
        }
        _ => return Err("not a value of the section".to_owned()),
    };
    Ok((name, setting))
}

/// Whether `value` is one `accepts` takes.
pub(crate) fn check(accepts: Accepts, value: &Value) -> Result<(), String> {
    match (accepts, value) {
        (Accepts::Boolean, Value::Boolean(_)) => Ok(()),
        (Accepts::Number(low, high), Value::Float(number)) if (low..=high).contains(number) => {
            Ok(())
        }
        (Accepts::Number(low, high), Value::Integer(number))
            if (low..=high).contains(&(*number as f64)) =>
        {
            Ok(())
        }
        (Accepts::Number(low, high), _) => Err(format!("not a number from {low} to {high}")),
        (Accepts::OneOf(values), Value::String(text)) if values.contains(&text.as_str()) => Ok(()),
        (Accepts::OneOf(values), _) => Err(format!("not one of {values:?}")),
        (Accepts::Name, Value::String(text)) if !text.is_empty() => Ok(()),
        (Accepts::Name, _) => Err("not a name".to_owned()),
        (Accepts::Boolean, _) => Err("not a boolean".to_owned()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::store::tests::scratch;
    use std::collections::BTreeSet;
    use std::fs;

    fn read(dir: &Path) -> Table {
        toml::from_str(&fs::read_to_string(dir.join(FILE)).expect("read")).expect("toml")
    }

    #[test]
    fn a_key_is_written_and_removed() {
        let dir = scratch("input-set");
        let store = Store::at(dir.clone());
        set(&store, Section::Mouse, "speed", Some(Value::Float(0.5))).expect("speed");
        set(&store, Section::Touchpad, "state", Some("disabled".into())).expect("state");
        set(
            &store,
            Section::Keyboard,
            "numlock_state",
            Some("boot_on".into()),
        )
        .expect("numlock");
        let table = read(&dir);
        assert_eq!(table["schema"].as_integer(), Some(1));
        assert_eq!(table["mouse"]["speed"].as_float(), Some(0.5));
        assert_eq!(table["touchpad"]["state"].as_str(), Some("disabled"));
        assert_eq!(table["keyboard"]["numlock_state"].as_str(), Some("boot_on"));
        set(&store, Section::Mouse, "speed", None).expect("remove");
        assert!(read(&dir)["mouse"].get("speed").is_none());
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_device_is_made_and_left_out_with_its_last_key() {
        let dir = scratch("input-device");
        let store = Store::at(dir.clone());
        let pad = Section::Device("SYNA Touchpad");
        set(&store, pad, "tap_to_click", Some(false.into())).expect("tap");
        set(&store, pad, "speed", Some(Value::Integer(1))).expect("speed");
        let devices = read(&dir)["device"].as_array().expect("devices").clone();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["name"].as_str(), Some("SYNA Touchpad"));
        assert_eq!(devices[0]["tap_to_click"].as_bool(), Some(false));
        set(&store, pad, "tap_to_click", None).expect("remove");
        set(&store, pad, "speed", None).expect("remove");
        assert_eq!(read(&dir)["device"].as_array().map(Vec::len), Some(0));
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_key_or_a_value_out_of_the_list_is_refused() {
        let dir = scratch("input-refused");
        let store = Store::at(dir.clone());
        let refused = [
            (Section::Touchpad, "scroll_factor", Value::Float(1.0)),
            (Section::Mouse, "speed", Value::Float(1.5)),
            (Section::Mouse, "scroll_factor", Value::Float(0.05)),
            (Section::Mouse, "left_handed", Value::Integer(1)),
            (Section::Mouse, "acceleration_profile", "custom".into()),
            (Section::Keyboard, "numlock_state", "last_boot".into()),
            (Section::Mouse, "edge_snap_threshold", Value::Integer(8)),
            (Section::Device(""), "speed", Value::Float(0.0)),
            (Section::Device("pen"), "map_to_output", "".into()),
            (Section::Device("pen"), "name", "other".into()),
        ];
        for (section, key, value) in refused {
            let result = set(&store, section, key, Some(value));
            assert!(
                matches!(result, Err(Error::Refused { .. })),
                "{key}: {result:?}"
            );
        }
        assert!(!dir.join(FILE).exists(), "nothing written");
        fs::remove_dir_all(dir).expect("cleanup");
    }

    /// Decision 38's file keeps what a newer image wrote (ADR-0150 point 3).
    #[test]
    fn a_rewrite_keeps_unknown_keys_and_tables() {
        let dir = scratch("input-unknown");
        fs::write(
            dir.join(FILE),
            "schema = 1\nfuture = true\n[mouse]\nspeed = 0.2\nwheel_tilt = 3\n\
             [gestures]\nthree_finger = \"workspace\"\n\
             [[device]]\nname = \"pen\"\npressure_curve = [0, 1]\n",
        )
        .expect("seed");
        set(
            &Store::at(dir.clone()),
            Section::Mouse,
            "speed",
            Some(Value::Float(-0.3)),
        )
        .expect("set");
        let table = read(&dir);
        assert_eq!(table["future"].as_bool(), Some(true));
        assert_eq!(table["mouse"]["speed"].as_float(), Some(-0.3));
        assert_eq!(table["mouse"]["wheel_tilt"].as_integer(), Some(3));
        assert_eq!(
            table["gestures"]["three_finger"].as_str(),
            Some("workspace")
        );
        assert_eq!(
            table["device"][0]["pressure_curve"],
            Value::Array(vec![0.into(), 1.into()])
        );
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_missing_file_reads_as_every_key_absent() {
        let dir = scratch("input-read-none");
        let input = super::read(&Store::at(dir.clone())).expect("read");
        assert_eq!(input, Input::default());
        assert_eq!(input.mouse.stored("speed"), None);
        assert_eq!(input.touchpad.skipped, Vec::<String>::new());
        assert_eq!(
            input.touchpad.value("click_method"),
            Some(Setting::Choice("clickfinger"))
        );
        assert_eq!(input.mouse.value("speed"), Some(Setting::Number(0.0)));
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn every_key_of_mouse_and_touchpad_reads_back_typed() {
        let dir = scratch("input-read-all");
        fs::write(
            dir.join(FILE),
            "schema = 1\n[mouse]\nspeed = -0.5\nacceleration_profile = \"flat\"\n\
             left_handed = true\nnatural_scroll = true\nscroll_factor = 2\n\
             middle_button_emulation = true\n\
             [touchpad]\nspeed = 0.25\nnatural_scroll = true\n\
             state = \"disabled_on_external_mouse\"\ntap_to_click = false\ntap_drag = false\n\
             tap_drag_lock = true\ntap_button_map = \"left_middle_right\"\n\
             click_method = \"button_areas\"\nscroll_method = \"edge\"\n\
             disable_while_typing = false\n",
        )
        .expect("seed");
        let input = super::read(&Store::at(dir.clone())).expect("read");
        let mouse = [
            ("speed", Setting::Number(-0.5)),
            ("acceleration_profile", Setting::Choice("flat")),
            ("left_handed", Setting::Boolean(true)),
            ("natural_scroll", Setting::Boolean(true)),
            ("scroll_factor", Setting::Number(2.0)),
            ("middle_button_emulation", Setting::Boolean(true)),
        ];
        for (key, value) in mouse {
            assert_eq!(input.mouse.stored(key), Some(value), "mouse {key}");
        }
        let touchpad = [
            ("speed", Setting::Number(0.25)),
            ("natural_scroll", Setting::Boolean(true)),
            ("state", Setting::Choice("disabled_on_external_mouse")),
            ("tap_to_click", Setting::Boolean(false)),
            ("tap_drag", Setting::Boolean(false)),
            ("tap_drag_lock", Setting::Boolean(true)),
            ("tap_button_map", Setting::Choice("left_middle_right")),
            ("click_method", Setting::Choice("button_areas")),
            ("scroll_method", Setting::Choice("edge")),
            ("disable_while_typing", Setting::Boolean(false)),
        ];
        for (key, value) in touchpad {
            assert_eq!(input.touchpad.stored(key), Some(value), "touchpad {key}");
        }
        assert!(input.mouse.skipped.is_empty() && input.touchpad.skipped.is_empty());
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_key_out_of_the_list_is_skipped_and_the_rest_still_read() {
        let dir = scratch("input-read-skip");
        fs::write(
            dir.join(FILE),
            "schema = 1\n[mouse]\nspeed = 3.0\nleft_handed = \"yes\"\nwheel_tilt = 3\n\
             natural_scroll = true\nstate = \"enabled\"\n\
             [touchpad]\nclick_method = \"pressure\"\ntap_to_click = false\n",
        )
        .expect("seed");
        let input = super::read(&Store::at(dir.clone())).expect("read");
        assert_eq!(
            input.mouse.stored("natural_scroll"),
            Some(Setting::Boolean(true))
        );
        assert_eq!(
            input.touchpad.stored("tap_to_click"),
            Some(Setting::Boolean(false))
        );
        for key in ["speed", "left_handed", "wheel_tilt", "state"] {
            assert_eq!(input.mouse.stored(key), None, "{key}");
            assert!(
                input.mouse.skipped.iter().any(|why| why.starts_with(key)),
                "{key}: {:?}",
                input.mouse.skipped
            );
        }
        assert_eq!(input.mouse.value("speed"), Some(Setting::Number(0.0)));
        assert_eq!(input.touchpad.stored("click_method"), None);
        assert_eq!(input.touchpad.skipped.len(), 1);
        fs::remove_dir_all(dir).expect("cleanup");
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let dir = scratch("input-read-newer");
        fs::write(dir.join(FILE), "schema = 2\n[mouse]\nspeed = 0.1\n").expect("seed");
        let read = super::read(&Store::at(dir.clone()));
        assert!(matches!(read, Err(Error::Newer { .. })), "{read:?}");
        fs::remove_dir_all(dir).expect("cleanup");
    }

    /// Every key of `[mouse]` and `[touchpad]` has a default the key accepts, and no other key.
    #[test]
    fn the_defaults_are_the_sections_keys() {
        for (bit, defaults) in [(MOUSE, MOUSE_DEFAULTS), (TOUCHPAD, TOUCHPAD_DEFAULTS)] {
            let keys: BTreeSet<&str> = KEYS
                .iter()
                .filter(|(_, sections, _)| sections & bit != 0)
                .map(|(key, _, _)| *key)
                .collect();
            let defaulted: BTreeSet<&str> = defaults.iter().map(|(key, _)| *key).collect();
            assert_eq!(keys, defaulted, "section {bit}");
            for (key, value) in defaults {
                let accepts = KEYS
                    .iter()
                    .find(|(name, _, _)| name == key)
                    .map(|(_, _, accepts)| *accepts)
                    .expect("a key");
                check(accepts, &value.to_toml()).expect(key);
            }
        }
    }

    /// The README's table of the two files' keys, as (key, where) to the cell of the values.
    pub(crate) fn readme() -> Vec<(String, String, String)> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/README.md"
        );
        let text = fs::read_to_string(path).expect("Sulphur's README");
        let mut rows = Vec::new();
        let mut inside = false;
        for line in text.lines() {
            if line.starts_with("| Key | Where | Accepted values |") {
                inside = true;
                continue;
            }
            if !inside || line.starts_with("| ---") {
                continue;
            }
            if !line.starts_with('|') {
                break;
            }
            let cells: Vec<&str> = line.trim_matches('|').split(" | ").map(str::trim).collect();
            let [keys, places, values] = cells.as_slice() else {
                panic!("a row of three cells: {line}");
            };
            for key in ticked(keys) {
                rows.push((key, (*places).to_owned(), (*values).to_owned()));
            }
        }
        assert!(!rows.is_empty(), "the README's table");
        rows
    }

    /// The text between each pair of backticks.
    pub(crate) fn ticked(cell: &str) -> Vec<String> {
        cell.split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_owned)
            .collect()
    }

    /// What a README cell of accepted values says, in `Accepts`.
    pub(crate) fn accepts(cell: &str) -> Accepts {
        if cell == "`true`, `false`" {
            return Accepts::Boolean;
        }
        if let Some(range) = cell.strip_prefix("a number from ") {
            let (low, high) = range.split_once(" to ").expect("a range");
            return Accepts::Number(low.parse().expect("low"), high.parse().expect("high"));
        }
        if cell.starts_with("the name of an output") {
            return Accepts::Name;
        }
        let values: Vec<String> = ticked(cell)
            .into_iter()
            .map(|value| value.trim_matches('"').to_owned())
            .collect();
        let leaked: &'static [&'static str] = Vec::leak(
            values
                .into_iter()
                .map(|value| &*String::leak(value))
                .collect(),
        );
        Accepts::OneOf(leaked)
    }

    /// `KEYS` is the README's list of `input.toml`'s keys, both ways.
    #[test]
    fn the_keys_are_the_readmes() {
        let mut listed = BTreeSet::new();
        for (key, places, values) in readme() {
            if key == "schema" || key == "name" || key == "active_hint" {
                continue;
            }
            let mut sections = 0;
            for (place, bit) in [
                ("`[mouse]`", MOUSE),
                ("`[touchpad]`", TOUCHPAD),
                ("`[[device]]`", DEVICE),
                ("`[keyboard]`", KEYBOARD),
            ] {
                if places.contains(place) {
                    sections |= bit;
                }
            }
            listed.insert(format!("{key} {sections} {:?}", accepts(&values)));
        }
        let ours: BTreeSet<String> = KEYS
            .iter()
            .map(|(key, sections, accepts)| format!("{key} {sections} {accepts:?}"))
            .collect();
        assert_eq!(ours, listed);
    }
}
