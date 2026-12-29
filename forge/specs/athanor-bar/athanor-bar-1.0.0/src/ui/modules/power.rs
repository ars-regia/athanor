//! The power menu of the toolkit bar (doc_bar.md, BR3), as `ui/power.rs` draws the GTK one:
//! Lock, Log Out, Suspend, Restart and Shut Down, each asked once more before it runs. Log Out,
//! Restart and Shut Down open athanor-osd's dialog, which asks (doc_osd.md OD18); Lock and
//! Suspend, and the three others when athanor-osd refuses or cannot be started (OD13), are
//! asked on a second page with Cancel, which takes the focus, and the action's own button. Suspend,
//! Restart and Shut Down show only while logind offers them, asked each time the menu opens.
//! "Restart to update" stands beside "Restart" while an update is downloaded, and is the
//! update service's Apply, sent through the shield (BR3).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use athanor_bar::i18n::{tr, tr_with};
use athanor_bar::logind::{self, Asked};
use athanor_bar::power::Action;
use athanor_sal::{Event, Kind, Theme, Ui, WidgetId, Wrap};

use super::shield::Update;
use super::{notify_failed, reported, Cx, Module, Reply, Start, Wake, Wakeup, ICON};

/// A row of the menu: a logind action, or the update service's Apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Logind(Action),
    Update,
}

/// The page of the menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Actions,
    Confirm(Choice),
}

/// What a button of the menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Asks before the choice runs: the confirmation page.
    Ask(Choice),
    /// Back to the actions.
    Cancel,
    Run(Choice),
}

/// The label of `choice`'s row and the question its confirmation asks.
fn texts(choice: Choice) -> (String, String) {
    match choice {
        Choice::Logind(Action::Lock) => (tr("Lock"), tr("Lock the screen?")),
        Choice::Logind(Action::LogOut) => (tr("Log Out"), tr("Log out now?")),
        Choice::Logind(Action::Suspend) => (tr("Suspend"), tr("Suspend now?")),
        Choice::Logind(Action::Reboot) => (tr("Restart"), tr("Restart now?")),
        Choice::Logind(Action::PowerOff) => (tr("Shut Down"), tr("Shut down now?")),
        Choice::Update => (
            tr("Restart to update"),
            tr("Restart and install the update now?"),
        ),
    }
}

/// Whether `action` is shown: always for those logind is not asked about, else as its last
/// answer said, `offered` in the order of [`Action::ALL`].
pub fn shown(action: Action, offered: &[bool; 5]) -> bool {
    action.can_method().is_none()
        || Action::ALL
            .iter()
            .position(|a| *a == action)
            .is_some_and(|at| offered[at])
}

/// The menu's buttons and what each does.
pub struct Menu {
    acts: Vec<(WidgetId, Act)>,
}

impl Menu {
    pub fn act(&self, widget: WidgetId) -> Option<Act> {
        self.acts
            .iter()
            .find(|(id, _)| *id == widget)
            .map(|(_, act)| *act)
    }
}

/// What the menu is drawn with: logind's answers, and whether an update is downloaded.
type Answers = ([bool; 5], bool);

