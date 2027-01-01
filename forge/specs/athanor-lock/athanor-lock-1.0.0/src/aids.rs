//! The keys of `doc_accessibility.md` AX2 that the lock's accessibility menu reads and writes
//! (doc_lock_and_prompts.md, LP6; AX13, AX14): the screen reader, whose key `athanor-a11y watch`
//! acts on, large text, high contrast and the magnifier. A key the system's schemas lack hides
//! its row. With them the lock reads the colour scheme, which it never writes: one reading gives
//! the menu's rows and the variant the lock is drawn in (LP14), at its request and again when the
//! menu opens, so the two always agree.
//!
//! The keys are read by `athanor_style::reader`, on the home's own disk and within a deadline
//! (LP14). One the system locks has the system's value; another that cannot be
//! read has the last value read or written in this run, or else the system's, or else its
//! schema's default, and is still written. Writes go to dconf's service over the session bus, on
//! a thread of their own and never waited for on the lock's loop; the lock writes no file (LP15).

use std::cell::{Cell, RefCell};
use std::io;
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use athanor_style::dconf::{self, Key, Value};
use athanor_style::home::Home;
use athanor_style::reader::Reader;
use athanor_style::variant::Variant;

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

/// The schema and the key of each of [`AIDS`], in its order, then those of the colour scheme.
pub const KEYS: [(&str, &str); 5] = [
    (
        "org.gnome.desktop.a11y.applications",
        "screen-reader-enabled",
    ),
    ("org.gnome.desktop.interface", "text-scaling-factor"),
    ("org.gnome.desktop.a11y.interface", "high-contrast"),
    (
        "org.gnome.desktop.a11y.applications",
        "screen-magnifier-enabled",
    ),
    ("org.gnome.desktop.interface", "color-scheme"),
];

/// The text scale large text writes, as GNOME's Settings writes it.
pub const LARGE: f64 = 1.25;

/// Whether `value` is of the type of the key of `aid`, or of the colour scheme's for `None`.
fn takes(aid: Option<Aid>, value: &Value) -> bool {
    match aid {
        None => matches!(value, Value::Text(_)),
        Some(Aid::LargeText) => matches!(value, Value::Number(_)),
        Some(Aid::ScreenReader | Aid::HighContrast | Aid::Magnifier) => {
            matches!(value, Value::Flag(_))
        }
    }
}

/// One of [`KEYS`].
struct Row {
    /// The row of the menu it has; `None` for the colour scheme, which has none.
    aid: Option<Aid>,
    /// The key as last read or written; `None` before a read, and for one the system's schemas
    /// lack.
    key: Option<Key>,
    /// Whether `key` has a value read or written in this run, not the system's in the place of
    /// one not read.
    known: bool,
    /// Whether the journal was told that the schemas lack the key.
    told: bool,
}

/// A write of an aid's key: the database, the key's path and its value, `None` to reset it.
struct Write {
    aid: Aid,
    database: String,
    path: String,
    value: Option<Value>,
}

/// What the thread that writes is asked and has done, one entry per aid at most in each.
#[derive(Default)]
struct Writes {
    /// The last write asked for each aid and not begun, the oldest first.
    waiting: Vec<Write>,
    /// The write begun and not ended.
    current: Option<(Aid, Option<Value>)>,
    /// The writes made since the loop last looked.
    made: Vec<(Aid, Option<Value>)>,
}

/// The thread that writes, one write after the other.
struct Writer {
    writes: Arc<Mutex<Writes>>,
    /// Wakes the thread: one message says that something waits, however much does.
    wake: SyncSender<()>,
}

