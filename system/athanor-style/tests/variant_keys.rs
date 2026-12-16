//! The two-key reader of the variant (`athanor_style::variant_keys`) against schemas compiled
//! here and dconf databases compiled by `dconf compile`, never the session's dconf
//! (doc_lock_and_prompts.md, LP14, amended 2026-12-12).

mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use athanor_style::dconf::{Database, Store};
use athanor_style::variant::Variant;
use athanor_style::variant_keys::VariantKeys;

const INTERFACE: &str = "org.gnome.desktop.interface";
const A11Y: &str = "org.gnome.desktop.a11y.interface";
const SCHEME: &str = r#"<key name="color-scheme" type="s"><default>'default'</default></key>"#;
const CONTRAST: &str = r#"<key name="high-contrast" type="b"><default>false</default></key>"#;
const ACCENT: &str = r#"<key name="accent-color" type="s"><default>'blue'</default></key>"#;

/// A directory of its own per call: tests run in parallel.
fn dir() -> PathBuf {
    static CALLS: AtomicU32 = AtomicU32::new(0);
    common::scratch(&format!(
        "variant-keys-{}",
        CALLS.fetch_add(1, Ordering::Relaxed)
    ))
}

/// `schemas`, each an id and its keys, compiled into a directory of their own.
fn schemas(schemas: &[(&str, &str)]) -> PathBuf {
    let dir = dir();
    let sources: Vec<PathBuf> = schemas
        .iter()
        .map(|(id, keys)| {
            let path = format!("/{}/", id.replace('.', "/"));
            let source = dir.join(format!("{id}.gschema.xml"));
            let xml = format!(
                r#"<schemalist><schema id="{id}" path="{path}">{keys}</schema></schemalist>"#
            );
            std::fs::write(&source, xml).expect("the schema");
            source
        })
        .collect();
    let compiled = dir.join("compiled");
    common::compile_schemas(&compiled, &sources);
    compiled
}

/// The user's database at `path` with `color-scheme` and `high-contrast` as given.
fn user(path: &Path, scheme: &str, contrast: bool) {
    common::compile_database(
        path,
        &format!(
            "[org/gnome/desktop/interface]\ncolor-scheme='{scheme}'\naccent-color='green'\n\
             [org/gnome/desktop/a11y/interface]\nhigh-contrast={contrast}\n"
        ),
        &[],
    );
}

fn keys(schema_dirs: &[PathBuf], database: &Path) -> VariantKeys {
    VariantKeys::from(Store::new(schema_dirs, vec![Database::read_only(database)]))
}

#[test]
fn the_reader_takes_scheme_and_contrast() {
    let compiled = schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let database = dir().join("user");
    let keys = keys(&[compiled], &database);
    assert_eq!(
        keys.read(Variant::DarkHc),
        Variant::Light,
        "no database: the defaults"
    );
    for (scheme, contrast, variant) in [
        ("prefer-dark", false, Variant::Dark),
        ("prefer-dark", true, Variant::DarkHc),
        ("prefer-light", true, Variant::LightHc),
        ("default", false, Variant::Light),
    ] {
        user(&database, scheme, contrast);
        // Each read sees what the keys hold now, from the same reader.
        for last in [Variant::Light, Variant::DarkHc] {
            assert_eq!(
                keys.read(last),
                variant,
                "{scheme} {contrast} after {last:?}"
            );
        }
    }
    // A database that does not read as one holds nothing: the defaults.
    std::fs::write(&database, b"not a database").expect("the database");
    assert_eq!(keys.read(Variant::DarkHc), Variant::Light);
}

#[test]
fn an_absent_schema_or_key_keeps_the_last_value() {
    let database = dir().join("user");
    user(&database, "prefer-dark", true);
    let all = [
        Variant::Light,
        Variant::Dark,
        Variant::LightHc,
        Variant::DarkHc,
    ];
    // No schema at all, and both schemas without their key.
    for keys in [
        keys(&[], &database),
        keys(&[schemas(&[(INTERFACE, ""), (A11Y, "")])], &database),
    ] {
        for last in all {
            assert_eq!(keys.read(last), last, "{last:?}");
        }
    }
    // Only the colour scheme: high contrast keeps its half of the last variant.
    let only_scheme = keys(&[schemas(&[(INTERFACE, SCHEME)])], &database);
    assert_eq!(only_scheme.read(Variant::LightHc), Variant::DarkHc);
    assert_eq!(only_scheme.read(Variant::Light), Variant::Dark);
    // Only high contrast: the scheme keeps its half.
    let only_contrast = keys(&[schemas(&[(A11Y, CONTRAST)])], &database);
    assert_eq!(only_contrast.read(Variant::Dark), Variant::DarkHc);
    assert_eq!(only_contrast.read(Variant::Light), Variant::LightHc);
}

/// The interface schema without `accent-color`, the one the shell's appearance reads beside
/// the scheme: the reader needs it neither to open nor to read, and its value changes nothing.
#[test]
fn the_reader_needs_no_accent_key() {
    let database = dir().join("user");
    user(&database, "prefer-dark", false);
    let without = keys(
        &[schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)])],
        &database,
    );
    assert_eq!(without.read(Variant::Light), Variant::Dark);
    let with = keys(
        &[schemas(&[
            (INTERFACE, &format!("{SCHEME}{ACCENT}")),
            (A11Y, CONTRAST),
        ])],
        &database,
    );
    for accent in ["green", "red"] {
        common::compile_database(
            &database,
            &format!("[org/gnome/desktop/interface]\ncolor-scheme='prefer-dark'\naccent-color='{accent}'\n"),
            &[],
        );
        assert_eq!(with.read(Variant::Light), Variant::Dark, "{accent}");
    }
}

/// The first schema directory that has a schema is the one read, as GIO looks them up.
#[test]
fn the_first_directory_with_the_schema_wins() {
    let dark = r#"<key name="color-scheme" type="s"><default>'prefer-dark'</default></key>"#;
    let first = schemas(&[(INTERFACE, dark), (A11Y, CONTRAST)]);
    let second = schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let nothing = dir().join("user");
    assert_eq!(
        keys(&[first.clone(), second.clone()], &nothing).read(Variant::Light),
        Variant::Dark
    );
    assert_eq!(
        keys(&[second, first], &nothing).read(Variant::Dark),
        Variant::Light
    );
}
