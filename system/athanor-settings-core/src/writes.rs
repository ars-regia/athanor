//! The GSettings keys Settings may write (doc_settings.md SE7): one entry per key, with the page
//! that writes it and the values its schema accepts. A page writes through a typed handle taken
//! from this table, and the program's test refuses any other way to `gio::Settings::set_*`, so
//! "the Accessibility page writes the keys of AX2 and no others" is checked, not promised.
//!
//! Types and ranges are those of the installed schemas: GNOME's under
//! `/usr/share/glib-2.0/schemas` and Athanor's in `forge/specs/athanor-system-config` and, for
//! mono audio, `forge/specs/athanor-sessiond`, except the delays of slow and bounce keys, which
//! GNOME's schema leaves unbounded and AX11 bounds to [`KEY_DELAY`].

use std::collections::BTreeMap;
use std::fmt;

/// The values a key accepts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Type {
    Bool,
    /// `i`, within the schema's range when it has one.
    Int(Option<(i32, i32)>),
    /// `u`, within the schema's range.
    UInt(u32, u32),
    /// `d`, within the schema's range.
    Double(f64, f64),
    /// `s`, free text.
    Str,
    /// `a{ss}`, free text for each key and value.
    StrMap,
}

/// One writable key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub page: &'static str,
    pub schema: &'static str,
    pub key: &'static str,
    pub kind: Type,
}

const A11Y: &str = "org.gnome.desktop.a11y";
const A11Y_APPS: &str = "org.gnome.desktop.a11y.applications";
const A11Y_IFACE: &str = "org.gnome.desktop.a11y.interface";
const A11Y_KEYBOARD: &str = "org.gnome.desktop.a11y.keyboard";
const A11Y_FILTER: &str = "org.athanor.desktop.a11y";
const AUDIO: &str = "org.athanor.desktop.audio";
const INTERFACE: &str = "org.gnome.desktop.interface";
const BACKGROUND: &str = "org.athanor.desktop.background";
const IDLE: &str = "org.athanor.desktop.idle";
const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";
const LOCALE: &str = "org.gnome.system.locale";
const CALENDAR: &str = "org.gnome.desktop.calendar";

/// The delays of slow and bounce keys, in milliseconds (doc_accessibility.md AX11): Athanor's
/// bound, since GNOME's schema has none, and the one the compositor refuses a value outside.
pub const KEY_DELAY: (i32, i32) = (0, 2000);

const fn entry(page: &'static str, schema: &'static str, key: &'static str, kind: Type) -> Entry {
    Entry {
        page,
        schema,
        key,
        kind,
    }
}

/// Language and Region (SE19): the region's formats, as LN7 reads them at the next login.
const REGION: &[Entry] = &[entry("region", LOCALE, "region", Type::Str)];

/// Date and Time (SE19): the clock's format and the calendar's week numbers.
const DATETIME: &[Entry] = &[
    entry("datetime", INTERFACE, "clock-format", Type::Str),
    entry("datetime", CALENDAR, "show-weekdate", Type::Bool),
];

/// Every key Settings may write, one slice per page: a page that writes adds its slice and one
/// line here, so that two pages never change the same lines.
pub const TABLE: &[&[Entry]] = &[
    ACCESSIBILITY,
    DESKTOP,
    WALLPAPER,
    POWER,
    SOUND,
    REGION,
    DATETIME,
];

