//! The shortcut-conflict check of SE15 (doc_settings.md): a new binding that collides with an
//! existing one is refused with the name of the holder, and a binding another document owns
//! (Super+Space, Super+C, the OSD keys) can be reassigned but not removed. The bindings come
//! from `athanor_sulphur_client::shortcuts`; this module names their holders and compares them.

use std::collections::BTreeSet;

use athanor_sulphur_client::shortcuts::{Listed, Listing};

use crate::i18n::tr;

/// One key combination, compared without regard to case or to the order of its modifiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Combo {
    modifiers: BTreeSet<String>,
    key: String,
}

const MODIFIERS: [&str; 5] = ["super", "ctrl", "alt", "shift", "altgr"];

impl Combo {
    /// The combination of `text`, such as `Super+Shift+Space`. Refused when it has no key, a
    /// modifier twice, or a part that is empty.
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts: Vec<String> = text
            .split('+')
            .map(|part| part.trim().to_lowercase())
            .collect();
        let key = parts
            .pop()
            .filter(|key| !key.is_empty() && !MODIFIERS.contains(&key.as_str()))?;
        let mut modifiers = BTreeSet::new();
        for part in parts {
            let canonical = if part == "control" {
                "ctrl".to_owned()
            } else {
                part
            };
            if !MODIFIERS.contains(&canonical.as_str()) || !modifiers.insert(canonical) {
                return None;
            }
        }
        // The key names xkbcommon gives `=` and `-`, which the client's `same` equates too.
        let key = match key.as_str() {
            "=" => "equal".to_owned(),
            "-" => "minus".to_owned(),
            _ => key,
        };
        Some(Self { modifiers, key })
    }

    /// The combination of `keys`, the client's canonical form, such as `Super+Shift+space`.
    pub fn from_keys(keys: &str) -> Option<Self> {
        Self::parse(keys)
    }
}

/// An existing binding: its combination, the action it runs and its holder's name, as the
/// refusal shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub combo: Combo,
    pub action: String,
    pub holder: String,
    /// Owned by another document: it may be reassigned, never removed.
    pub protected: bool,
}

/// The bindings other documents own, by the identity of their action (`identity`): the name
/// of the holder, which the refusal shows. Such a binding is reassigned, never removed.
/// Super+Space belongs to `athanor-shelld` (LN9), Super+C to the control center (CC9) and the
/// volume, brightness and microphone keys to the on-screen display (OD3).
fn owned(identity: &str) -> Option<String> {
    let name = match identity {
        "system:input_source_switch" => tr("Switch input source"),
        "control_center" => tr("Control center"),
        "system:volume_lower" => tr("Volume down"),
        "system:volume_raise" => tr("Volume up"),
        "system:mute" => tr("Mute"),
        "system:mute_mic" => tr("Mute the microphone"),
        "system:brightness_down" => tr("Brightness down"),
        "system:brightness_up" => tr("Brightness up"),
        "system:keyboard_brightness_down" => tr("Keyboard brightness down"),
        "system:keyboard_brightness_up" => tr("Keyboard brightness up"),
        _ => return None,
    };
    Some(name)
}

/// What names an action, from the action and its one argument: `workspace:3`, `system:mute`,
/// `close`. Two bindings of one action with other arguments are two actions.
pub fn identity(listed: &Listed) -> String {
    let argument = listed
        .binding
        .iter()
        .filter(|(field, _)| !matches!(field.as_str(), "keys" | "action" | "description"))
        .find_map(|(_, value)| match value {
            value if value.is_str() => value.as_str().map(str::to_owned),
            value => Some(value.to_string()),
        });
    match argument {
        Some(argument) => format!("{}:{argument}", listed.action()),
        None => listed.action().to_owned(),
    }
}

