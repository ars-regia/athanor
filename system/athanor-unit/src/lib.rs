//! What a user unit of the shell does at start (doc_shell.md SH8, doc_bar.md BR1): find
//! its directories, count its failures and give up after five in ten minutes, log at journal priorities, tell
//! systemd it is ready, log a panic with its backtrace, confine itself with Landlock, check who is at the other end of a
//! socket, make other processes' text safe to show, read the application id in a unit's name,
//! and, with the `bus-caller` feature, tell which unit a D-Bus caller runs in, with the `logind` feature, find this process's session,
//! and, with the `watchdog` feature, ping the manager's watchdog after a roundtrip on the bus.

pub mod app_id;
pub mod atomic;
#[cfg(feature = "bus-caller")]
pub mod bus_caller;
pub mod crash_loop;
pub mod dirs;
pub mod journal;
#[cfg(feature = "logind")]
pub mod logind;
pub mod notify;
pub mod panic;
pub mod peer;
pub mod sandbox;
pub mod text;
#[cfg(feature = "watchdog")]
pub mod watchdog;
