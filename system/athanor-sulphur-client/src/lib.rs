//! The shell's client of the compositor (doc_shell.md, package 2a): windows, workspaces,
//! outputs, the actions on them, and the launch of applications behind a security
//! context (doc_bar.md, BR2). Wayland and COSMIC types stay inside this crate, but for
//! [`dock_overlap`]; the shell sees only the types of [`model`].

mod a11y;
pub mod accessibility;
mod actions;
pub mod background;
#[cfg(feature = "capture")]
mod capture;
mod connection;
mod cosmic_config;
pub mod favorites;
pub mod idle;
pub mod import;
pub mod input;
#[cfg(feature = "calloop")]
pub mod glib_loop;
pub mod keyboard;
mod keyboard_group;
mod keymap;
mod launch;
pub mod model;
pub mod night_light;
pub mod outputs;
mod protocols;
pub mod shortcuts;
pub mod store;
pub mod theme;
mod touchpad;
mod unit;
mod windows;
pub mod window_management;
mod workspace_controls;
mod workspace_tiling;
mod workspaces;

/// GLib's default main context has one owner at a time, and the tests of a binary run on
/// threads of their own: a test that acquires the context holds this lock while it does.
#[cfg(test)]
pub(crate) static MAIN_CONTEXT: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub use actions::WindowActions;
#[cfg(feature = "capture")]
pub use capture::{OutputPicture, Picture, PixelFormat};
pub use connection::{Client, Error};
#[cfg(feature = "capture")]
pub use workspace_controls::WorkspacePicture;
pub use workspace_controls::WorkspaceControls;
pub use cosmic_config::{toggle_touchpad_override, touchpad_override_dir};
pub use launch::{LaunchError, Opener};
/// `athanor_dock_overlap_v1` (doc_own_stack.md decision 35), the one protocol whose types leave
/// the crate: the dock binds it on its toolkit's connection, which owns the dock's layer surface.
pub use protocols::dock_overlap::client as dock_overlap;
pub use shortcuts::SETTINGS_PAGE_PREFIX;
pub use model::{
    Accessibility, Event, KeyboardAid, KeyboardAids, Modifier, Rect, ScreenFilter, Tiling, Window,
    WindowId, WindowState, Workspace, WorkspaceCapabilities, WorkspaceId, MAX_AID_DELAY,
};