/// The menu's `page`, in `theme`, in a popover below the bar when `top`.
pub fn build(theme: Theme, rtl: bool, top: bool, page: Page, answers: Answers) -> (Ui, Menu) {
    let (offered, update) = answers;
    let (mut ui, frame) = crate::ui::look::popover(&tr("Power"), theme, rtl, top);
    let mut acts = Vec::new();
    match page {
        Page::Actions => {
            // A menu's rows, flat as the GTK popover's `bar-row` buttons.
            let list = ui.add(frame, Kind::Menu);
            for action in Action::ALL {
                if shown(action, &offered) {
                    let choice = Choice::Logind(action);
                    let (label, _) = texts(choice);
                    let button = ui.add(list, Kind::Button(label));
                    ui.set_key(button, format!("{choice:?}"));
                    acts.push((button, Act::Ask(choice)));
                }
                if action == Action::Reboot && update {
                    let (label, _) = texts(Choice::Update);
                    let button = ui.add(list, Kind::Button(label));
                    ui.set_key(button, "Update");
                    acts.push((button, Act::Ask(Choice::Update)));
                }
            }
        }
        Page::Confirm(choice) => {
            let (label, question) = texts(choice);
            // Another question than the actions: it starts with its own focus, so that a key
            // held on them never answers it.
            ui.set_key(Ui::ROOT, ("confirm", format!("{choice:?}")));
            let text = ui.add(frame, Kind::Label(question));
            ui.set_wrap(text, Some(Wrap::default()));
            let buttons = ui.add(frame, Kind::Row);
            let cancel = ui.add(buttons, Kind::Button(tr("Cancel")));
            ui.set_key(cancel, "cancel");
            acts.push((cancel, Act::Cancel));
            let run = ui.add(buttons, Kind::Button(label));
            ui.set_key(run, "run");
            acts.push((run, Act::Run(choice)));
            // The safe answer under the keyboard: Return cancels.
            ui.set_focus(Some(cancel));
        }
    }
    (ui, Menu { acts })
}

/// logind's last answers, in the order of [`Action::ALL`].
type Offered = Rc<Cell<[bool; 5]>>;

/// The menu's calls to athanor-osd: each belongs to the opening of the menu that made it, and
/// its answer counts only while that opening lasts.
#[derive(Debug, Default)]
struct Calls {
    /// The menu's closings so far, which name the current opening.
    opening: u64,
    /// The opening whose call has not answered yet.
    pending: Option<u64>,
    /// The current opening's answer, until the menu follows it.
    answer: Option<(Action, Asked)>,
}

impl Calls {
    /// The opening a click calls for, or `None` while its call has not answered: a second
    /// click sends no second call.
    fn ask(&mut self) -> Option<u64> {
        if self.pending == Some(self.opening) {
            return None;
        }
        self.pending = Some(self.opening);
        Some(self.opening)
    }

    /// The answer of the call made at `opening`, kept only while that opening lasts.
    fn answered(&mut self, opening: u64, action: Action, asked: Asked) {
        if self.pending == Some(opening) {
            self.pending = None;
        }
        if opening == self.opening {
            self.answer = Some((action, asked));
        }
    }

    /// The menu closed: a call still out answers to no later opening.
    fn closed(&mut self) {
        // Wrapping: 2^64 closings never come, and the count only has to differ from a call's.
        self.opening = self.opening.wrapping_add(1);
        self.answer = None;
    }
}

struct Power {
    offered: Offered,
    update: Update,
    wake: Wake,
    page: Page,
    calls: Rc<RefCell<Calls>>,
    /// The open menu's buttons, and the answers it was drawn with.
    menu: Option<(Menu, Answers)>,
}

pub fn new(start: &Start) -> Option<Box<dyn Module>> {
    let power = Power {
        offered: Offered::default(),
        update: Update::new(start),
        wake: start.wake.clone(),
        page: Page::Actions,
        calls: Rc::default(),
        menu: None,
    };
    power.ask_logind();
    Some(Box::new(power))
}

impl Power {
    /// Asks logind whether each action it decides is offered; an open menu follows each
    /// answer.
    fn ask_logind(&self) {
        for (at, action) in Action::ALL.into_iter().enumerate() {
            if action.can_method().is_none() {
                continue;
            }
            let (offered, wake) = (self.offered.clone(), self.wake.clone());
            glib::spawn_future_local(async move {
                let answer = logind::offered(action).await;
                let mut now = offered.get();
                now[at] = answer;
                offered.set(now);
                wake(Wakeup::Changed);
            });
        }
    }

    fn answers(&self) -> Answers {
        (self.offered.get(), self.update.offered())
    }
}