/// `writes`, which nothing holds across a write.
fn locked(writes: &Mutex<Writes>) -> MutexGuard<'_, Writes> {
    writes.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Writer {
    fn new(
        mut write: impl FnMut(&str, &str, Option<&Value>) -> io::Result<()> + Send + 'static,
    ) -> Writer {
        let writes = Arc::new(Mutex::new(Writes::default()));
        let (wake, woken) = sync_channel(1);
        let shared = Arc::clone(&writes);
        let next = move || {
            let mut writes = locked(&shared);
            if writes.waiting.is_empty() {
                return None;
            }
            let next = writes.waiting.remove(0);
            writes.current = Some((next.aid, next.value.clone()));
            Some(next)
        };
        let shared = Arc::clone(&writes);
        let thread = std::thread::Builder::new().name("aids".into());
        let started = thread.spawn(move || {
            for () in woken {
                while let Some(asked) = next() {
                    let done = write(&asked.database, &asked.path, asked.value.as_ref());
                    if let Err(error) = &done {
                        eprintln!("<4>athanor-lock: cannot write {}: {error}", asked.path);
                    }
                    let mut writes = locked(&shared);
                    writes.current = None;
                    if done.is_ok() {
                        writes.made.retain(|(aid, _)| *aid != asked.aid);
                        writes.made.push((asked.aid, asked.value));
                    }
                }
            }
        });
        if let Err(error) = started {
            eprintln!("<4>athanor-lock: no thread to write the menu's keys: {error}");
        }
        Writer { writes, wake }
    }

    /// Asks for `write`, in the place of one of the same aid that has not begun.
    fn ask(&self, write: Write) -> Result<(), String> {
        let mut writes = locked(&self.writes);
        if let Err(TrySendError::Disconnected(())) = self.wake.try_send(()) {
            return Err("no thread writes the keys".to_owned());
        }
        writes.waiting.retain(|waiting| waiting.aid != write.aid);
        writes.waiting.push(write);
        Ok(())
    }

    /// What the last write of `aid` not ended writes; `None` without one.
    fn pending(&self, aid: Aid) -> Option<Option<Value>> {
        let writes = locked(&self.writes);
        let waiting = writes.waiting.iter().find(|write| write.aid == aid);
        let current = writes.current.as_ref().filter(|(of, _)| *of == aid);
        waiting
            .map(|write| write.value.clone())
            .or_else(|| current.map(|(_, value)| value.clone()))
    }
}

/// The keys the system has.
pub struct Aids {
    rows: RefCell<Vec<Row>>,
    /// `None` for [`Aids::none`].
    store: Option<(Reader, Writer)>,
    /// The text scale before the lock last wrote it and the scale the lock wrote, each `None`
    /// for a key at its default; `None` until the lock writes the key, and again from the next
    /// lock once the lock has reset it.
    scale: Cell<Option<(Option<f64>, Option<f64>)>>,
}

impl Aids {
    /// No key: a menu with no row.
    pub fn none() -> Aids {
        Aids {
            rows: RefCell::default(),
            store: None,
            scale: Cell::new(None),
        }
    }

    /// The keys of the system's schemas, in the system's databases and the user's in `home`.
    /// Nothing is read before the first lock.
    pub fn system(home: Arc<Home>) -> Aids {
        Aids::with(Reader::new(home, &KEYS), |database, path, value| {
            dconf::write_to(database, &[(path, value)])
        })
    }

    /// The keys `reader` reads, those of [`KEYS`] in its order, written with `write`: a key's
    /// database, its path and its value, `None` to reset it.
    pub fn with(
        reader: Reader,
        write: impl FnMut(&str, &str, Option<&Value>) -> io::Result<()> + Send + 'static,
    ) -> Aids {
        let aids = AIDS.into_iter().map(Some).chain([None]);
        let rows = aids.map(|aid| Row {
            aid,
            key: None,
            known: false,
            told: false,
        });
        Aids {
            rows: RefCell::new(rows.collect()),
            store: Some((reader, Writer::new(write))),
            ..Aids::none()
        }
    }

    /// A lock starts: the keys are read again, and a scale kept from a key the lock reset is
    /// forgotten, since a reset by Settings after the unlock leaves the key as the lock left it
    /// (maintainer decision, 2026-12-11). A scale kept from a key the lock wrote stays.
    pub fn new_lock(&self) {
        self.refresh();
        if let Some((_, None)) = self.scale.get() {
            self.scale.set(None);
        }
    }

