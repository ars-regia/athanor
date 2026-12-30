//! The favourites a program shows and changes (doc_bar.md, BR7): loaded at start and
//! imported once when the file is absent, read again when its directory changes, and
//! changed only under the file's lock (`athanor_layout::favorites::update`), so the bar
//! and the dock writing at once lose neither change.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use athanor_layout::favorites::{self, FavoritesError};
use gio_unix::DesktopAppInfo;

#[derive(PartialEq)]
enum State {
    Loaded(Vec<String>),
    /// A rejected file, a crash-loop give-up, or no configuration directory: nothing is
    /// pinned, unpinned or moved, and the file is never replaced.
    Unavailable,
}

/// What the person has to be told about the favourites file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The file cannot be read, or is rejected: nothing is pinned from it or written to it.
    Read,
    /// A change could not be saved: the file stays as it was. The store keeps what it held, or,
    /// at start, holds the replacement or the import.
    Write,
}

pub struct Store {
    file: Option<PathBuf>,
    state: RefCell<State>,
    /// The favourites imported at start while they are not saved: they stand for the file until
    /// there is one, and the first change saves them with it.
    imported: RefCell<Option<Vec<String>>>,
    failure: Cell<Option<Failure>>,
}

impl Store {
    /// `file` is `None` after a crash-loop give-up (SH8) or with no configuration
    /// directory. An import that cannot be saved is logged by `load_or_import`, held all the
    /// same, and told (`Failure::Write`).
    pub fn load(file: Option<PathBuf>) -> Store {
        Store::load_with(
            file,
            athanor_sulphur_client::favorites::cosmic_favorites,
            Path::new(favorites::VENDOR_FILE),
            |id| DesktopAppInfo::new(id).is_some(),
        )
    }

    /// `installed` tells whether a desktop id has an entry; a favourite the image no longer
    /// ships is replaced by its successor and saved (`favorites::with_successors`). A
    /// replacement that cannot be saved is held all the same, and told (`Failure::Write`).
    fn load_with(
        file: Option<PathBuf>,
        cosmic: impl FnOnce() -> Option<Vec<String>>,
        vendor: &Path,
        installed: impl Fn(&str) -> bool,
    ) -> Store {
        let mut failure = None;
        let state = match &file {
            None => State::Unavailable,
            Some(path) => match favorites::load_or_import(path, cosmic, vendor) {
                Ok(ids) => State::Loaded(match favorites::with_successors(&ids, &installed) {
                    None => ids,
                    Some(replaced) => favorites::update(path, |current| {
                        // With no file, `ids` is an import that was not saved.
                        let current = if path.exists() { current } else { &ids };
                        Ok(favorites::with_successors(current, &installed)
                            .unwrap_or_else(|| current.to_vec()))
                    })
                    .unwrap_or_else(|err| {
                        tracing::warn!(error = %err, "the replaced favourites were not saved; the replacement runs again at the next start");
                        failure = Some(Failure::Write);
                        replaced
                    }),
                }),
                Err(err) => {
                    tracing::error!(error = %err, file = %path.display(), "the favourites are unavailable; the file is left as it is");
                    failure = Some(Failure::Read);
                    State::Unavailable
                }
            },
        };
        // Every save leaves the file in place: favourites without one are an unsaved import.
        let imported = match &state {
            State::Loaded(ids) if file.as_deref().is_some_and(|path| !path.exists()) => {
                failure = Some(Failure::Write);
                Some(ids.clone())
            }
            _ => None,
        };
        Store {
            file,
            state: RefCell::new(state),
            imported: RefCell::new(imported),
            failure: Cell::new(failure),
        }
    }

    /// The failure not yet told, once.
    pub fn take_failure(&self) -> Option<Failure> {
        self.failure.take()
    }

    /// The favourites now; `None` while they are unavailable.
    pub fn ids(&self) -> Option<Vec<String>> {
        match &*self.state.borrow() {
            State::Loaded(ids) => Some(ids.clone()),
            State::Unavailable => None,
        }
    }

    /// Reads the file again, and tells whether what the store holds changed. A file removed
    /// since start is a deliberate user act, not an error: nothing is pinned, and the next
    /// start imports again. An import that was never saved had no file to remove, and is kept.
    pub fn reload(&self) -> bool {
        let Some(file) = &self.file else { return false };
        let now = match favorites::read(file) {
            Ok(Some(ids)) => {
                self.imported.take();
                State::Loaded(ids)
            }
            Ok(None) => State::Loaded(self.imported.borrow().clone().unwrap_or_default()),
            Err(err) => {
                tracing::error!(error = %err, file = %file.display(), "the favourites are unavailable; the file is left as it is");
                // Told as it starts, not at each event of a file still rejected.
                if *self.state.borrow() != State::Unavailable {
                    self.failure.set(Some(Failure::Read));
                }
                State::Unavailable
            }
        };
        self.state.replace(now) != *self.state.borrow()
    }

