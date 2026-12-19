//! The overview's Landlock (doc_overview.md OV16, with OV30 putting Sal's needs in place of
//! GTK's, as OV26 sets them for the window switcher), applied at start while the process has
//! one thread, before the Tokio runtime and any GLib object:
//!
//! - read beneath `/usr` and `/etc`: the libraries, the icon themes, the fonts and the desktop
//!   entries of the image, fontconfig's configuration, the GSettings schemas and dconf's
//!   profile;
//! - read the user's fonts, icon themes, desktop entries and fontconfig configuration, and the
//!   dconf database GSettings reads for the appearance and the hot corner's key, and the same
//!   directories of every entry of `XDG_DATA_DIRS`, Flatpak's exports among them; nothing else
//!   beneath the home directory;
//! - write beneath dconf's runtime directory alone, `$XDG_RUNTIME_DIR/dconf`, which the unit
//!   makes and whose shared-memory flag dconf's client opens for writing to learn of a change,
//!   granted only when it passes `dirs::private_dir` (not a link, a directory of the user, mode
//!   0700), by the descriptor that check opened;
//! - write beneath `capture` in the unit's runtime directory, where the compositor client makes
//!   the unlinked `wl_shm` files of the captures (OV6), checked as dconf's is. The crash-loop
//!   record beside it in the unit's runtime directory is written before the ruleset and by
//!   `--record-exit`, never under it;
//! - no TCP.
//!
//! Nothing beneath `/proc`, as for the on-screen display (maintainer decision, 2026-11-07).
//! Connecting to the Wayland socket and the session bus is not a filesystem access Landlock
//! mediates, so neither is granted.

use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use athanor_unit::dirs::{self, Checked, Dirs};
use athanor_unit::sandbox;

/// What the overview reads and the directories it writes, held open.
#[derive(Debug)]
pub struct Grants {
    /// The paths read beneath.
    pub read: Vec<PathBuf>,
    /// The directories written beneath, each opened by the check it passed.
    pub write: Vec<Checked>,
    /// The directory of the captures' buffers, when it is granted.
    pub capture: Option<PathBuf>,
}

/// The name of the captures' directory in the unit's runtime directory.
pub const CAPTURE: &str = "capture";

/// The overview's grants: dconf's runtime directory and the captures' directory, each when it
/// passes `dirs::private_dir`, which creates it if missing; one that fails is not granted, and
/// says so. Without the captures' directory every capture fails, and the overview draws its
/// windows schematically.
pub fn overview(dirs: &Dirs, var: impl Fn(&str) -> Option<OsString>) -> Grants {
    let mut write = Vec::new();
    match dirs::private_dir(&dirs.runtime, "dconf") {
        Ok(dconf) => write.push(dconf),
        Err(error) => tracing::warn!(%error, "dconf's runtime directory is not granted"),
    }
    let capture = match dirs::private_dir(&dirs.unit_runtime, CAPTURE) {
        Ok(capture) => {
            write.push(capture);
            Some(dirs.unit_runtime.join(CAPTURE))
        }
        Err(error) => {
            tracing::warn!(%error, "the captures' directory is not granted");
            None
        }
    };
    Grants {
        capture,
        ..Grants::new(write, var)
    }
}

