//! Atomic replacement of a small file: a temporary in the same directory, fsync,
//! rename, fsync of the directory. Every state file of the shell is written through it
//! (`.semgrep/rules/state-write-outside-atomic.yaml`).

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces `path` with `text` in one step: a reader sees the old file or the new one,
/// never half of either, and the new name survives a crash once this returns. The
/// temporary file is unique to this call and lives in the same directory, so concurrent
/// writers never share one and the rename never crosses a filesystem.
///
/// ponytail: a leftover `.<name>.<pid>.<n>.athanor-tmp` from a writer that died is never
/// reused, because `create_new` and the counter make every name unique, and it is not swept.
/// Upgrade path: remove matching temporaries older than a minute at start, if they are ever
/// seen piling up.
pub fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    write_with(path, text.as_bytes(), None, sync_dir)
}

/// `write_atomically` with the file's permission bits fixed to `mode` (for example `0o600`),
/// whatever the umask says.
pub fn write_atomically_mode(path: &Path, text: &str, mode: u32) -> io::Result<()> {
    write_bytes_atomically_mode(path, text.as_bytes(), mode)
}

/// `write_atomically_mode` for bytes that need not be text, as a copy of a user's file.
pub fn write_bytes_atomically_mode(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    write_with(path, bytes, Some(mode), sync_dir)
}

/// The one body of the writers; `sync` is a seam so a test can see the directory is synced.
fn write_with(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    sync: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    replace_with(path, bytes, mode)?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        sync(dir)?;
    }
    Ok(())
}

/// `write_atomically` without the fsync of the directory: a writer that replaces many files
/// of one directory calls `sync_dir` once after the last.
pub fn replace(path: &Path, text: &str) -> io::Result<()> {
    replace_with(path, text.as_bytes(), None)
}

/// Creates `path` with `text` in one step, and never replaces what is at its name: the
/// temporary is linked to `path` (`link(2)`, which fails when the name exists, a dangling
/// symbolic link included) and then removed, and the directory synced. `Ok(false)` when
/// something was at `path`, which is left as it was. Once the link is made the file exists, so
/// a temporary that cannot be removed or a directory that cannot be synced after it is logged
/// as a warning and the result is still `Ok(true)`.
///
/// # Errors
///
/// When the temporary cannot be written or linked. There is no fallback on a filesystem
/// without hard links: the creation fails there, and the caller reports it.
pub fn create_atomically(path: &Path, text: &str) -> io::Result<bool> {
    match place(path, text.as_bytes(), None, true) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => return Err(err),
    }
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        if let Err(error) = sync_dir(dir) {
            tracing::warn!(%error, path = %path.display(), "created, but its directory is not synced");
        }
    }
    Ok(true)
}

fn replace_with(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    place(path, bytes, mode, false)
}

