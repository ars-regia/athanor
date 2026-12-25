//! When a read that a service refused, or did not answer, is asked again. A service owns its name
//! before it is ready to answer, so a first read can fail while the service is well. The error does
//! not tell the two apart, since an object not exported yet is an unknown object: a mirror asks
//! again whatever the error was, and the number of attempts bounds what a real refusal costs.

#[cfg(any(feature = "battery", feature = "network"))]
use std::future::Future;
use std::time::Duration;

/// The waits before each new attempt. A read that still fails after the last one is given up: the
/// service refuses it for good, and a restart of the service asks again.
const DELAYS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];

/// How long to wait after `failures` failed attempts, counted before this one; `None` to give up.
pub(crate) fn delay(failures: usize) -> Option<Duration> {
    DELAYS.get(failures).copied()
}

#[cfg(any(feature = "battery", feature = "network"))]
/// What `attempt` answers, asked again after each failure (`None`) until it is given up.
pub(crate) async fn retried<T, F>(mut attempt: impl FnMut() -> F) -> Option<T>
where
    F: Future<Output = Option<T>>,
{
    let mut delays = DELAYS.into_iter();
    loop {
        if let Some(answer) = attempt().await {
            return Some(answer);
        }
        tokio::time::sleep(delays.next()?).await;
    }
}

#[cfg(test)]
#[cfg(any(feature = "battery", feature = "network"))]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_failed_read_is_asked_again_until_it_answers_or_is_given_up() {
        let mut asked = 0;
        let answer = retried(|| {
            asked += 1;
            let answer = (asked == 3).then_some(asked);
            async move { answer }
        });
        assert_eq!(answer.await, Some(3));

        let mut asked = 0;
        let refused = retried(|| {
            asked += 1;
            async { None::<()> }
        });
        assert_eq!(refused.await, None);
        assert_eq!(asked, DELAYS.len() + 1);
    }
}
