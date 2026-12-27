//! The one module that reads and writes GSettings (doc_settings.md SE7): through a handle of
//! athanor-settings-core's table alone, so a page writes the keys the table gives it and no
//! others, and each value is checked against the table before it is written. A schema or a key
//! that is not installed is refused here, before GLib, which aborts the process on either.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use athanor_settings_core::writes::{Handle, Invalid, Value, TABLE};
use gio::prelude::*;
use glib::variant::{FromVariant, StaticVariantType, ToVariant};

/// Why a key was not read or written.
#[derive(Debug, PartialEq)]
pub enum Error {
    /// The schema is not installed, or has no such key of the handle's type.
    Absent {
        schema: &'static str,
        key: &'static str,
    },
    /// The value is outside the table's range.
    Invalid(Invalid),
    /// The key is not writable: locked by the administrator, or outside what the backend
    /// writes.
    Refused {
        schema: &'static str,
        key: &'static str,
    },
    /// The key is writable, but the schema or the backend rejected the value: a range, an enum
    /// or `choices` of the schema the table did not catch.
    Rejected {
        schema: &'static str,
        key: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Absent { schema, key } => write!(f, "{schema} {key} is not installed"),
            Error::Invalid(invalid) => invalid.fmt(f),
            Error::Refused { schema, key } => write!(f, "{schema} {key} is not writable"),
            Error::Rejected { schema, key } => write!(f, "{schema} {key} rejected the value"),
        }
    }
}

impl std::error::Error for Error {}

/// The value of each key, by schema and name.
type Seen = HashMap<(&'static str, &'static str), glib::Variant>;

thread_local! {
    /// Each key as Settings last wrote it or was told of it, so that the watch does not take a
    /// write of Settings' own, which GSettings tells of as of any other, for another program's.
    static SEEN: RefCell<Seen> = RefCell::default();
}

/// Records `value` as the key's. Whether it differs from the one recorded.
fn see(schema: &'static str, key: &'static str, value: glib::Variant) -> bool {
    SEEN.with_borrow_mut(|seen| seen.insert((schema, key), value.clone()) != Some(value))
}

/// Forgets the key's value, which a write did not make.
fn forget(schema: &'static str, key: &'static str) {
    SEEN.with_borrow_mut(|seen| seen.remove(&(schema, key)));
}

/// A watch over the table's keys, which lasts as long as this does.
#[derive(Default)]
pub struct Watched {
    /// The objects GSettings tells of the changes: held, never read.
    _keys: Vec<gio::Settings>,
}

/// The schemas and the backend keys are read from and written to.
#[derive(Clone)]
pub struct Store {
    source: Option<gio::SettingsSchemaSource>,
    /// `None` for the default backend, dconf's.
    backend: Option<gio::SettingsBackend>,
}

impl Default for Store {
    /// The installed schemas, on the default backend.
    fn default() -> Self {
        Store {
            source: gio::SettingsSchemaSource::default(),
            backend: None,
        }
    }
}

impl Store {
    /// The key of `handle`, when its schema is installed and holds it with the handle's type.
    fn open<T: StaticVariantType>(&self, handle: &Handle<T>) -> Result<gio::Settings, Error> {
        let absent = Error::Absent {
            schema: handle.schema(),
            key: handle.key(),
        };
        let Some(schema) = self
            .source
            .as_ref()
            .and_then(|source| source.lookup(handle.schema(), true))
        else {
            return Err(absent);
        };
        if schema.path().is_none()
            || !schema.has_key(handle.key())
            || schema.key(handle.key()).value_type() != *T::static_variant_type()
        {
            return Err(absent);
        }
        let settings = || gio::Settings::new_full(&schema, self.backend.as_ref(), None::<&str>);
        #[cfg(test)]
        let settings = || testing::on_own_context(settings);
        Ok(settings())
    }

