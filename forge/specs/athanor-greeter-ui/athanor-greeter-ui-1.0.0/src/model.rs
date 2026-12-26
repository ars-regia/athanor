//! What the greeter's card computes without drawing (doc_shell.md, section 3), kept free of
//! the toolkit so that its rules are tested and the screen that calls it can change: the
//! type-ahead of the account list, PAM's lines across the steps of a sign-in, the sign-in
//! that owns the card, the clock and the seal's schedule. No
//! widget is named here; the clock formats with strftime, in the time locale of the thread that
//! draws the screen (`athanor_i18n::use_time_locale`), as GLib's date and time did under GTK.

use std::sync::{Arc, OnceLock};

use athanor_trust_state::{ReadError, State};

/// The seal's state is asked again every hour: the badge ages ("checked within 14 days"
/// turns false without the state changing).
pub const SEAL_AGAIN_SECS: u32 = 3600;
/// After no answer, the next questions come this many seconds later, then hourly: the
/// greeter starts with the machine, and a service slow to start under the boot's load must
/// not leave the seal unverified for an hour. The bar's delays (doc_bar.md, BR6).
const SEAL_RETRY_SECS: [u32; 3] = [5, 30, 300];

/// The delay before the seal's state is asked again after `read`, the answer to the question
/// that followed `missed` unanswered ones: the next of `SEAL_RETRY_SECS` after no answer, and
/// None otherwise, which leaves the hourly question.
pub fn seal_retry(read: &Result<State, ReadError>, missed: usize) -> Option<u32> {
    match read {
        Err(ReadError::Io(_)) => SEAL_RETRY_SECS.get(missed).copied(),
        _ => None,
    }
}

/// The clock's pattern; the date's is the catalog's translation of "%A %-d %B".
pub const CLOCK_FORMAT: &str = "%H:%M";

/// The local time now in `format`, a strftime(3) pattern, in the calling thread's time locale;
/// empty when it cannot be read or formatted.
pub fn now_text(format: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok());
    now.and_then(|seconds| athanor_i18n::local_time_text(seconds, format))
        .unwrap_or_default()
}

/// The seconds until the clock's minute changes after `seconds` past the epoch, at least one: when
/// the clock is drawn again.
pub fn until_next_minute(seconds: u64) -> u64 {
    60_u64.saturating_sub(seconds % 60)
}

/// The entry a typed `letter` moves to: the next after `from` whose name starts with it,
/// round the end of the list; None when no name does.
pub fn next_match(names: &[String], from: usize, letter: char) -> Option<usize> {
    let letter: String = letter.to_lowercase().collect();
    (1..=names.len())
        .map(|step| (from + step) % names.len())
        .find(|&index| names[index].to_lowercase().starts_with(&letter))
}

/// What the card says of one sign-in besides its fields, kept free of GTK so that its rules
/// are tested: PAM's PAM_TEXT_INFO and PAM_ERROR_MSG lines, apart from the greeter's own
/// line, and whether a question of PAM's is open, which is when it can be cancelled.
#[derive(Debug, Default, PartialEq)]
pub struct Notices {
    pub info: Vec<String>,
    pub error: Vec<String>,
    pub cancellable: bool,
}

impl Notices {
    /// A new sign-in starts: nothing of the previous one is left on the card.
    pub fn start(&mut self) {
        *self = Notices::default();
    }

    /// PAM put a question: it can be cancelled until it is answered.
    pub fn ask(&mut self) {
        self.cancellable = true;
    }

    /// The question is answered, cancelled or gone with the sign-in; PAM's lines stay.
    pub fn close_question(&mut self) {
        self.cancellable = false;
    }

    /// The sign-in failed with `reason`. When PAM's error lines are that reason
    /// (`auth::refusal`), the failure line shows them: they leave their own label, so they
    /// are not shown twice. Any other reason leaves them where they are.
    pub fn fail(&mut self, reason: &str) {
        self.close_question();
        if self.error.join("\n") == reason {
            self.error.clear();
        }
    }
}

/// How a sign-in stops being the person's to leave.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fate {
    Left,
    Starting,
}

