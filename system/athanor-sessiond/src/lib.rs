//! The logic of `athanor-sessiond` (`doc_session_daemons.md` SD1, SD14, SD16, SD19, SD24):
//! which battery notice UPower's warning level asks for and its text, the reset of COSMIC's
//! appearance values, and the session's Bluetooth agent behind `os.athanor.Agents1`; `bus`
//! drives the notices on the bus and `confine` computes the daemon's Landlock. The headless
//! daemon has no GTK and no Wayland connection.

pub mod agents;
pub mod appearance;
pub mod battery;
pub mod bus;
pub mod confine;
