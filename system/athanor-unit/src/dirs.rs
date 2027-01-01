//! The directories a user unit of the shell uses, from the environment its unit gives it. A relative or
//! empty value counts as unset (XDG Base Directory Specification).

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use nix::errno::Errno;
use nix::fcntl::{OFlag, OpenHow, ResolveFlag};
use nix::sys::stat::Mode;

/// A descriptor this module opened and checked: what a Landlock write grant names
/// (`sandbox::restrict`, `sandbox::restrict_writes`). Its field is private, so only the
/// functions here build one, and a grant is never a descriptor opened some other way:
///
/// ```compile_fail
/// fn grant(dir: std::fs::File) {
///     let _ = athanor_unit::sandbox::restrict_writes(&[dir], &[]);
/// }
/// ```
#[derive(Debug)]
pub struct Checked(OwnedFd);

impl AsFd for Checked {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// A node `owned_node` opened, whose owner it does not check: what a grant of one node
/// names (`sandbox::restrict_writes`, `sandbox::restrict_with_nodes`), never a directory grant,
/// so it cannot widen one:
///
/// ```compile_fail
/// fn grant(node: athanor_unit::dirs::CheckedNode) {
///     let _ = athanor_unit::sandbox::restrict_writes(&[node], &[]);
/// }
/// ```
#[derive(Debug)]
pub struct CheckedNode(OwnedFd);

impl AsFd for CheckedNode {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// `runtime/name`, created with mode 0700 if missing, opened once without following a link and
/// checked on that descriptor: a directory, owned by the owner of `runtime`, of mode 0700.
/// Another process of the user could otherwise point a confined daemon's writes elsewhere. The
/// descriptor is what a Landlock grant names (`sandbox::restrict`): a link swapped in for the
/// path after the check widens nothing. `runtime` is reached by `walk`, which refuses a link
/// in it or above it unless root alone writes the directory that holds the link; `name` is
/// created and opened relative to that descriptor, and is never a link.
pub fn private_dir(runtime: &Path, name: &str) -> io::Result<Checked> {
    let dir = runtime.join(name);
    let refuse = |why: String| refused(&dir, &why);
    if Path::new(name).file_name() != Some(OsStr::new(name)) {
        return Err(refuse("is not one name in its directory".to_owned()));
    }
    let parent = walk(runtime, &dir)?;
    match nix::sys::stat::mkdirat(&parent, name, Mode::S_IRWXU) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(e) => return Err(e.into()),
    }
    let opened = open_last(&parent, OsStr::new(name), OFlag::O_DIRECTORY)
        .map_err(|e| refuse(format!("is not a directory, or is a link: {e}")))?;
    let owner = parent.metadata()?.uid();
    let found = opened.metadata()?;
    if !found.file_type().is_dir() {
        return Err(refuse("is not a directory".to_owned()));
    }
    if found.uid() != owner {
        return Err(refuse("is not owned by the user".to_owned()));
    }
    if found.permissions().mode() & 0o7777 != 0o700 {
        return Err(refuse("does not have mode 0700".to_owned()));
    }
    Ok(Checked(opened.into()))
}

/// `path`, a directory a write grant names: opened once with O_PATH, without following a link
/// in its last component, and checked on that descriptor: a directory owned by the process's
/// user or by root (`/tmp`), never another user's. The descriptor is what the grant names
/// (`sandbox::restrict`, `sandbox::restrict_writes`), so a link put at the path before the
/// open is refused, and one swapped in after it widens nothing. The components above the last
/// are reached by `walk`, which refuses a link in them unless root alone writes the directory
/// that holds it (`/home`, a link to `var/home`).
pub fn owned_dir(path: &Path) -> io::Result<Checked> {
    checked_dir(path, true)
}

/// `owned_dir` for a directory only the process's own user may own, root included, so that a
/// root-owned directory is never granted. The path is walked as `owned_dir` walks it: a link
/// in a directory that root alone does not write (a dotfiles tree) is refused, and a caller
/// whose path may hold one resolves it first (the layout chooser canonicalises its document's
/// directory). The owner is read from the same descriptor the grant names.
pub fn own_dir(path: &Path) -> io::Result<Checked> {
    checked_dir(path, false)
}

/// `path`, names alone and at least one, beneath the directory `folder` held open: a directory of
/// the process's own user, on the mount `folder` is on. A way through another mount is an error
/// (`CrossesDevices`). A link is followed to another directory beneath `folder`, and is an error
/// when it leads out of it or starts from `/`. For a read grant, which a link can only move to
/// another directory of the same user beneath the same one.
pub fn own_dir_beneath(folder: BorrowedFd<'_>, path: &Path) -> io::Result<Checked> {
    let named = |part| matches!(part, Component::Normal(_));
    if path.as_os_str().is_empty() || !path.components().all(named) {
        return Err(refused(path, "is not a name beneath a directory"));
    }
    let how = OpenHow::new()
        .flags(OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC)
        .resolve(
            ResolveFlag::RESOLVE_BENEATH
                | ResolveFlag::RESOLVE_NO_XDEV
                | ResolveFlag::RESOLVE_NO_MAGICLINKS,
        );
    let open = || nix::fcntl::openat2(folder, path, how);
    // EAGAIN, three tries at most: something was renamed or mounted, anywhere in the system, while
    // the kernel followed a `..`, as a link may hold.
    let again = |error| match error {
        nix::errno::Errno::EAGAIN => open(),
        error => Err(error),
    };
    let opened = fs::File::from(open().or_else(again).or_else(again)?);
    if opened.metadata()?.uid() != nix::unistd::geteuid().as_raw() {
        return Err(refused(path, "is owned by another user"));
    }
    Ok(Checked(opened.into()))
}

fn checked_dir(path: &Path, root_ok: bool) -> io::Result<Checked> {
    let (opened, found) = not_a_link(path, OFlag::O_DIRECTORY)?;
    let owner = found.uid();
    if owner != nix::unistd::geteuid().as_raw() && !(root_ok && owner == 0) {
        return Err(refused(path, "is owned by another user"));
    }
    Ok(Checked(opened.into()))
}

/// `path`, a node of the system's that a grant names (`/dev/dri`, `/dev/null`, `/dev/rfkill`):
/// opened as `owned_dir` opens a directory, of any kind other than a link. Its owner is not
/// checked: no user can put anything at those paths, and in a user namespace that does not map
/// root (the shell rig's container, the greeter's sandbox) their owner reads as the overflow id.
pub fn owned_node(path: &Path) -> io::Result<CheckedNode> {
    not_a_link(path, OFlag::empty()).map(|(opened, _)| CheckedNode(opened.into()))
}

/// Each of `paths` that exists, opened by `open` (`owned_dir`, `owned_node`). One that fails its
/// check is left out with a warning, so that a grant only narrows; a missing one is skipped, as
/// Landlock has nothing to hold on to.
pub fn existing<T>(paths: &[&Path], open: fn(&Path) -> io::Result<T>) -> Vec<T> {
    paths
        .iter()
        .filter_map(|path| match open(path) {
            Ok(fd) => Some(fd),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                let path = crate::text::line(&path.display().to_string(), usize::MAX);
                tracing::warn!(%error, %path, "not granted: it fails the check");
                None
            }
        })
        .collect()
}

