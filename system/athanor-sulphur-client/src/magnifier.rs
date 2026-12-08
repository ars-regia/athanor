//! The magnifier's behaviour, cosmic-comp's `accessibility_zoom` (doc_accessibility.md AX2,
//! AX10), which cosmic-comp and athanor-sulphur read live (`screen_filter.rs`). Switching the
//! magnifier on and off is not here: `Client::set_magnifier` does it through the compositor.
//! `write` changes the three fields the Accessibility page owns and keeps the others.

use std::io;
use std::ops::RangeInclusive;
use std::path::PathBuf;

use crate::cosmic_config;

const COMPONENT: &str = "com.system76.CosmicComp";
const KEY: &str = "accessibility_zoom";
/// The increment `write` accepts, in percent a zoom step adds. Athanor's bound: athanor-sulphur
/// takes any `i32` and replaces 0, which never changes the level, with 50 (`load_zoom`), and a
/// step of more than 400 % would jump from the lowest level to the highest in two.
pub const INCREMENT: RangeInclusive<u32> = 1..=400;
/// Every field of cosmic-comp's `ZoomConfig`, which has no serde default, with its defaults as
/// athanor-sulphur's `Zoom::default` has them (`start_on_login` false, as AX10 keeps it).
const FRESH: &str = "(\n    start_on_login: false,\n    show_overlay: true,\n    increment: 50,\n    view_moves: Continuously,\n    enable_mouse_zoom_shortcuts: true,\n)";

/// How the magnified view follows the pointer: cosmic-comp's `ZoomMovement`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Movement {
    /// The view moves once the pointer reaches its edge.
    OnEdge,
    /// The pointer stays at the centre of the output while the view can move.
    Centered,
    /// The point under the pointer stays where it is on the output.
    Continuously,
}

impl Movement {
    const ALL: [(Self, &'static str); 3] = [
        (Self::OnEdge, "OnEdge"),
        (Self::Centered, "Centered"),
        (Self::Continuously, "Continuously"),
    ];

    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find_map(|(movement, name)| (*movement == self).then_some(*name))
            .unwrap_or("Continuously")
    }
}

/// What the Accessibility page sets of the magnifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Magnifier {
    /// The percentage a zoom step adds.
    pub increment: u32,
    /// How the view follows the pointer.
    pub movement: Movement,
    /// Whether the magnifier's overlay is shown (AX10).
    pub show_overlay: bool,
}

impl Default for Magnifier {
    fn default() -> Self {
        Self {
            increment: 50,
            movement: Movement::Continuously,
            show_overlay: true,
        }
    }
}

/// A record that is there and cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("accessibility_zoom cannot be read: {0}")]
    /// The record cannot be read.
    Unreadable(#[from] io::Error),
    #[error("accessibility_zoom is not a record of ZoomConfig")]
    /// The record is not a `ZoomConfig`.
    Malformed,
}

/// Why `write` wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("an increment of {0} is not from {min} to {max}", min = INCREMENT.start(), max = INCREMENT.end())]
    /// An increment outside `INCREMENT`.
    Increment(u32),
    #[error("accessibility_zoom cannot be written: {0}")]
    /// The record cannot be read or written.
    Io(#[from] io::Error),
}

/// Where the record is read and written.
struct Store {
    dirs: Vec<PathBuf>,
    changing: Option<PathBuf>,
}

impl Store {
    fn session() -> Self {
        let user = cosmic_config::user_dir();
        Self {
            changing: user
                .as_deref()
                .map(|dir| cosmic_config::component(dir, COMPONENT).join(KEY)),
            dirs: user
                .into_iter()
                .chain(cosmic_config::system_dirs())
                .collect(),
        }
    }

    fn read(&self) -> Result<Magnifier, ReadError> {
        let Some(text) = cosmic_config::key(&self.dirs, COMPONENT, KEY)? else {
            return Ok(Magnifier::default());
        };
        let record = cosmic_config::record(&text).map_err(|_| ReadError::Malformed)?;
        let field = |name| record.value(&text, name);
        let default = Magnifier::default();
        let increment = match field("increment") {
            None => default.increment,
            Some(raw) => raw.parse().map_err(|_| ReadError::Malformed)?,
        };
        let movement = match field("view_moves") {
            None => default.movement,
            Some(raw) => Movement::ALL
                .iter()
                .find_map(|(movement, name)| (*name == raw).then_some(*movement))
                .ok_or(ReadError::Malformed)?,
        };
        let show_overlay = match field("show_overlay") {
            None => default.show_overlay,
            Some("true") => true,
            Some("false") => false,
            Some(_) => return Err(ReadError::Malformed),
        };
        Ok(Magnifier {
            increment,
            movement,
            show_overlay,
        })
    }

    fn write(&self, magnifier: &Magnifier) -> Result<(), WriteError> {
        // An increment that is already stored, which `read` took as it was, is kept.
        let stored = self.read().ok().map(|current| current.increment);
        if stored != Some(magnifier.increment) && !INCREMENT.contains(&magnifier.increment) {
            return Err(WriteError::Increment(magnifier.increment));
        }
        let values = [
            ("increment", magnifier.increment.to_string()),
            ("view_moves", magnifier.movement.name().to_owned()),
            ("show_overlay", magnifier.show_overlay.to_string()),
        ];
        Ok(cosmic_config::update_record(
            &self.dirs,
            self.changing.as_deref(),
            COMPONENT,
            KEY,
            FRESH,
            &values,
        )?)
    }
}

/// The user's magnifier behaviour: the user's record, else the system's, else cosmic-comp's
/// defaults; a field the record lacks is the default's.
pub fn read() -> Result<Magnifier, ReadError> {
    Store::session().read()
}

