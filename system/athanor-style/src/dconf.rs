//! The appearance keys read from dconf and written to it without GIO (#1877): the schemas from
//! GLib's compiled files, the values from the databases of the user's dconf profile, and each
//! write through dconf's own service, `ca.desrt.dconf.Writer`, on the session bus.
//!
//! A key reads as GIO reads it: the value of the first database of the profile that holds it,
//! from the database that locks it when one does, of the key's type, else the schema's default
//! with the vendor overrides `glib-compile-schemas` applied. Not read: a default per desktop
//! (`[schema:DESKTOP]` in an override) and the range of an enumerated key, which only a value
//! written past GSettings can leave, and which the appearance's readers treat as unknown alike.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};

pub use crate::gvariant::Value;

use crate::gvariant;
use crate::gvdb::Table;

/// dconf's writer on the session bus.
const SERVICE: &str = "ca.desrt.dconf";
const WRITER: &str = "ca.desrt.dconf.Writer";
/// The name of the system databases' table of locks.
const LOCKS: &str = ".locks";

/// A non-empty variable of the environment.
fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `$XDG_CONFIG_HOME`, or `~/.config`.
fn config_home() -> Option<PathBuf> {
    var("XDG_CONFIG_HOME").or_else(|| Some(var("HOME")?.join(".config")))
}

/// The directory of the user's databases, `$XDG_CONFIG_HOME/dconf`, which dconf's service
/// replaces a database in at each change.
pub fn user_dir() -> Option<PathBuf> {
    Some(config_home()?.join("dconf"))
}

/// An inotify watch on [`user_dir`], where dconf's service replaces the user's database at each
/// change, and on its parent until the directory exists. Its descriptor is readable when
/// [`Changes::take`] has something to take.
#[derive(Debug)]
pub struct Changes {
    inotify: Inotify,
    dir: PathBuf,
    /// The watch on the directory's parent, which reports the directory's creation.
    parent: Option<WatchDescriptor>,
}

impl Changes {
    /// The watch; an error when there is no home directory or inotify refuses.
    pub fn new() -> io::Result<Changes> {
        let dir = user_dir()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))?;
        let home = dir.parent().unwrap_or(&dir);
        let inotify = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
        // A parent the confinement hides still leaves the database's own directory followed.
        let parent = inotify
            .add_watch(
                home,
                AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO | AddWatchFlags::IN_ONLYDIR,
            )
            .inspect_err(|error| {
                tracing::warn!(%error, dir = %home.display(), "a dconf directory made later is not followed")
            })
            .ok();
        let changes = Changes {
            inotify,
            dir,
            parent,
        };
        changes.follow_dir();
        Ok(changes)
    }

    /// Watches the database's directory, when it exists.
    fn follow_dir(&self) {
        let flags = AddWatchFlags::IN_CLOSE_WRITE
            | AddWatchFlags::IN_MOVED_TO
            | AddWatchFlags::IN_MOVED_FROM
            | AddWatchFlags::IN_CREATE
            | AddWatchFlags::IN_DELETE
            | AddWatchFlags::IN_ONLYDIR;
        match self.inotify.add_watch(&self.dir, flags) {
            Ok(_) | Err(nix::errno::Errno::ENOENT) => {}
            Err(error) => tracing::warn!(
                %error,
                dir = %self.dir.display(),
                "dconf is not followed; a change applies at the next start"
            ),
        }
    }

    /// Takes the events that came, without waiting: whether a database may have changed. A
    /// directory made since is followed from now on, and counts as a change, since a database
    /// written in it before is not reported.
    pub fn take(&self) -> io::Result<bool> {
        let events = match self.inotify.read_events() {
            Ok(events) => events,
            Err(nix::errno::Errno::EAGAIN) => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let (mut created, mut seen) = (false, false);
        for event in events {
            if Some(event.wd) != self.parent {
                seen = true;
            } else if event.name.as_deref() == Some("dconf".as_ref()) {
                created = true;
            }
        }
        if created {
            self.follow_dir();
        }
        Ok(created || seen)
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

/// The directories GIO looks for compiled schemas in, first found first used:
/// `$GSETTINGS_SCHEMA_DIR`'s, then `$XDG_DATA_HOME`'s and `$XDG_DATA_DIRS`', each under
/// `glib-2.0/schemas` (GLib's `initialise_schema_sources`).
fn schema_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("GSETTINGS_SCHEMA_DIR")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    let data_home = var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")));
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "/usr/local/share/:/usr/share/".into());
    dirs.extend(
        data_home
            .into_iter()
            .chain(std::env::split_paths(&data_dirs))
            .map(|dir| dir.join("glib-2.0/schemas")),
    );
    dirs.retain(|dir| !dir.as_os_str().is_empty());
    dirs
}

/// The compiled schema files of `dirs` that can be read, in their order.
fn compiled(dirs: &[PathBuf]) -> Vec<Arc<[u8]>> {
    dirs.iter()
        .filter_map(|dir| std::fs::read(dir.join("gschemas.compiled")).ok())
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
}

impl Database {
    /// A database read from `path` and never written: a system database, or a test's fixture.
    pub fn read_only(path: impl Into<PathBuf>) -> Database {
        Database {
            path: path.into(),
            writer: None,
        }
    }
}