    /// Reads the keys again, waiting no longer than the reader's deadline. A write not made yet
    /// counts as made; one that failed no longer does.
    pub fn refresh(&self) {
        let Some((reader, writer)) = &self.store else {
            return;
        };
        let mut rows = self.rows.borrow_mut();
        // Before the read, which then finds what was written.
        let made = std::mem::take(&mut locked(&writer.writes).made);
        for (aid, value) in made {
            if let Some(row) = rows.iter_mut().find(|row| row.aid == Some(aid)) {
                if let Some(key) = &mut row.key {
                    key.set(value);
                    row.known = true;
                }
            }
        }
        let now = reader.read();
        for ((row, found), (schema, name)) in rows.iter_mut().zip(now.keys).zip(KEYS) {
            let Some(mut found) = found.filter(|key| takes(row.aid, &key.value)) else {
                if !std::mem::replace(&mut row.told, true) {
                    eprintln!("<4>athanor-lock: {schema} has no {name}; it is left out");
                }
                row.key = None;
                continue;
            };
            // The value not read is the last one known, or else the system's, which was found.
            if now.complete || found.locked {
                row.known = true;
            } else if let Some(last) = row.key.take().filter(|_| row.known) {
                (found.value, found.user) = (last.value, last.user);
            }
            row.key = Some(found);
        }
    }

    /// The variant the keys give at the last [`Aids::refresh`] or write; one the system's schemas
    /// lack keeps its half of `last`, the variant last drawn.
    pub fn variant(&self, last: Variant) -> Variant {
        let rows = self.rows.borrow();
        let scheme = rows.iter().find(|row| row.aid.is_none());
        let dark = match scheme.and_then(|row| Some(&row.key.as_ref()?.value)) {
            Some(Value::Text(scheme)) => scheme == "prefer-dark",
            _ => last.is_dark(),
        };
        let contrast = self.get(Aid::HighContrast);
        let base = if dark { Variant::Dark } else { Variant::Light };
        base.with_high_contrast(contrast.unwrap_or(last.is_high_contrast()))
    }

    /// The rows shown, each with its state at the last [`Aids::refresh`] or write.
    pub fn rows(&self) -> Vec<(Aid, bool)> {
        AIDS.into_iter()
            .filter_map(|aid| Some((aid, self.get(aid)?)))
            .collect()
    }

    /// Whether `aid` is on; `None` without its key.
    pub fn get(&self, aid: Aid) -> Option<bool> {
        self.key(aid).map(|key| match key.value {
            Value::Number(scale) => scale > 1.0,
            Value::Flag(on) => on,
            _ => false,
        })
    }

    /// Writes `aid` on or off: the write is queued, and never waited for. Large text gives back
    /// the scale the key had before the lock wrote it when that scale is on the side asked for,
    /// so a custom 1.5 turned off and on again is 1.5, and a 0.9 turned on and off again is 0.9;
    /// otherwise it writes [`LARGE`] for on and resets the key for off. That scale is kept while
    /// the key holds what the lock last wrote: once another program, such as Settings after the
    /// unlock, has written it, the key's value then is the scale to give back. When the lock
    /// reset the key, the scale is kept only until the next lock starts ([`Aids::new_lock`]).
    /// The process keeps it: a restart of the lock forgets it. A scale not read yet is read
    /// again first, and while it is still not known, off is refused: it would reset a scale of
    /// the user's that nothing gives back.
    pub fn set(&self, aid: Aid, active: bool) -> Result<(), String> {
        if aid == Aid::LargeText && !self.knows(aid) {
            self.refresh();
            if !active && !self.knows(aid) {
                return Err("the user's scale is not read".to_owned());
            }
        }
        let (Some(key), Some((_, writer))) = (self.key(aid), &self.store) else {
            return Err("no such key".to_owned());
        };
        let Some(database) = key.database else {
            return Err(format!("{} is locked", key.path));
        };
        let mut kept = self.scale.get();
        let value = match aid {
            Aid::LargeText => {
                let now = match key.user {
                    Some(Value::Number(scale)) => Some(scale),
                    _ => None,
                };
                // The scale kept, while the key holds what the lock last wrote, or else its own.
                let before = match kept {
                    Some((before, wrote)) if wrote == now => before,
                    _ => now,
                };
                let scale = match before.filter(|scale| (*scale > 1.0) == active) {
                    Some(scale) => Some(scale),
                    None if active => Some(LARGE),
                    None => None,
                };
                kept = Some((before, scale));
                scale.map(Value::Number)
            }
            Aid::ScreenReader | Aid::HighContrast | Aid::Magnifier => Some(Value::Flag(active)),
        };
        writer.ask(Write {
            aid,
            database,
            path: key.path,
            value,
        })?;
        self.scale.set(kept);
        Ok(())
    }