/// `name` as an absolute path, or `None`.
fn absolute(var: &impl Fn(&str) -> Option<OsString>, name: &str) -> Option<PathBuf> {
    var(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

impl Grants {
    /// From the environment as `var` reads it and the write directories `write`.
    pub fn new(write: Vec<Checked>, var: impl Fn(&str) -> Option<OsString>) -> Grants {
        let home = absolute(&var, "HOME");
        let config =
            absolute(&var, "XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
        let data = absolute(&var, "XDG_DATA_HOME")
            .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let mut data_dirs: Vec<PathBuf> = var("XDG_DATA_DIRS")
            .map(|value| {
                std::env::split_paths(&value)
                    .filter(|p| p.is_absolute())
                    .collect()
            })
            .unwrap_or_default();
        if data_dirs.is_empty() {
            data_dirs = vec!["/usr/local/share".into(), "/usr/share".into()];
        }

        let mut read: Vec<PathBuf> = vec!["/usr".into(), "/etc".into()];
        if let Some(config) = &config {
            read.extend(["dconf", "fontconfig"].map(|d| config.join(d)));
        }
        if let Some(home) = &home {
            read.extend([".fonts", ".icons"].map(|d| home.join(d)));
        }
        for dir in data.iter().chain(&data_dirs) {
            read.extend(
                ["applications", "fonts", "icons", "glib-2.0/schemas"].map(|d| dir.join(d)),
            );
        }
        read.retain(|p| !p.starts_with("/usr") || p == Path::new("/usr"));
        read.dedup();
        Grants {
            read,
            write,
            capture: None,
        }
    }

    /// Restricts the calling thread and those it starts afterwards, and denies TCP. The caller
    /// has proved the process single-threaded (`sandbox::ensure_single_threaded`).
    pub fn apply(&self) -> Result<(), Box<dyn Error>> {
        let read: Vec<&Path> = self.read.iter().map(PathBuf::as_path).collect();
        sandbox::restrict(&read, &self.write)?;
        sandbox::deny_tcp()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn the_grants_follow_the_environment() {
        let grants = Grants::new(
            Vec::new(),
            env(&[
                ("HOME", "/home/u"),
                (
                    "XDG_DATA_DIRS",
                    "/usr/share:relative:/var/lib/flatpak/exports/share",
                ),
            ]),
        );
        let read: Vec<&str> = grants.read.iter().filter_map(|p| p.to_str()).collect();
        assert_eq!(
            read,
            [
                "/usr",
                "/etc",
                "/home/u/.config/dconf",
                "/home/u/.config/fontconfig",
                "/home/u/.fonts",
                "/home/u/.icons",
                "/home/u/.local/share/applications",
                "/home/u/.local/share/fonts",
                "/home/u/.local/share/icons",
                "/home/u/.local/share/glib-2.0/schemas",
                "/var/lib/flatpak/exports/share/applications",
                "/var/lib/flatpak/exports/share/fonts",
                "/var/lib/flatpak/exports/share/icons",
                "/var/lib/flatpak/exports/share/glib-2.0/schemas",
            ]
        );
    }

    #[test]
    fn nothing_beneath_the_home_without_an_absolute_home() {
        let grants = Grants::new(Vec::new(), env(&[("HOME", "relative")]));
        assert!(grants.read.iter().all(|p| !p.starts_with("relative")));
        assert_eq!(grants.read[..2], [Path::new("/usr"), Path::new("/etc")]);
    }

    #[test]
    fn a_runtime_directory_that_is_a_link_is_not_granted() {
        let base =
            std::env::temp_dir().join(format!("athanor-overview-run-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        for dir in ["runtime/athanor-overview", "elsewhere"] {
            std::fs::create_dir_all(base.join(dir)).expect("mkdir");
        }
        std::fs::set_permissions(
            base.join("runtime/athanor-overview"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("chmod");
        let dirs = |runtime: &str| Dirs {
            unit_runtime: base.join(runtime).join("athanor-overview"),
            failures: base.join(runtime).join("athanor-overview/failures"),
            config: base.join("config"),
            cache: base.join("cache"),
            runtime: base.join(runtime),
        };
        let granted = overview(&dirs("runtime"), env(&[]));
        let fresh = granted.write.len();
        let capture = granted.capture.clone();
        std::fs::create_dir_all(base.join("linked")).expect("mkdir");
        std::os::unix::fs::symlink(base.join("elsewhere"), base.join("linked/dconf"))
            .expect("link");
        let linked = overview(&dirs("linked"), env(&[])).write.len();
        std::fs::remove_dir_all(&base).ok();
        assert_eq!((fresh, linked), (2, 0), "created private, then a link");
        assert_eq!(
            capture,
            Some(base.join("runtime/athanor-overview/capture")),
            "in the unit's runtime directory"
        );
    }
}