/// The name of the action `identity`, translated, for those the client's grammar knows.
fn action_words(identity: &str) -> Option<String> {
    if let Some((action, argument)) = identity.split_once(':') {
        if let Some(template) = template(action) {
            return Some(template.replacen("{}", argument, 1));
        }
    }
    let words = match identity {
        "system:app_library" => tr("Open the app library"),
        "system:display_toggle" => tr("Switch displays"),
        "system:home_folder" => tr("Open the home folder"),
        "system:launcher" => tr("Open the launcher"),
        "system:lock_screen" => tr("Lock the screen"),
        "system:log_out" => tr("Log out"),
        "system:play_pause" => tr("Play or pause"),
        "system:play_next" => tr("Next track"),
        "system:play_prev" => tr("Previous track"),
        "system:power_off" => tr("Shut down"),
        "system:screen_reader" => tr("Screen reader"),
        "system:screenshot" => tr("Take a screenshot"),
        "system:suspend" => tr("Suspend"),
        "system:terminal" => tr("Open a terminal"),
        "system:touchpad_toggle" => tr("Turn the touchpad on or off"),
        "system:web_browser" => tr("Open the web browser"),
        "system:window_switcher" => tr("Switch to the next window"),
        "system:window_switcher_previous" => tr("Switch to the previous window"),
        "system:workspace_overview" => tr("Show the workspaces"),
        "close" => tr("Close the window"),
        "debug" => tr("Show the compositor's debugging view"),
        "disable" => tr("Disabled"),
        "last_workspace" => tr("Go to the last workspace"),
        "maximize" => tr("Maximise the window"),
        "fullscreen" => tr("Full screen"),
        "minimize" => tr("Minimise the window"),
        "migrate_workspace_to_next_output" => tr("Move the workspace to the next screen"),
        "migrate_workspace_to_previous_output" => tr("Move the workspace to the previous screen"),
        "move_to_last_workspace" => tr("Move the window to the last workspace"),
        "move_to_next_output" => tr("Move the window to the next screen"),
        "move_to_next_workspace" => tr("Move the window to the next workspace"),
        "move_to_previous_output" => tr("Move the window to the previous screen"),
        "move_to_previous_workspace" => tr("Move the window to the previous workspace"),
        "send_to_last_workspace" => tr("Send the window to the last workspace"),
        "send_to_next_output" => tr("Send the window to the next screen"),
        "send_to_next_workspace" => tr("Send the window to the next workspace"),
        "send_to_previous_output" => tr("Send the window to the previous screen"),
        "send_to_previous_workspace" => tr("Send the window to the previous workspace"),
        "next_output" => tr("Go to the next screen"),
        "next_workspace" => tr("Go to the next workspace"),
        "previous_output" => tr("Go to the previous screen"),
        "previous_workspace" => tr("Go to the previous workspace"),
        "swap_window" => tr("Swap windows"),
        "terminate" => tr("End the session"),
        "toggle_orientation" => tr("Change the tiling orientation"),
        "toggle_stacking" => tr("Stack or unstack windows"),
        "toggle_sticky" => tr("Show the window on every workspace"),
        "toggle_tiling" => tr("Turn tiling on or off"),
        "toggle_window_floating" => tr("Float or tile the window"),
        "zoom_in" => tr("Zoom in"),
        "zoom_out" => tr("Zoom out"),
        "reveal" => tr("Show the panels"),
        "focus_cycle" => tr("Move the focus between the window and the panels"),
        "cycle_keyboard_brightness" => tr("Change the keyboard light"),
        "toggle_airplane" => tr("Airplane mode"),
        "orientation:horizontal" => tr("Tile side by side"),
        "orientation:vertical" => tr("Tile one above the other"),
        "resizing:inwards" => tr("Shrink the window"),
        "resizing:outwards" => tr("Grow the window"),
        "focus:in" => tr("Focus into the group"),
        "focus:out" => tr("Focus out of the group"),
        "focus:left" => tr("Focus the window to the left"),
        "move:left" => tr("Move the window left"),
        "move_to_output:left" => tr("Move the window to the screen to the left"),
        "send_to_output:left" => tr("Send the window to the screen to the left"),
        "switch_output:left" => tr("Go to the screen to the left"),
        "migrate_workspace_to_output:left" => tr("Move the workspace to the screen to the left"),
        "focus:right" => tr("Focus the window to the right"),
        "move:right" => tr("Move the window right"),
        "move_to_output:right" => tr("Move the window to the screen to the right"),
        "send_to_output:right" => tr("Send the window to the screen to the right"),
        "switch_output:right" => tr("Go to the screen to the right"),
        "migrate_workspace_to_output:right" => tr("Move the workspace to the screen to the right"),
        "focus:up" => tr("Focus the window above"),
        "move:up" => tr("Move the window up"),
        "move_to_output:up" => tr("Move the window to the screen above"),
        "send_to_output:up" => tr("Send the window to the screen above"),
        "switch_output:up" => tr("Go to the screen above"),
        "migrate_workspace_to_output:up" => tr("Move the workspace to the screen above"),
        "focus:down" => tr("Focus the window below"),
        "move:down" => tr("Move the window down"),
        "move_to_output:down" => tr("Move the window to the screen below"),
        "send_to_output:down" => tr("Send the window to the screen below"),
        "switch_output:down" => tr("Go to the screen below"),
        "migrate_workspace_to_output:down" => tr("Move the workspace to the screen below"),
        _ => return None,
    };
    Some(words)
}

