//! The overlay's Landlock (doc_osd.md OD12), applied at start while the process has one
//! thread, before the audio model's thread, the Tokio runtime and any GIO object. Steps 1 to 3
//! grant what volume, the microphone and the two backlights use; the network and media models
//! of step 3 need only the buses. No COSMIC file is granted, nor is i2c-dev:
//!
//! - read beneath `/usr` and `/etc`: the libraries, the icon themes and fonts of the image,
//!   fontconfig's configuration, the GSettings schemas, dconf's profile, libpulse's
//!   `client.conf` and the machine id;
//! - read `/sys/class/backlight` and `/sys/class/leds`, to list them, and the device directory
//!   of the screen's backlight and of the keyboard's that the battery model chooses
//!   ([`backlights`]);
//! - read the user's fonts, icon themes and fontconfig configuration, the dconf database
//!   GSettings reads for the appearance and the reduced-motion preference (T1), the schema
//!   directories GLib reads besides `/usr`, and libpulse's `~/.config/pulse` (its cookie);
//! - read `$XDG_RUNTIME_DIR/pulse`, whose owner and mode libpulse checks, and sets, by opening
//!   it before it tries the socket inside; denied, it never connects (#2015). A directory
//!   missing at start is not granted, so the overlay warns and has no sound server until its
//!   next start;
//! - write beneath the cache, `$XDG_CACHE_HOME`, which the unit sets to its `CacheDirectory`
//!   (fontconfig's cache), beneath `$XDG_RUNTIME_DIR/dconf`, whose shared-memory flag
//!   dconf's client opens for writing to learn of a change, and beneath
//!   `$XDG_STATE_HOME/athanor/osd`, the unit's `StateDirectory`, for the list of the Bluetooth
//!   adapters that airplane mode switched off. Each is granted only when it passes
//!   `dirs::private_dir` (not a link, a directory of the user, mode 0700), by the descriptor
//!   that check opened, so a link swapped in for any of the paths afterwards widens nothing.
//!
//! Nothing beneath `/proc` (maintainer decision, 2026-11-07): Landlock cannot narrow it to one
//! process, and it would expose the environment of every process of the user.
//!
//! Connecting to the Wayland socket, the session bus and the sound server's socket is not a
//! filesystem access Landlock mediates, so none of the three sockets is granted.

use std::error::Error;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use athanor_services::battery::{self, Backlight};
use athanor_unit::dirs::{self, Checked, Dirs};
use athanor_unit::sandbox;

/// What the overlay reads and the directories it writes, held open.
#[derive(Debug)]
pub struct Grants {
    pub read: Vec<PathBuf>,
    pub write: Vec<Checked>,
    /// The state directory, when it is granted.
    pub state: Option<PathBuf>,
}

