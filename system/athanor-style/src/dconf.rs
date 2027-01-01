//! The appearance keys read from dconf and written to it without GIO (#1877): the schemas from
//! GLib's compiled files, the values from the databases of the user's dconf profile, and each
//! write through dconf's own service, `ca.desrt.dconf.Writer`, on the session bus.
//!
//! A key has the value of the first database of the profile that holds it, from the database that
//! locks it when one does, of the key's type, else the schema's default with the vendor overrides
//! `glib-compile-schemas` applied. It is what GIO reads, but for two rules: a schema of the system
//! comes before one of the same name the environment adds, and a profile the environment chooses
//! (`$DCONF_PROFILE`) adds its databases to the system's and takes none of them away. Every
//! program that reads its keys here follows both (doc_visual_language.md, VL4); the session lock
//! and the idle daemon, which read by [`Store::beneath`], take the system's schemas and profile
//! alone, and nothing of either from the environment. Not read: a
//! default per desktop (`[schema:DESKTOP]` in an override) and the range of an enumerated key,
//! which only a value written past GSettings can leave, and which the appearance's readers treat
//! as unknown alike.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::ops::Range;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};

pub use crate::gvariant::Value;

use crate::gvariant;
use crate::gvdb::Table;
use crate::home::Home;

/// dconf's writer on the session bus.
const SERVICE: &str = "ca.desrt.dconf";
const WRITER: &str = "ca.desrt.dconf.Writer";
/// The name of the system databases' table of locks.
const LOCKS: &str = ".locks";

/// The directory a test has in the place of `/` for the system's files.
static SYSTEM_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Reads the system's profile, databases and schemas beneath `root`, for the rest of the process:
/// a test's, which then reads nothing of the machine it runs on. No program calls it, and nothing
/// of the environment reaches it. An error when a root was set before.
#[doc(hidden)]
pub fn set_system_root(root: PathBuf) -> Result<(), PathBuf> {
    SYSTEM_ROOT.set(root)
}

/// `path`, an absolute path of the system, beneath the test's root when there is one.
fn system_path(path: &str) -> PathBuf {
    match SYSTEM_ROOT.get() {
        Some(root) => root.join(path.trim_start_matches('/')),
        None => path.into(),
    }
}

/// The data directories of the system, which no variable of the environment changes.
fn system_data() -> [PathBuf; 2] {
    ["/usr/local/share", "/usr/share"].map(system_path)
}

/// A non-empty variable of the environment.
pub(crate) fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `$XDG_CONFIG_HOME`, or `~/.config`.
pub(crate) fn config_home() -> Option<PathBuf> {
    var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
}

/// The directory of the user's databases, `$XDG_CONFIG_HOME/dconf`, which dconf's service
/// replaces a database in at each change.
pub fn user_dir() -> Option<PathBuf> {
    Some(config_home()?.join("dconf"))
}

/// An inotify watch on a directory of settings beneath `$XDG_CONFIG_HOME`, and on those above it
/// up to there, each from when it exists; until `$XDG_CONFIG_HOME` exists, on those above it too.
/// Its descriptor is readable when [`Changes::take`] has something to take.
#[derive(Debug)]
pub struct Changes {
    inotify: Inotify,
    root: Root,
    /// `$XDG_CONFIG_HOME`, beneath the root.
    config: PathBuf,
    /// The directory, beneath the root.
    dir: PathBuf,
    watches: Mutex<Watches>,
}

/// The watches of [`Changes`]. An event of any other is of one it has left.
#[derive(Clone, Debug, Default)]
struct Watches {
    /// On the directory; `None` while it does not exist.
    dir: Option<WatchDescriptor>,
    /// On the directories above it, each with the name in it that leads to the directory.
    above: Vec<(WatchDescriptor, OsString)>,
}

/// The highest directory [`Changes`] watches: the home, or the one that holds `$XDG_CONFIG_HOME`.
#[derive(Debug)]
enum Root {
    Path(PathBuf),
    Home(Arc<Home>),
}

