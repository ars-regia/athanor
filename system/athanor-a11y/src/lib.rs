//! `athanor-a11y` (doc_accessibility.md, AX3). `watch` starts and stops Orca's unit as the
//! screen reader's GNOME key says; `toggle screen-reader` flips that key. The magnifier and the
//! keyboard aids stay with the bar's accessibility module until `watch` takes them over
//! (maintainer decision, 2026-12-10, #1599).

pub mod cli;
pub mod toggle;
pub mod watch;

use glib::prelude::*;

/// The schema of the screen reader's key, GNOME's.
pub const SCHEMA: &str = "org.gnome.desktop.a11y.applications";
/// The one state of the screen reader from at-spi2-core 2.61 (doc_accessibility.md, AX2).
pub const KEY: &str = "screen-reader-enabled";

/// The key in `source`, on `backend` (the default one when `None`); `None` when `source` is
/// absent or holds no schema with the key.
pub fn settings(
    source: Option<&gio::SettingsSchemaSource>,
    backend: Option<&gio::SettingsBackend>,
) -> Option<gio::Settings> {
    let schema = source?
        .lookup(SCHEMA, true)
        .filter(|schema| schema.has_key(KEY))?;
    Some(gio::Settings::new_full(&schema, backend, None::<&str>))
}

/// The key on the image's schemas and the default backend, which must be dconf's: on another
/// (`GSETTINGS_BACKEND=memory`) the key would neither follow the session's nor be written to it.
pub fn open() -> Result<gio::Settings, String> {
    let backend = gio::SettingsBackend::default();
    let kind = backend.type_().name();
    if kind != "DConfSettingsBackend" {
        return Err(format!("GSettings' backend is {kind}, not dconf"));
    }
    settings(gio::SettingsSchemaSource::default().as_ref(), None)
        .ok_or_else(|| format!("no schema {SCHEMA} with the key {KEY}"))
}

#[cfg(test)]
pub(crate) mod testing {
    use gio::prelude::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// GNOME's schema reduced to the screen reader's key, compiled into a directory of its own.
    pub fn source() -> gio::SettingsSchemaSource {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir: PathBuf = std::env::temp_dir().join(format!(
            "athanor-a11y-schema-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("the schema directory");
        std::fs::write(
            dir.join("org.gnome.desktop.a11y.applications.gschema.xml"),
            r#"<schemalist>
  <schema id="org.gnome.desktop.a11y.applications" path="/org/gnome/desktop/a11y/applications/">
    <key name="screen-reader-enabled" type="b"><default>false</default></key>
  </schema>
</schemalist>
"#,
        )
        .expect("the schema");
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(&dir)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success(), "glib-compile-schemas: {status}");
        let source =
            gio::SettingsSchemaSource::from_directory(&dir, None, false).expect("the source");
        // The source has read the compiled schemas: the directory is no longer needed.
        std::fs::remove_dir_all(&dir).expect("the schema directory removed");
        source
    }

    /// The key on GSettings' memory backend, set to `on`.
    pub fn key(on: bool) -> gio::Settings {
        let backend = gio::memory_settings_backend_new();
        let settings = super::settings(Some(&source()), Some(&backend)).expect("the key");
        settings.set_boolean(super::KEY, on).expect("writable");
        settings
    }
}
