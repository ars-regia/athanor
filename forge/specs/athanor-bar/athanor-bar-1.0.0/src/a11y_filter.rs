//! The colour inversion and filter's keys, `org.athanor.desktop.a11y` (doc_accessibility.md
//! AX10, ADR-0150 P3): the bar sends them to the compositor at its start and at each change,
//! the quick menu and Settings write them, and the compositor keeps only the last it was sent.
//! cosmic-comp's filter file is copied into them once, while `migrated` is false.

use crate::magnifier::Unmet;
use athanor_sulphur_client::accessibility::FilterError;
use athanor_sulphur_client::ScreenFilter;
use gio::prelude::*;

/// The schema of the keys.
pub const SCHEMA: &str = "org.athanor.desktop.a11y";
/// Whether the screen's colours are inverted.
pub const INVERSION: &str = "color-inversion";
/// The colour filter's nick, `none` for no filter.
pub const FILTER: &str = "color-filter";
/// Whether cosmic-comp's filter file has been copied into the keys, or found absent or refused.
pub const MIGRATED: &str = "migrated";

/// Each filter a user can choose, with its nick in the schema's enum.
const NICKS: [(ScreenFilter, &str); 5] = [
    (ScreenFilter::None, "none"),
    (ScreenFilter::Greyscale, "greyscale"),
    (ScreenFilter::Protanopia, "protanopia"),
    (ScreenFilter::Deuteranopia, "deuteranopia"),
    (ScreenFilter::Tritanopia, "tritanopia"),
];

/// The keys in `source`, `None` without the schema or one of its three keys.
pub fn settings(
    source: Option<&gio::SettingsSchemaSource>,
    backend: Option<&gio::SettingsBackend>,
) -> Option<gio::Settings> {
    let schema = source?.lookup(SCHEMA, true).filter(|schema| {
        [INVERSION, FILTER, MIGRATED]
            .iter()
            .all(|key| schema.has_key(key))
    })?;
    Some(gio::Settings::new_full(&schema, backend, None::<&str>))
}

/// The inversion and the filter the keys hold.
pub fn read(settings: &gio::Settings) -> (bool, ScreenFilter) {
    let nick = settings.string(FILTER);
    let filter = NICKS
        .iter()
        .find(|(_, known)| *known == nick.as_str())
        .map_or(ScreenFilter::None, |(filter, _)| *filter);
    (settings.boolean(INVERSION), filter)
}

/// Calls `send` with the keys now and at each change of either, at no other key's.
pub fn follow(settings: &gio::Settings, send: impl Fn(bool, ScreenFilter) + 'static) {
    let (inverted, filter) = read(settings);
    send(inverted, filter);
    let send = std::rc::Rc::new(send);
    for key in [INVERSION, FILTER] {
        let send = send.clone();
        settings.connect_changed(Some(key), move |settings, _| {
            let (inverted, filter) = read(settings);
            send(inverted, filter);
        });
    }
}

/// Writes the inversion, then the filter. `Unknown` is never written: the filter key keeps what
/// it holds. Not delay-applied: `delay` would leave the object deferring every later write, the
/// copy's `migrated` included, and a follower sent the first key alone sends the second next.
pub fn write(settings: &gio::Settings, inverted: bool, filter: ScreenFilter) -> Result<(), String> {
    let mut written = settings.set_boolean(INVERSION, inverted);
    if let Some((_, nick)) = NICKS.iter().find(|(known, _)| *known == filter) {
        written = written.and(settings.set_string(FILTER, nick));
    }
    written.map_err(|err| err.to_string())
}

/// A row of the menu, chosen by the user: the state goes to the compositor whatever the keys
/// hold, and to the keys. Writing the value a key already holds is no change, so `send` is what
/// reaches a compositor out of step with them; a double send is harmless.
pub fn switch(
    keys: Option<&gio::Settings>,
    inverted: bool,
    filter: ScreenFilter,
    send: impl FnOnce(bool, ScreenFilter) -> Result<(), String>,
) -> Result<(), Unmet> {
    let written = keys.map_or(Ok(()), |keys| write(keys, inverted, filter));
    match (send(inverted, filter), written) {
        (Ok(()), written) => written.map_err(Unmet::NotSaved),
        (Err(refused), Ok(())) => Err(Unmet::Refused(refused)),
        // The person is told of the refusal; the log keeps the lost write too.
        (Err(refused), Err(lost)) => Err(Unmet::Refused(format!(
            "{refused}; the setting was not saved either: {lost}"
        ))),
    }
}

