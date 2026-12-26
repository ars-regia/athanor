//! The end-of-session dialogs (doc_osd.md OD18): which dialog a call opens, the 60 s countdown,
//! the inhibitors a dialog lists, and the call each answer makes. No Sal, Wayland or D-Bus type:
//! the facts come in from logind's model and the view goes out to the surface.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use athanor_services::logind::{Inhibitor, SessionEnd};

use crate::i18n::{tr, tr_with};

/// cosmic-osd's `COUNTDOWN_LENGTH` (F-lock-26).
pub const COUNTDOWN: Duration = Duration::from_secs(60);
/// The countdown is announced at opening and once more with this much left.
pub const LAST_CALL: Duration = Duration::from_secs(10);

/// A dialog that `AskLogOut`, `AskRestart` or `AskPowerOff` opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ask {
    LogOut,
    Restart,
    PowerOff,
}

/// What the dialog learns from logind when it opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// logind's inhibitors, unfiltered; a log-out dialog is given none.
    pub inhibitors: Vec<Inhibitor>,
    /// `CanRebootToFirmwareSetup` answered `yes`; read for a restart dialog only.
    pub firmware: bool,
}

/// A person's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Confirm,
    /// "Restart to Firmware Setup", offered in the restart dialog only.
    Firmware,
    /// Cancel or Escape: nothing is called.
    Cancel,
}

/// What the surface draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogView {
    /// The dialog this is a view of: an answer names it.
    pub id: u64,
    pub ask: Ask,
    /// The question, also the name of the `alert-dialog` (OD11, S2).
    pub question: String,
    /// The confirming button, named by the action.
    pub confirm: String,
    /// "Restart to Firmware Setup", when offered.
    pub firmware: Option<String>,
    pub cancel: String,
    /// "Shutting down in 52 seconds"; `None` while a blocking inhibitor is listed.
    pub countdown: Option<String>,
    /// One line per blocking inhibitor: who, and why.
    pub blockers: Vec<String>,
}

/// An open dialog.
#[derive(Clone, Debug)]
pub struct Dialog {
    /// Its own among the dialogs this program opened.
    id: u64,
    ask: Ask,
    blockers: Vec<Inhibitor>,
    firmware: bool,
    /// When the countdown ends; `None` while a blocking inhibitor is listed.
    ends: Option<Instant>,
    /// The last-call announcement was made.
    called: bool,
}

/// logind's inhibitors that stop a restart or a shut-down: `shutdown` among what they
/// inhibit, in `block` mode (OD18, F-lock-27). A `delay` inhibitor only delays it.
pub fn blocking(inhibitors: &[Inhibitor]) -> Vec<Inhibitor> {
    inhibitors
        .iter()
        .filter(|i| i.mode == "block" && i.what.split(':').any(|what| what == "shutdown"))
        .cloned()
        .collect()
}

impl Dialog {
    /// Opens `ask` with what logind said: a log-out dialog lists no inhibitor and offers no
    /// firmware setup; with a blocker listed there is no countdown.
    pub fn open(ask: Ask, facts: Facts, now: Instant) -> Dialog {
        let blockers = match ask {
            Ask::LogOut => Vec::new(),
            Ask::Restart | Ask::PowerOff => blocking(&facts.inhibitors),
        };
        static OPENED: AtomicU64 = AtomicU64::new(0);
        Dialog {
            id: OPENED.fetch_add(1, Ordering::Relaxed),
            ask,
            firmware: ask == Ask::Restart && facts.firmware,
            ends: blockers
                .is_empty()
                .then(|| now.checked_add(COUNTDOWN))
                .flatten(),
            blockers,
            called: false,
        }
    }

    pub fn ask(&self) -> Ask {
        self.ask
    }

    /// The number of this dialog, which an answer names.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Takes the dialog an answer that names `id` is for. An answer to a dialog that another
    /// replaced meanwhile takes nothing.
    pub fn answered(open: &mut Option<Dialog>, id: u64) -> Option<Dialog> {
        open.take_if(|dialog| dialog.id == id)
    }

    /// The whole seconds left, rounded up, so the first view reads 60.
    fn seconds_left(&self, now: Instant) -> Option<u64> {
        self.ends.map(|ends| {
            let left = ends.saturating_duration_since(now);
            left.as_secs()
                .saturating_add(u64::from(left.subsec_nanos() > 0))
        })
    }

