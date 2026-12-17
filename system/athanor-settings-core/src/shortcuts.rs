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

// shortcut: the names of actions other than those `owned` are the action's words in English,
// not translated; upgrade with a table of them when Settings ships a language whose users
// read the shortcut list.
/// The name of a binding's holder, which also titles its row: the other document's, else its
/// description, else the action in words.
pub fn holder_name(listed: &Listed) -> String {
    let identity = identity(listed);
    if let Some(name) = owned(&identity) {
        return name;
    }
    if let Some(description) = listed.binding.get("description").and_then(|d| d.as_str()) {
        return description.to_owned();
    }
    let mut words = identity.replacen(['_', ':'], " ", 2);
    if listed.action() == "spawn" {
        words = format!("Run {}", identity.trim_start_matches("spawn:"));
    }
    let mut chars = words.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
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
        let dir = std::env::temp_dir().join(format!("athanor-core-bindings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        let from = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../athanor-sulphur-client/tests/fixtures/bindings.toml"
        );
        std::fs::copy(from, dir.join("bindings.toml")).expect("the fixture");
        let listing = athanor_sulphur_client::shortcuts::list(&athanor_sulphur_client::store::Store::at(dir.clone()))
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
        assert_eq!((close.holder.as_str(), close.protected), ("Close", false));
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
}
