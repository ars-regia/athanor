//! The user's key bindings, `$XDG_CONFIG_HOME/athanor/sulphur/bindings.toml` (doc_own_stack.md
//! decision 38), read at start and after each change through decision 27's watch, as
//! `windows.toml` is. athanor-sulphur-client's `shortcuts` module writes it; its
//! `data/os13-bindings.toml` holds the defaults in the file's form, which a test here compares
//! with `bindings::DEFAULTS` both ways.
//!
//! While the session is unlocked a binding of the user's comes before the defaults, `disable`
//! takes a default off its key, and `[system_actions]` gives a system action the user's command
//! line, which the user manager runs as `/bin/sh -c <line>` (D6 as decision 38 amends it). While
//! it is locked only the defaults act, with their own actions: no binding or command of the
//! user's runs on the lock screen. Skipped, each alone and logged: a binding or a `disable` on a
//! protected key (`bindings::protected`, the terminal switches included), a command for the lock
//! or the screen reader, a binding by key code or with no key, a key name xkbcommon does not
//! know, and an action the compositor does not carry out. A file refused whole changes nothing.

use crate::bindings::{on, protected, Action, Trigger, ALT, CTRL, DEFAULTS, SHIFT, SUPER};
use crate::input_settings::{follow_file, table};
use crate::session_calls::{
    AIRPLANE, BRIGHTNESS_DOWN, BRIGHTNESS_UP, CONTROL_CENTER, CYCLE_KEYBOARD_BRIGHTNESS,
    KEYBOARD_BRIGHTNESS_DOWN, KEYBOARD_BRIGHTNESS_UP, LAUNCHER, LIBRARY, LOG_OUT, MIC_MUTE, MUTE,
    NEXT, OVERVIEW, PLAY_PAUSE, POWER_OFF, PREVIOUS, SCREEN_READER, SWITCHER_NEXT,
    SWITCHER_PREVIOUS, VOLUME_DOWN, VOLUME_UP,
};
use crate::state::State;
use crate::tiling::Direction;
use crate::workspace::Step;
use crate::xkb_config::{read, root};
use smithay::input::keyboard::{xkb, Keysym};
use smithay::reexports::calloop::LoopHandle;
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// The file, under the configuration root.
const RELATIVE: &str = "athanor/sulphur/bindings.toml";

/// The bindings in force while the session is unlocked, and the user's command lines they run.
#[derive(Debug)]
pub(crate) struct UserBindings {
    table: Vec<(Trigger, Action)>,
    commands: Vec<String>,
    super_alone: Action,
}

impl Default for UserBindings {
    fn default() -> Self {
        UserBindings {
            table: DEFAULTS.to_vec(),
            commands: Vec::new(),
            super_alone: Action::Call(&LAUNCHER),
        }
    }
}

impl UserBindings {
    pub(crate) fn table(&self) -> &[(Trigger, Action)] {
        &self.table
    }

    /// What Super pressed and released alone does (D4): the launcher, or the user's command for
    /// the `launcher` system action (decision 38).
    pub(crate) fn super_alone(&self) -> Action {
        self.super_alone
    }

    /// The command line of `Action::Spawn(n)`.
    pub(crate) fn command(&self, n: usize) -> Option<&str> {
        self.commands.get(n).map(String::as_str)
    }
}

