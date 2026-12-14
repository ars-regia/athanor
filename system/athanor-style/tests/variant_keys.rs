//! The two-key reader of the variant (`athanor_style::variant_keys`) against GSettings' memory
//! backend and schemas compiled here, never the session's dconf (doc_lock_and_prompts.md, LP14,
//! amended 2026-12-12).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use athanor_style::variant::Variant;
use athanor_style::variant_keys::VariantKeys;
use gio::prelude::*;

const INTERFACE: &str = "org.gnome.desktop.interface";
const A11Y: &str = "org.gnome.desktop.a11y.interface";
const SCHEME: &str = r#"<key name="color-scheme" type="s"><default>'default'</default></key>"#;
const CONTRAST: &str = r#"<key name="high-contrast" type="b"><default>false</default></key>"#;
const ACCENT: &str = r#"<key name="accent-color" type="s"><default>'blue'</default></key>"#;

/// `schemas`, each an id and its keys, compiled into a directory of their own.
fn source(schemas: &[(&str, &str)]) -> gio::SettingsSchemaSource {
    // One directory per call: tests run in parallel, and each removes its own.
    static CALLS: AtomicU32 = AtomicU32::new(0);
    let call = CALLS.fetch_add(1, Ordering::Relaxed);
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "athanor-style-variant-keys-{}-{call}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("the schema directory");
    for (id, keys) in schemas {
        let path = format!("/{}/", id.replace('.', "/"));
        let xml =
            format!(r#"<schemalist><schema id="{id}" path="{path}">{keys}</schema></schemalist>"#);
        std::fs::write(dir.join(format!("{id}.gschema.xml")), xml).expect("the schema");
    }
    let status = std::process::Command::new("glib-compile-schemas")
        .arg(&dir)
        .status()
        .expect("glib-compile-schemas");
    assert!(status.success(), "glib-compile-schemas: {status}");
    let source = gio::SettingsSchemaSource::from_directory(&dir, None, false).expect("the source");
    std::fs::remove_dir_all(&dir).expect("the schema directory removed");
    source
}

fn settings(
    source: &gio::SettingsSchemaSource,
    backend: &gio::SettingsBackend,
    id: &str,
) -> gio::Settings {
    let schema = source.lookup(id, true).expect("the schema");
    gio::Settings::new_full(&schema, Some(backend), None::<&str>)
}

#[test]
fn the_reader_takes_scheme_and_contrast() {
    let source = source(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let backend = gio::memory_settings_backend_new();
    let keys = VariantKeys::from(Some(&source), Some(&backend));
    assert_eq!(keys.read(Variant::DarkHc), Variant::Light, "the defaults");
    let interface = settings(&source, &backend, INTERFACE);
    let a11y = settings(&source, &backend, A11Y);
    for (scheme, contrast, variant) in [
        ("prefer-dark", false, Variant::Dark),
        ("prefer-dark", true, Variant::DarkHc),
        ("prefer-light", true, Variant::LightHc),
        ("default", false, Variant::Light),
    ] {
        interface.set_string("color-scheme", scheme).expect("set");
        a11y.set_boolean("high-contrast", contrast).expect("set");
        // Each read sees what the keys hold now, from the same reader.
        for last in [Variant::Light, Variant::DarkHc] {
            assert_eq!(
                keys.read(last),
                variant,
                "{scheme} {contrast} after {last:?}"
            );
        }
    }
}

#[test]
fn an_absent_schema_or_key_keeps_the_last_value() {
    let backend = gio::memory_settings_backend_new();
    let all = [
        Variant::Light,
        Variant::Dark,
        Variant::LightHc,
        Variant::DarkHc,
    ];
    // No schema at all, and both schemas without their key.
    for keys in [
        VariantKeys::from(None, Some(&backend)),
        VariantKeys::from(
            Some(&source(&[(INTERFACE, ""), (A11Y, "")])),
            Some(&backend),
        ),
    ] {
        for last in all {
            assert_eq!(keys.read(last), last, "{last:?}");
        }
    }
    // Only the colour scheme: high contrast keeps its half of the last variant.
    let only_scheme = source(&[(INTERFACE, SCHEME)]);
    let keys = VariantKeys::from(Some(&only_scheme), Some(&backend));
    settings(&only_scheme, &backend, INTERFACE)
        .set_string("color-scheme", "prefer-dark")
        .expect("set");
    assert_eq!(keys.read(Variant::LightHc), Variant::DarkHc);
    assert_eq!(keys.read(Variant::Light), Variant::Dark);
    // Only high contrast: the scheme keeps its half.
    let only_contrast = source(&[(A11Y, CONTRAST)]);
    let keys = VariantKeys::from(Some(&only_contrast), Some(&backend));
    settings(&only_contrast, &backend, A11Y)
        .set_boolean("high-contrast", true)
        .expect("set");
    assert_eq!(keys.read(Variant::Dark), Variant::DarkHc);
    assert_eq!(keys.read(Variant::Light), Variant::LightHc);
}

/// The interface schema without `accent-color`, the one the shell's appearance reads beside
/// the scheme: the reader needs it neither to open nor to read, and a value written to it
/// changes nothing.
#[test]
fn the_reader_needs_no_accent_key() {
    let backend = gio::memory_settings_backend_new();
    let without = source(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let keys = VariantKeys::from(Some(&without), Some(&backend));
    settings(&without, &backend, INTERFACE)
        .set_string("color-scheme", "prefer-dark")
        .expect("set");
    assert_eq!(keys.read(Variant::Light), Variant::Dark);
    let with = source(&[(INTERFACE, &format!("{SCHEME}{ACCENT}")), (A11Y, CONTRAST)]);
    let keys = VariantKeys::from(Some(&with), Some(&backend));
    let interface = settings(&with, &backend, INTERFACE);
    for accent in ["green", "red"] {
        interface.set_string("accent-color", accent).expect("set");
        assert_eq!(keys.read(Variant::Light), Variant::Dark, "{accent}");
    }
}