/// `private_dir` of each of `names` in `runtime`. One that fails is left out with a warning, so
/// that a grant only narrows.
pub fn private_dirs(runtime: &Path, names: &[&str]) -> Vec<Checked> {
    names
        .iter()
        .filter_map(|name| {
            private_dir(runtime, name)
                .map_err(
                    |error| tracing::warn!(%error, dir = name, "not granted: it fails the check"),
                )
                .ok()
        })
        .collect()
}

/// `error`, which a check of this module returned for `path`, as the error a confining caller
/// stops with: "`path` is not granted: `error`", of the same kind. The whole message is one
/// line, as `refused` makes it, so that the caller puts nothing raw in front of the refusal: a
/// newline in the path would otherwise forge a record of the journal it is logged to.
pub fn not_granted(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        crate::text::line(
            &format!("{} is not granted: {error}", path.display()),
            usize::MAX,
        ),
    )
}

fn refused(path: &Path, why: &str) -> io::Error {
    // The path, a link's name and its target are the user's to choose: one line, so that a
    // newline in them cannot forge a record of the journal the refusal is logged to.
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        crate::text::line(&format!("{} {why}", path.display()), usize::MAX),
    )
}

/// `path` opened with O_PATH, O_NOFOLLOW and `kind`, its last component relative to the
/// directory `walk` reached, and what fstat says of it; refused when it is a link, or not a
/// directory when `kind` holds O_DIRECTORY.
fn not_a_link(path: &Path, kind: OFlag) -> io::Result<(fs::File, fs::Metadata)> {
    if path.as_os_str().is_empty() {
        return Err(io::ErrorKind::NotFound.into());
    }
    let opened = match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => open_last(&walk(parent, path)?, name, kind)?,
        // `/`, or a path that ends in `..`: no last name that could be a link.
        _ => walk(path, path)?,
    };
    let found = opened.metadata()?;
    if found.file_type().is_symlink() {
        return Err(refused(path, "is a link"));
    }
    if kind.contains(OFlag::O_DIRECTORY) && !found.is_dir() {
        return Err(refused(path, "is not a directory"));
    }
    Ok((opened, found))
}

/// The links one walk follows before it fails with ELOOP, as the kernel's own limit.
const MAX_LINKS: usize = 40;

/// The directory `path` names, reached one component at a time: each opened with O_PATH and
/// O_NOFOLLOW relative to the descriptor of the one before, never by path. A link is followed
/// only when root alone writes the directory that holds it (`root_alone_writes`: `/` holds
/// `/home`, a link to `var/home`), and its target is walked by the same rule; any other link
/// is refused, as another process of the user could put it there to move a grant to another
/// directory the user writes. `shown` is the path the refusal names.
fn walk(path: &Path, shown: &Path) -> io::Result<fs::File> {
    let mut dir = start(path.has_root())?;
    // The path of `dir` as reached, for the refusal to name the link: every link on the way is
    // resolved here, so `..` takes off the last name.
    let mut reached = PathBuf::from(if path.has_root() { "/" } else { "" });
    let mut rest = components(path);
    let mut links: usize = 0;
    while let Some(name) = rest.pop() {
        let next = open_last(&dir, &name, OFlag::empty())?;
        if !next.metadata()?.file_type().is_symlink() {
            dir = next;
            if name == ".." {
                reached.pop();
            } else {
                reached.push(&name);
            }
            continue;
        }
        let target = PathBuf::from(nix::fcntl::readlinkat(&dir, name.as_os_str())?);
        if !root_alone_writes(&dir.metadata()?)? {
            return Err(refused(
                shown,
                &format!(
                    "passes through {} -> {}, a link in a directory that root alone does not \
                     write; replace the link with a real directory",
                    reached.join(&name).display(),
                    target.display()
                ),
            ));
        }
        links = links.saturating_add(1);
        if links > MAX_LINKS {
            return Err(Errno::ELOOP.into());
        }
        if target.has_root() {
            dir = start(true)?;
            reached = PathBuf::from("/");
        }
        rest.extend(components(&target));
    }
    Ok(dir)
}

