//! The daemon's own Landlock (doc_session_daemons.md, SD17), applied at start while the process
//! has one thread, before any GIO object and before the Tokio thread: read-only beneath the
//! trees below, read-write beneath `$XDG_RUNTIME_DIR/athanor-idle` alone, and no TCP.
//!
//! - `/usr` and `/etc`: the libraries, GIO's modules, the schemas of the image, dconf's profile
//!   and system databases, the locale.
//! - The user's dconf database, `$XDG_CONFIG_HOME/dconf`; its writes go to dconf's service on
//!   the bus.
//! - The store of cosmic-settings' Power page it follows (SD3), or, while it does not exist,
//!   its nearest existing parent up to `$XDG_CONFIG_HOME/cosmic`, so a store created later
//!   is read.
//!
//! The two of the user's are read only on the disk the home is on, as their files are
//! (`athanor_style::home`): one reached through another mount is not granted, nor is its parent.
//! Beneath them files are read and directories listed, and nothing is executed.
//!
//! Connecting to the Wayland socket and to the buses is not a filesystem access Landlock
//! mediates.

use std::error::Error;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use athanor_style::home::Home;
use athanor_sulphur_client::idle::CONFIG_DIR;
use athanor_unit::{dirs, sandbox};

/// What the daemon reads besides `/usr` and `/etc` and the directories it writes, held open as
/// `athanor_unit::dirs` checked them.
#[derive(Debug)]
pub struct Grants {
    pub read: Vec<dirs::Checked>,
    pub write: Vec<dirs::Checked>,
}

/// The daemon's directory, `$XDG_RUNTIME_DIR/athanor-idle`, where it keeps `inhibitors.json`
/// (`dirs::private_dir`, an error when it is not the daemon's), and its grants: that directory
/// and the settings in `home`.
pub fn daemon(runtime: &Path, home: &Home) -> io::Result<(PathBuf, Grants)> {
    let write = vec![dirs::private_dir(runtime, "athanor-idle")?];
    // `cosmic/com.system76.CosmicIdle/v1`, or the nearest of its two parents.
    let store: Vec<&Path> = Path::new(CONFIG_DIR).ancestors().take(3).collect();
    let read = [&[Path::new("dconf")], store.as_slice()];
    let read = read.into_iter().filter_map(|dirs| nearest(home, dirs));
    let grants = Grants {
        read: read.collect(),
        write,
    };
    Ok((runtime.join("athanor-idle"), grants))
}

/// The directory `dir` beneath `$XDG_CONFIG_HOME` in `home`, checked for a grant.
fn checked(home: &Home, dir: &Path) -> io::Result<dirs::Checked> {
    dirs::own_dir_beneath(home.folder()?, &home.config().join(dir))
}

/// The first of `dirs` that exists. One that is refused ends the search: its parent would grant
/// more than is read.
fn nearest(home: &Home, dirs: &[&Path]) -> Option<dirs::Checked> {
    for dir in dirs {
        match checked(home, dir) {
            Ok(found) => return Some(found),
            Err(error) => match error.kind() {
                ErrorKind::NotFound | ErrorKind::NotADirectory => {}
                _ => {
                    tracing::warn!("{}", dirs::not_granted(dir, error));
                    return None;
                }
            },
        }
    }
    None
}

impl Grants {
    /// Restricts the calling thread and those it starts afterwards. The caller has proved the
    /// process single-threaded (`sandbox::ensure_single_threaded`).
    pub fn apply(&self) -> Result<(), Box<dyn Error>> {
        let system = ["/usr", "/etc"].map(Path::new);
        sandbox::restrict_with_read_dirs(&system, &self.read, &self.write)?;
        sandbox::deny_tcp()
    }
}
