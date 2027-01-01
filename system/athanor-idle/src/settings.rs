//! The daemon's settings and the Power page it follows (doc_session_daemons.md, SD3, SD16), on
//! the GLib main loop. What the system holds is read there at once; the user's files are read,
//! and the keys written, on threads of GIO's, one at a time for each of the two. The times the
//! system sets hold until the first read ends. The user's files are read and watched only on the
//! disk the home is on (`athanor_style::home`).

use std::cell::{Cell, LazyCell};
use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::os::fd::AsFd;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use athanor_idle::follow::{self, Field, Follow};
use athanor_idle::Config;
use athanor_style::dconf::{self, Changes, Key, Store, Value};
use athanor_style::home::Home;
use athanor_style::reader::Keys;
use athanor_sulphur_client::idle as power_page;
use gio::prelude::*;
use nix::errno::Errno;
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use tokio::sync::{watch, Notify};

const SCHEMA: &str = "org.athanor.desktop.idle";
const INTERFACE: &str = "org.gnome.desktop.interface";

/// The keys the daemon reads: those of [`Field::ALL`] in its order, then the migration's mark and
/// the animations.
const KEYS: [(&str, &str); 5] = [
    (SCHEMA, "blank-after"),
    (SCHEMA, "suspend-after-battery"),
    (SCHEMA, "suspend-after-ac"),
    (SCHEMA, "migrated"),
    (INTERFACE, "enable-animations"),
];
/// Where `migrated` is in [`KEYS`].
const MIGRATED: usize = 3;

/// Where dconf keeps the system's databases.
const SYSTEM_DATABASES: &str = "/etc/dconf/db";

/// What the settings say to the sequence; by default, what holds until one is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Prefs {
    pub config: Config,
    pub reduced_motion: bool,
}

/// The preferences a read found (SD4). While a database that exists is not read, a key the system
/// locks has the system's value, and each other its part of `last`, the preferences of the last
/// whole read, or, before one, what the system holds. A time out of its key's range is the
/// system's, or else the one of [`Config::default`].
fn chosen(now: &Keys, last: Option<Prefs>) -> Prefs {
    let before = last.filter(|_| !now.complete);
    let last = before.unwrap_or_default();
    let [blank, battery, ac, _, animations] = now.keys.as_slice() else {
        return last;
    };
    let held = |key: &Option<Key>| {
        let key = key.clone();
        key.filter(|key| before.is_none() || key.locked)
    };
    let seconds = |field: Field, key: &Option<Key>, otherwise: u32| {
        let found = held(key).map(|key| [key.value, key.unset]);
        let mut times = found.into_iter().flatten().filter_map(|value| match value {
            Value::Whole(time) if time <= field.max() => Some(time),
            _ => None,
        });
        times.next().unwrap_or(otherwise)
    };
    Prefs {
        config: Config {
            blank_after: seconds(Field::BlankAfter, blank, last.config.blank_after),
            suspend_after_battery: seconds(
                Field::SuspendAfterBattery,
                battery,
                last.config.suspend_after_battery,
            ),
            suspend_after_ac: seconds(Field::SuspendAfterAc, ac, last.config.suspend_after_ac),
        },
        reduced_motion: held(animations)
            .map_or(last.reduced_motion, |key| key.value == Value::Flag(false)),
    }
}

/// Runs `work`, which opens files of the user's or waits for a service, on a thread of GIO's.
async fn away<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    match gio::spawn_blocking(work).await {
        Ok(done) => done,
        // It panicked, which has ended the process.
        Err(_) => std::future::pending().await,
    }
}

/// Writes a value to a database's key, by the key's path: `dconf::write_to`, outside the tests.
type WriteTo = Arc<dyn Fn(&str, &str, &Value) -> io::Result<()> + Send + Sync>;

/// The daemon's keys, and where their values go.
struct Settings {
    prefs: watch::Sender<Prefs>,
    write_to: WriteTo,
    /// The preferences of the last whole read.
    last: Cell<Option<Prefs>>,
    /// The keys as the last read found them; `None` before the first ends.
    keys: watch::Sender<Option<Keys>>,
}