impl Changes {
    /// The watch on [`user_dir`], where dconf's service replaces the user's database at each
    /// change; an error when there is no home directory or inotify refuses.
    pub fn new() -> io::Result<Changes> {
        let config = config_home()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))?;
        let root = config.parent().unwrap_or(&config);
        let beneath = config.strip_prefix(root).unwrap_or(&config);
        Changes::of(Root::Path(root.into()), beneath.into(), Path::new("dconf"))
    }

    /// The watch on the directory `dir` of `home`, beneath `$XDG_CONFIG_HOME`; an error when
    /// inotify refuses.
    pub fn beneath(home: Arc<Home>, dir: PathBuf) -> io::Result<Changes> {
        let config = home.config().to_owned();
        Changes::of(Root::Home(home), config, &dir)
    }

    fn of(root: Root, config: PathBuf, dir: &Path) -> io::Result<Changes> {
        let changes = Changes {
            inotify: Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?,
            root,
            dir: config.join(dir),
            config,
            watches: Mutex::default(),
        };
        changes.follow();
        Ok(changes)
    }

    /// Watches the directory and those above it, each that exists, the highest first: one made
    /// meanwhile is seen here or reported.
    fn follow(&self) {
        let made = AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO;
        let mut dirs: Vec<&Path> = self.dir.ancestors().skip(1).collect();
        dirs.reverse();
        let mut above = Vec::new();
        for dir in dirs {
            let watched = self.watch(dir, made);
            if dir == self.config && watched.is_some() {
                // Those above it are left: every program of the user makes files in the home.
                for (left, _) in above.drain(..) {
                    // The kernel had dropped the watch already: the directory is gone.
                    self.inotify.rm_watch(left).ok();
                }
            }
            let next = self.dir.iter().nth(dir.iter().count());
            above.extend(watched.zip(next.map(OsString::from)));
        }
        let changed = made
            | AddWatchFlags::IN_CLOSE_WRITE
            | AddWatchFlags::IN_MOVED_FROM
            | AddWatchFlags::IN_DELETE;
        let dir = self.watch(&self.dir, changed);
        *self.watches.lock().unwrap_or_else(PoisonError::into_inner) = Watches { dir, above };
    }

    /// The watch on `dir`, the same one for a directory already watched; `None` when it does not
    /// exist, or cannot be watched, which is logged.
    fn watch(&self, dir: &Path, flags: AddWatchFlags) -> Option<WatchDescriptor> {
        let flags = flags | AddWatchFlags::IN_ONLYDIR;
        let watched = match &self.root {
            Root::Path(root) => {
                let watched = self.inotify.add_watch(&root.join(dir), flags);
                watched.map_err(io::Error::from)
            }
            // The directory held open, by the one name inotify takes for it.
            Root::Home(home) => home.dir(dir).and_then(|held| {
                let held = format!("/proc/self/fd/{}", held.as_raw_fd());
                Ok(self.inotify.add_watch(held.as_str(), flags)?)
            }),
        };
        watched
            .inspect_err(|error| {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::warn!(
                        %error,
                        dir = %dir.display(),
                        "a settings directory is not followed; a change applies at the next start"
                    );
                }
            })
            .ok()
    }

    /// Takes the events that came, without waiting: whether a file of the directory may have
    /// changed. A directory made since is followed from now on, and counts as a change, since a
    /// file written in it before is not reported.
    pub fn take(&self) -> io::Result<bool> {
        Ok(self.take_names()?.is_some())
    }

    /// [`Changes::take`], with the names of the files that changed, as far as they are known;
    /// `None` when nothing did.
    pub fn take_names(&self) -> io::Result<Option<Vec<OsString>>> {
        let events = match self.inotify.read_events() {
            Ok(events) => events,
            Err(nix::errno::Errno::EAGAIN) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let watches = self.watches.lock();
        let watches = watches.unwrap_or_else(PoisonError::into_inner).clone();
        let (mut created, mut seen, mut names) = (false, false, Vec::new());
        for event in events {
            // Events the kernel had no room for may be the directory's.
            let lost = event.mask.contains(AddWatchFlags::IN_Q_OVERFLOW);
            if lost || watches.dir == Some(event.wd) {
                seen = true;
                names.extend(event.name);
            } else if let Some(name) = event.name {
                created |= watches.above.contains(&(event.wd, name));
            }
        }
        if created {
            self.follow();
        }
        Ok((created || seen).then_some(names))
    }
}