/// Copies cosmic-comp's filter file into the keys once (ADR-0150 point 8, M3), while
/// `migrated` is false. A file read sets the keys and then `migrated`; an absent file, and one
/// that is not cosmic-comp's record, set `migrated` and change no key; a read the kernel
/// failed changes nothing, so the next start tries again. Keys the user has set since, which
/// only a start after such a failure can meet, are the user's: the file is not read and
/// `migrated` is set. A copy of which either write fails resets both keys and leaves
/// `migrated` false, so the next start copies again; a key the reset leaves set is logged by
/// name, and the next start takes it as the user's choice.
pub fn migrate(
    settings: &gio::Settings,
    cosmic: impl FnOnce() -> Result<Option<(bool, ScreenFilter)>, FilterError>,
) {
    if settings.boolean(MIGRATED) {
        return;
    }
    let set_by_user = [INVERSION, FILTER]
        .iter()
        .any(|key| settings.user_value(key).is_some());
    let outcome = if set_by_user {
        tracing::info!(
            "the colour filter's keys are already set: cosmic-comp's file is not copied"
        );
        Ok(None)
    } else {
        cosmic()
    };
    match outcome {
        Ok(Some((inverted, filter))) => {
            if let Err(err) = write(settings, inverted, filter) {
                // No key held a user value before the copy, so the reset restores what was.
                for key in [INVERSION, FILTER] {
                    settings.reset(key);
                }
                // `reset` reports nothing: a key it left set reads as the user's next time.
                let kept: Vec<&str> = [INVERSION, FILTER]
                    .into_iter()
                    .filter(|key| settings.user_value(key).is_some())
                    .collect();
                if kept.is_empty() {
                    tracing::warn!(error = %err, "cosmic-comp's colour filter is not copied: the keys refused it, tried again at the next start");
                } else {
                    tracing::warn!(error = %err, ?kept, "cosmic-comp's colour filter is not copied, and these keys could not be reset: the next start takes them as the user's choice and does not copy");
                }
                return;
            }
            tracing::info!(
                inverted,
                ?filter,
                "cosmic-comp's colour filter is copied into the keys"
            );
        }
        Ok(None) if !set_by_user => tracing::info!("no colour filter of cosmic-comp to copy"),
        Ok(None) => {}
        Err(err @ FilterError::Refused { .. }) => {
            tracing::warn!(error = %err, "cosmic-comp's colour filter is not copied");
        }
        Err(err @ FilterError::Unreadable { .. }) => {
            // Once per start, as `migrate` runs once per start.
            tracing::warn!(error = %err, "cosmic-comp's colour filter cannot be read: tried again at the next start, unless the keys are set by then");
            return;
        }
    }
    if let Err(err) = settings.set_boolean(MIGRATED, true) {
        tracing::warn!(error = %err, "the colour filter's copy is not marked done");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::OnceLock;

    /// The shipped schema, compiled into a directory of its own.
    fn schemas() -> &'static PathBuf {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        DIR.get_or_init(|| {
            let dir =
                std::env::temp_dir().join(format!("athanor-bar-a11y-filter-{}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("the schema directory");
            std::fs::write(
                dir.join("org.athanor.desktop.a11y.gschema.xml"),
                include_str!(
                    "../../../athanor-system-config/SOURCES/usr/share/glib-2.0/schemas/org.athanor.desktop.a11y.gschema.xml"
                ),
            )
            .expect("the schema");
            let status = std::process::Command::new("glib-compile-schemas")
                .arg("--strict")
                .arg(&dir)
                .status()
                .expect("glib-compile-schemas");
            assert!(status.success(), "glib-compile-schemas: {status}");
            dir
        })
    }

    fn keys() -> gio::Settings {
        keys_on(&gio::memory_settings_backend_new())
    }

    /// The keys on `backend`: a second object on one backend reads what the first stored, not
    /// what it holds pending.
    fn keys_on(backend: &gio::SettingsBackend) -> gio::Settings {
        let source =
            gio::SettingsSchemaSource::from_directory(schemas(), None, false).expect("the source");
        settings(Some(&source), Some(backend)).expect("the keys")
    }

    /// The keys on a keyfile backend whose defaults directory locks the filter key, as an
    /// administrator's lock does: writing the filter fails, the inversion does not.
    fn keys_with_the_filter_locked(dir: &std::path::Path) -> gio::Settings {
        std::fs::write(
            dir.join("locks"),
            "/org/athanor/desktop/a11y/color-filter\n",
        )
        .expect("the locks");
        let file = dir.join("keyfile");
        let file = file.to_str().expect("a UTF-8 path");
        // The public constructor takes no defaults directory; it registers the type.
        let keyfile = gio::keyfile_settings_backend_new(file, "/", None);
        let backend = glib::Object::builder_with_type(keyfile.type_())
            .property("filename", file)
            .property("root-path", "/")
            .property("defaults-dir", dir.to_str().expect("a UTF-8 path"))
            .build()
            .downcast::<gio::SettingsBackend>()
            .expect("a settings backend");
        keys_on(&backend)
    }

    /// A directory of one test's own, new at each run and removed when dropped, a failed test's
    /// included.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after the epoch")
                .as_nanos();
            let dir = std::env::temp_dir()
                .join(format!("athanor-bar-{name}-{}-{nanos}", std::process::id()));
            std::fs::create_dir(&dir).expect("a new directory");
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(err) = std::fs::remove_dir_all(&self.0) {
                eprintln!("{}: {err}", self.0.display());
            }
        }
    }

    fn in_context(test: impl FnOnce(&glib::MainContext)) {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| test(&context))
            .expect("the context");
    }

    fn refused() -> FilterError {
        FilterError::Refused {
            path: "a11y_screen_filter.ron".into(),
            reason: "not the record".into(),
        }
    }

    #[test]
    fn a11y_filter_the_keys_are_sent_at_start_and_at_each_change() {
        in_context(|context| {
            let keys = keys();
            keys.set_boolean(INVERSION, true).expect("writable");
            let sent = Rc::new(RefCell::new(Vec::new()));
            let log = sent.clone();
            follow(&keys, move |inverted, filter| {
                log.borrow_mut().push((inverted, filter))
            });
            assert_eq!(*sent.borrow(), [(true, ScreenFilter::None)], "at start");
            keys.set_string(FILTER, "tritanopia").expect("writable");
            keys.set_boolean(MIGRATED, true).expect("writable");
            while context.iteration(false) {}
            assert_eq!(
                *sent.borrow(),
                [(true, ScreenFilter::None), (true, ScreenFilter::Tritanopia)],
                "at each change of the two keys alone"
            );
        });
    }

    #[test]
    fn a11y_filter_each_filter_is_written_and_read_back() {
        in_context(|_| {
            let keys = keys();
            for (filter, nick) in NICKS {
                write(&keys, false, filter).expect("written");
                assert_eq!(keys.string(FILTER), nick);
                assert_eq!(read(&keys), (false, filter));
            }
            write(&keys, true, ScreenFilter::Unknown).expect("written");
            assert_eq!(
                read(&keys),
                (true, ScreenFilter::Tritanopia),
                "unknown keeps the filter"
            );
        });
    }

    /// The screen changed and the key did not: not the same as a change the compositor refused.
    #[test]
    fn a11y_filter_a_change_applied_and_not_written_is_not_saved() {
        in_context(|_| {
            let dir = Scratch::new("not-saved");
            let keys = keys_with_the_filter_locked(&dir.0);
            let unmet = switch(Some(&keys), false, ScreenFilter::Greyscale, |_, _| Ok(()));
            assert!(matches!(unmet, Err(Unmet::NotSaved(_))), "{unmet:?}");
        });
    }

    /// The log takes the refusal's words, so they carry the write that failed with it.
    #[test]
    fn a11y_filter_a_change_refused_and_not_written_keeps_both_errors() {
        in_context(|_| {
            let dir = Scratch::new("both");
            let keys = keys_with_the_filter_locked(&dir.0);
            let written = write(&keys, false, ScreenFilter::Greyscale).expect_err("locked");
            let unmet = switch(Some(&keys), false, ScreenFilter::Greyscale, |_, _| {
                Err("no compositor".into())
            });
            let both = format!("no compositor; the setting was not saved either: {written}");
            assert_eq!(unmet, Err(Unmet::Refused(both)));
        });
    }

    #[test]
    fn a11y_filter_the_row_writes_the_keys_and_reaches_the_compositor() {
        in_context(|_| {
            let keys = keys();
            let sent = RefCell::new(Vec::new());
            let send = |inverted, filter| {
                sent.borrow_mut().push((inverted, filter));
                Ok(())
            };
            switch(Some(&keys), true, ScreenFilter::Greyscale, send).expect("switched");
            assert_eq!(read(&keys), (true, ScreenFilter::Greyscale));
            switch(None, false, ScreenFilter::None, send).expect("without the schema");
            assert_eq!(
                *sent.borrow(),
                [(true, ScreenFilter::Greyscale), (false, ScreenFilter::None)]
            );
            let failed = switch(Some(&keys), false, ScreenFilter::Protanopia, |_, _| {
                Err("no compositor".into())
            });
            assert_eq!(failed, Err(Unmet::Refused("no compositor".into())));
            assert_eq!(
                read(&keys),
                (false, ScreenFilter::Protanopia),
                "written all the same"
            );
        });
    }

    #[test]
    fn a11y_filter_the_copy_runs_once_and_marks_itself_done() {
        in_context(|_| {
            let backend = gio::memory_settings_backend_new();
            let keys = keys_on(&backend);
            migrate(&keys, || Ok(Some((true, ScreenFilter::Deuteranopia))));
            let stored = keys_on(&backend);
            assert_eq!(read(&stored), (true, ScreenFilter::Deuteranopia));
            assert!(stored.boolean(MIGRATED), "stored, not pending");
            write(&keys, false, ScreenFilter::None).expect("the user's change");
            let mut asked = false;
            migrate(&keys, || {
                asked = true;
                Ok(Some((true, ScreenFilter::Greyscale)))
            });
            assert!(!asked, "never read again");
            assert_eq!(read(&keys), (false, ScreenFilter::None));
        });
    }

    #[test]
    fn a11y_filter_an_absent_or_refused_file_marks_the_copy_done_and_changes_no_key() {
        in_context(|_| {
            for (name, outcome) in [("absent", Ok(None)), ("refused", Err(refused()))] {
                let keys = keys();
                let mut asked = false;
                migrate(&keys, || {
                    asked = true;
                    outcome
                });
                assert!(asked, "{name}");
                assert!(keys.boolean(MIGRATED), "{name}");
                for key in [INVERSION, FILTER] {
                    assert_eq!(keys.user_value(key), None, "{name}: {key}");
                }
            }
        });
    }

    #[test]
    fn a11y_filter_a_failed_read_is_tried_again() {
        in_context(|_| {
            let keys = keys();
            migrate(&keys, || {
                Err(FilterError::Unreadable {
                    path: "a11y_screen_filter.ron".into(),
                    source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
                })
            });
            assert!(!keys.boolean(MIGRATED), "the next start tries again");
            migrate(&keys, || Ok(Some((false, ScreenFilter::Greyscale))));
            assert_eq!(read(&keys), (false, ScreenFilter::Greyscale));
            assert!(keys.boolean(MIGRATED));
        });
    }

    #[test]
    fn a11y_filter_a_copy_cut_short_sets_no_key_and_is_tried_again() {
        in_context(|_| {
            let scratch = Scratch::new("a11y-filter-locked");
            let keys = keys_with_the_filter_locked(&scratch.0);
            migrate(&keys, || Ok(Some((true, ScreenFilter::Greyscale))));
            assert!(!keys.boolean(MIGRATED), "the next start copies again");
            for key in [INVERSION, FILTER] {
                assert_eq!(keys.user_value(key), None, "{key}: reset");
            }
        });
    }

    #[test]
    fn a11y_filter_keys_set_after_a_failed_read_are_kept() {
        in_context(|_| {
            let unreadable = || {
                Err(FilterError::Unreadable {
                    path: "a11y_screen_filter.ron".into(),
                    source: std::io::Error::from(std::io::ErrorKind::PermissionDenied),
                })
            };
            // Each key, and a key set back to its default value, is the user's.
            for (key, value) in [
                (INVERSION, true.to_variant()),
                (FILTER, "protanopia".to_variant()),
                (INVERSION, false.to_variant()),
            ] {
                let keys = keys();
                migrate(&keys, unreadable);
                keys.set_value(key, &value)
                    .expect("the user's change between starts");
                let chosen = read(&keys);
                let mut asked = false;
                migrate(&keys, || {
                    asked = true;
                    Ok(Some((true, ScreenFilter::Greyscale)))
                });
                assert!(!asked, "{key}: the file is not read");
                assert_eq!(read(&keys), chosen, "{key}: the user's value stays");
                assert!(keys.boolean(MIGRATED), "{key}: the copy is done");
            }
        });
    }
}