/// The words of an action whose argument is named in them, at `{}`.
fn template(action: &str) -> Option<String> {
    let words = match action {
        "workspace" => tr("Workspace {}"),
        "move_to_workspace" => tr("Move the window to workspace {}"),
        "send_to_workspace" => tr("Send the window to workspace {}"),
        "spawn" => tr("Run {}"),
        _ => return None,
    };
    Some(words)
}

/// The name of a binding's holder, which also titles its row: the other document's, else its
/// description, else the action's name; an action the grammar does not know is shown as is.
pub fn holder_name(listed: &Listed) -> String {
    let identity = identity(listed);
    if let Some(name) = owned(&identity) {
        return name;
    }
    if let Some(description) = listed.binding.get("description").and_then(|d| d.as_str()) {
        return description.to_owned();
    }
    action_words(&identity).unwrap_or(identity)
}

/// The bindings in force, in the order `listing` has them, as the conflict check takes them:
/// each with the holder it names and whether another document owns it.
pub fn bindings_from(listing: &Listing) -> Vec<Binding> {
    listing
        .bindings
        .iter()
        .filter_map(|listed| {
            let action = identity(listed);
            Some(Binding {
                combo: Combo::from_keys(listed.keys())?,
                holder: holder_name(listed),
                protected: owned(&action).is_some() || listed.protected,
                action,
            })
        })
        .collect()
}

/// Why a change to the bindings is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The combination is held by this holder.
    Taken(String),
    /// The action's binding is owned elsewhere and must keep one.
    Protected(String),
}

/// Whether `action` may be bound to `combo`. A binding of the same action does not collide
/// with itself, so reassigning one to the combination it has is allowed.
pub fn check_new(bindings: &[Binding], action: &str, combo: &Combo) -> Result<(), Refusal> {
    match bindings
        .iter()
        .find(|binding| binding.combo == *combo && binding.action != action)
    {
        Some(binding) => Err(Refusal::Taken(binding.holder.clone())),
        None => Ok(()),
    }
}

