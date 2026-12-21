//! The headset dialog (doc_osd.md OD19): athanor-sessiond's `ConfirmHeadset` opens it for a
//! card, a second call replaces it, Apply hands the choice to the audio model, and Cancel,
//! Escape or 60 s without input close it without a call. No Sal, Wayland or D-Bus type: the
//! surface draws [`HeadsetView`] and reports what the person does.

use std::time::{Duration, Instant};

use athanor_services::audio::AudioCommand;
use athanor_services::headset::Choice;

use crate::i18n::tr;

/// How long the dialog waits for input, as cosmic-osd's countdown; any input restarts it.
pub const IDLE: Duration = Duration::from_secs(60);

/// `IDLE` after `now`; a clock too near its end to add it closes the dialog at once.
fn ends(now: Instant) -> Instant {
    now.checked_add(IDLE).unwrap_or(now)
}

/// What the surface draws: the question, which names the `alert-dialog`, the two choices of
/// one radio group, Headphones chosen, and the buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadsetView {
    /// The dialog's question and accessible name.
    pub question: String,
    /// The first choice's label.
    pub headphones: String,
    /// The second choice's label.
    pub headset: String,
    /// The Cancel button's label.
    pub cancel: String,
    /// The Apply button's label.
    pub apply: String,
}

impl HeadsetView {
    /// The view in the session's language.
    pub fn new() -> HeadsetView {
        HeadsetView {
            question: tr("What did you plug in?"),
            headphones: tr("Headphones"),
            headset: tr("Headset with microphone"),
            cancel: tr("Cancel"),
            apply: tr("Apply"),
        }
    }
}

impl Default for HeadsetView {
    fn default() -> Self {
        HeadsetView::new()
    }
}

/// The person's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    /// Apply, or Enter, on the chosen device.
    Apply(Choice),
    /// Cancel or Escape.
    Cancel,
}

/// The dialog's state: the card it asks about, and when it closes unanswered.
#[derive(Debug, Default)]
pub struct HeadsetDialog {
    open: Option<(u32, Instant)>,
}

impl HeadsetDialog {
    /// Opens the dialog for `card`, or replaces the open one, whose card is then not asked.
    pub fn ask(&mut self, card: u32, now: Instant) {
        self.open = Some((card, ends(now)));
    }

    /// The card asked about, while the dialog is open.
    pub fn card(&self) -> Option<u32> {
        self.open.map(|(card, _)| card)
    }

    /// A key or a click: the 60 s start again.
    pub fn input(&mut self, now: Instant) {
        if let Some((_, ends)) = &mut self.open {
            *ends = self::ends(now);
        }
    }

    /// When the dialog closes unanswered.
    pub fn deadline(&self) -> Option<Instant> {
        self.open.map(|(_, ends)| ends)
    }

    /// Closes the dialog once [`IDLE`] passed without input; true when it did. Nothing is
    /// applied: a choice nobody made stands as the server chose.
    pub fn expire(&mut self, now: Instant) -> bool {
        self.open.take_if(|(_, ends)| *ends <= now).is_some()
    }

    /// Closes the dialog with `reply`: the audio model's command for Apply, none for Cancel.
    pub fn answer(&mut self, reply: Reply) -> Option<AudioCommand> {
        let (card, _) = self.open.take()?;
        match reply {
            Reply::Apply(choice) => Some(AudioCommand::Headset { card, choice }),
            Reply::Cancel => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_call_replaces_the_dialog() {
        let now = Instant::now();
        let mut dialog = HeadsetDialog::default();
        dialog.ask(3, now);
        dialog.ask(5, now + Duration::from_secs(30));
        assert_eq!(dialog.card(), Some(5));
        assert_eq!(
            dialog.deadline(),
            Some(now + Duration::from_secs(30) + IDLE)
        );
        assert_eq!(
            dialog.answer(Reply::Apply(Choice::Headset)),
            Some(AudioCommand::Headset {
                card: 5,
                choice: Choice::Headset
            }),
            "the choice is for the card asked last"
        );
    }

    #[test]
    fn escape_and_cancel_close_without_a_call() {
        let mut dialog = HeadsetDialog::default();
        dialog.ask(3, Instant::now());
        assert_eq!(dialog.answer(Reply::Cancel), None);
        assert_eq!(dialog.card(), None, "closed");
        assert_eq!(
            dialog.answer(Reply::Apply(Choice::Headphones)),
            None,
            "a closed dialog answers nothing"
        );
    }

    #[test]
    fn sixty_seconds_without_input_close_without_a_call() {
        let now = Instant::now();
        let mut dialog = HeadsetDialog::default();
        dialog.ask(3, now);
        assert!(!dialog.expire(now + Duration::from_secs(59)));
        dialog.input(now + Duration::from_secs(30));
        assert!(
            !dialog.expire(now + Duration::from_secs(89)),
            "input restarted it"
        );
        assert!(dialog.expire(now + Duration::from_secs(90)));
        assert_eq!(dialog.card(), None);
        assert_eq!(dialog.answer(Reply::Apply(Choice::Headphones)), None);
    }

    #[test]
    fn apply_sends_the_choice_to_the_audio_model() {
        let mut dialog = HeadsetDialog::default();
        dialog.ask(7, Instant::now());
        assert_eq!(
            dialog.answer(Reply::Apply(Choice::Headphones)),
            Some(AudioCommand::Headset {
                card: 7,
                choice: Choice::Headphones
            })
        );
    }

    #[test]
    fn the_view_asks_with_headphones_first() {
        let view = HeadsetView::new();
        assert_eq!(view.question, "What did you plug in?");
        assert_eq!(
            [view.headphones.as_str(), view.headset.as_str()],
            ["Headphones", "Headset with microphone"]
        );
    }
}
