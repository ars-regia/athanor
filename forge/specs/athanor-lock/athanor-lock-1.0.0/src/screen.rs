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
//! While the system bus is away, Enter starts no attempt: the card says so and the text stays,
//! 30 s from that Enter or from a later key that changed it. At the return the session is
//! locked, whatever happened meanwhile (LP10).
//!
//! The clocks show a sleep before logind's word of it, which may come late and, without the bus,
//! does not come: they are read before each key, report and answer of the helper while the
//! session is locked or the bus away, and once a second too while it is away (LP4, LP10).
//!
//! The chip switches to the seat's next layout group, and a layout the compositor names anew is
//! announced politely; the lock restores at unlock the group active at the lock's request
//! (LP14). Super+Alt+A, on any lock surface, opens the card's accessibility menu, and Escape
//! closes it and gives the focus back to what had it (LP6, AX14). High contrast switched there
//! restyles the lock at once, from the value the lock wrote. The status shows on the card's
//! surface alone.
//!
//! Each request for a lock the compositor takes reads the variant again, after the request and
//! before Sal builds the first lock surface, so a variant changed in Settings applies from the
//! next lock; a change made while locked waits for the next lock (LP14, amended 2026-12-12), or
//! for the accessibility menu to open, which reads the keys again.
//!
//! [`RETRY`]: crate::state::RETRY

use std::path::PathBuf;
use std::time::{Duration, Instant};

use athanor_auth::{Refusal, Secret};
use athanor_sal::{
    is_invisible_format, Image, Key, KeyModifiers, Kind, Priority, TextStyle, Theme, Ui, WidgetId,
};
use athanor_style::sal::{font, size};
use athanor_style::variant::Variant;
use athanor_trust_state::Badge;
use nix::time::{clock_gettime, ClockId};
use tokio::sync::mpsc::UnboundedSender;

use crate::aids::{Aid, Aids};
use crate::card::{self, Card, Click, Face, Shows};
#[cfg(test)]
use crate::card::{NOTICE_CHARS, NOTICE_LINES};
use crate::fit::{self, Room};
use crate::i18n::{self, tr};
use crate::logind::{Call, Power, Report, Status};
use crate::look;
use crate::state::{Action, Event, Machine, Notice, Outcome, State, Surface};
use crate::unlock::{Attempt, Watch};

/// The field's accessible name.
pub const PASSWORD: &str = "Password";
/// A refusal without PAM's text (LP6).
pub const WRONG_PASSWORD: &str = "Wrong password";
/// An attempt that ended without a verdict (LP10).
pub const TRY_AGAIN: &str = "Authentication failed, try again";
/// No password was judged, for want of the system bus or of the helper's consent (LP10).
pub const UNAVAILABLE: &str = "Unlocking is not available right now";
/// The most characters the notice shows, in pieces of at most `NOTICE_CHARS`.
const NOTICE_MOST: usize = 160;
const NOTICE_PIECE: usize = 40;
/// The least time the field stays insensitive after a submission (LP6, amended 2026-11-25).
pub const FLOOR: Duration = Duration::from_secs(2);
/// The most an attempt waits for the helper: a little over its unit's `TimeoutStartSec=300`,
/// after which systemd has stopped it.
pub const ATTEMPT_LIMIT: Duration = Duration::from_secs(310);
/// How long a text stays in the field after the Enter that could not submit it, or after a later
/// key that changed it (LP10).
const KEPT: Duration = Duration::from_secs(30);
/// How long a text that nobody submits stays in the field after the last key that changed it, or
/// after the Enter that started an attempt (LP8).
const TYPED: Duration = Duration::from_secs(120);
/// How often the clocks are read for a sleep while the system bus is away.
const LOOK: Duration = Duration::from_secs(1);
/// The most the difference between the clocks may grow without a sleep: two reads are not one.
const SLEEP: Duration = Duration::from_millis(100);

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
    /// Binds `athanor_keyboard_group_manager_v1` on Sal's connection (`Shell::bind_global`).
    /// Without it the chip names the layout and does not switch it; the lock locks all the same.
    fn bind_group(&mut self) -> Result<(), String>;
    /// Asks the compositor for layout group `group`. It never fails: without the manager or a
    /// keyboard nothing is sent, and the compositor ignores a group it cannot set (LP14).
    fn set_group(&mut self, group: u32);
    /// Whether the compositor announced `ext_session_lock_manager_v1` to the lock
    /// (`Shell::offers`): athanor-sulphur announces it only to the client its allow-list grants
    /// it (LP3).
    fn offers_session_lock(&self) -> bool;
    /// Hands the keys of every lock surface to `surface` (`Shell::send_lock_keys_to`).
    fn send_keys_to(&mut self, surface: Self::Surface);
}

/// The widgets of one lock surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Widgets {
    /// The label of the time.
    pub time: WidgetId,
    /// The label of the date.
    pub date: WidgetId,
    /// The start of the top line, where the card's status goes.
    pub top_start: WidgetId,
    /// The end of the top line, where the card's seal goes.
    pub top_end: WidgetId,
    /// The card, on the first surface of a lock.
    pub card: Option<Card>,
    /// The lengths of the whole look, which [`fit`] shrinks on a small output.
    pub room: Room,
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

/// How long the machine has been asleep since it started, as a least and a most: one clock is
/// read between two reads of the other, and the time between those two is the error.
type Asleep = Box<dyn Fn() -> Option<(Duration, Duration)>>;

/// The sleeps the clocks show, which logind may announce late or not at all (LP4, LP10).
struct Sleeps {
    read: Asleep,
    /// The most the machine had slept when last asked; `None` when the clocks could not be read.
    since: Option<Duration>,
}

impl Sleeps {
    /// The sleeps `read` shows from now on.
    fn over(read: Asleep) -> Sleeps {
        let since = read().map(|(_, most)| most);
        Sleeps { read, since }
    }

    /// Counts from now on.
    fn restart(&mut self) {
        self.since = (self.read)().map(|(_, most)| most);
    }

    /// Whether the machine slept since the last count, which starts again then. Clocks that
    /// cannot be read count as a sleep: the text typed is not kept on a guess.
    fn slept(&mut self) -> bool {
        let now = (self.read)();
        let slept = match (now, self.since) {
            (Some((least, _)), Some(since)) => least.saturating_sub(since) > SLEEP,
            _ => true,
        };
        let most = now.map(|(_, most)| most);
        self.since = match self.since {
            Some(since) if !slept => most.map(|most| most.min(since)),
            _ => most,
        };
        slept
    }
}

/// `CLOCK_BOOTTIME`, which counts the sleeps, less `CLOCK_MONOTONIC`, which does not.
fn asleep() -> Option<(Duration, Duration)> {
    let read = |clock| clock_gettime(clock).ok().map(Duration::from);
    let before = read(ClockId::CLOCK_MONOTONIC)?;
    let boot = read(ClockId::CLOCK_BOOTTIME)?;
    let after = read(ClockId::CLOCK_MONOTONIC)?;
    Some((boot.saturating_sub(after), boot.saturating_sub(before)))
}

/// The widgets of a lock surface in `face`'s look: the top line, the time in the display step
/// and the date in the body step, and, with what `card` shows, the card of the first surface
/// of a lock, its field insensitive until the compositor confirms the lock.
pub fn lock_ui(
    face: &Face,
    card: Option<Shows>,
    texts: Option<&(String, String)>,
) -> (Ui, Widgets) {
    themed_ui(look::theme(face.variant), face, card, texts)
}