/// What the screen and the conversation share of one sign-in: the person leaves it, or its
/// session starts, and whichever comes first holds. A sign-in that was left never starts a
/// session, and one whose session is starting can no longer be left.
#[derive(Clone, Debug, Default)]
pub struct Stage(Arc<OnceLock<Fate>>);

impl Stage {
    /// The person leaves the sign-in; false when its session is starting.
    pub fn leave(&self) -> bool {
        *self.0.get_or_init(|| Fate::Left) == Fate::Left
    }

    /// The session is about to start; false when the person left the sign-in.
    pub fn start(&self) -> bool {
        *self.0.get_or_init(|| Fate::Starting) == Fate::Starting
    }

    /// Whether the person left the sign-in.
    pub fn left(&self) -> bool {
        self.0.get() == Some(&Fate::Left)
    }
}

/// Which sign-in owns the card. The greeter never has two greetd sessions open: a sign-in
/// starts only when the last one has finished talking to greetd. And a sign-in the person
/// left, by going back to the list, never draws on the card of the next.
#[derive(Debug, Default)]
pub struct Turn {
    attempt: u64,
    conversing: bool,
    /// The last sign-in's.
    stage: Stage,
}

impl Turn {
    /// A sign-in starts: its number and its stage, or None while the previous one is still
    /// talking to greetd (a cancelled one sends CancelSession on its way out).
    pub fn begin(&mut self) -> Option<(u64, Stage)> {
        if self.conversing {
            return None;
        }
        self.conversing = true;
        self.attempt += 1;
        self.stage = Stage::default();
        Some((self.attempt, self.stage.clone()))
    }

    /// The person leaves the card: what the running sign-in says next is not drawn. False, with
    /// nothing changed, when that sign-in's session is starting.
    pub fn leave(&mut self) -> bool {
        if self.conversing && !self.stage.leave() {
            return false;
        }
        self.attempt += 1;
        true
    }

    /// Whether sign-in `attempt` is under way and owns the card: what it says, a line of PAM's
    /// or a question, is drawn; what a sign-in the person left says is not.
    pub fn owns(&self, attempt: u64) -> bool {
        self.conversing && self.attempt == attempt
    }

    /// Sign-in `attempt` is over: whether its outcome is still the card's to draw.
    pub fn end(&mut self, attempt: u64) -> bool {
        self.conversing = false;
        self.attempt == attempt
    }
}

#[cfg(test)]
mod tests {
    use athanor_trust_state::ReadError;

    use super::{
        next_match, seal_retry, until_next_minute, Notices, Turn, CLOCK_FORMAT, SEAL_RETRY_SECS,
    };

    #[test]
    fn pams_lines_stay_through_the_sign_in_and_go_when_the_next_one_starts() {
        let mut notices = Notices::default();
        notices.info.push("Last login: yesterday".to_string());
        notices
            .error
            .push("There were 2 failed login attempts".to_string());
        assert!(!notices.cancellable, "no question, nothing to cancel");
        notices.ask();
        assert!(notices.cancellable, "an open question can be cancelled");
        notices.close_question();
        assert!(!notices.cancellable, "an answered question cannot");
        assert_eq!(notices.info, ["Last login: yesterday"], "PAM's lines stay");
        assert_eq!(notices.error, ["There were 2 failed login attempts"]);
        notices.start();
        assert_eq!(
            notices,
            Notices::default(),
            "the next sign-in starts with none of the previous one's lines"
        );
    }

    #[test]
    fn a_failure_takes_pams_error_lines_into_its_reason_and_keeps_the_rest() {
        let mut notices = Notices::default();
        notices.info.push("Last login: yesterday".to_string());
        notices.error.push("Your account has expired".to_string());
        notices.ask();
        notices.fail("Your account has expired");
        assert!(
            notices.error.is_empty(),
            "the failure line shows them instead"
        );
        assert_eq!(notices.info, ["Last login: yesterday"]);
        assert!(!notices.cancellable, "nothing is left to cancel");

        notices.error.push("Your account has expired".to_string());
        notices.fail("The login service refused the sign-in.");
        assert_eq!(
            notices.error,
            ["Your account has expired"],
            "a reason that is not PAM's lines leaves them on the card"
        );
    }

