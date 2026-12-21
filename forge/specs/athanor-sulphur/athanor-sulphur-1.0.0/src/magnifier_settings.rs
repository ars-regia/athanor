//! The magnifier's behaviour, `accessibility.toml` of the preference store (ADR-0150 point 2;
//! doc_accessibility.md AX10), read at start and after each change, as decision 38's files
//! are: the percentage a zoom step adds, how the view follows the pointer and whether Super
//! with the scroll wheel zooms. Its `show_overlay` is read by no one: the compositor draws no
//! zoom overlay (AX10, as amended on 2026-12-19). The colour inversion and filter are not
//! stored here: the compositor keeps the last a client sent, none before (AX10, as amended on
//! 2026-11-18).

use crate::input_settings::{follow_file, table};
use crate::state::State;
use crate::xkb_config::{read, root};
use smithay::reexports::calloop::LoopHandle;
use std::path::Path;
use toml::Value;

/// The file, under the configuration root, which `athanor-sulphur-client` writes through its
/// `accessibility` module.
const RELATIVE: &str = "athanor/sulphur/accessibility.toml";

/// How the magnified view follows the pointer: cosmic-comp's `ZoomMovement`, in the file by
/// the snake_case name of its variant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Movement {
    /// The view moves once the pointer reaches its edge.
    OnEdge,
    /// The pointer stays at the centre of the output while the view can move.
    Centered,
    /// The point under the pointer stays where it is on the output.
    Continuously,
}

/// The percentage a zoom step adds, how the view follows, and whether Super with the scroll
/// wheel zooms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    pub increment: u32,
    pub moves: Movement,
    pub mouse_shortcuts: bool,
}

/// cosmic-comp's defaults (`ZoomConfig::default`), which an absent file or key takes.
impl Default for Zoom {
    fn default() -> Self {
        Self {
            increment: 50,
            moves: Movement::Continuously,
            mouse_shortcuts: true,
        }
    }
}

/// Reads one `accessibility.toml`, with what it skipped, each with its reason: `increment`, a
/// whole number (one too large for 32 bits is the largest), `view_moves`, `on_edge`,
/// `centered` or `continuously`, and `enable_mouse_zoom_shortcuts`, a boolean. An absent key
/// takes its default; a key of another value, and an unknown key, are skipped and the rest
/// applies. `show_overlay` is read and not applied. A file that is not TOML, or of another
/// schema, is refused whole.
pub fn parse(text: &str) -> Result<(Zoom, Vec<String>), String> {
    let mut zoom = Zoom::default();
    let mut skipped = Vec::new();
    for (name, value) in table(text)? {
        match (name.as_str(), &value) {
            ("increment", Value::Integer(increment)) if *increment >= 0 => {
                zoom.increment = u32::try_from(*increment).unwrap_or(u32::MAX)
            }
            ("view_moves", Value::String(moves)) => match moves.as_str() {
                "on_edge" => zoom.moves = Movement::OnEdge,
                "centered" => zoom.moves = Movement::Centered,
                "continuously" => zoom.moves = Movement::Continuously,
                other => skipped.push(format!("view_moves: {other} is not a movement")),
            },
            ("enable_mouse_zoom_shortcuts", Value::Boolean(on)) => zoom.mouse_shortcuts = *on,
            ("show_overlay", Value::Boolean(_)) => {}
            (
                key @ ("increment" | "view_moves" | "enable_mouse_zoom_shortcuts" | "show_overlay"),
                _,
            ) => skipped.push(format!("{key}: {value} is not a value of it")),
            (other, _) => skipped.push(format!("{other}: unknown key")),
        }
    }
    Ok((zoom, skipped))
}

/// Reads the file at start and after each change of it. Without a configuration root the
/// defaults stay, logged.
pub fn start(state: &mut State, handle: &LoopHandle<'static, State>) {
    let Some(root) = root() else {
        tracing::warn!("no configuration root: the magnifier keeps its defaults");
        return;
    };
    follow_file(state, handle, root.join(RELATIVE), State::load_zoom);
}

impl State {
    /// Reads the magnifier's behaviour at `path`: an absent file gives the defaults, a refused
    /// one changes nothing, and an increment of 0, which would never change the level, is 50,
    /// logged.
    pub fn load_zoom(&mut self, path: &Path) {
        let read = read(path).map_err(|reason| reason.to_string());
        let mut zoom = match read.and_then(|text| text.map(|text| parse(&text)).transpose()) {
            Ok(Some((zoom, skipped))) => {
                for reason in skipped {
                    tracing::warn!(?path, %reason, "accessibility.toml: a key is skipped");
                }
                zoom
            }
            Ok(None) => {
                tracing::info!(?path, "no accessibility.toml: the defaults apply");
                Zoom::default()
            }
            Err(reason) => {
                tracing::warn!(?path, %reason, "accessibility.toml refused: the magnifier stays");
                return;
            }
        };
        if zoom.increment == 0 {
            tracing::warn!(
                ?path,
                "accessibility.toml has an increment of 0: 50 is used"
            );
            zoom.increment = Zoom::default().increment;
        }
        self.a11y.zoom = zoom;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixture the client reads too (`athanor_sulphur_client::accessibility`).
    #[test]
    fn magnifier_the_shared_fixture_is_read() {
        let text = include_str!(
            "../../../../../system/athanor-sulphur-client/tests/fixtures/accessibility.toml"
        );
        let (zoom, skipped) = parse(text).expect("the fixture");
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            zoom,
            Zoom {
                increment: 25,
                moves: Movement::OnEdge,
                mouse_shortcuts: false,
            }
        );
    }

    /// Each movement, an absent key's default, and an increment of 0 as written: `load_zoom`
    /// replaces it.
    #[test]
    fn magnifier_each_movement_and_the_defaults_are_read() {
        assert_eq!(parse("schema = 1\n").expect("defaults").0, Zoom::default());
        for (name, moves) in [
            ("on_edge", Movement::OnEdge),
            ("centered", Movement::Centered),
            ("continuously", Movement::Continuously),
        ] {
            let (zoom, _) = parse(&format!(
                "schema = 1\nview_moves = \"{name}\"\nincrement = 0\n"
            ))
            .expect("a file");
            assert_eq!((zoom.moves, zoom.increment), (moves, 0), "{name}");
        }
    }

    /// An increment too large for 32 bits is the largest.
    #[test]
    fn magnifier_a_huge_increment_is_the_largest() {
        let (zoom, _) = parse("schema = 1\nincrement = 9223372036854775807\n").expect("a file");
        assert_eq!(zoom.increment, u32::MAX);
    }

    /// A key of another value, and an unknown key, are skipped alone.
    #[test]
    fn magnifier_a_wrong_key_is_skipped_alone() {
        let text = "schema = 1\nincrement = -1\nview_moves = \"OnEdge\"\nshow_overlay = 1\nenable_mouse_zoom_shortcuts = false\nfuture = 1\n";
        let (zoom, skipped) = parse(text).expect("a file");
        assert_eq!(skipped.len(), 4, "{skipped:?}");
        assert_eq!(
            zoom,
            Zoom {
                mouse_shortcuts: false,
                ..Zoom::default()
            }
        );
    }

    /// A file that is not TOML, has no schema or another one is refused whole.
    #[test]
    fn magnifier_a_malformed_file_or_another_schema_is_refused() {
        for text in [
            "increment = ",
            "increment = 25\n",
            "schema = 2\n",
            "(start_on_login: false, show_overlay: true, increment: 50)",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
    }
}
