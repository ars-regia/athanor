//! What makes do not disturb evaluated again (doc_notification_center.md NC6): its next due
//! time and a set wall clock, both from one `CLOCK_REALTIME` timerfd armed at an absolute time
//! with `TFD_TIMER_CANCEL_ON_SET`; resume from suspend, logind's `PrepareForSleep`; and a new
//! time zone, a change of timedated's properties. Each event is only a call to evaluate again
//! at the time read then, so a signal that lies changes nothing but the moment of a re-reading.

use std::io;
use std::sync::Arc;

use futures_util::StreamExt;
use jiff::Timestamp;
use nix::errno::Errno;
use nix::sys::time::TimeSpec;
use nix::sys::timerfd::{ClockId, Expiration, TimerFd, TimerFlags, TimerSetTimeFlags};
use tokio::io::unix::AsyncFd;
use tokio::sync::Notify;
use zbus::proxy::CacheProperties;
use zbus::Connection;

use crate::fd::{self, Owned};

/// Why the alarm woke.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// The time it was armed at came.
    Due,
    /// The wall clock was set (`ECANCELED`).
    ClockSet,
}

/// A `CLOCK_REALTIME` timerfd, armed at an absolute time and cancelled when the clock is set.
pub struct Alarm(AsyncFd<Owned<TimerFd>>);

impl Alarm {
    /// An alarm not yet armed.
    ///
    /// # Errors
    ///
    /// When the timerfd cannot be created or registered with the runtime.
    pub fn new() -> io::Result<Alarm> {
        let timer = TimerFd::new(
            ClockId::CLOCK_REALTIME,
            TimerFlags::TFD_NONBLOCK | TimerFlags::TFD_CLOEXEC,
        )?;
        Ok(Alarm(fd::register(timer)?))
    }

    /// Arms the alarm at `at`, replacing any earlier time; a time already past is due at once.
    ///
    /// # Errors
    ///
    /// When `timerfd_settime` fails.
    pub fn arm(&self, at: Timestamp) -> io::Result<()> {
        // A time of zero disarms a timerfd: the epoch and anything before it are due 1 ns after.
        let spec = match (at.as_second(), at.subsec_nanosecond()) {
            (seconds, nanos) if seconds > 0 || (seconds == 0 && nanos > 0) => {
                TimeSpec::new(seconds, nanos.into())
            }
            _ => TimeSpec::new(0, 1),
        };
        self.0.get_ref().get().set(
            Expiration::OneShot(spec),
            TimerSetTimeFlags::TFD_TIMER_ABSTIME | TimerSetTimeFlags::TFD_TIMER_CANCEL_ON_SET,
        )?;
        Ok(())
    }

    /// Waits until the alarm is due or the wall clock is set.
    ///
    /// # Errors
    ///
    /// When the timerfd cannot be read.
    pub async fn wait(&self) -> io::Result<Wake> {
        loop {
            let mut ready = self.0.readable().await?;
            match woke(nix::unistd::read(self.0.get_ref().get(), &mut [0u8; 8])) {
                Some(wake) => return wake,
                None => ready.clear_ready(),
            }
        }
    }
}

/// What one read of the timerfd means: an expiry count is due, `ECANCELED` a set clock, and
/// `EAGAIN` or `EINTR` nothing yet.
#[must_use]
pub fn woke(read: nix::Result<usize>) -> Option<io::Result<Wake>> {
    match read {
        Ok(_) => Some(Ok(Wake::Due)),
        Err(Errno::ECANCELED) => Some(Ok(Wake::ClockSet)),
        Err(Errno::EAGAIN | Errno::EINTR) => None,
        Err(err) => Some(Err(err.into())),
    }
}

/// Subscribes on `system`, a connection to the system bus, to logind's `PrepareForSleep` and to
/// timedated's `PropertiesChanged`, then notifies `wake` at each: after a time-zone change the
/// cached system time zone is dropped first, so the evaluation reads the new one. The task ends,
/// with one journal line, when both streams do, as when the bus drops the connection.
///
/// # Errors
///
/// When a subscription cannot be made.
pub async fn watch_system(
    system: &Connection,
    wake: Arc<Notify>,
) -> zbus::Result<tokio::task::JoinHandle<()>> {
    let mut sleeps = zbus::proxy::Builder::<zbus::Proxy<'static>>::new(system)
        .destination("org.freedesktop.login1")
        .path("/org/freedesktop/login1")
        .interface("org.freedesktop.login1.Manager")
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .receive_signal("PrepareForSleep")
        .await?;
    let mut zones = zbus::fdo::PropertiesProxy::builder(system)
        .destination("org.freedesktop.timedate1")
        .path("/org/freedesktop/timedate1")
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .receive_properties_changed()
        .await?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                Some(_) = sleeps.next() => wake.notify_one(),
                Some(_) = zones.next() => {
                    jiff::tz::reset_system_time_zone_cache();
                    wake.notify_one();
                }
                else => {
                    tracing::warn!("the subscriptions to logind and timedated ended");
                    return;
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_clock_is_a_wake_of_its_own_and_a_spurious_one_is_none() {
        assert!(matches!(woke(Ok(8)), Some(Ok(Wake::Due))));
        assert!(matches!(
            woke(Err(Errno::ECANCELED)),
            Some(Ok(Wake::ClockSet))
        ));
        assert!(woke(Err(Errno::EAGAIN)).is_none());
        assert!(woke(Err(Errno::EINTR)).is_none());
        assert!(matches!(woke(Err(Errno::EBADF)), Some(Err(_))));
    }

    #[tokio::test]
    async fn an_alarm_in_the_past_is_due_at_once() {
        let alarm = Alarm::new().expect("timerfd");
        alarm.arm(Timestamp::UNIX_EPOCH).expect("arm");
        let woke = tokio::time::timeout(std::time::Duration::from_secs(5), alarm.wait())
            .await
            .expect("due at once")
            .expect("read");
        assert_eq!(woke, Wake::Due);
        let soon = Timestamp::now()
            .checked_add(jiff::SignedDuration::from_millis(50))
            .expect("soon");
        alarm.arm(soon).expect("arm");
        let woke = tokio::time::timeout(std::time::Duration::from_secs(5), alarm.wait())
            .await
            .expect("due within 50 ms")
            .expect("read");
        assert_eq!(woke, Wake::Due);
    }
}
