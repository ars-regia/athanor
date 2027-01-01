//! The variant of the lock's keys (`athanor_lock::aids`) against schemas compiled here and dconf
//! databases compiled by `dconf compile`, never the session's dconf (doc_lock_and_prompts.md,
//! LP14, amended 2026-12-12).

#[path = "../../../../../system/athanor-style/tests/common/mod.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use athanor_lock::aids::{Aids, KEYS};
use athanor_style::dconf::{Database, Store, Value};
use athanor_style::reader::{Keys, Reader};
use athanor_style::variant::Variant;

const INTERFACE: &str = "org.gnome.desktop.interface";
const A11Y: &str = "org.gnome.desktop.a11y.interface";
const SCHEME: &str = r#"<key name="color-scheme" type="s"><default>'default'</default></key>"#;
const CONTRAST: &str = r#"<key name="high-contrast" type="b"><default>false</default></key>"#;
const ACCENT: &str = r#"<key name="accent-color" type="s"><default>'blue'</default></key>"#;

/// The keys as the lock reads them at each lock.
struct VariantKeys(Aids);

impl VariantKeys {
    fn from(reader: Reader) -> VariantKeys {
        VariantKeys(Aids::with(reader, |_, _, _| Ok(())))
    }

    /// The variant of a lock that starts now, after one drawn in `last`.
    fn read(&self, last: Variant) -> Variant {
        self.0.new_lock();
        self.0.variant(last)
    }
}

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
    over(Store::new(schema_dirs, vec![Database::read_only(database)]))
}

/// The keys of `store`, waited for far beyond any read: a slow machine is no failure.
fn over(store: Store) -> VariantKeys {
    VariantKeys::from(Reader::over(store, &KEYS, Duration::from_secs(60)))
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

/// Each settings file is read with the same checks and a bounded size: with a database that does
/// not pass them the variant is the last one read, or, before one, the system's.
#[test]
fn a_database_that_cannot_be_read_keeps_the_last_variant() {
    let compiled = schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let dir = dir();
    std::fs::create_dir(dir.join("directory")).expect("the directory");
    std::os::unix::fs::symlink("/dev/null", dir.join("device")).expect("the link");
    user(&dir.join("large"), "prefer-dark", false);
    std::fs::File::options()
        .write(true)
        .open(dir.join("large"))
        .and_then(|file| file.set_len(16 * 1024 * 1024 + 1))
        .expect("the size");
    user(&dir.join("site"), "prefer-dark", false);
    let store = |name: &str| {
        let databases = [name, "site"].map(|name| Database::read_only(dir.join(name)));
        Store::new(std::slice::from_ref(&compiled), databases.to_vec())
    };
    let failed: Vec<_> = ["directory", "device", "large"]
        .into_iter()
        .filter_map(|name| {
            let placed = dir.join("user");
            user(&placed, "prefer-light", true);
            let never_read = over(store(name)).read(Variant::LightHc);
            let keys = over(store("user"));
            let read = keys.read(Variant::Light);
            std::fs::remove_file(&placed).expect("the database removed");
            std::fs::rename(dir.join(name), &placed).expect("the file in its place");
            let read = [never_read, read, keys.read(Variant::Light)];
            std::fs::remove_dir(&placed)
                .or_else(|_| std::fs::remove_file(&placed))
                .expect("the file removed");
            let expected = [Variant::Dark, Variant::LightHc, Variant::LightHc];
            (read != expected).then_some((name, read))
        })
        .collect();
    assert!(failed.is_empty(), "not the last variant: {failed:?}");
    // One that does not exist is empty: the next one's values.
    assert_eq!(over(store("missing")).read(Variant::LightHc), Variant::Dark);
}

/// A key a system database locks has its value when the user's database is not read, from the
/// read after the lock is made; the other key, never read, has the value the system sets, or else
/// its default.
#[test]
fn a_locked_key_holds_when_the_users_database_is_not_read() {
    let compiled = schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let dir = dir();
    std::fs::create_dir(dir.join("directory")).expect("the directory");
    let site = dir.join("site");
    let store = || {
        let databases = [dir.join("directory"), site.clone()].map(Database::read_only);
        Store::new(std::slice::from_ref(&compiled), databases.to_vec())
    };
    let unanswered = {
        let store = store();
        let system = move || Keys::of_system(&store, &KEYS);
        let whole = || -> Keys {
            loop {
                std::thread::park();
            }
        };
        VariantKeys::from(Reader::with(whole, system, Duration::from_millis(10)))
    };
    for (what, keys) in [("not read", over(store())), ("late", unanswered)] {
        std::fs::remove_file(&site).ok();
        assert_eq!(keys.read(Variant::Dark), Variant::Light, "{what}: no lock");
        common::compile_database(
            &site,
            "[org/gnome/desktop/interface]\ncolor-scheme='prefer-dark'\n\
             [org/gnome/desktop/a11y/interface]\nhigh-contrast=true\n",
            &["/org/gnome/desktop/a11y/interface/high-contrast"],
        );
        assert_eq!(keys.read(Variant::Light), Variant::DarkHc, "{what}");
    }
}

/// The value of a system database that locks its key is the one read, whatever the user's
/// database holds and whatever its size: the system's are read first.
#[test]
fn a_locked_key_holds_whatever_the_users_database_is() {
    let compiled = schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let dir = dir();
    user(&dir.join("user"), "prefer-light", true);
    common::compile_database(
        &dir.join("site"),
        "[org/gnome/desktop/interface]\ncolor-scheme='prefer-dark'\n",
        &["/org/gnome/desktop/interface/color-scheme"],
    );
    let databases = ["user", "site"].map(|name| Database::read_only(dir.join(name)));
    let store = Store::new(std::slice::from_ref(&compiled), databases.to_vec());
    let scheme = || {
        let schema = store.schema(INTERFACE).expect("the schema");
        store.snapshot().read(&schema, "color-scheme")
    };
    let dark = Some(Value::Text("prefer-dark".into()));
    assert_eq!(scheme(), dark);
    std::fs::File::options()
        .write(true)
        .open(dir.join("user"))
        .and_then(|file| file.set_len(16 * 1024 * 1024))
        .expect("the size");
    assert_eq!(scheme(), dark, "beside a large database");
    // Both read: the user's contrast, the system's scheme.
    user(&dir.join("user"), "prefer-light", true);
    assert_eq!(over(store).read(Variant::Light), Variant::DarkHc);
}

/// A schema file that does not pass the checks is passed over, as one that is missing.
#[test]
fn a_schema_file_that_cannot_be_read_is_passed_over() {
    let first = dir();
    std::fs::create_dir(first.join("gschemas.compiled")).expect("the directory");
    let second = schemas(&[(INTERFACE, SCHEME), (A11Y, CONTRAST)]);
    let database = dir().join("user");
    user(&database, "prefer-dark", true);
    let read = keys(&[first, second], &database).read(Variant::Light);
    assert_eq!(read, Variant::DarkHc);
}