    /// The call `answer` makes, or none for Cancel.
    pub fn answer(&self, answer: Answer) -> Option<SessionEnd> {
        match (answer, self.ask) {
            (Answer::Cancel, _) => None,
            (Answer::Firmware, Ask::Restart) if self.firmware => Some(SessionEnd::RebootToFirmware),
            // Firmware was not offered: the answer cannot have come from this dialog.
            (Answer::Firmware, _) => None,
            (Answer::Confirm, Ask::LogOut) => Some(SessionEnd::LogOut),
            (Answer::Confirm, Ask::Restart) => Some(SessionEnd::Reboot),
            (Answer::Confirm, Ask::PowerOff) => Some(SessionEnd::PowerOff),
        }
    }

    /// The countdown reached zero: the dialog acts as if confirmed.
    pub fn due(&self, now: Instant) -> bool {
        self.ends.is_some_and(|ends| ends <= now)
    }

    /// When the view next changes: the next whole second of the countdown.
    pub fn next(&self, now: Instant) -> Option<Instant> {
        let ends = self.ends?;
        let left = ends.saturating_duration_since(now);
        let into = Duration::from_nanos(u64::from(left.subsec_nanos()));
        now.checked_add(if into.is_zero() {
            Duration::from_secs(1).min(left)
        } else {
            into
        })
    }

    /// The text announced now, if any: the question and countdown at opening (`opening`), and
    /// the countdown once with [`LAST_CALL`] left, not each second (OD18).
    pub fn announcement(&mut self, now: Instant, opening: bool) -> Option<String> {
        let view = self.view(now);
        if opening {
            return Some(match &view.countdown {
                Some(countdown) => format!("{} {countdown}", view.question),
                None => view.question,
            });
        }
        let left = self.seconds_left(now)?;
        if !self.called && left <= LAST_CALL.as_secs() {
            self.called = true;
            return view.countdown;
        }
        None
    }

