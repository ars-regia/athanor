//! `os.athanor.Osd1`, which athanor-osd serves (doc_osd.md, OD3, OD4, OD18). The bar and
//! athanor-sulphur call it by these names.

/// The well-known name the on-screen display owns on the user bus.
pub const NAME: &str = "os.athanor.Osd1";
/// The object that serves the interface.
pub const PATH: &str = "/os/athanor/Osd1";
/// The interface, named as the bus name.
pub const INTERFACE: &str = NAME;