impl AsFd for Changes {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inotify.as_fd()
    }
}

impl AsRawFd for Changes {
    fn as_raw_fd(&self) -> RawFd {
        self.as_fd().as_raw_fd()
    }
}

/// The most bytes one reading of the settings takes, all its databases or all its schema files
/// together, since a profile or `$XDG_DATA_DIRS` may name any number of them; the system's have
/// one of their own, which no file of the user's takes from. A hundred times the compiled schemas
/// of the whole image (147 KiB on 2026-12-31), beside which a user's database is small, and little
/// beside the memory of any program that reads them.
const LIMIT: u64 = 16 << 20;

/// The most bytes of a profile: a few lines, each a database opened at every reading.
const PROFILE_LIMIT: u64 = 64 << 10;

/// The file `path`, opened to be read.
fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK | nix::libc::O_NOCTTY)
        .open(path)
}

/// The bytes of `file`, checked once opened, at most `left`, which they are taken from: a file
/// that grows is read no further than `left`.
fn read_regular(file: File, left: &mut u64) -> io::Result<Vec<u8>> {
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut data = Vec::new();
    file.take(left.saturating_add(1)).read_to_end(&mut data)?;
    *left = u64::try_from(data.len())
        .ok()
        .and_then(|read| left.checked_sub(read))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::FileTooLarge,
                "larger than the settings may be",
            )
        })?;
    Ok(data)
}

/// [`read_regular`] of the file `path`.
fn read_settings(path: &Path, left: &mut u64) -> io::Result<Option<Vec<u8>>> {
    read_opened(path, open(path), left)
}

/// [`read_regular`] of `file`, the one at `path`, where a missing file is `None` and any other
/// failure is logged.
fn read_opened(path: &Path, file: io::Result<File>, left: &mut u64) -> io::Result<Option<Vec<u8>>> {
    match file.and_then(|file| read_regular(file, left)) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            tracing::warn!(%error, path = %path.display(), "a settings file is not read");
            Err(error)
        }
    }
}

/// The directories of the environment GIO looks for compiled schemas in, first found first used:
/// `$GSETTINGS_SCHEMA_DIR`'s, then `$XDG_DATA_HOME`'s and `$XDG_DATA_DIRS`', each under
/// `glib-2.0/schemas` (GLib's `initialise_schema_sources`), without those of [`system_data`].
fn schema_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("GSETTINGS_SCHEMA_DIR")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    let data_home = var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")));
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_default();
    dirs.extend(
        data_home
            .into_iter()
            .chain(std::env::split_paths(&data_dirs))
            .map(|dir| dir.join("glib-2.0/schemas")),
    );
    let system = system_data().map(|dir| dir.join("glib-2.0/schemas"));
    dirs.retain(|dir| !dir.as_os_str().is_empty() && !system.contains(dir));
    dirs
}

/// The compiled schema files of `dirs` that can be read, in their order.
fn compiled(dirs: &[PathBuf]) -> Vec<Arc<[u8]>> {
    let mut left = LIMIT;
    dirs.iter()
        .filter_map(|dir| read_settings(&dir.join("gschemas.compiled"), &mut left).ok()?)
        .filter(|data| Table::root(data).is_some())
        .map(Arc::from)
        .collect()
}