    /// Applies `change` to the file as it is on disk, or to an unsaved import while there is
    /// none, under its lock, and keeps the result. `false`, with nothing written, while the
    /// favourites are unavailable or when the change fails (logged).
    pub fn change(
        &self,
        change: impl FnOnce(&[String]) -> Result<Vec<String>, FavoritesError>,
    ) -> bool {
        if matches!(*self.state.borrow(), State::Unavailable) {
            return false;
        }
        let Some(file) = &self.file else { return false };
        let saved = favorites::update(file, |current| match &*self.imported.borrow() {
            Some(ids) if !file.exists() => change(ids),
            _ => change(current),
        });
        match saved {
            Ok(ids) => {
                self.imported.take();
                self.state.replace(State::Loaded(ids));
                true
            }
            Err(err) => {
                tracing::error!(error = %err, "the favourites were not changed");
                self.failure.set(Some(match favorites::read(file) {
                    Ok(_) => Failure::Write,
                    Err(_) => {
                        // As `reload` finds it: its next read does not tell this failure again.
                        self.state.replace(State::Unavailable);
                        Failure::Read
                    }
                }));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const A: &str = "org.example.A.desktop";
    const B: &str = "org.example.B.desktop";
    const C: &str = "org.example.C.desktop";
    const BROKEN: &str = "schema = 1\n[output";

    /// A fresh directory per call: tests run in parallel.
    fn scratch(name: &str) -> PathBuf {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-apps-{}-{}-{name}",
            std::process::id(),
            CALLS.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("scratch");
        dir.join("favorites.toml")
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| (*id).to_owned()).collect()
    }

    /// A store on `file` that imports nothing: every test writes the file first.
    fn store(file: &Path) -> Store {
        Store::load_with(
            Some(file.to_path_buf()),
            || None,
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |_| true,
        )
    }

    #[test]
    fn a_removed_default_is_replaced_by_its_successor_and_saved() {
        const FILES: &str = "com.system76.CosmicFiles.desktop";
        const NAUTILUS: &str = "org.gnome.Nautilus.desktop";
        let file = scratch("successor");
        favorites::save(&file, &ids(&[FILES, A])).expect("save");
        let store = Store::load_with(
            Some(file.clone()),
            || None,
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |id| id != FILES,
        );
        assert_eq!(store.ids(), Some(ids(&[NAUTILUS, A])));
        assert_eq!(
            favorites::read(&file).expect("read"),
            Some(ids(&[NAUTILUS, A]))
        );
    }

    /// The row shows the two as one entry (`model::entries`); only a change writes the file.
    #[test]
    fn two_spellings_of_an_id_stay_in_the_file_until_one_is_unpinned() {
        const UPPER: &str = "Org.Example.Files.desktop";
        const LOWER: &str = "org.example.files.desktop";
        let file = scratch("spellings");
        let text = format!("# mine\nschema = 1\nfavorites = [\"{UPPER}\", \"{A}\", \"{LOWER}\"]\n");
        fs::write(&file, &text).expect("write");
        let store = Store::load_with(
            Some(file.clone()),
            || None,
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |id| id == LOWER,
        );
        store.reload();
        assert_eq!(store.ids(), Some(ids(&[UPPER, A, LOWER])));
        assert_eq!(fs::read_to_string(&file).expect("read"), text);
        assert!(store.change(|list| Ok(favorites::moved(list, LOWER, A))));
        assert_eq!(store.ids(), Some(ids(&[A, UPPER, LOWER])));
        assert!(store.change(|list| Ok(favorites::unpinned(list, LOWER))));
        assert_eq!(store.ids(), Some(ids(&[A])));
    }

    #[test]
    fn a_replacement_that_cannot_be_saved_is_told_and_held_in_memory() {
        const FILES: &str = "com.system76.CosmicFiles.desktop";
        const NAUTILUS: &str = "org.gnome.Nautilus.desktop";
        let file = scratch("successor-unsaved");
        favorites::save(&file, &ids(&[FILES, A])).expect("save");
        fs::create_dir(file.with_file_name(".favorites.toml.lock")).expect("lock");
        let store = Store::load_with(
            Some(file.clone()),
            || None,
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |id| id != FILES,
        );
        assert_eq!(store.take_failure(), Some(Failure::Write));
        assert_eq!(store.ids(), Some(ids(&[NAUTILUS, A])));
        assert_eq!(
            favorites::read(&file).expect("read"),
            Some(ids(&[FILES, A]))
        );
    }

    #[test]
    fn an_import_that_cannot_be_saved_is_told_and_held_in_memory() {
        let file = scratch("import-unsaved");
        fs::create_dir(file.with_file_name(".favorites.toml.lock")).expect("lock");
        let store = Store::load_with(
            Some(file.clone()),
            || Some(ids(&[A])),
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |_| true,
        );
        assert_eq!(store.take_failure(), Some(Failure::Write));
        assert_eq!(store.ids(), Some(ids(&[A])));
        assert!(!file.exists());
    }

    /// A store whose import of A and B was not saved, and the directory in the way of every save.
    fn unsaved(file: &Path) -> (Store, PathBuf) {
        let lock = file.with_file_name(".favorites.toml.lock");
        fs::create_dir(&lock).expect("lock");
        let store = Store::load_with(
            Some(file.to_path_buf()),
            || Some(ids(&[A, B])),
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |_| true,
        );
        assert_eq!(store.take_failure(), Some(Failure::Write));
        (store, lock)
    }

    #[test]
    fn an_unsaved_import_outlives_a_reload_and_the_first_change_saves_all_of_it() {
        type Change = fn(&[String]) -> Result<Vec<String>, FavoritesError>;
        let changes: [(Change, &[&str]); 3] = [
            (|list| favorites::pinned(list, C), &[A, B, C]),
            (|list| Ok(favorites::unpinned(list, A)), &[B]),
            (|list| Ok(favorites::moved(list, B, A)), &[B, A]),
        ];
        for (change, expected) in changes {
            let file = scratch("import-kept");
            let (store, lock) = unsaved(&file);
            assert!(!store.reload(), "nothing changed");
            assert_eq!(store.ids(), Some(ids(&[A, B])));
            assert!(!store.change(change), "still not saved");
            assert_eq!(store.take_failure(), Some(Failure::Write));
            store.reload();
            assert_eq!(store.ids(), Some(ids(&[A, B])));

            fs::remove_dir(&lock).expect("unlock");
            assert!(store.change(change));
            assert_eq!(store.ids(), Some(ids(expected)));
            assert_eq!(favorites::read(&file).expect("read"), Some(ids(expected)));

            // Saved once: a file removed from here on is the person's act.
            fs::remove_file(&file).expect("remove");
            assert!(store.reload());
            assert_eq!(store.ids(), Some(Vec::new()));
            assert!(store.change(|list| favorites::pinned(list, C)));
            assert_eq!(favorites::read(&file).expect("read"), Some(ids(&[C])));
        }
    }

    #[test]
    fn a_file_that_another_program_writes_wins_over_an_unsaved_import() {
        // Read again before the change, and not.
        for reload in [true, false] {
            let file = scratch("import-other-writer");
            let (store, lock) = unsaved(&file);
            fs::remove_dir(&lock).expect("unlock");
            favorites::save(&file, &ids(&[C])).expect("other writer");
            if reload {
                assert!(store.reload());
                assert_eq!(store.ids(), Some(ids(&[C])));
                // The import is over, whatever becomes of the file.
                fs::remove_file(&file).expect("remove");
                store.reload();
                assert_eq!(store.ids(), Some(Vec::new()));
                favorites::save(&file, &ids(&[C])).expect("other writer");
            }
            assert!(store.change(|list| favorites::pinned(list, B)));
            assert_eq!(favorites::read(&file).expect("read"), Some(ids(&[C, B])));
        }
    }

    #[test]
    fn a_replacement_in_an_import_not_saved_at_first_keeps_the_import() {
        const FILES: &str = "com.system76.CosmicFiles.desktop";
        const NAUTILUS: &str = "org.gnome.Nautilus.desktop";
        let file = scratch("import-successor");
        let lock = file.with_file_name(".favorites.toml.lock");
        fs::create_dir(&lock).expect("lock");
        let store = Store::load_with(
            Some(file.clone()),
            || Some(ids(&[FILES, A])),
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            // Asked once the import was not saved: saves work from here on.
            |id| {
                let _ = fs::remove_dir(&lock);
                id != FILES
            },
        );
        assert_eq!(store.ids(), Some(ids(&[NAUTILUS, A])));
        assert_eq!(
            favorites::read(&file).expect("read"),
            Some(ids(&[NAUTILUS, A]))
        );
        assert_eq!(store.take_failure(), None);
    }

    #[test]
    fn the_file_is_loaded() {
        let file = scratch("loaded");
        favorites::save(&file, &ids(&[A, B])).expect("save");
        assert_eq!(store(&file).ids(), Some(ids(&[A, B])));
    }

    #[test]
    fn a_file_rejected_while_running_blocks_pinning_and_is_left_untouched() {
        let file = scratch("rejected");
        favorites::save(&file, &ids(&[A])).expect("save");
        let store = store(&file);
        fs::write(&file, BROKEN).expect("break");
        store.reload();
        assert_eq!(store.ids(), None);
        assert!(!store.change(|list| favorites::pinned(list, B)));
        assert!(!store.change(|list| Ok(favorites::moved(list, A, B))));
        assert_eq!(fs::read_to_string(&file).expect("read"), BROKEN);
        // Fixed by hand: the next change applies.
        favorites::save(&file, &ids(&[A])).expect("fix");
        store.reload();
        assert!(store.change(|list| favorites::pinned(list, B)));
        assert_eq!(favorites::read(&file).expect("read"), Some(ids(&[A, B])));
    }

    #[test]
    fn another_writers_change_is_kept_when_this_store_pins() {
        let file = scratch("two-writers");
        favorites::save(&file, &ids(&[A])).expect("save");
        let store = store(&file);
        // The bar, or another surface, pins B; this store has not reloaded yet.
        favorites::save(&file, &ids(&[A, B])).expect("other writer");
        assert!(store.change(|list| favorites::pinned(list, C)));
        assert_eq!(favorites::read(&file).expect("read"), Some(ids(&[A, B, C])));
        assert_eq!(store.ids(), Some(ids(&[A, B, C])));
    }

    #[test]
    fn a_reload_tells_whether_the_favourites_changed() {
        let file = scratch("reload-changed");
        favorites::save(&file, &ids(&[A])).expect("save");
        let store = store(&file);
        assert!(!store.reload());
        favorites::save(&file, &ids(&[A, B])).expect("other writer");
        assert!(store.reload());
        assert!(!store.reload());
        fs::write(&file, BROKEN).expect("break");
        assert!(store.reload());
    }

    #[test]
    fn without_a_file_the_favourites_are_unavailable() {
        let store = Store::load_with(
            None,
            || Some(vec![A.to_owned()]),
            Path::new("/nonexistent/athanor-apps-vendor.toml"),
            |_| true,
        );
        assert_eq!(store.ids(), None);
        assert!(!store.change(|list| favorites::pinned(list, A)));
        store.reload();
        assert_eq!(store.ids(), None);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_told_once() {
        let file = scratch("told-read");
        fs::write(&file, BROKEN).expect("break");
        let broken = store(&file);
        assert_eq!(broken.take_failure(), Some(Failure::Read), "at start");
        assert_eq!(broken.take_failure(), None);
        broken.reload();
        assert_eq!(broken.take_failure(), None, "still the same failure");

        favorites::save(&file, &ids(&[A])).expect("fix");
        let store = store(&file);
        fs::write(&file, BROKEN).expect("break");
        store.reload();
        assert_eq!(store.take_failure(), Some(Failure::Read), "while running");

        // Broken, and changed before the store has read it again.
        favorites::save(&file, &ids(&[A])).expect("fix");
        store.reload();
        fs::write(&file, BROKEN).expect("break");
        assert!(!store.change(|list| favorites::pinned(list, B)));
        assert_eq!(store.take_failure(), Some(Failure::Read), "at a change");
        store.reload();
        assert_eq!(store.take_failure(), None, "told at the change");
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_told_and_changes_nothing() {
        let file = scratch("told-write");
        favorites::save(&file, &ids(&[A])).expect("save");
        let store = store(&file);
        // A directory where the writers' lock file goes: no writer can save, root included.
        fs::create_dir(file.with_file_name(".favorites.toml.lock")).expect("lock");
        assert!(!store.change(|list| favorites::pinned(list, B)));
        assert_eq!(store.take_failure(), Some(Failure::Write));
        assert_eq!(store.ids(), Some(ids(&[A])));
        assert_eq!(favorites::read(&file).expect("read"), Some(ids(&[A])));
    }
}
