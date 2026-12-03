//! What the greeter's card computes without drawing (doc_shell.md, section 3), kept free of
//! the toolkit so that its rules are tested and the screen that calls it can change: the
//! type-ahead of the account list, PAM's lines across the steps of a sign-in, the sign-in
//! that owns the card, the clock, the seal's schedule and the session checked at start. No
//! widget is named here; the clock still formats with GLib's date and time, as the screen
//! has always drawn it.

use athanor_trust_state::{ReadError, State};

use crate::auth::Session;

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

/// The local time now in `format`, a g_date_time_format() pattern; empty when it cannot be
/// read or formatted.
pub fn now_text(format: &str) -> String {
    glib::DateTime::now_local()
        .map(|now| time_text(&now, format))
        .unwrap_or_default()
}

/// `time` in `format`, a g_date_time_format() pattern; empty when it cannot be formatted.
pub fn time_text(time: &glib::DateTime, format: &str) -> String {
    time.format(format)
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// The entry a typed `letter` moves to: the next after `from` whose name starts with it,
/// round the end of the list; None when no name does.
pub fn next_match(names: &[String], from: usize, letter: char) -> Option<usize> {
    let letter: String = letter.to_lowercase().collect();
    (1..=names.len())
        .map(|step| (from + step) % names.len())
        .find(|&index| names[index].to_lowercase().starts_with(&letter))
}

/// The session checked at every start: the first of `sessions`, the default when none is
/// offered. The choice is written nowhere (doc_session.md, SN14).
pub fn checked_at_start(sessions: &[Session]) -> Session {
    sessions.first().copied().unwrap_or_default()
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

/// Which sign-in owns the card. The greeter never has two greetd sessions open: a sign-in
/// starts only when the last one has finished talking to greetd. And a sign-in the person
/// left, by going back to the list, never draws on the card of the next.
#[derive(Debug, Default)]
pub struct Turn {
    attempt: u64,
    conversing: bool,
}

impl Turn {
    /// A sign-in starts: its number, or None while the previous one is still talking to
    /// greetd (a cancelled one sends CancelSession on its way out).
    pub fn begin(&mut self) -> Option<u64> {
        if self.conversing {
            return None;
        }
        self.conversing = true;
        self.attempt += 1;
        Some(self.attempt)
    }

    /// The person left the card: what the running sign-in says next is not drawn.
    pub fn leave(&mut self) {
        self.attempt += 1;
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
        checked_at_start, next_match, seal_retry, time_text, Notices, Session, Turn, CLOCK_FORMAT,
        SEAL_RETRY_SECS,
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
        let first = turn.begin().expect("the first sign-in starts");
        assert_eq!(
            turn.begin(),
            None,
            "no second session while the first talks to greetd"
        );
        // The person goes back to the list: the first sign-in cancels and ends unseen.
        turn.leave();
        assert!(!turn.end(first), "a left sign-in does not draw on the card");
        let second = turn
            .begin()
            .expect("the next sign-in starts once the first ended");
        assert!(turn.end(second), "a sign-in nobody left draws its outcome");
        let third = turn.begin().expect("and the next");
        assert_ne!(third, second);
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
        let morning = glib::DateTime::from_utc(2026, 11, 2, 9, 5, 0.0).expect("a valid time");
        assert_eq!(time_text(&morning, CLOCK_FORMAT), "09:05");
        // Tests run in the C locale: the names are English.
        assert_eq!(time_text(&morning, "%A %-d %B"), "Monday 2 November");
        let evening = glib::DateTime::from_utc(2026, 12, 31, 23, 59, 59.0).expect("a valid time");
        assert_eq!(time_text(&evening, CLOCK_FORMAT), "23:59");
        assert_eq!(time_text(&evening, "%A %-d %B"), "Thursday 31 December");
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

    #[test]
    fn the_first_session_offered_is_checked_at_start() {
        assert_eq!(
            checked_at_start(&[Session::Own, Session::CosmicComp]),
            Session::Own
        );
        assert_eq!(
            checked_at_start(&[Session::CosmicComp]),
            Session::CosmicComp
        );
        assert_eq!(checked_at_start(&[]), Session::default());
    }
}