/// COSMIC's system actions and the default action each names; one with none acts only with a
/// command of the user's.
const SYSTEMS: &[(&str, Option<Action>)] = &[
    ("app_library", Some(Action::Call(&LIBRARY))),
    ("brightness_down", Some(Action::Call(&BRIGHTNESS_DOWN))),
    ("brightness_up", Some(Action::Call(&BRIGHTNESS_UP))),
    ("display_toggle", None),
    ("home_folder", None),
    ("input_source_switch", Some(Action::NextGroup)),
    (
        "keyboard_brightness_down",
        Some(Action::Call(&KEYBOARD_BRIGHTNESS_DOWN)),
    ),
    (
        "keyboard_brightness_up",
        Some(Action::Call(&KEYBOARD_BRIGHTNESS_UP)),
    ),
    ("launcher", Some(Action::Call(&LAUNCHER))),
    ("lock_screen", Some(Action::Lock)),
    ("log_out", Some(Action::Call(&LOG_OUT))),
    ("mute", Some(Action::Call(&MUTE))),
    ("mute_mic", Some(Action::Call(&MIC_MUTE))),
    ("play_pause", Some(Action::Call(&PLAY_PAUSE))),
    ("play_next", Some(Action::Call(&NEXT))),
    ("play_prev", Some(Action::Call(&PREVIOUS))),
    ("power_off", Some(Action::Call(&POWER_OFF))),
    ("screen_reader", Some(Action::Run(&SCREEN_READER))),
    ("screenshot", None),
    ("suspend", None),
    ("terminal", None),
    ("touchpad_toggle", Some(Action::TouchpadToggle)),
    ("volume_lower", Some(Action::Call(&VOLUME_DOWN))),
    ("volume_raise", Some(Action::Call(&VOLUME_UP))),
    ("web_browser", None),
    ("window_switcher", Some(Action::Call(&SWITCHER_NEXT))),
    (
        "window_switcher_previous",
        Some(Action::Call(&SWITCHER_PREVIOUS)),
    ),
    ("workspace_overview", Some(Action::Call(&OVERVIEW))),
];

/// The commands of the system actions Athanor carries out itself that are not the user's choice:
/// COSMIC's stock ones and the ones Athanor wrote into COSMIC's file. A file an earlier import
/// wrote may hold one; the action keeps its default. The client's list is the same (os13-bindings.toml).
const STOCK: &[(&str, &str)] = &[
    ("app_library", "cosmic-app-library"),
    (
        "brightness_down",
        "busctl --user call com.system76.CosmicSettingsDaemon /com/system76/CosmicSettingsDaemon com.system76.CosmicSettingsDaemon DecreaseDisplayBrightness",
    ),
    (
        "brightness_down",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.BrightnessDown",
    ),
    (
        "brightness_up",
        "busctl --user call com.system76.CosmicSettingsDaemon /com/system76/CosmicSettingsDaemon com.system76.CosmicSettingsDaemon IncreaseDisplayBrightness",
    ),
    (
        "brightness_up",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.BrightnessUp",
    ),
    (
        "input_source_switch",
        "busctl --user call com.system76.CosmicSettingsDaemon /com/system76/CosmicSettingsDaemon com.system76.CosmicSettingsDaemon InputSourceSwitch",
    ),
    ("launcher", "cosmic-launcher"),
    (
        "launcher",
        "gdbus call --session --dest os.athanor.Launcher1 --object-path /os/athanor/Launcher1 --method os.athanor.Launcher1.Show",
    ),
    ("log_out", "cosmic-osd log-out"),
    (
        "log_out",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.AskLogOut",
    ),
    (
        "mute",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.ToggleMute",
    ),
    ("mute", "wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"),
    (
        "mute_mic",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.ToggleMicMute",
    ),
    ("mute_mic", "wpctl set-mute @DEFAULT_AUDIO_SOURCE@ toggle"),
    (
        "play_next",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.Next",
    ),
    ("play_next", "playerctl next"),
    (
        "play_pause",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.PlayPause",
    ),
    ("play_pause", "playerctl play-pause"),
    (
        "play_prev",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.Previous",
    ),
    ("play_prev", "playerctl previous"),
    ("power_off", "cosmic-osd shutdown"),
    (
        "power_off",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.AskPowerOff",
    ),
    ("touchpad_toggle", "cosmic-osd touchpad"),
    (
        "touchpad_toggle",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.ToggleTouchpad",
    ),
    (
        "volume_lower",
        "busctl --user call com.system76.CosmicSettingsDaemon /com/system76/CosmicSettingsDaemon com.system76.CosmicSettingsDaemon VolumeDown",
    ),
    (
        "volume_lower",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.VolumeDown",
    ),
    (
        "volume_raise",
        "busctl --user call com.system76.CosmicSettingsDaemon /com/system76/CosmicSettingsDaemon com.system76.CosmicSettingsDaemon VolumeUp",
    ),
    (
        "volume_raise",
        "gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.VolumeUp",
    ),
    ("window_switcher", "cosmic-launcher alt-tab"),
    ("window_switcher_previous", "cosmic-launcher shift-alt-tab"),
    ("workspace_overview", "cosmic-workspaces"),
];