/// One database of the profile.
#[derive(Clone, Debug, PartialEq)]
pub struct Database {
    /// The database's file.
    pub path: PathBuf,
    /// The name dconf's writer knows a user database by (`/ca/desrt/dconf/Writer/<name>`);
    /// `None` for a read-only one.
    writer: Option<String>,
    /// Whether it is the system's: one the system's profile names, but for the user's own.
    system: bool,
}

impl Database {
    /// A database read from `path` and never written: a system database, or a test's fixture.
    pub fn read_only(path: impl Into<PathBuf>) -> Database {
        Database {
            path: path.into(),
            writer: None,
            system: false,
        }
    }
}

/// The databases a profile's text names, in its order (`dconf(7)`, PROFILES): `user-db:`,
/// `system-db:` and `file-db:`. A `service-db:` or an unknown line is left out and logged.
/// `system` tells whether the profile is the system's.
fn parse_profile(text: &str, config: Option<&Path>, system: bool) -> Vec<Database> {
    let mut databases = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let database = match line.split_once(':') {
            Some(("user-db", name)) if !name.is_empty() && !name.contains('/') => {
                config.map(|config| Database {
                    path: config.join("dconf").join(name),
                    writer: Some(name.to_owned()),
                    system: false,
                })
            }
            Some(("system-db", name)) if !name.is_empty() && !name.contains('/') => {
                Some(Database::read_only(system_path("/etc/dconf/db").join(name)))
            }
            Some(("file-db", path)) if path.starts_with('/') => Some(Database::read_only(path)),
            _ => None,
        };
        match database {
            Some(database) => databases.push(Database {
                system: system && database.writer.is_none(),
                ..database
            }),
            None => tracing::warn!(
                line,
                "a dconf profile line this reader does not take is left out"
            ),
        }
    }
    databases
}

/// The text of the profile `path`; `None` when there is none, or it cannot be read.
fn read_profile(path: &Path) -> Option<String> {
    let mut left = PROFILE_LIMIT;
    String::from_utf8(read_settings(path, &mut left).ok()??).ok()
}

/// The profile dconf takes before any other, which the system writes for one user.
fn mandatory_profile() -> Option<String> {
    let uid = nix::unistd::getuid();
    read_profile(&system_path(&format!("/run/dconf/user/{uid}")))
}

/// The databases of the system's profile: the mandatory one; else the profile `user`; else
/// `user-db:user` alone.
fn system_profile() -> Vec<Database> {
    let text = mandatory_profile()
        .or_else(|| {
            std::iter::once(system_path("/etc"))
                .chain(system_data())
                .find_map(|dir| read_profile(&dir.join("dconf/profile/user")))
        })
        .unwrap_or_else(|| "user-db:user".to_owned());
    parse_profile(&text, config_home().as_deref(), true)
}

/// The profile the environment chooses in place of the system's, where no mandatory one is:
/// `$DCONF_PROFILE`, a name under `/etc/dconf/profile` or the data directories, or an absolute
/// path, which must open; else `$XDG_RUNTIME_DIR/dconf/profile`.
fn chosen_profile() -> Option<String> {
    if mandatory_profile().is_some() {
        return None;
    }
    let Ok(name) = std::env::var("DCONF_PROFILE") else {
        return read_profile(&var("XDG_RUNTIME_DIR")?.join("dconf/profile"));
    };
    let text = if name.starts_with('/') {
        read_profile(Path::new(&name))
    } else {
        let data_dirs = std::env::var_os("XDG_DATA_DIRS").unwrap_or_default();
        std::iter::once(system_path("/etc"))
            .chain(std::env::split_paths(&data_dirs))
            .chain(system_data())
            .find_map(|dir| read_profile(&dir.join("dconf/profile").join(&name)))
    };
    Some(text.unwrap_or_else(|| {
        tracing::warn!(profile = %name, "dconf's profile does not open: no database of its own");
        String::new()
    }))
}

