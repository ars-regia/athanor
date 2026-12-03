//! The detail pages of the shell's system services (doc_control_center.md, CC3): network,
//! Bluetooth, audio with the media controls, and battery, drawn with athanor-sal in [`sal`].
//! The bar shows each in a popover; the control center and Settings show the same pages. A
//! page draws the state of a model of athanor-services and sends the person's actions back to
//! it. Everything here runs on the thread of GLib's main context, which turns in the toolkit's
//! loop.

pub mod bridge;
pub mod i18n;
mod labels;
mod media;
#[cfg(feature = "sal")]
pub mod sal;

pub use athanor_services::Services;