/// What one `[[binding]]` table does.
enum Row {
    Bind(Trigger, Action),
    Disable(Trigger),
}

/// The modifiers and the key's sym of `keys`, COSMIC's form, the key resolved as COSMIC
/// resolves it: one character as its sym in lower case, a name case-sensitive first, then not.
fn resolve(keys: &str) -> Result<(u8, Keysym), String> {
    let mut mods = 0;
    let mut sym = None;
    for token in keys.split('+').map(str::trim) {
        // xkbcommon panics on a NUL in a key's name.
        if token.contains('\0') {
            return Err(format!("{keys:?}: a NUL"));
        }
        let bit = [
            ("super", SUPER),
            ("ctrl", CTRL),
            ("alt", ALT),
            ("shift", SHIFT),
        ]
        .into_iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(token));
        match (bit, sym) {
            (Some((_, bit)), _) => mods |= bit,
            (None, Some(_)) => return Err(format!("{keys}: two keys")),
            (None, None) => {
                let mut chars = token.chars();
                let found = match (chars.next(), chars.next()) {
                    (Some(c), None) => c.to_lowercase().next().map(Keysym::from_char),
                    _ => [xkb::KEYSYM_NO_FLAGS, xkb::KEYSYM_CASE_INSENSITIVE]
                        .into_iter()
                        .map(|flags| xkb::keysym_from_name(token, flags))
                        .find(|sym| *sym != Keysym::NoSymbol),
                };
                sym = Some(found.ok_or_else(|| format!("{keys}: {token:?} is not a key"))?);
            }
        }
    }
    Ok((mods, sym.ok_or_else(|| format!("{keys}: no key"))?))
}

/// `resolve`'s trigger, unless its key is protected.
fn trigger(keys: &str) -> Result<Trigger, String> {
    let (mods, sym) = resolve(keys)?;
    if protected(mods, &[sym]) {
        return Err(format!("{keys}: a protected key"));
    }
    Ok(on(mods, sym))
}

/// The direction of a table's `direction`, of the four.
fn direction(table: &Table) -> Option<Direction> {
    match table.get("direction").and_then(Value::as_str)? {
        "left" => Some(Direction::Left),
        "right" => Some(Direction::Right),
        "up" => Some(Direction::Up),
        "down" => Some(Direction::Down),
        _ => None,
    }
}

/// A table's `workspace`, from 1 to 255.
fn workspace(table: &Table) -> Option<u8> {
    let n = table.get("workspace").and_then(Value::as_integer)?;
    u8::try_from(n).ok().filter(|n| *n > 0)
}

/// A command line the worker can hand to `/bin/sh -c`.
fn command_line(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|line| !line.trim().is_empty() && !line.contains('\0'))
}