/// Writes a new temporary beside `path` and renames it over `path`, or, with `link`, links it
/// to `path` and removes it.
fn place(path: &Path, bytes: &[u8], mode: Option<u32>, link: bool) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    let (temporary, mut file) = loop {
        let temporary = path.with_file_name(format!(
            ".{}.{}.{}.athanor-tmp",
            name.to_string_lossy(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        // `create_new` is `O_EXCL`, which never follows a symlink planted at the temporary's name.
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        if let Some(mode) = mode {
            options.mode(mode);
        }
        match options.open(&temporary) {
            Ok(file) => break (temporary, file),
            // A dead writer's leftover under a reused pid: not ours to touch, take the next name.
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    };
    let written = (|| {
        if let Some(mode) = mode {
            // The umask may have cleared bits of the creation mode.
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        if link {
            fs::hard_link(&temporary, path)?;
            // The file exists from here: a temporary left behind is logged, not an error.
            if let Err(error) = fs::remove_file(&temporary) {
                tracing::warn!(%error, temporary = %temporary.display(), "created, but its temporary is left behind");
            }
            Ok(())
        } else {
            fs::rename(&temporary, path)
        }
    })();
    if written.is_err() {
        // The rename did not happen, and the open above succeeded: the temporary is ours
        // alone to remove.
        let _ignored = fs::remove_file(&temporary);
    }
    written
}

/// Makes the renames into `dir` survive a crash.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-unit-atomic-{}-{}-{name}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create the scratch directory");
        dir
    }

    #[test]
    fn a_symlink_at_the_target_is_replaced_and_what_it_pointed_at_is_untouched() {
        let dir = scratch("symlink-target");
        let victim = dir.join("victim");
        fs::write(&victim, "precious").expect("victim");
        let path = dir.join("state");
        std::os::unix::fs::symlink(&victim, &path).expect("link");
        write_atomically(&path, "new").expect("writes");
        assert_eq!(fs::read_to_string(&victim).expect("read"), "precious");
        assert_eq!(fs::read_to_string(&path).expect("read"), "new");
        assert!(!fs::symlink_metadata(&path).expect("stat").is_symlink());
    }

    #[test]
    fn a_symlink_at_a_temporary_name_is_not_followed() {
        let dir = scratch("symlink-tmp");
        let victim = dir.join("victim");
        fs::write(&victim, "precious").expect("victim");
        let pid = std::process::id();
        for n in 0..64 {
            std::os::unix::fs::symlink(&victim, dir.join(format!(".key.{pid}.{n}.athanor-tmp")))
                .expect("link");
        }
        write_atomically(&dir.join("key"), "new").expect("writes");
        assert_eq!(fs::read_to_string(&victim).expect("read"), "precious");
    }

    #[test]
    fn the_directory_is_synced_after_the_rename_and_a_failed_sync_is_reported() {
        let dir = scratch("dir-sync");
        let path = dir.join("state");
        let mut synced = None;
        write_with(&path, b"x", None, |d| {
            synced = Some((d.to_path_buf(), path.exists()));
            Ok(())
        })
        .expect("writes");
        assert_eq!(synced, Some((dir.clone(), true)));
        let failed = write_with(&path, b"y", None, |_| Err(io::Error::other("no sync")));
        assert!(failed.is_err());
    }

    #[test]
    fn a_creation_never_replaces_what_is_at_the_name_and_leaves_no_temporary() {
        let dir = scratch("create");
        let path = dir.join("state");
        assert!(create_atomically(&path, "first").expect("creates"));
        assert_eq!(fs::read_to_string(&path).expect("read"), "first");
        assert!(!create_atomically(&path, "second").expect("kept"));
        assert_eq!(fs::read_to_string(&path).expect("read"), "first");
        let dangling = dir.join("dangling");
        std::os::unix::fs::symlink(dir.join("absent"), &dangling).expect("link");
        assert!(!create_atomically(&dangling, "x").expect("a link is kept"));
        assert!(!dir.join("absent").exists(), "the link is not followed");
        let mut names: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .map(|e| e.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["dangling", "state"]);
    }

    #[test]
    fn a_mode_is_applied_whatever_the_umask() {
        let dir = scratch("mode");
        let path = dir.join("secret");
        write_atomically_mode(&path, "s", 0o600).expect("writes");
        let mode = fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn an_atomic_write_leaves_only_the_file() {
        let dir = scratch("atomic");
        let file = dir.join("entries");
        write_atomically(&file, "[\"Panel\"]").expect("write");
        write_atomically(&file, "[\"Panel\",\"Dock\"]").expect("rewrite");
        assert_eq!(
            fs::read_to_string(&file).expect("read"),
            "[\"Panel\",\"Dock\"]"
        );
        let names: Vec<_> = fs::read_dir(&dir)
            .expect("list")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["entries"]);
    }

    #[test]
    fn a_leftover_temporary_from_a_dead_writer_does_not_block_the_next_write() {
        let dir = scratch("leftover-tmp");
        let path = dir.join("key");
        std::fs::write(dir.join(".key.athanor-tmp"), "stale").expect("write");
        write_atomically(&path, "new").expect("writes");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new");
    }

    #[test]
    fn a_dead_writers_temporary_under_this_pid_is_skipped_and_left_alone() {
        let dir = scratch("reused-pid-tmp");
        let path = dir.join("key");
        let pid = std::process::id();
        let planted: Vec<PathBuf> = (0..1024)
            .map(|n| dir.join(format!(".key.{pid}.{n}.athanor-tmp")))
            .collect();
        for temporary in &planted {
            std::fs::write(temporary, "stale").expect("plant");
        }
        write_atomically(&path, "new").expect("writes");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), "new");
        for temporary in &planted {
            assert_eq!(
                std::fs::read_to_string(temporary).expect("still there"),
                "stale",
                "{temporary:?} was touched"
            );
        }
    }

    #[test]
    fn concurrent_writers_never_leave_a_torn_file_or_a_temporary() {
        let dir = scratch("concurrent");
        let path = dir.join("key");
        let writers: Vec<_> = (0..8)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    write_atomically(&path, &format!("writer {n}\n").repeat(512))
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("joins").expect("writes");
        }
        let text = std::fs::read_to_string(&path).expect("read");
        let first = text.lines().next().expect("a line");
        assert!(text.lines().all(|line| line == first), "torn file");
        let left: Vec<_> = std::fs::read_dir(&dir)
            .expect("dir")
            .map(|e| e.expect("entry").file_name())
            .collect();
        assert_eq!(left, [std::ffi::OsString::from("key")]);
    }
}
