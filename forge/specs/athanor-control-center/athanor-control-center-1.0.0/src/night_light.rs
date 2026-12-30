//! The night light tile (doc_session_daemons.md SD3, doc_control_center.md CC4): whether night
//! light is shown now, worked out from `org.athanor.desktop.night-light` with the rule the bar
//! sends the compositor by, and the press that turns the shown state over until the schedule's
//! next change by writing `until` alone. The panel holds no grant to the compositor's manager,
//! so it shows what the keys and the clock say; where the renderer cannot draw the transform the
//! compositor shows night light off while this tile says on (decision 37), which is accepted.

use std::cell::Cell;
use std::rc::Rc;

use athanor_sulphur_client::night_light::{self, Now, Setting};
use gio::prelude::*;

pub const SCHEMA: &str = "org.athanor.desktop.night-light";

pub struct Tile {
    settings: gio::Settings,
}

/// The setting the keys hold now.
fn read(settings: &gio::Settings) -> Setting {
    let minutes = |key| u16::try_from(settings.uint(key)).unwrap_or(0);
    Setting {
        enabled: settings.boolean("enabled"),
        temperature: settings.uint("temperature"),
        from: minutes("from"),
        to: minutes("to"),
        until: settings.int64("until"),
    }
}

/// The instant now, in the local zone.
// shortcut: GLib caches the local zone for the life of the process, so a time zone changed
// while the panel runs shows here at the next start; the bar reads it again each second and
// is the one that sets the screen. Upgrade by moving the bar's `clock::zone` to a shared crate.
fn now() -> Option<Now> {
    match glib::DateTime::now_local() {
        Ok(time) => Some(Now {
            epoch: time.to_unix(),
            minute: u16::try_from(time.hour().saturating_mul(60).saturating_add(time.minute()))
                .unwrap_or(0),
        }),
        Err(err) => {
            tracing::warn!(error = %err, "the night light tile cannot read the time");
            None
        }
    }
}

impl Tile {
    /// The tile over the keys, which set `changed` when one changes. `None` without the schema:
    /// the tile is then absent.
    pub fn open(changed: Rc<Cell<bool>>) -> Option<Tile> {
        let schema = gio::SettingsSchemaSource::default()?.lookup(SCHEMA, true);
        if schema.is_none() {
            tracing::warn!("{SCHEMA} is not installed; the night light tile is absent");
            return None;
        }
        let settings = gio::Settings::new(SCHEMA);
        settings.connect_changed(None, move |_, _| changed.set(true));
        Some(Tile { settings })
    }

    #[cfg(test)]
    pub(crate) fn over(settings: gio::Settings) -> Tile {
        Tile { settings }
    }

    /// Whether night light is shown now: the schedule, turned over before `until`.
    pub fn on(&self) -> bool {
        now().is_some_and(|now| {
            night_light::shown_at(&read(&self.settings), now) != night_light::NEUTRAL
        })
    }

    /// The press: turns the shown state over by writing `until` alone, never `enabled`.
    ///
    /// # Errors
    ///
    /// When the time cannot be read or the key cannot be written.
    pub fn press(&self) -> Result<(), String> {
        let now = now().ok_or("the time cannot be read")?;
        let until = night_light::turn_over(&read(&self.settings), now);
        self.settings
            .set_int64("until", until)
            .map_err(|err| err.to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    const SCHEMA_XML: &str = include_str!(
        "../../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.night-light.gschema.xml"
    );

    /// The shipped schema compiled into a directory of its own, once.
    fn schemas() -> &'static PathBuf {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!(
                "athanor-control-center-night-light-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("the schema directory");
            std::fs::write(
                dir.join("org.athanor.desktop.night-light.gschema.xml"),
                SCHEMA_XML,
            )
            .expect("the schema");
            let status = std::process::Command::new("glib-compile-schemas")
                .arg(&dir)
                .status()
                .expect("glib-compile-schemas");
            assert!(status.success(), "glib-compile-schemas: {status}");
            dir
        })
    }

    /// The shipped schema over a memory backend.
    pub(crate) fn settings() -> gio::Settings {
        settings_over(&gio::memory_settings_backend_new())
    }

    /// The shipped schema over `backend`.
    pub(crate) fn settings_over(backend: &gio::SettingsBackend) -> gio::Settings {
        let source =
            gio::SettingsSchemaSource::from_directory(schemas(), None, false).expect("the source");
        let schema = source.lookup(SCHEMA, false).expect("the schema");
        gio::Settings::new_full(&schema, Some(backend), None::<&str>)
    }

    /// A schedule that covers the whole day, so the answer does not depend on the hour.
    fn all_day(settings: &gio::Settings, enabled: bool) {
        settings.set_boolean("enabled", enabled).expect("writable");
        settings.set_uint("from", 0).expect("writable");
        settings.set_uint("to", 0).expect("writable");
    }

    #[test]
    fn night_light_tile_press_writes_until_alone() {
        let settings = settings();
        all_day(&settings, true);
        let tile = Tile::over(settings.clone());
        assert!(tile.on(), "the schedule runs all day");
        tile.press().expect("written");
        assert!(
            settings.int64("until") > 0,
            "until is the schedule's next change"
        );
        assert!(settings.boolean("enabled"), "enabled is not written");
        assert!(!tile.on(), "the tile turned it off");
        tile.press().expect("written");
        assert_eq!(
            settings.int64("until"),
            0,
            "a second press gives the schedule back"
        );
        assert!(tile.on());
    }

    #[test]
    fn night_light_tile_when_disabled_turns_it_on_until_the_end() {
        let settings = settings();
        all_day(&settings, false);
        let tile = Tile::over(settings.clone());
        assert!(!tile.on());
        tile.press().expect("written");
        assert!(tile.on(), "held on until the schedule's end");
        assert!(!settings.boolean("enabled"));
    }

    #[test]
    fn night_light_tile_is_absent_without_the_schema() {
        let changed = Rc::new(Cell::new(false));
        // The test process's default source has no Athanor schema installed.
        if gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(SCHEMA, true))
            .is_none()
        {
            assert!(Tile::open(changed).is_none());
        }
    }
}