/// One `[[binding]]` table; a `spawn` adds its command to `commands`, and a `system` action
/// whose command the user replaced, the n-th of `replaced`, runs it.
fn row(
    entry: &Value,
    replaced: &[(&str, usize)],
    commands: &mut Vec<String>,
) -> Result<Row, String> {
    let table = entry.as_table().ok_or("not a table")?;
    let keys = table.get("keys").and_then(Value::as_str).ok_or("no keys")?;
    if table.contains_key("keycode") {
        return Err(format!("{keys}: a binding by key code"));
    }
    let trigger = trigger(keys)?;
    let name = table
        .get("action")
        .and_then(Value::as_str)
        .ok_or("no action")?;
    let missing = || format!("{keys}: {name} without its argument");
    let action = match name {
        "disable" => return Ok(Row::Disable(trigger)),
        "close" => Action::CloseFocused,
        "terminate" => Action::Terminate,
        "focus" => Action::FocusToward(direction(table).ok_or_else(missing)?),
        "move" => Action::SwapToward(direction(table).ok_or_else(missing)?),
        "toggle_orientation" => Action::TurnSplit,
        "resizing" => match table.get("direction").and_then(Value::as_str) {
            Some("outwards") => Action::GrowTile,
            Some("inwards") => Action::ShrinkTile,
            _ => return Err(missing()),
        },
        "toggle_window_floating" => Action::ToggleFloating,
        "zoom_in" => Action::ZoomIn,
        "zoom_out" => Action::ZoomOut,
        "workspace" => Action::Workspace(workspace(table).ok_or_else(missing)?),
        "last_workspace" => Action::LastWorkspace,
        "move_to_workspace" => Action::MoveTo(workspace(table).ok_or_else(missing)?),
        "move_to_last_workspace" => Action::MoveToLast,
        "next_workspace" => Action::Step(Step::Next),
        "previous_workspace" => Action::Step(Step::Previous),
        "move_to_next_workspace" => Action::Carry(Step::Next),
        "move_to_previous_workspace" => Action::Carry(Step::Previous),
        "reveal" => Action::Reveal,
        "focus_cycle" => Action::FocusCycle,
        "control_center" => Action::Call(&CONTROL_CENTER),
        "cycle_keyboard_brightness" => Action::Call(&CYCLE_KEYBOARD_BRIGHTNESS),
        "toggle_airplane" => Action::Call(&AIRPLANE),
        "spawn" => {
            let line = table
                .get("command")
                .and_then(command_line)
                .ok_or_else(missing)?;
            let at = commands.len();
            commands.push(line.to_owned());
            Action::Spawn(at)
        }
        "system" => {
            let system = table
                .get("system")
                .and_then(Value::as_str)
                .ok_or_else(missing)?;
            let found = replaced.iter().find(|(name, _)| *name == system);
            match (found, SYSTEMS.iter().find(|(name, _)| *name == system)) {
                (Some((_, n)), _) => Action::Spawn(*n),
                (None, Some((_, Some(action)))) => *action,
                (None, Some((_, None))) => return Err(format!("{keys}: {system} has no command")),
                (None, None) => return Err(format!("{keys}: {system} is not a system action")),
            }
        }
        other => {
            return Err(format!(
                "{keys}: {other} is not carried out by the compositor"
            ))
        }
    };
    Ok(Row::Bind(trigger, action))
}