/// Whether root alone writes `holder`, as far as the link rule goes: not writable by group or
/// others, and owned by root, or `/` itself, whoever owns it but the user. Every sandboxed
/// unit of the user's manager runs in a user namespace that maps the user's uid alone
/// (systemd.exec(5), `PrivateUsers=`), where root's directories read as the overflow id and
/// cannot be told from another user's. `/` is known by its device and inode instead of its
/// owner: whoever owns it already decides every path, so a link in it moves a grant nowhere
/// its owner could not (#1490).
fn root_alone_writes(holder: &fs::Metadata) -> io::Result<bool> {
    if holder.mode() & 0o022 != 0 {
        return Ok(false);
    }
    if holder.uid() == 0 {
        return Ok(true);
    }
    let root = start(true)?.metadata()?;
    Ok((holder.dev(), holder.ino()) == (root.dev(), root.ino())
        && holder.uid() != nix::unistd::geteuid().as_raw())
}

/// `/`, or the working directory, where a walk starts.
fn start(absolute: bool) -> io::Result<fs::File> {
    let from = if absolute { "/" } else { "." };
    let flags = OFlag::O_PATH | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC;
    Ok(nix::fcntl::openat(nix::fcntl::AT_FDCWD, from, flags, Mode::empty())?.into())
}

/// `name` in `dir`, opened with O_PATH, O_NOFOLLOW, O_CLOEXEC and `kind`: a link opens as
/// itself.
fn open_last(dir: &fs::File, name: &OsStr, kind: OFlag) -> io::Result<fs::File> {
    let flags = OFlag::O_PATH | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | kind;
    Ok(nix::fcntl::openat(dir, name, flags, Mode::empty())?.into())
}

/// The names of `path`, last first, for a walk to pop: the root and `.` are left out, since a
/// walk starts at `/` or the working directory and `.` moves nowhere; `..` is opened as a name,
/// so the kernel resolves it from the directory reached, as a lookup by path would.
fn components(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some(OsString::from("..")),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dirs {
    /// The unit's own runtime directory, `%t/<unit>`.
    pub unit_runtime: PathBuf,
    /// The crash-loop record (doc_shell.md, SH8), in the unit's runtime directory.
    pub failures: PathBuf,
    /// `$XDG_CONFIG_HOME`: the layout document and the favourites.
    pub config: PathBuf,
    /// `$XDG_CACHE_HOME`: GTK's and fontconfig's caches.
    pub cache: PathBuf,
    /// `$XDG_RUNTIME_DIR`: the socket directories of launched applications (BR2) and dconf.
    pub runtime: PathBuf,
}

impl Dirs {
    /// `unit` names the unit's own runtime directory, `athanor-bar` or `athanor-dock`.
    pub fn from_vars(unit: &str, var: impl Fn(&str) -> Option<OsString>) -> Option<Dirs> {
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
        let home = absolute("HOME");
        let config = absolute("XDG_CONFIG_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".config")))?;
        let cache =
            absolute("XDG_CACHE_HOME").or_else(|| home.as_ref().map(|home| home.join(".cache")))?;
        let runtime = absolute("XDG_RUNTIME_DIR")?;
        // RuntimeDirectory=<unit> athanor (the second entry is launch()'s own use, for a
        // started application's security context) makes systemd set RUNTIME_DIRECTORY to both
        // paths, colon-separated in the declared order: not a single path, so `absolute` above
        // cannot be used here. Picking the entry named after the unit keeps this right
        // regardless of that order.
        let unit_runtime = var("RUNTIME_DIRECTORY")
            .and_then(|value| value.into_string().ok())
            .and_then(|value| {
                value
                    .split(':')
                    .map(PathBuf::from)
                    .find(|dir| dir.file_name() == Some(OsStr::new(unit)))
            })
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| runtime.join(unit));
        Some(Dirs {
            failures: unit_runtime.join("failures"),
            unit_runtime,
            config,
            cache,
            runtime,
        })
    }
}

/// The directories a confined unit reads its grants from, resolved from its environment as the
/// XDG base directory specification resolves them. A variable that is unset or not absolute
/// counts as unset, so a relative value grants nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Env {
    /// `$HOME`.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
    pub config: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, else `$HOME/.local/share`.
    pub data: Option<PathBuf>,
    /// The absolute entries of `$XDG_DATA_DIRS`, else `/usr/local/share` and `/usr/share`.
    pub data_dirs: Vec<PathBuf>,
    /// The absolute entries of `$GSETTINGS_SCHEMA_DIR`, which GLib reads besides the data
    /// directories' `glib-2.0/schemas`.
    pub schema_dirs: Vec<PathBuf>,
    /// `$XDG_RUNTIME_DIR`.
    pub runtime: Option<PathBuf>,
}