/// The overlay's grants: the cache, dconf's runtime directory and the state directory, each when
/// it passes `dirs::private_dir`, which creates it if missing. One that fails is not granted, and
/// says so; the cache is granted only as a directory named `athanor-osd`, never the shared
/// `~/.cache`.
pub fn overlay(dirs: &Dirs, var: impl Fn(&str) -> Option<OsString>) -> Grants {
    let mut write = Vec::new();
    // The unit sets `XDG_CACHE_HOME` to its own `athanor-osd` directory. Anywhere else the
    // cache is the user's `~/.cache`, which is not granted whole.
    let cache = match (
        dirs.cache.parent(),
        dirs.cache.file_name().and_then(|n| n.to_str()),
    ) {
        (Some(parent), Some(name @ "athanor-osd")) => dirs::private_dir(parent, name),
        _ => Err(std::io::Error::other(
            "the cache is not an `athanor-osd` directory",
        )),
    };
    match cache {
        Ok(cache) => write.push(cache),
        Err(error) => tracing::warn!(%error, "the cache is not granted"),
    }
    match dirs::private_dir(&dirs.runtime, "dconf") {
        Ok(dconf) => write.push(dconf),
        Err(error) => tracing::warn!(%error, "dconf's runtime directory is not granted"),
    }
    let absolute = |name| var(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let home = absolute("XDG_STATE_HOME")
        .or_else(|| absolute("HOME").map(|home| home.join(".local/state")));
    let state = home
        .ok_or_else(|| std::io::Error::other("no absolute XDG_STATE_HOME or HOME"))
        .and_then(|home| {
            let parent = home.join("athanor");
            Ok((dirs::private_dir(&parent, "osd")?, parent.join("osd")))
        });
    let state = match state {
        Ok((state, path)) => {
            write.push(state);
            Some(path)
        }
        Err(error) => {
            tracing::warn!(%error, "the state directory is not granted; airplane mode's list stays in memory");
            None
        }
    };
    let pulse = dirs.runtime.join("pulse");
    if !pulse.is_dir() {
        let error = dirs::not_granted(&pulse, std::io::ErrorKind::NotFound.into());
        tracing::warn!(%error, "libpulse's runtime directory is missing; the volume and microphone keys stay off until the next start");
    }
    Grants {
        state,
        ..Grants::new(write, var)
    }
}

/// The backlights the battery model reads, and the grants that reading them needs.
#[derive(Debug)]
pub struct Backlights {
    /// The class entry of the screen's backlight; `None` without one.
    pub screen: Option<PathBuf>,
    /// The class entry of the keyboard's backlight; `None` without one.
    pub keyboard: Option<PathBuf>,
    pub read: Vec<PathBuf>,
}

/// The two class directories, to list them, and the device directories of the screen's and the
/// keyboard's backlight, chosen as the battery model chooses them. A class entry is a link into
/// `/sys/devices`, and Landlock checks the file the link leads to. Landlock opens each granted
/// path through its links, once, when the rules are built, so a chosen class entry grants its
/// device directory, and no other device of either class is granted. A device that appears
/// after the start is not granted until the next start.
pub fn backlights(backlight_root: &Path, leds_root: &Path) -> Backlights {
    let entry = |root: &Path, chosen: Option<Backlight>| chosen.map(|b| root.join(b.name));
    let screen = entry(backlight_root, battery::read_backlight(backlight_root));
    let keyboard = entry(leds_root, battery::read_keyboard_backlight(leds_root));
    let mut read = vec![backlight_root.to_owned(), leds_root.to_owned()];
    read.extend(screen.iter().chain(&keyboard).cloned());
    Backlights {
        screen,
        keyboard,
        read,
    }
}

impl Grants {
    /// From the environment as `var` reads it and the write directories `write`.
    pub fn new(write: Vec<Checked>, var: impl Fn(&str) -> Option<OsString>) -> Grants {
        let env = dirs::Env::from_vars(var);
        let mut read = dirs::reads(&env.config, &["dconf", "fontconfig", "pulse"]);
        read.extend(dirs::reads(&env.home, &[".fonts", ".icons"]));
        read.extend(dirs::reads(&env.runtime, &["pulse"]));
        read.extend(env.schema_dirs.iter().cloned());
        read.extend(dirs::reads(
            env.data_trees(),
            &["fonts", "icons", "glib-2.0/schemas"],
        ));
        Grants {
            read: dirs::beside_system(read),
            write,
            state: None,
        }
    }

    /// Restricts the calling thread and those it starts afterwards, and denies TCP. The
    /// caller has proved the process single-threaded (`sandbox::ensure_single_threaded`).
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
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
                ("GSETTINGS_SCHEMA_DIR", "/opt/schemas:relative"),
                ("XDG_DATA_DIRS", "/usr/share:/var/lib/flatpak/exports/share"),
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
                "/home/u/.config/pulse",
                "/home/u/.fonts",
                "/home/u/.icons",
                "/run/user/1000/pulse",
                "/opt/schemas",
                "/home/u/.local/share/fonts",
                "/home/u/.local/share/icons",
                "/home/u/.local/share/glib-2.0/schemas",
                "/var/lib/flatpak/exports/share/fonts",
                "/var/lib/flatpak/exports/share/icons",
                "/var/lib/flatpak/exports/share/glib-2.0/schemas",
            ]
        );
    }

    #[test]
    fn a_cache_that_is_a_link_or_not_private_is_not_granted() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("athanor-osd-cache-{}", std::process::id()));
        std::fs::remove_dir_all(&base).ok();
        for dir in [
            "cache",
            "open/athanor",
            "new/athanor",
            "elsewhere",
            "runtime",
            "link/athanor",
            "home/.local/state/athanor",
        ] {
            std::fs::create_dir_all(base.join(dir)).expect("mkdir");
        }
        for link in ["cache/athanor-osd", "link/athanor/osd"] {
            std::os::unix::fs::symlink(base.join("elsewhere"), base.join(link)).expect("link");
        }
        for open in ["open/athanor-osd", "open/athanor/osd"] {
            std::fs::create_dir(base.join(open)).expect("mkdir");
            std::fs::set_permissions(base.join(open), std::fs::Permissions::from_mode(0o755))
                .expect("chmod");
        }
        let overlay = |cache: &str, vars: &[(&str, &Path)]| {
            let dirs = Dirs {
                unit_runtime: base.join("runtime/athanor-osd"),
                failures: base.join("runtime/athanor-osd/failures"),
                config: base.join("config"),
                cache: base.join(cache),
                runtime: base.join("runtime"),
            };
            overlay(&dirs, |name| {
                let found = vars.iter().find(|(var, _)| *var == name);
                found.map(|(_, value)| value.into())
            })
        };
        let granted = |cache: &str| overlay(cache, &[]).write.len();
        // The state directory, beside dconf's: where it is and how much is granted.
        let state = |vars: &[(&str, &Path)]| {
            let grants = overlay("cache", vars);
            let within = grants.state.map(|dir| {
                let dir = dir.strip_prefix(&base).expect("beneath the test's");
                dir.to_str().expect("UTF-8").to_owned()
            });
            (within, grants.write.len())
        };
        let relative = Path::new("relative");
        let states = [
            state(&[("XDG_STATE_HOME", &base.join("link"))]),
            state(&[("XDG_STATE_HOME", &base.join("open"))]),
            state(&[("XDG_STATE_HOME", &base.join("elsewhere"))]),
            state(&[("XDG_STATE_HOME", relative), ("HOME", relative)]),
            state(&[("XDG_STATE_HOME", &base.join("new"))]),
            state(&[("XDG_STATE_HOME", relative), ("HOME", &base.join("home"))]),
        ];
        // dconf's directory alone, created private, then the cache too.
        let found = [
            granted("cache/athanor-osd"),
            granted("open/athanor-osd"),
            granted("new/athanor-osd"),
            granted("cache"),
        ];
        std::fs::remove_dir_all(&base).ok();
        assert_eq!(
            found,
            [1, 1, 2, 1],
            "a link, mode 0755, created private, not named for the unit"
        );
        assert_eq!(
            states,
            [
                (None, 1),
                (None, 1),
                (None, 1),
                (None, 1),
                (Some("new/athanor/osd".to_owned()), 2),
                (Some("home/.local/state/athanor/osd".to_owned()), 2),
            ],
            "a link, mode 0755, no `athanor` directory, no absolute path, created private, the default"
        );
    }

    #[test]
    fn nothing_beneath_the_home_without_an_absolute_home() {
        let grants = Grants::new(Vec::new(), env(&[("HOME", "relative")]));
        assert!(grants.read.iter().all(|p| !p.starts_with("relative")));
        assert_eq!(grants.read[..2], [Path::new("/usr"), Path::new("/etc")]);
    }
}
