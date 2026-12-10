//! The lock's screen (doc_lock_and_prompts.md, LP3, LP6): it drives the [`Machine`] from logind's
//! reports, the compositor's session lock and the password field, and carries out the actions
//! the machine returns. The binary hands it Sal's `Shell` through [`Compositor`]; the tests hand
//! it a fake, so every path between an event and an action runs without a display.
//!
//! The first lock surface asked of each lock carries the card of `card.rs`, the seal, the user,
//! the password field and the power actions, under the time and the date; the others show the
//! time and the date (LP6). The field's text leaves it only at the helper's prompt, as a borrow
//! copied byte by byte into the attempt's zeroising [`Secret`], and the field is cleared in the
//! same turn (LP1, LP8).
//!
//! A refused `Shell::lock`, the compositor offering no `ext_session_lock_manager_v1`, is the
//! compositor's `finished`: the hint stays set and the lock asks again after [`RETRY`], logged
//! once until a lock holds (LP3).
//!
//! After a submission the field takes input again only once the attempt has ended and
//! [`FLOOR`] has passed since the submission, whatever the helper answered (LP6, amended
//! 2026-11-25). An attempt the helper leaves unanswered ends after [`ATTEMPT_LIMIT`], as an end
//! of stream (LP10).
//!
//! [`RETRY`]: crate::state::RETRY

use std::path::PathBuf;
use std::time::{Duration, Instant};

use athanor_auth::{Refusal, Secret};
use athanor_sal::{is_invisible_format, Kind, Priority, TextStyle, Ui, WidgetId};
use athanor_style::sal::{font, size};
use athanor_trust_state::Badge;
use tokio::sync::mpsc::UnboundedSender;

use crate::card::{self, Card, Click, Face};
#[cfg(test)]
use crate::card::{NOTICE_CHARS, NOTICE_LINES};
use crate::i18n::{self, tr};
use crate::logind::{Call, Power, Report};
use crate::look;
use crate::state::{Action, Event, Machine, Notice, Outcome, State, Surface};
use crate::unlock::{Attempt, Watch};

/// The field's accessible name.
pub const PASSWORD: &str = "Password";
/// A refusal without PAM's text (LP6).
pub const WRONG_PASSWORD: &str = "Wrong password";
/// An attempt that ended without a verdict (LP10).
pub const TRY_AGAIN: &str = "Authentication failed, try again";
/// The most characters the notice shows, in pieces of at most `NOTICE_CHARS`.
const NOTICE_MOST: usize = 160;
const NOTICE_PIECE: usize = 40;
/// The least time the field stays insensitive after a submission (LP6, amended 2026-11-25).
pub const FLOOR: Duration = Duration::from_secs(2);
/// The most an attempt waits for the helper: a little over its unit's `TimeoutStartSec=300`,
/// after which systemd has stopped it.
pub const ATTEMPT_LIMIT: Duration = Duration::from_secs(310);

/// What the screen asks of Sal's `Shell`.
pub trait Compositor {
    /// The caller's key for one lock surface.
    type Surface: Copy + Eq;
    /// `Shell::lock`.
    fn lock(&mut self) -> Result<(), String>;
    /// `Shell::unlock`.
    fn unlock(&mut self) -> Result<(), String>;
    /// `Shell::fail`.
    fn fail(&mut self, error: String);
    /// The widgets of `surface`, if it exists.
    fn ui(&self, surface: Self::Surface) -> Option<&Ui>;
    /// The widgets of `surface`, mutably, if it exists.
    fn ui_mut(&mut self, surface: Self::Surface) -> Option<&mut Ui>;
}

/// The widgets of one lock surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widgets {
    /// The label of the time.
    pub time: WidgetId,
    /// The label of the date.
    pub date: WidgetId,
    /// The end of the top line, where the card's seal goes.
    pub top_end: WidgetId,
    /// The card, on the first surface of a lock.
    pub card: Option<Card>,
}

/// The time and the date as the lock shows them, in the thread's time locale
/// (`athanor_i18n::use_time_locale`).
pub struct Clock {
    hours24: bool,
}

impl Clock {
    /// The locale decides between 12 and 24 hours, as the bar's clock does when the user chose
    /// neither: a locale whose time format shows no PM marker counts 24 hours.
    pub fn new() -> Clock {
        let one_pm = glib::DateTime::from_utc(2000, 1, 1, 13, 0, 0.0).ok();
        let format = |pattern| {
            one_pm
                .as_ref()
                .and_then(|time| time.format(pattern).ok())
                .map(|text| text.to_string())
                .unwrap_or_default()
        };
        let (time, pm) = (format("%X"), format("%p"));
        Clock {
            hours24: pm.is_empty() || !time.contains(&pm),
        }
    }

    /// The time and the date now, as the greeter formats them, or `None` when the local time
    /// cannot be read.
    pub fn texts(&self) -> Option<(String, String)> {
        let now = glib::DateTime::now_local().ok()?;
        let time = now.format(if self.hours24 { "%H:%M" } else { "%-I:%M %p" });
        Some((
            time.ok()?.to_string(),
            now.format("%A %-d %B").ok()?.to_string(),
        ))
    }

    /// When the minute changes, from `now`.
    pub fn next_minute(now: Instant) -> Option<Instant> {
        let second = glib::DateTime::now_local().ok()?.seconds();
        let left = (60.0 - second).clamp(0.05, 60.0);
        now.checked_add(Duration::from_secs_f64(left))
    }
}

impl Default for Clock {
    fn default() -> Self {
        Clock::new()
    }
}

/// The widgets of a lock surface in `face`'s look: the top line, the time in the display step
/// and the date in the body step, and, with `card`'s badge and layout, the card of the first
/// surface of a lock, its field insensitive until the compositor confirms the lock.
pub fn lock_ui(
    face: &Face,
    card: Option<(Badge, Option<&str>)>,
    texts: Option<&(String, String)>,
) -> (Ui, Widgets) {
    let mut ui = Ui::new(&tr("Screen locked"), look::theme(face.variant), i18n::is_rtl());
    let top = ui.add(Ui::ROOT, Kind::CenterBox);
    ui.inline(top, [0.0, 0.0]);
    ui.inline(top, [0.0, 0.0]);
    let top_end = ui.inline(top, [0.0, 0.0]);
    let (time, date) = texts.map_or(("", ""), |(time, date)| (time.as_str(), date.as_str()));
    let time = card::centred(&mut ui, Ui::ROOT, Kind::Label(time.to_owned()));
    ui.set_text_style(
        time,
        TextStyle {
            features: vec![digits()],
            ..card::style(size::DISPLAY)
        },
    );
    let date = card::centred(&mut ui, Ui::ROOT, Kind::Label(date.to_owned()));
    ui.set_text_style(date, card::style(size::BODY));
    let card = card.map(|(badge, layout)| card::add_card(&mut ui, top_end, face, badge, layout));
    ui.layout();
    (
        ui,
        Widgets {
            time,
            date,
            top_end,
            card,
        },
    )
}

