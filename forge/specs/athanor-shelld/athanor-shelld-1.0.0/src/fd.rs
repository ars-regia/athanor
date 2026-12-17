//! A descriptor the runtime waits on: tokio's `AsyncFd` takes a type that names its descriptor by
//! `AsRawFd`, and creating one is `unsafe` since tokio 1.54, as tokio cannot tell that the
//! descriptor stays open while it is registered.

use std::io;
use std::os::fd::{AsFd, AsRawFd, RawFd};

use tokio::io::unix::AsyncFd;

/// A descriptor owned by `T`, such as an inotify instance or a timerfd. The owner is reachable
/// by shared reference only, so no safe code can replace or close it while it is registered.
pub struct Owned<T>(T);

impl<T> Owned<T> {
    /// The owner of the descriptor.
    pub fn get(&self) -> &T {
        &self.0
    }
}

impl<T: AsFd> AsRawFd for Owned<T> {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_fd().as_raw_fd()
    }
}

/// `owner`'s descriptor, registered with the runtime's reactor for reading.
///
/// # Errors
///
/// When the reactor refuses the descriptor.
#[allow(unsafe_code)]
pub fn register<T: AsFd>(owner: T) -> io::Result<AsyncFd<Owned<T>>> {
    // SAFETY: the `AsyncFd` owns `owner`, which owns its descriptor and closes it only when
    // dropped, and `Owned` hands it out by shared reference alone, so even through
    // `AsyncFd::get_mut` it cannot be replaced: the descriptor stays open and the same for the
    // `AsyncFd`'s lifetime.
    let registered = unsafe { AsyncFd::register(Owned(owner)) };
    Ok(registered?)
}
