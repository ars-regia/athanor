//! One `Set` request, in decision D-7's order: validate, ask polkit, write the drop-in, reload
//! systemd-resolved. A failed reload puts the previous drop-in, or its absence, back, so a call
//! either applies or leaves things as they were.
use crate::choice;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use tokio::sync::Mutex;
use zbus::fdo::Error;

/// The drop-in, in `/etc/systemd/resolved.conf.d` (SE9).
pub const FILE: &str = "50-athanor-resolver.conf";
/// Written first, then renamed over `FILE`. Not `*.conf`, so resolved never reads a half-written file.
const TEMPORARY: &str = ".50-athanor-resolver.new";
const FAILED: &str =
    "the resolver could not be changed; the journal of athanor-resolver.service has the detail";

/// What a request needs of the system: polkit's answer for the caller, and systemd's reload.
pub trait System {
    /// `Ok` when polkit authorises the caller; `AccessDenied` otherwise.
    async fn authorize(&self) -> Result<(), Error>;
    /// Asks systemd to reload systemd-resolved and waits for the job: `Ok` only when it ends
    /// `done`. The error is for the journal.
    async fn reload(&self) -> Result<(), String>;
}

/// `Set(choice, address, tls_name)` on the drop-in directory `dir`. `lock` serialises the write,
/// the reload and a restore across concurrent requests; it is not held during the prompt.
pub async fn set(
    system: &impl System,
    lock: &Mutex<()>,
    dir: &Path,
    choice: &str,
    address: &str,
    tls_name: &str,
) -> Result<(), Error> {
    let parsed = choice::parse(choice, address, tls_name).map_err(Error::InvalidArgs)?;
    system.authorize().await?;
    let _held = lock.lock().await;
    let previous = match fs::read(dir.join(FILE)) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => return Err(failed("the drop-in in place could not be read", &err)),
    };
    write(dir, choice::render(&parsed).as_deref().map(str::as_bytes))
        .map_err(|err| failed("the drop-in could not be written", &err))?;
    let Err(reload) = system.reload().await else {
        return Ok(());
    };
    tracing::error!(%reload, "systemd-resolved could not be reloaded: the previous drop-in is put back");
    match write(dir, previous.as_deref()) {
        Ok(()) => {
            if let Err(err) = system.reload().await {
                tracing::error!(%err, "systemd-resolved could not be reloaded after the previous drop-in was put back");
            }
        }
        Err(err) => tracing::error!(%err, "the previous drop-in could not be put back"),
    }
    Err(Error::Failed(FAILED.to_owned()))
}

fn failed(what: &str, err: &io::Error) -> Error {
    tracing::error!(%err, "{what}");
    Error::Failed(FAILED.to_owned())
}