/// Calmo's figures for the clock, `tnum`: digits of one width, so the time does not move.
fn digits() -> [u8; 4] {
    let mut tag = [b' '; 4];
    for (slot, byte) in tag.iter_mut().zip(font::FEATURES.bytes()) {
        *slot = byte;
    }
    tag
}

/// One lock surface: the compositor's key, the machine's, and its widgets.
struct Shown<S> {
    surface: S,
    key: Surface,
    widgets: Widgets,
}

/// The lock's state beside the machine's: the surfaces, the attempt, the retry and the field.
pub struct Screen<S> {
    machine: Option<Machine>,
    face: Face,
    /// The badge the trust state backed when last asked; nothing until it answers.
    badge: Badge,
    /// The active layout's name, from the compositor.
    layout: Option<String>,
    /// The power action whose question is shown.
    asking: Option<Power>,
    calls: UnboundedSender<Call>,
    watch: Watch,
    /// The helper's socket, `unlock::SOCKET` outside the tests.
    socket: PathBuf,
    clock: Clock,
    /// The widgets of the surface `lock_surface` built last, until `opened` names it.
    built: Option<Widgets>,
    shown: Vec<Shown<S>>,
    next_key: Surface,
    attempt: Option<Attempt>,
    /// What the last refusal said, for `Notice::Refused`.
    refusal: Refusal,
    /// When `RetryDue` is due; cleared by `CancelRetry`.
    retry: Option<Instant>,
    /// The deadline handed to the event source last.
    woken_at: Option<Instant>,
    /// When the clock's minute changes next, while a surface is shown.
    tick: Option<Instant>,
    /// When the field may take input again after the last submission.
    floor: Option<Instant>,
    /// The machine gave the field back before `floor`: it waits for it.
    held: bool,
    /// Whether the field takes input, as the machine last set it.
    sensitive: bool,
    /// When the attempt in flight is given up.
    deadline: Option<Instant>,
    /// The notice's text, which follows the field to another surface.
    notice: String,
    /// A refused lock was logged since the last lock that held.
    refused_logged: bool,
}

impl<S: Copy + Eq> Screen<S> {
    /// A screen with no lock held, sending its requests to logind on `calls`.
    pub fn new(calls: UnboundedSender<Call>, watch: Watch, socket: PathBuf, face: Face) -> Self {
        Screen {
            machine: None,
            face,
            badge: Badge::Attention,
            layout: None,
            asking: None,
            calls,
            watch,
            socket,
            clock: Clock::new(),
            built: None,
            shown: Vec::new(),
            next_key: 0,
            attempt: None,
            refusal: Refusal::WrongPassword,
            retry: None,
            woken_at: None,
            tick: None,
            floor: None,
            held: false,
            sensitive: false,
            deadline: None,
            notice: String::new(),
            refused_logged: false,
        }
    }

    /// The machine's state, `None` before logind's first report.
    pub fn machine(&self) -> Option<&Machine> {
        self.machine.as_ref()
    }

    /// A report of the logind thread.
    pub fn report<C: Compositor<Surface = S>>(&mut self, shell: &mut C, report: Report) {
        match report {
            Report::Ready { locked_hint } if self.machine.is_none() => {
                let (machine, actions) = Machine::start(locked_hint);
                self.machine = Some(machine);
                self.apply(shell, actions);
            }
            Report::Ready { .. } => shell.fail("logind: a second Ready".into()),
            Report::Event(event) => self.handle(shell, event),
            Report::PowerRefused(power) => self.show_notice(shell, &card::refused(power)),
            Report::Seal(badge) => {
                self.badge = badge;
                if let Some((surface, card)) = self.card() {
                    if let Some(ui) = shell.ui_mut(surface) {
                        card::show_seal(ui, &card, &self.face, badge);
                        ui.layout();
                    }
                }
            }
        }
    }

    /// The active layout changed (`Application::layout_changed`): the chip names it.
    pub fn layout_changed<C: Compositor<Surface = S>>(&mut self, shell: &mut C, name: Option<String>) {
        self.layout = name;
        if let Some((surface, card)) = self.card() {
            if let Some(ui) = shell.ui_mut(surface) {
                card::show_layout(ui, &card, self.layout.as_deref());
                ui.layout();
            }
        }
    }

