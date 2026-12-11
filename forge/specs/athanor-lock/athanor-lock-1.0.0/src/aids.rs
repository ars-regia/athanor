//! The keys of `doc_accessibility.md` AX2 that the lock's accessibility menu reads and writes
//! through GSettings (doc_lock_and_prompts.md, LP6; AX13, AX14): the screen reader, whose key
//! `athanor-a11y watch` acts on, large text, high contrast and the magnifier. A key the system's
//! schemas lack hides its row, and GSettings is never asked for a schema it does not have, which
//! would end the process.
//!
//! Writes go to dconf over the session bus, queued and never waited for on the lock's loop; the
//! lock writes no file (LP15).

use std::cell::Cell;

use gio::prelude::*;

/// One row of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aid {
    /// `org.gnome.desktop.a11y.applications screen-reader-enabled`.
    ScreenReader,
    /// `org.gnome.desktop.interface text-scaling-factor`, on above 1.
    LargeText,
    /// `org.gnome.desktop.a11y.interface high-contrast`.
    HighContrast,
    /// `org.gnome.desktop.a11y.applications screen-magnifier-enabled`.
    Magnifier,
}

/// The rows, in the menu's order (maintainer decision, 2026-12-11).
pub const AIDS: [Aid; 4] = [
    Aid::ScreenReader,
    Aid::LargeText,
    Aid::HighContrast,
    Aid::Magnifier,
];

/// The text scale large text writes, as GNOME's Settings writes it.
pub const LARGE: f64 = 1.25;

impl Aid {
    /// The schema and the key.
    pub fn key(self) -> (&'static str, &'static str) {
        match self {
            Aid::ScreenReader => (
                "org.gnome.desktop.a11y.applications",
                "screen-reader-enabled",
            ),
            Aid::HighContrast => ("org.gnome.desktop.a11y.interface", "high-contrast"),
            Aid::LargeText => ("org.gnome.desktop.interface", "text-scaling-factor"),
            Aid::Magnifier => (
                "org.gnome.desktop.a11y.applications",
                "screen-magnifier-enabled",
            ),
        }
    }
}

/// The keys the system has.
pub struct Aids {
    keys: Vec<(Aid, gio::Settings)>,
    /// The text scale before the lock last wrote it and the scale the lock wrote, each `None`
    /// for a key at its default; `None` until the lock writes the key, and again from the next
    /// lock once the lock has reset it.
    scale: Cell<Option<(Option<f64>, Option<f64>)>>,
}

impl Aids {
    /// No key: a menu with no row.
    pub fn none() -> Aids {
        Aids {
            keys: Vec::new(),
            scale: Cell::new(None),
        }
    }

    /// A lock starts: a scale kept from a key the lock reset is forgotten, since a reset by
    /// Settings after the unlock leaves the key as the lock left it (maintainer decision,
    /// 2026-12-11). A scale kept from a key the lock wrote stays.
    pub fn new_lock(&self) {
        if let Some((_, None)) = self.scale.get() {
            self.scale.set(None);
        }
    }

    /// The keys of the system's schemas, on the default backend, dconf in a session.
    pub fn system() -> Aids {
        Aids::from(gio::SettingsSchemaSource::default().as_ref(), None)
    }

    /// The keys `source` has, on `backend` (the default one when `None`).
    pub fn from(
        source: Option<&gio::SettingsSchemaSource>,
        backend: Option<&gio::SettingsBackend>,
    ) -> Aids {
        let keys = AIDS
            .into_iter()
            .filter_map(|aid| {
                let (schema, key) = aid.key();
                match source
                    .and_then(|source| source.lookup(schema, true))
                    .filter(|found| found.has_key(key))
                {
                    Some(found) => {
                        Some((aid, gio::Settings::new_full(&found, backend, None::<&str>)))
                    }
                    None => {
                        eprintln!("<4>athanor-lock: {schema} has no {key}; its row is hidden");
                        None
                    }
                }
            })
            .collect();
        Aids {
            keys,
            scale: Cell::new(None),
        }
    }

    /// The rows shown, each with its state now.
    pub fn rows(&self) -> Vec<(Aid, bool)> {
        self.keys
            .iter()
            .map(|(aid, settings)| (*aid, on(*aid, settings)))
            .collect()
    }

    /// Whether `aid` is on; `None` without its key.
    pub fn get(&self, aid: Aid) -> Option<bool> {
        self.settings(aid).map(|settings| on(aid, settings))
    }