/// The databases of the user's dconf profile.
fn profile() -> Vec<Database> {
    let system = system_profile();
    match chosen_profile() {
        Some(text) => beside(
            system,
            parse_profile(&text, config_home().as_deref(), false),
        ),
        None => system,
    }
}

/// The databases of a profile the environment chose, before those of the `system`'s profile that
/// are the system's: it adds its own, and leaves none of the system's out.
fn beside(mut system: Vec<Database>, mut databases: Vec<Database>) -> Vec<Database> {
    system.retain(|database| database.system);
    databases.retain(|own| system.iter().all(|database| database.path != own.path));
    databases.append(&mut system);
    databases
}

/// The schema files of the system, read once per process, and before any other.
fn system_schemas() -> Vec<Arc<[u8]>> {
    static SCHEMAS: OnceLock<Vec<Arc<[u8]>>> = OnceLock::new();
    let dirs = system_data().map(|dir| dir.join("glib-2.0/schemas"));
    SCHEMAS.get_or_init(|| compiled(&dirs)).clone()
}

/// The schema files of the environment ([`schema_dirs`]), read once per process too.
fn own_schemas() -> Vec<Arc<[u8]>> {
    static SCHEMAS: OnceLock<Vec<Arc<[u8]>>> = OnceLock::new();
    SCHEMAS.get_or_init(|| compiled(&schema_dirs())).clone()
}

/// Where the keys are read and written: the compiled schemas and the profile's databases.
///
/// What is the system's, its schemas and the databases its profile names, is read first and apart
/// from what is the user's, and holds whatever the user's files are: a file of the user's may only
/// be missing. A schema both have is the system's.
#[derive(Clone)]
pub struct Store {
    schemas: Vec<Arc<[u8]>>,
    databases: Vec<Database>,
    /// The home the user's database is read in, instead of at its path.
    home: Option<Arc<Home>>,
}

/// The databases of a [`Store`], read now.
pub struct Snapshot<'a> {
    store: &'a Store,
    databases: Vec<Option<Vec<u8>>>,
    /// Whether every database that exists was read.
    pub complete: bool,
}

/// One key as the databases hold it, away from them.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    /// The key's path in dconf.
    pub path: String,
    /// The key's value, as [`Snapshot::read`] gives it.
    pub value: Value,
    /// The user's own value; `None` for a key at its default, or locked.
    pub user: Option<Value>,
    /// The value with no value of the user's: a system database's, else the schema's default.
    pub unset: Value,
    /// Whether a database locks the key: `value` is then the one it has whatever the user's is.
    pub locked: bool,
    /// The user's database, as dconf's writer knows it ([`write_to`]); `None` when the key may
    /// not be written: a system database locks it, or the profile has no user's.
    pub database: Option<String>,
}

impl Key {
    /// The key as it is once `user` is written to it, `None` to reset it.
    pub fn set(&mut self, user: Option<Value>) {
        self.value = user.clone().unwrap_or_else(|| self.unset.clone());
        self.user = user;
    }
}

/// One schema found in a [`Store`]: its table and its path in dconf.
pub struct Schema<'a> {
    id: &'a str,
    table: Table<'a>,
    path: String,
}

impl Store {
    /// The system's schemas and the user's profile, from the environment.
    pub fn system() -> Store {
        let mut schemas = system_schemas();
        schemas.extend(own_schemas());
        Store {
            schemas,
            databases: profile(),
            home: None,
        }
    }

    /// The system's schemas and profile, the user's database read in `home`: the one file of the
    /// user's that is read, and none by [`Store::system_snapshot`].
    pub fn beneath(home: Arc<Home>) -> Store {
        Store {
            schemas: system_schemas(),
            databases: system_profile(),
            home: Some(home),
        }
    }

