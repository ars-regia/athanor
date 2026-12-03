//! The do-not-disturb switch, the only thing the daemon keeps across sessions (BR4): the file
//! `do-not-disturb` in the daemon's state directory, present when the switch is on. It never
//! holds a notification.

use std::fs;
use std::io;
use std::path::Path;

/// The switch's file name inside the state directory.
const FILE: &str = "do-not-disturb";

/// Whether the switch is on: `true` when `dir/do-not-disturb` exists, whatever it holds.
///
/// # Errors
///
/// When the existence of the file cannot be determined, such as a directory that cannot be
/// searched.
pub fn load(dir: &Path) -> io::Result<bool> {
    dir.join(FILE).try_exists()
}

/// Turns the switch on by writing `on` and a newline to `dir/do-not-disturb`, creating or
/// truncating it, or off by removing the file; removing a file that is already absent
/// succeeds.
///
/// # Errors
///
/// The error of the write or of the removal, other than `NotFound` on removal.
pub fn save(dir: &Path, on: bool) -> io::Result<()> {
    let path = dir.join(FILE);
    if on {
        return fs::write(path, b"on\n");
    }
    match fs::remove_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_round_trips_and_off_twice_is_fine() {
        let dir = std::env::temp_dir().join(format!("athanor-shelld-dnd-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        assert!(!load(&dir).expect("load"));
        save(&dir, true).expect("on");
        assert!(load(&dir).expect("load"));
        save(&dir, false).expect("off");
        save(&dir, false).expect("off again");
        assert!(!load(&dir).expect("load"));
        fs::remove_dir_all(dir).expect("cleanup");
    }
}
