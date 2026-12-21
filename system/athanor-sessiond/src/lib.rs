//! The logic of `athanor-sessiond` (`doc_session_daemons.md` SD1, SD14, SD15, SD16, SD19,
//! SD24): which battery notice UPower's warning level asks for and its text, the reset of
//! COSMIC's appearance values, the session's Bluetooth agent behind `os.athanor.Agents1`, the
//! combo jack's question and mono audio; `bus` drives the notices on the bus and `confine`
//! computes the daemon's Landlock. The headless
//! daemon has no GTK and no Wayland connection.

pub mod agents;
pub mod appearance;
pub mod battery;
pub mod bus;
pub mod confine;
pub mod headset;
pub mod mono;