    /// A button of the card (`Event::Clicked`): Suspend acts, Restart and Power Off ask first,
    /// and only while the lock holds.
    pub fn clicked<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S, widget: WidgetId) {
        let Some((at, card)) = self.card().filter(|(at, _)| *at == surface) else {
            return;
        };
        if self.machine.as_ref().map(Machine::state) != Some(State::Locked) {
            return;
        }
        let asking = match card.click(widget, self.asking) {
            None => return,
            Some(Click::Ask(power)) => Some(power),
            Some(Click::Cancel) => None,
            Some(Click::Act(power)) => {
                if self.calls.send(Call::Power(power)).is_err() {
                    return shell.fail("the logind thread has ended".into());
                }
                None
            }
        };
        self.asking = asking;
        if let Some(ui) = shell.ui_mut(at) {
            card::show_power(ui, &card, asking);
            ui.layout();
        }
    }

    /// The widgets for a new lock surface (`Application::lock_surface`); `opened` follows with
    /// its key. The first surface of a lock, or the first after the one with the field left,
    /// carries the field.
    pub fn lock_surface(&mut self) -> Ui {
        let card = !self.shown.iter().any(|s| s.widgets.card.is_some());
        let card = card.then_some((self.badge, self.layout.as_deref()));
        let (ui, widgets) = lock_ui(&self.face, card, self.clock.texts().as_ref());
        self.built = Some(widgets);
        ui
    }

    /// The surface `lock_surface` built last opened as `surface` (`Application::output_changed`,
    /// which also follows a surface's output later, and then does nothing).
    pub fn opened<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S) {
        if self.shown.iter().any(|s| s.surface == surface) {
            return;
        }
        let Some(widgets) = self.built.take() else {
            return;
        };
        let key = self.next_key;
        self.next_key = self.next_key.wrapping_add(1);
        self.shown.push(Shown {
            surface,
            key,
            widgets,
        });
        self.handle(shell, Event::SurfaceAdded(key));
        // A field made while the lock holds takes input at once, unless the floor holds it.
        let locked = self.machine.as_ref().map(Machine::state) == Some(State::Locked);
        if locked && self.sensitive && !self.held {
            self.field_sensitive(shell, true);
        }
    }

    /// A lock surface closed with its output (`Application::closed`). When it carried the
    /// field, the first surface left takes the field and the notice, in the state they had.
    pub fn closed<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S) {
        let Some(at) = self.shown.iter().position(|s| s.surface == surface) else {
            return;
        };
        let gone = self.shown.remove(at);
        if gone.widgets.card.is_some() {
            self.asking = None;
            if let Some(first) = self.shown.first_mut() {
                if let Some(ui) = shell.ui_mut(first.surface) {
                    let layout = self.layout.as_deref();
                    let top_end = first.widgets.top_end;
                    let card = card::add_card(ui, top_end, &self.face, self.badge, layout);
                    first.widgets.card = Some(card);
                    ui.layout();
                }
            }
            let notice = std::mem::take(&mut self.notice);
            self.show_notice(shell, &notice);
            self.field_sensitive(shell, self.sensitive && !self.held);
        }
        self.handle(shell, Event::SurfaceRemoved(gone.key));
    }

    /// The first frame of a lock surface was committed (`Application::drawn`).
    pub fn drawn<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S) {
        if let Some(key) = self.key(surface) {
            self.handle(shell, Event::Presented(key));
        }
    }

    /// `Application::locked`.
    pub fn locked<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        self.refused_logged = false;
        self.handle(shell, Event::Locked);
        // For a screen reader, once the lock holds (LP6).
        if let Some((surface, _)) = self.card() {
            if let Some(ui) = shell.ui_mut(surface) {
                ui.announce(&tr("Screen locked"), Priority::Polite);
            }
        }
    }

    /// `Application::finished`: the driver has answered it and closed the lock surfaces.
    pub fn finished<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        self.shown.clear();
        // The next lock's field takes input only once that lock holds.
        self.sensitive = false;
        self.held = false;
        let asked = State::Locking { waiting: false };
        if self.machine.as_ref().map(Machine::state) == Some(asked) {
            self.log_refused("the compositor refused the session lock");
        }
        self.handle(shell, Event::Finished);
    }

    /// Enter in the password field (`Event::Activated`).
    pub fn activated<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        surface: S,
        widget: WidgetId,
    ) {
        // An insensitive field submits nothing, whatever the toolkit lets through: the floor
        // holds here as well as in Sal.
        if !self.sensitive || self.held {
            return;
        }
        if self.field().is_some_and(|field| field == (surface, widget)) {
            self.handle(shell, Event::Submit);
        }
    }

    /// After each turn of the loop: the attempt's lines and deadline, the retry, the field's
    /// floor, the clock, and the next wake-up. `now` is the monotonic clock.
    pub fn turn<C: Compositor<Surface = S>>(&mut self, shell: &mut C, now: Instant) {
        self.step(shell);
        if self.deadline.is_some_and(|at| at <= now) {
            self.give_up(shell);
        }
        if self.retry.is_some_and(|at| at <= now) {
            self.retry = None;
            self.handle(shell, Event::RetryDue);
        }
        if self.held && self.floor.is_none_or(|at| at <= now) {
            self.held = false;
            self.field_sensitive(shell, true);
        }
        self.show_time(shell);
        // Kept until it passes: a tick computed anew at each turn is never the one armed, and
        // each arming wakes the loop again.
        if self.shown.is_empty() {
            self.tick = None;
        } else if self.tick.is_none_or(|at| at <= now) {
            self.tick = Clock::next_minute(now);
        }
        let floor = self.floor.filter(|_| self.held);
        let deadline = self.deadline.filter(|_| self.attempt.is_some());
        let wake = [self.retry, self.tick, floor, deadline]
            .into_iter()
            .flatten()
            .min();
        if wake != self.woken_at {
            self.woken_at = wake;
            self.watch.wake_at(wake);
        }
    }

    fn key(&self, surface: S) -> Option<Surface> {
        self.shown
            .iter()
            .find(|s| s.surface == surface)
            .map(|s| s.key)
    }

    /// The card's surface and widgets.
    fn card(&self) -> Option<(S, Card)> {
        self.shown
            .iter()
            .find_map(|s| s.widgets.card.map(|card| (s.surface, card)))
    }

    /// The field's surface and widget.
    fn field(&self) -> Option<(S, WidgetId)> {
        self.card().map(|(surface, card)| (surface, card.field))
    }

    fn handle<C: Compositor<Surface = S>>(&mut self, shell: &mut C, event: Event) {
        let Some(machine) = &mut self.machine else {
            return;
        };
        let actions = machine.handle(event);
        self.apply(shell, actions);
    }

    /// Carries out `actions` in order. A failure ends the run and the actions after it: an
    /// `Unlock` that fails never clears the hint, so the next instance locks again (LP10).
    fn apply<C: Compositor<Surface = S>>(&mut self, shell: &mut C, actions: Vec<Action>) {
        for action in actions {
            if let Err(error) = self.act(shell, action) {
                return shell.fail(error);
            }
        }
    }

    fn act<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        action: Action,
    ) -> Result<(), String> {
        if let Some(call) = Call::of(action) {
            return self
                .calls
                .send(call)
                .map_err(|_| "the logind thread has ended".to_owned());
        }
        match action {
            Action::Lock => match shell.lock() {
                // Each lock shows the trust state as it is now (LP6): what the last lock was
                // told backs nothing until this one's answer.
                Ok(()) => {
                    self.badge = Badge::Attention;
                    self.calls
                        .send(Call::AskSeal)
                        .map_err(|_| "the logind thread has ended".to_owned())?;
                }
                Err(error) => {
                    self.log_refused(&error);
                    self.handle(shell, Event::Finished);
                }
            },
            Action::Unlock => {
                shell.unlock()?;
                self.shown.clear();
                self.asking = None;
                self.held = false;
                self.sensitive = false;
            }
            Action::ArmRetry(after) => {
                self.retry = Some(
                    Instant::now()
                        .checked_add(after)
                        .ok_or("the retry is past the clock's range")?,
                );
            }
            Action::CancelRetry => self.retry = None,
            Action::StartTransaction { attempt } => {
                let now = Instant::now();
                let past = "the attempt's timing is past the clock's range";
                self.floor = Some(now.checked_add(FLOOR).ok_or(past)?);
                self.deadline = Some(now.checked_add(ATTEMPT_LIMIT).ok_or(past)?);
                self.start(shell, attempt);
            }
            Action::ClearField => {
                self.clear_field(shell);
                self.show_notice(shell, "");
            }
            Action::FieldSensitive(sensitive) => {
                self.sensitive = sensitive;
                // Given back before the floor, the field waits for it (`turn`).
                self.held = sensitive && self.floor.is_some_and(|at| at > Instant::now());
                if !self.held {
                    self.field_sensitive(shell, sensitive);
                }
            }
            Action::Show(Notice::Refused) => {
                let text = match &self.refusal {
                    Refusal::Pam(text) => text.clone(),
                    Refusal::WrongPassword => tr("Wrong password"),
                };
                self.show_notice(shell, &text);
            }
            Action::Show(Notice::TryAgain) => {
                self.show_notice(shell, &tr("Authentication failed, try again"));
            }
            Action::Fail(fatal) => return Err(format!("logind: {fatal:?}")),
            Action::SetLockedHint(_) | Action::TakeInhibitor | Action::ReleaseInhibitor => {}
        }
        Ok(())
    }

    /// Connects to the helper for `attempt`; a helper that cannot be reached ends it at once,
    /// as an end of stream (LP10).
    fn start<C: Compositor<Surface = S>>(&mut self, shell: &mut C, attempt: u32) {
        let started = Attempt::connect(&self.socket, attempt)
            .and_then(|started| self.watch.socket(&started).map(|()| started));
        match started {
            Ok(started) => self.attempt = Some(started),
            Err(error) => {
                eprintln!("<3>athanor-lock: cannot reach athanor-unlockd: {error}");
                self.deadline = None;
                self.handle(
                    shell,
                    Event::Outcome {
                        attempt,
                        outcome: Outcome::EndOfStream,
                    },
                );
            }
        }
    }

    /// Gives up the attempt in flight, which the helper left unanswered past its deadline: the
    /// connection closes, and the attempt ends as an end of stream (LP10).
    fn give_up<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        self.deadline = None;
        let Some(attempt) = self.attempt.take() else {
            return;
        };
        let attempt = attempt.attempt();
        eprintln!(
            "<4>athanor-lock: athanor-unlockd left attempt {attempt} unanswered; giving it up"
        );
        self.watch.release(attempt);
        self.handle(
            shell,
            Event::Outcome {
                attempt,
                outcome: Outcome::EndOfStream,
            },
        );
    }

    /// Reads the attempt's lines. At the helper's prompt the field's text goes into the
    /// attempt's `Secret`, and the field is cleared at once.
    fn step<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        let field = self.field();
        let Some(attempt) = &mut self.attempt else {
            return;
        };
        let mut answered = false;
        let ended = attempt.step(|secret| {
            answered = true;
            if let Some((surface, id)) = field {
                if let Some(text) = shell.ui(surface).and_then(|ui| ui.password_text(id)) {
                    fill(secret, text);
                }
            }
        });
        if answered {
            self.clear_field(shell);
        }
        let Some(ended) = ended else {
            return;
        };
        self.attempt = None;
        self.deadline = None;
        self.watch.release(ended.attempt);
        self.refusal = ended.refusal;
        self.handle(
            shell,
            Event::Outcome {
                attempt: ended.attempt,
                outcome: ended.outcome,
            },
        );
    }

    fn clear_field<C: Compositor<Surface = S>>(&self, shell: &mut C) {
        if let Some((surface, id)) = self.field() {
            if let Some(ui) = shell.ui_mut(surface) {
                ui.set_field_text(id, "");
            }
        }
    }

    fn field_sensitive<C: Compositor<Surface = S>>(&self, shell: &mut C, sensitive: bool) {
        if let Some((surface, id)) = self.field() {
            if let Some(ui) = shell.ui_mut(surface) {
                ui.set_sensitive(id, sensitive);
                if sensitive {
                    ui.set_focus(Some(id));
                }
            }
        }
    }

    fn show_notice<C: Compositor<Surface = S>>(&mut self, shell: &mut C, text: &str) {
        text.clone_into(&mut self.notice);
        if let Some((surface, card)) = self.card() {
            set_label(shell, surface, card.notice, &bounded(text));
        }
    }

    /// The time and the date on every lock surface, changed only when the minute did.
    fn show_time<C: Compositor<Surface = S>>(&self, shell: &mut C) {
        if self.shown.is_empty() {
            return;
        }
        let Some((time, date)) = self.clock.texts() else {
            return;
        };
        for shown in &self.shown {
            set_label(shell, shown.surface, shown.widgets.time, &time);
            set_label(shell, shown.surface, shown.widgets.date, &date);
        }
    }

    fn log_refused(&mut self, why: &str) {
        if !self.refused_logged {
            self.refused_logged = true;
            eprintln!("<3>athanor-lock: {why}; asking again every second");
        }
    }
}

