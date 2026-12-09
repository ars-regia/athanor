//! The logic of athanor-dock, with no GTK type (doc_bar.md, BR7): which outputs get a
//! dock, on which edge, when an auto-hiding dock shows and when an intellihiding one hides;
//! the start every dock makes and its translations. The binaries draw it.

/// The dock's name on the session bus, which one dock per session owns (the GTK dock through
/// its `GApplication`, the toolkit dock through `toolkit/unique.rs`).
pub const APP_ID: &str = "os.athanor.Dock";

pub mod autohide;
pub mod i18n;
pub mod intellihide;
pub mod placement;
pub mod start;