impl Module for Power {
    fn button(&mut self, cx: &mut Cx, ui: &mut Ui, group: WidgetId) -> Option<WidgetId> {
        let icon = "system-shutdown-symbolic";
        Some(
            cx.icons
                .button(ui, group, icon, ICON, cx.scale, &tr("Power"), None),
        )
    }

    fn open(&mut self, cx: &mut Cx) -> Option<Ui> {
        if self.page == Page::Actions {
            self.ask_logind();
        }
        let answers = self.answers();
        let (ui, menu) = build(cx.theme.clone(), cx.rtl, cx.top, self.page, answers);
        self.menu = Some((menu, answers));
        Some(ui)
    }

    fn event(&mut self, _cx: &mut Cx, _ui: &mut Ui, event: Event) -> Reply {
        let Event::Clicked(widget) = event else {
            return Reply::Stay;
        };
        match self.menu.as_ref().and_then(|(menu, _)| menu.act(widget)) {
            Some(Act::Ask(Choice::Logind(action))) if action.osd_method().is_some() => {
                // The menu stays until athanor-osd answers: closed once its dialog opens or
                // the call goes unanswered, on its own confirmation page when athanor-osd
                // refuses (`refresh`).
                let Some(opening) = self.calls.borrow_mut().ask() else {
                    return Reply::Stay;
                };
                let (calls, wake) = (self.calls.clone(), self.wake.clone());
                glib::spawn_future_local(async move {
                    let asked = logind::ask_osd(action).await;
                    calls.borrow_mut().answered(opening, action, asked);
                    wake(Wakeup::Changed);
                });
                Reply::Stay
            }
            Some(Act::Ask(choice)) => {
                self.page = Page::Confirm(choice);
                Reply::Reopen
            }
            Some(Act::Cancel) => {
                self.page = Page::Actions;
                Reply::Reopen
            }
            Some(Act::Run(Choice::Update)) => {
                self.update.apply();
                Reply::Close
            }
            Some(Act::Run(Choice::Logind(Action::Lock))) => {
                glib::spawn_future_local(logind::lock_or_tell());
                Reply::Close
            }
            Some(Act::Run(Choice::Logind(action))) => {
                let label = texts(Choice::Logind(action)).0;
                let summary = tr_with("“{action}” did not work", "action", &label);
                glib::spawn_future_local(async move {
                    reported(logind::run(action).await, summary, notify_failed);
                });
                Reply::Close
            }
            None => Reply::Stay,
        }
    }

    fn refresh(&mut self, _cx: &mut Cx, _ui: &mut Ui) -> Reply {
        let answer = self.calls.borrow_mut().answer.take();
        match answer {
            Some((_, Asked::Opened | Asked::Unknown)) => return Reply::Close,
            Some((action, Asked::Refused)) => {
                self.page = Page::Confirm(Choice::Logind(action));
                return Reply::Reopen;
            }
            None => {}
        }
        // A row comes or goes with logind's answer and the update's state.
        match &self.menu {
            Some((_, drawn)) if self.page == Page::Actions && *drawn != self.answers() => {
                Reply::Reopen
            }
            _ => Reply::Stay,
        }
    }