    /// Writes `aid` on or off: the write is queued, and never waited for. Large text gives back
    /// the scale the key had before the lock wrote it when that scale is on the side asked for,
    /// so a custom 1.5 turned off and on again is 1.5, and a 0.9 turned on and off again is 0.9;
    /// otherwise it writes [`LARGE`] for on and resets the key for off. That scale is kept while
    /// the key holds what the lock last wrote: once another program, such as Settings after the
    /// unlock, has written it, the key's value then is the scale to give back. When the lock
    /// reset the key, the scale is kept only until the next lock starts ([`Aids::new_lock`]).
    /// The process keeps it: a restart of the lock forgets it.
    pub fn set(&self, aid: Aid, active: bool) -> Result<(), String> {
        let settings = self.settings(aid).ok_or("no such key")?;
        let (_, key) = aid.key();
        if !settings.is_writable(key) {
            return Err(format!("{key} is locked"));
        }
        let written = match aid {
            Aid::LargeText => {
                let now = settings
                    .user_value(key)
                    .and_then(|value| value.get::<f64>());
                // The scale kept, while the key holds what the lock last wrote, or else its own.
                let before = match self.scale.get() {
                    Some((before, wrote)) if wrote == now => before,
                    _ => now,
                };
                let scale = match before.filter(|scale| (*scale > 1.0) == active) {
                    Some(scale) => Some(scale),
                    None if active => Some(LARGE),
                    None => None,
                };
                self.scale.set(Some((before, scale)));
                match scale {
                    Some(scale) => settings.set_double(key, scale),
                    None => {
                        settings.reset(key);
                        Ok(())
                    }
                }
            }
            Aid::ScreenReader | Aid::HighContrast | Aid::Magnifier => {
                settings.set_boolean(key, active)
            }
        };
        written.map_err(|error| format!("{key}: {error}"))
    }

    fn settings(&self, aid: Aid) -> Option<&gio::Settings> {
        self.keys
            .iter()
            .find(|(kept, _)| *kept == aid)
            .map(|(_, settings)| settings)
    }
}