/// The databases a profile's text names, in its order (`dconf(7)`, PROFILES): `user-db:`,
/// `system-db:` and `file-db:`. A `service-db:` or an unknown line is left out and logged.
fn parse_profile(text: &str, config: Option<&Path>) -> Vec<Database> {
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
                })
            }
            Some(("system-db", name)) if !name.is_empty() && !name.contains('/') => {
                Some(Database::read_only(Path::new("/etc/dconf/db").join(name)))
            }
            Some(("file-db", path)) if path.starts_with('/') => Some(Database::read_only(path)),
            _ => None,
        };
        match database {
            Some(database) => databases.push(database),
            None => tracing::warn!(
                line,
                "a dconf profile line this reader does not take is left out"
            ),
        }
    }
    databases
}

/// The databases of the user's dconf profile, found as dconf finds it: the mandatory profile
/// `/run/dconf/user/<uid>`; else `$DCONF_PROFILE`, a name under `/etc/dconf/profile` or the
/// data directories, or an absolute path, which must open; else
/// `$XDG_RUNTIME_DIR/dconf/profile`; else the profile `user`; else `user-db:user` alone.
fn profile() -> Vec<Database> {
    let config = config_home();
    let read = |path: &Path| std::fs::read_to_string(path).ok();
    let named = |name: &str| {
        if name.starts_with('/') {
            return read(Path::new(name));
        }
        let data_dirs = std::env::var_os("XDG_DATA_DIRS")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "/usr/local/share/:/usr/share/".into());
        std::iter::once(PathBuf::from("/etc"))
            .chain(std::env::split_paths(&data_dirs))
            .find_map(|dir| read(&dir.join("dconf/profile").join(name)))
    };
    let uid = nix::unistd::getuid();
    let text = read(Path::new(&format!("/run/dconf/user/{uid}")))
        .or_else(|| match std::env::var("DCONF_PROFILE") {
            Ok(name) => Some(named(&name).unwrap_or_else(|| {
                tracing::warn!(profile = %name, "dconf's profile does not open: no database");
                String::new()
            })),
            Err(_) => None,
        })
        .or_else(|| read(&var("XDG_RUNTIME_DIR")?.join("dconf/profile")))
        .or_else(|| named("user"))
        .unwrap_or_else(|| "user-db:user".to_owned());
    parse_profile(&text, config.as_deref())
}

/// The schema files of the system, read once per process as GIO reads them.
fn system_schemas() -> Vec<Arc<[u8]>> {
    static SCHEMAS: OnceLock<Vec<Arc<[u8]>>> = OnceLock::new();
    SCHEMAS.get_or_init(|| compiled(&schema_dirs())).clone()
}

/// Where the keys are read and written: the compiled schemas and the profile's databases.
pub struct Store {
    schemas: Vec<Arc<[u8]>>,
    databases: Vec<Database>,
}

/// The databases of a [`Store`], read now.
pub struct Snapshot<'a> {
    store: &'a Store,
    databases: Vec<Option<Vec<u8>>>,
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
        Store {
            schemas: system_schemas(),
            databases: profile(),
        }
    }

    /// The schemas compiled in `schema_dirs`, first found first used, and `databases`, the
    /// first the user's: a fixture of a test, which nothing writes to.
    pub fn new(schema_dirs: &[PathBuf], databases: Vec<Database>) -> Store {
        Store {
            schemas: compiled(schema_dirs),
            databases,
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

    /// The databases as they are now. One that cannot be read holds nothing, as for GIO.
    pub fn snapshot(&self) -> Snapshot<'_> {
        Snapshot {
            store: self,
            databases: self
                .databases
                .iter()
                .map(|database| std::fs::read(&database.path).ok())
                .collect(),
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

    /// The last database whose locks name `path`; the user's, 0, when none does.
    fn lock_level(&self, path: &str) -> usize {
        (1..self.databases.len())
            .rev()
            .find(|index| {
                self.table(*index)
                    .and_then(|table| table.table(LOCKS))
                    .is_some_and(|table| locks(&table, path))
            })
            .unwrap_or(0)
    }

    /// The value of `key` of `schema`: a database's, of the key's type, else the default.
    /// `None` when the schema has no such key.
    pub fn read(&self, schema: &Schema<'_>, key: &str) -> Option<Value> {
        let default = schema.default(key)?;
        let path = schema.path(key);
        let stored = (self.lock_level(&path)..self.databases.len())
            .find_map(|index| gvariant::from_variant(self.table(index)?.value(&path)?));
        Some(match stored {
            Some(value) if value.kind() == default.kind() => value,
            _ => default,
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
        if !writable || self.lock_level(&path) != 0 {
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
        let blob = gvariant::changeset(&entries);
        let object = format!("/ca/desrt/dconf/Writer/{name}");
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
        assert_eq!(
            parse_profile(text, Some(config)),
            [
                Database {
                    path: config.join("dconf/user"),
                    writer: Some("user".into()),
                },
                Database::read_only("/etc/dconf/db/local"),
                Database::read_only("/opt/db"),
            ]
        );
        assert!(
            parse_profile("user-db:user", None).is_empty(),
            "no home, no user database"
        );
    }
}
