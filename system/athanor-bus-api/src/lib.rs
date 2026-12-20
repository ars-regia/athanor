//! The shared polkit client of the Athanor daemons, and the names of the shell's own D-Bus
//! interfaces.
//!
//! [`polkit`] holds the subject types, the authority proxy and the caller-authorization
//! helpers used by every daemon that gates a D-Bus method behind an action id.
//!
//! [`control_center1`], [`notifications1`] and [`osd1`] hold the bus name, object path and
//! interface of an own interface, each module named as its interface, so that its server and
//! every caller name it from one place (#2079); the Semgrep rule `own-bus-name-outside-bus-api`
//! flags a copy elsewhere.
//!
//! This is a library crate: it has no `main.rs` and produces no binary or daemon. It is
//! consumed as a path dependency by the daemons that need it.

pub mod control_center1;
pub mod notifications1;
pub mod osd1;
pub mod polkit;