/// Reads one `bindings.toml`, with what it skipped, each with its reason.
pub(crate) fn parse(text: &str) -> Result<(UserBindings, Vec<String>), String> {
    let mut file = table(text)?;
    let mut skipped = Vec::new();
    let mut commands = Vec::new();
    let mut replaced: Vec<(&str, usize)> = Vec::new();
    match file.remove("system_actions") {
        None => {}
        Some(Value::Table(entries)) => {
            for (name, value) in &entries {
                let known = SYSTEMS.iter().find(|(system, _)| system == name);
                match (known, command_line(value)) {
                    (None, _) => skipped.push(format!("system_actions.{name}: unknown")),
                    (Some(_), _) if ["lock_screen", "screen_reader"].contains(&name.as_str()) => {
                        skipped.push(format!("system_actions.{name}: not the user's to replace"))
                    }
                    (Some((system, _)), Some(line)) if STOCK.contains(&(*system, line)) => {
                        skipped.push(format!("system_actions.{name}: COSMIC's stock command"))
                    }
                    (Some((system, _)), Some(line)) => {
                        replaced.push((system, commands.len()));
                        commands.push(line.to_owned());
                    }
                    (Some(_), None) => {
                        skipped.push(format!("system_actions.{name}: not a command line"))
                    }
                }
            }
        }
        Some(other) => skipped.push(format!("system_actions: a {}", other.type_str())),
    }
    let mut user = Vec::new();
    let mut disabled = Vec::new();
    match file.remove("binding") {
        None => {}
        Some(Value::Array(entries)) => {
            for (at, entry) in entries.iter().enumerate() {
                match row(entry, &replaced, &mut commands) {
                    Ok(Row::Bind(trigger, action)) => user.push((trigger, action)),
                    Ok(Row::Disable(trigger)) => disabled.push(trigger),
                    Err(reason) => {
                        skipped.push(format!("binding {}: {reason}", at.saturating_add(1)))
                    }
                }
            }
        }
        Some(other) => skipped.push(format!("binding: a {}", other.type_str())),
    }
    skipped.extend(file.keys().map(|key| format!("{key}: unknown key")));
    // A default whose system action has the user's command runs it.
    let replacing = |action: &Action| {
        SYSTEMS
            .iter()
            .filter(|(_, default)| default.as_ref() == Some(action))
            .find_map(|(system, _)| replaced.iter().find(|(name, _)| name == system))
            .map(|(_, n)| Action::Spawn(*n))
    };
    let defaults = DEFAULTS
        .iter()
        .filter(|(trigger, _)| !disabled.contains(trigger))
        .map(|(trigger, action)| (*trigger, replacing(action).unwrap_or(*action)));
    let table = user.into_iter().chain(defaults).collect();
    let launcher = Action::Call(&LAUNCHER);
    let super_alone = replacing(&launcher).unwrap_or(launcher);
    Ok((
        UserBindings {
            table,
            commands,
            super_alone,
        },
        skipped,
    ))
}

/// Reads the file at start and after each change of it. Without a path or a watch the defaults
/// or the first read stay.
pub(crate) fn start(state: &mut State, handle: &LoopHandle<'static, State>) {
    let Some(root) = root() else {
        tracing::warn!("no configuration root: the key bindings keep their defaults");
        return;
    };
    follow(state, handle, root.join(RELATIVE));
}

/// Watches `path`, then reads it, so a write between the two is not missed.
pub(crate) fn follow(state: &mut State, handle: &LoopHandle<'static, State>, path: PathBuf) {
    follow_file(state, handle, path, State::load_user_bindings);
}