    /// Watches every key of the table that is installed, and calls `changed` with its page when
    /// it takes a value Settings did not write. The watch lasts as long as what is returned. A
    /// key that is not installed is skipped.
    pub fn watch(&self, changed: impl Fn(&'static str) + Clone + 'static) -> Watched {
        let mut watched = Vec::new();
        for entry in TABLE.iter().flat_map(|page| page.iter()) {
            let schema = self
                .source
                .as_ref()
                .and_then(|source| source.lookup(entry.schema, true))
                .filter(|schema| schema.path().is_some() && schema.has_key(entry.key));
            let Some(schema) = schema else {
                tracing::info!(
                    schema = entry.schema,
                    key = entry.key,
                    "not installed, so not watched"
                );
                continue;
            };
            let settings = gio::Settings::new_full(&schema, self.backend.as_ref(), None::<&str>);
            let told = changed.clone();
            settings.connect_changed(Some(entry.key), move |settings, key| {
                if see(entry.schema, entry.key, settings.value(key)) {
                    told(entry.page);
                }
            });
            // GSettings tells of a key's changes once the key has been read.
            see(entry.schema, entry.key, settings.value(entry.key));
            watched.push(settings);
        }
        Watched { _keys: watched }
    }

    /// The value of the key of `handle`.
    pub fn read<T: FromVariant + StaticVariantType>(&self, handle: &Handle<T>) -> Result<T, Error> {
        let settings = self.open(handle)?;
        settings
            .value(handle.key())
            .get::<T>()
            .ok_or(Error::Absent {
                schema: handle.schema(),
                key: handle.key(),
            })
    }

    /// Writes `value` to the key of `handle`, once the table accepts it, and waits until the
    /// backend has it: dconf writes asynchronously, and Settings is stopped by its unit's
    /// SIGTERM, which it does not handle, so no exit path could flush a write still pending.
    pub fn write<T: Value + ToVariant + StaticVariantType>(
        &self,
        handle: &Handle<T>,
        value: T,
    ) -> Result<(), Error> {
        let value = handle.check(value).map_err(Error::Invalid)?;
        let settings = self.open(handle)?;
        if !settings.is_writable(handle.key()) {
            return Err(Error::Refused {
                schema: handle.schema(),
                key: handle.key(),
            });
        }
        let value = value.to_variant();
        // Seen before it is written: GSettings tells the watch of it from within the write.
        see(handle.schema(), handle.key(), value.clone());
        settings.set_value(handle.key(), &value).map_err(|_| {
            forget(handle.schema(), handle.key());
            Error::Rejected {
                schema: handle.schema(),
                key: handle.key(),
            }
        })?;
        // `g_settings_sync`: every pending write of the default backend, dconf's. A backend of
        // this store's own, the keyfile of SE25 and of the tests, writes before it returns.
        gio::Settings::sync();
        Ok(())
    }
}

/// Private stores for the tests of the pages that write GSettings (SE25): GSettings on a keyfile
/// of the test's own, with the schemas the test gives compiled beside it, so that nothing of the
/// session's dconf is read or written.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::{Path, PathBuf};

    use super::*;