/// Writes the increment, how the view follows and the overlay into the user's
/// `accessibility_zoom`, which the compositor follows live. An increment outside `INCREMENT`
/// is refused and nothing is written. `start_on_login`, the mouse shortcuts and any field this
/// module does not know keep their bytes; without a user copy the record starts from the
/// system's, else from cosmic-comp's defaults.
pub fn write(magnifier: &Magnifier) -> Result<(), WriteError> {
    Store::session().write(magnifier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn store(name: &str, record: Option<&str>) -> Store {
        let dir = std::env::temp_dir().join(format!("athanor-zoom-{name}-{}", std::process::id()));
        let user = dir.join("user");
        let changing = cosmic_config::component(&user, COMPONENT).join(KEY);
        if let Some(record) = record {
            fs::create_dir_all(changing.parent().expect("parent")).expect("directory");
            fs::write(&changing, record).expect("record");
        }
        Store {
            dirs: vec![user, dir.join("system")],
            changing: Some(changing),
        }
    }

    fn path(store: &Store) -> &std::path::Path {
        store.changing.as_deref().expect("a user store")
    }

    fn stored(store: &Store) -> String {
        fs::read_to_string(path(store)).expect("the copy")
    }

    #[test]
    fn a_write_keeps_the_fields_it_does_not_own() {
        let store = store(
            "keeps",
            Some("(\n    start_on_login: true,\n    show_overlay: true,\n    increment: 50,\n    view_moves: Continuously,\n    future: Some((1, \"a,)\")),\n    enable_mouse_zoom_shortcuts: false,\n)"),
        );
        let wanted = Magnifier {
            increment: 25,
            movement: Movement::OnEdge,
            show_overlay: false,
        };
        store.write(&wanted).expect("write");
        assert_eq!(
            stored(&store),
            "(\n    start_on_login: true,\n    show_overlay: false,\n    increment: 25,\n    view_moves: OnEdge,\n    future: Some((1, \"a,)\")),\n    enable_mouse_zoom_shortcuts: false,\n)"
        );
        assert_eq!(store.read().expect("read back"), wanted);
    }

    #[test]
    fn a_missing_record_is_written_whole_and_a_missing_field_added() {
        let none = store("none", None);
        assert_eq!(none.read().expect("defaults"), Magnifier::default());
        let wanted = Magnifier {
            movement: Movement::Centered,
            ..Magnifier::default()
        };
        none.write(&wanted).expect("write");
        assert_eq!(stored(&none), FRESH.replace("Continuously", "Centered"));
        let short = store("short", Some("(start_on_login: false, increment: 10)"));
        short.write(&wanted).expect("write");
        assert_eq!(
            stored(&short),
            "(start_on_login: false, increment: 50, view_moves: Centered, show_overlay: true, enable_mouse_zoom_shortcuts: true)"
        );
        assert_eq!(short.read().expect("read back"), wanted);
    }

    /// athanor-sulphur's `parse_zoom` of `screen_filter.rs` refuses a record without
    /// `start_on_login`, `show_overlay`, `increment`, `view_moves` or
    /// `enable_mouse_zoom_shortcuts`, and one that names a field twice.
    #[test]
    fn a_written_record_has_every_field_sulphur_requires() {
        let store = store("required", Some("()"));
        store.write(&Magnifier::default()).expect("write");
        let text = stored(&store);
        let written = cosmic_config::record(&text).expect("a record");
        for field in [
            "start_on_login",
            "show_overlay",
            "increment",
            "view_moves",
            "enable_mouse_zoom_shortcuts",
        ] {
            assert!(written.value(&text, field).is_some(), "{field}");
        }
        let twice = "(increment: 5, increment: 6)";
        fs::write(path(&store), twice).expect("record");
        assert!(matches!(
            store.write(&Magnifier::default()),
            Err(WriteError::Io(_))
        ));
        assert_eq!(stored(&store), twice);
    }

    /// An increment that is stored and unchanged passes; one that is set is checked.
    #[test]
    fn a_write_checks_only_the_increment_it_changes() {
        let store = store("kept", Some("(increment: 0, view_moves: OnEdge)"));
        let kept = Magnifier {
            increment: 0,
            movement: Movement::Centered,
            show_overlay: true,
        };
        store.write(&kept).expect("the increment is unchanged");
        assert_eq!(store.read().expect("read back"), kept);
        let set = Magnifier {
            increment: 401,
            ..kept
        };
        assert!(matches!(store.write(&set), Err(WriteError::Increment(401))));
    }

    #[test]
    fn what_is_out_of_range_or_malformed_is_refused() {
        let record = "(start_on_login: false, increment: 50)";
        let store = store("refused", Some(record));
        for increment in [0, 401, u32::MAX] {
            let wanted = Magnifier {
                increment,
                ..Magnifier::default()
            };
            assert!(
                matches!(store.write(&wanted), Err(WriteError::Increment(_))),
                "{increment}"
            );
        }
        assert_eq!(stored(&store), record);
        for text in [
            "increment: 50",
            "(increment: -1)",
            "(view_moves: Sideways)",
            "(show_overlay: 1)",
        ] {
            fs::write(path(&store), text).expect("record");
            assert!(matches!(store.read(), Err(ReadError::Malformed)), "{text}");
        }
        // A copy that is not a record is not written over.
        fs::write(path(&store), "increment: 50").expect("record");
        assert!(matches!(
            store.write(&Magnifier::default()),
            Err(WriteError::Io(_))
        ));
        assert_eq!(stored(&store), "increment: 50");
    }
}
