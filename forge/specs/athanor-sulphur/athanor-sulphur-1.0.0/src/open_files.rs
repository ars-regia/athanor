//! The limit on open files (RLIMIT_NOFILE). Every buffer pool of every client is a file here, and
//! past the limit the compositor could accept no connection, so it takes the hard limit for
//! itself. The programs it starts get the limit it was given back.

use smithay::reexports::rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::OnceLock;

/// The limit the process was given, once raised.
static GIVEN: OnceLock<Rlimit> = OnceLock::new();

/// Raises the soft limit to the hard one. The 1024 that login and user managers give is for
/// programs that use `select`, which this one does not.
pub fn raise() {
    let limit = *GIVEN.get_or_init(|| getrlimit(Resource::Nofile));
    let raised = Rlimit {
        current: limit.maximum,
        maximum: limit.maximum,
    };
    match setrlimit(Resource::Nofile, raised) {
        Ok(()) => tracing::info!(from = ?limit.current, to = ?limit.maximum, "open files"),
        Err(error) => tracing::warn!(%error, ?limit, "the limit on open files stays"),
    }
}

/// `command` starts its program with the limit this process was given: one that uses `select`
/// breaks past 1024 files.
#[allow(unsafe_code)]
pub fn give_back(command: &mut Command) {
    let Some(limit) = GIVEN.get().copied() else {
        return;
    };
    // SAFETY: the closure runs in the child between fork and exec and makes one system call,
    // setrlimit; it allocates nothing and takes no lock.
    unsafe {
        command.pre_exec(move || Ok(setrlimit(Resource::Nofile, limit)?));
    }
}