    /// The schemas compiled in `schema_dirs`, first found first used, and `databases`, the
    /// first the user's and the others the system's: a fixture of a test, which nothing writes to.
    pub fn new(schema_dirs: &[PathBuf], mut databases: Vec<Database>) -> Store {
        for database in databases.iter_mut().skip(1) {
            database.system = true;
        }
        Store {
            schemas: compiled(schema_dirs),
            databases,
            home: None,
        }
    }

    /// The schema `id`, from the first file that has it.
    pub fn schema<'a>(&'a self, id: &'a str) -> Option<Schema<'a>> {
        self.schemas.iter().find_map(|data| {
            let table = Table::root(data)?.table(id)?;
            let path = gvariant::string(table.value(".path")?)?;
            (path.starts_with('/') && path.ends_with('/')).then_some(Schema { id, table, path })
        })
    }

    /// The databases as they are now. One that cannot be read holds nothing, as for GIO, and
    /// leaves the snapshot not [`Snapshot::complete`]; one that does not exist is empty.
    pub fn snapshot(&self) -> Snapshot<'_> {
        self.read(true)
    }

    /// The system's databases as they are now, the user's not read: not [`Snapshot::complete`]
    /// when there is one.
    pub fn system_snapshot(&self) -> Snapshot<'_> {
        self.read(false)
    }

    fn read(&self, user: bool) -> Snapshot<'_> {
        let (mut of_system, mut of_user) = (LIMIT, LIMIT);
        // The last first: the size of the user's database never leaves out another's locks.
        let mut read: Vec<_> = self
            .databases
            .iter()
            .rev()
            .map(|database| {
                let left = match (database.system, user) {
                    (true, _) => &mut of_system,
                    (false, true) => &mut of_user,
                    (false, false) => return Err(io::ErrorKind::WouldBlock.into()),
                };
                match (&self.home, &database.writer) {
                    (Some(home), Some(name)) => {
                        let path = Path::new("dconf").join(name);
                        read_opened(&home.name(&path), home.file(&path, true), left)
                    }
                    _ => read_settings(&database.path, left),
                }
            })
            .collect();
        read.reverse();
        Snapshot {
            store: self,
            complete: read.iter().all(Result::is_ok),
            databases: read.into_iter().map(|data| data.ok().flatten()).collect(),
        }
    }
}

impl Schema<'_> {
    /// The key's default; `None` when the schema has no such key, or not of a type read here.
    pub fn default(&self, key: &str) -> Option<Value> {
        gvariant::schema_default(self.table.value(key)?)
    }

    /// The key's path in dconf.
    pub fn path(&self, key: &str) -> String {
        format!("{}{key}", self.path)
    }
}

/// Whether `table`, a database's locks, locks `path` or a directory above it.
fn locks(table: &Table<'_>, path: &str) -> bool {
    path.match_indices('/')
        .map(|(at, _)| path.get(..=at).unwrap_or_default())
        .chain([path])
        .any(|prefix| table.value(prefix).is_some())
}