/// `text` as the notice can lay it out within the output: a label never breaks inside a word,
/// so a word longer than a line is cut into pieces of a line, and the text is cut at the
/// notice's lines, with an ellipsis. Control characters other than white space, and the
/// invisible format and bidirectional characters Sal keeps out of a field, are dropped: they
/// would change how the text reads without being seen. PAM's own sentences pass unchanged.
fn bounded(text: &str) -> String {
    let shown: String = text
        .chars()
        .filter(|&c| c.is_whitespace() || !(c.is_control() || is_invisible_format(c)))
        .collect();
    let mut out = String::new();
    let mut count: usize = 0;
    for word in shown.split_whitespace() {
        let chars: Vec<char> = word.chars().collect();
        for piece in chars.chunks(NOTICE_PIECE) {
            // The piece, a space before it and room for the ellipsis.
            count = count.saturating_add(piece.len()).saturating_add(1);
            if count >= NOTICE_MOST {
                out.push('\u{2026}');
                return out;
            }
            if !out.is_empty() {
                out.push(' ');
            }
            out.extend(piece);
        }
    }
    out
}

/// Copies the field's text into the attempt's buffer, byte by byte, with no copy of its own. A
/// text past the buffer fills it whole, and the helper's protocol refuses an answer that long,
/// so nothing is ever sent cut short.
fn fill(secret: &mut Secret, text: &str) {
    for &byte in text.as_bytes() {
        if secret.try_push(byte).is_err() {
            break;
        }
    }
}

