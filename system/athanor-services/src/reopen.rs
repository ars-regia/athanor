//! When a connection to a bus that closed is opened again. zbus never does it by itself, and
//! everything made on a closed connection stays dead: the proxies, the streams, the mirrors.

#[cfg(feature = "logind")]
use std::future::Future;
use std::time::Duration;

use tokio::time::Instant;

#[cfg(feature = "logind")]
use crate::mirror::TIMEOUT;

/// The wait before each new attempt: it doubles from `first` to `max`, and starts over only after
/// a connection that stayed up for `max`, so a bus that accepts and closes at once is asked no
/// more often than one that is away.
pub(crate) struct Reopening {
    first: Duration,
    max: Duration,
    next: Duration,
    opened: Option<Instant>,
}

impl Reopening {
    pub(crate) fn new(first: Duration, max: Duration) -> Reopening {
        Reopening {
            first,
            max,
            next: first,
            opened: None,
        }
    }

    /// For a connection the process's models share.
    pub(crate) fn shared() -> Reopening {
        Reopening::new(Duration::from_secs(1), Duration::from_secs(60))
    }

    /// The connection is up from now on.
    pub(crate) fn opened(&mut self) {
        self.opened = Some(Instant::now());
    }

    pub(crate) async fn wait(&mut self) {
        let up = self.opened.take().map(|opened| opened.elapsed());
        if up.is_some_and(|up| up >= self.max) {
            self.next = self.first;
        }
        let wait = self.next;
        self.next = wait.saturating_mul(2).min(self.max);
        tokio::time::sleep(wait).await;
    }
}

/// Ends once `open` succeeds: tried at once, then after a wait that doubles from a tenth of a
/// second to five. One that does not answer within [`TIMEOUT`] is given up.
#[cfg(feature = "logind")]
pub(crate) async fn returned<T, F: Future<Output = zbus::Result<T>>>(mut open: impl FnMut() -> F) {
    let mut reopening = Reopening::new(Duration::from_millis(100), Duration::from_secs(5));
    loop {
        match tokio::time::timeout(TIMEOUT, open()).await {
            Ok(Ok(_)) => return,
            Ok(Err(error)) => tracing::debug!(%error, "the bus is away"),
            Err(_) => tracing::debug!("the bus does not answer"),
        }
        reopening.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn waited(reopening: &mut Reopening) -> u64 {
        let start = Instant::now();
        reopening.wait().await;
        start.elapsed().as_secs()
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_doubles_and_starts_over_only_after_a_connection_that_lasted() {
        let mut reopening = Reopening::shared();
        for expected in [1, 2, 4, 8, 16, 32, 60, 60] {
            assert_eq!(waited(&mut reopening).await, expected);
        }
        reopening.opened();
        tokio::time::sleep(Duration::from_secs(59)).await;
        assert_eq!(waited(&mut reopening).await, 60, "it closed too soon");
        reopening.opened();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(waited(&mut reopening).await, 1);
        assert_eq!(
            waited(&mut reopening).await,
            2,
            "one connection counts once"
        );
    }

    #[cfg(feature = "logind")]
    #[tokio::test(start_paused = true)]
    async fn the_bus_is_tried_at_once_then_at_growing_waits_and_a_silent_one_is_given_up() {
        let start = Instant::now();
        let mut tried = Vec::new();
        returned(|| {
            tried.push(start.elapsed().as_millis());
            let attempt = tried.len();
            async move {
                match attempt {
                    10 => Ok(()),
                    // Accepts, and never answers.
                    8 => std::future::pending().await,
                    _ => Err(zbus::Error::Failure("no bus".into())),
                }
            }
        })
        .await;
        // The waits are 0.1, 0.2, 0.4, 0.8, 1.6, 3.2, 5, 5 and 5 s; the silent attempt takes 5 s.
        assert_eq!(
            tried,
            [0, 100, 300, 700, 1500, 3100, 6300, 11300, 21300, 26300]
        );
    }
}