impl Snapshot<'_> {
    fn table(&self, index: usize) -> Option<Table<'_>> {
        Table::root(self.databases.get(index)?.as_deref()?)
    }

    /// The databases after the user's, which is the first, or all of them when the first is the
    /// system's.
    fn beside_user(&self) -> Range<usize> {
        let first = self.store.databases.first();
        usize::from(first.is_some_and(|first| !first.system))..self.databases.len()
    }

    /// The last database whose locks name `path`; `None` when none does.
    fn lock_level(&self, path: &str) -> Option<usize> {
        self.beside_user().rev().find(|index| {
            self.table(*index)
                .and_then(|table| table.table(LOCKS))
                .is_some_and(|table| locks(&table, path))
        })
    }

    /// The value of `key` of `schema`: a database's, of the key's type, else the default.
    /// `None` when the schema has no such key.
    pub fn read(&self, schema: &Schema<'_>, key: &str) -> Option<Value> {
        let default = schema.default(key)?;
        let path = schema.path(key);
        let stored = (self.lock_level(&path).unwrap_or(0)..self.databases.len())
            .find_map(|index| gvariant::from_variant(self.table(index)?.value(&path)?));
        Some(match stored {
            Some(value) if value.kind() == default.kind() => value,
            _ => default,
        })
    }

    /// All of `key` of `schema`; `None` when the schema has no such key.
    pub fn key(&self, schema: &Schema<'_>, key: &str) -> Option<Key> {
        let value = self.read(schema, key)?;
        let default = schema.default(key)?;
        let path = schema.path(key);
        let held = |index: usize| {
            gvariant::from_variant(self.table(index)?.value(&path)?)
                .filter(|held| held.kind() == default.kind())
        };
        let locked = self.lock_level(&path);
        let database = self
            .store
            .databases
            .first()
            .filter(|_| locked.is_none())
            .and_then(|database| database.writer.clone());
        let system = self.beside_user();
        Some(Key {
            user: database.as_ref().and_then(|_| held(0)),
            unset: (locked.unwrap_or(system.start)..system.end)
                .find_map(held)
                .unwrap_or_else(|| default.clone()),
            locked: locked.is_some(),
            path,
            value,
            database,
        })
    }

    /// Whether `value` may be written to `key` of `schema`: the schema has the key, of the
    /// value's type, the profile's first database is the user's and no other locks the key.
    pub fn check(&self, schema: &Schema<'_>, key: &str, value: &Value) -> io::Result<String> {
        let id = schema.id;
        let default = schema.default(key).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("the schema {id} has no key {key}"),
            )
        })?;
        if default.kind() != value.kind() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("the key {key} of {id} is not of the type written"),
            ));
        }
        let path = schema.path(key);
        let writable = self
            .store
            .databases
            .first()
            .is_some_and(|database| database.writer.is_some());
        if !writable || self.lock_level(&path).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the key {key} of {id} is locked"),
            ));
        }
        Ok(path)
    }
}

/// How long a write waits for the session bus and dconf's service, connection and activation
/// included, before it gives up: the callers write from a surface's thread, which a stalled bus
/// or a hung service would otherwise freeze, since zbus sets no timeout of its own.
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);

impl Store {
    /// Writes `changes`, each a key's path and its value, in one change through dconf's
    /// service, which has written the user's database when the call returns. The caller has
    /// checked each key with [`Snapshot::check`]. It blocks the calling thread on zbus's own
    /// runtime for at most [`WRITE_TIMEOUT`], the connection to the bus included, and returns
    /// `TimedOut`, logged, when the bus or the service does not answer in time. A change already
    /// sent may still be applied after that, late: the appearance's watch then reports it.
    /// Never call it from a tokio task: zbus's runtime cannot block inside another runtime's
    /// thread.
    pub fn write(&self, changes: &[(String, Value)]) -> io::Result<()> {
        let Some(name) = self
            .databases
            .first()
            .and_then(|database| database.writer.as_deref())
        else {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the profile has no user database to write",
            ));
        };
        let entries: Vec<(&str, Option<&Value>)> = changes
            .iter()
            .map(|(path, value)| (path.as_str(), Some(value)))
            .collect();
        write_to(name, &entries)
    }
}

/// Writes `changes`, each a key's path and its value, `None` to reset it, to the user's
/// database `database`, as [`Store::write`] does, and with its limits: it opens no file.
pub fn write_to(database: &str, changes: &[(&str, Option<&Value>)]) -> io::Result<()> {
    let blob = gvariant::changeset(changes);
    let object = format!("/ca/desrt/dconf/Writer/{database}");
    // zbus's own runtime, on this thread: the callers run on no runtime of theirs.
    // One deadline for the connection, its authentication and the call, made inside zbus's
    // runtime, which has the timers it needs: tokio's timeout needs a runtime when it is made.
    let written = zbus::block_on(async {
        tokio::time::timeout(WRITE_TIMEOUT, async {
            let bus = zbus::Connection::session().await?;
            bus.call_method(
                Some(SERVICE),
                object.as_str(),
                Some(WRITER),
                "Change",
                &blob,
            )
            .await
            .map(drop)
        })
        .await
    });
    match written {
        Ok(written) => {
            written.map_err(|error| io::Error::other(format!("dconf's writer: {error}")))
        }
        Err(_) => {
            tracing::warn!(timeout = ?WRITE_TIMEOUT, "dconf's writer did not answer in time");
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "dconf's writer did not answer in time",
            ))
        }
    }
}