    fn closed(&mut self) {
        self.page = Page::Actions;
        self.calls.borrow_mut().closed();
        self.menu = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second click while athanor-osd has not answered sends no second call; once it has,
    /// the menu may call again.
    #[test]
    fn a_click_while_the_call_is_out_sends_no_second_call() {
        let mut calls = Calls::default();
        let opening = calls.ask();
        assert_eq!(opening, Some(0));
        assert_eq!(calls.ask(), None);
        calls.answered(0, Action::PowerOff, Asked::Refused);
        assert_eq!(calls.answer, Some((Action::PowerOff, Asked::Refused)));
        assert_eq!(calls.ask(), Some(0));
    }

    /// An answer that comes after the menu closed reaches no later opening: the next menu
    /// neither closes nor opens on the old confirmation page, and may call at once.
    #[test]
    fn an_answer_after_the_menu_closed_is_ignored() {
        let mut calls = Calls::default();
        assert_eq!(calls.ask(), Some(0));
        calls.closed();
        assert_eq!(
            calls.ask(),
            Some(1),
            "the new opening is not held by the old call"
        );
        calls.answered(0, Action::LogOut, Asked::Refused);
        assert_eq!(calls.answer, None);
        assert_eq!(calls.ask(), None, "the new opening's own call is still out");
        calls.answered(1, Action::Reboot, Asked::Opened);
        assert_eq!(calls.answer, Some((Action::Reboot, Asked::Opened)));
        calls.closed();
        assert_eq!(calls.answer, None);
    }

    #[test]
    fn lock_and_log_out_show_without_an_answer_from_logind() {
        let none = [false; 5];
        let shown: Vec<Action> = Action::ALL
            .into_iter()
            .filter(|a| shown(*a, &none))
            .collect();
        assert_eq!(shown, [Action::Lock, Action::LogOut]);
        let all = [true; 5];
        assert!(Action::ALL.into_iter().all(|a| super::shown(a, &all)));
    }

    #[test]
    fn the_confirmation_asks_with_cancel_first_and_runs_only_from_its_own_button() {
        let (ui, menu) = build(
            Theme::default(),
            false,
            true,
            Page::Confirm(Choice::Logind(Action::Reboot)),
            ([true; 5], false),
        );
        let acts: Vec<Act> = menu.acts.iter().map(|(_, act)| *act).collect();
        assert_eq!(
            acts,
            [Act::Cancel, Act::Run(Choice::Logind(Action::Reboot))]
        );
        assert_eq!(ui.focus(), Some(menu.acts[0].0), "Cancel takes the focus");
        assert!(ui.len() > 3, "the question, the row and its two buttons");
    }

    #[test]
    fn a_row_asks_before_its_action_runs() {
        let (_, menu) = build(
            Theme::default(),
            false,
            true,
            Page::Actions,
            ([true; 5], false),
        );
        assert!(menu.acts.iter().all(|(_, act)| matches!(act, Act::Ask(_))));
        assert_eq!(menu.acts.len(), Action::ALL.len());
    }

    /// The rows stay the same view when one comes or goes, and the question after a row is
    /// another: the focus there starts on Cancel, never on the button the row's name gave it.
    #[test]
    fn the_menu_drawn_again_keeps_the_focus_and_the_question_starts_fresh() {
        let page = |page, update| build(Theme::default(), false, true, page, ([true; 5], update));
        let reboot = Choice::Logind(Action::Reboot);
        let row = |menu: &Menu| {
            let found = menu.acts.iter().find(|(_, act)| *act == Act::Ask(reboot));
            found.map(|(row, _)| *row)
        };
        let (mut before, old) = page(Page::Actions, false);
        before.set_key(Ui::ROOT, tr("Power"));
        before.set_focus(row(&old));
        let (mut after, new) = page(Page::Actions, true);
        after.carry(&before);
        assert_eq!(after.focus(), row(&new));

        let (mut question, asked) = page(Page::Confirm(reboot), false);
        let cancel = question.focus();
        assert_eq!(cancel, asked.acts.first().map(|(cancel, _)| *cancel));
        question.carry(&before);
        assert_eq!(question.focus(), cancel);
    }

    #[test]
    fn restart_to_update_stands_after_restart_only_while_an_update_is_downloaded() {
        let rows = |update| {
            let (_, menu) = build(
                Theme::default(),
                false,
                true,
                Page::Actions,
                ([true; 5], update),
            );
            menu.acts.iter().map(|(_, act)| *act).collect::<Vec<Act>>()
        };
        assert!(!rows(false).contains(&Act::Ask(Choice::Update)));
        let with = rows(true);
        let restart = with
            .iter()
            .position(|act| *act == Act::Ask(Choice::Logind(Action::Reboot)));
        let update = with.iter().position(|act| *act == Act::Ask(Choice::Update));
        assert_eq!(update, restart.map(|at| at + 1));
    }
}
