//! The fonts, the icons and the Compose table the lock draws and types with are the system's
//! (doc_lock_and_prompts.md, LP14).

use std::env;
use std::os::unix::ffi::OsStrExt;

/// The folder that stands for the home: the `filesystem` package's, empty, on the image's
/// read-only `/usr`.
const EMPTY: &str = "/usr/share/empty";

/// Where fontconfig, libxkbcommon and Sal's icon theme look in the home. Set and not removed:
/// `athanor-style` takes from the last two that the profile has a user's database, which it then
/// reads in the [`Home`](athanor_style::home::Home) it was given.
const OF_THE_HOME: [&str; 4] = ["XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "HOME"];

/// The variables that name a file or a folder in place of the system's: fontconfig's, those of the
/// Compose tables, glibc's and GLib's for the locale, its characters and the time zones, and the
/// configuration directories of the XDG specification. libxkbcommon's others are those of [`XKB`].
const IN_PLACE_OF_THE_SYSTEMS: [&str; 9] = [
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "FONTCONFIG_SYSROOT",
    "XCOMPOSEFILE",
    "XLOCALEDIR",
    "LOCPATH",
    "GCONV_PATH",
    "TZDIR",
    "XDG_CONFIG_DIRS",
];

/// How every variable of libxkbcommon's begins, which adds one in a new version. The lock needs
/// none: its keymap comes from the compositor.
const XKB: &[u8] = b"XKB_";

/// The libraries of this process find the system's files alone. Called once the home is held, and
/// before any other thread: a library may read the environment on its own.
pub fn alone() {
    for name in OF_THE_HOME {
        env::set_var(name, EMPTY);
    }
    env::set_var("XDG_DATA_DIRS", "/usr/local/share:/usr/share");
    for name in IN_PLACE_OF_THE_SYSTEMS {
        env::remove_var(name);
    }
    for (name, _) in env::vars_os() {
        if name.as_bytes().starts_with(XKB) {
            env::remove_var(name);
        }
    }
    // A time zone by its name stays, one by its file goes: a path from `/`, or out of the zones'
    // folder by `..`, which no name has.
    let zone = env::var_os("TZ").unwrap_or_default();
    let zone = zone.as_bytes();
    let path = zone.strip_prefix(b":").unwrap_or(zone);
    if path.starts_with(b"/") || path.windows(2).any(|pair| pair == b"..") {
        env::remove_var("TZ");
    }
}