    /// A directory of one test, removed with it.
    pub struct TempDir(pub PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _removed = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Makes a GSettings object under a main context of its own, which nothing iterates. GLib
    /// binds the object to the thread's default context. On a test's thread that is the process's,
    /// which the tests of `pages::sysbus::fake` iterate on theirs: a keyfile backend's file monitor
    /// ran there on the backend being freed here, and a write took the context from them (#2155).
    /// A write's change notice is never delivered, and keeps its backend until the process ends.
    pub fn on_own_context<T>(make: impl FnOnce() -> T) -> T {
        glib::MainContext::new()
            .with_thread_default(make)
            .expect("a new context is free to own")
    }

    /// A write that does not pass through [`Store::write`], as another program's does not.
    pub fn elsewhere(store: &Store, handle: &Handle<u32>, value: u32) {
        let settings = store.open(handle).expect("installed");
        settings.set_uint(handle.key(), value).expect("written");
    }

    /// The backend that writes the keys beneath `root` to `keyfile`.
    fn keyfile_backend(keyfile: &Path, root: &str) -> gio::SettingsBackend {
        let keyfile = keyfile.to_str().expect("a UTF-8 path");
        on_own_context(|| gio::keyfile_settings_backend_new(keyfile, root, None))
    }

    /// Athanor's idle schema.
    pub fn idle_schema() -> String {
        let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join(
            "../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.idle.gschema.xml",
        );
        std::fs::read_to_string(schema).expect("the idle schema")
    }

    /// The installed GNOME schema file `name`, from gsettings-desktop-schemas.
    pub fn gnome_schema(name: &str) -> String {
        let path = Path::new("/usr/share/glib-2.0/schemas").join(name);
        std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!(
                "{}: {error}; install gsettings-desktop-schemas",
                path.display()
            )
        })
    }

    /// A store on a private keyfile, with `schemas` (file name, text) alone compiled into a
    /// directory of this test, whose keyfile writes the keys beneath `root` alone: it reads and
    /// writes nothing of the session's dconf.
    pub fn store(name: &str, schemas: &[(&str, String)], root: &str) -> (Store, PathBuf, TempDir) {
        let dir = std::env::temp_dir().join(format!(
            "athanor-settings-gsettings-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        for (file, text) in schemas {
            std::fs::write(dir.join(file), text).expect("a schema");
        }
        let status = std::process::Command::new("glib-compile-schemas")
            .arg("--strict")
            .arg(&dir)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success(), "the schema compiles: {status}");
        let keyfile = dir.join("keyfile");
        let _absent = std::fs::remove_file(&keyfile);
        let store = Store {
            source: Some(
                gio::SettingsSchemaSource::from_directory(&dir, None, false).expect("source"),
            ),
            backend: Some(keyfile_backend(&keyfile, root)),
        };
        (store, keyfile, TempDir(dir))
    }

    /// A directory of one test, removed with it.
    pub struct Private {
        dir: PathBuf,
        root: String,
    }

    impl Drop for Private {
        fn drop(&mut self) {
            let _removed = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The directory, with the keyfile at `keyfile`, the schema files and whatever else the
    /// test puts there.
    pub fn private(name: &str, schemas: &[(&str, &str)], root: &str) -> Private {
        let dir =
            std::env::temp_dir().join(format!("athanor-settings-{name}-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        for (file, text) in schemas {
            std::fs::write(dir.join(file), text).expect("a schema");
        }
        let status = std::process::Command::new("glib-compile-schemas")
            .arg("--strict")
            .arg(&dir)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success(), "the schemas compile: {status}");
        Private {
            dir,
            root: root.to_owned(),
        }
    }

    impl Private {
        pub fn dir(&self) -> &Path {
            &self.dir
        }

        /// A store on the keyfile, which writes the keys beneath the root given alone.
        pub fn store(&self) -> Store {
            Store {
                source: Some(
                    gio::SettingsSchemaSource::from_directory(&self.dir, None, false)
                        .expect("source"),
                ),
                backend: Some(keyfile_backend(&self.dir.join("keyfile"), &self.root)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{idle_schema, TempDir};
    use super::*;
    use athanor_settings_core::writes::handle;
    use std::path::PathBuf;

    const IDLE: &str = "org.athanor.desktop.idle";

    /// A store with Athanor's idle schema alone (SE25).
    fn store(name: &str) -> (Store, PathBuf, TempDir) {
        store_with(name, &idle_schema(), "/")
    }

    /// `store`, with `schema` as the idle schema's text, and a keyfile that writes the keys
    /// beneath `root` alone.
    fn store_with(name: &str, schema: &str, root: &str) -> (Store, PathBuf, TempDir) {
        let schemas = [("org.athanor.desktop.idle.gschema.xml", schema.to_owned())];
        super::testing::store(name, &schemas, root)
    }

    #[test]
    fn a_value_the_table_accepts_is_written_and_read_back() {
        let (store, keyfile, _dir) = store("write");
        let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
        assert_eq!(store.read(&blank), Ok(300), "the schema's default");
        store.write(&blank, 600).expect("written");
        assert_eq!(store.read(&blank), Ok(600));
        let written = std::fs::read_to_string(&keyfile).expect("the keyfile");
        assert!(
            written.contains("blank-after=600") || written.contains("blank-after=uint32 600"),
            "{written}"
        );
    }

    #[test]
    fn a_value_outside_the_table_is_refused_before_it_is_written() {
        let (store, _, _dir) = store("refused");
        let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
        assert!(matches!(store.write(&blank, 7201), Err(Error::Invalid(_))));
        assert_eq!(store.read(&blank), Ok(300), "nothing was written");
    }

    #[test]
    fn a_key_that_is_not_writable_is_refused_as_such() {
        // The keyfile writes only beneath another path: the idle keys are not writable.
        let (store, _, _dir) = store_with("locked", &idle_schema(), "/org/elsewhere/");
        let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
        let refused = store.write(&blank, 600);
        assert_eq!(
            refused,
            Err(Error::Refused {
                schema: IDLE,
                key: "blank-after"
            })
        );
        assert!(refused
            .err()
            .is_some_and(|error| error.to_string().ends_with("is not writable")));
    }

    #[test]
    fn a_value_the_schema_rejects_is_not_reported_as_unwritable() {
        // A schema narrower than the table: 601 passes the table and fails the schema's range.
        let narrow = idle_schema().replacen(r#"max="7200""#, r#"max="600""#, 1);
        assert_ne!(narrow, idle_schema(), "the range was narrowed");
        let (store, _, _dir) = store_with("rejected", &narrow, "/");
        let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
        let rejected = store.write(&blank, 601);
        assert_eq!(
            rejected,
            Err(Error::Rejected {
                schema: IDLE,
                key: "blank-after"
            })
        );
        assert!(rejected
            .err()
            .is_some_and(|error| error.to_string().ends_with("rejected the value")));
        assert_eq!(store.read(&blank), Ok(300), "nothing was written");
    }

    #[test]
    fn a_string_map_is_written_and_read_back_through_its_handle() {
        use std::collections::BTreeMap;
        let schema = r#"<schemalist><schema id="org.athanor.desktop.background" path="/org/athanor/desktop/background/">
<key name="per-output" type="a{ss}"><default>{}</default><summary>s</summary></key>
</schema></schemalist>"#;
        let private = testing::private(
            "string-map",
            &[("org.athanor.desktop.background.gschema.xml", schema)],
            "/",
        );
        let store = private.store();
        let per_output = handle::<BTreeMap<String, String>>(
            "wallpaper",
            "org.athanor.desktop.background",
            "per-output",
        )
        .expect("in the table");
        assert_eq!(store.read(&per_output), Ok(BTreeMap::new()), "the default");
        let map = BTreeMap::from([
            ("DP-1".to_owned(), "hearth".to_owned()),
            (
                "HDMI-A-1".to_owned(),
                "/usr/share/backgrounds/a.png".to_owned(),
            ),
        ]);
        store.write(&per_output, map.clone()).expect("written");
        assert_eq!(store.read(&per_output), Ok(map.clone()));
        assert_eq!(
            private.store().read(&per_output),
            Ok(map),
            "from the keyfile"
        );
    }

    #[test]
    fn the_watch_tells_of_a_value_written_elsewhere_and_of_none_of_its_own() {
        crate::pages::test_harness::on_context(|context| {
            let (store, _, _dir) = store("watch");
            let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
            let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let tell = told.clone();
            let _watched = store.watch(move |page| tell.borrow_mut().push(page));
            let settle = || while context.iteration(false) {};
            // As a drag writes: one value after another, before any turn.
            store.write(&blank, 600).expect("written");
            store.write(&blank, 900).expect("written");
            settle();
            assert!(told.borrow().is_empty(), "{:?}", told.borrow());
            testing::elsewhere(&store, &blank, 300);
            settle();
            assert_eq!(*told.borrow(), ["power"]);
            // Back to the value Settings wrote last: another program's change all the same.
            testing::elsewhere(&store, &blank, 900);
            settle();
            assert_eq!(*told.borrow(), ["power", "power"]);
        });
    }

    #[test]
    fn nothing_of_a_store_runs_on_the_context_of_its_caller() {
        // Stands for the default context, which another test's thread iterates (#2155).
        crate::pages::test_harness::on_context(|context| {
            let schema = idle_schema();
            let schemas = [("org.athanor.desktop.idle.gschema.xml", schema.as_str())];
            let private = testing::private("context", &schemas, "/");
            let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
            let store = private.store();
            private.store().write(&blank, 600).expect("written");
            // GLib's file monitor would read the keyfile again well within this second.
            for _ in 0..100 {
                assert!(!context.iteration(false), "the store left work here");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(store.read(&blank), Ok(300), "the keyfile was read again");
        });
    }

    #[test]
    fn a_stores_settings_do_not_take_the_context_of_their_caller() {
        // GLib tells a settings object of a write on the context it was made under: at once when
        // the writing thread owns that context, which is how a write took the default one (#2155).
        crate::pages::test_harness::on_context(|_| {
            let schema = idle_schema();
            let schemas = [("org.athanor.desktop.idle.gschema.xml", schema.as_str())];
            let private = testing::private("caller", &schemas, "/");
            let blank = handle::<u32>("power", IDLE, "blank-after").expect("in the table");
            let settings = private.store().open(&blank).expect("installed");
            let told = std::rc::Rc::new(std::cell::Cell::new(false));
            let tell = told.clone();
            settings.connect_changed(None, move |_, _| tell.set(true));
            // GSettings tells of a key's changes once the key has been read.
            assert_eq!(settings.uint("blank-after"), 300);
            settings.set_uint("blank-after", 600).expect("written");
            assert_eq!(settings.uint("blank-after"), 600);
            assert!(!told.get(), "the change was told on the caller's context");
        });
    }

    #[test]
    fn a_schema_that_is_not_installed_is_refused_not_aborted_on() {
        let (store, _, _dir) = store("absent");
        let picture = handle::<String>("wallpaper", "org.athanor.desktop.background", "picture")
            .expect("in the table");
        let absent = Error::Absent {
            schema: "org.athanor.desktop.background",
            key: "picture",
        };
        assert_eq!(store.read(&picture), Err(absent));
        assert!(matches!(
            store.write(&picture, "/a.png".into()),
            Err(Error::Absent { .. })
        ));
    }
}