/// Accessibility: the GSettings keys of doc_accessibility.md AX2 whose schema is installed.
const ACCESSIBILITY: &[Entry] = &[
    entry(
        "accessibility",
        A11Y_APPS,
        "screen-reader-enabled",
        Type::Bool,
    ),
    entry(
        "accessibility",
        INTERFACE,
        "toolkit-accessibility",
        Type::Bool,
    ),
    entry(
        "accessibility",
        A11Y_APPS,
        "screen-magnifier-enabled",
        Type::Bool,
    ),
    entry(
        "accessibility",
        A11Y_APPS,
        "screen-keyboard-enabled",
        Type::Bool,
    ),
    entry("accessibility", A11Y_IFACE, "high-contrast", Type::Bool),
    entry(
        "accessibility",
        INTERFACE,
        "text-scaling-factor",
        Type::Double(0.5, 3.0),
    ),
    entry("accessibility", INTERFACE, "enable-animations", Type::Bool),
    entry("accessibility", INTERFACE, "cursor-size", Type::Int(None)),
    entry(
        "accessibility",
        A11Y_KEYBOARD,
        "stickykeys-enable",
        Type::Bool,
    ),
    entry(
        "accessibility",
        A11Y_KEYBOARD,
        "slowkeys-enable",
        Type::Bool,
    ),
    entry(
        "accessibility",
        A11Y_KEYBOARD,
        "slowkeys-delay",
        Type::Int(Some(KEY_DELAY)),
    ),
    entry(
        "accessibility",
        A11Y_KEYBOARD,
        "bouncekeys-enable",
        Type::Bool,
    ),
    entry(
        "accessibility",
        A11Y_KEYBOARD,
        "bouncekeys-delay",
        Type::Int(Some(KEY_DELAY)),
    ),
    entry(
        "accessibility",
        A11Y_IFACE,
        "show-status-shapes",
        Type::Bool,
    ),
    entry(
        "accessibility",
        A11Y,
        "always-show-universal-access-status",
        Type::Bool,
    ),
    // AX10: the inversion and the filter, which the bar relays to the compositor.
    entry("accessibility", A11Y_FILTER, "color-inversion", Type::Bool),
    // An enum of the schema: the page writes only its nicks.
    entry("accessibility", A11Y_FILTER, "color-filter", Type::Str),
    // AX19: athanor-sessiond owns the schema and applies the value.
    entry("accessibility", AUDIO, "mono", Type::Bool),
];

/// Desktop: the hot corner (SE14).
const DESKTOP: &[Entry] = &[entry(
    "desktop",
    INTERFACE,
    "enable-hot-corners",
    Type::Bool,
)];

/// Wallpaper (SE13): picture, per-output and same-on-all.
const WALLPAPER: &[Entry] = &[
    entry("wallpaper", BACKGROUND, "picture", Type::Str),
    entry("wallpaper", BACKGROUND, "per-output", Type::StrMap),
    entry("wallpaper", BACKGROUND, "same-on-all", Type::Bool),
];

/// Power: blank and suspend (`power/idle`).
const POWER: &[Entry] = &[
    entry("power", IDLE, "blank-after", Type::UInt(0, 7200)),
    entry("power", IDLE, "suspend-after-battery", Type::UInt(0, 14400)),
    entry("power", IDLE, "suspend-after-ac", Type::UInt(0, 14400)),
];

/// Sound (SE10): the event sounds, the sound theme NC7 plays them from, and CC5's opt-in, which
/// `athanor_services::audio` reads.
const SOUND: &[Entry] = &[
    entry("sound", SOUND_SCHEMA, "event-sounds", Type::Bool),
    entry("sound", SOUND_SCHEMA, "theme-name", Type::Str),
    entry(
        "sound",
        SOUND_SCHEMA,
        "allow-volume-above-100-percent",
        Type::Bool,
    ),
];

/// Every entry of the table, page by page.
fn entries() -> impl Iterator<Item = &'static Entry> {
    TABLE.iter().flat_map(|page| page.iter())
}

/// A value refused before it is written.
#[derive(Clone, Debug, PartialEq)]
pub struct Invalid {
    pub schema: &'static str,
    pub key: &'static str,
    pub value: String,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {}: {} is out of range",
            self.schema, self.key, self.value
        )
    }
}

/// A handle to a key of the table whose values are `T`. Only the table makes one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handle<T> {
    entry: &'static Entry,
    _value: std::marker::PhantomData<fn(T)>,
}

impl<T> Handle<T> {
    pub fn schema(&self) -> &'static str {
        self.entry.schema
    }

    pub fn key(&self) -> &'static str {
        self.entry.key
    }

    fn invalid(&self, value: impl fmt::Debug) -> Invalid {
        Invalid {
            schema: self.entry.schema,
            key: self.entry.key,
            value: format!("{value:?}"),
        }
    }
}