/// Whether the binding of `action` may be removed.
pub fn check_remove(bindings: &[Binding], action: &str) -> Result<(), Refusal> {
    match bindings
        .iter()
        .find(|binding| binding.action == action && binding.protected)
    {
        Some(binding) => Err(Refusal::Protected(binding.holder.clone())),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(combo: &str, action: &str, holder: &str, protected: bool) -> Binding {
        Binding {
            combo: Combo::parse(combo).expect("a valid combination"),
            action: action.into(),
            holder: holder.into(),
            protected,
        }
    }

    fn bindings() -> Vec<Binding> {
        vec![
            binding("Super+Space", "input-source", "Switch input source", true),
            binding("Super+C", "control-center", "Control center", true),
            binding("Super+T", "custom:terminal", "Terminal", false),
        ]
    }

    #[test]
    fn combinations_compare_without_case_or_modifier_order() {
        assert_eq!(Combo::parse("Shift+Super+a"), Combo::parse("super+SHIFT+A"));
        assert_eq!(Combo::parse("Control+Q"), Combo::parse("Ctrl+q"));
        assert_ne!(Combo::parse("Super+A"), Combo::parse("Super+Shift+A"));
        for bad in ["", "Super+", "Super", "Hyper+A", "Ctrl+Ctrl+A", "Ctrl++A"] {
            assert_eq!(Combo::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_colliding_binding_is_refused_with_the_holder() {
        let list = bindings();
        let space = Combo::parse("super+space").expect("valid");
        assert_eq!(
            check_new(&list, "custom:files", &space),
            Err(Refusal::Taken("Switch input source".into()))
        );
        assert_eq!(
            check_new(&list, "input-source", &space),
            Ok(()),
            "rebinding to itself"
        );
        let free = Combo::parse("Super+E").expect("valid");
        assert_eq!(check_new(&list, "custom:files", &free), Ok(()));
    }

    /// The listing of the client's own fixture, read through `shortcuts::list`.
    fn fixture() -> Listing {
        let dir =
            std::env::temp_dir().join(format!("athanor-core-bindings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let from = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../athanor-sulphur-client/tests/fixtures/bindings.toml"
        );
        std::fs::copy(from, dir.join("bindings.toml")).expect("the fixture");
        let listing = athanor_sulphur_client::shortcuts::list(
            &athanor_sulphur_client::store::Store::at(dir.clone()),
        )
        .expect("the fixture lists");
        std::fs::remove_dir_all(dir).expect("cleanup");
        listing
    }

    #[test]
    fn the_clients_canonical_keys_compare_with_a_written_combination() {
        assert_eq!(
            Combo::from_keys("Super+Shift+space"),
            Combo::parse("shift+super+Space")
        );
        assert_eq!(Combo::from_keys("Super+="), Combo::from_keys("Super+equal"));
        assert_eq!(Combo::from_keys("Super+Shift"), None, "no key");
    }

    #[test]
    fn every_binding_the_client_lists_has_a_holder() {
        let listing = fixture();
        let bindings = bindings_from(&listing);
        assert_eq!(bindings.len(), listing.bindings.len(), "none is lost");
        assert!(bindings.iter().all(|binding| !binding.holder.is_empty()));
        let holder = |keys: &str| {
            let combo = Combo::from_keys(keys).expect("keys");
            bindings
                .iter()
                .find(|binding| binding.combo == combo)
                .unwrap_or_else(|| panic!("{keys} is not listed"))
                .clone()
        };
        let space = holder("Super+space");
        assert_eq!(
            (space.holder.as_str(), space.protected),
            ("Switch input source", true)
        );
        let control = holder("Super+c");
        assert_eq!(
            (control.holder.as_str(), control.protected),
            ("Control center", true)
        );
        let mute = holder("XF86AudioMute");
        assert_eq!((mute.holder.as_str(), mute.protected), ("Mute", true));
        // A default's holder comes from its action; a user's, from its action and argument.
        let close = holder("Alt+F4");
        assert_eq!(
            (close.holder.as_str(), close.protected),
            ("Close the window", false)
        );
        let workspace = holder("Super+q");
        assert_eq!(workspace.holder, "Workspace 3");
        assert_eq!(holder("Super+t").holder, "Run foot");
    }

    #[test]
    fn a_binding_owned_elsewhere_is_never_removed() {
        let list = bindings();
        assert_eq!(
            check_remove(&list, "control-center"),
            Err(Refusal::Protected("Control center".into()))
        );
        assert_eq!(check_remove(&list, "custom:terminal"), Ok(()));
        let moved = Combo::parse("Super+Shift+C").expect("valid");
        assert_eq!(
            check_new(&list, "control-center", &moved),
            Ok(()),
            "reassigned, not removed"
        );
    }

    /// A conflict names every action in the interface's language: each one the client's
    /// grammar knows has words, and the words are in the Italian catalogue.
    #[test]
    fn every_action_of_the_grammar_is_named_in_the_catalogue() {
        let grammar = include_str!("../../athanor-sulphur-client/src/shortcuts/grammar.rs");
        let block = |from: &str| -> Vec<&str> {
            let rest = grammar.split_once(from).expect(from).1;
            rest.split_once("\n];")
                .expect("the end of the table")
                .0
                .lines()
                .collect()
        };
        let quoted = |line: &str| line.split('"').nth(1).map(str::to_owned);
        let mut identities: Vec<String> = block("const SYSTEMS: &[&str] = &[")
            .into_iter()
            .filter_map(quoted)
            .map(|system| format!("system:{system}"))
            .collect();
        assert!(identities.len() > 20, "the system actions are read");
        let choices = [
            ("Argument::Workspace", "3"),
            ("DIRECTIONS", "left right up down"),
            ("FOCUS", "left right up down in out"),
            ("RESIZE", "inwards outwards"),
            ("ORIENTATIONS", "horizontal vertical"),
            ("Argument::Command", "foot"),
            ("Argument::None", ""),
        ];
        let actions = grammar
            .split_once("const ACTIONS: &[(&str, Argument)] = &[")
            .expect("ACTIONS")
            .1;
        let actions = actions.split_once("\n];").expect("its end").0;
        for entry in actions.split("\n    (").skip(1) {
            let name = entry.split('"').nth(1).expect("a name");
            if name == "system" {
                continue;
            }
            let argument = choices
                .iter()
                .find(|(kind, _)| entry.contains(kind))
                .expect("a known argument")
                .1;
            if argument.is_empty() {
                identities.push(name.to_owned());
            }
            identities.extend(
                argument
                    .split_whitespace()
                    .map(|value| format!("{name}:{value}")),
            );
        }
        assert!(
            identities.len() > 60,
            "the actions are read: {identities:?}"
        );
        let catalogue =
            include_str!("../../../forge/specs/athanor-settings/athanor-settings-1.0.0/po/it.po");
        for identity in identities {
            let words = owned(&identity).or_else(|| action_words(&identity));
            let words = words.unwrap_or_else(|| panic!("{identity} has no words"));
            let msgid = words.replace('3', "{}").replace("foot", "{}");
            assert!(
                catalogue.contains(&format!("msgid \"{msgid}\"\n")),
                "{identity}: {msgid:?} is not in it.po"
            );
        }
    }
}
