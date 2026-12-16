//! The end-of-session dialogs on the Tokio side (doc_osd.md OD18): a call is dropped while the
//! session is locked (M25), the dialog opens with what logind says, counts down, and its answer
//! ends the session through athanor-services' logind module. The rules are `dialog.rs`'s.

use std::time::Instant;

use athanor_osd::dialog::{Answer, Ask, Dialog, Facts};
use athanor_services::logind::{self, SessionEnd};
use athanor_services::runtime::Buses;

use crate::surface::Input;

pub struct Session {
    buses: Buses,
    dialog: Option<Dialog>,
}

impl Session {
    pub fn new(buses: Buses) -> Session {
        Session {
            buses,
            dialog: None,
        }
    }

    /// When the open dialog's view next changes.
    pub fn next(&self) -> Option<Instant> {
        self.dialog.as_ref()?.next(Instant::now())
    }

    /// Opens `ask`, or replaces the open dialog's kind in place. Dropped, with one journal
    /// line, while the session is locked, and when logind cannot tell whether it is (M25); the
    /// error says which, for the caller's reply, and logind's own error stays in the journal
    /// (OD4: the reply reveals no more than the screen).
    pub async fn ask(&mut self, ask: Ask) -> Result<Input, String> {
        match logind::locked(&self.buses).await {
            Ok(false) => {}
            Ok(true) => {
                tracing::info!(?ask, "the session is locked; the call is dropped");
                return Err("the session is locked".into());
            }
            Err(error) => {
                tracing::warn!(%error, ?ask, "the lock state is unknown; the call is dropped");
                return Err("the session's lock state is unknown".into());
            }
        }
        let mut facts = Facts::default();
        if ask != Ask::LogOut {
            match logind::inhibitors(&self.buses).await {
                Ok(inhibitors) => facts.inhibitors = inhibitors,
                Err(error) => tracing::warn!(%error, "logind listed no inhibitor; none is shown"),
            }
        }
        if ask == Ask::Restart {
            match logind::firmware_setup(&self.buses).await {
                Ok(offered) => facts.firmware = offered,
                Err(error) => tracing::info!(%error, "no firmware setup is offered"),
            }
        }
        let now = Instant::now();
        let mut dialog = Dialog::open(ask, facts, now);
        let announce = dialog.announcement(now, true);
        let view = dialog.view(now);
        self.dialog = Some(dialog);
        Ok(Input::Dialog(Some(view), announce))
    }

    /// The countdown's second: the view again, the last call's announcement, or at zero the
    /// call of a confirmation.
    pub fn tick(&mut self) -> Option<Input> {
        let now = Instant::now();
        let dialog = self.dialog.as_mut()?;
        if dialog.due(now) {
            return self.answer(Answer::Confirm);
        }
        let announce = dialog.announcement(now, false);
        Some(Input::Dialog(Some(dialog.view(now)), announce))
    }

    /// The person's answer: the dialog closes and makes its call, if any.
    pub fn answer(&mut self, answer: Answer) -> Option<Input> {
        let dialog = self.dialog.take()?;
        if let Some(end) = dialog.answer(answer) {
            self.end(end);
        }
        Some(Input::Dialog(None, None))
    }

    /// Makes the call apart from the keys, since polkit may ask through its agent first.
    fn end(&self, end: SessionEnd) {
        let buses = self.buses.clone();
        tokio::spawn(async move {
            tracing::info!(?end, "the session ends");
            if let Err(error) = logind::end(&buses, end).await {
                tracing::error!(%error, ?end, "the session could not end");
            }
        });
    }
}