impl Settings {
    fn new(prefs: watch::Sender<Prefs>, write_to: WriteTo) -> Settings {
        Settings {
            prefs,
            write_to,
            last: Cell::new(None),
            keys: watch::Sender::new(None),
        }
    }

    /// Sends the preferences as `now` gives them.
    fn publish(&self, now: &Keys) {
        let prefs = chosen(now, self.last.get());
        if now.complete {
            self.last.set(Some(prefs));
        }
        self.send(prefs);
    }

    /// Sends the preferences as `system`, what the system alone holds, gives them. Once a read
    /// has ended only the keys the system locks change: the others wait for the next read.
    fn publish_system(&self, system: &Keys) {
        let read = self.keys.borrow().is_some();
        let held = read.then(|| *self.prefs.borrow());
        self.send(chosen(system, held));
    }

    fn send(&self, prefs: Prefs) {
        // Stored even when the daemon thread has stopped; the process is then exiting.
        self.prefs
            .send_if_modified(|held| std::mem::replace(held, prefs) != prefs);
    }

    /// Writes `value` to the key `at` in [`KEYS`] through dconf's service; true when written.
    async fn write(&self, at: usize, value: Value) -> bool {
        let key = match self.keys.borrow().as_ref().map(|now| now.keys.get(at)) {
            Some(Some(key)) => key.clone(),
            _ => None,
        };
        let written = match key.map(|key| (key.database, key.path)) {
            Some((Some(database), path)) => {
                let write = self.write_to.clone();
                away(move || write(&database, &path, &value)).await
            }
            Some((None, _)) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the key is locked",
            )),
            None => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the key is not installed",
            )),
        };
        if let Err(error) = &written {
            let name = KEYS.get(at).map_or("", |(_, name)| name);
            tracing::warn!(%error, "cannot write {name}");
        }
        written.is_ok()
    }

    /// Writes each time the Power page gave; true when every write succeeded.
    async fn copy(&self, writes: Vec<(Field, u32)>) -> bool {
        let mut all = true;
        for (field, value) in writes {
            if self.write(field as usize, Value::Whole(value)).await {
                tracing::info!(
                    "{} is {value}, from the Power page's {}",
                    field.key(),
                    field.store_key()
                );
            } else {
                all = false;
            }
        }
        all
    }

    /// SD16's migration, once. A failed write leaves `migrated` false, so the next start copies
    /// again; so does a read that failed, which does not tell whether the migration has run.
    async fn migrate(&self, page: &power_page::Idle) {
        let to_do = self.keys.borrow().as_ref().is_some_and(|now| {
            let migrated = now.keys.get(MIGRATED).and_then(Option::as_ref);
            now.complete && migrated.is_some_and(|key| key.value == Value::Flag(false))
        });
        if to_do && self.copy(follow::migrate(page)).await {
            self.write(MIGRATED, Value::Flag(true)).await;
        }
    }
}

/// Publishes the preferences at once and at every change: what the system holds, which `system`
/// returns, then what `read` finds of the user's.
async fn follow_keys<F: Future<Output = Keys>>(
    settings: &Settings,
    system: impl Fn() -> Keys,
    read: impl Fn() -> F,
    changed: &Notify,
) {
    let mut told = false;
    loop {
        settings.publish_system(&system());
        let reading = read();
        tokio::pin!(reading);
        let mut again = false;
        let now = loop {
            tokio::select! {
                biased;
                now = &mut reading => break now,
                () = changed.notified() => {
                    again = true;
                    settings.publish_system(&system());
                }
            }
        };
        settings.publish(&now);
        if !std::mem::replace(&mut told, true) {
            tell_missing(&now);
        }
        settings.keys.send_replace(Some(now));
        if !again {
            changed.notified().await;
        }
    }
}

/// One journal line for each schema that is not installed.
fn tell_missing(now: &Keys) {
    if now.keys.first().is_some_and(Option::is_none) {
        tracing::error!("the schema {SCHEMA} is not installed; the default times hold");
    }
    if now.keys.last().is_some_and(Option::is_none) {
        tracing::warn!("{INTERFACE} enable-animations is not installed; the blank fades");
    }
}