impl Env {
    /// From the environment as `var` reads it.
    pub fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Env {
        let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
        let list = |name: &str| -> Vec<PathBuf> {
            var(name)
                .map(|value| {
                    std::env::split_paths(&value)
                        .filter(|p| p.is_absolute())
                        .collect()
                })
                .unwrap_or_default()
        };
        let home = absolute("HOME");
        let config =
            absolute("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
        let data =
            absolute("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let mut data_dirs = list("XDG_DATA_DIRS");
        if data_dirs.is_empty() {
            data_dirs = vec!["/usr/local/share".into(), "/usr/share".into()];
        }
        Env {
            home,
            config,
            data,
            data_dirs,
            schema_dirs: list("GSETTINGS_SCHEMA_DIR"),
            runtime: absolute("XDG_RUNTIME_DIR"),
        }
    }

    /// The user's data directory, then each of the data directories.
    pub fn data_trees(&self) -> impl Iterator<Item = &PathBuf> {
        self.data.iter().chain(&self.data_dirs)
    }
}

/// Each of `subdirs` beneath each of `trees`, tree by tree.
pub fn reads<'a>(trees: impl IntoIterator<Item = &'a PathBuf>, subdirs: &[&str]) -> Vec<PathBuf> {
    trees
        .into_iter()
        .flat_map(|tree| subdirs.iter().map(move |sub| tree.join(sub)))
        .collect()
}

/// `/usr` and `/etc`, then `read` without the paths beneath `/usr`, which `/usr` already
/// grants, and without a path that repeats the one before it.
pub fn beside_system(read: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = vec!["/usr".into(), "/etc".into()];
    all.extend(read.into_iter().filter(|p| !p.starts_with("/usr")));
    all.dedup();
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox;
    use std::os::unix::fs::DirBuilderExt;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn the_environment_falls_back_as_xdg_says_and_drops_relative_values() {
        let found = Env::from_vars(env(&[
            ("HOME", "/home/u"),
            ("XDG_DATA_DIRS", "relative"),
            ("GSETTINGS_SCHEMA_DIR", "/opt/a:rel:/opt/b"),
            ("XDG_RUNTIME_DIR", "run"),
        ]));
        assert_eq!(
            found,
            Env {
                home: Some("/home/u".into()),
                config: Some("/home/u/.config".into()),
                data: Some("/home/u/.local/share".into()),
                data_dirs: vec!["/usr/local/share".into(), "/usr/share".into()],
                schema_dirs: vec!["/opt/a".into(), "/opt/b".into()],
                runtime: None,
            }
        );
        let set = Env::from_vars(env(&[
            ("HOME", "relative"),
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_DATA_HOME", "/d"),
            ("XDG_DATA_DIRS", "/x:/y"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
        ]));
        assert_eq!(set.home, None);
        assert_eq!(
            (set.config, set.data, set.data_dirs, set.runtime),
            (
                Some("/c".into()),
                Some("/d".into()),
                vec!["/x".into(), "/y".into()],
                Some("/run/user/1".into())
            )
        );
        assert_eq!(Env::from_vars(env(&[])).config, None);
    }

    #[test]
    fn reads_join_each_subdirectory_tree_by_tree_beside_the_system() {
        let trees = [PathBuf::from("/a"), PathBuf::from("/usr/share")];
        let read = beside_system(reads(&trees, &["x", "y"]));
        let read: Vec<&str> = read.iter().filter_map(|p| p.to_str()).collect();
        assert_eq!(read, ["/usr", "/etc", "/a/x", "/a/y"]);
        assert_eq!(
            beside_system(["/etc", "/o", "/o"].map(PathBuf::from)),
            ["/usr", "/etc", "/o"].map(PathBuf::from)
        );
    }

    fn runtime(name: &str) -> PathBuf {
        let runtime =
            std::env::temp_dir().join(format!("athanor-unit-{name}-{}", std::process::id()));
        fs::remove_dir_all(&runtime).ok();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&runtime)
            .expect("runtime");
        runtime
    }

    /// Removes a link, or a directory and what it holds, when dropped: after a failed
    /// assertion too, so that a red run leaves nothing behind in /tmp.
    struct Removed(PathBuf);

    impl Drop for Removed {
        fn drop(&mut self) {
            let removed = match fs::symlink_metadata(&self.0) {
                Ok(found) if found.is_dir() => fs::remove_dir_all(&self.0),
                _ => fs::remove_file(&self.0),
            };
            if let Err(error) = removed {
                eprintln!("cleanup of {}: {error}", self.0.display());
            }
        }
    }

    #[test]
    fn a_private_dir_is_created_or_checked() {
        let runtime = runtime("private");
        let made = runtime.join("d");
        private_dir(&runtime, "d").expect("created");
        assert_eq!(
            fs::metadata(&made).expect("made").permissions().mode() & 0o7777,
            0o700
        );
        private_dir(&runtime, "d").expect("an existing one that passes");

        fs::set_permissions(&made, fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(private_dir(&runtime, "d").is_err(), "mode 0755");
        fs::remove_dir(&made).expect("rmdir");

        fs::write(&made, b"").expect("file");
        assert!(private_dir(&runtime, "d").is_err(), "a file");
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn a_link_swapped_in_after_creation_is_refused() {
        let runtime = runtime("swapped");
        private_dir(&runtime, "d").expect("created");
        fs::rename(runtime.join("d"), runtime.join("moved")).expect("rename");
        std::os::unix::fs::symlink(runtime.join("moved"), runtime.join("d")).expect("symlink");
        let refused = private_dir(&runtime, "d").expect_err("a link to a good directory");
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{refused}");
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn the_grant_follows_the_descriptor_not_the_path() {
        let runtime = runtime("grant");
        let checked = private_dir(&runtime, "d").expect("created");
        // After the check, the path is swapped for a link to another directory of the user.
        fs::rename(runtime.join("d"), runtime.join("moved")).expect("rename");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(runtime.join("elsewhere"))
            .expect("elsewhere");
        std::os::unix::fs::symlink(runtime.join("elsewhere"), runtime.join("d")).expect("symlink");
        let thread_runtime = runtime.clone();
        // Landlock binds the thread that applies it: the test's other threads stay free.
        std::thread::spawn(move || {
            sandbox::restrict(&[], &[checked]).expect("confined");
            fs::write(thread_runtime.join("moved/file"), b"x").expect("the checked directory");
            let error = fs::write(thread_runtime.join("d/file"), b"x").expect_err("the link");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        })
        .join()
        .expect("the confined thread");
        assert!(!runtime.join("elsewhere/file").exists());
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn a_directory_beneath_another_is_the_users_and_on_its_mount() {
        let runtime = runtime("beneath");
        fs::create_dir_all(runtime.join("a/b")).expect("mkdir");
        fs::write(runtime.join("a/file"), b"x").expect("a file");
        std::os::unix::fs::symlink("a", runtime.join("link")).expect("the link");
        let held = fs::File::open(&runtime).expect("the directory");
        let beneath = |path: &str| own_dir_beneath(held.as_fd(), Path::new(path));
        for path in ["a", "a/b", "link/b"] {
            beneath(path).expect(path);
        }
        for path in ["", ".", "..", "a/../a", "/usr"] {
            let error = beneath(path).expect_err(path);
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{path:?}");
        }
        let error = |path| beneath(path).expect_err("no directory").kind();
        assert_eq!(error("missing"), io::ErrorKind::NotFound);
        assert_eq!(error("a/file"), io::ErrorKind::NotADirectory);
        // Out of `a`, by a link that starts there and by one that starts from `/`.
        let inner = fs::File::open(runtime.join("a")).expect("a");
        std::os::unix::fs::symlink("..", runtime.join("a/up")).expect("the link");
        std::os::unix::fs::symlink(runtime.join("a/b"), runtime.join("a/all")).expect("the link");
        for path in ["up", "all"] {
            let error = own_dir_beneath(inner.as_fd(), Path::new(path)).expect_err(path);
            assert_eq!(error.kind(), io::ErrorKind::CrossesDevices, "{path}");
        }
        let root = fs::File::open("/").expect("/");
        let proc = own_dir_beneath(root.as_fd(), Path::new("proc/self"));
        let error = proc.expect_err("another mount");
        assert_eq!(error.kind(), io::ErrorKind::CrossesDevices);
        // As in `an_own_dir_refuses_a_directory_of_root`.
        if !nix::unistd::geteuid().is_root() {
            let error = own_dir_beneath(root.as_fd(), Path::new("usr")).expect_err("root's");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn an_own_dir_refuses_a_directory_of_root() {
        // "/" must not be ours: not so when the suite runs as root. In a user namespace that
        // does not map root, "/" reads as the overflow id, which owned_dir refuses as well.
        if nix::unistd::geteuid().is_root() {
            eprintln!("skipped: the suite runs as root, which owns /");
            return;
        }
        if fs::metadata("/").expect("/").uid() == 0 {
            owned_dir(Path::new("/")).expect("root's directory passes owned_dir");
        } else {
            owned_dir(Path::new("/")).expect_err("a directory of the overflow id");
        }
        let error = own_dir(Path::new("/")).expect_err("root's directory");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().starts_with("/ is owned by another user"));
        let runtime = runtime("own");
        own_dir(&runtime).expect("a directory of the user's");
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn an_owned_dir_is_a_directory_and_never_a_link() {
        let runtime = runtime("owned");
        let (dir, file, link) = (runtime.join("d"), runtime.join("f"), runtime.join("l"));
        fs::create_dir(&dir).expect("mkdir");
        fs::write(&file, b"").expect("file");
        std::os::unix::fs::symlink(&dir, &link).expect("symlink");
        owned_dir(&dir).expect("a directory of the user's");
        assert!(owned_dir(&file).is_err(), "a file");
        assert!(owned_dir(&link).is_err(), "a link to a directory");
        owned_node(&file).expect("a node of any kind");
        assert!(owned_node(&link).is_err(), "a link");
        assert_eq!(
            existing(&[&dir, &link, &runtime.join("missing")], owned_dir).len(),
            1,
            "the link is left out and the missing one skipped"
        );
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn a_link_put_at_a_granted_path_does_not_widen_the_grant() {
        let runtime = runtime("link-grant");
        let (granted, elsewhere, cache) = (
            runtime.join("granted"),
            runtime.join("elsewhere"),
            runtime.join("cache"),
        );
        fs::create_dir(&granted).expect("granted");
        fs::create_dir(&elsewhere).expect("elsewhere");
        // Another process of the user puts a link at a path the program grants, before the grant.
        std::os::unix::fs::symlink(&elsewhere, &cache).expect("symlink");
        let thread_runtime = runtime.clone();
        std::thread::spawn(move || {
            let write = existing(&[&thread_runtime.join("granted"), &cache], owned_dir);
            sandbox::restrict_writes(&write, &[]).expect("confined");
            fs::write(thread_runtime.join("granted/file"), b"x").expect("the checked directory");
            let error = fs::write(cache.join("file"), b"x").expect_err("the link");
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        })
        .join()
        .expect("the confined thread");
        assert!(!elsewhere.join("file").exists());
        fs::remove_dir_all(&runtime).expect("cleanup");
    }

    #[test]
    fn a_link_in_a_directory_another_user_owns_is_refused() {
        // The holder is 0700, so only its owner decides: the user's own as a user, and, run as
        // root (the shell rig), handed to nobody, so that a dropped uid test turns this red.
        let runtime = runtime("other-owner");
        let _removed = Removed(runtime.clone());
        let (real, link) = (runtime.join("real"), runtime.join("link"));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&real)
            .expect("real");
        fs::create_dir(real.join("d")).expect("mkdir");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        if nix::unistd::geteuid().is_root() {
            let nobody = (
                nix::unistd::Uid::from_raw(65534),
                nix::unistd::Gid::from_raw(65534),
            );
            // Not checkable where nobody is not mapped (a user namespace that maps root alone).
            if nix::unistd::chown(&runtime, Some(nobody.0), Some(nobody.1)).is_err() {
                eprintln!("skipped: cannot hand the holder to nobody here");
                return;
            }
        }
        let error =
            owned_dir(&link.join("d")).expect_err("a link in a directory root does not own");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        // The link rule refused it, not a search permission the walk lacked.
        assert!(error.to_string().contains("passes through"), "{error}");
    }

    #[test]
    fn a_link_in_an_intermediate_component_is_refused() {
        let runtime = runtime("intermediate");
        let _removed = Removed(runtime.clone());
        let (real, link) = (runtime.join("real"), runtime.join("link"));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&real)
            .expect("real");
        private_dir(&real, "d").expect("the directory itself");
        // Another process of the user puts a link in a directory it writes, above the grant.
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        if nix::unistd::geteuid().is_root() {
            // Run as root (the shell rig), the holder is root's 0700, whose links are followed:
            // writable by its group, it is no longer root's alone.
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o770)).expect("chmod");
        }
        for (what, error) in [
            ("owned_dir", owned_dir(&link.join("d")).map(drop)),
            ("own_dir", own_dir(&link.join("d")).map(drop)),
            ("owned_node", owned_node(&link.join("d")).map(drop)),
            ("private_dir", private_dir(&link, "d").map(drop)),
            ("private_dir, new", private_dir(&link, "new").map(drop)),
        ] {
            let error = error.expect_err(what);
            assert_eq!(
                error.kind(),
                io::ErrorKind::PermissionDenied,
                "{what}: {error}"
            );
        }
        assert!(
            !real.join("new").exists(),
            "nothing is made through the link"
        );
        let error = owned_dir(&link.join("d")).expect_err("owned_dir");
        // The refusal names the link where the walk reached it, past every link it followed
        // (the temporary directory may lie under /home, a link to var/home).
        let reached = fs::canonicalize(&runtime).expect("canonical").join("link");
        assert_eq!(
            error.to_string(),
            format!(
                "{} passes through {} -> {}, a link in a directory that root alone does not \
                 write; replace the link with a real directory",
                link.join("d").display(),
                reached.display(),
                real.display()
            )
        );
    }

    #[test]
    fn a_private_dir_refusal_is_one_line() {
        let runtime = runtime("private-newline");
        let _removed = Removed(runtime.clone());
        // A runtime path holding a newline and a journal priority, its directory of mode 0755.
        let inner = runtime.join("a\n<2>b");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&inner)
            .expect("inner");
        fs::create_dir(inner.join("d")).expect("d");
        fs::set_permissions(inner.join("d"), fs::Permissions::from_mode(0o755)).expect("chmod");
        let message = private_dir(&inner, "d").expect_err("mode 0755").to_string();
        assert!(!message.contains('\n'), "{message:?}");
        assert!(
            message.contains("a<2>b/d does not have mode 0700"),
            "{message:?}"
        );
    }

    #[test]
    fn a_grant_refusal_is_one_line_of_the_same_kind() {
        // A path holding a newline, a journal priority and a right-to-left override.
        let path = Path::new("/run/a\n<2>b\u{202e}c");
        let error = not_granted(path, io::Error::new(io::ErrorKind::NotFound, "gone"));
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        let message = error.to_string();
        assert_eq!(message, "/run/a<2>bc is not granted: gone", "{message:?}");
    }

    #[test]
    fn a_refusal_naming_a_link_is_one_line() {
        let runtime = runtime("newline");
        let _removed = Removed(runtime.clone());
        // A link whose name and target hold a newline and a journal priority.
        let link = runtime.join("li\n<2>nk");
        std::os::unix::fs::symlink("x\n<2>forged", &link).expect("symlink");
        if nix::unistd::geteuid().is_root() {
            fs::set_permissions(&runtime, fs::Permissions::from_mode(0o770)).expect("chmod");
        }
        let message = owned_dir(&link.join("d"))
            .expect_err("the link")
            .to_string();
        assert!(!message.contains('\n'), "{message:?}");
        assert!(message.contains("li<2>nk -> x<2>forged"), "{message:?}");
    }

    #[test]
    fn a_link_in_a_directory_others_may_write_is_refused() {
        // The shared temporary directory, /tmp on a host, is root's but writable by everyone,
        // so a link in it is not root's alone. Not checkable where it is not root's 1777 (a
        // user namespace that does not map root, or a private TMPDIR).
        let shared = std::env::temp_dir();
        let holder = fs::metadata(&shared).expect("temporary directory");
        if holder.uid() != 0 || holder.mode() & 0o7777 != 0o1777 {
            eprintln!(
                "skipped: {} is not root's with mode 1777 here",
                shared.display()
            );
            return;
        }
        let runtime = runtime("writable-holder");
        let link = shared.join(format!("athanor-unit-link-{}", std::process::id()));
        fs::remove_file(&link).ok();
        let (_runtime_removed, _link_removed) = (Removed(runtime.clone()), Removed(link.clone()));
        std::os::unix::fs::symlink(&runtime, &link).expect("symlink");
        fs::create_dir(runtime.join("d")).expect("mkdir");
        let error = owned_dir(&link.join("d")).expect_err("a link in the shared directory");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied, "{error}");
        let reached = fs::canonicalize(&shared)
            .expect("canonical")
            .join(format!("athanor-unit-link-{}", std::process::id()));
        assert_eq!(
            error.to_string(),
            format!(
                "{} passes through {} -> {}, a link in a directory that root alone does not \
                 write; replace the link with a real directory",
                link.join("d").display(),
                reached.display(),
                runtime.display()
            )
        );
    }

    #[test]
    fn a_link_in_a_directory_only_root_writes_is_followed() {
        // A link in / to a directory (/bin to usr/bin on a merged /usr, /home to var/home on
        // Athanor) is followed whoever / reads as owned by. Its target holds no further link:
        // /sbin to usr/sbin, where /usr/sbin is itself a link in /usr, is refused where /usr
        // reads as the overflow id, as the rule means it to be.
        let in_root = fs::read_dir("/")
            .expect("/")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
                    && fs::metadata(path).is_ok_and(|m| m.is_dir())
                    && fs::read_link(path).is_ok_and(|target| {
                        fs::canonicalize(path).is_ok_and(|real| real == Path::new("/").join(target))
                    })
            })
            .expect("a link in / to a directory, as every supported host has");
        let reached = walk(&in_root, &in_root)
            .expect("through a link in /")
            .metadata()
            .expect("fstat");
        let target = fs::metadata(&in_root).expect("the link's target");
        assert_eq!((reached.dev(), reached.ino()), (target.dev(), target.ino()));
        // /proc is root's, mode 0555, and /proc/self a link in it, on every Linux host; where
        // root is not mapped it reads as the overflow id, and is not /.
        let through_proc = owned_dir(Path::new("/proc/self/fd"));
        if fs::metadata("/proc").expect("/proc").uid() == 0 {
            through_proc.expect("through /proc/self");
        } else {
            let error = through_proc.expect_err("through /proc/self, root unmapped");
            assert!(
                error.to_string().contains("passes through /proc/self"),
                "{error}"
            );
        }
        // On Athanor /home is a link to var/home, and $HOME lies beneath it.
        let home = std::env::var_os("HOME").map(PathBuf::from);
        match home.filter(|home| home.starts_with("/home/")) {
            Some(home)
                if fs::symlink_metadata("/home").is_ok_and(|m| m.file_type().is_symlink())
                    && fs::metadata(&home)
                        .is_ok_and(|m| m.uid() == nix::unistd::geteuid().as_raw()) =>
            {
                owned_dir(&home).expect("$HOME, through /home");
                own_dir(&home).expect("$HOME, through /home");
            }
            _ => eprintln!(
                "skipped: /home is not a link here, or $HOME is not the user's beneath it"
            ),
        }
    }

