//! The daemon's own Landlock (`doc_session_daemons.md` SD17), applied at start while the
//! process has one thread, before any GIO object and before the Tokio thread, as athanor-idle
//! applies its own: read-only beneath the trees below, read-write beneath `$XDG_RUNTIME_DIR/dconf`
//! alone, and no TCP. dconf's client opens its shared-memory flag, `$XDG_RUNTIME_DIR/dconf/user`,
//! for writing; refused, it logs a critical line and reads the database again at every access.
//! dconf's directory is granted only when it is private to the user (maintainer decision,
//! 2026-11-07). The crash reports SD17 grants (`doc_session.md` SN8) are not written yet, so
//! their directory is not granted until they are.
//!
//! - `/usr` and `/etc`: the libraries, GIO's modules, the GSettings schemas of the image,
//!   dconf's profile and system databases, the locale.
//! - The user's dconf database, `$XDG_CONFIG_HOME/dconf`, which GSettings reads directly; its
//!   writes go to dconf's service on the bus.
//!
//! Four trees the user can write are data: their files are read and their directories listed,
//! and nothing beneath them is executed (`sandbox::restrict_with_data`; maintainer decision,
//! 2026-12-20, reads only):
//!
//! - For the audio model (SD15): libpulse's `$XDG_CONFIG_HOME/pulse` (its cookie and
//!   `client.conf`) and `$XDG_RUNTIME_DIR/pulse`, whose owner and mode libpulse checks by opening
//!   it before it tries the socket inside, as `athanor-osd` reads them (#2015).
//! - For `wpctl`, the one program the daemon starts (SD15, mono audio): the user's PipeWire and
//!   WirePlumber configuration, `$XDG_CONFIG_HOME/pipewire` and `$XDG_CONFIG_HOME/wireplumber`.
//!   The program itself is beneath `/usr`, whose grant includes running it; it inherits these
//!   grants and the TCP denial (maintainer decision, 2026-12-19, D-7).
//!
//! A tree that does not exist at start is not granted until the next start, and a line says so:
//! a warning for `$XDG_RUNTIME_DIR/pulse`, which the sound server's socket unit makes before
//! the session's services start, a notice for the configuration trees, which most users never
//! make. Connecting to the buses and to the sound servers' sockets is not a filesystem access
//! Landlock mediates.

use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use athanor_unit::dirs::{not_granted, private_dir, Checked};
use athanor_unit::sandbox;

/// What the daemon reads and the directories it writes, held open as `private_dir` checked
/// them: a link swapped in for the path afterwards widens nothing.
#[derive(Debug)]
pub struct Grants {
    pub read: Vec<PathBuf>,
    /// Read and listed, never executed: the trees the user writes.
    pub data: Vec<PathBuf>,
    pub write: Vec<Checked>,
}

/// The grants from the environment as `var` reads it. `$XDG_RUNTIME_DIR/dconf` is granted when
/// `private_dir` accepts it, and a warning says why when it does not. `schemas` is one more
/// schema directory to read, which only a test names: the environment never widens the grants.
pub fn daemon(
    var: impl Fn(&str) -> Option<OsString>,
    schemas: Option<&Path>,
) -> Result<Grants, Box<dyn Error>> {
    let absolute = |name: &str| var(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let runtime = absolute("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not an absolute path")?;
    let config = absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".config")))
        .ok_or("neither XDG_CONFIG_HOME nor HOME is an absolute path")?;

    let mut write = Vec::new();
    match private_dir(&runtime, "dconf") {
        Ok(dconf) => write.push(dconf),
        Err(error) => tracing::warn!(%error, "dconf's runtime directory is not granted"),
    }
    let mut read: Vec<PathBuf> = vec!["/usr".into(), "/etc".into(), config.join("dconf")];
    read.extend(schemas.map(Path::to_path_buf));
    let mut data: Vec<PathBuf> = ["pulse", "pipewire", "wireplumber"]
        .map(|dir| config.join(dir))
        .into();
    let socket = runtime.join("pulse");
    if !socket.is_dir() {
        let error = not_granted(&socket, std::io::ErrorKind::NotFound.into());
        tracing::warn!(%error, "libpulse's runtime directory is missing until the next start; mono audio's message and the headset question need it");
    }
    for tree in data.iter().filter(|tree| !tree.is_dir()) {
        let error = not_granted(tree, std::io::ErrorKind::NotFound.into());
        tracing::info!(%error, "the defaults of the image apply until the next start");
    }
    data.push(socket);
    Ok(Grants { read, data, write })
}

impl Grants {
    /// Restricts the calling thread and those it starts afterwards. The caller has proved the
    /// process single-threaded (`sandbox::ensure_single_threaded`).
    pub fn apply(&self) -> Result<(), Box<dyn Error>> {
        let read: Vec<&Path> = self.read.iter().map(PathBuf::as_path).collect();
        let data: Vec<&Path> = self.data.iter().map(PathBuf::as_path).collect();
        sandbox::restrict_with_data(&read, &data, &self.write)?;
        sandbox::deny_tcp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    /// The device and inode `fd` names.
    fn identity(fd: &Checked) -> (u64, u64) {
        let meta = std::fs::File::from(fd.as_fd().try_clone_to_owned().expect("dup"))
            .metadata()
            .expect("fstat");
        (meta.dev(), meta.ino())
    }

    #[test]
    fn dconf_is_granted_only_while_it_is_private_and_the_environment_never_widens() {
        let base =
            std::env::temp_dir().join(format!("athanor-sessiond-grants-{}", std::process::id()));
        let runtime = base.join("runtime");
        std::fs::create_dir_all(runtime.join("dconf")).expect("mkdir");
        let var = |name: &str| {
            let value = match name {
                "HOME" => base.join("home"),
                "XDG_RUNTIME_DIR" => runtime.clone(),
                // A unit's environment can be changed by the user: it grants nothing.
                "GSETTINGS_SCHEMA_DIR" | "XDG_DATA_DIRS" => PathBuf::from("/"),
                _ => return None,
            };
            Some(value.into_os_string())
        };
        let mode = |mode| {
            std::fs::set_permissions(runtime.join("dconf"), std::fs::Permissions::from_mode(mode))
                .expect("chmod")
        };

        mode(0o755);
        let grants = daemon(var, None).expect("grants");
        assert!(grants.write.is_empty(), "{grants:?}");
        assert_eq!(
            grants.read,
            [
                PathBuf::from("/usr"),
                PathBuf::from("/etc"),
                base.join("home/.config/dconf"),
            ]
        );
        assert_eq!(
            grants.data,
            [
                base.join("home/.config/pulse"),
                base.join("home/.config/pipewire"),
                base.join("home/.config/wireplumber"),
                runtime.join("pulse"),
            ],
            "the trees the user writes are data, never executed"
        );
        assert!(
            !base.join("home/.local/state").exists(),
            "nothing is created"
        );

        mode(0o700);
        let grants = daemon(var, Some(Path::new("/opt/schemas"))).expect("grants");
        let dconf = std::fs::metadata(runtime.join("dconf")).expect("dconf");
        let [granted] = grants.write.as_slice() else {
            panic!("{grants:?}")
        };
        assert_eq!(identity(granted), (dconf.dev(), dconf.ino()));
        assert_eq!(grants.read.last(), Some(&PathBuf::from("/opt/schemas")));
        std::fs::remove_dir_all(&base).expect("cleanup");

        let unset = daemon(|name| (name == "HOME").then(|| "/home/u".into()), None);
        assert_eq!(
            unset.expect_err("no runtime directory").to_string(),
            "XDG_RUNTIME_DIR is not an absolute path"
        );
    }
}