/// Runs SD16's migration once, then follows the Power page's store, which `read` reads. Nothing is
/// written before the keys were read, which say where to. `touched` are the keys of the store
/// changed since it is watched: one changed before the first read ended is a change too.
async fn follow_page<F: Future<Output = power_page::Idle>>(
    settings: &Settings,
    read: impl Fn() -> F,
    changed: &Notify,
    touched: &Mutex<Vec<Field>>,
) {
    let mut found = read().await;
    let mut keys = settings.keys.subscribe();
    if keys.wait_for(Option::is_some).await.is_err() {
        return;
    }
    let touched = std::mem::take(&mut *touched.lock().unwrap_or_else(PoisonError::into_inner));
    let mut follow = Follow::start(&found).touched(&touched);
    settings.migrate(&found).await;
    loop {
        // A failed write is in the journal; the page's next change writes again.
        settings.copy(follow.changed(&found)).await;
        changed.notified().await;
        found = read().await;
    }
}

/// The monitor of [`SYSTEM_DATABASES`], telling `changed` of each change in it; `None` when it
/// does not exist, since it would then be looked for every few seconds.
fn monitor(changed: Arc<Notify>) -> Option<gio::FileMonitor> {
    let dir = Path::new(SYSTEM_DATABASES);
    let monitor = gio::File::for_path(dir.is_dir().then_some(dir)?)
        .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        .inspect_err(|error| tracing::warn!(%error, "{SYSTEM_DATABASES} is not followed"))
        .ok()?;
    monitor.connect_changed(move |_, _, _, _| changed.notify_one());
    Some(monitor)
}

/// Watches the directory `dir` of `home` from now on, on a thread of its own, which gives
/// `changed` the names of the files that change in it.
fn follow_dir(home: &Arc<Home>, dir: &str, changed: impl Fn(Vec<OsString>) + Send + 'static) {
    let changes = match Changes::beneath(home.clone(), dir.into()) {
        Ok(changes) => changes,
        Err(error) => return tracing::warn!(%error, "{dir} is not followed"),
    };
    let what = dir.to_owned();
    let thread = std::thread::Builder::new().name("changes".into());
    let started = thread.spawn(move || loop {
        let mut ready = [PollFd::new(changes.as_fd(), PollFlags::POLLIN)];
        let taken = match poll(&mut ready, PollTimeout::NONE) {
            Err(Errno::EINTR) => continue,
            Err(error) => Err(error.into()),
            Ok(_) => changes.take_names(),
        };
        match taken {
            Ok(None) => {}
            Ok(Some(names)) => changed(names),
            Err(error) => return tracing::warn!(%error, "{what} is no longer followed"),
        }
    });
    if let Err(error) = started {
        tracing::warn!(%error, "no thread to follow {dir}");
    }
}

/// Watches the Power page's store in `home` from now on: what is told of each change, and the
/// keys changed since.
fn follow_store(home: &Arc<Home>) -> (Arc<Notify>, Arc<Mutex<Vec<Field>>>) {
    let changed = Arc::new(Notify::new());
    let touched = Arc::new(Mutex::new(Vec::new()));
    follow_dir(home, power_page::CONFIG_DIR, {
        let (changed, touched) = (changed.clone(), touched.clone());
        move |names| {
            let mut touched = touched.lock().unwrap_or_else(PoisonError::into_inner);
            for field in Field::ALL {
                // With no name, the directory itself was made: each key in it is new.
                let named = names.is_empty() || names.iter().any(|name| name == field.store_key());
                if named && !touched.contains(&field) {
                    touched.push(field);
                }
            }
            changed.notify_one();
        }
    });
    (changed, touched)
}

/// The Power page's keys in `home`.
fn read_store(home: &Home) -> power_page::Idle {
    let dir = Path::new(power_page::CONFIG_DIR);
    power_page::read_with(|name| home.file(&dir.join(name), false))
}