    /// The rule where systemd runs every sandboxed unit of the user's manager: in a user
    /// namespace that maps the user's uid alone, where root's directories read as the
    /// overflow id. The test runs itself again in such a namespace, made by util-linux's
    /// unshare; run as root (the shell rig), it first becomes uid 1000 through setpriv, since
    /// a namespace that maps root shows root's directories as root's. It needs unprivileged
    /// user namespaces and fails without them rather than skip, as it is the one test that
    /// fails without the rule for `/`.
    #[test]
    fn the_rule_holds_where_root_is_not_mapped() {
        const INSIDE: &str = "ATHANOR_UNIT_ROOT_UNMAPPED";
        if std::env::var_os(INSIDE).is_none() {
            let mut command = if nix::unistd::geteuid().is_root() {
                let mut command = std::process::Command::new("setpriv");
                command.args(["--reuid=1000", "--regid=1000", "--clear-groups", "unshare"]);
                command
            } else {
                std::process::Command::new("unshare")
            };
            let output = command
                .args(["--user", "--map-current-user"])
                .arg(std::env::current_exe().expect("the test binary"))
                .args([
                    "--exact",
                    "dirs::tests::the_rule_holds_where_root_is_not_mapped",
                ])
                .arg("--nocapture")
                .env(INSIDE, "1")
                .output()
                .expect("util-linux's unshare, and setpriv as root");
            let shown = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(
                output.status.success() && shown.contains("1 passed"),
                "in a user namespace that maps the user's uid alone (this needs unprivileged \
                 user namespaces):\n{shown}"
            );
            return;
        }
        assert_ne!(
            fs::metadata("/").expect("/").uid(),
            0,
            "root is mapped here"
        );
        a_link_in_a_directory_only_root_writes_is_followed();
        an_own_dir_refuses_a_directory_of_root();
        a_link_in_an_intermediate_component_is_refused();
        a_link_in_a_directory_another_user_owns_is_refused();
    }