/// [`lock_ui`] in `theme`.
fn themed_ui(
    theme: Theme,
    face: &Face,
    card: Option<Shows>,
    texts: Option<&(String, String)>,
) -> (Ui, Widgets) {
    let mut ui = Ui::new(&tr("Screen locked"), theme, i18n::is_rtl());
    let top = ui.add(Ui::ROOT, Kind::CenterBox);
    let top_start = ui.inline(top, [0.0, 0.0]);
    let middle = ui.inline(top, [0.0, 0.0]);
    let top_end = ui.inline(top, [0.0, 0.0]);
    // Without the card, the room of its seal: the time stays in its place when the card moves.
    if card.is_none() {
        if let Ok(room) = Image::from_rgba8(1, 1, vec![0; 4]) {
            ui.image(middle, room, f32::from(card::SEAL_ICON), "");
        }
    }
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
    let card = card.map(|shows| card::add_card(&mut ui, (top_start, top_end), face, &shows));
    ui.layout();
    let room = Room::of(&ui.theme);
    (
        ui,
        Widgets {
            time,
            date,
            top_start,
            top_end,
            card,
            room,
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
    /// Whether the keyboard group's manager was bound: the chip switches the layout.
    switchable: bool,
    /// The manager was asked for, once, at the first turn.
    bound: bool,
    /// The seat's active layout group and the number of its layouts, from the compositor.
    group: Option<u32>,
    groups: Option<u32>,
    /// The battery and the network, from the logind thread.
    status: Status,
    /// The keys of the variant and of the accessibility menu, read at each lock.
    aids: Aids,
    /// While the accessibility menu is open, the widget that had the focus before it.
    opener: Option<Option<WidgetId>>,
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
    /// The lock surface the pointer is on.
    under_pointer: Option<S>,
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
    /// Whether readiness was decided, at the first inhibitor logind gave: `READY=1` sent, or
    /// withheld for a compositor that offers no session lock (doc_session.md, SN4).
    readiness: Option<bool>,
    /// The sleeps since the lock started, or since the last one logind announced ended.
    sleeps: Sleeps,
    /// When the clocks are read next for a sleep, while the system bus is away.
    look: Option<Instant>,
    /// When Enter was last pressed on a text.
    entered: Instant,
    /// When the text leaves the field.
    kept: Option<Instant>,
    /// Enter could not submit the text in the field, which then has [`KEPT`] and not [`TYPED`].
    refused: bool,
    /// The attempt that ended without a verdict, until the logind thread says whether the bus
    /// went: the end of the helper can be seen before the loss that caused it.
    unjudged: Option<u32>,
    /// The run is ending: no event acts any more.
    failed: bool,
}

impl<S: Copy + Eq> Screen<S> {
    /// A screen with no lock held, sending its requests to logind on `calls`, its variant and its
    /// menu on the keys of `aids`.
    pub fn new(
        calls: UnboundedSender<Call>,
        watch: Watch,
        socket: PathBuf,
        face: Face,
        aids: Aids,
    ) -> Self {
        Screen {
            machine: None,
            face,
            badge: Badge::Attention,
            layout: None,
            switchable: false,
            bound: false,
            group: None,
            groups: None,
            status: Status::default(),
            aids,
            opener: None,
            asking: None,
            calls,
            watch,
            socket,
            clock: Clock::new(),
            built: None,
            shown: Vec::new(),
            under_pointer: None,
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
            readiness: None,
            sleeps: Sleeps::over(Box::new(asleep)),
            look: None,
            entered: Instant::now(),
            kept: None,
            refused: false,
            unjudged: None,
            failed: false,
        }
    }

    /// The machine's state, `None` before logind's first report.
    pub fn machine(&self) -> Option<&Machine> {
        self.machine.as_ref()
    }

    /// A report of the logind thread.
    pub fn report<C: Compositor<Surface = S>>(&mut self, shell: &mut C, report: Report) {
        if self.failed {
            return;
        }
        self.expire(shell, Instant::now());
        match report {
            Report::Ready {
                locked_hint,
                preparing_for_sleep,
            } if self.machine.is_none() => {
                let (machine, actions) = Machine::start(locked_hint);
                self.machine = Some(machine);
                self.apply(shell, actions);
                if preparing_for_sleep {
                    self.handle(shell, Event::PrepareForSleep(true));
                }
                if let Some(group) = self.group {
                    self.handle(shell, Event::Group(group));
                }
            }
            Report::Ready {
                preparing_for_sleep,
                ..
            } if self.is_away() => self.bus_back(shell, preparing_for_sleep),
            Report::Ready { .. } => self.fail(shell, "logind: a second Ready".into()),
            Report::Inhibiting => self.inhibiting(shell),
            Report::InhibitorRefused => {
                self.handle(shell, Event::InhibitorRefused);
                self.inhibiting(shell);
            }
            Report::Event(Event::BusLost) => self.bus_lost(shell),
            // Before the machine starts there is no lock to keep.
            Report::Event(Event::Fatal(fatal)) if self.machine.is_none() => {
                self.fail(shell, format!("logind: {fatal:?}"));
            }
            Report::Event(event) => {
                if event == Event::PrepareForSleep(false) {
                    self.sleeps.restart();
                }
                self.handle(shell, event);
            }
            Report::PowerRefused(power) => self.show_notice(shell, &card::refused(power)),
            Report::Seal(badge) => {
                self.badge = badge;
                if let Some((surface, card)) = self.card() {
                    if let Some(ui) = shell.ui_mut(surface) {
                        card::show_seal(ui, &card, &self.face, badge);
                    }
                    self.fit(shell, surface);
                }
            }
            Report::Status(status) => {
                self.status = status;
                if let Some((surface, card)) = self.card() {
                    if let Some(ui) = shell.ui_mut(surface) {
                        card::show_status(ui, &card, status);
                    }
                    self.fit(shell, surface);
                }
            }
            Report::Probe(number) => {
                if self.calls.send(Call::Alive(number)).is_err() {
                    self.fail(shell, "the logind thread has ended".into());
                }
            }
            Report::BusHeld => self.end_unjudged(shell),
        }
    }

    /// Whether the system bus is away (LP10).
    fn is_away(&self) -> bool {
        self.machine.as_ref().is_some_and(Machine::is_away)
    }

    /// Ends the run at the end of this turn of the loop: what arrives until then acts on nothing.
    fn fail<C: Compositor<Surface = S>>(&mut self, shell: &mut C, error: String) {
        self.failed = true;
        shell.fail(error);
    }

    /// The system bus went (LP10). An attempt whose helper has the password waits for PAM's
    /// verdict; one before that would only be refused, so it is closed and counts nothing.
    fn bus_lost<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        self.look_for_a_sleep(shell);
        self.handle(shell, Event::BusLost);
        self.end_unjudged(shell);
        if self.attempt.as_ref().is_some_and(|a| !a.answered()) {
            if let Some(attempt) = self.drop_attempt() {
                let outcome = Outcome::Unjudged;
                self.handle(shell, Event::Outcome { attempt, outcome });
            }
        }
    }

    /// The system bus and logind are back, with a sleep in progress or not (LP10).
    fn bus_back<C: Compositor<Surface = S>>(&mut self, shell: &mut C, preparing_for_sleep: bool) {
        // The lock the return asks for asks for its seal too; one asked for before had no answer.
        let asked = self.machine.as_ref().map(Machine::state) != Some(State::Unlocked);
        self.handle(shell, Event::BusBack);
        if preparing_for_sleep {
            self.handle(shell, Event::PrepareForSleep(true));
        }
        if asked && self.calls.send(Call::AskSeal).is_err() {
            self.fail(shell, "the logind thread has ended".into());
        }
    }

    /// Tells the machine of a sleep the clocks show and logind has not announced (LP4, LP10).
    fn look_for_a_sleep<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        if self.sleeps.slept() {
            self.handle(shell, Event::Slept);
        }
    }

    /// Takes from the field a text that a sleep or its own time has ended, before any key, any
    /// report or any answer of the helper acts on it (LP4, LP10). With the bus there, a sleep
    /// locks no unlocked session here: logind's word of it does.
    fn expire<C: Compositor<Surface = S>>(&mut self, shell: &mut C, now: Instant) {
        if self.is_away() || self.machine.as_ref().is_some_and(Machine::is_locked) {
            self.look_for_a_sleep(shell);
        }
        if self.kept.is_some_and(|at| at <= now) {
            self.clear_field(shell);
        }
    }

    /// A key changed the field's text (`Event::Edited`): its time starts again, and an empty
    /// field has none (LP8, LP10).
    pub fn edited<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        surface: S,
        widget: WidgetId,
    ) {
        self.expire(shell, Instant::now());
        if self.field() == Some((surface, widget)) {
            self.keep(shell, Instant::now(), self.refused);
        }
    }

    /// Bounds the text in the field from `start`: to [`KEPT`] once Enter was `refused`, to
    /// [`TYPED`] before.
    fn keep<C: Compositor<Surface = S>>(&mut self, shell: &C, start: Instant, refused: bool) {
        let holds = self.holds_text(shell);
        self.refused = refused && holds;
        let time = if refused { KEPT } else { TYPED };
        self.kept = holds.then(|| start.checked_add(time).unwrap_or(start));
    }

    /// Whether readiness was decided, and how: `Some(true)` once `READY=1` was sent.
    pub fn readiness(&self) -> Option<bool> {
        self.readiness
    }

    /// logind gave the sleep inhibitor, or refused it because a sleep is in progress (LP4). At
    /// the first answer, the lock can lock: logind found its session (`Report::Ready` came
    /// first) and answered for the inhibitor, and the compositor offers it the session lock,
    /// read once, since the compositor announces its globals to a client once it admits it. It
    /// then tells systemd it is ready, once (doc_session.md, SN4); the inhibitor taken again
    /// after each sleep sends nothing more. Without the global it never gets ready, logs why at
    /// err, and runs on: systemd's start timeout ends this start and the unit's restart tries
    /// again.
    fn inhibiting<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        if self.readiness.is_some() {
            return;
        }
        let offered = shell.offers_session_lock();
        self.readiness = Some(offered);
        if !offered {
            eprintln!(
                "<3>athanor-lock: the compositor offers no ext_session_lock_manager_v1 to this process: not ready, nothing can be locked (LP3)"
            );
        } else if let Err(error) = athanor_unit::notify::notify_ready() {
            eprintln!("<3>athanor-lock: cannot send READY=1: {error}");
        }
    }

    /// The active layout changed (`Application::layout_changed`): the chip names it, and a
    /// layout that replaces another is announced politely, the chip's switch or Super+Space's.
    pub fn layout_changed<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        name: Option<String>,
    ) {
        let announced = name
            .clone()
            .filter(|_| self.layout.is_some() && self.layout != name);
        self.layout = name;
        if let Some((surface, _)) = self.card() {
            self.resized(shell, surface);
            if let (Some(ui), Some(name)) = (shell.ui_mut(surface), announced) {
                ui.announce(&name, Priority::Polite);
            }
        }
    }

    /// The compositor gave `surface` another size (`Event::Resized`), at its first configure, at
    /// a change of its output's scale or mode: the name and the layout take what its width gives
    /// them, and the widgets fit in it.
    pub fn resized<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S) {
        let Some(widgets) = self.widgets(surface) else {
            return;
        };
        if let (Some(ui), Some(card)) = (shell.ui_mut(surface), widgets.card) {
            fit::whole(ui, &widgets);
            card::show_name(ui, &card, &self.face);
            card::show_layout(ui, &card, self.layout.as_deref());
        }
        self.fit(shell, surface);
    }

    /// The widgets of `surface`, if it is one of the lock's.
    fn widgets(&self, surface: S) -> Option<Widgets> {
        self.shown
            .iter()
            .find(|s| s.surface == surface)
            .map(|s| s.widgets)
    }

    /// Lays `surface` out in its output ([`fit::fit`]).
    fn fit<C: Compositor<Surface = S>>(&self, shell: &mut C, surface: S) {
        if let (Some(ui), Some(widgets)) = (shell.ui_mut(surface), self.widgets(surface)) {
            fit::fit(ui, &widgets);
        }
    }

    /// What the compositor said of the seat's layout group: the active group, and the number of
    /// the seat's layouts (`athanor_keyboard_group_v1`).
    pub fn group<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        group: Option<u32>,
        layouts: Option<u32>,
    ) {
        if layouts.is_some() {
            self.groups = layouts;
        }
        if let Some(group) = group {
            self.group = Some(group);
            self.handle(shell, Event::Group(group));
        }
    }

    /// A key pressed with Alt or Super on lock surface `surface`, named by the first layout
    /// that gives it a Latin character (`Application::shortcut`): Super+Alt+A opens the
    /// accessibility menu, from any surface and whichever layout is active, as the compositor's
    /// bindings match their keys. It is taken, so the field never types it.
    pub fn shortcut<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        _surface: S,
        key: char,
        modifiers: KeyModifiers,
    ) -> bool {
        self.expire(shell, Instant::now());
        if key != 'a' || !modifiers.logo || !modifiers.alt || modifiers.ctrl {
            return false;
        }
        if self.opener.is_none() {
            self.show_menu(shell, true);
        }
        true
    }

    /// A key on lock surface `surface`, before its widgets (`Application::key`): Escape closes
    /// the accessibility menu, and is then taken.
    pub fn pressed<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        _surface: S,
        key: &Key,
        _modifiers: KeyModifiers,
    ) -> bool {
        self.expire(shell, Instant::now());
        if *key == Key::Escape && self.opener.is_some() {
            self.show_menu(shell, false);
            return true;
        }
        false
    }

    /// A switch of the accessibility menu (`Event::Toggled`): its key is written, and high
    /// contrast restyles the lock at once. A key that cannot be written puts the switch back.
    pub fn toggled<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        surface: S,
        widget: WidgetId,
    ) {
        let Some((at, card)) = self.card().filter(|(at, _)| *at == surface) else {
            return;
        };
        let Some(aid) = card.row(widget) else {
            return;
        };
        let Some(active) = shell.ui(at).map(|ui| ui.is_active(widget)) else {
            return;
        };
        if let Err(error) = self.aids.set(aid, active) {
            eprintln!("<4>athanor-lock: cannot switch {aid:?}: {error}");
            if let Some(ui) = shell.ui_mut(at) {
                ui.set_active(widget, !active);
            }
            return;
        }
        if aid == Aid::HighContrast {
            self.restyle(shell, self.face.variant.with_high_contrast(active));
        }
    }

    /// A button of the card (`Event::Clicked`): Suspend acts, Restart and Power Off ask first,
    /// and only while the lock holds.
    pub fn clicked<C: Compositor<Surface = S>>(
        &mut self,
        shell: &mut C,
        surface: S,
        widget: WidgetId,
    ) {
        let Some((at, card)) = self.card().filter(|(at, _)| *at == surface) else {
            return;
        };
        match card.click(widget, self.asking) {
            Some(Click::Chip) => return self.next_group(shell),
            Some(Click::Menu) => return self.show_menu(shell, self.opener.is_none()),
            _ => {}
        }
        if self.failed || self.machine.as_ref().map(Machine::state) != Some(State::Locked) {
            return;
        }
        let asking = match card.click(widget, self.asking) {
            None | Some(Click::Chip | Click::Menu) => return,
            Some(Click::Ask(power)) => Some(power),
            Some(Click::Cancel) => None,
            Some(Click::Act(power)) => {
                if self.calls.send(Call::Power(power)).is_err() {
                    return self.fail(shell, "the logind thread has ended".into());
                }
                None
            }
        };
        self.asking = asking;
        if let Some(ui) = shell.ui_mut(at) {
            card::show_power(ui, &card, asking);
        }
        self.fit(shell, at);
    }

    /// The widgets for a new lock surface (`Application::lock_surface`); `opened` follows with
    /// its key. The first surface of a lock, or the first after the one with the field left,
    /// carries the field.
    pub fn lock_surface(&mut self) -> Ui {
        let card = !self.shown.iter().any(|s| s.widgets.card.is_some());
        let aids = self.aids.rows();
        let card = card.then(|| self.shows(&aids));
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
        if widgets.card.is_some() {
            shell.send_keys_to(surface);
        }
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

    /// The pointer entered (`inside`) or left `surface` (`Application::pointer`). The card
    /// follows it to another lock surface, unless something holds the card where it is; a move
    /// held back waits for the next entry (LP6, "The card follows the pointer").
    pub fn pointer<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S, inside: bool) {
        if !inside {
            self.under_pointer = self.under_pointer.filter(|&under| under != surface);
            return;
        }
        // A popup of the card is no lock surface.
        if self.key(surface).is_none() {
            return;
        }
        self.under_pointer = Some(surface);
        let Some((from, _)) = self.card().filter(|&(from, _)| from != surface) else {
            return;
        };
        if self.holds_card(shell) {
            return;
        }
        // The surface left is built again without a card, at the size the compositor gave it.
        let (mut plain, widgets) = lock_ui(&self.face, None, self.clock.texts().as_ref());
        if let Some(ui) = shell.ui_mut(from) {
            (plain.min_width, plain.min_height) = (ui.min_width, ui.min_height);
            *ui = plain;
        }
        if let Some(shown) = self.shown.iter_mut().find(|s| s.surface == from) {
            shown.widgets = widgets;
        }
        self.fit(shell, from);
        self.give_card(shell, surface);
    }

    /// Whether the card stays where it is, wherever the pointer goes: its field holds text, which
    /// is never copied to another surface, a password is being checked, or its menu or the
    /// confirmation of a power action is open.
    fn holds_card<C: Compositor<Surface = S>>(&self, shell: &C) -> bool {
        let checking = self.attempt.is_some() || self.unjudged.is_some();
        self.holds_text(shell) || checking || self.opener.is_some() || self.asking.is_some()
    }

    fn holds_text<C: Compositor<Surface = S>>(&self, shell: &C) -> bool {
        self.field().is_some_and(|(surface, id)| {
            let text = shell.ui(surface).and_then(|ui| ui.password_text(id));
            text.is_some_and(|text| !text.is_empty())
        })
    }

    /// Puts the card on `surface`, which has none, with its notice and its field in the state
    /// they had, and hands it the keys.
    fn give_card<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S) {
        let aids = self.aids.rows();
        // Field by field, as `shows` would borrow the whole screen beside `shown`.
        let shows = Shows {
            badge: self.badge,
            layout: self.layout.as_deref(),
            switchable: self.switchable,
            status: self.status,
            aids: &aids,
        };
        if let Some(shown) = self.shown.iter_mut().find(|s| s.surface == surface) {
            if let Some(ui) = shell.ui_mut(surface) {
                fit::whole(ui, &shown.widgets);
                let tops = (shown.widgets.top_start, shown.widgets.top_end);
                shown.widgets.card = Some(card::add_card(ui, tops, &self.face, &shows));
            }
        }
        self.fit(shell, surface);
        shell.send_keys_to(surface);
        let notice = std::mem::take(&mut self.notice);
        self.show_notice(shell, &notice);
        self.field_sensitive(shell, self.sensitive && !self.held);
    }

    /// A lock surface closed with its output (`Application::closed`). When it carried the
    /// field, the surface the pointer is on, or else the first one left, takes the field and the
    /// notice, in the state they had.
    pub fn closed<C: Compositor<Surface = S>>(&mut self, shell: &mut C, surface: S) {
        let Some(at) = self.shown.iter().position(|s| s.surface == surface) else {
            return;
        };
        let gone = self.shown.remove(at);
        self.under_pointer = self.under_pointer.filter(|&under| under != surface);
        if gone.widgets.card.is_some() {
            self.asking = None;
            self.opener = None;
            // The text went with its field.
            self.kept = None;
            self.refused = false;
            let first = self.shown.first().map(|s| s.surface);
            if let Some(to) = self.under_pointer.or(first) {
                self.give_card(shell, to);
            }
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
        // The compositor's confirmation, which the hint alone does not prove (LP3): the line the
        // acceptance and the timing of LP15 read in the journal.
        eprintln!("<5>athanor-lock: locked, the compositor shows the lock surfaces alone");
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
        self.under_pointer = None;
        self.asking = None;
        self.opener = None;
        self.kept = None;
        self.refused = false;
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
        if self.field() != Some((surface, widget)) {
            return;
        }
        self.expire(shell, Instant::now());
        // Nor does an empty field: it holds no password to check (LP8).
        if self.holds_text(shell) {
            self.entered = Instant::now();
            self.handle(shell, Event::Submit);
        }
    }

    /// After each turn of the loop: the attempt's lines and deadline, the retry, the field's
    /// floor, the clock, and the next wake-up. `now` is the monotonic clock.
    pub fn turn<C: Compositor<Surface = S>>(&mut self, shell: &mut C, now: Instant) {
        if self.failed {
            return;
        }
        if !self.bound {
            self.bound = true;
            match shell.bind_group() {
                Ok(()) => self.switchable = true,
                Err(error) => eprintln!(
                    "<4>athanor-lock: the keyboard group cannot be switched ({error}); the chip names the layout only"
                ),
            }
        }
        self.expire(shell, now);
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
        // Kept until it passes, as the tick is.
        if !self.is_away() {
            self.look = None;
        } else if self.look.is_none_or(|at| at <= now) {
            self.look = now.checked_add(LOOK);
        }
        let floor = self.floor.filter(|_| self.held);
        let deadline = self.deadline.filter(|_| self.attempt.is_some());
        let wake = [self.retry, self.tick, self.look, self.kept, floor, deadline]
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

    /// What a new card shows, with the menu's rows `aids`.
    fn shows<'a>(&'a self, aids: &'a [(Aid, bool)]) -> Shows<'a> {
        Shows {
            badge: self.badge,
            layout: self.layout.as_deref(),
            switchable: self.switchable,
            status: self.status,
            aids,
        }
    }

    /// The chip: the seat's next layout group, after the last the first. The name follows from
    /// the compositor (`layout_changed`).
    fn next_group<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        if let (true, Some(group), Some(groups)) = (self.switchable, self.group, self.groups) {
            if let Some(next) = group
                .wrapping_add(1)
                .checked_rem(groups)
                .filter(|_| groups > 1)
            {
                shell.set_group(next);
            }
        }
    }

    /// Opens the accessibility menu, keeping the focus it takes over, or closes it and gives
    /// the focus back.
    fn show_menu<C: Compositor<Surface = S>>(&mut self, shell: &mut C, open: bool) {
        let Some((surface, card)) = self.card() else {
            return;
        };
        if open {
            // The switches show the keys as they are now, a write that failed after the lock
            // queued it included, and the lock is drawn in the variant they give.
            self.aids.refresh();
            let variant = self.aids.variant(self.face.variant);
            if variant != self.face.variant {
                self.restyle(shell, variant);
            }
        }
        let Some(ui) = shell.ui_mut(surface) else {
            return;
        };
        if open {
            self.opener = Some(ui.focus());
            for (aid, active) in self.aids.rows() {
                if let Some(row) = card.switch(aid) {
                    ui.set_active(row, active);
                }
            }
        }
        card::show_menu(ui, &card, open);
        if !open {
            ui.set_focus(self.opener.take().flatten());
        }
        self.fit(shell, surface);
    }

    /// Every lock surface in `variant`, at once.
    fn restyle<C: Compositor<Surface = S>>(&mut self, shell: &mut C, variant: Variant) {
        self.face.restyle(variant);
        for shown in &self.shown {
            if let Some(ui) = shell.ui_mut(shown.surface) {
                ui.theme = look::theme(self.face.variant);
                if let Some(card) = shown.widgets.card {
                    card::show_seal(ui, &card, &self.face, self.badge);
                }
                fit::fit(ui, &shown.widgets);
            }
        }
    }

    fn handle<C: Compositor<Surface = S>>(&mut self, shell: &mut C, event: Event) {
        if self.failed {
            return;
        }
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
                return self.fail(shell, error);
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
                    // The keys as they are now, in one read, after the request and before Sal
                    // builds the first surface; it never fails or gates the request (LP14,
                    // amended 2026-12-12). Restyled only on a change, which loads the icons.
                    self.aids.new_lock();
                    let variant = self.aids.variant(self.face.variant);
                    if variant != self.face.variant {
                        self.restyle(shell, variant);
                    }
                    self.calls
                        .send(Call::AskSeal)
                        .map_err(|_| "the logind thread has ended".to_owned())?;
                }
                Err(error) => {
                    self.log_refused(&error);
                    self.handle(shell, Event::Finished);
                }
            },
            // Before the unlock, never in its way (LP14).
            Action::RestoreGroup(group) => shell.set_group(group),
            Action::Unlock => {
                shell.unlock()?;
                self.shown.clear();
                self.under_pointer = None;
                self.asking = None;
                self.opener = None;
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
                // Nor does an attempt give more time to a text that Enter could not submit.
                if !self.refused {
                    self.keep(shell, self.entered, false);
                }
                self.start(shell, attempt);
            }
            Action::CancelTransaction => {
                self.drop_attempt();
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
            Action::Show(Notice::Unavailable) => {
                self.show_notice(shell, &tr("Unlocking is not available right now"));
                // Enter again on the same text gives it no more time (LP10).
                if !self.refused {
                    self.keep(shell, self.entered, true);
                }
            }
            Action::HideUnavailable => {
                if self.notice == tr(UNAVAILABLE) {
                    self.show_notice(shell, "");
                }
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
                self.without_verdict(shell, attempt);
            }
        }
    }

    /// `attempt` ended and nothing was judged. While the bus is there the logind thread first
    /// says whether it still is, for the notice depends on it (LP10).
    fn without_verdict<C: Compositor<Surface = S>>(&mut self, shell: &mut C, attempt: u32) {
        self.unjudged = Some(attempt);
        if self.is_away() {
            self.end_unjudged(shell);
        } else if self.calls.send(Call::AskBus).is_err() {
            self.fail(shell, "the logind thread has ended".into());
        }
    }

    /// Ends the attempt that waited to know whether the bus went, if any.
    fn end_unjudged<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        if let Some(attempt) = self.unjudged.take() {
            let outcome = Outcome::EndOfStream;
            self.handle(shell, Event::Outcome { attempt, outcome });
        }
    }

    /// Closes the connection of the attempt in flight, if any, and returns its number.
    fn drop_attempt(&mut self) -> Option<u32> {
        self.unjudged = None;
        self.deadline = None;
        let attempt = self.attempt.take()?.attempt();
        self.watch.release(attempt);
        Some(attempt)
    }

    /// Gives up the attempt in flight, which the helper left unanswered past its deadline: the
    /// connection closes, and the attempt ends as an end of stream (LP10).
    fn give_up<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        let Some(attempt) = self.drop_attempt() else {
            return;
        };
        eprintln!(
            "<4>athanor-lock: athanor-unlockd left attempt {attempt} unanswered; giving it up"
        );
        self.without_verdict(shell, attempt);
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
        if ended.outcome == Outcome::EndOfStream {
            return self.without_verdict(shell, ended.attempt);
        }
        self.handle(
            shell,
            Event::Outcome {
                attempt: ended.attempt,
                outcome: ended.outcome,
            },
        );
    }

    fn clear_field<C: Compositor<Surface = S>>(&mut self, shell: &mut C) {
        self.kept = None;
        self.refused = false;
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
            if set_label(shell, surface, card.notice, &bounded(text)) {
                self.fit(shell, surface);
            }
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
            let time = set_label(shell, shown.surface, shown.widgets.time, &time);
            let date = set_label(shell, shown.surface, shown.widgets.date, &date);
            if time || date {
                self.fit(shell, shown.surface);
            }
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

/// Sets the text of label `id` of `surface` only when it changed; whether it did, and the surface
/// needs its layout again.
fn set_label<C: Compositor>(shell: &mut C, surface: C::Surface, id: WidgetId, text: &str) -> bool {
    let same = shell
        .ui(surface)
        .is_some_and(|ui| matches!(&ui.widget(id).kind, Kind::Label(now) if now == text));
    if same {
        return false;
    }
    let Some(ui) = shell.ui_mut(surface) else {
        return false;
    };
    ui.set_text(id, text);
    true
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;

    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    use athanor_services::network::Reach;
    use athanor_style::dconf::Value;
    use athanor_style::reader::{Keys as ReadKeys, Reader};

    use super::*;
    use crate::aids::{tests as menu, KEYS};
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
        refuse_bind: bool,
        /// The groups asked for, in order.
        groups: Vec<u32>,
        /// The surface the keys were last handed to.
        keys: Option<u32>,
        /// Set by a request of a lock that is taken, for the thread that reads the keys.
        asked: Arc<AtomicBool>,
    }

    impl Compositor for Fake {
        type Surface = u32;

        fn lock(&mut self) -> Result<(), String> {
            if self.refuse_lock {
                return Err("no session lock".into());
            }
            self.asked.store(true, Ordering::SeqCst);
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

        fn bind_group(&mut self) -> Result<(), String> {
            if self.refuse_bind {
                return Err("NotPresent".into());
            }
            Ok(())
        }

        fn set_group(&mut self, group: u32) {
            self.groups.push(group);
        }

        fn offers_session_lock(&self) -> bool {
            !self.refuse_lock
        }

        fn send_keys_to(&mut self, surface: u32) {
            self.keys = Some(surface);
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
            Rig::with(socket, Fake::default(), Aids::none())
        }

        fn with(socket: PathBuf, shell: Fake, aids: Aids) -> Rig {
            let (calls, called) = unbounded_channel();
            let (source, _ping, watch) = Source::new().expect("source");
            Rig {
                screen: Screen::new(calls, watch, socket, face(), aids),
                shell,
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

        /// What Sal does when the compositor configures `surface` to `output`.
        fn configure(&mut self, surface: u32, output: (f32, f32)) {
            let ui = self.shell.ui_mut(surface).expect("ui");
            (ui.min_width, ui.min_height) = output;
            self.screen.resized(&mut self.shell, surface);
        }

        /// Locked on two outputs, 1 and 2.
        fn locked(socket: PathBuf) -> Rig {
            Rig::locked_with(Rig::new(socket))
        }

        /// `rig`, after its first turn, which binds the keyboard group, locked on two outputs.
        fn locked_with(mut rig: Rig) -> Rig {
            rig.screen.turn(&mut rig.shell, Instant::now());
            rig.report(ready(false));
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

    /// A helper's socket whose connections the test takes itself.
    fn listening() -> (PathBuf, UnixListener) {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "athanor-lock-listening-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("unlockd.socket");
        let listener = UnixListener::bind(&path).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        (path, listener)
    }

    /// The helper asks for the password on the attempt `listener` holds, the screen turns, and
    /// what the lock wrote on it until it closed it, or for half a second.
    fn sent_after_the_prompt(rig: &mut Rig, listener: &UnixListener) -> String {
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream.set_nonblocking(false).expect("blocking");
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("timeout");
        // Refused where the lock has already closed its end.
        stream.write_all(b"PAM_PROMPT_ECHO_OFF Password: \n").ok();
        rig.screen.turn(&mut rig.shell, Instant::now());
        let mut sent = Vec::new();
        // The timeout, where the lock keeps the connection.
        stream.read_to_end(&mut sent).ok();
        String::from_utf8(sent).expect("text")
    }

    #[test]
    fn enter_on_an_empty_field_starts_no_attempt() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("");
        let refused = listener.accept().map(|_| ()).map_err(|error| error.kind());
        assert_eq!(refused, Err(ErrorKind::WouldBlock), "no connection");
        let (surface, field) = rig.field();
        let ui = rig.shell.ui(surface).expect("ui");
        assert!(
            ui.is_sensitive(field) && ui.focus() == Some(field),
            "as it was"
        );
        // The same Enter with a character in the field.
        rig.type_and_submit("h");
        assert_eq!(
            sent_after_the_prompt(&mut rig, &listener),
            "athanor-lock\nh\n"
        );
    }

    #[test]
    fn a_field_that_leaves_before_the_prompt_sends_nothing() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.shell.uis.retain(|(surface, _)| *surface != 1);
        rig.screen.closed(&mut rig.shell, 1);
        assert_eq!(sent_after_the_prompt(&mut rig, &listener), "athanor-lock\n");
        assert!(rig.screen.attempt.is_none(), "ended");
        rig.report(Report::BusHeld);
        assert_eq!(rig.notice(), TRY_AGAIN);
    }

    #[test]
    fn an_attempt_ends_with_its_lock() {
        for unlocked in [true, false] {
            let (socket, listener) = listening();
            let mut rig = Rig::locked(socket);
            rig.type_and_submit("hunter2");
            if unlocked {
                rig.report(Report::Event(Event::Unlock));
                rig.report(Report::Event(Event::Lock));
            } else {
                rig.shell.uis.clear();
                rig.screen.finished(&mut rig.shell);
            }
            rig.open(3);
            rig.screen.locked(&mut rig.shell);
            let (surface, field) = rig.field();
            let ui = rig.shell.ui_mut(surface).expect("ui");
            ui.set_field_text(field, "the next");
            assert_eq!(sent_after_the_prompt(&mut rig, &listener), "athanor-lock\n");
            let ui = rig.shell.ui(surface).expect("ui");
            assert_eq!(ui.password_text(field), Some("the next"), "left alone");
        }
    }

    #[test]
    fn a_sleep_closes_the_helpers_connection_and_clears_the_field() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.report(Report::Event(Event::PrepareForSleep(true)));
        assert_eq!(sent_after_the_prompt(&mut rig, &listener), "athanor-lock\n");
        let (surface, field) = rig.field();
        let text = |rig: &Rig| {
            let ui = rig.shell.ui(surface).expect("ui");
            ui.password_text(field).map(str::to_owned)
        };
        assert_eq!(text(&rig).as_deref(), Some(""));
        // Enter before the sleep ends checks nothing, and what was typed goes with the sleep.
        rig.after_floor();
        rig.type_and_submit("h");
        let refused = listener.accept().map(|_| ()).map_err(|error| error.kind());
        assert_eq!(refused, Err(ErrorKind::WouldBlock), "no connection");
        rig.report(Report::Event(Event::PrepareForSleep(false)));
        assert_eq!(text(&rig).as_deref(), Some(""), "typed during the sleep");
        rig.type_and_submit("h");
        assert_eq!(
            sent_after_the_prompt(&mut rig, &listener),
            "athanor-lock\nh\n"
        );
    }

    #[test]
    fn a_password_typed_and_not_submitted_does_not_outlive_a_sleep() {
        let mut rig = Rig::locked(unreachable());
        let (surface, field) = rig.field();
        let ui = rig.shell.ui_mut(surface).expect("ui");
        ui.set_field_text(field, "hunter2");
        rig.report(Report::Event(Event::PrepareForSleep(true)));
        let ui = rig.shell.ui(surface).expect("ui");
        assert_eq!(ui.password_text(field), Some(""));
    }

    #[test]
    fn a_probe_is_answered_with_its_own_number() {
        let mut rig = Rig::new("/nonexistent".into());
        rig.report(Report::Probe(7));
        assert_eq!(rig.calls(), [Call::Alive(7)]);
        assert_eq!(rig.shell.failed, None);
    }

    /// logind's first report, with no sleep in progress.
    fn ready(locked_hint: bool) -> Report {
        Report::Ready {
            locked_hint,
            preparing_for_sleep: false,
        }
    }

    #[test]
    fn a_start_during_a_sleep_locks_at_once() {
        for (preparing_for_sleep, locks) in [(true, 1), (false, 0)] {
            let mut rig = Rig::new(unreachable());
            rig.report(Report::Ready {
                locked_hint: false,
                preparing_for_sleep,
            });
            assert_eq!(rig.shell.locks, locks, "preparing: {preparing_for_sleep}");
        }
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
        rig.report(ready(false));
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
        rig.report(ready(true));
        assert_eq!(rig.shell.locks, 1);
        assert_eq!(
            rig.calls(),
            [
                Call::TakeInhibitor,
                Call::SetLockedHint(true),
                Call::AskSeal
            ]
        );
    }

    #[test]
    fn a_lock_the_shell_refuses_keeps_the_hint_and_asks_again_after_a_second() {
        let mut rig = Rig::new(unreachable());
        rig.shell.refuse_lock = true;
        rig.report(ready(true));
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
        assert_eq!(
            rig.screen.machine.as_ref().map(Machine::state),
            Some(State::Locked)
        );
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
        rig.report(Report::BusHeld);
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
        rig.report(Report::BusHeld);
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
        rig.report(Report::BusHeld);
        rig.screen.turn(&mut rig.shell, now + ATTEMPT_LIMIT);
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
        rig.report(Report::BusHeld);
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

    /// The pointer goes to `surface`, as Sal tells it: the leave first.
    fn point(rig: &mut Rig, surface: u32) {
        if let Some(before) = rig.screen.under_pointer {
            rig.screen.pointer(&mut rig.shell, before, false);
        }
        rig.screen.pointer(&mut rig.shell, surface, true);
    }

    /// The one surface with a password field, which is the one the keys go to.
    fn card_on(rig: &Rig) -> u32 {
        let with: Vec<u32> = rig
            .screen
            .shown
            .iter()
            .filter(|shown| shown.widgets.card.is_some())
            .map(|shown| shown.surface)
            .collect();
        assert_eq!(with.len(), 1, "one card: {with:?}");
        assert_eq!(rig.shell.keys, Some(with[0]), "the keys go to the card");
        with[0]
    }

    #[test]
    fn the_card_follows_the_pointer_with_an_empty_field() {
        let mut rig = Rig::locked(unreachable());
        assert_eq!(card_on(&rig), 1, "no pointer: the first surface");
        for ui in rig.shell.uis.iter_mut().map(|(_, ui)| ui) {
            (ui.min_width, ui.min_height) = (1920.0, 1080.0);
        }
        point(&mut rig, 1);
        assert_eq!(card_on(&rig), 1);
        for to in [2, 1, 2] {
            point(&mut rig, to);
            assert_eq!(card_on(&rig), to);
            let (_, field) = rig.field();
            let ui = rig.shell.ui(to).expect("ui");
            assert!(ui.is_sensitive(field), "it takes input");
            assert_eq!(ui.focus(), Some(field), "with no click");
            let left = rig
                .screen
                .shown
                .iter()
                .find(|s| s.surface != to)
                .expect("left");
            let ui = rig.shell.ui(left.surface).expect("ui");
            assert_eq!((ui.min_width, ui.min_height), (1920.0, 1080.0), "its size");
            let Kind::Label(time) = &ui.widget(left.widgets.time).kind else {
                panic!("the time is no label");
            };
            assert!(!time.is_empty(), "the time stays on the surface left");
            let card = rig.shell.ui(to).expect("ui");
            let card_time = rig
                .screen
                .shown
                .iter()
                .find(|s| s.surface == to)
                .expect("shown");
            assert_eq!(
                ui.widget(left.widgets.time).rect,
                card.widget(card_time.widgets.time).rect,
                "in its place"
            );
            assert!(ui.focus().is_none(), "and nothing takes a key there");
        }
        assert_eq!(rig.shell.failed, None);
    }

    #[test]
    fn the_card_is_where_the_pointer_rests_when_the_lock_is_asked_for() {
        let mut rig = Rig::new(unreachable());
        rig.report(ready(false));
        rig.report(Report::Event(Event::Lock));
        rig.open(1);
        rig.open(2);
        point(&mut rig, 2);
        let (surface, field) = rig.field();
        assert_eq!((surface, card_on(&rig)), (2, 2));
        let sensitive = |rig: &Rig| rig.shell.ui(2).expect("ui").is_sensitive(field);
        assert!(!sensitive(&rig), "not locked yet");
        rig.screen.locked(&mut rig.shell);
        assert!(sensitive(&rig));
    }

    #[test]
    fn the_card_stays_while_its_field_holds_text_and_the_text_is_in_no_other() {
        let mut rig = Rig::locked(unreachable());
        let (_, field) = rig.field();
        rig.shell
            .ui_mut(1)
            .expect("ui")
            .set_field_text(field, "hunt");
        point(&mut rig, 2);
        assert_eq!(card_on(&rig), 1);
        assert_eq!(
            rig.shell.ui(1).expect("ui").password_text(field),
            Some("hunt")
        );
        rig.shell.ui_mut(1).expect("ui").set_field_text(field, "");
        assert_eq!(card_on(&rig), 1, "a move held back is not made up for");
        point(&mut rig, 1);
        point(&mut rig, 2);
        assert_eq!(card_on(&rig), 2, "it moves at the next entry");
        let (_, field) = rig.field();
        assert_eq!(rig.shell.ui(2).expect("ui").password_text(field), Some(""));
    }

    #[test]
    fn the_card_stays_while_a_password_is_checked_and_shows_the_refusal() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        let (mut helper, _) = listener.accept().expect("an attempt");
        helper
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .expect("prompt");
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert!(rig.screen.attempt.is_some(), "a check under way");
        let (surface, field) = rig.field();
        let text = rig.shell.ui(surface).expect("ui").password_text(field);
        assert_eq!(text, Some(""), "the answer took the text");
        point(&mut rig, 2);
        assert_eq!(card_on(&rig), 1, "with no text left in the field");
        helper.write_all(b"FAILURE\n").expect("verdict");
        rig.until_answered();
        assert_eq!(card_on(&rig), 1, "the refusal stays in view");
        let refusal = rig.notice();
        assert!(!refusal.is_empty());
        // The wait after the refusal holds nothing: it goes with the card.
        point(&mut rig, 1);
        point(&mut rig, 2);
        assert_eq!(card_on(&rig), 2);
        assert_eq!(rig.notice(), refusal, "with its message");
        let (_, field) = rig.field();
        let sensitive = |rig: &Rig| rig.shell.ui(2).expect("ui").is_sensitive(field);
        assert!(!sensitive(&rig), "and its wait");
        rig.after_floor();
        assert!(sensitive(&rig));
    }

    #[test]
    fn the_card_stays_while_its_menu_or_a_confirmation_is_open() {
        let mut rig = Rig::locked(unreachable());
        let card = rig.screen.card().expect("a card").1;
        for (open, close) in [
            (card.menu_button, card.menu_button),
            (card.restart, card.cancel),
            (card.power_off, card.cancel),
        ] {
            rig.screen.clicked(&mut rig.shell, 1, open);
            point(&mut rig, 2);
            assert_eq!(card_on(&rig), 1, "held by {open:?}");
            rig.screen.clicked(&mut rig.shell, 1, close);
            point(&mut rig, 1);
        }
        point(&mut rig, 2);
        assert_eq!(card_on(&rig), 2, "closed, they hold nothing");
    }

    #[test]
    fn the_card_goes_where_the_pointer_is_when_its_output_leaves() {
        let mut rig = Rig::locked(unreachable());
        rig.open(3);
        assert_eq!(card_on(&rig), 1, "a new surface does not take it");
        let (_, field) = rig.field();
        rig.shell
            .ui_mut(1)
            .expect("ui")
            .set_field_text(field, "hunt");
        point(&mut rig, 3);
        assert_eq!(card_on(&rig), 1, "held by the text");
        rig.shell.uis.retain(|(surface, _)| *surface != 1);
        rig.screen.closed(&mut rig.shell, 1);
        assert_eq!(card_on(&rig), 3, "the pointer's, not the first one left");
        let (_, field) = rig.field();
        assert_eq!(
            rig.shell.ui(3).expect("ui").password_text(field),
            Some(""),
            "dropped"
        );
        // Another output leaves, the one the compositor gives the keyboard to as well.
        rig.shell.uis.retain(|(surface, _)| *surface != 2);
        rig.screen.closed(&mut rig.shell, 2);
        assert_eq!(card_on(&rig), 3, "the card stays");
    }

    #[test]
    fn the_card_of_a_new_lock_starts_on_the_first_surface() {
        let mut rig = Rig::locked(unreachable());
        point(&mut rig, 2);
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        assert_eq!(rig.screen.under_pointer, None, "no surface entered yet");
        rig.open(3);
        rig.open(4);
        assert_eq!(card_on(&rig), 3);
    }

    #[test]
    fn a_question_left_open_does_not_hold_the_next_card() {
        let mut rig = Rig::locked(unreachable());
        let card = rig.screen.card().expect("a card").1;
        rig.screen.clicked(&mut rig.shell, 1, card.restart);
        point(&mut rig, 2);
        assert_eq!(card_on(&rig), 1, "held by its question");
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        rig.open(3);
        rig.open(4);
        rig.screen.locked(&mut rig.shell);
        point(&mut rig, 4);
        assert_eq!(card_on(&rig), 4, "the new lock asks nothing");
    }

    #[test]
    fn the_card_stays_for_a_pointer_on_something_else() {
        let mut rig = Rig::locked(unreachable());
        // A popup of the card, such as its field's menu, is no lock surface.
        rig.screen.pointer(&mut rig.shell, 99, true);
        assert_eq!(card_on(&rig), 1);
        assert_eq!(rig.screen.under_pointer, None);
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
    fn an_inhibitor_kept_through_the_loss_goes_once_the_lock_is_drawn() {
        for (answer, goes) in [(Report::Inhibiting, 1), (Report::InhibitorRefused, 0)] {
            let mut rig = Rig::new(unreachable());
            rig.report(ready(false));
            rig.report(lost());
            rig.report(Report::Ready {
                locked_hint: false,
                preparing_for_sleep: true,
            });
            rig.report(answer);
            rig.open(1);
            rig.screen.locked(&mut rig.shell);
            let release = |calls: Vec<Call>| {
                let released = |call: &&Call| **call == Call::ReleaseInhibitor;
                calls.iter().filter(released).count()
            };
            assert_eq!(release(rig.calls()), 0, "not drawn yet");
            rig.screen.drawn(&mut rig.shell, 1);
            assert_eq!(release(rig.calls()), goes);
        }
    }

    #[test]
    fn the_inhibitor_goes_once_every_surface_is_drawn_before_sleep() {
        let mut rig = Rig::new(unreachable());
        rig.report(ready(false));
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
    fn a_fatal_report_before_the_first_answer_ends_the_run() {
        let mut rig = Rig::new(unreachable());
        rig.report(Report::Event(Event::Fatal(Fatal::BusLost)));
        assert!(rig.shell.failed.is_some());
    }

    #[test]
    fn a_request_after_the_failure_is_not_run() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.report(Report::Event(Event::Fatal(Fatal::BusLost)));
        rig.report(Report::Event(Event::Unlock));
        rig.type_and_submit("hunter2");
        rig.after_floor();
        assert_eq!(rig.shell.unlocks, 0);
        assert_eq!(rig.calls(), Vec::<Call>::new());
        assert!(listener.accept().is_err(), "no attempt");
        // Nor a lock asked for of a compositor that ended the last one.
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        rig.screen.turn(&mut rig.shell, Instant::now() + 2 * RETRY);
        assert_eq!(rig.shell.locks, 1);
    }

    fn lost() -> Report {
        Report::Event(Event::BusLost)
    }

    /// What the field holds.
    fn typed(rig: &Rig) -> String {
        let (surface, field) = rig.field();
        let ui = rig.shell.ui(surface).expect("ui");
        ui.password_text(field).expect("a password").to_owned()
    }

    /// Types `password` and leaves it in the field.
    fn type_only(rig: &mut Rig, password: &str) {
        let (surface, field) = rig.field();
        let ui = rig.shell.ui_mut(surface).expect("ui");
        ui.set_field_text(field, password);
    }

    fn takes_input(rig: &Rig) -> bool {
        let (surface, field) = rig.field();
        rig.shell.ui(surface).expect("ui").is_sensitive(field)
    }

    fn enter(rig: &mut Rig) {
        let (surface, field) = rig.field();
        rig.screen.activated(&mut rig.shell, surface, field);
    }

    #[test]
    fn the_right_password_without_the_bus_waits_for_one_enter_at_the_return() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.report(lost());
        assert_eq!(rig.notice(), "", "nothing is said before Enter");
        for _ in 0..2 {
            rig.type_and_submit("hunter2");
            assert_eq!(rig.notice(), UNAVAILABLE);
            assert_eq!(typed(&rig), "hunter2");
            assert!(takes_input(&rig));
        }
        rig.after_floor();
        assert!(listener.accept().is_err(), "no connection to the helper");
        assert_eq!(rig.calls(), Vec::<Call>::new());
        assert_eq!((rig.shell.unlocks, rig.shell.locks), (0, 1));
        assert_eq!(rig.shell.failed, None);

        rig.report(ready(false));
        assert_eq!(
            rig.calls(),
            [
                Call::SetLockedHint(true),
                Call::TakeInhibitor,
                Call::AskSeal
            ]
        );
        assert_eq!(rig.notice(), "");
        assert_eq!(typed(&rig), "hunter2");
        rig.after_floor();
        assert!(listener.accept().is_err(), "nothing is submitted by itself");
        assert_eq!(rig.shell.failed, None, "a return is no second Ready");

        enter(&mut rig);
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .expect("prompt");
        rig.screen.turn(&mut rig.shell, Instant::now());
        stream.write_all(b"SUCCESS\n").expect("verdict");
        rig.until_answered();
        assert_eq!(rig.shell.unlocks, 1);
    }

    #[test]
    fn a_loss_before_the_prompt_closes_the_helper_and_keeps_the_text() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        rig.report(lost());
        assert!(rig.screen.attempt.is_none());
        assert_eq!(sent_after_the_prompt(&mut rig, &listener), "athanor-lock\n");
        assert_eq!(rig.notice(), UNAVAILABLE);
        assert_eq!(typed(&rig), "hunter2");
        rig.after_floor();
        assert!(takes_input(&rig));
        assert_eq!(rig.shell.unlocks, 0);
    }

    /// An attempt of `password` whose helper asked for it and has it, and the helper's end.
    fn answered(rig: &mut Rig, listener: &UnixListener) -> std::os::unix::net::UnixStream {
        rig.type_and_submit("hunter2");
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .expect("prompt");
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(typed(rig), "", "the password left the field");
        stream
    }

    #[test]
    fn a_verdict_after_the_loss_counts_once_the_helper_has_the_password() {
        for (verdict, unlocks, notice) in [
            ("SUCCESS\n", 1, None),
            ("FAILURE\n", 0, Some(WRONG_PASSWORD)),
            ("", 0, Some(UNAVAILABLE)),
        ] {
            let (socket, listener) = listening();
            let mut rig = Rig::locked(socket);
            let mut stream = answered(&mut rig, &listener);
            rig.report(lost());
            assert!(rig.screen.attempt.is_some(), "waits for PAM's answer");
            stream.write_all(verdict.as_bytes()).expect("verdict");
            drop(stream);
            rig.until_answered();
            assert_eq!(rig.shell.unlocks, unlocks, "{verdict:?}");
            if let Some(notice) = notice {
                assert_eq!(rig.notice(), notice, "{verdict:?}");
            }
        }
    }

    #[test]
    fn a_refusal_before_the_prompt_keeps_the_text() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.type_and_submit("hunter2");
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream.write_all(b"FAILURE\n").expect("verdict");
        rig.until_answered();
        assert_eq!(rig.notice(), UNAVAILABLE);
        assert_eq!(typed(&rig), "hunter2");
        rig.after_floor();
        assert!(takes_input(&rig));
    }

    /// The end of the helper's stream can be read before the loss of the bus that caused it.
    #[test]
    fn an_end_without_a_verdict_waits_to_know_whether_the_bus_is_there() {
        for gone in [true, false] {
            let (socket, listener) = listening();
            let mut rig = Rig::locked(socket);
            drop(answered(&mut rig, &listener));
            rig.until_answered();
            assert_eq!(rig.notice(), "", "nothing is said yet");
            assert_eq!(rig.calls(), [Call::AskBus]);
            rig.after_floor();
            assert!(!takes_input(&rig));
            type_only(&mut rig, "h");
            enter(&mut rig);
            assert!(listener.accept().is_err(), "no attempt beside it");
            type_only(&mut rig, "");
            point(&mut rig, 2);
            assert_eq!(card_on(&rig), 1, "the card waits with it");
            rig.report(if gone { lost() } else { Report::BusHeld });
            assert_eq!(rig.notice(), if gone { UNAVAILABLE } else { TRY_AGAIN });
            rig.after_floor();
            assert!(takes_input(&rig));
            // A second answer says nothing of another attempt.
            rig.report(Report::BusHeld);
            assert_eq!(rig.notice(), if gone { UNAVAILABLE } else { TRY_AGAIN });
        }
    }

    #[test]
    fn a_question_about_the_bus_goes_with_its_attempt() {
        let mut rig = Rig::locked(unreachable());
        rig.type_and_submit("hunter2");
        rig.report(Report::Event(Event::PrepareForSleep(true)));
        rig.report(Report::Event(Event::PrepareForSleep(false)));
        rig.report(Report::BusHeld);
        assert_eq!(rig.notice(), "");
    }

    #[test]
    fn the_return_takes_away_its_own_notice_alone() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        let mut stream = answered(&mut rig, &listener);
        stream.write_all(b"FAILURE\n").expect("verdict");
        rig.until_answered();
        rig.report(lost());
        rig.report(ready(true));
        assert_eq!(rig.notice(), WRONG_PASSWORD);
    }

    #[test]
    fn the_return_locks_an_unlocked_session() {
        for order in [false, true] {
            let mut rig = Rig::new(unreachable());
            rig.report(ready(false));
            rig.calls();
            rig.report(lost());
            if order {
                rig.report(Report::Event(Event::Lock));
            }
            rig.screen.turn(&mut rig.shell, Instant::now());
            assert_eq!(rig.shell.locks, u32::from(order), "a loss locks nothing");
            rig.report(ready(false));
            assert_eq!(rig.shell.locks, 1);
            let calls = rig.calls();
            assert!(calls.contains(&Call::SetLockedHint(true)));
            assert!(calls.contains(&Call::TakeInhibitor));
        }
    }

    #[test]
    fn a_sleep_in_progress_at_the_return_clears_the_field() {
        let mut rig = Rig::locked(unreachable());
        rig.report(lost());
        rig.type_and_submit("hunter2");
        rig.report(Report::Ready {
            locked_hint: true,
            preparing_for_sleep: true,
        });
        assert_eq!(typed(&rig), "");
    }

    #[test]
    fn a_compositor_that_ends_the_lock_without_the_bus_is_asked_again() {
        let mut rig = Rig::locked(unreachable());
        rig.report(lost());
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        rig.screen.turn(&mut rig.shell, Instant::now() + 2 * RETRY);
        assert_eq!((rig.shell.locks, rig.shell.unlocks), (2, 0));
        rig.open(3);
        rig.screen.locked(&mut rig.shell);
        rig.type_and_submit("hunter2");
        assert_eq!(rig.notice(), UNAVAILABLE);
    }

    /// The least and the most the clocks say the machine has slept, in milliseconds.
    type Clocks = Rc<Cell<(u64, u64)>>;

    /// Gives the screen clocks the test moves, from two reads 2 ms apart.
    fn clocks(rig: &mut Rig) -> Clocks {
        let clocks: Clocks = Rc::new(Cell::new((1_000, 1_002)));
        let read = Rc::clone(&clocks);
        rig.screen.sleeps = Sleeps::over(Box::new(move || {
            let (least, most) = read.get();
            Some((Duration::from_millis(least), Duration::from_millis(most)))
        }));
        clocks
    }

    #[test]
    fn the_error_of_two_reads_is_no_sleep() {
        let mut rig = Rig::locked(unreachable());
        let clocks = clocks(&mut rig);
        rig.report(lost());
        type_only(&mut rig, "hunter2");
        for read in [(998, 1_001), (1_050, 1_060), (1_000, 1_900), (1_101, 1_102)] {
            clocks.set(read);
            rig.screen.turn(&mut rig.shell, Instant::now());
        }
        assert_eq!(typed(&rig), "hunter2");
        // More than 100 ms after the 1_001 of the first.
        clocks.set((1_102, 1_103));
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(typed(&rig), "");
        // Counted once.
        type_only(&mut rig, "hunter2");
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(typed(&rig), "hunter2");
    }

    #[test]
    fn a_sleep_that_was_acted_on_is_the_new_reference() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        let clocks = clocks(&mut rig);
        rig.report(lost());
        clocks.set((9_000, 9_001));
        rig.screen.turn(&mut rig.shell, Instant::now());
        // Typed after the resume: it stays, with its notice, for its own time.
        rig.type_and_submit("hunter2");
        for _ in 0..29 {
            pass(&mut rig, Duration::from_secs(1));
            assert_eq!(typed(&rig), "hunter2");
            assert_eq!(rig.notice(), UNAVAILABLE);
        }
        pass(&mut rig, Duration::from_secs(1));
        assert_eq!(typed(&rig), "");
        // A second sleep of the same absence is found again.
        type_only(&mut rig, "hunter2");
        clocks.set((19_000, 19_001));
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(typed(&rig), "");
        // A later loss with no sleep since cancels nothing.
        rig.report(ready(true));
        let mut stream = answered(&mut rig, &listener);
        rig.report(lost());
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert!(rig.screen.attempt.is_some());
        stream.write_all(b"SUCCESS\n").expect("verdict");
        rig.until_answered();
        assert_eq!(rig.shell.unlocks, 1);
    }

    #[test]
    fn a_sleep_without_the_bus_clears_the_field_before_the_next_key() {
        let mut rig = Rig::locked(unreachable());
        let clocks = clocks(&mut rig);
        rig.report(lost());
        rig.type_and_submit("hunter2");
        clocks.set((9_000, 9_001));
        let key = Key::Text("x".into());
        assert!(!rig
            .screen
            .pressed(&mut rig.shell, 1, &key, KeyModifiers::default()));
        assert_eq!(typed(&rig), "", "before the key is typed");
        assert_eq!(rig.notice(), "");
        // Enter as the first key finds nothing to submit.
        type_only(&mut rig, "hunter2");
        clocks.set((19_000, 19_001));
        enter(&mut rig);
        assert_eq!((typed(&rig).as_str(), rig.notice().as_str()), ("", ""));
    }

    #[test]
    fn a_sleep_without_the_bus_comes_before_the_helpers_answer() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        let clocks = clocks(&mut rig);
        let mut stream = answered(&mut rig, &listener);
        rig.report(lost());
        stream.write_all(b"SUCCESS\n").expect("verdict");
        clocks.set((9_000, 9_001));
        rig.until_answered();
        assert_eq!(rig.shell.unlocks, 0);
        rig.after_floor();
        assert!(takes_input(&rig));
    }

    #[test]
    fn a_sleep_before_the_loss_is_seen_clears_the_field() {
        let mut rig = Rig::locked(unreachable());
        let clocks = clocks(&mut rig);
        type_only(&mut rig, "hunter2");
        clocks.set((9_000, 9_001));
        rig.report(lost());
        assert_eq!(typed(&rig), "");
    }

    #[test]
    fn a_sleep_with_no_key_after_it_clears_the_field_at_the_return() {
        let mut rig = Rig::locked(unreachable());
        let clocks = clocks(&mut rig);
        rig.report(lost());
        type_only(&mut rig, "hunter2");
        clocks.set((9_000, 9_001));
        rig.report(ready(true));
        assert_eq!(typed(&rig), "", "before Enter can submit it");
    }

    #[test]
    fn a_sleep_logind_announced_is_not_counted_again() {
        let mut rig = Rig::locked(unreachable());
        let clocks = clocks(&mut rig);
        rig.report(Report::Event(Event::PrepareForSleep(true)));
        clocks.set((9_000, 9_001));
        rig.report(Report::Event(Event::PrepareForSleep(false)));
        type_only(&mut rig, "hunter2");
        rig.report(lost());
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(typed(&rig), "hunter2");
    }

    #[test]
    fn a_sleep_logind_has_not_told_yet_leaves_enter_nothing_to_submit() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        let clocks = clocks(&mut rig);
        type_only(&mut rig, "hunter2");
        clocks.set((9_000, 9_001));
        enter(&mut rig);
        assert!(rig.screen.attempt.is_none());
        let refused = listener.accept().map(|_| ()).map_err(|error| error.kind());
        assert_eq!(refused, Err(ErrorKind::WouldBlock), "no connection");
        assert_eq!((typed(&rig).as_str(), rig.notice().as_str()), ("", ""));
    }

    #[test]
    fn a_sleep_logind_has_not_told_yet_comes_before_the_helpers_answer() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        let clocks = clocks(&mut rig);
        let mut stream = answered(&mut rig, &listener);
        stream.write_all(b"SUCCESS\n").expect("verdict");
        clocks.set((9_000, 9_001));
        rig.until_answered();
        assert_eq!(rig.shell.unlocks, 0);
        rig.after_floor();
        assert!(takes_input(&rig));
    }

    #[test]
    fn a_sleep_the_clocks_show_locks_no_unlocked_session_while_the_bus_is_there() {
        let mut rig = Rig::new(unreachable());
        let clocks = clocks(&mut rig);
        rig.report(ready(false));
        clocks.set((9_000, 9_001));
        rig.screen.turn(&mut rig.shell, Instant::now());
        rig.report(Report::Status(Status::default()));
        assert_eq!(rig.shell.locks, 0);
    }

    #[test]
    fn a_text_typed_after_the_resume_stays_and_opens_the_session() {
        // The sleep comes before the lock, unannounced; logind tells of it before the text; or
        // logind has not told of it yet.
        for sleep in ["before the lock", "announced", "not told yet"] {
            let (socket, listener) = listening();
            let mut rig = Rig::new(socket);
            let clocks = clocks(&mut rig);
            rig.report(ready(false));
            if sleep == "before the lock" {
                clocks.set((9_000, 9_001));
            }
            rig.report(Report::Event(Event::Lock));
            rig.open(1);
            rig.screen.locked(&mut rig.shell);
            if sleep == "announced" {
                rig.report(Report::Event(Event::PrepareForSleep(true)));
                clocks.set((9_000, 9_001));
                rig.report(Report::Event(Event::PrepareForSleep(false)));
            }
            if sleep == "not told yet" {
                clocks.set((9_000, 9_001));
            }
            // The first key finds the field empty.
            arrow(&mut rig);
            type_only(&mut rig, "hunter2");
            arrow(&mut rig);
            rig.screen.turn(&mut rig.shell, Instant::now());
            assert_eq!(typed(&rig), "hunter2", "{sleep}");
            let mut stream = answered(&mut rig, &listener);
            stream.write_all(b"SUCCESS\n").expect("verdict");
            rig.until_answered();
            assert_eq!(rig.shell.unlocks, 1, "{sleep}");
        }
    }

    #[test]
    fn a_sleep_without_the_bus_locks_an_unlocked_session_within_a_second() {
        let mut rig = Rig::new(unreachable());
        let clocks = clocks(&mut rig);
        rig.report(ready(false));
        rig.report(lost());
        let now = Instant::now();
        rig.screen.turn(&mut rig.shell, now);
        assert_eq!(rig.shell.locks, 0);
        let wake = rig.screen.woken_at.expect("a wake-up");
        assert!(wake <= now + Duration::from_secs(1));
        // Turns before it do not put it off.
        rig.screen
            .turn(&mut rig.shell, now + Duration::from_millis(500));
        assert_eq!(rig.screen.woken_at, Some(wake));
        clocks.set((9_000, 9_001));
        rig.screen.turn(&mut rig.shell, wake);
        assert_eq!(rig.shell.locks, 1);
    }

    #[test]
    fn the_clocks_are_on_no_timer_while_the_bus_is_there() {
        let mut rig = Rig::new(unreachable());
        rig.report(ready(false));
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(rig.screen.look, None);
        rig.report(lost());
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert!(rig.screen.look.is_some());
        rig.report(ready(false));
        rig.screen.turn(&mut rig.shell, Instant::now());
        assert_eq!(rig.screen.look, None);
    }

    /// `time` passes for a text left in the field, then a turn.
    fn pass(rig: &mut Rig, time: Duration) {
        rig.screen.kept = rig.screen.kept.and_then(|at| at.checked_sub(time));
        rig.screen.turn(&mut rig.shell, Instant::now());
    }

    /// A key that changes nothing, in the field.
    fn arrow(rig: &mut Rig) {
        let (surface, _) = rig.field();
        let none = KeyModifiers::default();
        assert!(!rig
            .screen
            .pressed(&mut rig.shell, surface, &Key::Left, none));
    }

    /// A key that leaves `text` in the field.
    fn edit(rig: &mut Rig, text: &str) {
        type_only(rig, text);
        let (surface, field) = rig.field();
        rig.screen.edited(&mut rig.shell, surface, field);
    }

    #[test]
    fn a_text_enter_could_not_submit_leaves_the_field_and_not_its_notice() {
        for away in [true, false] {
            let (socket, listener) = listening();
            let mut rig = Rig::locked(socket);
            if away {
                rig.report(lost());
            }
            rig.type_and_submit("hunter2");
            if !away {
                let (mut stream, _) = listener.accept().expect("an attempt");
                stream.write_all(b"FAILURE\n").expect("verdict");
                rig.until_answered();
            }
            pass(&mut rig, KEPT - Duration::from_secs(1));
            assert_eq!(typed(&rig), "hunter2");
            pass(&mut rig, Duration::from_secs(1));
            assert_eq!(typed(&rig), "");
            assert_eq!(rig.notice(), UNAVAILABLE);
        }
    }

    #[test]
    fn a_text_left_in_the_field_goes_after_the_return_too() {
        for by_a_turn in [true, false] {
            let (socket, listener) = listening();
            let mut rig = Rig::locked(socket);
            rig.report(lost());
            rig.type_and_submit("hunter2");
            rig.report(ready(true));
            rig.screen.turn(&mut rig.shell, Instant::now());
            assert_eq!(typed(&rig), "hunter2");
            let end = rig.screen.kept.expect("an end");
            assert!(rig.screen.woken_at.is_some_and(|at| at <= end));
            if by_a_turn {
                pass(&mut rig, KEPT);
                assert_eq!(typed(&rig), "");
            } else {
                // Enter comes before the turn that is due.
                rig.screen.kept = end.checked_sub(KEPT);
            }
            enter(&mut rig);
            assert_eq!(typed(&rig), "");
            assert!(listener.accept().is_err(), "nothing to submit");
        }
    }

    #[test]
    fn a_text_left_in_the_field_opens_the_session_with_one_enter_in_time() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.report(lost());
        rig.type_and_submit("hunter2");
        assert!(listener.accept().is_err(), "refused");
        rig.report(ready(true));
        pass(&mut rig, KEPT - Duration::from_secs(1));
        enter(&mut rig);
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \nSUCCESS\n")
            .expect("answers");
        rig.until_answered();
        assert_eq!(rig.screen.kept, None, "an Enter that submits ends it");
        assert_eq!(rig.shell.unlocks, 1);
    }

    /// The text goes at its time even while an attempt waits for the helper to ask, which then
    /// finds an empty field and gets no answer (LP8, LP10).
    #[test]
    fn a_helper_that_asks_late_gets_no_text_past_its_time() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.report(lost());
        rig.type_and_submit("hunter2");
        rig.report(ready(true));
        pass(&mut rig, KEPT - Duration::from_secs(1));
        enter(&mut rig);
        let (mut stream, _) = listener.accept().expect("an attempt");
        pass(&mut rig, Duration::from_millis(500));
        assert_eq!(typed(&rig), "hunter2");
        let end = rig.screen.kept.expect("an end");
        assert!(rig.screen.woken_at.is_some_and(|at| at <= end));
        pass(&mut rig, Duration::from_millis(500));
        assert_eq!(typed(&rig), "");
        stream
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \nSUCCESS\n")
            .expect("asks");
        rig.until_answered();
        rig.report(Report::BusHeld);
        assert_eq!(rig.shell.unlocks, 0);
        assert_eq!(rig.notice(), TRY_AGAIN);
    }

    /// A change of the text with no key before it, as an input method makes, renews no text
    /// whose time has passed.
    #[test]
    fn a_change_past_the_time_renews_nothing() {
        let mut rig = Rig::locked(unreachable());
        rig.report(lost());
        rig.type_and_submit("hunter2");
        rig.screen.kept = rig.screen.kept.and_then(|at| at.checked_sub(KEPT));
        edit(&mut rig, "hunter2x");
        assert_eq!(typed(&rig), "");
        assert_eq!(rig.screen.kept, None);
    }

    /// The 30 s run from the Enter that could not submit, or from a later key that changed the
    /// text, wherever the bus is (LP10).
    #[test]
    fn the_time_of_a_text_left_in_the_field_starts_at_enter_or_at_a_later_change() {
        type Act = fn(&mut Rig);
        let acts: [(&str, Act, bool); 4] = [
            ("nothing", |_| {}, false),
            ("a character", |rig| edit(rig, "hunter2x"), true),
            (
                "Shift and arrows",
                |rig| {
                    let (surface, _) = rig.field();
                    let mut shift = KeyModifiers::default();
                    shift.shift = true;
                    for modifiers in [KeyModifiers::default(), shift] {
                        rig.screen
                            .pressed(&mut rig.shell, surface, &Key::Left, modifiers);
                    }
                },
                false,
            ),
            ("Enter again", enter, false),
        ];
        let seconds = Duration::from_secs;
        for (name, act, again) in acts {
            // When the bus returns: never, before the act, or after the first 30 s.
            for back in [None, Some(10), Some(40)] {
                let case = format!("{name}, the bus back at {back:?}");
                let mut rig = Rig::locked(unreachable());
                rig.report(lost());
                rig.type_and_submit("hunter2");
                pass(&mut rig, seconds(10));
                // With the bus back, Enter reaches the helper: the next test's case.
                if back == Some(10) && name != "Enter again" {
                    rig.report(ready(true));
                }
                pass(&mut rig, seconds(10));
                act(&mut rig);
                pass(&mut rig, seconds(9));
                assert_ne!(typed(&rig), "", "29 s, {case}");
                pass(&mut rig, seconds(1));
                assert_eq!(!typed(&rig).is_empty(), again, "30 s, {case}");
                if again {
                    pass(&mut rig, seconds(10));
                    if back == Some(40) {
                        rig.report(ready(true));
                    }
                    pass(&mut rig, seconds(9));
                    assert_ne!(typed(&rig), "", "49 s, {case}");
                    pass(&mut rig, seconds(1));
                    assert_eq!(typed(&rig), "", "50 s, {case}");
                }
            }
        }
    }

    /// Enter again at the return, to a helper that still refuses, gives the text no more time.
    #[test]
    fn an_enter_the_helper_refuses_gives_the_text_no_more_time() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.report(lost());
        rig.type_and_submit("hunter2");
        rig.report(ready(true));
        pass(&mut rig, Duration::from_secs(20));
        enter(&mut rig);
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream.write_all(b"FAILURE\n").expect("verdict");
        rig.until_answered();
        assert_eq!(typed(&rig), "hunter2");
        pass(&mut rig, Duration::from_secs(10));
        assert_eq!(typed(&rig), "");
    }

    #[test]
    fn a_key_in_the_field_gives_its_text_the_whole_time_again() {
        let mut rig = Rig::locked(unreachable());
        rig.report(lost());
        rig.type_and_submit("hunter");
        pass(&mut rig, KEPT - Duration::from_secs(1));
        edit(&mut rig, "hunter2");
        pass(&mut rig, KEPT - Duration::from_secs(1));
        assert_eq!(typed(&rig), "hunter2");
        arrow(&mut rig);
        assert_eq!(typed(&rig), "hunter2");
        pass(&mut rig, Duration::from_secs(1));
        assert_eq!(typed(&rig), "", "a key that changed nothing gives no time");
        // The first key after the time finds an empty field.
        rig.type_and_submit("hunter2");
        rig.screen.kept = rig.screen.kept.and_then(|at| at.checked_sub(KEPT));
        arrow(&mut rig);
        assert_eq!(typed(&rig), "");
    }

    #[test]
    fn a_text_nobody_submits_leaves_the_field_two_minutes_after_the_last_change() {
        for by_a_turn in [true, false] {
            let (socket, listener) = listening();
            let mut rig = Rig::locked(socket);
            edit(&mut rig, "hunter");
            pass(&mut rig, TYPED - Duration::from_secs(1));
            edit(&mut rig, "hunter2");
            pass(&mut rig, TYPED - Duration::from_secs(1));
            assert_eq!(typed(&rig), "hunter2");
            if by_a_turn {
                pass(&mut rig, Duration::from_secs(1));
                assert_eq!(typed(&rig), "");
            } else {
                // Enter comes before the turn that is due.
                rig.screen.kept = rig.screen.kept.and_then(|at| at.checked_sub(TYPED));
            }
            enter(&mut rig);
            assert_eq!(typed(&rig), "");
            assert!(listener.accept().is_err(), "nothing to submit");
            assert_eq!(rig.notice(), "");
        }
    }

    #[test]
    fn a_text_typed_two_minutes_ago_less_one_second_still_opens_the_session() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        edit(&mut rig, "hunter2");
        pass(&mut rig, TYPED - Duration::from_secs(1));
        enter(&mut rig);
        let (mut stream, _) = listener.accept().expect("an attempt");
        stream
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \nSUCCESS\n")
            .expect("answers");
        rig.until_answered();
        assert_eq!(rig.shell.unlocks, 1);
    }

    /// The Enter that starts an attempt gives the text its time again, and no more than that: a
    /// helper that asks later gets nothing (LP8).
    #[test]
    fn a_text_the_helper_does_not_ask_for_goes_two_minutes_after_enter() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        edit(&mut rig, "hunter2");
        pass(&mut rig, TYPED - Duration::from_secs(1));
        enter(&mut rig);
        let (mut stream, _) = listener.accept().expect("an attempt");
        pass(&mut rig, TYPED - Duration::from_secs(1));
        assert_eq!(typed(&rig), "hunter2");
        pass(&mut rig, Duration::from_secs(1));
        assert_eq!(typed(&rig), "");
        stream
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \nSUCCESS\n")
            .expect("asks");
        rig.until_answered();
        rig.report(Report::BusHeld);
        assert_eq!(rig.shell.unlocks, 0);
        assert_eq!(rig.notice(), TRY_AGAIN);
    }

    /// The key pressed in the field for real, and its event as the program hands it over.
    fn key_in_field(rig: &mut Rig, key: Key) {
        let (surface, _) = rig.field();
        let ui = rig.shell.ui_mut(surface).expect("ui");
        if let Some(athanor_sal::Event::Edited(field)) = ui.key(key) {
            rig.screen.edited(&mut rig.shell, surface, field);
        }
    }

    #[test]
    fn a_key_that_deletes_nothing_gives_the_text_no_time() {
        for refused in [false, true] {
            let mut rig = Rig::locked(unreachable());
            rig.report(lost());
            key_in_field(&mut rig, Key::Text("hunter2".into()));
            if refused {
                enter(&mut rig);
            }
            pass(&mut rig, Duration::from_secs(20));
            let end = rig.screen.kept.expect("an end");
            for _ in 0..3 {
                key_in_field(&mut rig, Key::Delete);
                key_in_field(&mut rig, Key::ControlDelete);
            }
            key_in_field(&mut rig, Key::Home);
            for _ in 0..3 {
                key_in_field(&mut rig, Key::Backspace);
                key_in_field(&mut rig, Key::ControlBackspace);
            }
            assert_eq!(typed(&rig), "hunter2");
            assert_eq!(rig.screen.kept, Some(end), "refused {refused}");
            key_in_field(&mut rig, Key::Delete);
            assert_eq!(typed(&rig), "unter2");
            assert!(rig.screen.kept > Some(end), "refused {refused}");
        }
    }

    /// The 30 s of LP10 replace the two minutes for a text that Enter could not submit.
    #[test]
    fn a_typed_text_enter_could_not_submit_has_thirty_seconds() {
        let mut rig = Rig::locked(unreachable());
        rig.report(lost());
        edit(&mut rig, "hunter2");
        enter(&mut rig);
        pass(&mut rig, KEPT - Duration::from_secs(1));
        assert_eq!(typed(&rig), "hunter2");
        pass(&mut rig, Duration::from_secs(1));
        assert_eq!(typed(&rig), "");
    }

    #[test]
    fn a_text_emptied_by_hand_leaves_the_next_one_two_minutes() {
        let (socket, listener) = listening();
        let mut rig = Rig::locked(socket);
        rig.report(lost());
        rig.type_and_submit("hunter2");
        edit(&mut rig, "");
        assert_eq!(rig.screen.kept, None);
        edit(&mut rig, "hunter2");
        pass(&mut rig, TYPED - Duration::from_secs(1));
        assert_eq!(typed(&rig), "hunter2", "never submitted");
        pass(&mut rig, Duration::from_secs(1));
        assert_eq!(typed(&rig), "");
        rig.report(ready(true));
        enter(&mut rig);
        assert!(listener.accept().is_err(), "nothing to submit");
    }

    #[test]
    fn a_lock_knows_nothing_of_the_text_left_in_the_last_ones_field() {
        let mut rig = Rig::locked(unreachable());
        rig.report(lost());
        rig.type_and_submit("hunter2");
        assert!(rig.screen.kept.is_some());
        rig.shell.uis.clear();
        rig.screen.finished(&mut rig.shell);
        assert_eq!(rig.screen.kept, None);
    }

    /// The clocks of this machine, which does not sleep during a test.
    #[test]
    fn the_machines_clocks_show_no_sleep_while_it_is_awake() {
        let mut sleeps = Sleeps::over(Box::new(asleep));
        assert!(sleeps.since.is_some());
        for _ in 0..1_000 {
            assert!(!sleeps.slept());
        }
        assert!(
            Sleeps::over(Box::new(|| None)).slept(),
            "unknown is a sleep"
        );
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
            (
                (|c: &Card| c.restart) as fn(&Card) -> WidgetId,
                Power::Restart,
            ),
            (|c: &Card| c.power_off, Power::PowerOff),
        ] {
            click(&mut rig, pick);
            assert_eq!(rig.calls(), Vec::<Call>::new(), "{power:?} asks first");
            assert!(shown(&rig, |c| c.question) && shown(&rig, |c| c.confirm));
            assert!(
                !shown(&rig, |c| c.restart),
                "the actions give way to the question"
            );
            click(&mut rig, |c| c.cancel);
            assert_eq!(rig.calls(), Vec::<Call>::new(), "Cancel does nothing");
            assert!(shown(&rig, |c| c.restart) && !shown(&rig, |c| c.question));

            click(&mut rig, pick);
            click(&mut rig, |c| c.confirm);
            assert_eq!(rig.calls(), [Call::Power(power)]);
            assert!(
                !shown(&rig, |c| c.question),
                "the question goes once answered"
            );
        }
    }

    #[test]
    fn the_power_actions_wait_for_the_lock_to_hold() {
        let mut rig = Rig::new(unreachable());
        rig.report(ready(false));
        rig.report(Report::Event(Event::Lock));
        rig.open(1);
        rig.calls();
        click(&mut rig, |c| c.suspend);
        assert_eq!(
            rig.calls(),
            Vec::<Call>::new(),
            "not before the compositor's locked"
        );
    }

    #[test]
    fn a_refused_power_action_shows_a_notice_and_the_lock_holds() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::PowerRefused(Power::Restart));
        assert_eq!(rig.notice(), "Restart was refused");
        assert_eq!(rig.shell.unlocks, 0);
        assert_eq!(rig.shell.failed, None);
        assert_eq!(
            rig.screen.machine().map(Machine::state),
            Some(State::Locked)
        );
    }

    #[test]
    fn each_lock_asks_for_the_seal_and_shows_what_it_backs() {
        let mut rig = Rig::new(unreachable());
        rig.report(ready(false));
        rig.report(Report::Event(Event::Lock));
        assert!(rig.calls().contains(&Call::AskSeal));
        rig.open(1);
        let words = |rig: &Rig| {
            let (surface, card) = rig.screen.card().expect("a card");
            match &rig
                .shell
                .ui(surface)
                .expect("ui")
                .widget(card.seal_words)
                .kind
            {
                Kind::Label(text) => text.clone(),
                _ => panic!("the seal's words are no label"),
            }
        };
        assert_eq!(
            words(&rig),
            "Not verified yet",
            "nothing backed before the answer"
        );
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
        let words = match &rig
            .shell
            .ui(surface)
            .expect("ui")
            .widget(card.seal_words)
            .kind
        {
            Kind::Label(text) => text.clone(),
            _ => panic!("the seal's words are no label"),
        };
        assert_eq!(
            words, "Not verified yet",
            "the last lock's Check is not shown"
        );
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
        assert!(matches!(chip, Kind::Button(text) if text == "English (US)"));
    }

    #[test]
    fn the_lock_is_announced_once_it_holds() {
        let mut rig = Rig::new(unreachable());
        rig.report(ready(false));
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
            Some(shows(
                Badge::Cross,
                Some("English (US, intl., with dead keys)"),
            )),
            Some(&("12:00".into(), "Wednesday 30 September".into())),
        );
        let card = widgets.card.expect("a card");
        let notice = card.notice;
        // PAM's longest line, in one word and in many, as the notice shows it, with the
        // accessibility menu shut and open.
        for menu in [false, true] {
            card::show_menu(&mut ui, &card, menu);
            for text in ["W".repeat(4096), "Wide ".repeat(819), REFUSAL_TEXT.into()] {
                ui.set_text(notice, &bounded(&text));
                let (width, height) = ui.layout();
                assert!(
                    width <= 640.0 && height <= 480.0,
                    "menu {menu}: {width}x{height}"
                );
            }
        }
        card::show_menu(&mut ui, &card, false);
        // The power row while it asks, in the catalogue the test runs with (English): a longer
        // translation is not measured here.
        card::show_power(&mut ui, &card, Some(Power::PowerOff));
        let (width, height) = ui.layout();
        assert!(
            width <= 640.0 && height <= 480.0,
            "asking: {width}x{height}"
        );
    }

    /// The text of label or button `id`.
    fn label(ui: &Ui, id: WidgetId) -> String {
        match &ui.widget(id).kind {
            Kind::Label(text) | Kind::Button(text) => text.clone(),
            _ => panic!("not a label"),
        }
    }

    #[test]
    fn a_configured_surface_keeps_the_name_and_the_layout_whole() {
        let texts = ("12:00".to_owned(), "Wednesday 30 September".to_owned());
        // The layout named on a surface the compositor has configured to its output.
        let (mut ui, widgets) = lock_ui(&face(), Some(shows(Badge::Check, None)), Some(&texts));
        let card = widgets.card.expect("a card");
        (ui.min_width, ui.min_height) = (1920.0, 1080.0);
        card::show_layout(&mut ui, &card, Some("English (US)"));
        assert_eq!(label(&ui, card.chip), "English (US)");
        assert_eq!(
            (ui.min_width, ui.min_height),
            (1920.0, 1080.0),
            "the output's size kept"
        );
        // The card moved to a surface already configured, when its output goes.
        let (mut ui, widgets) = lock_ui(&face(), None, Some(&texts));
        (ui.min_width, ui.min_height) = (1920.0, 1080.0);
        let tops = (widgets.top_start, widgets.top_end);
        let card = card::add_card(
            &mut ui,
            tops,
            &face(),
            &shows(Badge::Check, Some("English (US)")),
        );
        assert_eq!(label(&ui, card.name.expect("a name")), "Ada Lovelace");
        assert_eq!(label(&ui, card.chip), "English (US)");
    }

    /// The longest of `msgid`'s texts: itself, and its translations in the lock's catalogs and in
    /// the rig's German one, which the goldens show.
    fn longest(msgid: &str) -> String {
        wordings(msgid)
            .into_iter()
            .max_by_key(|text| text.chars().count())
            .unwrap_or_default()
    }

    /// `msgid` and its translations in the catalogs `longest` reads.
    fn wordings(msgid: &str) -> Vec<String> {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let catalogs = [
            crate_dir.join("po/it.po"),
            crate_dir.join("po/en.po"),
            crate_dir.join("../../../test/shell/locale/lock-de.po"),
        ];
        let wanted = format!("msgid \"{msgid}\"");
        let mut texts = vec![msgid.to_owned()];
        for catalog in catalogs {
            let text = std::fs::read_to_string(&catalog).expect("the catalog");
            let mut lines = text.lines();
            while let Some(line) = lines.next() {
                if line == wanted {
                    let translated = lines
                        .next()
                        .and_then(|line| line.strip_prefix("msgstr \""))
                        .and_then(|line| line.strip_suffix('"'));
                    texts.extend(translated.map(str::to_owned));
                }
            }
        }
        texts
    }

    /// The card's texts of PR 3 at their longest in the catalogs, laid out right to left as the
    /// RTL catalogue lays them out.
    fn translated(ui: &mut Ui, card: &Card) {
        ui.rtl = true;
        for (aid, row) in crate::aids::AIDS.into_iter().zip(card.rows) {
            if let Some(row) = row {
                ui.set_text(row, &longest(&card::aid_name(aid)));
            }
        }
        ui.set_text(card.menu_button, &longest("Accessibility"));
        ui.set_text(
            card.battery,
            &longest("Battery {level}%").replace("{level}", "100"),
        );
        ui.set_text(card.network, &longest("Limited connection"));
    }

    #[test]
    fn the_first_surface_fits_640_by_480_with_the_longest_name_and_layout() {
        // The widest Latin letter, an ideograph, an emoji, the widest ligature, and glyphs wider
        // than the cell the table gives them: a Latin digraph, a Tibetan mark, a three-em dash.
        // With the status row, and apart with the accessibility menu open; in English, and with
        // the longest catalogued texts laid out right to left.
        let rows: Vec<_> = crate::aids::AIDS.iter().map(|aid| (*aid, true)).collect();
        let wides = [
            "W",
            "\u{4E2D}",
            "\u{1F600}",
            "\u{FDFD}",
            "\u{01C4}",
            "\u{0F00}",
            "\u{2E3B}",
        ];
        for (wide, menu, longest) in wides
            .into_iter()
            .flat_map(|wide| [false, true].map(|menu| (wide, menu)))
            .flat_map(|(wide, menu)| [false, true].map(|longest| (wide, menu, longest)))
        {
            let long = crate::account::Account::new(&wide.repeat(4096), "ada");
            let face = Face::new(athanor_style::variant::Variant::Light, Some(long));
            let layout = wide.repeat(4096);
            {
                let shown = Shows {
                    status: Status {
                        battery: Some(100),
                        network: Some(Reach::Limited),
                    },
                    aids: &rows,
                    ..shows(Badge::Cross, Some(layout.as_str()))
                };
                let (mut ui, widgets) = lock_ui(
                    &face,
                    Some(shown),
                    Some(&("12:00".into(), "Wednesday 30 September".into())),
                );
                let card = widgets.card.expect("a card");
                if longest {
                    translated(&mut ui, &card);
                }
                card::show_power(&mut ui, &card, Some(Power::Restart));
                card::show_menu(&mut ui, &card, menu);
                let (width, height) = ui.layout();
                eprintln!("{wide}, menu {menu}, longest {longest}: {width}x{height}");
                assert!(
                    width <= 640.0 && height <= 480.0,
                    "{wide}, menu {menu}, longest {longest}: {width}x{height}"
                );
            }
        }
    }

    /// The logical size of outputs at a scale Settings offers, 100 to 400 %, down to the small
    /// modes a screen still lists, 800x600, 640x480 and 720x400, at 400 %; then those Settings
    /// turned on their side.
    const OUTPUTS: [(f32, f32); 17] = [
        (1920.0, 1080.0),
        (960.0, 540.0),
        (683.0, 384.0),
        (640.0, 360.0),
        (480.0, 270.0),
        (427.0, 240.0),
        (320.0, 180.0),
        (200.0, 150.0),
        (160.0, 120.0),
        (180.0, 100.0),
        (540.0, 960.0),
        (360.0, 640.0),
        (270.0, 480.0),
        (180.0, 320.0),
        (150.0, 200.0),
        (120.0, 160.0),
        (100.0, 180.0),
    ];

    /// The controls the card shows now.
    fn controls(ui: &Ui, card: &Card) -> Vec<WidgetId> {
        [
            card.chip,
            card.menu_button,
            card.suspend,
            card.restart,
            card.power_off,
            card.confirm,
            card.cancel,
        ]
        .into_iter()
        .chain(card.rows.into_iter().flatten())
        .filter(|id| ui.is_visible(*id))
        .collect()
    }

    /// What of a card is cut on its output: the widgets' own size when it is larger, the field
    /// or the notice when it is hidden or not whole inside, and a control shown when it is not
    /// whole inside.
    fn cut(ui: &mut Ui, card: &Card) -> Option<String> {
        let output = (ui.min_width, ui.min_height);
        (ui.min_width, ui.min_height) = (0.0, 0.0);
        let (width, height) = ui.layout();
        (ui.min_width, ui.min_height) = output;
        ui.layout();
        if width > output.0 || height > output.1 {
            return Some(format!("{width}x{height}"));
        }
        let controls = controls(ui, card).into_iter().map(|id| ("control", id));
        [("field", card.field), ("notice", card.notice)]
            .into_iter()
            .chain(controls)
            .find_map(|(name, id)| {
                let r = ui.widget(id).rect;
                let inside =
                    r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= output.0 && r.bottom() <= output.1;
                (!inside || !ui.is_visible(id)).then(|| format!("{name} at {r:?}"))
            })
    }

    /// The lock shows its field, the Caps Lock warning inside it, and its notice on every output,
    /// at rest, with the menu open and while a power action asks; in English and with the longest
    /// texts of the catalogs, the Italian ones among them; with the text as it is and half as
    /// large again, the largest Settings offers.
    #[test]
    fn nothing_of_the_card_is_cut_on_the_outputs_settings_can_scale() {
        let rows: Vec<_> = crate::aids::AIDS.iter().map(|aid| (*aid, true)).collect();
        let texts = ("12:00".to_owned(), "Wednesday 30 September".to_owned());
        let mut notices = wordings(UNAVAILABLE);
        assert!(notices.iter().any(|text| text != UNAVAILABLE), "translated");
        notices.extend([longest(TRY_AGAIN), REFUSAL_TEXT.to_owned()]);
        notices.sort();
        notices.dedup();
        let mut over = Vec::new();
        for output in OUTPUTS {
            for (large, long) in [(false, false), (false, true), (true, false), (true, true)] {
                // The buttons do not shrink with the text: at half as large again the card is 113
                // to 127 wide at the least, too much for 640x480 and 720x400 on their side at
                // 400 %. The lock does not apply Settings' larger text today.
                if large && output.0 < 150.0 {
                    continue;
                }
                for (menu, asking) in [(false, None), (true, None), (false, Some(Power::PowerOff))]
                {
                    for notice in &notices {
                        let shown = Shows {
                            status: Status {
                                battery: Some(100),
                                network: Some(Reach::Limited),
                            },
                            aids: &rows,
                            ..shows(Badge::Check, Some("English (US, intl., with dead keys)"))
                        };
                        let mut theme = look::theme(face().variant);
                        if large {
                            theme.font_size *= 1.5;
                        }
                        let (mut ui, widgets) =
                            themed_ui(theme, &face(), Some(shown), Some(&texts));
                        let card = widgets.card.expect("a card");
                        card::show_power(&mut ui, &card, asking);
                        card::show_menu(&mut ui, &card, menu);
                        if long {
                            translated(&mut ui, &card);
                            ui.set_text(card.seal_words, &longest("System image verified"));
                            ui.set_text(card.suspend, &longest("Suspend"));
                            ui.set_text(card.restart, &longest("Restart"));
                            ui.set_text(card.power_off, &longest("Power Off"));
                            ui.set_text(card.question, &longest("Power off now?"));
                            ui.set_text(card.confirm, &longest("Power Off"));
                            ui.set_text(card.cancel, &longest("Cancel"));
                        }
                        ui.set_text(card.notice, &bounded(notice));
                        (ui.min_width, ui.min_height) = output;
                        let before = controls(&ui, &card);
                        fit::fit(&mut ui, &widgets);
                        let state = format!(
                            "{output:?}, large {large}, long {long}, menu {menu}, {asking:?}, {notice:?}"
                        );
                        eprintln!("{state}: text {}", ui.theme.font_size);
                        assert_eq!(controls(&ui, &card), before, "{state}: a control hidden");
                        if let Some(cut) = cut(&mut ui, &card) {
                            over.push(format!("{state}: {cut}"));
                        }
                    }
                }
            }
        }
        assert!(over.is_empty(), "{} cut: {over:#?}", over.len());
    }

    /// On an output too narrow for the top line, but tall, the card gives up nothing else; on one
    /// too narrow for the rest too, only its text gets smaller.
    #[test]
    fn a_narrow_output_gives_up_only_what_is_too_wide() {
        let texts = ("12:00".to_owned(), "Wednesday 30 September".to_owned());
        let shown = Shows {
            status: Status {
                battery: Some(100),
                network: Some(Reach::Limited),
            },
            ..shows(Badge::Cross, Some("English (US)"))
        };
        let (mut ui, widgets) = lock_ui(&face(), Some(shown), Some(&texts));
        let card = widgets.card.expect("a card");
        translated(&mut ui, &card);
        ui.set_text(card.seal_words, &longest("System image verified"));
        for (output, smaller) in [((360.0, 640.0), false), ((270.0, 480.0), true)] {
            (ui.min_width, ui.min_height) = output;
            fit::fit(&mut ui, &widgets);
            assert_eq!(cut(&mut ui, &card), None);
            for (what, id) in [
                ("the time", widgets.time),
                ("the date", widgets.date),
                ("the initial", card.initial.expect("an initial")),
                ("the name", card.name.expect("a name")),
            ] {
                assert!(ui.is_visible(id), "{what} is given up on {output:?}");
            }
            let room = widgets.room.font_size;
            assert_eq!(ui.theme.font_size < room, smaller, "{output:?}");
        }
    }

    /// A long name is cut to what the card takes of its output's width: it never makes the rest
    /// of the card smaller.
    #[test]
    fn a_long_name_leaves_the_rest_of_the_card_its_size() {
        let name = crate::account::Account::new(&"n".repeat(400), "ada");
        let face = Face::new(face().variant, Some(name));
        for width in (300_u16..=660).step_by(2).map(f32::from) {
            let (mut ui, widgets) = lock_ui(&face, Some(shows(Badge::Check, None)), None);
            let card = widgets.card.expect("a card");
            (ui.min_width, ui.min_height) = (width, 2000.0);
            card::show_name(&mut ui, &card, &face);
            fit::fit(&mut ui, &widgets);
            assert_eq!(ui.theme.font_size, widgets.room.font_size, "{width}");
            assert!(ui.is_visible(card.name.expect("a name")), "{width}");
        }
    }

    /// The status and the seal's words are fitted as they come: each makes the top line wider
    /// than an output that had just the room for the card before it.
    #[test]
    fn a_status_and_a_seal_that_come_later_are_fitted() {
        let status = || {
            Report::Status(Status {
                battery: Some(100),
                network: Some(Reach::Limited),
            })
        };
        for (before, comes) in [
            (None, status()),
            (Some(status()), Report::Seal(Badge::Check)),
        ] {
            let mut rig = Rig::locked(unreachable());
            rig.configure(1, (1280.0, 2000.0));
            if let Some(before) = before {
                rig.report(before);
            }
            let ui = rig.shell.ui_mut(1).expect("ui");
            (ui.min_width, ui.min_height) = (0.0, 0.0);
            let width = ui.layout().0.ceil();
            rig.configure(1, (width, 2000.0));
            let (_, card) = rig.screen.card().expect("a card");
            let top = card.seal_words;
            assert!(rig.shell.ui(1).expect("ui").is_visible(top), "{width}");
            rig.report(comes);
            let ui = rig.shell.ui_mut(1).expect("ui");
            assert!(!ui.is_visible(top), "{width}: too wide, and still shown");
            assert_eq!(cut(ui, &card), None);
        }
    }

    /// A person types blind: the chip names the layout on every output, a long name cut but still
    /// read, and its description is the whole name.
    #[test]
    fn the_chip_names_the_layout_on_every_output() {
        let long = "English (US, intl., with dead keys)";
        for output in OUTPUTS {
            for layout in ["Portuguese", long] {
                let mut rig = Rig::locked(unreachable());
                rig.configure(1, output);
                rig.screen
                    .layout_changed(&mut rig.shell, Some(layout.into()));
                let (_, card) = rig.screen.card().expect("a card");
                let ui = rig.shell.ui_mut(1).expect("ui");
                let Kind::Button(shown) = &ui.widget(card.chip).kind else {
                    panic!("the chip is no button");
                };
                let shown = shown.clone();
                let read = shown == layout || (layout == long && shown.starts_with("English ("));
                assert!(read, "{output:?}: {shown:?}");
                assert_eq!(ui.description(card.chip), Some(layout), "{output:?}");
                assert_eq!(cut(ui, &card), None, "{output:?}");
            }
        }
    }

    /// The card's surface goes from a large output's size to a small one's and back while locked:
    /// nothing is cut, the password typed and the focus stay, and the whole look comes back.
    #[test]
    fn a_change_of_scale_while_locked_keeps_the_card_whole() {
        let mut rig = Rig::locked(unreachable());
        rig.configure(1, (1280.0, 720.0));
        rig.configure(2, (1920.0, 1080.0));
        rig.screen
            .layout_changed(&mut rig.shell, Some("English (US)".into()));
        let (surface, field) = rig.field();
        let ui = rig.shell.ui_mut(surface).expect("ui");
        ui.set_field_text(field, "hunter2");
        let look = |rig: &Rig| {
            let ui = rig.shell.ui(1).expect("ui");
            let (_, card) = rig.screen.card().expect("a card");
            let time = rig.screen.widgets(1).expect("widgets").time;
            let whole = ui.is_visible(time) && ui.is_visible(card.initial.expect("an initial"));
            (
                whole,
                label(ui, card.name.expect("a name")),
                ui.theme.font_size,
                ui.size(),
            )
        };
        let before = look(&rig);
        assert!(before.0);
        for output in OUTPUTS.into_iter().rev() {
            rig.configure(1, output);
            rig.screen.show_notice(&mut rig.shell, REFUSAL_TEXT);
            let (_, card) = rig.screen.card().expect("a card");
            let ui = rig.shell.ui_mut(1).expect("ui");
            assert_eq!(cut(ui, &card), None, "{output:?}");
            assert_eq!(ui.password_text(field), Some("hunter2"));
            assert_eq!(ui.focus(), Some(field), "{output:?}");
        }
        rig.screen.show_notice(&mut rig.shell, "");
        rig.configure(1, (1280.0, 720.0));
        assert_eq!(look(&rig), before);
    }

    /// Every change of the card on a small output lays it out again in it, and so do a card that
    /// moves there and the surface it leaves.
    #[test]
    fn a_small_output_keeps_the_card_whole_through_its_changes() {
        let mut rig = Rig::locked(unreachable());
        let small = (640.0, 360.0);
        rig.configure(1, small);
        rig.configure(2, small);
        let whole = |rig: &mut Rig, what: &str| {
            let (surface, card) = rig.screen.card().expect("a card");
            let ui = rig.shell.ui_mut(surface).expect("ui");
            assert_eq!(cut(ui, &card), None, "{what}");
        };
        whole(&mut rig, "at rest");
        rig.screen.show_notice(&mut rig.shell, REFUSAL_TEXT);
        whole(&mut rig, "a notice");
        rig.screen
            .layout_changed(&mut rig.shell, Some("W".repeat(400)));
        whole(&mut rig, "a long layout");
        rig.report(Report::Status(Status {
            battery: Some(100),
            network: Some(Reach::Limited),
        }));
        whole(&mut rig, "the status");
        rig.report(Report::Seal(Badge::Cross));
        whole(&mut rig, "the seal");
        rig.screen.show_menu(&mut rig.shell, true);
        whole(&mut rig, "the menu");
        rig.screen.show_menu(&mut rig.shell, false);
        whole(&mut rig, "the menu shut");
        rig.screen.restyle(&mut rig.shell, Variant::DarkHc);
        whole(&mut rig, "high contrast");
        let (surface, card) = rig.screen.card().expect("a card");
        rig.screen.clicked(&mut rig.shell, surface, card.power_off);
        whole(&mut rig, "a question");
        rig.screen.clicked(&mut rig.shell, surface, card.cancel);
        rig.screen.pointer(&mut rig.shell, 2, true);
        assert_eq!(rig.field().0, 2, "the card moved");
        whole(&mut rig, "the card moved");
        let time = rig.screen.widgets(1).expect("widgets").time;
        let ui = rig.shell.ui(1).expect("ui");
        assert!(ui.is_visible(time), "the surface left shows the time");
        assert_eq!(ui.size(), small);
        rig.screen.closed(&mut rig.shell, 2);
        whole(&mut rig, "the output left");
    }

    /// What a card shows in the tests: `badge`, `layout`, a chip that switches, no status and
    /// no menu row.
    fn shows(badge: Badge, layout: Option<&str>) -> Shows<'_> {
        Shows {
            badge,
            layout,
            switchable: true,
            status: Status::default(),
            aids: &[],
        }
    }

    /// The card's widget `pick` and its surface's widgets.
    fn card_ui(rig: &Rig) -> (&Ui, Card) {
        let (surface, card) = rig.screen.card().expect("a card");
        (rig.shell.ui(surface).expect("ui"), card)
    }

    /// Locked, the compositor naming two layouts and group 0, "English (US)", from before the
    /// lock's request, as it does once the group is bound at the first turn.
    fn with_two_layouts(mut rig: Rig) -> Rig {
        rig.screen.turn(&mut rig.shell, Instant::now());
        rig.screen.group(&mut rig.shell, Some(0), Some(2));
        let mut rig = Rig::locked_with(rig);
        rig.screen
            .layout_changed(&mut rig.shell, Some("English (US)".into()));
        rig
    }

    #[test]
    fn the_chip_is_a_button_named_change_keyboard_layout_with_the_layout_in_its_description() {
        let rig = with_two_layouts(Rig::new(unreachable()));
        let (ui, card) = card_ui(&rig);
        assert!(matches!(&ui.widget(card.chip).kind, Kind::Button(text) if text == "English (US)"));
        assert_eq!(ui.description(card.chip), Some("English (US)"));
        // The name, "Change keyboard layout", is read by AT-SPI: `rig.sh atspi lock`.
    }

    #[test]
    fn activating_the_chip_asks_for_the_next_group_and_wraps() {
        let mut rig = with_two_layouts(Rig::new(unreachable()));
        click(&mut rig, |c| c.chip);
        assert_eq!(rig.shell.groups, [1]);
        rig.screen.group(&mut rig.shell, Some(1), None);
        click(&mut rig, |c| c.chip);
        assert_eq!(rig.shell.groups, [1, 0], "after the last, the first");
    }

    #[test]
    fn a_group_changed_by_super_space_updates_the_chip() {
        let mut rig = with_two_layouts(Rig::new(unreachable()));
        // Super+Space is the compositor's: the lock hears only the new group and name.
        rig.screen.group(&mut rig.shell, Some(1), None);
        rig.screen
            .layout_changed(&mut rig.shell, Some("Italian".into()));
        let (ui, card) = card_ui(&rig);
        assert!(matches!(&ui.widget(card.chip).kind, Kind::Button(text) if text == "Italian"));
        assert!(rig.shell.groups.is_empty(), "the lock asked for nothing");
        // And it is the group restored to, after the one at the request.
        rig.report(Report::Event(Event::Unlock));
        assert_eq!(rig.shell.groups, [0]);
    }

    #[test]
    fn a_refused_bind_leaves_the_chip_a_label_and_the_lock_locks() {
        let shell = Fake {
            refuse_bind: true,
            ..Fake::default()
        };
        let mut rig = Rig::locked_with(Rig::with(unreachable(), shell, Aids::none()));
        rig.screen
            .layout_changed(&mut rig.shell, Some("English (US)".into()));
        let (ui, card) = card_ui(&rig);
        assert!(matches!(&ui.widget(card.chip).kind, Kind::Label(text) if text == "English (US)"));
        click(&mut rig, |c| c.chip);
        assert!(rig.shell.groups.is_empty());
        assert_eq!(rig.shell.failed, None);
        assert!(rig.screen.machine().is_some_and(Machine::is_locked));
    }

    #[test]
    fn the_chip_change_is_announced_politely() {
        let mut rig = with_two_layouts(Rig::new(unreachable()));
        click(&mut rig, |c| c.chip);
        rig.screen.group(&mut rig.shell, Some(1), None);
        rig.screen
            .layout_changed(&mut rig.shell, Some("Italian".into()));
        let (ui, _) = card_ui(&rig);
        assert_eq!(ui.announcement(), Some(("Italian", Priority::Polite)));
    }

    /// Super+Alt+A as Sal hands it to the lock.
    fn super_alt() -> KeyModifiers {
        let mut modifiers = KeyModifiers::default();
        modifiers.alt = true;
        modifiers.logo = true;
        modifiers
    }

    /// Super+Alt+A as Sal hands it to the lock: the key `a` of the first Latin layout.
    fn super_alt_a(rig: &mut Rig, surface: u32) -> bool {
        rig.screen
            .shortcut(&mut rig.shell, surface, 'a', super_alt())
    }

    fn press(rig: &mut Rig, surface: u32, (key, modifiers): (Key, KeyModifiers)) -> bool {
        rig.screen.pressed(&mut rig.shell, surface, &key, modifiers)
    }

    fn escape() -> (Key, KeyModifiers) {
        (Key::Escape, KeyModifiers::default())
    }

    /// A locked rig whose menu has the four rows, those of `on` on, and the keys it reads and
    /// writes: never the real dconf.
    fn with_aids(on: &[Aid]) -> (Rig, menu::Source) {
        let source = menu::Source::new(&crate::aids::AIDS);
        for aid in on {
            source.edit(*aid, |key| key.set(Some(Value::Flag(true))));
        }
        let rig = Rig::with(unreachable(), Fake::default(), source.aids());
        (Rig::locked_with(rig), source)
    }

    #[test]
    fn super_alt_a_opens_the_menu_and_types_nothing_into_the_field() {
        // From the card's surface and from another output's.
        for surface in [1, 2] {
            let mut rig = Rig::locked(unreachable());
            assert!(super_alt_a(&mut rig, surface), "taken");
            let (ui, card) = card_ui(&rig);
            assert!(ui.is_visible(card.menu), "from surface {surface}");
            let initial = card.initial.and_then(|initial| ui.widget(initial).parent);
            assert_eq!(
                initial.map(|line| ui.is_visible(line)),
                Some(false),
                "no initial"
            );
            assert_eq!(ui.password_text(card.field), Some(""), "nothing typed");
        }
    }

    /// Maintainer decision, 2026-12-11: Super+Alt+A is the physical A key, as the compositor's
    /// bindings match it. With a Russian layout active, the key types `ф`: the lock takes no
    /// such text as the shortcut, and opens the menu on the key Sal names `a` by the first Latin
    /// layout; another letter, or Ctrl held too, opens nothing.
    #[test]
    fn super_alt_a_is_the_a_key_whichever_layout_is_active() {
        let mut rig = Rig::locked(unreachable());
        assert!(!press(&mut rig, 1, (Key::Text("ф".into()), super_alt())));
        assert!(!card_ui(&rig).0.is_visible(card_ui(&rig).1.menu));
        let mut ctrl = super_alt();
        ctrl.ctrl = true;
        assert!(!rig.screen.shortcut(&mut rig.shell, 1, 'a', ctrl));
        assert!(!rig.screen.shortcut(&mut rig.shell, 1, 'q', super_alt()));
        assert!(!card_ui(&rig).0.is_visible(card_ui(&rig).1.menu));
        assert!(super_alt_a(&mut rig, 1), "the a key, whatever it types");
        assert!(card_ui(&rig).0.is_visible(card_ui(&rig).1.menu));
    }

    #[test]
    fn escape_closes_the_menu_and_returns_focus_to_its_opener() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (mut rig, _) = with_aids(&[]);
                let (_, card) = card_ui(&rig);
                assert_eq!(
                    card_ui(&rig).0.focus(),
                    Some(card.field),
                    "the field at lock"
                );
                assert!(super_alt_a(&mut rig, 2));
                assert_eq!(card_ui(&rig).0.focus(), card.rows[0], "the first row");
                assert!(press(&mut rig, 1, escape()));
                let (ui, _) = card_ui(&rig);
                assert!(!ui.is_visible(card.menu));
                assert_eq!(ui.focus(), Some(card.field), "back to the field");
                // Opened by its button, it gives the focus back to the button.
                let (surface, _) = rig.screen.card().expect("a card");
                rig.shell
                    .ui_mut(surface)
                    .expect("ui")
                    .set_focus(Some(card.menu_button));
                click(&mut rig, |c| c.menu_button);
                assert!(card_ui(&rig).0.is_visible(card.menu));
                assert!(press(&mut rig, 1, escape()));
                assert_eq!(card_ui(&rig).0.focus(), Some(card.menu_button));
                assert!(
                    !press(&mut rig, 1, escape()),
                    "a closed menu takes no Escape"
                );
            })
            .expect("the context");
    }

    #[test]
    fn the_menu_rows_are_switches_with_names_and_states() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (rig, _) = with_aids(&[Aid::Magnifier]);
                let (ui, card) = card_ui(&rig);
                let rows: Vec<_> = card
                    .rows
                    .iter()
                    .map(|row| match &ui.widget(row.expect("a row")).kind {
                        Kind::Switch { label, active, .. } => (label.clone(), *active),
                        _ => panic!("not a switch"),
                    })
                    .collect();
                assert_eq!(
                    rows,
                    [
                        ("Screen reader".to_owned(), false),
                        ("Large text".to_owned(), false),
                        ("High contrast".to_owned(), false),
                        ("Magnifier".to_owned(), true),
                    ]
                );
            })
            .expect("the context");
    }

    #[test]
    fn a_menu_row_writes_its_key() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (mut rig, source) = with_aids(&[]);
                let (surface, card) = rig.screen.card().expect("a card");
                for (at, aid) in crate::aids::AIDS.into_iter().enumerate() {
                    let row = card.rows[at].expect("a row");
                    rig.shell.ui_mut(surface).expect("ui").set_active(row, true);
                    rig.screen.toggled(&mut rig.shell, surface, row);
                    assert_eq!(rig.screen.aids.get(aid), Some(true), "{aid:?}");
                    rig.screen.aids.settle();
                    let (value, user) = source.value(aid);
                    assert_eq!(user, Some(value), "{aid:?} written");
                }
                // High contrast restyles every lock surface at once.
                let high = look::theme(athanor_style::variant::Variant::LightHc);
                for (_, ui) in &rig.shell.uis {
                    assert_eq!(ui.theme.background, high.background);
                }
            })
            .expect("the context");
    }

    /// A key that cannot be written leaves the row as it was, and the lock as it was; the menu,
    /// opened again, shows each key as it is.
    #[test]
    fn a_refused_write_leaves_the_row_as_it_was() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (mut rig, source) = with_aids(&[]);
                // Locked by the system since the lock started.
                source.edit(Aid::HighContrast, |key| key.database = None);
                rig.screen.aids.refresh();
                let (surface, card) = rig.screen.card().expect("a card");
                let row = card.switch(Aid::HighContrast).expect("a row");
                rig.shell.ui_mut(surface).expect("ui").set_active(row, true);
                rig.screen.toggled(&mut rig.shell, surface, row);
                let (ui, _) = card_ui(&rig);
                assert!(!ui.is_active(row), "the row as it was");
                let light = look::theme(athanor_style::variant::Variant::Light);
                assert_eq!(ui.theme.background, light.background, "no restyle");
                // A switch that shows what the key does not hold is put right when the menu opens.
                rig.shell.ui_mut(surface).expect("ui").set_active(row, true);
                assert!(super_alt_a(&mut rig, 1));
                assert!(!card_ui(&rig).0.is_active(row), "the key as it is");
                assert!(press(&mut rig, 1, escape()));
                // A write that fails once queued: the menu opened again shows the key's value.
                source.change(|fake| fake.writes = false);
                let row = card.switch(Aid::Magnifier).expect("a row");
                rig.shell.ui_mut(surface).expect("ui").set_active(row, true);
                rig.screen.toggled(&mut rig.shell, surface, row);
                assert!(card_ui(&rig).0.is_active(row), "queued");
                rig.screen.aids.settle();
                assert!(super_alt_a(&mut rig, 1));
                assert!(!card_ui(&rig).0.is_active(row), "not written");
            })
            .expect("the context");
    }

    /// The audit's sequence: large text turned off at a lock, the key reset in Settings after
    /// the unlock, and large text turned on at the next lock writes [`crate::aids::LARGE`],
    /// never the 1.5 the user gave up (maintainer decision, 2026-12-11).
    #[test]
    fn a_reset_in_settings_between_locks_is_respected() {
        glib::MainContext::new()
            .with_thread_default(|| {
                let (mut rig, source) = with_aids(&[]);
                menu::settings(&source, Some(1.5));
                rig.screen.aids.refresh();
                rig.screen.aids.set(Aid::LargeText, false).expect("queued");
                rig.screen.aids.settle();
                rig.report(Report::Event(Event::Unlock));
                menu::settings(&source, None);
                rig.report(Report::Event(Event::Lock));
                rig.screen.aids.set(Aid::LargeText, true).expect("queued");
                rig.screen.aids.settle();
                let (scale, _) = menu::scale(&source);
                assert_eq!(scale, crate::aids::LARGE, "never 1.5");
            })
            .expect("the context");
    }

    #[test]
    fn the_menu_never_takes_the_accent() {
        use athanor_style::variant::Variant;
        let rows: Vec<_> = crate::aids::AIDS.iter().map(|aid| (*aid, true)).collect();
        for variant in [
            Variant::Light,
            Variant::Dark,
            Variant::LightHc,
            Variant::DarkHc,
        ] {
            let face = Face::new(variant, None);
            let shown = Shows {
                aids: &rows,
                ..shows(Badge::Check, None)
            };
            let (ui, _) = lock_ui(&face, Some(shown), None);
            // The factory accent of the variant, whatever the user chose (LP14).
            assert_eq!(ui.theme.accent, look::theme(variant).accent, "{variant:?}");
            assert_eq!(
                ui.theme.accent.0,
                look::palette(variant).acc,
                "{variant:?}: the factory accent"
            );
        }
    }

    /// The keys of the variant, which hold the one last given, never the real dconf.
    struct Keys(menu::Source);

    impl Keys {
        fn new(held: Variant) -> Keys {
            let keys = Keys(menu::Source::new(&[Aid::HighContrast]));
            keys.0.hold(held);
            keys
        }

        /// The reads so far.
        fn reads(&self) -> u32 {
            self.0.change(|fake| fake.reads)
        }

        fn rig(&self) -> Rig {
            Rig::with(unreachable(), Fake::default(), self.0.aids())
        }
    }

    /// Every lock surface of `rig` is drawn in `variant`, and so is the face of the next one.
    fn drawn_in(rig: &Rig, variant: Variant) {
        let theme = look::theme(variant);
        assert!(!rig.shell.uis.is_empty(), "a surface");
        for (surface, ui) in &rig.shell.uis {
            assert_eq!(
                ui.theme.background, theme.background,
                "{surface}: {variant:?}"
            );
            assert_eq!(ui.theme.text, theme.text, "{surface}: {variant:?}");
            assert_eq!(ui.theme.backdrop, theme.backdrop, "{surface}: {variant:?}");
        }
        assert_eq!(rig.screen.face.variant, variant);
    }

    /// logind's `Unlock`: the lock and its surfaces end.
    fn unlocked(rig: &mut Rig) {
        rig.report(Report::Event(Event::Unlock));
        assert_eq!(
            rig.screen.machine().map(Machine::state),
            Some(State::Unlocked)
        );
    }

    /// LP14, amended 2026-12-12: each lock reads the variant after its request, and the first
    /// surface Sal builds for it, the card's, is drawn in it, as are the others.
    #[test]
    fn each_lock_reads_the_variant_and_its_first_surface_is_drawn_in_it() {
        let keys = Keys::new(Variant::Dark);
        let mut rig = Rig::locked_with(keys.rig());
        assert_eq!(keys.reads(), 1, "one read for the lock");
        assert_eq!(rig.screen.card().map(|(surface, _)| surface), Some(1));
        drawn_in(&rig, Variant::Dark);
        unlocked(&mut rig);
        assert_eq!(keys.reads(), 1, "the unlock reads nothing");
        keys.0.hold(Variant::LightHc);
        rig.report(Report::Event(Event::Lock));
        assert_eq!(keys.reads(), 2, "the next lock reads again");
        rig.open(3);
        assert_eq!(rig.screen.card().map(|(surface, _)| surface), Some(3));
        drawn_in(&rig, Variant::LightHc);
        let (ui, card) = card_ui(&rig);
        assert!(ui.is_visible(card.field), "the card, in the new variant");
    }

    /// LP14: the request goes to the compositor before the variant is read.
    #[test]
    fn a_lock_is_asked_for_before_the_variant_is_read() {
        let shell = Fake::default();
        let asked = Arc::clone(&shell.asked);
        let (tell, told) = std::sync::mpsc::channel();
        let none = || ReadKeys {
            complete: true,
            keys: vec![None; KEYS.len()],
        };
        let whole = move || {
            let asked = asked.load(Ordering::SeqCst);
            tell.send(asked).expect("the test waits");
            none()
        };
        let reader = Reader::with(whole, none, Duration::from_secs(60));
        let aids = Aids::with(reader, |_, _, _| Ok(()));
        let _rig = Rig::locked_with(Rig::with(unreachable(), shell, aids));
        assert_eq!(told.try_recv(), Ok(true), "read before the request");
    }

    /// LP14: a variant the menu's own reading finds, not the one the lock was drawn in, is drawn
    /// with the menu's rows, and the focus goes back where it was.
    #[test]
    fn opening_the_menu_draws_the_variant_it_reads() {
        let keys = Keys::new(Variant::LightHc);
        keys.0.change(|fake| fake.complete = false);
        let mut rig = Rig::locked_with(keys.rig());
        drawn_in(&rig, Variant::Light);
        let before = card_ui(&rig).0.focus();
        keys.0.change(|fake| fake.complete = true);
        rig.screen.show_menu(&mut rig.shell, true);
        let (ui, card) = card_ui(&rig);
        let row = card.switch(Aid::HighContrast).expect("a row");
        assert!(ui.is_active(row), "the row");
        drawn_in(&rig, Variant::LightHc);
        rig.screen.show_menu(&mut rig.shell, false);
        assert_eq!(card_ui(&rig).0.focus(), before, "the focus");
        drawn_in(&rig, Variant::LightHc);
    }

    /// A read that fails keeps the variant last read, and never stops the lock.
    #[test]
    fn a_read_that_fails_keeps_the_last_variant_and_still_locks() {
        let keys = Keys::new(Variant::DarkHc);
        let mut rig = Rig::locked_with(keys.rig());
        drawn_in(&rig, Variant::DarkHc);
        unlocked(&mut rig);
        rig.calls();
        // Another variant, which cannot be read.
        keys.0.hold(Variant::Light);
        keys.0.change(|fake| fake.complete = false);
        rig.report(Report::Event(Event::Lock));
        assert_eq!(keys.reads(), 2);
        assert_eq!(rig.shell.locks, 2, "the lock is asked for");
        assert_eq!(rig.shell.failed, None);
        assert_eq!(rig.calls(), [Call::SetLockedHint(true), Call::AskSeal]);
        rig.open(3);
        rig.screen.locked(&mut rig.shell);
        assert_eq!(
            rig.screen.machine().map(Machine::state),
            Some(State::Locked)
        );
        drawn_in(&rig, Variant::DarkHc);
    }

    /// Every request the compositor takes reads once: before sleep, at a start with the hint set,
    /// at the retry after a refusal (the refused request reads nothing), and asked again after
    /// `finished`. A `Lock` that cancels a kept `Unlock` asks for nothing, and reads nothing.
    #[test]
    fn sleep_retry_and_ask_again_read_and_a_cancelled_unlock_does_not() {
        // Before sleep.
        let keys = Keys::new(Variant::Dark);
        let mut rig = keys.rig();
        rig.report(ready(false));
        assert_eq!(keys.reads(), 0, "no read before a lock");
        rig.report(Report::Event(Event::PrepareForSleep(true)));
        assert_eq!((rig.shell.locks, keys.reads()), (1, 1), "before sleep");
        rig.open(1);
        drawn_in(&rig, Variant::Dark);

        // A start with the hint set.
        let keys = Keys::new(Variant::Dark);
        let mut rig = keys.rig();
        rig.report(ready(true));
        assert_eq!(
            (rig.shell.locks, keys.reads()),
            (1, 1),
            "a start with the hint"
        );

        // The retry: the refused request reads nothing, the one that holds reads.
        let keys = Keys::new(Variant::Dark);
        let mut rig = keys.rig();
        rig.shell.refuse_lock = true;
        rig.report(ready(true));
        assert_eq!(keys.reads(), 0, "a refused request reads nothing");
        rig.shell.refuse_lock = false;
        rig.screen.turn(&mut rig.shell, Instant::now() + RETRY);
        assert_eq!((rig.shell.locks, keys.reads()), (1, 1), "the retry");

        // Asked again after `finished`.
        let keys = Keys::new(Variant::Dark);
        let mut rig = Rig::locked_with(keys.rig());
        rig.shell.uis.clear();
        keys.0.hold(Variant::LightHc);
        rig.screen.finished(&mut rig.shell);
        assert_eq!((rig.shell.locks, keys.reads()), (2, 2), "asked again");
        rig.open(3);
        drawn_in(&rig, Variant::LightHc);

        // A `Lock` that cancels a kept `Unlock`.
        let keys = Keys::new(Variant::Dark);
        let mut rig = keys.rig();
        rig.report(ready(false));
        rig.report(Report::Event(Event::Lock));
        rig.open(1);
        assert_eq!(keys.reads(), 1);
        rig.report(Report::Event(Event::Unlock));
        keys.0.hold(Variant::LightHc);
        rig.report(Report::Event(Event::Lock));
        assert_eq!(
            (rig.shell.locks, keys.reads()),
            (1, 1),
            "nothing asked, nothing read"
        );
        rig.screen.locked(&mut rig.shell);
        assert_eq!(
            rig.screen.machine().map(Machine::state),
            Some(State::Locked)
        );
        drawn_in(&rig, Variant::Dark);
    }

    /// LP14, amended 2026-12-12 (D-3): the keys are not watched while locked; a surface added
    /// while locked takes the variant read for that lock, and a change applies at the next lock.
    #[test]
    fn a_variant_changed_while_locked_applies_at_the_next_lock() {
        let keys = Keys::new(Variant::Light);
        let mut rig = Rig::locked_with(keys.rig());
        keys.0.hold(Variant::Dark);
        rig.screen.turn(&mut rig.shell, Instant::now());
        rig.open(3);
        assert_eq!(keys.reads(), 1, "no read while locked");
        drawn_in(&rig, Variant::Light);
        unlocked(&mut rig);
        rig.report(Report::Event(Event::Lock));
        rig.open(4);
        drawn_in(&rig, Variant::Dark);
    }

    /// Set in the process `in_private_dconf` starts, where the test runs, to its directory.
    const PRIVATE_DCONF: &str = "ATHANOR_LOCK_TEST_PRIVATE_DCONF";

    /// How long the test's own process may run before it is killed and the test fails.
    const PRIVATE_DCONF_DEADLINE: Duration = Duration::from_secs(120);

    /// A process of the test, killed and reaped however the test ends.
    struct Reaped(std::process::Child);

    impl Drop for Reaped {
        fn drop(&mut self) {
            // Test teardown: a process that already exited is fine.
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }

    /// Whether the real user's dconf directory exists, and its database's modification time:
    /// what a write of the test would change, and the user's own session, writing another
    /// database of that directory, would not.
    fn real_dconf() -> (std::path::PathBuf, bool, Option<std::time::SystemTime>) {
        let dir = athanor_style::dconf::user_dir().expect("HOME or XDG_CONFIG_HOME is set");
        let user = dir.join("user");
        let time = std::fs::metadata(&user)
            .and_then(|meta| meta.modified())
            .ok();
        (user, dir.is_dir(), time)
    }

    /// Runs `test`, a test of this binary, again in a process of its own on a private bus whose
    /// dconf service writes in a temporary home: the store takes the home from the environment,
    /// and the bus activates dconf's service with its own environment, so both are set before
    /// either starts, and never in this process, whose other tests run alongside. The test sets
    /// the directory named by [`PRIVATE_DCONF`] as the system's, so it reads no schema, profile or
    /// database of the machine. Fails unless the test ran there and passed.
    fn in_private_dconf(test: &str) {
        let real = real_dconf();
        let dir = std::env::temp_dir().join(format!("athanor-lock-dconf-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&dir);
        let home = [
            ("HOME", dir.join("home")),
            ("XDG_CONFIG_HOME", dir.join("home/config")),
            ("XDG_DATA_HOME", dir.join("home/data")),
            ("XDG_CACHE_HOME", dir.join("home/cache")),
            ("XDG_STATE_HOME", dir.join("home/state")),
            ("XDG_RUNTIME_DIR", dir.join("home/run")),
        ];
        for (_, path) in &home {
            std::fs::create_dir_all(path).expect("a directory of the home");
        }
        std::fs::set_permissions(
            dir.join("home/run"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .expect("the runtime directory's mode");
        // The schema of the high-contrast key, the only one of the test's system.
        let schemas = dir.join("usr/share/glib-2.0/schemas");
        std::fs::create_dir_all(&schemas).expect("the schema directory");
        std::fs::write(
            schemas.join("org.gnome.desktop.a11y.interface.gschema.xml"),
            r#"<schemalist><schema id="org.gnome.desktop.a11y.interface" path="/org/gnome/desktop/a11y/interface/"><key name="high-contrast" type="b"><default>false</default></key></schema></schemalist>"#,
        )
        .expect("the schema");
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(&schemas)
            .status()
            .expect("glib-compile-schemas");
        assert!(status.success(), "glib-compile-schemas: {status}");
        let socket = dir.join("bus");
        let config = dir.join("bus.conf");
        std::fs::write(
            &config,
            format!(
                "<busconfig><type>session</type><listen>unix:path={}</listen>\
                 <servicedir>/usr/share/dbus-1/services</servicedir>\
                 <policy context=\"default\"><allow send_destination=\"*\"/>\
                 <allow receive_sender=\"*\"/><allow own=\"*\"/>\
                 </policy></busconfig>",
                socket.display()
            ),
        )
        .expect("bus.conf");
        let mut bus = Reaped(
            std::process::Command::new("dbus-daemon")
                .args(["--nofork", "--nopidfile", "--print-address"])
                .arg(format!("--config-file={}", config.display()))
                .envs(home.iter().map(|(name, path)| (*name, path)))
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("dbus-daemon on PATH"),
        );
        let deadline = Instant::now() + PRIVATE_DCONF_DEADLINE;
        // The address, read on a thread of its own so that a bus that prints nothing fails the
        // test at the deadline; killing the bus ends the read.
        let stdout = bus.0.stdout.take().expect("stdout");
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut address = String::new();
            let read = BufReader::new(stdout).read_line(&mut address);
            sent.send(read.map(|_| address)).ok();
        });
        let address = received
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("the bus's address within the deadline")
            .expect("the bus's address");
        let address = address.trim().to_owned();
        assert!(
            address.starts_with(&format!("unix:path={}", socket.display())),
            "the private bus: {address:?}"
        );
        let (out, err) = (dir.join("test.out"), dir.join("test.err"));
        let mut run = Reaped(
            std::process::Command::new(std::env::current_exe().expect("this test binary"))
                .args(["--exact", test, "--test-threads=1"])
                .envs(home.iter().map(|(name, path)| (*name, path)))
                .env("DBUS_SESSION_BUS_ADDRESS", &address)
                .env(PRIVATE_DCONF, &dir)
                .stdout(std::fs::File::create(&out).expect("the test's output"))
                .stderr(std::fs::File::create(&err).expect("the test's errors"))
                .spawn()
                .expect("the test's own process"),
        );
        let status = loop {
            if let Some(status) = run.0.try_wait().expect("the test's status") {
                break Some(status);
            }
            if Instant::now() > deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        drop(run);
        drop(bus);
        let stdout = std::fs::read_to_string(&out).unwrap_or_default();
        let stderr = std::fs::read_to_string(&err).unwrap_or_default();
        // Before the test's own result: a write that leaked is reported whatever else failed.
        assert_eq!(
            real_dconf(),
            real,
            "the real user's dconf is untouched\n{stdout}\n{stderr}"
        );
        assert!(
            status.is_some_and(|status| status.success())
                && stdout.contains("test result: ok. 1 passed"),
            "{test} on the private dconf: {status:?} (none: killed after \
             {PRIVATE_DCONF_DEADLINE:?})\n{stdout}\n{stderr}"
        );
    }

    /// The menu's high-contrast row and the variant come from the same read at each lock, so
    /// the row never says on while the lock is drawn without high contrast. The real reader
    /// and the menu's writer on one real dconf, a private one (`in_private_dconf`), never the user's.
    #[test]
    fn the_menus_high_contrast_row_agrees_with_the_drawn_variant() {
        let Some(root) = std::env::var_os(PRIVATE_DCONF) else {
            in_private_dconf(
                "screen::tests::the_menus_high_contrast_row_agrees_with_the_drawn_variant",
            );
            return;
        };
        use athanor_style::dconf::{set_system_root, write_to};
        set_system_root(root.into()).expect("one root");
        glib::MainContext::new()
            .with_thread_default(|| {
                let home = Arc::new(athanor_style::home::Home::open());
                let mut rig = Rig::with(unreachable(), Fake::default(), Aids::system(home));
                rig.screen.turn(&mut rig.shell, Instant::now());
                rig.report(ready(false));
                // On, then off, as Settings writes it between locks. The user chose no colour
                // scheme: light, as drawn before.
                for on in [true, false] {
                    let key = "/org/gnome/desktop/a11y/interface/high-contrast";
                    write_to("user", &[(key, Some(&Value::Flag(on)))]).expect("Settings' write");
                    rig.report(Report::Event(Event::Lock));
                    rig.open(1);
                    rig.screen.locked(&mut rig.shell);
                    let (ui, card) = card_ui(&rig);
                    let row = card.switch(Aid::HighContrast).expect("a row");
                    assert_eq!(ui.is_active(row), on, "the row");
                    drawn_in(&rig, Variant::Light.with_high_contrast(on));
                    unlocked(&mut rig);
                }
                // Switched in the menu: at once, and the next lock reads what the lock wrote.
                rig.report(Report::Event(Event::Lock));
                rig.open(1);
                rig.screen.locked(&mut rig.shell);
                let (surface, card) = rig.screen.card().expect("a card");
                let row = card.switch(Aid::HighContrast).expect("a row");
                rig.shell.ui_mut(surface).expect("ui").set_active(row, true);
                rig.screen.toggled(&mut rig.shell, surface, row);
                drawn_in(&rig, Variant::LightHc);
                unlocked(&mut rig);
                // The lock's write reaches the database before the next lock.
                rig.screen.aids.settle();
                rig.report(Report::Event(Event::Lock));
                rig.open(1);
                let (ui, card) = card_ui(&rig);
                assert!(ui.is_active(card.switch(Aid::HighContrast).expect("a row")));
                drawn_in(&rig, Variant::LightHc);
            })
            .expect("the context");
    }

    fn label_text(ui: &Ui, id: WidgetId) -> Option<String> {
        ui.is_visible(id).then(|| label(ui, id))
    }

    #[test]
    fn the_status_shows_the_level_and_connected_only() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Status(Status {
            battery: Some(72),
            network: Some(Reach::Full),
        }));
        let (ui, card) = card_ui(&rig);
        assert_eq!(label_text(ui, card.battery).as_deref(), Some("Battery 72%"));
        assert_eq!(label_text(ui, card.network).as_deref(), Some("Connected"));
        let top_start = rig.screen.shown[0].widgets.top_start;
        assert_eq!(
            ui.widget(top_start).children,
            [card.battery, card.network],
            "nothing more"
        );
    }

    #[test]
    fn no_battery_hides_the_battery() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Status(Status {
            battery: None,
            network: Some(Reach::Offline),
        }));
        let (ui, card) = card_ui(&rig);
        assert_eq!(label_text(ui, card.battery), None);
        assert_eq!(
            label_text(ui, card.network).as_deref(),
            Some("Not connected")
        );
    }

    /// Maintainer decision, 2026-12-11: "Connected" at full connectivity alone; the local and
    /// site states show a limited connection.
    #[test]
    fn a_connection_without_full_connectivity_is_limited() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Status(Status {
            battery: None,
            network: Some(Reach::Limited),
        }));
        let (ui, card) = card_ui(&rig);
        assert_eq!(
            label_text(ui, card.network).as_deref(),
            Some("Limited connection")
        );
    }

    #[test]
    fn no_answer_hides_the_status() {
        let mut rig = Rig::locked(unreachable());
        let (ui, card) = card_ui(&rig);
        assert_eq!(label_text(ui, card.battery), None);
        assert_eq!(label_text(ui, card.network), None, "never Not connected");
        rig.report(Report::Status(Status::default()));
        let (ui, card) = card_ui(&rig);
        assert_eq!(label_text(ui, card.network), None);
    }

    #[test]
    fn the_status_is_on_the_primary_output_only() {
        let mut rig = Rig::locked(unreachable());
        rig.report(Report::Status(Status {
            battery: Some(50),
            network: Some(Reach::Full),
        }));
        assert_eq!(rig.screen.card().map(|(surface, _)| surface), Some(1));
        let other = &rig.screen.shown[1].widgets;
        let ui = rig.shell.ui(2).expect("ui");
        assert!(
            ui.widget(other.top_start).children.is_empty(),
            "no status on output 2"
        );
        // The card that moves with its output takes the status with it.
        rig.screen.closed(&mut rig.shell, 1);
        let (ui, card) = card_ui(&rig);
        assert_eq!(label_text(ui, card.battery).as_deref(), Some("Battery 50%"));
    }

    #[test]
    fn tab_order_is_field_chip_menu_status_free_power() {
        let mut rig = with_two_layouts(Rig::new(unreachable()));
        let (surface, card) = rig.screen.card().expect("a card");
        let ui = rig.shell.ui_mut(surface).expect("ui");
        assert_eq!(ui.focus(), Some(card.field), "the field at lock");
        let forward = [
            card.chip,
            card.menu_button,
            card.suspend,
            card.restart,
            card.power_off,
        ];
        for expected in forward {
            ui.key(Key::Tab);
            assert_eq!(ui.focus(), Some(expected));
        }
        for expected in forward.iter().rev().skip(1).chain([&card.field]) {
            ui.key(Key::BackTab);
            assert_eq!(ui.focus(), Some(*expected));
        }
    }
}
