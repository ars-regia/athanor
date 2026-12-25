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
//! and nothing beneath them is executed (`sandbox::restrict_with_read_dirs`; maintainer decision,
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
//! Each tree is granted by the descriptor `dirs::owned_dir` opens at start, so a link swapped in
//! afterwards moves no grant. One that is missing, is not a directory, is a link (never followed,
//! as another process of the user could put it there to move the grant) or belongs to another
//! user is not granted until the next start, and a line says why: a warning for
//! `$XDG_RUNTIME_DIR/pulse`, which the sound server's socket unit makes before the session's
//! services start, a notice for a configuration tree that does not exist, which most users never
//! make, and a warning for one refused otherwise. Connecting to the buses and to the sound
//! servers' sockets is not a filesystem access Landlock mediates.

use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use athanor_unit::dirs::{self, not_granted, private_dir, Checked};
use athanor_unit::sandbox;

/// What the daemon reads and the directories it writes, held open as `private_dir` checked
/// them: a link swapped in for the path afterwards widens nothing.
#[derive(Debug)]
pub struct Grants {
    pub read: Vec<PathBuf>,
    /// Read and listed, never executed: the trees the user writes, held open as `owned_dir`
    /// checked them.
    pub data: Vec<Checked>,
    pub write: Vec<Checked>,
}

/// The grants from the environment as `var` reads it. `$XDG_RUNTIME_DIR/dconf` is granted when
/// `private_dir` accepts it, and a warning says why when it does not. `schemas` is one more
/// schema directory to read, which only a test names: the environment never widens the grants.
pub fn daemon(
    var: impl Fn(&str) -> Option<OsString>,
    schemas: Option<&Path>,
) -> Result<Grants, Box<dyn Error>> {
    // Its schema and data directories are not read: the environment never widens the grants.
    let env = dirs::Env::from_vars(var);
    let runtime = env
        .runtime
        .ok_or("XDG_RUNTIME_DIR is not an absolute path")?;
    let config = env
        .config
        .ok_or("neither XDG_CONFIG_HOME nor HOME is an absolute path")?;

    let mut write = Vec::new();
    match private_dir(&runtime, "dconf") {
        Ok(dconf) => write.push(dconf),
        Err(error) => tracing::warn!(%error, "dconf's runtime directory is not granted"),
    }
    let mut read: Vec<PathBuf> = vec!["/usr".into(), "/etc".into(), config.join("dconf")];
    read.extend(schemas.map(Path::to_path_buf));
    let socket = runtime.join("pulse");
    let trees = ["pulse", "pipewire", "wireplumber"].map(|dir| config.join(dir));
    let mut data = Vec::new();
    for tree in trees.into_iter().chain([socket.clone()]) {
        match data_tree(&tree) {
            Ok(dir) => data.push(dir),
            Err(error) if tree == socket => {
                tracing::warn!(%error, "libpulse's runtime directory is not granted until the next start; mono audio's message and the headset question need it")
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Not `error`, which calls the tree not granted: nothing is lost here.
                tracing::info!(?tree, "no such configuration tree: the defaults of the image apply until the next start")
            }
            Err(error) => {
                tracing::warn!(%error, "a configuration tree is skipped until the next start")
            }
        }
    }
    Ok(Grants { read, data, write })
}

/// `tree` held open as `dirs::owned_dir` checked it, or why it is not granted as data. A link
/// there is refused whatever it points to, and the reason names it a link.
fn data_tree(tree: &Path) -> Result<Checked, std::io::Error> {
    dirs::owned_dir(tree).map_err(|error| {
        let link = tree
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_symlink());
        let error = if link {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "a link, which is not followed",
            )
        } else {
            error
        };
        not_granted(tree, error)
    })
}

