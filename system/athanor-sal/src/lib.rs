//! Athanor's own widget toolkit (ADR-0121, doc_own_stack.md OS7 to OS9): a Wayland driver on
//! smithay-client-toolkit, widgets laid out in logical pixels and mirrored in right-to-left, text
//! on Parley, drawing on vello_cpu (or vello_gpu, with the `gpu` feature) and accessibility on AccessKit.

#![warn(missing_docs)]

// The chooser's tree is shared by the example and the tests, which name the crate.
extern crate self as athanor_sal;

pub(crate) mod a11y;
mod accelerator;
mod align;
pub mod driver;
pub(crate) mod focus;
#[cfg(feature = "gpu")]
pub(crate) mod gpu;
mod drop_down;
mod icon;
mod icon_toggle;
mod motion;
mod password;
mod popup;
mod range;
pub(crate) mod render;
mod shortcut;
pub(crate) mod text;
mod theme;
mod tile;
mod widget;
mod wrap;

pub use accelerator::{Accelerator, AcceleratorId, AcceleratorKey, AcceleratorScope};
pub use align::Align;
pub use driver::{
    run_with, run_with_both, Application, KeyModifiers, LayerOptions, ModifierState, Shell, Side, SurfaceId,
};
pub use drop_down::DropDown;
pub use icon::{IconTheme, Image, Symbolic, FALLBACK_ICON, MAX_IMAGE_SIDE};
pub use icon_toggle::IconToggle;
pub use motion::{Curve, Motion, Pose};
pub use render::Error;
/// Lays a `Ui` out and draws it off screen; the test that searches what drawing a password
/// field leaves in memory calls it from outside the crate.
#[doc(hidden)]
pub use render::{render, render_configured};
pub use shortcut::{Shortcut, ShortcutCapture};
pub use text::TextStyle;
#[doc(hidden)]
pub use text::glyph_runs;
pub use theme::{Backdrop, CheckColours, OutputColours, Rgba, SwitchColours, Theme, TitleBarStyle};
pub use tile::Tile;
pub use wrap::Wrap;
pub use widget::{
    Arrangement, ArrangementText, Calendar, CalendarText, Cell, Date, Event, FieldAidNames, Key, Kind, Level, Mark, OutputRect, PointerButton, Priority,
    is_invisible_format, Rect, RootRole, Slider, Time, TimeEntry, TimeField, TimeText, Ui, Widget,
    WidgetId, WindowButton,
};

#[cfg(test)]
#[path = "../examples/chooser/tree.rs"]
mod chooser;
