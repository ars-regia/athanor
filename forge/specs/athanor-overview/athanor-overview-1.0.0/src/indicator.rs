//! The timer of the card that shows a workspace change on one output (doc_overview.md OV12):
//! it stays one second, a change within that second restarts it, and it never appears while
//! the overview is shown or for a change the overview made. The clock is the caller's, a
//! monotonic time since any origin, so the rule is tested without waiting.

use std::time::Duration;

/// How long the card stays after the last change.
pub const SHOWN_FOR: Duration = Duration::from_secs(1);

/// One output's indicator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Indicator {
    until: Option<Duration>,
}

impl Indicator {
    /// The output's active workspace changed at `now`. `true` when the card is to show, or to
    /// stay with its timer restarted.
    pub fn changed(&mut self, now: Duration, overview_shown: bool, by_overview: bool) -> bool {
        if overview_shown || by_overview {
            return false;
        }
        self.until = Some(now.saturating_add(SHOWN_FOR));
        true
    }

    /// Whether the card is shown at `now`.
    pub fn shown(&self, now: Duration) -> bool {
        self.until.is_some_and(|until| now < until)
    }

    /// When the card leaves, while it is shown.
    pub fn deadline(&self) -> Option<Duration> {
        self.until
    }

    /// The overview shows: the card leaves at once.
    pub fn hide(&mut self) {
        self.until = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn it_stays_one_second() {
        let mut indicator = Indicator::default();
        assert!(!indicator.shown(MS(0)));
        assert!(indicator.changed(MS(5000), false, false));
        assert!(indicator.shown(MS(5000)));
        assert!(indicator.shown(MS(5999)));
        assert!(!indicator.shown(MS(6000)));
        assert_eq!(indicator.deadline(), Some(MS(6000)));
    }

    #[test]
    fn a_repeated_change_restarts_the_timer() {
        let mut indicator = Indicator::default();
        indicator.changed(MS(0), false, false);
        assert!(indicator.changed(MS(700), false, false));
        assert!(indicator.shown(MS(1500)));
        assert!(!indicator.shown(MS(1700)));
    }

    #[test]
    fn never_while_shown_nor_for_a_change_the_overview_made() {
        let mut indicator = Indicator::default();
        assert!(!indicator.changed(MS(0), true, false));
        assert!(!indicator.changed(MS(0), false, true));
        assert!(!indicator.shown(MS(0)));
        indicator.changed(MS(0), false, false);
        indicator.hide();
        assert!(!indicator.shown(MS(10)), "the overview showed");
    }
}