fn on(aid: Aid, settings: &gio::Settings) -> bool {
    let (_, key) = aid.key();
    match aid {
        Aid::LargeText => settings.double(key) > 1.0,
        Aid::ScreenReader | Aid::HighContrast | Aid::Magnifier => settings.boolean(key),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    /// GNOME's three schemas reduced to the keys of the menu, `with` of them, compiled into a
    /// directory of its own.
    pub(crate) fn source(with: &[Aid]) -> gio::SettingsSchemaSource {
        let key = |aid: Aid, text: &'static str| if with.contains(&aid) { text } else { "" };
        let schemas = [
            (
                "org.gnome.desktop.a11y.interface",
                key(
                    Aid::HighContrast,
                    r#"<key name="high-contrast" type="b"><default>false</default></key>"#,
                ),
            ),
            (
                "org.gnome.desktop.interface",
                key(
                    Aid::LargeText,
                    r#"<key name="text-scaling-factor" type="d"><default>1.0</default></key>"#,
                ),
            ),
            (
                "org.gnome.desktop.a11y.applications",
                key(
                    Aid::ScreenReader,
                    r#"<key name="screen-reader-enabled" type="b"><default>false</default></key>"#,
                ),
            ),
        ];
        // The magnifier's key is in the screen reader's schema.
        let magnifier = key(
            Aid::Magnifier,
            r#"<key name="screen-magnifier-enabled" type="b"><default>false</default></key>"#,
        );
        // One directory per call: tests run in parallel, and each removes its own.
        static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir: PathBuf =
            std::env::temp_dir().join(format!("athanor-lock-aids-{}-{call}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("the schema directory");
        for (id, key) in schemas {
            let key = if id == "org.gnome.desktop.a11y.applications" {
                format!("{key}{magnifier}")
            } else {
                key.to_owned()
            };
            let path = format!("/{}/", id.replace('.', "/"));
            let xml = format!(
                r#"<schemalist><schema id="{id}" path="{path}">{key}</schema></schemalist>"#
            );
            std::fs::write(dir.join(format!("{id}.gschema.xml")), xml).expect("the schema");
        }
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(&dir)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success(), "glib-compile-schemas: {status}");
        let source =
            gio::SettingsSchemaSource::from_directory(&dir, None, false).expect("the source");
        std::fs::remove_dir_all(&dir).expect("the schema directory removed");
        source
    }

    /// The screen reader's row is the first, and writes AX2's key, which `athanor-a11y watch`
    /// acts on.
    #[test]
    fn the_screen_reader_row_writes_its_key() {
        let backend = gio::memory_settings_backend_new();
        let source = source(&AIDS);
        let aids = Aids::from(Some(&source), Some(&backend));
        assert_eq!(aids.rows().first(), Some(&(Aid::ScreenReader, false)));
        aids.set(Aid::ScreenReader, true).expect("written");
        let schema = source
            .lookup("org.gnome.desktop.a11y.applications", true)
            .expect("the schema");
        let read = gio::Settings::new_full(&schema, Some(&backend), None::<&str>);
        assert!(read.boolean("screen-reader-enabled"));
    }

    #[test]
    fn a_missing_key_hides_its_row_and_no_schema_hides_them_all() {
        let backend = gio::memory_settings_backend_new();
        let aids = Aids::from(Some(&source(&[Aid::Magnifier])), Some(&backend));
        assert_eq!(aids.rows(), [(Aid::Magnifier, false)]);
        assert!(Aids::from(None, None).rows().is_empty());
    }

    #[test]
    fn large_text_is_on_above_one_and_off_goes_back_to_the_default() {
        let backend = gio::memory_settings_backend_new();
        let aids = Aids::from(Some(&source(&AIDS)), Some(&backend));
        aids.set(Aid::LargeText, true).expect("written");
        assert_eq!(aids.get(Aid::LargeText), Some(true));
        assert_eq!(scale(&aids), (LARGE, true));
        aids.set(Aid::LargeText, false).expect("written");
        assert_eq!(aids.get(Aid::LargeText), Some(false));
        assert_eq!(scale(&aids), (1.0, false), "back to the default, unset");
    }

    /// The scale the large-text key holds, and whether it is set.
    fn scale(aids: &Aids) -> (f64, bool) {
        let settings = aids.settings(Aid::LargeText).expect("the key");
        let (_, key) = Aid::LargeText.key();
        (settings.double(key), settings.user_value(key).is_some())
    }

    /// Maintainer decision, 2026-12-11: large text gives back the user's own scale, a custom 1.5
    /// turned off and on again, or a 0.9 turned on and off again.
    #[test]
    fn large_text_gives_back_the_scale_the_user_had() {
        for (custom, first) in [(1.5, false), (0.9, true)] {
            let backend = gio::memory_settings_backend_new();
            let aids = Aids::from(Some(&source(&AIDS)), Some(&backend));
            let (_, key) = Aid::LargeText.key();
            let settings = aids.settings(Aid::LargeText).expect("the key");
            settings.set_double(key, custom).expect("the user's scale");
            aids.set(Aid::LargeText, first).expect("written");
            assert_eq!(aids.get(Aid::LargeText), Some(first), "{custom}");
            aids.set(Aid::LargeText, !first).expect("written");
            assert_eq!(scale(&aids), (custom, true), "{custom} given back");
        }
    }

    /// A scale written after the lock's own write, as by Settings after the unlock, is the one
    /// given back from then on, never the scale kept from the lock before: a 1.5 turned off at
    /// one lock, then set to 2.0 in Settings, stays 2.0 when large text is turned on at the next.
    #[test]
    fn a_scale_written_since_the_lock_wrote_is_the_one_given_back() {
        let backend = gio::memory_settings_backend_new();
        let aids = Aids::from(Some(&source(&AIDS)), Some(&backend));
        let (_, key) = Aid::LargeText.key();
        let settings = aids.settings(Aid::LargeText).expect("the key");
        settings.set_double(key, 1.5).expect("the user's scale");
        aids.set(Aid::LargeText, false).expect("written");
        assert_eq!(scale(&aids), (1.0, false), "off at the first lock");
        settings
            .set_double(key, 2.0)
            .expect("Settings, after the unlock");
        aids.new_lock();
        aids.set(Aid::LargeText, true).expect("written");
        assert_eq!(scale(&aids), (2.0, true), "the new scale, not 1.5");
        aids.set(Aid::LargeText, false).expect("written");
        assert_eq!(scale(&aids), (1.0, false), "off");
        aids.set(Aid::LargeText, true).expect("written");
        assert_eq!(scale(&aids), (2.0, true), "2.0 given back");
    }

    /// Maintainer decision, 2026-12-11: a scale the lock reset is given back within that lock
    /// only, so 1.5 turned off at one lock and on at a later one is [`LARGE`].
    #[test]
    fn a_scale_the_lock_reset_is_forgotten_at_the_next_lock() {
        let backend = gio::memory_settings_backend_new();
        let aids = Aids::from(Some(&source(&AIDS)), Some(&backend));
        let (_, key) = Aid::LargeText.key();
        let settings = aids.settings(Aid::LargeText).expect("the key");
        settings.set_double(key, 1.5).expect("the user's scale");
        aids.set(Aid::LargeText, false).expect("written");
        assert_eq!(scale(&aids), (1.0, false), "off at the first lock");
        aids.new_lock();
        aids.set(Aid::LargeText, true).expect("written");
        assert_eq!(scale(&aids), (LARGE, true), "on at the next lock");
    }
}