impl<T: Value> Handle<T> {
    /// `value`, when the key's schema accepts it.
    pub fn check(&self, value: T) -> Result<T, Invalid> {
        if value.within(self.entry.kind) {
            Ok(value)
        } else {
            Err(self.invalid(value))
        }
    }
}

/// The value type of a handle, tied to the schema's type.
pub trait Value: fmt::Debug {
    fn fits(kind: Type) -> bool;

    /// Whether the value lies in the range of `kind`, a type it fits; a type with no range
    /// takes every value.
    fn within(&self, _kind: Type) -> bool {
        true
    }
}

impl Value for bool {
    fn fits(kind: Type) -> bool {
        kind == Type::Bool
    }
}

impl Value for i32 {
    fn fits(kind: Type) -> bool {
        matches!(kind, Type::Int(_))
    }

    fn within(&self, kind: Type) -> bool {
        match kind {
            Type::Int(Some((min, max))) => (min..=max).contains(self),
            _ => true,
        }
    }
}

impl Value for u32 {
    fn fits(kind: Type) -> bool {
        matches!(kind, Type::UInt(..))
    }

    fn within(&self, kind: Type) -> bool {
        match kind {
            Type::UInt(min, max) => (min..=max).contains(self),
            _ => true,
        }
    }
}

impl Value for f64 {
    fn fits(kind: Type) -> bool {
        matches!(kind, Type::Double(..))
    }

    /// NaN is in no range.
    fn within(&self, kind: Type) -> bool {
        matches!(kind, Type::Double(min, max) if (min..=max).contains(self))
    }
}

impl Value for String {
    fn fits(kind: Type) -> bool {
        kind == Type::Str
    }
}

impl Value for BTreeMap<String, String> {
    fn fits(kind: Type) -> bool {
        kind == Type::StrMap
    }
}

/// The handle page `page` writes `schema key` through, when the table gives it that key with
/// values of type `T`.
pub fn handle<T: Value>(page: &str, schema: &str, key: &str) -> Option<Handle<T>> {
    entries()
        .find(|entry| entry.page == page && entry.schema == schema && entry.key == key)
        .filter(|entry| T::fits(entry.kind))
        .map(|entry| Handle {
            entry,
            _value: std::marker::PhantomData,
        })
}

