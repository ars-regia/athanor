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
mod drop_down;
pub(crate) mod focus;
#[cfg(feature = "gpu")]
pub(crate) mod gpu;
mod icon;
mod icon_toggle;
mod motion;
mod password;
mod popup;
mod probe;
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
    run_with, run_with_both, Application, KeyModifiers, LayerOptions, ModifierState, Shell, Side,
    SurfaceId,
};
pub use drop_down::DropDown;
pub use icon::{IconTheme, Image, Symbolic, FALLBACK_ICON, MAX_IMAGE_SIDE};
pub use icon_toggle::IconToggle;
pub use motion::{Curve, Motion, Pose};
pub use probe::LayerProbe;
pub use render::Error;
/// Lays a `Ui` out and draws it off screen; the test that searches what drawing a password
/// field leaves in memory calls it from outside the crate.
#[doc(hidden)]
pub use render::{render, render_configured};
pub use shortcut::{Shortcut, ShortcutCapture};
#[doc(hidden)]
pub use text::glyph_runs;
pub use text::TextStyle;
pub use theme::{Backdrop, CheckColours, OutputColours, Rgba, SwitchColours, Theme, TitleBarStyle};
pub use tile::Tile;
pub use widget::{
    is_invisible_format, Arrangement, ArrangementText, Calendar, CalendarText, Cell, ControlNames,
    Date, Event, FieldAidNames, Key, Kind, Level, Mark, OutputRect, PointerButton, Priority, Rect,
    RootRole, Slider, Time, TimeEntry, TimeField, TimeText, Ui, Widget, WidgetId, WindowButton,
};
pub use wrap::Wrap;

#[cfg(test)]
#[path = "../examples/chooser/tree.rs"]
mod chooser;