/// The entry of the fuzz target `style_dconf` (`athanor-fuzz-entries`): reads `data` as a
/// database and as a compiled schema file, each key the appearance reads with its locks and its
/// default, as the store reads a file from the user's home. Returns how many values decoded.
pub fn fuzz_read(data: &[u8]) -> usize {
    let Some(root) = Table::root(data) else {
        return 0;
    };
    let paths = [
        "/org/gnome/desktop/interface/color-scheme",
        "/org/gnome/desktop/a11y/interface/high-contrast",
        "/org/gnome/desktop/interface/text-scaling-factor",
    ];
    let lock_table = root.table(LOCKS);
    let mut decoded = 0usize;
    for path in paths {
        decoded = decoded.saturating_add(usize::from(
            root.value(path).and_then(gvariant::from_variant).is_some(),
        ));
        if let Some(table) = &lock_table {
            decoded = decoded.saturating_add(usize::from(locks(table, path)));
        }
    }
    for (id, key) in [
        ("org.gnome.desktop.interface", "color-scheme"),
        ("org.gnome.desktop.a11y.interface", "high-contrast"),
    ] {
        if let Some(schema) = root.table(id) {
            let path = schema.value(".path").and_then(gvariant::string);
            let default = schema.value(key).and_then(gvariant::schema_default);
            decoded = decoded
                .saturating_add(usize::from(path.is_some()))
                .saturating_add(usize::from(default.is_some()));
        }
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_lists_its_databases_in_order() {
        let config = Path::new("/home/u/.config");
        let text = "# a comment\nuser-db:user\n  system-db:local # the site's\nfile-db:/opt/db\n\
                    service-db:keyfile/user\nsystem-db:../x\nnonsense\n";
        for system in [false, true] {
            let of = |path: &str| Database {
                system,
                ..Database::read_only(path)
            };
            assert_eq!(
                parse_profile(text, Some(config), system),
                [
                    Database {
                        path: config.join("dconf/user"),
                        writer: Some("user".into()),
                        system: false,
                    },
                    of("/etc/dconf/db/local"),
                    of("/opt/db"),
                ]
            );
        }
        assert!(
            parse_profile("user-db:user", None, true).is_empty(),
            "no home, no user database"
        );
    }

    /// A profile the environment chooses adds databases, and takes none of the system's away.
    #[test]
    fn a_chosen_profile_keeps_the_databases_of_the_system() {
        let config = Some(Path::new("/home/u/.config"));
        let system = "user-db:user\nsystem-db:local\nsystem-db:site\n";
        let named = |own: &str| {
            let own = parse_profile(own, config, false);
            beside(parse_profile(system, config, true), own)
                .into_iter()
                .map(|database| (database.path.display().to_string(), database.system))
                .collect::<Vec<_>>()
        };
        let locals = [
            ("/etc/dconf/db/local".to_owned(), true),
            ("/etc/dconf/db/site".to_owned(), true),
        ];
        assert_eq!(named(""), locals);
        assert_eq!(named("system-db:site"), locals, "in the system's order");
        let mine = [
            ("/home/u/.config/dconf/mine".to_owned(), false),
            ("/home/u/db".to_owned(), false),
        ];
        assert_eq!(
            named("user-db:mine\nfile-db:/home/u/db"),
            [mine, locals].concat()
        );
    }
}
