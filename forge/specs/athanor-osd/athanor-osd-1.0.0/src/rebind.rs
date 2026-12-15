//! The rebinding of doc_osd.md OD3 in cosmic-comp's session: at the program's first start for
//! a user there, each system action of OD3's table runs the `gdbus` call of its method of
//! `os.athanor.Osd1`, the form LA8 uses for the launcher, so the keys whose COSMIC commands
//! named the retired program still act. Each action is bound with `set_system_action_once`
//! (`athanor_sulphur_client::shortcuts`), as OD3 says: an action the user set to a command of
//! their own stays theirs, and the action's marker ends the attempts.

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

/// The result of one action's binding: `None` when its marker already existed.
pub type Bound = Result<Option<Binding>, ShortcutError>;

/// Binds every action of [`ACTIONS`] with `bind_once`, `set_system_action_once` in the program,
/// each with its own marker `markers/<action>`: an action bound once already is skipped, and one
/// whose binding fails leaves no marker, so the next start tries it again while the others stand.
pub fn rebind_each(
    markers: &Path,
    mut bind_once: impl FnMut(&str, &str, &Path) -> Bound,
) -> Vec<(&'static str, Bound)> {
    ACTIONS
        .iter()
        .map(|&(action, method)| {
            (
                action,
                bind_once(action, &command(method), &markers.join(action)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Each action is asked once, with its call and its own marker; the user's choice and an
    /// action bound before are reported, and a failure stops none of the others.
    #[test]
    fn every_action_is_bound_with_its_own_marker() {
        let markers = Path::new("/state/athanor/osd/keys-bound");
        let mut asked = Vec::new();
        let bound = rebind_each(markers, |action, command, marker| {
            asked.push((action.to_owned(), command.to_owned(), marker.to_owned()));
            match action {
                "Mute" => Ok(Some(Binding::UserChoice)),
                "PlayPause" => Ok(None),
                "BrightnessUp" => Err(ShortcutError::NoConfig),
                _ => Ok(Some(Binding::Added)),
            }
        });
        assert_eq!(asked.len(), 12, "a failure stops none of the others");
        assert_eq!(
            asked[10],
            (
                "LogOut".to_owned(),
                command("AskLogOut"),
                markers.join("LogOut")
            )
        );
        assert!(matches!(
            bound.iter().find(|(action, _)| *action == "Mute"),
            Some((_, Ok(Some(Binding::UserChoice))))
        ));
        assert!(matches!(
            bound.iter().find(|(action, _)| *action == "PlayPause"),
            Some((_, Ok(None)))
        ));
        assert!(matches!(
            bound.iter().find(|(action, _)| *action == "BrightnessUp"),
            Some((_, Err(ShortcutError::NoConfig)))
        ));
    }
}