    #[test]
    fn one_sign_in_at_a_time_and_a_left_one_draws_nothing() {
        let mut turn = Turn::default();
        let (first, stage) = turn.begin().expect("the first sign-in starts");
        assert!(
            turn.begin().is_none(),
            "no second session while the first talks to greetd"
        );
        assert!(turn.owns(first), "the sign-in under way draws on the card");
        // The person goes back to the list: the first sign-in cancels and ends unseen.
        assert!(turn.leave());
        assert!(stage.left() && !stage.start(), "its session cannot start");
        assert!(!turn.owns(first), "what a left sign-in says is not drawn");
        assert!(!turn.end(first), "a left sign-in does not draw on the card");
        let (second, _) = turn
            .begin()
            .expect("the next sign-in starts once the first ended");
        assert!(turn.end(second), "a sign-in nobody left draws its outcome");
        let (third, _) = turn.begin().expect("and the next");
        assert_ne!(third, second);
    }

    #[test]
    fn a_sign_in_whose_session_starts_is_not_left() {
        let mut turn = Turn::default();
        let (first, stage) = turn.begin().expect("the sign-in starts");
        assert!(stage.start(), "nobody left it");
        assert!(!turn.leave(), "too late");
        assert!(turn.owns(first) && !stage.left(), "nothing changed");
        assert!(turn.end(first));
        assert!(turn.leave(), "once it ended, the card can be left");
        let (_, next) = turn.begin().expect("the next sign-in starts");
        assert!(next.start(), "with a stage of its own");
    }

    #[test]
    fn a_typed_letter_moves_to_the_next_name_that_starts_with_it() {
        let names: Vec<String> = ["Ada", "anna", "Bea", "Émile", "Other user"]
            .map(str::to_string)
            .into();
        assert_eq!(next_match(&names, 4, 'a'), Some(0), "round the end");
        assert_eq!(next_match(&names, 0, 'A'), Some(1), "the next, in any case");
        assert_eq!(next_match(&names, 1, 'a'), Some(0));
        assert_eq!(next_match(&names, 0, 'é'), Some(3));
        assert_eq!(next_match(&names, 0, 'o'), Some(4));
        assert_eq!(next_match(&names, 0, 'z'), None);
        assert_eq!(next_match(&names, 2, 'b'), Some(2), "the only one stays");
    }

    #[test]
    fn the_clock_pads_the_hour_and_the_date_does_not_pad_the_day() {
        let text = |seconds, format| athanor_i18n::utc_time_text(seconds, format);
        // Monday 2 November 2026, 09:05:00 UTC.
        let morning = 1_793_610_300;
        assert_eq!(text(morning, CLOCK_FORMAT).as_deref(), Some("09:05"));
        // Tests run in the C locale: the names are English.
        assert_eq!(
            text(morning, "%A %-d %B").as_deref(),
            Some("Monday 2 November")
        );
        // Thursday 31 December 2026, 23:59:59 UTC.
        let evening = 1_798_761_599;
        assert_eq!(text(evening, CLOCK_FORMAT).as_deref(), Some("23:59"));
        assert_eq!(
            text(evening, "%A %-d %B").as_deref(),
            Some("Thursday 31 December")
        );
    }

    #[test]
    fn the_clock_is_drawn_again_when_its_minute_changes() {
        assert_eq!(
            until_next_minute(1_793_610_300),
            60,
            "on the minute, the next one"
        );
        assert_eq!(until_next_minute(1_793_610_359), 1);
        assert_eq!(until_next_minute(1_793_610_330), 30);
    }

    #[test]
    fn after_no_answer_the_seal_is_asked_again_sooner_then_hourly() {
        let silent = Err(ReadError::Io(std::io::ErrorKind::NotConnected));
        let delays: Vec<Option<u32>> = (0..=SEAL_RETRY_SECS.len())
            .map(|missed| seal_retry(&silent, missed))
            .collect();
        assert_eq!(delays, [Some(5), Some(30), Some(300), None]);
        assert_eq!(
            seal_retry(&Err(ReadError::Missing), 0),
            None,
            "an answer, even one that backs nothing, waits for the hour"
        );
        assert_eq!(seal_retry(&Err(ReadError::Untrusted), 1), None);
    }
}
