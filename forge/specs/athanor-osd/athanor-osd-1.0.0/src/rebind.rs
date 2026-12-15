//! The rebinding of doc_osd.md OD3 in cosmic-comp's session: at the program's first start for
//! a user there, each system action of OD3's table runs the `gdbus` call of its method of
//! `os.athanor.Osd1`, the form LA8 uses for the launcher, so the keys whose COSMIC commands
//! named the retired program still act. An action the user set to a command of their own stays
//! theirs (`athanor_sulphur_client::shortcuts`); after the first complete try the entries are
//! the user's, so the marker ends the attempts.

use std::fs::{self, File};
use std::path::Path;

use athanor_sulphur_client::shortcuts::{Binding, ShortcutError};

use crate::bus;

/// OD3's table: each system action of cosmic-comp and the method its key calls.
pub const ACTIONS: [(&str, &str); 12] = [
    ("VolumeRaise", "VolumeUp"),
    ("VolumeLower", "VolumeDown"),
    ("Mute", "ToggleMute"),
    ("MuteMic", "ToggleMicMute"),
    ("BrightnessUp", "BrightnessUp"),
    ("BrightnessDown", "BrightnessDown"),
    ("TouchpadToggle", "ToggleTouchpad"),
    ("PlayPause", "PlayPause"),
    ("PlayNext", "Next"),
    ("PlayPrev", "Previous"),
    ("LogOut", "AskLogOut"),
    ("PowerOff", "AskPowerOff"),
];

/// The command a system action runs to call `method`.
pub fn command(method: &str) -> String {
    format!(
        "gdbus call --session --dest {name} --object-path {path} --method {name}.{method}",
        name = bus::NAME,
        path = bus::PATH,
    )
}

/// Binds every action of [`ACTIONS`] with `bind`, unless `marker` exists, when nothing is
/// bound and the result is `None`. The marker is created once every action was tried without
/// an error; a failed binding stops the round and leaves no marker, so the next start tries
/// again, and an action already bound to its call is then found unchanged.
pub fn rebind_once(
    marker: &Path,
    mut bind: impl FnMut(&str, &str) -> Result<Binding, ShortcutError>,
) -> Result<Option<Vec<(&'static str, Binding)>>, ShortcutError> {
    if marker.try_exists()? {
        return Ok(None);
    }
    let mut bound = Vec::with_capacity(ACTIONS.len());
    for (action, method) in ACTIONS {
        bound.push((action, bind(action, &command(method))?));
    }
    let created = marker
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| File::create(marker));
    if let Err(error) = created {
        // The bindings stand; without the marker the next start checks the entries again.
        tracing::warn!(%error, marker = %marker.display(), "the rebinding's marker was not written");
    }
    Ok(Some(bound))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("athanor-osd-rebind-{}-{name}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        dir
    }

    /// Every method of the table is one the program serves (`bus.rs`), and the command is LA8's.
    #[test]
    fn the_table_names_served_methods() {
        let served = include_str!("bus.rs");
        for (_, method) in ACTIONS {
            let snake: String = method
                .chars()
                .enumerate()
                .flat_map(|(at, c)| {
                    (c.is_ascii_uppercase() && at > 0)
                        .then_some('_')
                        .into_iter()
                        .chain(std::iter::once(c.to_ascii_lowercase()))
                })
                .collect();
            assert!(
                served.contains(&format!("fn {snake}(&mut self")),
                "{method}"
            );
        }
        assert_eq!(
            command("AskLogOut"),
            "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.AskLogOut"
        );
    }

    #[test]
    fn every_action_is_bound_once_and_then_the_marker_ends_the_attempts() {
        let dir = scratch("once");
        let marker = dir.join("athanor/osd/keys-bound");
        let mut asked = Vec::new();
        let first = rebind_once(&marker, |action, command| {
            asked.push((action.to_owned(), command.to_owned()));
            Ok(if action == "Mute" {
                Binding::UserChoice
            } else {
                Binding::Added
            })
        });
        let bound = first.ok().flatten().unwrap_or_default();
        assert_eq!(bound.len(), 12);
        assert!(
            bound.contains(&("Mute", Binding::UserChoice)),
            "the user's command stays"
        );
        assert_eq!(asked[10], ("LogOut".to_owned(), command("AskLogOut")));
        assert!(marker.exists());
        let again = rebind_once(&marker, |_, _| panic!("bound after the marker"));
        assert!(matches!(again, Ok(None)));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failed_binding_leaves_no_marker() {
        let dir = scratch("failed");
        let marker = dir.join("keys-bound");
        let failed = rebind_once(&marker, |action, _| {
            if action == "BrightnessUp" {
                Err(ShortcutError::NoConfig)
            } else {
                Ok(Binding::Added)
            }
        });
        assert!(failed.is_err());
        assert!(!marker.exists(), "the next start tries again");
        fs::remove_dir_all(&dir).ok();
    }
}