    fn vars<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn the_unit_directories_come_first() {
        let dirs = Dirs::from_vars(
            "athanor-bar",
            vars(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "/c"),
                ("XDG_CACHE_HOME", "/k"),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
                ("RUNTIME_DIRECTORY", "/run/user/1/athanor-bar"),
            ]),
        );
        assert_eq!(
            dirs,
            Some(Dirs {
                unit_runtime: PathBuf::from("/run/user/1/athanor-bar"),
                failures: PathBuf::from("/run/user/1/athanor-bar/failures"),
                config: PathBuf::from("/c"),
                cache: PathBuf::from("/k"),
                runtime: PathBuf::from("/run/user/1"),
            })
        );
    }

    #[test]
    fn the_runtime_directory_env_var_lists_more_than_one_path() {
        // The real unit declares RuntimeDirectory=athanor-bar athanor: systemd sets
        // RUNTIME_DIRECTORY to both paths, colon-separated.
        let dirs = Dirs::from_vars(
            "athanor-bar",
            vars(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "/c"),
                ("XDG_CACHE_HOME", "/k"),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
                (
                    "RUNTIME_DIRECTORY",
                    "/run/user/1/athanor-bar:/run/user/1/athanor",
                ),
            ]),
        )
        .expect("dirs");
        assert_eq!(
            dirs.failures,
            PathBuf::from("/run/user/1/athanor-bar/failures")
        );
    }

    #[test]
    fn the_athanor_bar_entry_is_found_regardless_of_its_position() {
        let dirs = Dirs::from_vars(
            "athanor-bar",
            vars(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "/c"),
                ("XDG_CACHE_HOME", "/k"),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
                (
                    "RUNTIME_DIRECTORY",
                    "/run/user/1/athanor:/run/user/1/athanor-bar",
                ),
            ]),
        )
        .expect("dirs");
        assert_eq!(
            dirs.failures,
            PathBuf::from("/run/user/1/athanor-bar/failures")
        );
    }

    #[test]
    fn the_unit_name_picks_its_own_entry() {
        // Two units of one session share XDG_RUNTIME_DIR; each finds its own entry.
        let dirs = Dirs::from_vars(
            "athanor-dock",
            vars(&[
                ("HOME", "/home/u"),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
                (
                    "RUNTIME_DIRECTORY",
                    "/run/user/1/athanor:/run/user/1/athanor-dock",
                ),
            ]),
        )
        .expect("dirs");
        assert_eq!(
            dirs.failures,
            PathBuf::from("/run/user/1/athanor-dock/failures")
        );
        let unset = Dirs::from_vars(
            "athanor-dock",
            vars(&[("HOME", "/home/u"), ("XDG_RUNTIME_DIR", "/run/user/1")]),
        )
        .expect("dirs");
        assert_eq!(
            unset.unit_runtime,
            PathBuf::from("/run/user/1/athanor-dock")
        );
    }

    #[test]
    fn home_fills_in_and_relative_or_empty_values_count_as_unset() {
        let dirs = Dirs::from_vars(
            "athanor-bar",
            vars(&[
                ("HOME", "/home/u"),
                ("XDG_CONFIG_HOME", "relative"),
                ("XDG_CACHE_HOME", ""),
                ("XDG_RUNTIME_DIR", "/run/user/1"),
                ("RUNTIME_DIRECTORY", "also/relative"),
            ]),
        )
        .expect("dirs");
        assert_eq!(dirs.config, PathBuf::from("/home/u/.config"));
        assert_eq!(dirs.cache, PathBuf::from("/home/u/.cache"));
        assert_eq!(
            dirs.failures,
            PathBuf::from("/run/user/1/athanor-bar/failures")
        );
    }

    #[test]
    fn without_a_runtime_directory_or_a_home_there_are_none() {
        assert_eq!(
            Dirs::from_vars("athanor-bar", vars(&[("HOME", "/home/u")])),
            None
        );
        assert_eq!(
            Dirs::from_vars("athanor-bar", vars(&[("XDG_RUNTIME_DIR", "/run/user/1")])),
            None
        );
        assert_eq!(
            Dirs::from_vars(
                "athanor-bar",
                vars(&[("HOME", "home"), ("XDG_RUNTIME_DIR", "/run/user/1")])
            ),
            None
        );
    }
}
