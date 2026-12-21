//! `os.athanor.ControlCenter1`, which athanor-control-center serves (doc_control_center.md,
//! CC9): `Show`, `Toggle` and the property `Open`. The bar, athanor-sessiond and athanor-sulphur
//! call it by these names.

/// The well-known name the control center owns on the user bus.
pub const NAME: &str = "os.athanor.ControlCenter1";
/// The object that serves the interface.
pub const PATH: &str = "/os/athanor/ControlCenter1";
/// The interface, named as the bus name.
pub const INTERFACE: &str = NAME;