    pub fn view(&self, now: Instant) -> DialogView {
        let blocked = !self.blockers.is_empty();
        let (question, confirm) = match self.ask {
            Ask::LogOut => (tr("Log out now?"), tr("Log Out")),
            Ask::Restart => (
                tr("Restart now?"),
                if blocked {
                    tr("Restart Anyway")
                } else {
                    tr("Restart")
                },
            ),
            Ask::PowerOff => (
                tr("Shut down now?"),
                if blocked {
                    tr("Shut Down Anyway")
                } else {
                    tr("Shut Down")
                },
            ),
        };
        DialogView {
            id: self.id,
            ask: self.ask,
            question,
            confirm,
            firmware: self.firmware.then(|| tr("Restart to Firmware Setup")),
            cancel: tr("Cancel"),
            countdown: self.seconds_left(now).map(|left| {
                let left = left.to_string();
                match self.ask {
                    Ask::LogOut => tr_with("Logging out in {seconds} seconds", "seconds", &left),
                    Ask::Restart => tr_with("Restarting in {seconds} seconds", "seconds", &left),
                    Ask::PowerOff => {
                        tr_with("Shutting down in {seconds} seconds", "seconds", &left)
                    }
                }
            }),
            blockers: self
                .blockers
                .iter()
                .map(|i| {
                    // The name goes in last: it is another program's and may hold "{why}".
                    tr("{who}: {why}")
                        .split("{who}")
                        .map(|part| part.replace("{why}", &i.why))
                        .collect::<Vec<_>>()
                        .join(&i.who)
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inhibitor(what: &str, mode: &str) -> Inhibitor {
        Inhibitor {
            what: what.into(),
            who: "rpm-ostree".into(),
            why: "Writing the system".into(),
            mode: mode.into(),
        }
    }

    #[test]
    fn an_inhibitor_is_named_as_it_names_itself() {
        let facts = Facts {
            inhibitors: vec![Inhibitor {
                who: "{why}".into(),
                why: "{who}".into(),
                ..inhibitor("shutdown", "block")
            }],
            ..Facts::default()
        };
        let now = Instant::now();
        let dialog = Dialog::open(Ask::PowerOff, facts, now);
        assert_eq!(dialog.view(now).blockers, ["{why}: {who}"]);
    }

    #[test]
    fn the_countdown_runs_60_seconds_and_then_confirms() {
        let now = Instant::now();
        let dialog = Dialog::open(Ask::PowerOff, Facts::default(), now);
        assert_eq!(
            dialog.view(now).countdown.as_deref(),
            Some("Shutting down in 60 seconds")
        );
        let later = now + Duration::from_millis(8_500);
        assert_eq!(
            dialog.view(later).countdown.as_deref(),
            Some("Shutting down in 52 seconds")
        );
        assert_eq!(dialog.next(later), Some(later + Duration::from_millis(500)));
        assert!(!dialog.due(now + COUNTDOWN - Duration::from_millis(1)));
        assert!(dialog.due(now + COUNTDOWN));
        assert_eq!(dialog.answer(Answer::Confirm), Some(SessionEnd::PowerOff));
    }

    #[test]
    fn only_a_blocking_shutdown_inhibitor_is_listed_and_it_stops_the_countdown() {
        let now = Instant::now();
        let facts = Facts {
            inhibitors: vec![
                inhibitor("shutdown:sleep", "block"),
                inhibitor("shutdown", "delay"),
                inhibitor("sleep", "block"),
                inhibitor("handle-power-key", "block"),
            ],
            firmware: false,
        };
        let dialog = Dialog::open(Ask::Restart, facts.clone(), now);
        let view = dialog.view(now);
        assert_eq!(view.blockers, ["rpm-ostree: Writing the system"]);
        assert_eq!(view.confirm, "Restart Anyway");
        assert_eq!(view.countdown, None);
        assert_eq!(dialog.next(now), None);
        assert!(
            !dialog.due(now + COUNTDOWN * 2),
            "no countdown while blocked"
        );
        // The log-out dialog lists none of logind's shutdown blockers.
        let log_out = Dialog::open(Ask::LogOut, facts, now);
        assert!(log_out.view(now).blockers.is_empty());
        assert!(log_out.view(now).countdown.is_some());
    }

    #[test]
    fn each_answer_makes_its_call_and_cancel_none() {
        let now = Instant::now();
        let facts = Facts {
            inhibitors: Vec::new(),
            firmware: true,
        };
        let restart = Dialog::open(Ask::Restart, facts.clone(), now);
        assert_eq!(
            restart.view(now).firmware.as_deref(),
            Some("Restart to Firmware Setup")
        );
        assert_eq!(restart.answer(Answer::Confirm), Some(SessionEnd::Reboot));
        assert_eq!(
            restart.answer(Answer::Firmware),
            Some(SessionEnd::RebootToFirmware)
        );
        assert_eq!(restart.answer(Answer::Cancel), None);
        let power_off = Dialog::open(Ask::PowerOff, facts.clone(), now);
        assert_eq!(power_off.view(now).firmware, None, "restart only");
        assert_eq!(power_off.answer(Answer::Firmware), None);
        let log_out = Dialog::open(Ask::LogOut, facts, now);
        assert_eq!(log_out.answer(Answer::Confirm), Some(SessionEnd::LogOut));
        assert_eq!(log_out.view(now).question, "Log out now?");
    }

    #[test]
    fn the_countdown_is_announced_at_opening_and_at_ten_seconds_only() {
        let now = Instant::now();
        let mut dialog = Dialog::open(Ask::LogOut, Facts::default(), now);
        assert_eq!(
            dialog.announcement(now, true).as_deref(),
            Some("Log out now? Logging out in 60 seconds")
        );
        assert_eq!(
            dialog.announcement(now + Duration::from_secs(30), false),
            None
        );
        assert_eq!(
            dialog
                .announcement(now + Duration::from_secs(50), false)
                .as_deref(),
            Some("Logging out in 10 seconds")
        );
        assert_eq!(
            dialog.announcement(now + Duration::from_secs(51), false),
            None
        );
    }

    #[test]
    fn an_answer_ends_only_the_dialog_it_names() {
        let now = Instant::now();
        let first = Dialog::open(Ask::LogOut, Facts::default(), now)
            .view(now)
            .id;
        let mut open = Some(Dialog::open(Ask::PowerOff, Facts::default(), now));
        assert!(Dialog::answered(&mut open, first).is_none());
        assert_eq!(open.as_ref().map(Dialog::ask), Some(Ask::PowerOff));
        let second = open.as_ref().map_or(first, Dialog::id);
        assert!(Dialog::answered(&mut open, second).is_some());
        assert!(open.is_none());
    }
}