/// Sets the text of label `id` of `surface`, and lays it out again, only when it changed.
fn set_label<C: Compositor>(shell: &mut C, surface: C::Surface, id: WidgetId, text: &str) {
    let same = shell
        .ui(surface)
        .is_some_and(|ui| matches!(&ui.widget(id).kind, Kind::Label(now) if now == text));
    if same {
        return;
    }
    if let Some(ui) = shell.ui_mut(surface) {
        ui.set_text(id, text);
        ui.layout();
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};

    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    use super::*;
    use crate::state::{Fatal, RETRY};
    use crate::unlock::Source;

    /// Sal's `Shell` as far as the screen sees it.
    #[derive(Default)]
    struct Fake {
        uis: Vec<(u32, Ui)>,
        locks: u32,
        refuse_lock: bool,
        unlocks: u32,
        refuse_unlock: bool,
        failed: Option<String>,
    }

    impl Compositor for Fake {
        type Surface = u32;

        fn lock(&mut self) -> Result<(), String> {
            if self.refuse_lock {
                return Err("no session lock".into());
            }
            self.locks += 1;
            Ok(())
        }

        fn unlock(&mut self) -> Result<(), String> {
            if self.refuse_unlock {
                return Err("the session lock is not answered yet".into());
            }
            self.unlocks += 1;
            self.uis.clear();
            Ok(())
        }

        fn fail(&mut self, error: String) {
            self.failed.get_or_insert(error);
        }

        fn ui(&self, surface: u32) -> Option<&Ui> {
            self.uis
                .iter()
                .find(|(s, _)| *s == surface)
                .map(|(_, ui)| ui)
        }

        fn ui_mut(&mut self, surface: u32) -> Option<&mut Ui> {
            self.uis
                .iter_mut()
                .find(|(s, _)| *s == surface)
                .map(|(_, ui)| ui)
        }
    }

    struct Rig {
        screen: Screen<u32>,
        shell: Fake,
        calls: UnboundedReceiver<Call>,
        _source: Source,
    }

    impl Rig {
        fn new(socket: PathBuf) -> Rig {
            let (calls, called) = unbounded_channel();
            let (source, _ping, watch) = Source::new().expect("source");
            Rig {
                screen: Screen::new(calls, watch, socket, face()),
                shell: Fake::default(),
                calls: called,
                _source: source,
            }
        }

        /// The calls to logind so far.
        fn calls(&mut self) -> Vec<Call> {
            std::iter::from_fn(|| self.calls.try_recv().ok()).collect()
        }

        fn report(&mut self, report: Report) {
            self.screen.report(&mut self.shell, report);
        }

        /// What Sal does for each output once a lock is asked for: a surface built and opened.
        fn open(&mut self, surface: u32) {
            let ui = self.screen.lock_surface();
            self.shell.uis.push((surface, ui));
            self.screen.opened(&mut self.shell, surface);
        }

        /// Locked on two outputs, 1 and 2.
        fn locked(socket: PathBuf) -> Rig {
            let mut rig = Rig::new(socket);
            rig.report(Report::Ready { locked_hint: false });
            rig.report(Report::Event(Event::Lock));
            rig.open(1);
            rig.open(2);
            rig.screen.locked(&mut rig.shell);
            rig.calls();
            rig
        }

        fn field(&self) -> (u32, WidgetId) {
            self.screen.field().expect("a field")
        }

        fn notice(&self) -> String {
            let (surface, card) = self.screen.card().expect("a card");
            match &self.shell.ui(surface).expect("ui").widget(card.notice).kind {
                Kind::Label(text) => text.clone(),
                _ => panic!("the notice is no label"),
            }
        }

        fn type_and_submit(&mut self, password: &str) {
            let (surface, field) = self.field();
            let ui = self.shell.ui_mut(surface).expect("ui");
            ui.set_field_text(field, password);
            self.screen.activated(&mut self.shell, surface, field);
        }

        /// A turn once the field's floor has passed.
        fn after_floor(&mut self) {
            self.screen.turn(&mut self.shell, Instant::now() + FLOOR);
        }

        /// Turns until no attempt is in flight.
        fn until_answered(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while self.screen.attempt.is_some() {
                assert!(Instant::now() < deadline, "the helper never answered");
                self.screen.turn(&mut self.shell, Instant::now());
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// A helper on a socket of its own that answers one attempt with `verdict` after the
    /// password, and returns what the lock wrote.
    fn helper(verdict: &'static [u8]) -> (PathBuf, std::thread::JoinHandle<Vec<String>>) {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-lock-screen-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("unlockd.socket");
        let listener = UnixListener::bind(&path).expect("bind");
        let served = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut lines = BufReader::new(stream.try_clone().expect("clone"));
            let mut read = Vec::new();
            let mut line = String::new();
            lines.read_line(&mut line).expect("selector");
            read.push(line.clone());
            stream
                .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
                .expect("prompt");
            line.clear();
            lines.read_line(&mut line).expect("password");
            read.push(line);
            stream.write_all(verdict).expect("verdict");
            read
        });
        (path, served)
    }

    fn unreachable() -> PathBuf {
        Path::new("/nonexistent/athanor-lock/unlockd.socket").to_owned()
    }

    #[test]
    fn the_first_surface_of_a_lock_carries_the_field_and_the_others_the_time() {
        let rig = Rig::locked(unreachable());
        let fields: Vec<_> = rig
            .screen
            .shown
            .iter()
            .map(|s| (s.surface, s.widgets.card.is_some()))
            .collect();
        assert_eq!(fields, [(1, true), (2, false)]);
        assert_eq!(rig.shell.locks, 1);
    }

    #[test]
    fn the_field_takes_input_once_locked() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Ready { locked_hint: false });
        rig.report(Report::Event(Event::Lock));
        rig.open(1);
        let (surface, field) = rig.field();
        let ui = rig.shell.ui(surface).expect("ui");
        assert!(!ui.is_sensitive(field), "no input before locked");
        rig.screen.locked(&mut rig.shell);
        let ui = rig.shell.ui(surface).expect("ui");
        assert!(ui.is_sensitive(field));
        assert_eq!(ui.focus(), Some(field), "the field is focused at lock");
    }

    #[test]
    fn a_start_with_the_hint_set_locks_at_once() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Ready { locked_hint: true });
        assert_eq!(rig.shell.locks, 1);
        assert_eq!(
            rig.calls(),
            [Call::TakeInhibitor, Call::SetLockedHint(true), Call::AskSeal]
        );
    }

    #[test]
    fn a_lock_the_shell_refuses_keeps_the_hint_and_asks_again_after_a_second() {
        let mut rig = Rig::new(unreachable());
        rig.shell.refuse_lock = true;
        rig.report(Report::Ready { locked_hint: true });
        assert_eq!(rig.shell.failed, None, "a missing global is no failure");
        assert_eq!(
            rig.calls(),
            [Call::TakeInhibitor, Call::SetLockedHint(true)]
        );
        let now = Instant::now();
        rig.screen.turn(&mut rig.shell, now);
        assert_eq!(rig.calls(), Vec::<Call>::new(), "not before the second");
        rig.shell.refuse_lock = false;
        rig.screen.turn(&mut rig.shell, now + RETRY);
        assert_eq!(
            rig.calls(),
            [Call::SetLockedHint(true), Call::AskSeal],
            "the hint again, and the seal of the lock that holds"
        );
        assert_eq!(rig.shell.locks, 1, "asked again");
    }

    #[test]
    fn a_refusal_shows_pams_text_and_gives_the_field_back_empty() {
        let (socket, served) = helper(b"PAM_ERROR_MSG The account is locked\nFAILURE\n");
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        let (surface, field) = rig.field();
        assert!(!rig.shell.ui(surface).expect("ui").is_sensitive(field));
        rig.until_answered();
        assert_eq!(
            served.join().expect("helper"),
            ["athanor-lock\n", "hunter2\n"]
        );
        assert_eq!(rig.notice(), "The account is locked");
        let ui = rig.shell.ui(surface).expect("ui");
        assert_eq!(ui.password_text(field), Some(""), "the field is cleared");
        assert!(
            !ui.is_sensitive(field),
            "a lockout's answer waits for the floor"
        );
        rig.after_floor();
        let ui = rig.shell.ui(surface).expect("ui");
        assert!(ui.is_sensitive(field));
        assert_eq!(ui.focus(), Some(field));
        assert_eq!(rig.shell.unlocks, 0);
        assert_eq!(rig.calls(), Vec::<Call>::new());
    }

    #[test]
    fn enter_during_the_floor_submits_nothing() {
        let (socket, served) = helper(b"FAILURE\n");
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.until_answered();
        served.join().expect("helper");
        let refused = rig.notice();
        // The helper is gone: an attempt started now would end as unreachable, with its notice.
        rig.type_and_submit("hunter3");
        assert!(rig.screen.attempt.is_none(), "no attempt while held");
        assert_eq!(rig.notice(), refused, "no attempt while held");
        assert_eq!(rig.screen.machine.as_ref().map(Machine::state), Some(State::Locked));
        rig.after_floor();
        let (surface, field) = rig.field();
        assert!(rig.shell.ui(surface).expect("ui").is_sensitive(field));
    }

    #[test]
    fn a_refusal_without_text_is_wrong_password() {
        let (socket, served) = helper(b"FAILURE\n");
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.until_answered();
        served.join().expect("helper");
        assert_eq!(rig.notice(), WRONG_PASSWORD);
    }

    #[test]
    fn the_helpers_success_unlocks_and_clears_the_hint() {
        let (socket, served) = helper(b"SUCCESS\n");
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.until_answered();
        served.join().expect("helper");
        assert_eq!(rig.shell.unlocks, 1);
        assert_eq!(rig.calls(), [Call::SetLockedHint(false)]);
        assert!(rig.screen.shown.is_empty());
        assert_eq!(rig.shell.failed, None);
    }

    #[test]
    fn a_helper_out_of_reach_is_try_again() {
        let mut rig = Rig::locked(unreachable());
        rig.type_and_submit("hunter2");
        assert_eq!(rig.notice(), TRY_AGAIN);
        let (surface, field) = rig.field();
        let ui = rig.shell.ui(surface).expect("ui");
        assert_eq!(ui.password_text(field), Some(""));
        assert!(
            !ui.is_sensitive(field),
            "an answer at once waits for the floor"
        );
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert!(!rig.shell.ui(surface).expect("ui").is_sensitive(field));
        rig.after_floor();
        assert!(rig.shell.ui(surface).expect("ui").is_sensitive(field));
        assert_eq!(rig.shell.unlocks, 0);
    }

    #[test]
    fn a_stream_that_ends_without_a_verdict_is_try_again_after_the_floor() {
        let (socket, served) = helper(b"");
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.until_answered();
        served.join().expect("helper");
        assert_eq!(rig.notice(), TRY_AGAIN);
        let (surface, field) = rig.field();
        assert!(!rig.shell.ui(surface).expect("ui").is_sensitive(field));
        rig.after_floor();
        assert!(rig.shell.ui(surface).expect("ui").is_sensitive(field));
    }

    #[test]
    fn an_attempt_the_helper_never_answers_is_given_up_at_its_deadline() {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-lock-silent-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let socket = dir.join("unlockd.socket");
        // Listening, never accepting: the connection waits in the backlog, unanswered.
        let _listener = UnixListener::bind(&socket).expect("bind");
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        let now = Instant::now();
        rig.screen.turn(&mut rig.shell, now);
        assert!(rig.screen.attempt.is_some());
        let (surface, field) = rig.field();
        assert!(!rig.shell.ui(surface).expect("ui").is_sensitive(field));
        rig.screen.turn(&mut rig.shell, now + ATTEMPT_LIMIT);
        assert!(rig.screen.attempt.is_none(), "given up");
        assert_eq!(rig.notice(), TRY_AGAIN);
        assert!(rig.shell.ui(surface).expect("ui").is_sensitive(field));
        assert_eq!(rig.shell.unlocks, 0);
    }

    #[test]
    fn two_turns_in_the_same_minute_arm_the_watch_once() {
        let mut rig = Rig::locked(unreachable());
        let now = Instant::now();
        rig.screen.turn(&mut rig.shell, now);
        let armed = rig.screen.woken_at;
        assert!(armed.is_some(), "the minute is armed");
        rig.screen
            .turn(&mut rig.shell, now + Duration::from_millis(1));
        assert_eq!(rig.screen.woken_at, armed, "not armed again");
    }

    #[test]
    fn the_field_follows_to_the_first_surface_left_when_its_output_goes() {
        let mut rig = Rig::locked(unreachable());
        rig.type_and_submit("hunter2");
        assert_eq!(rig.field().0, 1);
        rig.shell.uis.retain(|(surface, _)| *surface != 1);
        rig.screen.closed(&mut rig.shell, 1);
        let (surface, field) = rig.field();
        assert_eq!(surface, 2, "the field is on the second output");
        assert_eq!(rig.notice(), TRY_AGAIN, "with its notice");
        assert!(
            !rig.shell.ui(2).expect("ui").is_sensitive(field),
            "still held by the floor"
        );
        rig.after_floor();
        let ui = rig.shell.ui(2).expect("ui");
        assert!(ui.is_sensitive(field));
        assert_eq!(ui.focus(), Some(field));
        assert_eq!(rig.shell.failed, None);
    }

    #[test]
    fn a_field_that_moves_before_the_next_lock_holds_takes_no_input() {
        let mut rig = Rig::locked(unreachable());
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        rig.open(3);
        rig.open(4);
        rig.shell.uis.retain(|(surface, _)| *surface != 3);
        rig.screen.closed(&mut rig.shell, 3);
        let (surface, field) = rig.field();
        assert_eq!(surface, 4);
        assert!(
            !rig.shell.ui(4).expect("ui").is_sensitive(field),
            "not locked yet"
        );
        rig.screen.locked(&mut rig.shell);
        assert!(rig.shell.ui(4).expect("ui").is_sensitive(field));
    }

    #[test]
    fn a_field_that_moves_while_it_takes_input_still_does() {
        let mut rig = Rig::locked(unreachable());
        rig.shell.uis.retain(|(surface, _)| *surface != 1);
        rig.screen.closed(&mut rig.shell, 1);
        let (surface, field) = rig.field();
        assert_eq!(surface, 2);
        assert!(rig.shell.ui(2).expect("ui").is_sensitive(field));
    }

    #[test]
    fn logind_unlock_unlocks() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Event(Event::Unlock));
        assert_eq!(rig.shell.unlocks, 1);
        assert_eq!(rig.calls(), [Call::SetLockedHint(false)]);
    }

    #[test]
    fn an_unlock_that_fails_ends_the_run_and_keeps_the_hint() {
        let mut rig = Rig::locked(unreachable());
        rig.shell.refuse_unlock = true;
        rig.report(Report::Event(Event::Unlock));
        assert!(rig.shell.failed.is_some());
        assert_eq!(rig.calls(), Vec::<Call>::new(), "no SetLockedHint(false)");
    }

    #[test]
    fn finished_after_locked_asks_again_at_once() {
        let mut rig = Rig::locked(unreachable());
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        assert_eq!(rig.shell.locks, 2);
        assert_eq!(rig.calls(), [Call::SetLockedHint(true), Call::AskSeal]);
        assert_eq!(rig.shell.unlocks, 0);
        rig.open(3);
        assert_eq!(
            rig.field().0,
            3,
            "the new lock's first surface has the field"
        );
    }

    #[test]
    fn the_inhibitor_goes_once_every_surface_is_drawn_before_sleep() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Ready { locked_hint: false });
        rig.report(Report::Event(Event::PrepareForSleep(true)));
        rig.open(1);
        rig.open(2);
        rig.screen.locked(&mut rig.shell);
        rig.screen.drawn(&mut rig.shell, 1);
        assert!(!rig.calls().contains(&Call::ReleaseInhibitor));
        rig.screen.drawn(&mut rig.shell, 2);
        assert_eq!(rig.calls(), [Call::ReleaseInhibitor]);
    }

    #[test]
    fn a_fatal_report_ends_the_run() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Event(Event::Fatal(Fatal::BusLost)));
        assert!(rig.shell.failed.is_some());
        assert_eq!(rig.shell.unlocks, 0);
    }

    #[test]
    fn pams_sentences_pass_and_the_rest_is_cut_to_the_notice() {
        assert_eq!(bounded(REFUSAL_TEXT), REFUSAL_TEXT);
        let cut = bounded(&"W".repeat(4096));
        let pieces = cut.trim_end_matches('\u{2026}');
        assert!(pieces
            .split(' ')
            .all(|piece| piece.chars().count() <= NOTICE_PIECE));
        assert!(cut.chars().count() <= NOTICE_MOST);
        assert_eq!(NOTICE_PIECE, NOTICE_CHARS as usize);
        assert_eq!(NOTICE_MOST, (NOTICE_CHARS * NOTICE_LINES) as usize);
        assert!(cut.ends_with('\u{2026}'));
    }

    #[test]
    fn controls_and_invisible_format_characters_never_reach_the_notice() {
        assert_eq!(bounded("a\u{202E}b\u{7}c\u{200F}\nd\te"), "abc d e");
    }

    fn face() -> Face {
        Face::new(
            athanor_style::variant::Variant::Light,
            Some(crate::account::Account::new("Ada Lovelace", "ada")),
        )
    }

    /// The button `pick` of the card, as the shell shows it.
    fn button(rig: &Rig, pick: fn(&Card) -> WidgetId) -> (u32, WidgetId) {
        let (surface, card) = rig.screen.card().expect("a card");
        (surface, pick(&card))
    }

    fn click(rig: &mut Rig, pick: fn(&Card) -> WidgetId) {
        let (surface, widget) = button(rig, pick);
        rig.screen.clicked(&mut rig.shell, surface, widget);
    }

    fn shown(rig: &Rig, pick: fn(&Card) -> WidgetId) -> bool {
        let (surface, widget) = button(rig, pick);
        rig.shell.ui(surface).expect("ui").is_visible(widget)
    }

    #[test]
    fn suspend_acts_at_once_and_restart_and_power_off_ask_first() {
        let mut rig = Rig::locked(unreachable());
        click(&mut rig, |c| c.suspend);
        assert_eq!(rig.calls(), [Call::Power(Power::Suspend)]);

        for (pick, power) in [
            ((|c: &Card| c.restart) as fn(&Card) -> WidgetId, Power::Restart),
            (|c: &Card| c.power_off, Power::PowerOff),
        ] {
            click(&mut rig, pick);
            assert_eq!(rig.calls(), Vec::<Call>::new(), "{power:?} asks first");
            assert!(shown(&rig, |c| c.question) && shown(&rig, |c| c.confirm));
            assert!(!shown(&rig, |c| c.restart), "the actions give way to the question");
            click(&mut rig, |c| c.cancel);
            assert_eq!(rig.calls(), Vec::<Call>::new(), "Cancel does nothing");
            assert!(shown(&rig, |c| c.restart) && !shown(&rig, |c| c.question));

            click(&mut rig, pick);
            click(&mut rig, |c| c.confirm);
            assert_eq!(rig.calls(), [Call::Power(power)]);
            assert!(!shown(&rig, |c| c.question), "the question goes once answered");
        }
    }

    #[test]
    fn the_power_actions_wait_for_the_lock_to_hold() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Ready { locked_hint: false });
        rig.report(Report::Event(Event::Lock));
        rig.open(1);
        rig.calls();
        click(&mut rig, |c| c.suspend);
        assert_eq!(rig.calls(), Vec::<Call>::new(), "not before the compositor's locked");
    }

    #[test]
    fn a_refused_power_action_shows_a_notice_and_the_lock_holds() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::PowerRefused(Power::Restart));
        assert_eq!(rig.notice(), "Restart was refused");
        assert_eq!(rig.shell.unlocks, 0);
        assert_eq!(rig.shell.failed, None);
        assert_eq!(rig.screen.machine().map(Machine::state), Some(State::Locked));
    }

    #[test]
    fn each_lock_asks_for_the_seal_and_shows_what_it_backs() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Ready { locked_hint: false });
        rig.report(Report::Event(Event::Lock));
        assert!(rig.calls().contains(&Call::AskSeal));
        rig.open(1);
        let words = |rig: &Rig| {
            let (surface, card) = rig.screen.card().expect("a card");
            match &rig.shell.ui(surface).expect("ui").widget(card.seal_words).kind {
                Kind::Label(text) => text.clone(),
                _ => panic!("the seal's words are no label"),
            }
        };
        assert_eq!(words(&rig), "Not verified yet", "nothing backed before the answer");
        rig.report(Report::Seal(Badge::Check));
        assert_eq!(words(&rig), "System image verified");
        rig.report(Report::Seal(Badge::Cross));
        assert_eq!(words(&rig), "Update refused");
    }

    #[test]
    fn a_new_lock_forgets_what_the_last_one_was_told() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Seal(Badge::Check));
        rig.report(Report::Event(Event::Unlock));
        rig.report(Report::Event(Event::Lock));
        rig.open(2);
        let (surface, card) = rig.screen.card().expect("a card");
        let words = match &rig.shell.ui(surface).expect("ui").widget(card.seal_words).kind {
            Kind::Label(text) => text.clone(),
            _ => panic!("the seal's words are no label"),
        };
        assert_eq!(words, "Not verified yet", "the last lock's Check is not shown");
    }

    #[test]
    fn the_chip_names_the_layout_once_the_compositor_does() {
        let mut rig = Rig::locked(unreachable());
        assert!(!shown(&rig, |c| c.chip));
        rig.screen
            .layout_changed(&mut rig.shell, Some("English (US)".into()));
        assert!(shown(&rig, |c| c.chip));
        let (surface, card) = rig.screen.card().expect("a card");
        let chip = &rig.shell.ui(surface).expect("ui").widget(card.chip).kind;
        assert!(matches!(chip, Kind::Label(text) if text == "English (US)"));
    }

    #[test]
    fn the_lock_is_announced_once_it_holds() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Ready { locked_hint: false });
        rig.report(Report::Event(Event::Lock));
        rig.open(1);
        let surface = rig.screen.card().expect("a card").0;
        assert_eq!(rig.shell.ui(surface).expect("ui").announcement(), None);
        rig.screen.locked(&mut rig.shell);
        assert_eq!(
            rig.shell.ui(surface).expect("ui").announcement(),
            Some(("Screen locked", Priority::Polite))
        );
    }

    const REFUSAL_TEXT: &str =
        "The account is locked due to 5 failed logins. (10 minutes left to unlock)";

    #[test]
    fn the_first_surface_fits_640_by_480_with_the_longest_notice() {
        let (mut ui, widgets) = lock_ui(
            &face(),
            Some((Badge::Cross, Some("English (US, intl., with dead keys)"))),
            Some(&("12:00".into(), "Wednesday 30 September".into())),
        );
        let card = widgets.card.expect("a card");
        let notice = card.notice;
        // PAM's longest line, in one word and in many, as the notice shows it.
        for text in ["W".repeat(4096), "Wide ".repeat(819), REFUSAL_TEXT.into()] {
            ui.set_text(notice, &bounded(&text));
            let (width, height) = ui.layout();
            assert!(width <= 640.0 && height <= 480.0, "{width}x{height}");
        }
        // The power row while it asks, in the catalogue the test runs with (English): a longer
        // translation is not measured here.
        card::show_power(&mut ui, &card, Some(Power::PowerOff));
        let (width, height) = ui.layout();
        assert!(width <= 640.0 && height <= 480.0, "asking: {width}x{height}");
    }

    /// The text of label `id`.
    fn label(ui: &Ui, id: WidgetId) -> String {
        match &ui.widget(id).kind {
            Kind::Label(text) => text.clone(),
            _ => panic!("not a label"),
        }
    }

    #[test]
    fn a_configured_surface_keeps_the_name_and_the_layout_whole() {
        let texts = ("12:00".to_owned(), "Wednesday 30 September".to_owned());
        // The layout named on a surface the compositor has configured to its output.
        let (mut ui, widgets) = lock_ui(&face(), Some((Badge::Check, None)), Some(&texts));
        let card = widgets.card.expect("a card");
        (ui.min_width, ui.min_height) = (1920.0, 1080.0);
        card::show_layout(&mut ui, &card, Some("English (US)"));
        assert_eq!(label(&ui, card.chip), "English (US)");
        assert_eq!((ui.min_width, ui.min_height), (1920.0, 1080.0), "the output's size kept");
        // The card moved to a surface already configured, when its output goes.
        let (mut ui, widgets) = lock_ui(&face(), None, Some(&texts));
        (ui.min_width, ui.min_height) = (1920.0, 1080.0);
        let card = card::add_card(&mut ui, widgets.top_end, &face(), Badge::Check, Some("English (US)"));
        assert_eq!(label(&ui, card.name.expect("a name")), "Ada Lovelace");
        assert_eq!(label(&ui, card.chip), "English (US)");
    }

    #[test]
    fn the_first_surface_fits_640_by_480_with_the_longest_name_and_layout() {
        // The widest Latin letter, an ideograph, an emoji, the widest ligature, and glyphs wider
        // than the cell the table gives them: a Latin digraph, a Tibetan mark, a three-em dash.
        for wide in ["W", "\u{4E2D}", "\u{1F600}", "\u{FDFD}", "\u{01C4}", "\u{0F00}", "\u{2E3B}"] {
            let long = crate::account::Account::new(&wide.repeat(4096), "ada");
            let face = Face::new(athanor_style::variant::Variant::Light, Some(long));
            let layout = wide.repeat(4096);
            let (mut ui, widgets) = lock_ui(
                &face,
                Some((Badge::Cross, Some(layout.as_str()))),
                Some(&("12:00".into(), "Wednesday 30 September".into())),
            );
            let card = widgets.card.expect("a card");
            card::show_power(&mut ui, &card, Some(Power::Restart));
            let (width, height) = ui.layout();
            eprintln!("{wide}: {width}x{height}");
            assert!(width <= 640.0 && height <= 480.0, "{wide}: {width}x{height}");
        }
    }
}