    /// What the last write of `aid` writes that the last [`Aids::refresh`] did not take yet.
    fn written(&self, aid: Aid) -> Option<Option<Value>> {
        let (_, writer) = self.store.as_ref()?;
        writer.pending(aid).or_else(|| {
            let writes = locked(&writer.writes);
            let made = writes.made.iter().find(|(of, _)| *of == aid);
            made.map(|(_, value)| value.clone())
        })
    }

    /// Whether the value of `aid`'s key was read or written in this run.
    fn knows(&self, aid: Aid) -> bool {
        let known = |row: &Row| row.aid == Some(aid) && row.known;
        self.rows.borrow().iter().any(known) || self.written(aid).is_some()
    }

    /// The key of `aid` with the writes not made yet, which change nothing of a locked one;
    /// `None` without it.
    fn key(&self, aid: Aid) -> Option<Key> {
        let rows = self.rows.borrow();
        let row = rows.iter().find(|row| row.aid == Some(aid))?;
        let mut key = row.key.clone()?;
        if let Some(value) = self.written(aid).filter(|_| !key.locked) {
            key.set(value);
        }
        Some(key)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::time::{Duration, Instant};

    use athanor_style::reader::Keys;

    use super::*;

    /// How long a test's reader waits: what answers does it at once, and what does not makes a
    /// test wait this long once.
    const WAIT: Duration = Duration::from_secs(2);

    /// What a test's keys do, instead of files and dconf's service.
    pub(crate) struct Fake {
        /// The keys as the databases hold them, in the order of [`KEYS`].
        pub(crate) keys: Vec<Option<Key>>,
        /// The reads asked for.
        pub(crate) reads: u32,
        /// Whether the user's database is read.
        pub(crate) complete: bool,
        /// A read does not end while this holds.
        pub(crate) late: bool,
        /// Whether a write is made.
        pub(crate) writes: bool,
        /// A write does not end while this holds.
        pub(crate) stalled: bool,
        /// The values written, in their order.
        pub(crate) written: Vec<Option<Value>>,
    }

    impl Fake {
        /// The keys of a read, with what is the user's or without it.
        fn read(&self, user: bool) -> Keys {
            let mut keys = self.keys.clone();
            for key in keys.iter_mut().flatten().filter(|_| !user) {
                if !key.locked {
                    key.set(None);
                }
            }
            Keys {
                complete: user,
                keys,
            }
        }
    }

    /// The key of `aid`, or the colour scheme's, `key` of `schema`, at its default.
    fn unset(aid: Option<Aid>, (schema, key): (&str, &str)) -> Key {
        let default = match aid {
            None => Value::Text("default".to_owned()),
            Some(Aid::LargeText) => Value::Number(1.0),
            Some(Aid::ScreenReader | Aid::HighContrast | Aid::Magnifier) => Value::Flag(false),
        };
        Key {
            path: format!("/{}/{key}", schema.replace('.', "/")),
            value: default.clone(),
            user: None,
            unset: default,
            locked: false,
            database: Some("user".to_owned()),
        }
    }

    /// The keys of a test.
    #[derive(Clone)]
    pub(crate) struct Source(Arc<Mutex<Fake>>);

    impl Source {
        /// The keys of `with` and the colour scheme alone, each at its default.
        pub(crate) fn new(with: &[Aid]) -> Source {
            let aids = AIDS.into_iter().map(Some).chain([None]);
            let has = |aid: Option<Aid>| aid.is_none_or(|aid| with.contains(&aid));
            Source(Arc::new(Mutex::new(Fake {
                keys: aids
                    .zip(KEYS)
                    .map(|(aid, names)| has(aid).then(|| unset(aid, names)))
                    .collect(),
                reads: 0,
                complete: true,
                late: false,
                writes: true,
                stalled: false,
                written: Vec::new(),
            })))
        }

        pub(crate) fn change<T>(&self, change: impl FnOnce(&mut Fake) -> T) -> T {
            change(&mut self.0.lock().expect("the fake"))
        }

        /// Waits on a thread of the menu's until `held` holds no more.
        fn while_held(&self, held: impl Fn(&Fake) -> bool) {
            while self.change(|fake| held(fake)) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Locks the key of `aid` at `value`, as a database of the system does.
        pub(crate) fn lock(&self, aid: Aid, value: Value) {
            self.edit(aid, |key| {
                key.set(None);
                (key.value, key.unset) = (value.clone(), value);
                (key.locked, key.database) = (true, None);
            });
        }

        /// Changes the key of `aid` as another program, or the system, would.
        pub(crate) fn edit<T>(&self, aid: Aid, change: impl FnOnce(&mut Key) -> T) -> T {
            let at = AIDS.iter().position(|each| *each == aid).expect("an aid");
            self.change(|fake| change(fake.keys[at].as_mut().expect("the key")))
        }

        /// Sets the user's colour scheme and high contrast to those of `variant`.
        pub(crate) fn hold(&self, variant: Variant) {
            self.edit(Aid::HighContrast, |key| {
                key.set(Some(Value::Flag(variant.is_high_contrast())));
            });
            let scheme = if variant.is_dark() {
                "prefer-dark"
            } else {
                "default"
            };
            self.change(|fake| {
                let key = fake.keys[AIDS.len()].as_mut().expect("the colour scheme");
                key.set(Some(Value::Text(scheme.to_owned())));
            });
        }

        /// The value the key of `aid` has, and the user's own.
        pub(crate) fn value(&self, aid: Aid) -> (Value, Option<Value>) {
            self.edit(aid, |key| (key.value.clone(), key.user.clone()))
        }

        /// A menu on these keys.
        pub(crate) fn aids(&self) -> Aids {
            let (read, system, written) = (self.clone(), self.clone(), self.clone());
            let whole = move || {
                read.change(|fake| fake.reads += 1);
                read.while_held(|fake| fake.late);
                read.change(|fake| fake.read(fake.complete))
            };
            let system = move || system.change(|fake| fake.read(false));
            let reader = Reader::with(whole, system, WAIT);
            Aids::with(reader, move |database, path, value| {
                assert_eq!(database, "user");
                written.while_held(|fake| fake.stalled);
                written.change(|fake| {
                    fake.written.push(value.cloned());
                    if !fake.writes {
                        return Err(io::Error::other("refused"));
                    }
                    let key = fake.keys.iter_mut().flatten().find(|key| key.path == path);
                    key.expect("a key of the menu").set(value.cloned());
                    Ok(())
                })
            })
        }
    }

    impl Aids {
        /// Waits, with a deadline, for every write to be made or refused, then reads again.
        pub(crate) fn settle(&self) {
            let (_, writer) = self.store.as_ref().expect("keys");
            let limit = Instant::now() + Duration::from_secs(30);
            while AIDS.iter().any(|aid| writer.pending(*aid).is_some()) {
                assert!(Instant::now() < limit, "the writes are made");
                std::thread::sleep(Duration::from_millis(5));
            }
            self.refresh();
        }
    }

    /// The scale the large-text key holds, and whether it is set.
    pub(crate) fn scale(source: &Source) -> (f64, bool) {
        match source.value(Aid::LargeText) {
            (Value::Number(scale), user) => (scale, user.is_some()),
            other => panic!("not a scale: {other:?}"),
        }
    }

    /// Writes the large-text key as Settings does, `None` to reset it.
    pub(crate) fn settings(source: &Source, scale: Option<f64>) {
        source.edit(Aid::LargeText, |key| key.set(scale.map(Value::Number)));
    }

    /// The screen reader's row is the first, and writes AX2's key, which `athanor-a11y watch`
    /// acts on.
    #[test]
    fn the_screen_reader_row_writes_its_key() {
        let source = Source::new(&AIDS);
        let aids = source.aids();
        aids.new_lock();
        assert_eq!(aids.rows().first(), Some(&(Aid::ScreenReader, false)));
        aids.set(Aid::ScreenReader, true).expect("queued");
        assert_eq!(aids.get(Aid::ScreenReader), Some(true), "at once");
        aids.settle();
        assert_eq!(aids.get(Aid::ScreenReader), Some(true));
        let on = Value::Flag(true);
        assert_eq!(source.value(Aid::ScreenReader), (on.clone(), Some(on)));
        assert_eq!(
            source.edit(Aid::ScreenReader, |key| key.path.clone()),
            "/org/gnome/desktop/a11y/applications/screen-reader-enabled"
        );
    }

    #[test]
    fn a_missing_key_hides_its_row_and_no_schema_hides_them_all() {
        let aids = Source::new(&[Aid::Magnifier]).aids();
        aids.new_lock();
        assert_eq!(aids.rows(), [(Aid::Magnifier, false)]);
        assert!(aids.set(Aid::LargeText, true).is_err());
        let aids = Source::new(&[]).aids();
        aids.new_lock();
        assert!(aids.rows().is_empty());
        assert!(Aids::none().rows().is_empty());
    }

    /// LP6: a write that fails leaves the key's own value, and a key the system locks takes none.
    #[test]
    fn a_write_that_fails_or_is_refused_leaves_the_keys_value() {
        let source = Source::new(&AIDS);
        source.lock(Aid::HighContrast, Value::Flag(true));
        // Held, so that the write cannot fail before the value it asks for is read.
        source.change(|fake| (fake.writes, fake.stalled) = (false, true));
        let aids = source.aids();
        aids.new_lock();
        assert!(aids.set(Aid::HighContrast, false).is_err(), "locked");
        assert_eq!(aids.get(Aid::HighContrast), Some(true));
        aids.set(Aid::Magnifier, true).expect("queued");
        assert_eq!(aids.get(Aid::Magnifier), Some(true), "until it fails");
        source.change(|fake| fake.stalled = false);
        aids.settle();
        assert_eq!(aids.get(Aid::Magnifier), Some(false), "the key's value");
    }

    /// LP6, LP14: before any read has succeeded, a key that cannot be read, or not in time, has
    /// the value the system sets, though it does not lock it, in the menu and in the variant.
    #[test]
    fn a_key_never_read_has_the_systems_value() {
        for late in [false, true] {
            let source = Source::new(&AIDS);
            source.hold(Variant::Light);
            source.change(|fake| {
                (fake.complete, fake.late) = (false, late);
                fake.keys[2].as_mut().expect("high contrast").unset = Value::Flag(true);
                fake.keys[4].as_mut().expect("the scheme").unset =
                    Value::Text("prefer-dark".to_owned());
            });
            let aids = source.aids();
            aids.new_lock();
            assert_eq!(aids.get(Aid::HighContrast), Some(true), "late: {late}");
            assert_eq!(aids.variant(Variant::Light), Variant::DarkHc, "{late}");
            // Read at last: the user's own.
            source.change(|fake| (fake.complete, fake.late) = (true, false));
            let limit = Instant::now() + Duration::from_secs(30);
            while aids.variant(Variant::Light) != Variant::Light {
                assert!(Instant::now() < limit, "read again, late: {late}");
                aids.refresh();
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(aids.get(Aid::HighContrast), Some(false), "late: {late}");
        }
    }

    /// LP6: a key that cannot be read, or not in time, has the last value read or written in this
    /// run, or else the system's; its row stays, and it is written all the same.
    #[test]
    fn a_key_that_cannot_be_read_has_the_last_value_and_is_still_written() {
        let on = |aids: &Aids| {
            let rows = aids.rows();
            assert_eq!(rows.len(), AIDS.len(), "every row stays");
            let on = rows.into_iter().filter(|(_, on)| *on);
            on.map(|(aid, _)| aid).collect::<Vec<_>>()
        };
        for late in [false, true] {
            let source = Source::new(&AIDS);
            let fails = |fails: bool| {
                source.change(|fake| (fake.complete, fake.late) = (!fails, fails && late));
            };
            fails(true);
            let aids = source.aids();
            aids.new_lock();
            assert_eq!(on(&aids), [], "the defaults, late: {late}");
            aids.set(Aid::Magnifier, true).expect("queued");
            aids.settle();
            assert_eq!(on(&aids), [Aid::Magnifier], "written, late: {late}");
            assert_eq!(source.value(Aid::Magnifier).0, Value::Flag(true));
            // Read again: what the databases hold.
            fails(false);
            let contrast = |on: Option<bool>| {
                source.edit(Aid::HighContrast, |key| key.set(on.map(Value::Flag)));
            };
            contrast(Some(true));
            let limit = Instant::now() + Duration::from_secs(30);
            while on(&aids) != [Aid::HighContrast, Aid::Magnifier] {
                assert!(Instant::now() < limit, "read again, late: {late}");
                aids.refresh();
                std::thread::sleep(Duration::from_millis(5));
            }
            // No longer read: the last values, whatever the key holds by then.
            fails(true);
            contrast(None);
            aids.new_lock();
            assert_eq!(on(&aids), [Aid::HighContrast, Aid::Magnifier]);
            fails(false);
        }
    }

    /// LP6, LP14: a key the system locks has the system's value and is not written, though
    /// nothing of the user's is read, and also when it is locked after the lock knew another.
    #[test]
    fn a_locked_key_not_read_yet_has_the_systems_value_and_is_not_written() {
        for late in [false, true] {
            let source = Source::new(&AIDS);
            source.lock(Aid::HighContrast, Value::Flag(true));
            source.change(|fake| (fake.complete, fake.late) = (false, late));
            let aids = source.aids();
            aids.new_lock();
            assert_eq!(aids.get(Aid::HighContrast), Some(true), "late: {late}");
            assert!(aids.set(Aid::HighContrast, false).is_err(), "late: {late}");
            aids.set(Aid::Magnifier, true).expect("queued");
            aids.settle();
            assert_eq!(aids.get(Aid::Magnifier), Some(true), "late: {late}");
            let written = source.change(|fake| std::mem::take(&mut fake.written));
            assert_eq!(written, [Some(Value::Flag(true))], "late: {late}");
            // Locked off since: neither the value the lock knew nor a write not ended is the
            // key's.
            source.change(|fake| fake.stalled = true);
            aids.set(Aid::Magnifier, true).expect("queued");
            source.lock(Aid::Magnifier, Value::Flag(false));
            aids.refresh();
            assert_eq!(aids.get(Aid::Magnifier), Some(false), "late: {late}");
            source.change(|fake| (fake.stalled, fake.late) = (false, false));
        }
    }

    /// A scale never read is not reset, so a custom 1.5 the lock could not read is still there;
    /// one read when the switch is turned is the one given back.
    #[test]
    fn a_scale_never_read_is_not_reset() {
        let source = Source::new(&AIDS);
        source.edit(Aid::LargeText, |key| key.unset = Value::Number(LARGE));
        settings(&source, Some(1.5));
        source.change(|fake| fake.complete = false);
        let aids = source.aids();
        aids.new_lock();
        assert!(aids.set(Aid::LargeText, false).is_err(), "not read");
        aids.settle();
        assert_eq!(scale(&source), (1.5, true), "as the user left it");
        source.edit(Aid::LargeText, |key| key.unset = Value::Number(1.0));
        source.change(|fake| fake.complete = true);
        for (on, now) in [(false, (1.0, false)), (true, (1.5, true))] {
            aids.set(Aid::LargeText, on).expect("queued");
            aids.settle();
            assert_eq!(scale(&source), now, "read when turned {on}");
        }
    }

    /// However many writes are asked while one does not end, one per key waits: the last.
    #[test]
    fn only_the_last_write_of_a_key_waits() {
        let source = Source::new(&AIDS);
        source.change(|fake| fake.stalled = true);
        let aids = source.aids();
        aids.new_lock();
        for _ in 0..500 {
            for on in [true, false] {
                aids.set(Aid::Magnifier, on).expect("queued");
                aids.set(Aid::ScreenReader, !on).expect("queued");
                assert_eq!(aids.get(Aid::Magnifier), Some(on), "at once");
            }
        }
        source.change(|fake| fake.stalled = false);
        aids.settle();
        assert_eq!(aids.get(Aid::Magnifier), Some(false));
        assert_eq!(aids.get(Aid::ScreenReader), Some(true));
        // The one begun, and the last of each key.
        let written = source.change(|fake| fake.written.len());
        assert!((2..=3).contains(&written), "{written} writes");
    }

    #[test]
    fn large_text_is_on_above_one_and_off_goes_back_to_the_default() {
        let source = Source::new(&AIDS);
        let aids = source.aids();
        aids.new_lock();
        aids.set(Aid::LargeText, true).expect("queued");
        aids.settle();
        assert_eq!(aids.get(Aid::LargeText), Some(true));
        assert_eq!(scale(&source), (LARGE, true));
        aids.set(Aid::LargeText, false).expect("queued");
        aids.settle();
        assert_eq!(aids.get(Aid::LargeText), Some(false));
        assert_eq!(scale(&source), (1.0, false), "back to the default, unset");
    }

    /// Maintainer decision, 2026-12-11: large text gives back the user's own scale, a custom 1.5
    /// turned off and on again, or a 0.9 turned on and off again.
    #[test]
    fn large_text_gives_back_the_scale_the_user_had() {
        for (custom, first) in [(1.5, false), (0.9, true)] {
            let source = Source::new(&AIDS);
            settings(&source, Some(custom));
            let aids = source.aids();
            aids.new_lock();
            aids.set(Aid::LargeText, first).expect("queued");
            assert_eq!(aids.get(Aid::LargeText), Some(first), "{custom}");
            aids.set(Aid::LargeText, !first).expect("queued");
            aids.settle();
            assert_eq!(scale(&source), (custom, true), "{custom} given back");
        }
    }

    /// A scale written after the lock's own write, as by Settings after the unlock, is the one
    /// given back from then on, never the scale kept from the lock before: a 1.5 turned off at
    /// one lock, then set to 2.0 in Settings, stays 2.0 when large text is turned on at the next.
    #[test]
    fn a_scale_written_since_the_lock_wrote_is_the_one_given_back() {
        let source = Source::new(&AIDS);
        settings(&source, Some(1.5));
        let aids = source.aids();
        let set = |on| {
            aids.set(Aid::LargeText, on).expect("queued");
            aids.settle();
            scale(&source)
        };
        aids.new_lock();
        assert_eq!(set(false), (1.0, false), "off at the first lock");
        settings(&source, Some(2.0));
        aids.new_lock();
        assert_eq!(set(true), (2.0, true), "the new scale, not 1.5");
        assert_eq!(set(false), (1.0, false), "off");
        assert_eq!(set(true), (2.0, true), "2.0 given back");
    }

    /// Maintainer decision, 2026-12-11: a scale the lock reset is given back within that lock
    /// only, so 1.5 turned off at one lock and on at a later one is [`LARGE`].
    #[test]
    fn a_scale_the_lock_reset_is_forgotten_at_the_next_lock() {
        let source = Source::new(&AIDS);
        settings(&source, Some(1.5));
        let aids = source.aids();
        aids.new_lock();
        aids.set(Aid::LargeText, false).expect("queued");
        aids.settle();
        assert_eq!(scale(&source), (1.0, false), "off at the first lock");
        aids.new_lock();
        aids.set(Aid::LargeText, true).expect("queued");
        aids.settle();
        assert_eq!(scale(&source), (LARGE, true), "on at the next lock");
    }
}