/// The keys page `page` writes, as `schema key`.
pub fn keys_of(page: &str) -> Vec<String> {
    entries()
        .filter(|entry| entry.page == page)
        .map(|entry| format!("{} {}", entry.schema, entry.key))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_and_date_pages_write_the_keys_of_se19_and_no_others() {
        assert_eq!(keys_of("region"), ["org.gnome.system.locale region"]);
        let mut keys = keys_of("datetime");
        keys.sort();
        assert_eq!(
            keys,
            [
                "org.gnome.desktop.calendar show-weekdate",
                "org.gnome.desktop.interface clock-format"
            ]
        );
        assert!(handle::<String>("region", "org.gnome.system.locale", "region").is_some());
        assert!(
            handle::<bool>("datetime", "org.gnome.desktop.calendar", "show-weekdate").is_some()
        );
    }

    #[test]
    fn the_accessibility_page_writes_the_keys_of_ax2_and_no_others() {
        let mut keys = keys_of("accessibility");
        keys.sort();
        let mut ax2 = vec![
            "org.athanor.desktop.a11y color-filter",
            "org.athanor.desktop.a11y color-inversion",
            "org.athanor.desktop.audio mono",
            "org.gnome.desktop.a11y always-show-universal-access-status",
            "org.gnome.desktop.a11y.applications screen-keyboard-enabled",
            "org.gnome.desktop.a11y.applications screen-magnifier-enabled",
            "org.gnome.desktop.a11y.applications screen-reader-enabled",
            "org.gnome.desktop.a11y.interface high-contrast",
            "org.gnome.desktop.a11y.interface show-status-shapes",
            "org.gnome.desktop.a11y.keyboard bouncekeys-delay",
            "org.gnome.desktop.a11y.keyboard bouncekeys-enable",
            "org.gnome.desktop.a11y.keyboard slowkeys-delay",
            "org.gnome.desktop.a11y.keyboard slowkeys-enable",
            "org.gnome.desktop.a11y.keyboard stickykeys-enable",
            "org.gnome.desktop.interface cursor-size",
            "org.gnome.desktop.interface enable-animations",
            "org.gnome.desktop.interface text-scaling-factor",
            "org.gnome.desktop.interface toolkit-accessibility",
        ];
        ax2.sort_unstable();
        assert_eq!(keys, ax2);
    }

    #[test]
    fn the_sound_page_writes_the_event_sounds_their_theme_and_the_amplification_alone() {
        assert_eq!(
            keys_of("sound"),
            [
                "org.gnome.desktop.sound event-sounds",
                "org.gnome.desktop.sound theme-name",
                "org.gnome.desktop.sound allow-volume-above-100-percent"
            ]
        );
    }

    #[test]
    fn each_key_is_in_the_table_once() {
        let table: Vec<&Entry> = entries().collect();
        for (index, entry) in table.iter().enumerate() {
            let again = table
                .iter()
                .skip(index + 1)
                .any(|other| other.schema == entry.schema && other.key == entry.key);
            assert!(
                !again,
                "{} {} is twice in the table",
                entry.schema, entry.key
            );
        }
    }

    #[test]
    fn a_handle_needs_the_page_the_key_and_its_type() {
        assert!(handle::<bool>("desktop", INTERFACE, "enable-hot-corners").is_some());
        assert!(handle::<bool>("accessibility", INTERFACE, "enable-hot-corners").is_none());
        assert!(handle::<i32>("desktop", INTERFACE, "enable-hot-corners").is_none());
        assert!(handle::<bool>("desktop", INTERFACE, "gtk-theme").is_none());
        let picture = handle::<String>("wallpaper", BACKGROUND, "picture").expect("in the table");
        assert_eq!((picture.schema(), picture.key()), (BACKGROUND, "picture"));
    }

    #[test]
    fn a_map_is_written_through_a_string_map_key_alone() {
        let map = BTreeMap::from([("DP-1".to_owned(), "hearth".to_owned())]);
        let per_output = handle::<BTreeMap<String, String>>("wallpaper", BACKGROUND, "per-output")
            .expect("in the table");
        assert_eq!(per_output.check(map.clone()), Ok(map));
        assert_eq!(per_output.check(BTreeMap::new()), Ok(BTreeMap::new()));
        assert!(handle::<String>("wallpaper", BACKGROUND, "per-output").is_none());
        assert!(handle::<BTreeMap<String, String>>("wallpaper", BACKGROUND, "picture").is_none());
        assert!(handle::<BTreeMap<String, String>>("desktop", BACKGROUND, "per-output").is_none());
    }

    #[test]
    fn a_value_outside_the_schema_range_is_refused() {
        let scale =
            handle::<f64>("accessibility", INTERFACE, "text-scaling-factor").expect("in the table");
        assert_eq!(scale.check(1.25), Ok(1.25));
        assert!(scale.check(3.5).is_err());
        assert!(scale.check(f64::NAN).is_err());
        let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
        assert_eq!(blank.check(7200), Ok(7200));
        let refused = blank.check(7201).expect_err("above the range");
        assert_eq!(
            refused.to_string(),
            "org.athanor.desktop.idle blank-after: 7201 is out of range"
        );
        let cursor =
            handle::<i32>("accessibility", INTERFACE, "cursor-size").expect("in the table");
        assert_eq!(cursor.check(48), Ok(48));
    }

    #[test]
    fn the_delays_of_slow_and_bounce_keys_lie_within_ax11s_bound() {
        for key in ["slowkeys-delay", "bouncekeys-delay"] {
            let delay = handle::<i32>("accessibility", A11Y_KEYBOARD, key).expect("in the table");
            assert_eq!(delay.check(0), Ok(0), "{key}");
            assert_eq!(delay.check(2000), Ok(2000), "{key}");
            assert!(delay.check(-1).is_err(), "{key}");
            assert!(delay.check(2001).is_err(), "{key}");
        }
    }
}
