//! A descriptor the runtime waits on: tokio's `AsyncFd` takes a type that names its descriptor by
//! `AsRawFd`, and creating one is `unsafe` since tokio 1.54, as tokio cannot tell that the
//! descriptor stays open and the same while it is registered. Only the daemon's own inotify
//! instance and timerfd are registered, and only within this crate.

use std::io;
use std::os::fd::{AsFd, AsRawFd, RawFd};

use nix::sys::inotify::Inotify;
use nix::sys::timerfd::TimerFd;
use tokio::io::unix::AsyncFd;

/// A type whose one descriptor is opened when it is made, never changed, and closed only when it
/// is dropped: none has a `&self` method that closes or replaces it.
pub(crate) trait Pollable: AsFd {}

impl Pollable for Inotify {}
impl Pollable for TimerFd {}

/// A descriptor owned by `T`, reachable by shared reference only.
pub(crate) struct Owned<T>(T);

impl<T> Owned<T> {
    /// The owner of the descriptor.
    pub(crate) fn get(&self) -> &T {
        &self.0
    }
}

impl<T: Pollable> AsRawFd for Owned<T> {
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
pub(crate) fn register<T: Pollable>(owner: T) -> io::Result<AsyncFd<Owned<T>>> {
    // SAFETY: the `AsyncFd` owns `owner`, an `Inotify` or a `TimerFd`, which opens its one
    // descriptor when made and closes it only when dropped, with no `&self` method that closes
    // or replaces it. `Owned` gives it out by shared reference alone, and no code in this crate
    // calls `get_mut` or `into_inner` on the `AsyncFd`s it registers, so the descriptor stays
    // open and the same for as long as it is registered.
    let registered = unsafe { AsyncFd::register(Owned(owner)) };
    Ok(registered?)
}