impl State {
    /// Reads `path` and applies it. An absent file gives the defaults; a refused one changes
    /// nothing.
    pub(crate) fn load_user_bindings(&mut self, path: &Path) {
        let read = read(path).map_err(|reason| reason.to_string());
        self.user_bindings = match read.and_then(|text| text.map(|text| parse(&text)).transpose()) {
            Ok(Some((bindings, skipped))) => {
                for reason in skipped {
                    tracing::warn!(?path, %reason, "bindings.toml: an entry is skipped");
                }
                bindings
            }
            Ok(None) => {
                tracing::info!(?path, "no bindings.toml: the defaults apply");
                UserBindings::default()
            }
            Err(reason) => {
                tracing::warn!(?path, %reason, "bindings.toml refused: the bindings stay");
                return;
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client's copy of the defaults, in the file's form.
    const OS13: &str =
        include_str!("../../../../../system/athanor-sulphur-client/data/os13-bindings.toml");

    fn read(text: &str) -> UserBindings {
        let (bindings, skipped) = parse(&format!("schema = 1\n{text}")).expect("read");
        assert!(skipped.is_empty(), "{skipped:?}");
        bindings
    }

    fn action(bindings: &UserBindings, mods: u8, sym: Keysym) -> Option<Action> {
        bindings
            .table()
            .iter()
            .find(|(trigger, _)| *trigger == on(mods, sym))
            .map(|(_, action)| *action)
    }

    /// The client's copy reads as `DEFAULTS`, row for row, but the protected defaults, which
    /// a user's binding cannot take; its protected keys are protected here, and every default
    /// no inhibitor takes is among them.
    #[test]
    fn the_clients_copy_is_the_defaults_both_ways() {
        let mut copy: Table = toml::from_str(OS13).expect("toml");
        let listed: Vec<Trigger> = copy["protected"]
            .as_array()
            .expect("protected")
            .iter()
            .map(|key| {
                let (mods, sym) = resolve(key.as_str().expect("a string")).expect("a key");
                assert!(protected(mods, &[sym]), "{key}");
                on(mods, sym)
            })
            .collect();
        let kept = |action: &Action| action.never_inhibited();
        for (trigger, action) in DEFAULTS.iter().filter(|(_, action)| kept(action)) {
            assert!(
                listed.contains(trigger),
                "{trigger:?} {action:?} is not listed"
            );
        }
        copy.remove("protected");
        copy.remove("keyless_systems");
        copy.remove("cosmic");
        let (bindings, skipped) = parse(&toml::to_string(&copy).expect("text")).expect("read");
        let ours = DEFAULTS.iter().filter(|(_, action)| !kept(action)).copied();
        let user = bindings.table().len() - DEFAULTS.len();
        assert_eq!(bindings.table()[..user], ours.collect::<Vec<_>>()[..]);
        assert_eq!(skipped.len(), DEFAULTS.len() - user, "{skipped:?}");
        assert!(
            skipped
                .iter()
                .all(|reason| reason.ends_with("a protected key")),
            "{skipped:?}"
        );
    }

    #[test]
    fn a_binding_comes_before_the_defaults_and_disable_takes_one_off() {
        let bindings = read(
            "[[binding]]\nkeys = \"Super+T\"\naction = \"spawn\"\ncommand = \"foot\"\n\
             [[binding]]\nkeys = \"Super+q\"\naction = \"workspace\"\nworkspace = 3\n\
             [[binding]]\nkeys = \"Super+o\"\naction = \"disable\"\n",
        );
        assert_eq!(action(&bindings, SUPER, Keysym::t), Some(Action::Spawn(0)));
        assert_eq!(bindings.command(0), Some("foot"));
        assert_eq!(
            bindings.table()[1],
            (on(SUPER, Keysym::q), Action::Workspace(3))
        );
        assert_eq!(action(&bindings, SUPER, Keysym::o), None, "disabled");
        assert_eq!(
            action(&bindings, SUPER, Keysym::g),
            Some(Action::ToggleFloating)
        );
    }

    /// A binding whose key has a NUL is skipped alone: in a name xkbcommon cannot take it, and
    /// by itself it is no key. Another control character in a name only makes it no key's.
    #[test]
    fn a_nul_in_a_key_is_skipped_alone() {
        let (bindings, skipped) = parse(
            "schema = 1\n\
             [[binding]]\nkeys = \"Super+\\u0000\"\naction = \"disable\"\n\
             [[binding]]\nkeys = \"Super+Ret\\u0000urn\"\naction = \"disable\"\n\
             [[binding]]\nkeys = \"Super+Ret\\turn\"\naction = \"disable\"\n\
             [[binding]]\nkeys = \"Super+q\"\naction = \"workspace\"\nworkspace = 3\n",
        )
        .expect("read");
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped[2].ends_with("is not a key"), "{skipped:?}");
        assert_eq!(
            action(&bindings, SUPER, Keysym::q),
            Some(Action::Workspace(3))
        );
    }

    /// A system action with the user's command runs it from its default key and from a binding.
    #[test]
    fn a_system_action_takes_the_users_command() {
        let bindings = read(
            "[system_actions]\nmute = \"my-mute\"\nterminal = \"foot\"\n\
             [[binding]]\nkeys = \"Super+Return\"\naction = \"system\"\nsystem = \"terminal\"\n",
        );
        let mute = action(&bindings, 0, Keysym::XF86_AudioMute).expect("mute");
        let Action::Spawn(n) = mute else {
            panic!("{mute:?}")
        };
        assert_eq!(bindings.command(n), Some("my-mute"));
        let Some(Action::Spawn(n)) = action(&bindings, SUPER, Keysym::Return) else {
            panic!("terminal")
        };
        assert_eq!(bindings.command(n), Some("foot"));
    }

    /// COSMIC's stock command, which an earlier import may have stored, leaves the default in
    /// place, and `STOCK` is the client's list of them (the `gdbus` lines there are Athanor's own).
    #[test]
    fn a_stock_cosmic_command_keeps_the_default() {
        let (bindings, skipped) = parse(
            "schema = 1\n[system_actions]\nworkspace_overview = \"cosmic-workspaces\"\n\
             launcher = \"cosmic-launcher\"\napp_library = \"my-library\"\n\
             window_switcher = \"cosmic-launcher alt-tab\"\n\
             window_switcher_previous = \"cosmic-launcher shift-alt-tab\"\n\
             log_out = \"cosmic-osd log-out\"\n\
             volume_raise = \"gdbus call --session --dest os.athanor.Osd1 --object-path /os/athanor/Osd1 --method os.athanor.Osd1.VolumeUp\"\n",
        )
        .expect("read");
        assert_eq!(skipped.len(), 6, "{skipped:?}");
        assert_eq!(
            action(&bindings, SUPER, Keysym::w),
            Some(Action::Call(&OVERVIEW))
        );
        assert_eq!(
            action(&bindings, ALT, Keysym::Tab),
            Some(Action::Call(&SWITCHER_NEXT))
        );
        assert_eq!(bindings.super_alone(), Action::Call(&LAUNCHER));
        assert_eq!(bindings.command(0), Some("my-library"));

        let copy = table(include_str!(
            "../../../../../system/athanor-sulphur-client/data/os13-bindings.toml"
        ))
        .expect("the client's copy");
        let mut listed = Vec::new();
        for (system, lines) in copy["cosmic"]["system_actions"].as_table().expect("table") {
            for line in lines.as_array().expect("list") {
                listed.push((system.as_str(), line.as_str().expect("string")));
            }
        }
        listed.sort_unstable();
        assert_eq!(listed, STOCK);
    }

    /// Super alone shows the launcher, or runs the user's command for it, which no key binds.
    #[test]
    fn super_alone_takes_the_users_launcher_command() {
        assert_eq!(read("").super_alone(), Action::Call(&LAUNCHER));
        let bindings = read("[system_actions]\nlauncher = \"my-launcher\"\n");
        let Action::Spawn(n) = bindings.super_alone() else {
            panic!("{:?}", bindings.super_alone())
        };
        assert_eq!(bindings.command(n), Some("my-launcher"));
        assert_eq!(bindings.table().len(), DEFAULTS.len(), "and binds no key");
    }

    /// A protected key, an imported terminal switch included, and the lock's command are
    /// skipped; an unknown action or key is skipped alone.
    #[test]
    fn what_is_refused_is_skipped_alone() {
        let (bindings, skipped) = parse(
            "schema = 1\n[system_actions]\nlock_screen = \"true\"\nscreen_reader = \"true\"\n\
             [[binding]]\nkeys = \"Super+Escape\"\naction = \"spawn\"\ncommand = \"foot\"\n\
             [[binding]]\nkeys = \"Ctrl+Alt+F2\"\naction = \"spawn\"\ncommand = \"foot\"\n\
             [[binding]]\nkeys = \"Super+Alt+t\"\naction = \"disable\"\n\
             [[binding]]\nkeys = \"Super+m\"\naction = \"maximize\"\n\
             [[binding]]\nkeys = \"Super+NoSuchKey\"\naction = \"close\"\n\
             [[binding]]\nkeys = \"Super\"\nkeycode = 38\naction = \"close\"\n\
             [[binding]]\nkeys = \"Super\"\naction = \"close\"\n\
             [[binding]]\nkeys = \"Super+b\"\naction = \"system\"\nsystem = \"terminal\"\n\
             [[binding]]\nkeys = \"Super+n\"\naction = \"close\"\n",
        )
        .expect("read");
        assert_eq!(skipped.len(), 10, "{skipped:?}");
        assert_eq!(
            bindings.table()[0],
            (on(SUPER, Keysym::n), Action::CloseFocused)
        );
        assert_eq!(bindings.table().len(), DEFAULTS.len() + 1);
        assert_eq!(action(&bindings, SUPER, Keysym::Escape), Some(Action::Lock));
        assert_eq!(
            action(&bindings, SUPER | ALT, Keysym::t),
            Some(Action::Reveal)
        );
    }

    /// The bindings in force, the first on each trigger, a command by its text.
    fn effective(bindings: &UserBindings) -> Vec<(Trigger, String)> {
        let mut seen: Vec<(Trigger, String)> = Vec::new();
        for (trigger, action) in bindings.table() {
            if seen.iter().any(|(other, _)| other == trigger) {
                continue;
            }
            let action = match action {
                Action::Spawn(n) => format!("spawn {:?}", bindings.command(*n)),
                other => format!("{other:?}"),
            };
            seen.push((*trigger, action));
        }
        seen
    }

    /// The fixture the client's reader shares (ADR-0150 point 4) gives the bindings of its
    /// effective form, which skips nothing; the client lists the same (`shortcuts::list`).
    #[test]
    fn the_shared_fixture_reads_as_its_effective_form() {
        let fixture = include_str!(
            "../../../../../system/athanor-sulphur-client/tests/fixtures/bindings.toml"
        );
        let clean = include_str!(
            "../../../../../system/athanor-sulphur-client/tests/fixtures/bindings-effective.toml"
        );
        let (read, skipped) = parse(fixture).expect("the fixture");
        let (expected, none) = parse(clean).expect("its effective form");
        assert!(none.is_empty(), "{none:?}");
        assert_eq!(skipped.len(), 14, "{skipped:?}");
        assert_eq!(effective(&read), effective(&expected));
        // The protected keys keep their defaults, and the lock its own action.
        assert_eq!(action(&read, SUPER, Keysym::Escape), Some(Action::Lock));
        assert_eq!(action(&read, SUPER | ALT, Keysym::t), Some(Action::Reveal));
    }

    /// The system actions with a default action are those the client's copy binds by default,
    /// on a row or keyless (the launcher, on Super alone): the client's reader lists a user's
    /// `system` binding with neither a default nor a command by that copy (`shortcuts::list`).
    #[test]
    fn the_systems_with_a_default_are_those_the_defaults_bind() {
        let copy: Table = toml::from_str(OS13).expect("toml");
        let mut bound: Vec<&str> = copy["binding"]
            .as_array()
            .expect("bindings")
            .iter()
            .filter_map(|binding| binding.get("system").and_then(Value::as_str))
            .chain(
                copy["keyless_systems"]
                    .as_array()
                    .expect("keyless systems")
                    .iter()
                    .filter_map(Value::as_str),
            )
            .collect();
        bound.sort_unstable();
        bound.dedup();
        let mut defaulted: Vec<&str> = SYSTEMS
            .iter()
            .filter(|(_, action)| action.is_some())
            .map(|(name, _)| *name)
            .collect();
        defaulted.sort_unstable();
        assert_eq!(bound, defaulted);
    }

    #[test]
    fn a_file_without_its_schema_is_refused() {
        assert!(parse("[[binding]]\nkeys = \"Super+t\"\naction = \"close\"\n").is_err());
        assert!(parse("schema = 1\n[[binding]\n").is_err());
    }
}