/// Sends the preferences on `prefs` at once and at every change of dconf's databases, runs SD16's
/// migration once, and follows the Power page, on the main loop of the calling thread. The user's
/// files are those of `home`.
pub fn watch(prefs: watch::Sender<Prefs>, home: Home) {
    let home = Arc::new(home);
    let write = |database: &str, path: &str, value: &Value| {
        dconf::write_to(database, &[(path, Some(value))])
    };
    let settings = Rc::new(Settings::new(prefs, Arc::new(write)));
    let context = glib::MainContext::ref_thread_default();
    let store = LazyCell::new({
        let home = home.clone();
        move || Store::beneath(home)
    });
    let system = move || Keys::of_system(&store, &KEYS);
    // Before anything of the user's is touched, the watch included.
    settings.publish(&system());

    // Each watched before it is read, so no change is missed.
    let changed = Arc::new(Notify::new());
    let monitor = monitor(changed.clone());
    follow_dir(&home, "dconf", {
        let changed = changed.clone();
        move |_| changed.notify_one()
    });
    context.spawn_local({
        let (settings, home) = (settings.clone(), home.clone());
        async move {
            let _monitor = monitor;
            let read = || {
                let home = home.clone();
                away(move || Keys::read(&Store::beneath(home), &KEYS))
            };
            follow_keys(&settings, system, read, &changed).await;
        }
    });

    let (changed, touched) = follow_store(&home);
    context.spawn_local(async move {
        let read = || {
            let home = home.clone();
            away(move || read_store(&home))
        };
        follow_page(&settings, read, &changed, &touched).await;
    });
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use super::*;

    /// The keys with `blank-after` at `value`, `complete` or not, locked or not.
    fn blank(value: u32, complete: bool, locked: bool) -> Keys {
        let value = Value::Whole(value);
        let key = Key {
            path: String::new(),
            value: value.clone(),
            user: None,
            unset: value,
            locked,
            database: None,
        };
        Keys {
            complete,
            keys: vec![Some(key), None, None, None, None],
        }
    }

    fn time(blank_after: u32) -> Prefs {
        let mut prefs = Prefs::default();
        prefs.config.blank_after = blank_after;
        prefs
    }

    /// For a test in which nothing is written.
    fn no_write() -> WriteTo {
        Arc::new(|_: &str, path: &str, _: &Value| -> io::Result<()> { panic!("{path} is written") })
    }

    fn run(test: impl Future<Output = ()>) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime");
        let limit = Duration::from_secs(60);
        let done = runtime.block_on(async { tokio::time::timeout(limit, test).await });
        done.expect("within the limit");
    }

    /// A burst of changes faster than the daemon drains ends on the latest preferences. The
    /// channel is the production one: its type holds a single value.
    #[test]
    fn a_flood_of_changes_ends_on_the_latest() {
        let (prefs, mut received) = watch::channel(Prefs::default());
        let settings = Settings::new(prefs, no_write());
        assert_eq!(*received.borrow_and_update(), Prefs::default());
        for value in 1..=5_000 {
            settings.publish(&blank(value, true, false));
        }
        assert!(received.has_changed().is_ok_and(|changed| changed));
        assert_eq!(*received.borrow_and_update(), time(5_000));
        settings.publish(&blank(5_000, true, false));
        assert!(!received.has_changed().is_ok_and(|changed| changed));
    }

    /// A read that did not find every database keeps what it found: until the next one ends, only
    /// a time the system locks takes its place.
    #[test]
    fn the_times_read_hold_until_the_next_read_ends() {
        run(async {
            let (prefs, mut received) = watch::channel(Prefs::default());
            let settings = Settings::new(prefs, no_write());
            let locked = Cell::new(false);
            let (answer, answers) = tokio::sync::mpsc::unbounded_channel();
            let answers = RefCell::new(answers);
            let system = || blank(60, false, locked.get());
            let started = Notify::new();
            #[allow(clippy::await_holding_refcell_ref)] // one read at a time
            let read = || {
                started.notify_one();
                async { answers.borrow_mut().recv().await.expect("an answer") }
            };
            let changed = Notify::new();
            let test = async {
                let mut next = async || {
                    received.changed().await.expect("the settings");
                    *received.borrow_and_update()
                };
                started.notified().await;
                assert_eq!(next().await, time(60), "the system's, before a read ends");
                answer.send(blank(20, false, false)).expect("a read");
                assert_eq!(next().await, time(20), "the read");
                changed.notify_one();
                started.notified().await;
                let held = *settings.prefs.borrow();
                assert_eq!(held, time(20), "while the next read has not ended");
                answer.send(blank(10, false, false)).expect("a read");
                assert_eq!(next().await, time(10), "the next read");
                locked.set(true);
                changed.notify_one();
                assert_eq!(next().await, time(60), "locked by the system");
            };
            tokio::select! {
                () = follow_keys(&settings, system, read, &changed) => {}
                () = test => {}
            }
        });
    }

    /// The system's times hold at once, and at each change, until the first read of the user's
    /// files ends; a change made during a read is read after it.
    #[test]
    fn a_read_counts_whenever_it_ends_and_the_systems_times_before_it() {
        run(async {
            let (prefs, mut received) = watch::channel(Prefs::default());
            let settings = Settings::new(prefs, no_write());
            let imposed = Cell::new(60);
            let (answer, answers) = tokio::sync::mpsc::unbounded_channel();
            let answers = RefCell::new(answers);
            let reads = Cell::new(0);
            let system = || blank(imposed.get(), false, false);
            #[allow(clippy::await_holding_refcell_ref)] // one read at a time
            let read = || async {
                reads.set(reads.get() + 1);
                answers.borrow_mut().recv().await.expect("an answer")
            };
            let changed = Notify::new();
            let test = async {
                let mut next = async || {
                    received.changed().await.expect("the settings");
                    *received.borrow_and_update()
                };
                assert_eq!(next().await, time(60), "the system's, before a read ends");
                imposed.set(30);
                changed.notify_one();
                assert_eq!(next().await, time(30), "the system's, changed");
                assert_eq!(reads.get(), 1, "one read at a time");
                answer.send(blank(20, true, false)).expect("a read");
                assert_eq!(next().await, time(20), "the read, late");
                // The change made while it was read.
                answer.send(blank(10, true, false)).expect("a read");
                assert_eq!(next().await, time(10), "read again");
                assert_eq!(reads.get(), 2);
            };
            tokio::select! {
                () = follow_keys(&settings, system, read, &changed) => {}
                () = test => {}
            }
        });
    }

    /// SD3: a key the Power page changed after the store was watched and before the first read
    /// ended is copied, though that read is the first to find it; one it did not change is not.
    #[test]
    fn a_page_key_changed_before_the_first_read_is_copied() {
        let base = std::env::temp_dir().join(format!("athanor-idle-page-{}", std::process::id()));
        for made_later in [false, true] {
            let dir = base
                .join(made_later.to_string())
                .join(power_page::CONFIG_DIR);
            let root = base.join(made_later.to_string());
            std::fs::create_dir_all(&root).expect("the home");
            let (blank_key, ac_key) = ("screen_off_time", "suspend_on_ac_time");
            if !made_later {
                std::fs::create_dir_all(&dir).expect("the store");
                std::fs::write(dir.join(blank_key), "Some(60000)").expect("a key");
                std::fs::write(dir.join(ac_key), "Some(60000)").expect("a key");
            }
            run(async {
                let home = Arc::new(Home::at(&root, Path::new("")));
                let (changed, touched) = follow_store(&home);
                std::fs::create_dir_all(&dir).expect("the store");
                std::fs::write(dir.join(ac_key), "Some(120000)").expect("a key");
                changed.notified().await;

                let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
                let write = move |database: &str, path: &str, value: &Value| {
                    let write = (database.to_owned(), path.to_owned(), value.clone());
                    tell.send(write).map_err(io::Error::other)
                };
                let settings = Settings::new(watch::channel(Prefs::default()).0, Arc::new(write));
                let mut keys = blank(0, true, false);
                for (at, path) in [(0, "blank"), (2, "ac")] {
                    let mut key = keys.keys[0].clone().expect("a key");
                    (key.path, key.database) = (path.into(), Some("user".into()));
                    keys.keys[at] = Some(key);
                }
                settings.keys.send_replace(Some(keys));
                let read = || async { read_store(&home) };
                let first = tokio::select! {
                    () = follow_page(&settings, read, &changed, &touched) => None,
                    write = told.recv() => write,
                };
                let ac = ("user".into(), "ac".into(), Value::Whole(120));
                assert_eq!(first, Some(ac), "made later: {made_later}");
            });
        }
        std::fs::remove_dir_all(&base).expect("the directory removed");
    }

    const SCHEMAS: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../forge/specs/athanor-system-config/SOURCES/usr/share/glib-2.0/schemas"
    );

    fn tool(program: &str, args: &[&Path]) {
        let status = std::process::Command::new(program).args(args).status();
        assert!(status.expect("on PATH").success(), "{program} {args:?}");
    }

    /// SD4: the shipped schema's defaults are the ones in force before it is read; a time out of
    /// its range, or of another type, is its default; a database that cannot be read keeps the
    /// last times, or before any, those of the system; one the system locks is the system's,
    /// whatever was read before.
    #[test]
    fn a_time_that_cannot_be_read_is_the_default_or_the_last_one() {
        let base = std::env::temp_dir().join(format!("athanor-idle-read-{}", std::process::id()));
        let (schemas, source) = (base.join("schemas"), base.join("source"));
        std::fs::create_dir_all(&schemas).expect("the schemas");
        std::fs::create_dir_all(&source).expect("the keyfiles");
        let name = format!("{SCHEMA}.gschema.xml");
        std::fs::copy(Path::new(SCHEMAS).join(&name), schemas.join(&name)).expect("the schema");
        tool("glib-compile-schemas", &[&schemas]);
        let (user, site) = (base.join("user"), base.join("site"));
        let databases = [&user, &site].map(dconf::Database::read_only);
        let store = Store::new(std::slice::from_ref(&schemas), databases.into());
        assert_eq!(
            Field::ALL.map(Field::key),
            [KEYS[0].1, KEYS[1].1, KEYS[2].1]
        );
        assert_eq!(KEYS[MIGRATED].1, "migrated");
        let read = |store: &Store, last| chosen(&Keys::read(store, &KEYS), Some(last));
        let last = Prefs {
            config: Config {
                blank_after: 1,
                suspend_after_battery: 2,
                suspend_after_ac: 3,
            },
            reduced_motion: true,
        };
        assert_eq!(read(&store, last), Prefs::default(), "no database");
        let nothing = Store::new(&[], Vec::new());
        assert_eq!(read(&nothing, last), Prefs::default(), "no schema");
        let keys = "[org/athanor/desktop/idle]\nblank-after=uint32 7201\n\
                    suspend-after-battery=uint32 60\nsuspend-after-ac='text'\n";
        std::fs::write(source.join("keys"), keys).expect("the keyfile");
        tool("dconf", &[Path::new("compile"), &user, &source]);
        let mut expected = Prefs::default();
        expected.config.suspend_after_battery = 60;
        assert_eq!(read(&store, last), expected);
        std::fs::remove_file(&user).expect("the database removed");
        std::fs::create_dir(&user).expect("a directory in its place");
        assert_eq!(read(&store, last), last, "the last times");
        // The system's, first one it only sets, then one it locks.
        let source = base.join("site.d");
        std::fs::create_dir_all(source.join("locks")).expect("the locks");
        let keys = "[org/athanor/desktop/idle]\nblank-after=uint32 120\n";
        std::fs::write(source.join("keys"), keys).expect("the keyfile");
        tool("dconf", &[Path::new("compile"), &site, &source]);
        assert_eq!(read(&store, last), last, "the last times");
        let whole = Keys::read(&store, &KEYS);
        for now in [whole, Keys::of_system(&store, &KEYS)] {
            assert_eq!(chosen(&now, None), time(120), "before a whole read");
        }
        let lock = "/org/athanor/desktop/idle/blank-after\n";
        std::fs::write(source.join("locks/keys"), lock).expect("the lock");
        tool("dconf", &[Path::new("compile"), &site, &source]);
        let mut locked = last;
        locked.config.blank_after = 120;
        assert_eq!(read(&store, last), locked, "the system's time");
        std::fs::remove_dir_all(&base).expect("the directory removed");
    }
}
