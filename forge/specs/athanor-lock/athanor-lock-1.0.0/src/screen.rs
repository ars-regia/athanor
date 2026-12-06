//! The lock's screen (doc_lock_and_prompts.md, LP3, LP6): it drives the [`Machine`] from logind's
//! reports, the compositor's session lock and the password field, and carries out the actions
//! the machine returns. The binary hands it Sal's `Shell` through [`Compositor`]; the tests hand
//! it a fake, so every path between an event and an action runs without a display.
//!
//! The first lock surface asked of each lock carries the password field, under the time and the
//! date; the others show the time and the date (LP6). The field's text leaves it only at the
//! helper's prompt, as a borrow copied byte by byte into the attempt's zeroising [`Secret`],
//! and the field is cleared in the same turn (LP1, LP8).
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
use athanor_sal::{is_invisible_format, FieldAidNames, Kind, TextStyle, Theme, Ui, WidgetId, Wrap};
use tokio::sync::mpsc::UnboundedSender;

use crate::i18n::{self, tr};
use crate::logind::{Call, Report};
use crate::state::{Action, Event, Machine, Notice, Outcome, State, Surface};
use crate::unlock::{Attempt, Watch};

/// The field's accessible name.
pub const PASSWORD: &str = "Password";
/// A refusal without PAM's text (LP6).
pub const WRONG_PASSWORD: &str = "Wrong password";
/// An attempt that ended without a verdict (LP10).
pub const TRY_AGAIN: &str = "Authentication failed, try again";
/// The most characters a line of the notice takes, and its most lines: PAM's text can be as
/// long as the helper's line, 4096 bytes, and a lock surface whose widgets lay out larger than
/// the output ends the run (`Application::lock_surface`).
const NOTICE_CHARS: u32 = 40;
const NOTICE_LINES: u32 = 4;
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
    type Surface: Copy + Eq;
    /// `Shell::lock`.
    fn lock(&mut self) -> Result<(), String>;
    /// `Shell::unlock`.
    fn unlock(&mut self) -> Result<(), String>;
    /// `Shell::fail`.
    fn fail(&mut self, error: String);
    fn ui(&self, surface: Self::Surface) -> Option<&Ui>;
    fn ui_mut(&mut self, surface: Self::Surface) -> Option<&mut Ui>;
}

/// The widgets of one lock surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Widgets {
    pub time: WidgetId,
    pub date: WidgetId,
    /// The password field and the notice under it, on the first surface of a lock.
    pub field: Option<(WidgetId, WidgetId)>,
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

/// The widgets of a lock surface: the time and the date, and on the first surface of a lock the
/// password field, insensitive until the compositor confirms the lock, and its notice.
pub fn lock_ui(field: bool, texts: Option<&(String, String)>) -> (Ui, Widgets) {
    let mut ui = Ui::new(&tr("Screen locked"), Theme::default(), i18n::is_rtl());
    let (time, date) = texts.map_or(("", ""), |(time, date)| (time.as_str(), date.as_str()));
    let time = ui.add(Ui::ROOT, Kind::Label(time.to_owned()));
    ui.set_text_style(
        time,
        TextStyle {
            scale: 3.0,
            weight: 300,
            features: vec![*b"tnum"],
        },
    );
    let date = ui.add(Ui::ROOT, Kind::Label(date.to_owned()));
    let field = field.then(|| add_field(&mut ui));
    ui.layout();
    (ui, Widgets { time, date, field })
}

/// Adds the password field, insensitive, and its empty notice under the widgets of `ui`.
fn add_field(ui: &mut Ui) -> (WidgetId, WidgetId) {
    ui.set_field_aid_names(FieldAidNames {
        show: tr("Show Text"),
        hide: tr("Hide Text"),
        caps_lock: tr("Caps Lock is on"),
        show_item: tr("Show Text"),
    });
    let field = ui.trusted_password(Ui::ROOT, &tr("Password"));
    ui.set_sensitive(field, false);
    let notice = ui.add(Ui::ROOT, Kind::Label(String::new()));
    let mut wrap = Wrap::default();
    wrap.max_width_chars = std::num::NonZeroU32::new(NOTICE_CHARS);
    wrap.lines = std::num::NonZeroU32::new(NOTICE_LINES);
    ui.set_wrap(notice, Some(wrap));
    (field, notice)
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
    pub fn new(calls: UnboundedSender<Call>, watch: Watch, socket: PathBuf) -> Self {
        Screen {
            machine: None,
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
        }
    }

    /// The widgets for a new lock surface (`Application::lock_surface`); `opened` follows with
    /// its key. The first surface of a lock, or the first after the one with the field left,
    /// carries the field.
    pub fn lock_surface(&mut self) -> Ui {
        let field = !self.shown.iter().any(|s| s.widgets.field.is_some());
        let (ui, widgets) = lock_ui(field, self.clock.texts().as_ref());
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
        if gone.widgets.field.is_some() {
            if let Some(first) = self.shown.first_mut() {
                if let Some(ui) = shell.ui_mut(first.surface) {
                    first.widgets.field = Some(add_field(ui));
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

    /// The field's surface and widget.
    fn field(&self) -> Option<(S, WidgetId)> {
        self.shown
            .iter()
            .find_map(|s| s.widgets.field.map(|(field, _)| (s.surface, field)))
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
            Action::Lock => {
                if let Err(error) = shell.lock() {
                    self.log_refused(&error);
                    self.handle(shell, Event::Finished);
                }
            }
            Action::Unlock => {
                shell.unlock()?;
                self.shown.clear();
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
        let notice = self
            .shown
            .iter()
            .find_map(|s| s.widgets.field.map(|(_, notice)| (s.surface, notice)));
        if let Some((surface, notice)) = notice {
            set_label(shell, surface, notice, &bounded(text));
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
                screen: Screen::new(calls, watch, socket),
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
            let (surface, notice) = self
                .screen
                .shown
                .iter()
                .find_map(|s| s.widgets.field.map(|(_, notice)| (s.surface, notice)))
                .expect("a notice");
            match &self.shell.ui(surface).expect("ui").widget(notice).kind {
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
            .map(|s| (s.surface, s.widgets.field.is_some()))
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
            [Call::TakeInhibitor, Call::SetLockedHint(true)]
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
        assert_eq!(rig.calls(), [Call::SetLockedHint(true)], "the hint again");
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
        assert_eq!(rig.calls(), [Call::SetLockedHint(true)]);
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

    const REFUSAL_TEXT: &str =
        "The account is locked due to 5 failed logins. (10 minutes left to unlock)";

    #[test]
    fn the_first_surface_fits_640_by_480_with_the_longest_notice() {
        let (mut ui, widgets) = lock_ui(
            true,
            Some(&("12:00".into(), "Wednesday 30 September".into())),
        );
        let (_, notice) = widgets.field.expect("a field");
        // PAM's longest line, in one word and in many, as the notice shows it.
        for text in ["W".repeat(4096), "Wide ".repeat(819), REFUSAL_TEXT.into()] {
            ui.set_text(notice, &bounded(&text));
            let (width, height) = ui.layout();
            assert!(width <= 640.0 && height <= 480.0, "{width}x{height}");
        }
    }
}