/// Puts `contents` in `dir/FILE` atomically, mode 0644 whatever the umask (resolved reads it as
/// `systemd-resolve`), or removes the file when `contents` is `None`; an absent file is removed.
fn write(dir: &Path, contents: Option<&[u8]>) -> io::Result<()> {
    match contents {
        Some(bytes) => {
            let temporary = dir.join(TEMPORARY);
            remove(&temporary)?;
            // create_new: O_EXCL, which never follows a link left at the name.
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.write_all(bytes)?;
            file.set_permissions(Permissions::from_mode(0o644))?;
            file.sync_all()?;
            fs::rename(&temporary, dir.join(FILE))?;
        }
        None => remove(&dir.join(FILE))?,
    }
    // The rename or the removal has taken effect, and the reload or the restore that follows
    // decides the outcome: a directory that cannot be synced only risks the change across a
    // crash, so it is logged and not reported as a failure with the new file in place.
    if let Err(err) = File::open(dir).and_then(|dir| dir.sync_all()) {
        tracing::warn!(%err, "the drop-in directory could not be synced");
    }
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::PathBuf;
    use zbus::DBusError as _;

    /// polkit and systemd, counted: polkit refuses when `deny`, the first `fail_reloads` reloads fail.
    #[derive(Default)]
    struct Fake {
        deny: bool,
        fail_reloads: u32,
        asked: Cell<u32>,
        reloads: Cell<u32>,
    }

    impl System for Fake {
        async fn authorize(&self) -> Result<(), Error> {
            self.asked.set(self.asked.get() + 1);
            if self.deny {
                return Err(Error::AccessDenied("not authorized".into()));
            }
            Ok(())
        }

        async fn reload(&self) -> Result<(), String> {
            self.reloads.set(self.reloads.get() + 1);
            if self.reloads.get() <= self.fail_reloads {
                return Err("injected".into());
            }
            Ok(())
        }
    }

    fn scratch(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("athanor-resolver-{}-{test}", std::process::id()));
        // A leftover of an earlier run with the same pid.
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn call(
        system: &Fake,
        dir: &Path,
        choice: &str,
        address: &str,
        tls_name: &str,
    ) -> Result<(), Error> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(set(system, &Mutex::new(()), dir, choice, address, tls_name))
    }

    /// Every entry of the directory with its bytes and mode.
    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>, u32)> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .expect("readdir")
            .map(|entry| {
                let entry = entry.expect("entry");
                let mode = entry.metadata().expect("metadata").permissions().mode();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read(entry.path()).expect("read"),
                    mode,
                )
            })
            .collect();
        entries.sort();
        entries
    }

    fn drop_in(dir: &Path) -> Option<String> {
        fs::read_to_string(dir.join(FILE)).ok()
    }

    #[test]
    fn every_refused_input_is_invalid_args_writes_nothing_and_asks_no_polkit() {
        let dir = scratch("refused");
        fs::write(dir.join(FILE), "[Resolve]\nDNS=\nDomains=\n").expect("seed");
        let before = snapshot(&dir);
        let system = Fake::default();
        for (choice, address, tls_name) in choice::refused() {
            let err = call(&system, &dir, &choice, &address, &tls_name).expect_err("refused");
            assert_eq!(
                err.name().as_str(),
                "org.freedesktop.DBus.Error.InvalidArgs",
                "{choice:?} {address:?} {tls_name:?}"
            );
            assert_eq!(
                snapshot(&dir),
                before,
                "{choice:?} {address:?} {tls_name:?}"
            );
        }
        assert_eq!((system.asked.get(), system.reloads.get()), (0, 0));
    }

    #[test]
    fn a_caller_polkit_refuses_is_access_denied_and_writes_nothing() {
        let dir = scratch("denied");
        let system = Fake {
            deny: true,
            ..Fake::default()
        };
        let err = call(&system, &dir, "cloudflare", "", "").expect_err("denied");
        assert_eq!(
            err.name().as_str(),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        assert_eq!(snapshot(&dir), vec![]);
        assert_eq!(system.reloads.get(), 0);
    }

    #[test]
    fn a_choice_is_written_then_replaced_then_removed_with_one_reload_each() {
        let dir = scratch("cycle");
        let system = Fake::default();
        call(&system, &dir, "custom", "9.9.9.11", "dns11.quad9.net").expect("custom");
        assert_eq!(
            drop_in(&dir).as_deref(),
            Some("[Resolve]\nDNS=\nDNS=9.9.9.11#dns11.quad9.net\n")
        );
        call(&system, &dir, "network", "", "").expect("network");
        assert_eq!(
            drop_in(&dir).as_deref(),
            Some("[Resolve]\nDNS=\nDomains=\n")
        );
        call(&system, &dir, "quad9", "", "").expect("quad9");
        assert_eq!(
            snapshot(&dir),
            vec![],
            "removed, and no temporary file is left"
        );
        call(&system, &dir, "quad9", "", "").expect("removing an absent drop-in succeeds");
        assert_eq!((system.asked.get(), system.reloads.get()), (4, 4));
    }

    #[test]
    fn the_drop_in_is_0644_whatever_the_umask_and_replaces_a_stale_temporary() {
        use nix::sys::stat::{umask, Mode};
        let dir = scratch("mode");
        fs::write(dir.join(TEMPORARY), "stale").expect("stale");
        let previous = umask(Mode::from_bits_truncate(0o077));
        let result = call(&Fake::default(), &dir, "cloudflare", "", "");
        umask(previous);
        result.expect("cloudflare");
        let entries = snapshot(&dir);
        assert_eq!(
            entries
                .iter()
                .map(|(name, _, mode)| (name.as_str(), mode & 0o777))
                .collect::<Vec<_>>(),
            vec![(FILE, 0o644)]
        );
    }

    #[test]
    fn the_temporary_name_is_in_the_same_directory_and_never_read_as_a_drop_in() {
        assert!(!TEMPORARY.ends_with(".conf"));
        assert_eq!(
            Path::new(TEMPORARY)
                .file_name()
                .and_then(|name| name.to_str()),
            Some(TEMPORARY)
        );
    }

    #[test]
    fn a_failed_reload_restores_the_previous_drop_in_and_is_failed() {
        let dir = scratch("restore");
        let old = "[Resolve]\nDNS=\nDomains=\n";
        fs::write(dir.join(FILE), old).expect("seed");
        fs::set_permissions(dir.join(FILE), Permissions::from_mode(0o644)).expect("chmod");
        let before = snapshot(&dir);
        let system = Fake {
            fail_reloads: 1,
            ..Fake::default()
        };
        let err = call(&system, &dir, "cloudflare", "", "").expect_err("failed");
        assert_eq!(err.name().as_str(), "org.freedesktop.DBus.Error.Failed");
        assert_eq!(snapshot(&dir), before);
        assert_eq!(
            system.reloads.get(),
            2,
            "reloaded again on the restored file"
        );
    }

    #[test]
    fn a_failed_reload_restores_the_absence_of_a_drop_in() {
        let dir = scratch("absent");
        let system = Fake {
            fail_reloads: 2,
            ..Fake::default()
        };
        let err = call(&system, &dir, "custom", "::1", "dns.example").expect_err("failed");
        assert_eq!(err.name().as_str(), "org.freedesktop.DBus.Error.Failed");
        assert_eq!(snapshot(&dir), vec![]);
    }

    #[test]
    fn a_failed_reload_of_quad9_puts_the_removed_drop_in_back() {
        let dir = scratch("quad9-restore");
        let system = Fake::default();
        call(&system, &dir, "cloudflare", "", "").expect("cloudflare");
        let before = snapshot(&dir);
        let failing = Fake {
            fail_reloads: 1,
            ..Fake::default()
        };
        call(&failing, &dir, "quad9", "", "").expect_err("failed");
        assert_eq!(snapshot(&dir), before);
    }
}