impl Grants {
    /// Restricts the calling thread and those it starts afterwards. The caller has proved the
    /// process single-threaded (`sandbox::ensure_single_threaded`).
    pub fn apply(&self) -> Result<(), Box<dyn Error>> {
        let read: Vec<&Path> = self.read.iter().map(PathBuf::as_path).collect();
        sandbox::restrict_with_read_dirs(&read, &self.data, &self.write)?;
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

    /// The device and inode of each of `paths`.
    fn identities(paths: &[PathBuf]) -> Vec<(u64, u64)> {
        paths
            .iter()
            .map(|path| {
                let meta = std::fs::metadata(path).expect("stat");
                (meta.dev(), meta.ino())
            })
            .collect()
    }

    #[test]
    fn dconf_is_granted_only_while_it_is_private_and_the_environment_never_widens() {
        let base =
            std::env::temp_dir().join(format!("athanor-sessiond-grants-{}", std::process::id()));
        let runtime = base.join("runtime");
        std::fs::create_dir_all(runtime.join("dconf")).expect("mkdir");
        std::fs::create_dir_all(runtime.join("pulse")).expect("mkdir");
        for tree in ["pulse", "pipewire", "wireplumber"] {
            std::fs::create_dir_all(base.join("home/.config").join(tree)).expect("mkdir");
        }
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
            grants.data.iter().map(identity).collect::<Vec<_>>(),
            identities(&[
                base.join("home/.config/pulse"),
                base.join("home/.config/pipewire"),
                base.join("home/.config/wireplumber"),
                runtime.join("pulse"),
            ]),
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

    /// A regular file, or a link even to a directory, where a data tree goes gets no rule: the
    /// ruleset still applies, and the refusal says why, not that the tree is missing.
    #[test]
    fn a_file_or_a_link_in_place_of_a_data_tree_is_skipped_and_said_so() {
        let base =
            std::env::temp_dir().join(format!("athanor-sessiond-file-tree-{}", std::process::id()));
        let (config, runtime) = (base.join("config"), base.join("runtime"));
        std::fs::create_dir_all(runtime.join("pulse")).expect("mkdir");
        std::fs::create_dir_all(config.join("pipewire")).expect("mkdir");
        std::fs::create_dir_all(base.join("elsewhere")).expect("mkdir");
        std::fs::write(config.join("pulse"), b"not a directory").expect("write");
        std::os::unix::fs::symlink(base.join("elsewhere"), config.join("wireplumber"))
            .expect("a link to a directory");

        let refused = data_tree(&config.join("pulse")).expect_err("a file");
        assert_eq!(
            refused.kind(),
            std::io::ErrorKind::NotADirectory,
            "{refused}"
        );
        assert!(
            refused.to_string().contains("pulse is not granted: "),
            "{refused}"
        );
        let linked = data_tree(&config.join("wireplumber")).expect_err("a link");
        assert!(
            linked
                .to_string()
                .ends_with("wireplumber is not granted: a link, which is not followed"),
            "{linked}"
        );
        assert_eq!(
            data_tree(&config.join("missing"))
                .map(|_| ())
                .map_err(|error| error.kind()),
            Err(std::io::ErrorKind::NotFound)
        );

        let var = {
            let (config, runtime) = (config.clone(), runtime.clone());
            move |name: &str| match name {
                "XDG_CONFIG_HOME" => Some(config.clone().into_os_string()),
                "XDG_RUNTIME_DIR" => Some(runtime.clone().into_os_string()),
                _ => None,
            }
        };
        let grants = daemon(var, None).expect("grants");
        assert_eq!(
            grants.data.iter().map(identity).collect::<Vec<_>>(),
            identities(&[config.join("pipewire"), runtime.join("pulse")])
        );
        let applied = std::thread::spawn(move || grants.apply().map_err(|error| error.to_string()))
            .join()
            .expect("sandboxed thread");
        assert_eq!(
            applied,
            Ok(()),
            "no rule for the file or the link, no failure"
        );
        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    /// #2151: `$XDG_CONFIG_HOME/dconf` is the user's to write, so a stray file there must not
    /// end the daemon; it gets no rule.
    #[test]
    fn a_file_at_config_dconf_does_not_stop_confinement() {
        let base = std::env::temp_dir().join(format!(
            "athanor-sessiond-dconf-file-{}",
            std::process::id()
        ));
        let (config, runtime) = (base.join("config"), base.join("runtime"));
        let dconf = config.join("dconf");
        std::fs::create_dir_all(&config).expect("mkdir");
        std::fs::write(&dconf, b"not a directory").expect("write");
        let var = move |name: &str| match name {
            "XDG_CONFIG_HOME" => Some(config.clone().into_os_string()),
            "XDG_RUNTIME_DIR" => Some(runtime.clone().into_os_string()),
            _ => None,
        };
        let grants = daemon(var, None).expect("grants");
        assert!(grants.read.contains(&dconf), "{grants:?}");
        let read = std::thread::spawn(move || {
            grants.apply().map_err(|error| error.to_string())?;
            Ok::<_, String>(std::fs::read(dconf).map_err(|error| error.kind()))
        })
        .join()
        .expect("sandboxed thread");
        assert_eq!(read, Ok(Err(std::io::ErrorKind::PermissionDenied)));
        std::fs::remove_dir_all(&base).expect("cleanup");
    }
}
