//! Displays (doc_settings.md SE12): each output's enable, resolution, refresh rate, scale,
//! rotation and variable refresh, and the arrangement of SL7, applied whole through Sulphur's
//! wlr-output-management (`athanor_sulphur_client::outputs`); keep or revert after a change the
//! person may not see; and Identify, through `os.athanor.Osd1` (OD19). Sulphur persists what it
//! applies (ADR-0159): this page writes no output file, only the revert state of SE12 in
//! `$XDG_RUNTIME_DIR/athanor-settings/display-revert`.
//!
//! Absent (maintainer decision, 2026-12-19, D1 and D2 of #1610): mirroring, night light, the
//! brightness of external monitors and the display mode, whose rows wait on spike SE-S2 and on
//! the control center's Display page (CC5). `displays/mode` still opens this page (SE4).
//!
//! [`Model`] is the outputs as Settings holds them, one connection fed by the compositor's events
//! and shared with the Wallpaper page's per-output rows (D4).

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use athanor_bus_api::osd1;
use athanor_controls::sal::Turn;
use athanor_sal::{ArrangementText, Event, Kind, OutputRect, Ui, WidgetId};
use athanor_settings_core::revert::{Answer, Decision, Pending, FILE};
use athanor_sulphur_client::outputs::{Configuration, Head, Outcome, Outputs, Transform};
use athanor_sulphur_client::Error;

use super::{Ctx, Page};
use crate::i18n::tr;
use crate::row;

const PAGE: &str = "displays";
/// The scales offered, as Sulphur takes them (1 to 4, `output_management.rs#SCALES`).
const SCALES: [f64; 13] = [
    1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 3.5, 3.75, 4.0,
];
/// The rotations offered: the four turns, no mirror.
const ROTATIONS: [Transform; 4] = [
    Transform::Normal,
    Transform::Rotate90,
    Transform::Rotate180,
    Transform::Rotate270,
];
/// The height of the page's viewport, as the Power page's.
// shortcut: a fixed viewport, until Settings' window takes its height from the compositor
// (SL3); a taller window still scrolls the page in 440 px.
const VIEW_HEIGHT: f32 = 440.0;
/// How long after a connection that failed the next is tried: each can hold the page for the two
/// seconds a silent compositor is given.
const AGAIN: Duration = Duration::from_secs(5);
/// How long after a revert that was not answered it is sent again, in milliseconds: as [`AGAIN`]
/// the first time and twice as long after each, up to the second. A compositor may take
/// connections and answer no configuration, and each attempt holds the page.
const RESEND_MS: (u64, u64) = (5_000, 60_000);

/// What the page needs of the compositor: the heads, a configuration's apply, and the events.
pub trait Link {
    /// The heads as of the last `done`.
    fn heads(&self) -> Vec<Head>;
    /// Applies `configuration`, whole or not at all.
    fn apply(&mut self, configuration: &Configuration) -> Result<Outcome, String>;
    /// Reads the compositor's events; whether the heads changed, or why they can no longer be
    /// read.
    fn dispatch(&mut self) -> Result<bool, String>;
}

impl Link for Outputs {
    fn heads(&self) -> Vec<Head> {
        self.list().to_vec()
    }

    fn apply(&mut self, configuration: &Configuration) -> Result<Outcome, String> {
        Outputs::apply(self, configuration).map_err(|error| error.to_string())
    }

    fn dispatch(&mut self) -> Result<bool, String> {
        Outputs::dispatch(self).map_err(|error| error.to_string())
    }
}

/// Connects a [`Model`] to the compositor, and has its events read from then on.
type Open = Box<dyn Fn(&Rc<Model>) -> Result<Box<dyn Link>, Error>>;

/// The outputs as Settings holds them, shared by the Displays and Wallpaper pages (D4).
pub struct Model {
    link: RefCell<Option<Box<dyn Link>>>,
    open: Open,
    /// Bumped at each change of the heads, so a page knows to draw again.
    generation: Cell<u64>,
    /// There is no connection: the next reader makes it, once `again` has passed.
    lazy: Cell<bool>,
    /// When the next connection may be tried, after one that failed.
    again: Cell<Option<Instant>>,
    /// The timer that reads the events runs.
    followed: Cell<bool>,
}

thread_local! {
    static SHARED: Rc<Model> = Model::on(None, true, Box::new(connect));
}

/// The connection to the compositor `WAYLAND_DISPLAY` names, read from GLib's main context.
fn connect(model: &Rc<Model>) -> Result<Box<dyn Link>, Error> {
    let outputs = Outputs::connect()?;
    if !model.followed.replace(true) {
        let model: Weak<Model> = Rc::downgrade(model);
        // shortcut: glib 0.22 has no unix fd source without the glib-unix crate, so the events
        // are read twice a second; watch `Outputs::fd` once a page needs them sooner.
        glib::timeout_add_local(Duration::from_millis(500), move || {
            let Some(model) = model.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if model.poll() {
                return glib::ControlFlow::Continue;
            }
            model.followed.set(false);
            glib::ControlFlow::Break
        });
    }
    Ok(Box::new(outputs))
}

impl Model {
    /// A model on `link`, or with no outputs; it never connects by itself.
    pub fn new(link: Option<Box<dyn Link>>) -> Rc<Self> {
        Self::on(
            link,
            false,
            Box::new(|_| Err(Error::Unavailable("outputs"))),
        )
    }

    fn on(link: Option<Box<dyn Link>>, lazy: bool, open: Open) -> Rc<Self> {
        Rc::new(Self {
            link: RefCell::new(link),
            open,
            generation: Cell::new(0),
            lazy: Cell::new(lazy),
            again: Cell::new(None),
            followed: Cell::new(false),
        })
    }

    /// The process's model, connected at its first use to the compositor `WAYLAND_DISPLAY`
    /// names and followed from GLib's main context.
    pub fn shared() -> Rc<Self> {
        SHARED.with(Rc::clone)
    }

    /// Connects when there is no connection, [`AGAIN`] after one that failed at the soonest.
    fn connect(self: &Rc<Self>) {
        if !self.lazy.get() || self.again.get().is_some_and(|again| Instant::now() < again) {
            return;
        }
        match (self.open)(self) {
            Ok(link) => {
                *self.link.borrow_mut() = Some(link);
                self.lazy.set(false);
                self.again.set(None);
                self.changed();
            }
            Err(error) => {
                // Said once for each connection missed, not at each attempt.
                if self
                    .again
                    .replace(Instant::now().checked_add(AGAIN))
                    .is_none()
                {
                    tracing::warn!(%error, "no outputs: the Displays page lists none");
                }
            }
        }
    }

    /// Ends the connection: the next reader makes another.
    fn disconnect(&self) {
        *self.link.borrow_mut() = None;
        self.lazy.set(true);
        self.changed();
    }

    fn changed(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
    }

    /// Reads the compositor's events; whether they can still be read. A connection that fails
    /// is logged once and dropped: the heads are none until the next reader connects again.
    pub fn poll(&self) -> bool {
        let read = self.link.borrow_mut().as_mut().map(|link| link.dispatch());
        match read {
            Some(Ok(false)) => true,
            Some(Ok(true)) => {
                self.changed();
                true
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "the outputs are no longer followed: connecting again");
                self.disconnect();
                false
            }
            None => false,
        }
    }

    /// The heads, connecting first if no one has.
    pub fn heads(self: &Rc<Self>) -> Vec<Head> {
        self.connect();
        self.link
            .borrow()
            .as_ref()
            .map(|link| link.heads())
            .unwrap_or_default()
    }

    /// A count that changes whenever the heads do, connecting first as [`Model::heads`] does: who
    /// follows it finds the heads of a compositor that answers again.
    pub fn generation(self: &Rc<Self>) -> u64 {
        self.connect();
        self.generation.get()
    }

    /// Applies `configuration`; the heads it leaves are read at once. One that was sent and not
    /// answered ends the connection.
    pub fn apply(self: &Rc<Self>, configuration: &Configuration) -> Result<Outcome, String> {
        self.connect();
        let applied = match self.link.borrow_mut().as_mut() {
            Some(link) => link.apply(configuration),
            None => Err(tr("no connection to the compositor")),
        };
        if applied == Ok(Outcome::Unanswered) {
            self.disconnect();
        } else {
            self.changed();
        }
        applied
    }
}

/// `os.athanor.Osd1`'s monitor identification (OD19).
pub trait Osd {
    /// Whether the name has an owner: without one the button is absent.
    fn present(&self) -> bool;
    /// `IdentifyOutputs` when `show`, else `DismissOutputIdentifiers`.
    fn identify(&self, show: bool);
}

/// The session bus's `os.athanor.Osd1`, its owner followed.
struct BusOsd {
    bus: Option<gio::DBusConnection>,
    owned: Rc<Cell<bool>>,
    _watch: Option<gio::WatcherId>,
}

impl BusOsd {
    fn new() -> Self {
        let owned = Rc::new(Cell::new(false));
        let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
            .inspect_err(|error| tracing::warn!(%error, "no session bus: Identify is absent"))
            .ok();
        let watch = bus.as_ref().map(|bus| {
            let (appeared, vanished) = (owned.clone(), owned.clone());
            gio::bus_watch_name_on_connection(
                bus,
                osd1::NAME,
                gio::BusNameWatcherFlags::NONE,
                move |_, _, _| appeared.set(true),
                move |_, _| vanished.set(false),
            )
        });
        Self {
            bus,
            owned,
            _watch: watch,
        }
    }
}

impl Osd for BusOsd {
    fn present(&self) -> bool {
        self.owned.get()
    }

    fn identify(&self, show: bool) {
        let Some(bus) = &self.bus else {
            return;
        };
        let method = if show {
            "IdentifyOutputs"
        } else {
            "DismissOutputIdentifiers"
        };
        bus.call(
            Some(osd1::NAME),
            osd1::PATH,
            osd1::INTERFACE,
            method,
            None,
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |answer| {
                if let Err(error) = answer {
                    tracing::warn!(%error, method, "the on-screen display did not answer");
                }
            },
        );
    }
}

/// Milliseconds of CLOCK_BOOTTIME, which does not stop in suspend and is the same across a
/// restart of Settings (`revert.rs`).
fn boot_ms() -> u64 {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_BOOTTIME).map_or(0, |now| {
        let secs = u64::try_from(now.tv_sec()).unwrap_or(0);
        let ms = u64::try_from(now.tv_nsec()).unwrap_or(0) / 1_000_000;
        secs.saturating_mul(1000).saturating_add(ms)
    })
}

/// `$XDG_RUNTIME_DIR/athanor-settings/display-revert`, when the runtime directory is absolute.
fn revert_file() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("athanor-settings").join(FILE))
}

/// A revert still to be made.
struct Owed {
    /// The generation of the heads at the last attempt: a new one is worth another.
    tried: u64,
    /// The pause after the last attempt, if it was not answered, and when it ends.
    pause: u64,
    after: u64,
    /// What the page says of it, for as long as it is owed.
    why: String,
}

/// The keep-or-revert state (SE12), shared by the page and the timer that reverts it at its
/// deadline while the page is not shown.
pub struct Keeper {
    model: Rc<Model>,
    file: Option<PathBuf>,
    clock: Rc<dyn Fn() -> u64>,
    pending: Option<Pending>,
    /// While the revert of `pending` is owed, its answer given but its displays not there or not
    /// answering. The compositor keeps the trial as the configuration of those displays, so only
    /// the revert ends it.
    owed: Option<Owed>,
    /// How many trials began: the page focuses Revert once for each.
    trials: u64,
    /// What the page says of the last revert, if it did not go as asked.
    said: Option<String>,
    /// What the page says of the revert, until it is spoken.
    unsaid: Option<String>,
}

impl Keeper {
    /// Keeps its state in `file`, which a restarted Settings finds: a pending apply in it
    /// reverts at its deadline, or at once when that has passed; one that does not decode is
    /// removed, logged.
    pub fn new(model: Rc<Model>, file: Option<PathBuf>, clock: Rc<dyn Fn() -> u64>) -> Self {
        let pending = file.as_deref().and_then(|file| {
            let text = std::fs::read_to_string(file).ok()?;
            let found = Pending::decode(&text);
            if found.is_none() {
                tracing::warn!(?file, "the display revert state does not decode: removed");
                remove(file);
            }
            found
        });
        Self {
            model,
            file,
            clock,
            pending,
            owed: None,
            trials: 0,
            said: None,
            unsaid: None,
        }
    }

    /// Whether an apply waits for its answer.
    pub fn waiting(&self) -> bool {
        self.pending.is_some() && self.owed.is_none()
    }

    /// Whether an apply waits for its answer or for its revert.
    fn unsettled(&self) -> bool {
        self.pending.is_some()
    }

    /// The seconds left, while an apply waits for its answer.
    fn seconds_left(&self) -> Option<u64> {
        let pending = self.pending.as_ref().filter(|_| self.waiting())?;
        let left = pending.deadline_ms.saturating_sub((self.clock)());
        Some(left.div_ceil(1000))
    }

    /// Applies `next` over `previous`, the file written first, and waits for the answer.
    /// A trial already pending keeps the configuration from before it: the page's alert is not
    /// modal, and Revert goes back there, never to a trial that was not kept. A second trial
    /// restarts the countdown. One that was sent and not answered may still show, so it is a
    /// trial as well.
    // shortcut: one trial is kept, so one made while other displays are plugged in than those of
    // a trial not yet reverted leaves that one as it is; keep one for each set of displays if
    // such a trial is ever seen to return.
    fn begin(&mut self, previous: &Configuration, next: &Configuration) -> Result<Outcome, String> {
        let displays = displays(&self.model.heads());
        let before = self
            .pending
            .as_ref()
            .filter(|pending| pending.displays == displays)
            .map_or_else(|| previous.text(), |pending| pending.previous.clone());
        let pending = Pending::begin(before, displays, (self.clock)());
        if let Err(error) = self.write(&pending) {
            // Without the file a crash would leave the trial: nothing is applied.
            return Err(error.to_string());
        }
        let outcome = self.model.apply(next);
        if matches!(outcome, Ok(Outcome::Applied | Outcome::Unanswered)) {
            self.settle();
            self.pending = Some(pending);
            self.trials = self.trials.wrapping_add(1);
        } else {
            self.keep_file();
        }
        outcome
    }

    /// Writes `pending` to the revert file, 0600, by a rename.
    fn write(&self, pending: &Pending) -> std::io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        file.parent()
            .ok_or_else(|| std::io::Error::other("no directory"))
            .and_then(std::fs::create_dir_all)
            .and_then(|()| {
                athanor_unit::atomic::write_atomically_mode(file, &pending.encode(), 0o600)
            })
    }

    /// The file holds the trial still pending, if any, so that a crash still reverts it, and is
    /// gone otherwise.
    fn keep_file(&self) {
        match &self.pending {
            Some(pending) => {
                if let Err(error) = self.write(pending) {
                    tracing::warn!(%error, "the display revert state could not be written back");
                }
            }
            None => {
                if let Some(file) = &self.file {
                    remove(file);
                }
            }
        }
    }

    /// The person's answer, or the countdown's: what the page does next. A revert that is owed is
    /// tried again once the displays have changed, or answer again. Whether anything changed.
    pub fn tick(&mut self, answer: Option<Answer>) -> bool {
        let Some(pending) = &self.pending else {
            return false;
        };
        if let Some(owed) = &self.owed {
            return (self.clock)() >= owed.after
                && owed.tried != self.model.generation()
                && self.revert();
        }
        match pending.decide((self.clock)(), answer) {
            Decision::Wait(_) => false,
            Decision::Keep => {
                self.end();
                true
            }
            Decision::Revert(_) => self.revert(),
        }
    }

    /// Forgets the trial and what was said of its revert.
    fn settle(&mut self) {
        self.pending = None;
        self.owed = None;
        self.said = None;
        self.unsaid = None;
    }

    fn end(&mut self) {
        self.settle();
        if let Some(file) = &self.file {
            remove(file);
        }
    }

    /// Ends the trial with a revert that did not go as asked.
    fn end_with(&mut self, said: String) {
        self.end();
        self.unsaid = Some(said.clone());
        self.said = Some(said);
    }

    /// What the page says of the last revert, if it did not go as asked.
    fn says(&self) -> Option<&str> {
        let owed = self.owed.as_ref().map(|owed| owed.why.as_str());
        owed.or(self.said.as_deref())
    }

    /// Applies the configuration from before the trial; when the compositor refuses it, the
    /// preferred mode of every head once, and says so. While its displays are not those plugged
    /// in, or do not answer, it stays owed, said once. Whether anything changed.
    fn revert(&mut self) -> bool {
        let Some(pending) = self.pending.clone() else {
            return false;
        };
        let Some(previous) = Configuration::parse(&pending.previous) else {
            tracing::warn!("the previous display configuration does not parse");
            self.end_with(tr("The previous settings could not be restored"));
            return true;
        };
        let mut applied = self.apply_to(&pending.displays, &previous);
        if applied == Ok(Outcome::Cancelled) {
            // The outputs changed under the serial it was made on: once more, on the new one.
            self.model.poll();
            applied = self.apply_to(&pending.displays, &previous);
        }
        // Only a refusal by the compositor falls back: a reset to the preferred modes is applied,
        // and persisted, for nothing less.
        let refused = applied == Ok(Outcome::Failed);
        if refused {
            tracing::warn!("the previous display configuration was refused");
            applied = self.preferred();
        }
        match applied {
            Ok(Outcome::Applied) if refused => self.end_with(tr(
                "The previous settings could not be restored: each display is at its preferred mode",
            )),
            Ok(Outcome::Applied) => self.end(),
            Ok(Outcome::Failed) => {
                self.end_with(tr("The previous settings could not be restored"));
            }
            Ok(Outcome::Cancelled) => {
                return self.owe(
                    tr("The displays changed meanwhile: the previous settings return once they are connected as before"),
                    0,
                );
            }
            Ok(Outcome::Unanswered) => {
                let last = self.owed.as_ref().map_or(0, |owed| owed.pause);
                let pause = last.saturating_mul(2).clamp(RESEND_MS.0, RESEND_MS.1);
                return self.owe(unanswered(), pause);
            }
            Err(error) => {
                tracing::warn!(%error, "the previous display configuration could not be sent");
                return self.owe(unanswered(), 0);
            }
        }
        true
    }

    /// Keeps the revert for the next change of the heads, `pause` milliseconds from now at the
    /// soonest, because of `why`, spoken when it is not what was said last. The file says that
    /// the countdown is over, so a Settings started again does not ask what has its answer.
    /// Whether what is said changed.
    fn owe(&mut self, why: String, pause: u64) -> bool {
        let now = (self.clock)();
        let counting = self.pending.as_mut().filter(|it| it.deadline_ms > now);
        if let Some(pending) = counting {
            pending.deadline_ms = now;
            self.keep_file();
        }
        // Without connecting: a connection made now is the change that is waited for.
        let tried = self.model.generation.get();
        let news = self.owed.as_ref().is_none_or(|owed| owed.why != why);
        if news {
            self.unsaid = Some(why.clone());
        }
        self.owed = Some(Owed {
            tried,
            pause,
            after: now.saturating_add(pause),
            why,
        });
        news
    }

    /// Applies `previous` while the displays plugged in are `wanted`; `Cancelled` otherwise, as
    /// the compositor answers when they change.
    fn apply_to(&self, wanted: &str, previous: &Configuration) -> Result<Outcome, String> {
        let heads = self.model.heads();
        if self.model.link.borrow().is_none() {
            return Err(tr("no connection to the compositor"));
        }
        if displays(&heads) != wanted {
            return Ok(Outcome::Cancelled);
        }
        // An attempt that was not answered may have been made all the same.
        if self.owed.is_some() && Configuration::of(&heads) == *previous {
            return Ok(Outcome::Applied);
        }
        self.model.apply(previous)
    }

    /// Applies each head at its preferred mode, scale 1 and no rotation, once.
    fn preferred(&self) -> Result<Outcome, String> {
        let heads = self.model.heads();
        let mut preferred = Configuration::of(&heads);
        for (config, head) in preferred.heads.iter_mut().zip(&heads) {
            let mode = head
                .modes
                .iter()
                .find(|mode| mode.preferred)
                .or(head.modes.first());
            if let Some(mode) = mode {
                config.enabled = true;
                config.mode = Some((mode.width, mode.height, mode.refresh));
                config.scale = 1.0;
                config.transform = Transform::Normal;
            }
        }
        self.model.apply(&preferred)
    }
}

fn unanswered() -> String {
    tr("The displays do not answer: the previous settings return once they do")
}

/// Which displays `heads` are, on one line: a configuration names connectors only, and another
/// display on the same one is not to take it.
fn displays(heads: &[Head]) -> String {
    let mut displays: Vec<_> = heads
        .iter()
        .map(|head| (&head.name, &head.make, &head.model, &head.serial))
        .collect();
    displays.sort();
    format!("{displays:?}")
}

fn remove(file: &Path) {
    if let Err(error) = std::fs::remove_file(file) {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(%error, ?file, "the display revert state could not be removed");
        }
    }
}

/// What a control of the page changes.
#[derive(Clone, Debug, PartialEq)]
enum Control {
    Enable(String),
    Resolution(String),
    Refresh(String),
    Scale(String),
    Rotation(String),
    VariableRefresh(String),
    Arrangement,
    Identify,
    Keep,
    Revert,
}

/// The Displays page, on the process's outputs and session bus.
pub fn new() -> Box<dyn Page> {
    let model = Model::shared();
    let file = revert_file();
    // A pending apply left by a Settings that stopped connects at once, to revert on time.
    if file.as_deref().is_some_and(Path::exists) {
        let _heads = model.heads();
    }
    let keeper = Rc::new(RefCell::new(Keeper::new(
        model.clone(),
        file,
        Rc::new(boot_ms),
    )));
    if keeper.borrow().waiting() {
        count_down(&keeper);
    }
    Box::new(Displays::with(model, Box::new(BusOsd::new()), keeper))
}

/// The page of SE12.
pub struct Displays {
    model: Rc<Model>,
    osd: Box<dyn Osd>,
    keeper: Rc<RefCell<Keeper>>,
    controls: Vec<(WidgetId, Control)>,
    /// The heads as drawn, in the arrangement's order for its positions.
    drawn: Vec<Head>,
    arranged: Vec<String>,
    seen: u64,
    /// The countdown's label, updated each second without a rebuild.
    countdown: Option<WidgetId>,
    /// The trial whose question took the focus, while the page is shown.
    asked: Option<u64>,
    /// The numbers are shown.
    identifying: bool,
    /// What the last change came to, on the row of its output.
    note: Option<(String, String)>,
    /// The note's text until it is spoken.
    unsaid: Option<String>,
    /// Starts the countdown of a trial: [`count_down`], which the tests, run with no main
    /// context of their own, replace by turns of their clock.
    arm: fn(&Rc<RefCell<Keeper>>),
}

impl Displays {
    /// The page on `model`, `osd` and `keeper`.
    pub fn with(model: Rc<Model>, osd: Box<dyn Osd>, keeper: Rc<RefCell<Keeper>>) -> Self {
        Self {
            model,
            osd,
            keeper,
            controls: Vec::new(),
            drawn: Vec::new(),
            arranged: Vec::new(),
            seen: 0,
            countdown: None,
            asked: None,
            identifying: false,
            note: None,
            unsaid: None,
            arm: count_down,
        }
    }

    fn control(&self, id: WidgetId) -> Option<Control> {
        self.controls
            .iter()
            .find(|(widget, _)| *widget == id)
            .map(|(_, control)| control.clone())
    }

    fn push(&mut self, id: WidgetId, control: Control) {
        self.controls.push((id, control));
    }

    /// Applies `next`. A change the person may not see asks to keep it; one that leaves no
    /// output on is refused before it is sent.
    fn apply(&mut self, name: &str, next: Configuration) {
        if !next.heads.iter().any(|head| head.enabled) {
            self.refuse(name, tr("At least one display stays on"));
            return;
        }
        let previous = Configuration::of(&self.drawn);
        let asks = asks_to_keep(&previous, &next);
        let outcome = if asks {
            let counting = self.keeper.borrow().unsettled();
            let outcome = self.keeper.borrow_mut().begin(&previous, &next);
            if !counting && self.keeper.borrow().unsettled() {
                (self.arm)(&self.keeper);
            }
            outcome
        } else {
            self.model.apply(&next)
        };
        match outcome {
            Ok(Outcome::Applied) => (self.note, self.unsaid) = (None, None),
            // The question of a trial is what the page says of it.
            Ok(Outcome::Unanswered) if asks => (self.note, self.unsaid) = (None, None),
            Ok(Outcome::Unanswered) => self.refuse(
                name,
                tr("The display did not answer: the change may still take effect"),
            ),
            Ok(Outcome::Failed) => self.refuse(name, tr("Not applied: the display refused it")),
            Ok(Outcome::Cancelled) => {
                self.refuse(name, tr("Not applied: the displays changed meanwhile"));
            }
            Err(error) => self.refuse(name, tr("Not applied: {error}").replace("{error}", &error)),
        }
    }

    /// Notes on the output `name` why its change does not hold, to be shown and spoken.
    fn refuse(&mut self, name: &str, said: String) {
        self.unsaid = Some(said.clone());
        self.note = Some((name.to_owned(), said));
    }

    /// The configuration drawn, with `change` made to the head `name`.
    fn changed(
        &self,
        name: &str,
        change: impl FnOnce(&mut athanor_sulphur_client::outputs::HeadConfig, &Head),
    ) -> Option<Configuration> {
        let mut next = Configuration::of(&self.drawn);
        let head = self.drawn.iter().find(|head| head.name == name)?;
        change(next.head_mut(name)?, head);
        Some(next)
    }

    fn draw_output(
        &mut self,
        ctx: &Ctx,
        ui: &mut Ui,
        body: WidgetId,
        head: &Head,
        number: Option<u32>,
    ) {
        let title = match number {
            Some(number) => format!("{number}. {}", output_name(head)),
            None => output_name(head),
        };
        let group = ui.add(body, Kind::Group(title.clone()));
        // The title of a display of the same model may pass to it.
        ui.set_key(group, &head.name);
        row::heading(ui, group, ctx.look, &title);
        if let Some((_, said)) = self.note.as_ref().filter(|(at, _)| *at == head.name) {
            let note = ui.add(group, Kind::Label(said.clone()));
            ctx.look.note(ui, note);
            // It comes and goes, and the switch beside it stays the same.
            ui.set_key(note, "said");
        }
        let name = head.name.clone();
        let on = row::switch(
            ui,
            group,
            &tr("Use this display"),
            Some(&head.name),
            head.enabled,
        );
        self.push(on, Control::Enable(name.clone()));
        let Some(current) = head.mode() else {
            return;
        };
        let sizes = sizes(head);
        let size_items: Vec<String> = sizes
            .iter()
            .map(|&(w, h, preferred)| {
                let size = format!("{w} × {h}");
                if preferred {
                    tr("{size} (recommended)").replace("{size}", &size)
                } else {
                    size
                }
            })
            .collect();
        let size_items: Vec<&str> = size_items.iter().map(String::as_str).collect();
        let at = sizes
            .iter()
            .position(|&(w, h, _)| (w, h) == (current.width, current.height))
            .unwrap_or(0);
        let id = row::drop_down(
            ui,
            group,
            ctx.look,
            &tr("Resolution"),
            None,
            &size_items,
            at,
        );
        self.push(id, Control::Resolution(name.clone()));

        let rates = rates(head, current.width, current.height);
        let rate_items: Vec<String> = rates.iter().map(|&refresh| hertz(refresh)).collect();
        let rate_items: Vec<&str> = rate_items.iter().map(String::as_str).collect();
        let at = rates
            .iter()
            .position(|&r| r == current.refresh)
            .unwrap_or(0);
        let id = row::drop_down(
            ui,
            group,
            ctx.look,
            &tr("Refresh rate"),
            None,
            &rate_items,
            at,
        );
        self.push(id, Control::Refresh(name.clone()));

        let scales = scales(head.scale);
        let scale_items: Vec<String> = scales.iter().map(|&s| percent(s)).collect();
        let scale_items: Vec<&str> = scale_items.iter().map(String::as_str).collect();
        let at = scales.iter().position(|&s| s == head.scale).unwrap_or(0);
        let id = row::drop_down(ui, group, ctx.look, &tr("Scale"), None, &scale_items, at);
        self.push(id, Control::Scale(name.clone()));

        let turns = [tr("None"), tr("90°"), tr("180°"), tr("270°")];
        let turns: Vec<&str> = turns.iter().map(String::as_str).collect();
        let at = ROTATIONS
            .iter()
            .position(|&t| t == head.transform)
            .unwrap_or(0);
        let id = row::drop_down(ui, group, ctx.look, &tr("Rotation"), None, &turns, at);
        self.push(id, Control::Rotation(name.clone()));

        if let Some(sync) = head.adaptive_sync {
            let id = row::switch(ui, group, &tr("Variable refresh rate"), None, sync);
            self.push(id, Control::VariableRefresh(name));
        }
    }
}

/// How a head is named to the person: its make and model, else its description.
pub fn output_name(head: &Head) -> String {
    let named = format!("{} {}", head.make, head.model);
    if named.trim().is_empty() {
        head.description.clone()
    } else {
        named.trim().to_owned()
    }
}

/// The number Identify shows on each enabled output: the connector names in order, from 1,
/// as `athanor-osd`'s `identify::numbers` gives them (OD19).
pub fn numbers(heads: &[Head]) -> Vec<(String, u32)> {
    let mut names: Vec<&str> = heads
        .iter()
        .filter(|head| head.enabled)
        .map(|head| head.name.as_str())
        .collect();
    names.sort_unstable();
    names
        .into_iter()
        .zip(1u32..)
        .map(|(name, number)| (name.to_owned(), number))
        .collect()
}

/// The sizes of `head`'s modes, in the order it lists them, each once, the preferred marked.
fn sizes(head: &Head) -> Vec<(i32, i32, bool)> {
    let mut sizes: Vec<(i32, i32, bool)> = Vec::new();
    for mode in &head.modes {
        match sizes
            .iter_mut()
            .find(|(w, h, _)| (*w, *h) == (mode.width, mode.height))
        {
            Some(size) => size.2 |= mode.preferred,
            None => sizes.push((mode.width, mode.height, mode.preferred)),
        }
    }
    sizes
}

/// The refresh rates `head` lists at a size.
fn rates(head: &Head, width: i32, height: i32) -> Vec<i32> {
    head.modes
        .iter()
        .filter(|mode| (mode.width, mode.height) == (width, height))
        .map(|mode| mode.refresh)
        .collect()
}

/// The mode of `head` at a size: its preferred one there, else the fastest.
fn mode_at(head: &Head, width: i32, height: i32) -> Option<(i32, i32, i32)> {
    let at = || {
        head.modes
            .iter()
            .filter(|m| (m.width, m.height) == (width, height))
    };
    at().find(|m| m.preferred)
        .or_else(|| at().max_by_key(|m| m.refresh))
        .map(|m| (m.width, m.height, m.refresh))
}

fn hertz(refresh_mhz: i32) -> String {
    hertz_with(refresh_mhz, athanor_i18n::decimal_point())
}

fn hertz_with(refresh_mhz: i32, point: char) -> String {
    if refresh_mhz <= 0 {
        return tr("Automatic");
    }
    let hertz = format!("{:.2}", f64::from(refresh_mhz) / 1000.0);
    format!("{} Hz", hertz.replace('.', point.encode_utf8(&mut [0; 4])))
}

fn percent(scale: f64) -> String {
    format!("{:.0} %", scale * 100.0)
}

/// [`SCALES`], with `current` among them when it is another.
fn scales(current: f64) -> Vec<f64> {
    let mut scales = SCALES.to_vec();
    if !scales.contains(&current) {
        scales.push(current);
        scales.sort_by(f64::total_cmp);
    }
    scales
}

/// Whether going from `previous` to `next` changes what the person may not see again: a
/// resolution, a refresh rate, a scale, a rotation or the outputs on (SE12).
fn asks_to_keep(previous: &Configuration, next: &Configuration) -> bool {
    previous.heads.iter().any(|was| {
        next.heads
            .iter()
            .find(|now| now.name == was.name)
            .is_none_or(|now| {
                was.enabled != now.enabled
                    || (now.enabled
                        && (was.mode != now.mode
                            || was.scale != now.scale
                            || was.transform != now.transform))
            })
    })
}

/// The right edge of the enabled heads, in logical pixels: 0 with none.
fn right_of_enabled(heads: &[Head]) -> i32 {
    heads
        .iter()
        .filter(|head| head.enabled)
        .filter_map(|head| rect(head, String::new()))
        .map(|area| area.x.saturating_add(area.width))
        .max()
        .unwrap_or(0)
}

/// The words of the arrangement's descriptions (SL7).
fn arrangement_text() -> ArrangementText {
    ArrangementText {
        sides: [
            tr("left of {}"),
            tr("right of {}"),
            tr("above {}"),
            tr("below {}"),
        ],
        beside: [tr("at the top"), tr("at the centre"), tr("at the bottom")],
        stacked: [tr("at the left"), tr("at the centre"), tr("at the right")],
        join: tr(", "),
        refused: tr("The display cannot move there"),
    }
}

/// An enabled head as the arrangement draws it: its size after its scale and turn.
fn rect(head: &Head, label: String) -> Option<OutputRect> {
    let mode = head.mode()?;
    let scale = if head.scale > 0.0 { head.scale } else { 1.0 };
    let (w, h) = if head.transform.quarter() {
        (mode.height, mode.width)
    } else {
        (mode.width, mode.height)
    };
    // A mode is at most 65535 pixels a side (DRM's u16) and the scale at least 1, so the cast
    // keeps the value; a head with no side is not drawn.
    let side = |side: i32| {
        let side = (f64::from(side) / scale).round();
        (1.0..=f64::from(i32::MAX))
            .contains(&side)
            .then_some(side as i32)
    };
    Some(OutputRect {
        label,
        x: head.x,
        y: head.y,
        width: side(w)?,
        height: side(h)?,
    })
}

impl Page for Displays {
    fn refusal(&mut self) -> Option<String> {
        self.unsaid
            .take()
            .or_else(|| self.keeper.borrow_mut().unsaid.take())
    }

    fn draw(&mut self, ctx: &Ctx, ui: &mut Ui, column: WidgetId) {
        self.controls.clear();
        self.countdown = None;
        self.drawn = self.model.heads();
        self.seen = self.model.generation();
        let title = ctx
            .registry
            .page(PAGE)
            .map_or_else(|| tr("Displays"), |page| page.title.clone());
        let title = ui.add(column, Kind::Label(title));
        ctx.look.title(ui, title);
        let view = ui.scroll(column, VIEW_HEIGHT);
        let body = row::column(ui, view);

        let left = self.keeper.borrow().seconds_left();
        if let Some(left) = left {
            let question = tr("Keep these display settings?");
            let alert = ui.alert(body, &question);
            row::heading(ui, alert, ctx.look, &question);
            let label = ui.add(alert, Kind::Label(countdown(left)));
            // Its text changes each second, and the buttons beside it stay the same.
            ui.set_key(label, "countdown");
            self.countdown = Some(label);
            let buttons = ui.add(alert, Kind::Row);
            let revert = ui.add(buttons, Kind::Button(tr("Revert")));
            let keep = ui.add(buttons, Kind::Button(tr("Keep")));
            self.push(revert, Control::Revert);
            self.push(keep, Control::Keep);
            // Only a new trial takes the focus: drawn again, it stays where the person put it.
            let trial = self.keeper.borrow().trials;
            if self.asked.replace(trial) != Some(trial) {
                ui.layout();
                ui.set_focus(Some(revert));
            }
        }
        if let Some(said) = self.keeper.borrow().says() {
            let note = ui.add(body, Kind::Label(said.to_owned()));
            ctx.look.note(ui, note);
        }
        if self.drawn.is_empty() {
            ui.add(body, Kind::Label(tr("No display found")));
            return;
        }
        let numbers = numbers(&self.drawn);
        let number = |name: &str| {
            numbers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, number)| *number)
        };
        let enabled: Vec<&Head> = self.drawn.iter().filter(|head| head.enabled).collect();
        let rects: Vec<OutputRect> = enabled
            .iter()
            .filter_map(|head| {
                rect(
                    head,
                    number(&head.name).map_or_else(String::new, |n| n.to_string()),
                )
            })
            .collect();
        if rects.len() == enabled.len() {
            self.arranged = enabled.iter().map(|head| head.name.clone()).collect();
            if let Some(id) =
                ui.output_arrangement(body, &tr("Arrangement"), &rects, &arrangement_text())
            {
                self.push(id, Control::Arrangement);
            }
        }
        if self.osd.present() {
            let label = if self.identifying {
                tr("Hide numbers")
            } else {
                tr("Identify")
            };
            let id = row::button(ui, body, ctx.look, &tr("Identify displays"), None, &label);
            self.push(id, Control::Identify);
        }
        let heads = self.drawn.clone();
        for head in &heads {
            self.draw_output(ctx, ui, body, head, number(&head.name));
        }
    }

    fn event(&mut self, ctx: &Ctx, ui: &mut Ui, event: &Event) {
        let (id, control) = match *event {
            Event::Escape if self.keeper.borrow().waiting() => {
                self.keeper.borrow_mut().tick(Some(Answer::Revert));
                ctx.dirty.notify();
                return;
            }
            Event::Clicked(id) | Event::Toggled(id) | Event::Changed(id) => {
                match self.control(id) {
                    Some(control) => (id, control),
                    None => return,
                }
            }
            _ => return,
        };
        let next = match control {
            Control::Keep | Control::Revert => {
                let answer = if control == Control::Keep {
                    Answer::Keep
                } else {
                    Answer::Revert
                };
                self.keeper.borrow_mut().tick(Some(answer));
                ctx.dirty.notify();
                return;
            }
            Control::Identify => {
                self.identifying = !self.identifying;
                self.osd.identify(self.identifying);
                ctx.dirty.notify();
                return;
            }
            Control::Arrangement => {
                let positions = ui.output_positions(id);
                let mut next = Configuration::of(&self.drawn);
                for (name, (x, y)) in self.arranged.iter().zip(positions) {
                    if let Some(head) = next.head_mut(name) {
                        (head.x, head.y) = (x, y);
                    }
                }
                self.arranged
                    .first()
                    .cloned()
                    .map(|name| (name, Some(next)))
            }
            Control::Enable(name) => {
                let on = ui.is_active(id);
                let right = right_of_enabled(&self.drawn);
                let next = self.changed(&name, |config, head| {
                    config.enabled = on;
                    if on && !head.enabled {
                        // A disabled head reports no position: placed where it overlaps
                        // nothing, right of the enabled heads, as Sulphur places a new output.
                        (config.x, config.y) = (right, 0);
                    }
                    if on && config.mode.is_none() {
                        config.mode = head
                            .modes
                            .iter()
                            .find(|m| m.preferred)
                            .or(head.modes.first())
                            .map(|m| (m.width, m.height, m.refresh));
                    }
                });
                Some((name, next))
            }
            Control::Resolution(name) => {
                let chosen = ui.chosen(id);
                let next = self.changed(&name, |config, head| {
                    if let Some((w, h, _)) = chosen.and_then(|at| sizes(head).get(at).copied()) {
                        config.mode = mode_at(head, w, h);
                    }
                });
                Some((name, next))
            }
            Control::Refresh(name) => {
                let chosen = ui.chosen(id);
                let next = self.changed(&name, |config, head| {
                    if let Some((w, h, _)) = config.mode {
                        if let Some(refresh) =
                            chosen.and_then(|at| rates(head, w, h).get(at).copied())
                        {
                            config.mode = Some((w, h, refresh));
                        }
                    }
                });
                Some((name, next))
            }
            Control::Scale(name) => {
                let chosen = ui.chosen(id);
                let next = self.changed(&name, |config, head| {
                    if let Some(scale) = chosen.and_then(|at| scales(head.scale).get(at).copied()) {
                        config.scale = scale;
                    }
                });
                Some((name, next))
            }
            Control::Rotation(name) => {
                let chosen = ui.chosen(id);
                let next = self.changed(&name, |config, _| {
                    if let Some(turn) = chosen.and_then(|at| ROTATIONS.get(at).copied()) {
                        config.transform = turn;
                    }
                });
                Some((name, next))
            }
            Control::VariableRefresh(name) => {
                let on = ui.is_active(id);
                let next = self.changed(&name, |config, _| config.adaptive_sync = Some(on));
                Some((name, next))
            }
        };
        if let Some((name, Some(next))) = next {
            if next != Configuration::of(&self.drawn) {
                self.apply(&name, next);
            }
        }
        // Drawn again from the outputs: a refused change shows what holds.
        ctx.dirty.notify();
    }

    fn turn(&mut self, _ctx: &Ctx, ui: &mut Ui) -> Turn {
        let mut keeper = self.keeper.borrow_mut();
        if keeper.tick(None) {
            return Turn::Rebuild;
        }
        let left = keeper.seconds_left();
        drop(keeper);
        if self.model.generation() != self.seen {
            return Turn::Rebuild;
        }
        match (self.countdown, left) {
            (Some(label), Some(left)) => {
                let _shown = ui.set_text(label, &countdown(left));
                Turn::Updated
            }
            (None, Some(_)) | (Some(_), None) => Turn::Rebuild,
            (None, None) => Turn::Unchanged,
        }
    }

    fn section(&self, id: &str) -> Option<WidgetId> {
        let mode = |(_, control): &&(WidgetId, Control)| matches!(control, Control::Resolution(_));
        // While a trial waits, the focus stays on Revert, so that Enter cancels it (SE12).
        let revert = |(_, control): &&(WidgetId, Control)| matches!(control, Control::Revert);
        (id == "mode")
            .then(|| {
                let revert = self.controls.iter().find(revert);
                revert.or_else(|| self.controls.iter().find(mode))
            })
            .flatten()
            .map(|&(widget, _)| widget)
    }

    fn leave(&mut self) {
        // What was said goes with the page; an error still to be spoken is kept, and so is why a
        // revert is still owed.
        if self.unsaid.is_none() {
            self.note = None;
        }
        let mut keeper = self.keeper.borrow_mut();
        if keeper.unsaid.is_none() {
            keeper.said = None;
        }
        drop(keeper);
        // A question the page comes back to appears again, and takes the focus.
        self.countdown = None;
        self.asked = None;
        if self.identifying {
            self.identifying = false;
            self.osd.identify(false);
        }
    }

    fn keeps_refusal(&self) -> bool {
        true
    }
}

/// Ticks `keeper` each second until its apply is kept or reverted. The timer holds it, so the
/// deadline reverts with the page not shown or the window closed; each tick also wakes the loop,
/// whose turn updates the countdown shown.
fn count_down(keeper: &Rc<RefCell<Keeper>>) {
    let keeper = Rc::clone(keeper);
    glib::timeout_add_seconds_local(1, move || {
        let mut held = keeper.borrow_mut();
        held.tick(None);
        if held.unsettled() {
            glib::ControlFlow::Continue
        } else {
            glib::ControlFlow::Break
        }
    });
}

fn countdown(seconds: u64) -> String {
    tr("Reverting in {seconds} seconds").replace("{seconds}", &seconds.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use athanor_sulphur_client::outputs::Mode;

    use super::*;
    use crate::pages::test_harness::Harness;

    fn mode(width: i32, height: i32, refresh: i32, preferred: bool) -> Mode {
        Mode {
            width,
            height,
            refresh,
            preferred,
        }
    }

    fn head(name: &str, x: i32) -> Head {
        Head {
            name: name.into(),
            description: format!("{name} monitor"),
            make: "DEL".into(),
            model: name.into(),
            serial: String::new(),
            enabled: true,
            modes: vec![
                mode(1920, 1080, 60_000, true),
                mode(1920, 1080, 50_000, false),
                mode(1280, 720, 60_000, false),
            ],
            current: Some(0),
            x,
            y: 0,
            scale: 1.0,
            transform: Transform::Normal,
            adaptive_sync: Some(false),
        }
    }

    /// The compositor as the tests play it: its heads, the configurations sent, and the
    /// answers it gives in turn (applied when none is queued). What it does not answer it applies.
    #[derive(Default)]
    struct Fake {
        heads: Vec<Head>,
        sent: Vec<Configuration>,
        answers: VecDeque<Outcome>,
        /// Applies that are refused before anything is sent, as the client refuses one naming a
        /// head no longer plugged in.
        refusals: usize,
        /// The connection's next read fails so.
        broken: Option<String>,
        /// The compositor answers no connection.
        silent: bool,
        /// The heads changed since the last read.
        changed: bool,
        /// A file that must exist when a configuration is sent, and whether it did each time.
        watched: Option<(PathBuf, Vec<bool>)>,
    }

    struct FakeLink(Rc<RefCell<Fake>>);

    impl Link for FakeLink {
        fn heads(&self) -> Vec<Head> {
            self.0.borrow().heads.clone()
        }

        fn apply(&mut self, configuration: &Configuration) -> Result<Outcome, String> {
            let mut fake = self.0.borrow_mut();
            if fake.refusals > 0 {
                fake.refusals -= 1;
                return Err("eDP-1 is not a head".into());
            }
            let mut named: Vec<_> = configuration.heads.iter().map(|h| &h.name).collect();
            let mut plugged: Vec<_> = fake.heads.iter().map(|h| &h.name).collect();
            named.sort();
            plugged.sort();
            if named != plugged {
                return Err("a configuration names every current head once".into());
            }
            if let Some((file, seen)) = &mut fake.watched {
                let exists = file.exists();
                seen.push(exists);
            }
            fake.sent.push(configuration.clone());
            let answer = fake.answers.pop_front().unwrap_or(Outcome::Applied);
            if matches!(answer, Outcome::Applied | Outcome::Unanswered) {
                for head in &mut fake.heads {
                    let Some(wanted) = configuration.heads.iter().find(|h| h.name == head.name)
                    else {
                        continue;
                    };
                    head.enabled = wanted.enabled;
                    head.current = wanted.mode.and_then(|(w, h, r)| {
                        head.modes
                            .iter()
                            .position(|m| (m.width, m.height, m.refresh) == (w, h, r))
                    });
                    (head.x, head.y) = (wanted.x, wanted.y);
                    head.scale = wanted.scale;
                    head.transform = wanted.transform;
                    head.adaptive_sync = wanted.adaptive_sync;
                }
            }
            Ok(answer)
        }

        fn dispatch(&mut self) -> Result<bool, String> {
            let mut fake = self.0.borrow_mut();
            match fake.broken.take() {
                Some(error) => Err(error),
                None => Ok(std::mem::take(&mut fake.changed)),
            }
        }
    }

    /// A model that connects to `fake`, as the process's own does to the compositor.
    fn connecting(fake: &Rc<RefCell<Fake>>) -> Rc<Model> {
        let fake = fake.clone();
        let open = move |_: &Rc<Model>| -> Result<Box<dyn Link>, Error> {
            if fake.borrow().silent {
                return Err(Error::Connection("no answer".into()));
            }
            Ok(Box::new(FakeLink(fake.clone())))
        };
        Model::on(None, true, Box::new(open))
    }

    #[derive(Default)]
    struct FakeOsd {
        present: bool,
        calls: Rc<RefCell<Vec<bool>>>,
    }

    impl Osd for FakeOsd {
        fn present(&self) -> bool {
            self.present
        }

        fn identify(&self, show: bool) {
            self.calls.borrow_mut().push(show);
        }
    }

    /// A directory of the test's own, removed first.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("settings-displays-{name}-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    /// Every widget, level by level from the root.
    fn widgets(ui: &Ui) -> Vec<WidgetId> {
        let mut all = vec![Ui::ROOT];
        let mut at = 0;
        while let Some(&id) = all.get(at) {
            all.extend(&ui.widget(id).children);
            at += 1;
        }
        all
    }

    /// The button labelled `label`.
    fn button(ui: &Ui, label: &str) -> Option<WidgetId> {
        widgets(ui)
            .into_iter()
            .find(|&id| matches!(&ui.widget(id).kind, Kind::Button(text) if text == label))
    }

    struct Rig {
        fake: Rc<RefCell<Fake>>,
        clock: Rc<Cell<u64>>,
        file: PathBuf,
        page: Displays,
        harness: Harness,
        calls: Rc<RefCell<Vec<bool>>>,
    }

    fn rig(name: &str, heads: Vec<Head>, osd: bool) -> Rig {
        let fake = Rc::new(RefCell::new(Fake {
            heads,
            ..Fake::default()
        }));
        let model = connecting(&fake);
        let clock = Rc::new(Cell::new(1_000_000));
        let file = scratch(name).join("athanor-settings").join(FILE);
        let at = clock.clone();
        let keeper = Keeper::new(model.clone(), Some(file.clone()), Rc::new(move || at.get()));
        let calls = Rc::new(RefCell::new(Vec::new()));
        let osd = FakeOsd {
            present: osd,
            calls: calls.clone(),
        };
        let mut page = Displays::with(model, Box::new(osd), Rc::new(RefCell::new(keeper)));
        page.arm = |_| {};
        let mut harness = Harness::new();
        harness.draw(&mut page);
        Rig {
            fake,
            clock,
            file,
            page,
            harness,
            calls,
        }
    }

    impl Rig {
        fn click(&mut self, label: &str) {
            let id =
                button(&self.harness.ui, label).unwrap_or_else(|| panic!("no button {label:?}"));
            self.harness.event(&mut self.page, &Event::Clicked(id));
            self.redraw();
        }

        fn redraw(&mut self) {
            if self.harness.dirty.take() {
                self.harness.draw(&mut self.page);
            }
        }

        /// The displays plugged in are now `heads`, as the compositor's events tell the model.
        fn plugged(&mut self, heads: Vec<Head>) {
            let mut fake = self.fake.borrow_mut();
            (fake.heads, fake.changed) = (heads, true);
            drop(fake);
            assert!(self.page.model.poll());
        }

        /// The compositor answers from now on, or no longer does; the time to connect again has
        /// come.
        fn answering(&mut self, answers: bool) {
            self.fake.borrow_mut().silent = !answers;
            self.page.model.again.set(None);
        }

        fn announced(&self) -> Option<&str> {
            self.harness.ui.announcement().map(|(text, _)| text)
        }

        fn sent(&self) -> usize {
            self.fake.borrow().sent.len()
        }

        fn has_button(&self, label: &str) -> bool {
            button(&self.harness.ui, label).is_some()
        }

        fn last_sent(&self) -> Configuration {
            self.fake
                .borrow()
                .sent
                .last()
                .cloned()
                .expect("a configuration sent")
        }
    }

    #[test]
    fn listed_and_empty() {
        assert!(crate::pages::built(PAGE), "one line of PAGES");
        let mut rig = rig("empty", Vec::new(), true);
        assert!(rig
            .harness
            .labels()
            .contains(&"No display found".to_owned()));
        assert!(!rig.has_button("Identify"), "nothing to identify");
        rig.harness.turn(&mut rig.page);
    }

    #[test]
    fn rows_apply() {
        let mut rig = rig(
            "rows",
            vec![head("eDP-1", 0), head("HDMI-A-1", 1920)],
            false,
        );
        assert_eq!(
            rig.harness.drop_downs(),
            ["Resolution", "Refresh rate", "Scale", "Rotation"].repeat(2)
        );
        let labels = rig.harness.labels();
        // OD19 numbers by connector name, bytewise: "HDMI-A-1" sorts before "eDP-1".
        assert!(labels.contains(&"2. DEL eDP-1".to_owned()), "{labels:?}");
        // Variable refresh: no question asked, the whole configuration sent.
        rig.harness
            .toggle(&mut rig.page, "Variable refresh rate", true);
        let sent = rig.last_sent();
        assert_eq!(sent.heads.len(), 2, "every head named");
        assert_eq!(sent.heads[0].adaptive_sync, Some(true));
        assert!(!rig.page.keeper.borrow().waiting());
        // Scale 150 %: applied, then kept.
        let at = SCALES.iter().position(|&s| s == 1.5).expect("offered");
        rig.harness.choose(&mut rig.page, "Scale", at);
        assert_eq!(rig.last_sent().heads[0].scale, 1.5);
        assert!(rig.page.keeper.borrow().waiting());
        rig.click("Keep");
        assert!(!rig.page.keeper.borrow().waiting());
        assert_eq!(rig.fake.borrow().heads[0].scale, 1.5);
        // The resolution's own refresh rates; the arrangement drawn at the scaled size.
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        assert_eq!(rig.last_sent().heads[0].mode, Some((1280, 720, 60_000)));
        rig.click("Keep");
        rig.harness.choose(&mut rig.page, "Rotation", 1);
        assert_eq!(rig.last_sent().heads[0].transform, Transform::Rotate90);
        rig.click("Keep");
        assert_eq!(rig.fake.borrow().sent.len(), 4);
    }

    #[test]
    fn apply_refused() {
        let mut rig = rig("refused", vec![head("eDP-1", 0)], false);
        for (outcome, said) in [
            (Outcome::Failed, "Not applied: the display refused it"),
            (
                Outcome::Cancelled,
                "Not applied: the displays changed meanwhile",
            ),
        ] {
            rig.fake.borrow_mut().answers.push_back(outcome);
            rig.harness.choose(&mut rig.page, "Refresh rate", 1);
            assert!(rig.harness.labels().contains(&said.to_owned()));
            assert_eq!(
                rig.harness.ui.announcement().map(|(text, _)| text),
                Some(said)
            );
            let shown = rig.harness.ui.chosen(rig.harness.drop_down("Refresh rate"));
            assert_eq!(shown, Some(0), "the control shows what holds");
            assert!(!rig.page.keeper.borrow().waiting());
            assert!(!rig.file.exists(), "no revert state left");
        }
    }

    /// The question takes the focus to Revert when it appears, and a drawing after that leaves
    /// the focus where the person put it.
    #[test]
    fn a_second_less_leaves_revert_and_keep_the_same() {
        let mut rig = rig("same-buttons", vec![head("eDP-1", 0)], false);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        let revert = button(&rig.harness.ui, "Revert");
        assert_eq!(rig.harness.ui.focus(), revert, "the question asks");
        for label in ["Keep", "Revert"] {
            let was = rig.harness.labels();
            let focus = button(&rig.harness.ui, label);
            rig.harness.ui.set_focus(focus);
            assert!(focus.is_some() && rig.harness.ui.focus() == focus);
            rig.clock.set(rig.clock.get() + 1_000);
            rig.harness.draw(&mut rig.page);
            assert_ne!(rig.harness.labels(), was, "another second");
            let now = button(&rig.harness.ui, label);
            assert_eq!(rig.harness.ui.focus(), now, "{label}");
        }
    }

    /// The note about the display leaves the switch that raised it the same.
    #[test]
    fn a_note_leaves_the_switch_of_its_display_the_same() {
        let mut rig = rig("same-switch", vec![head("eDP-1", 0)], false);
        let focus = Some(rig.harness.switch("Use this display"));
        rig.harness.ui.set_focus(focus);
        assert_eq!(rig.harness.ui.focus(), focus);
        rig.harness.toggle(&mut rig.page, "Use this display", false);
        let said = "At least one display stays on".to_owned();
        assert!(rig.harness.labels().contains(&said));
        let now = rig.harness.switch("Use this display");
        assert_eq!(rig.harness.ui.focus(), Some(now));
    }

    /// The numbers follow the connected displays, so the name of the first of two of one model
    /// passes to the second when the first is unplugged. The focus does not pass with it.
    #[test]
    fn the_focus_never_passes_to_another_display_of_the_same_model() {
        let same = |name: &str, x| Head {
            model: "U2720Q".into(),
            ..head(name, x)
        };
        let both = vec![same("DP-1", 0), same("DP-2", 1920)];
        let mut rig = rig("same-model", both, false);
        let switch = |rig: &Rig, name: &str| {
            let mut controls = rig.page.controls.iter();
            let found = controls.find(|(_, control)| *control == Control::Enable(name.into()));
            found.map(|(id, _)| *id)
        };
        for gone in ["DP-1", "DP-2"] {
            let on = switch(&rig, "DP-1");
            rig.harness.ui.set_focus(on);
            assert!(on.is_some() && rig.harness.ui.focus() == on);
            let heads = rig.fake.borrow().heads.clone();
            rig.fake.borrow_mut().heads.retain(|head| head.name != gone);
            let before = std::mem::replace(&mut rig.harness, Harness::new());
            rig.harness.draw(&mut rig.page);
            rig.harness.ui.carry(&before.ui);
            assert_eq!(rig.harness.ui.focus(), switch(&rig, "DP-1"), "{gone} went");
            rig.fake.borrow_mut().heads = heads;
            rig.harness.draw(&mut rig.page);
        }
    }

    #[test]
    fn a_refresh_rate_takes_the_locales_decimal_point() {
        assert_eq!(hertz_with(59_940, ','), "59,94 Hz");
        assert_eq!(hertz_with(60_000, '.'), "60.00 Hz");
    }

    #[test]
    fn last_output_stays() {
        let mut rig = rig("last", vec![head("eDP-1", 0)], false);
        rig.harness.toggle(&mut rig.page, "Use this display", false);
        assert!(rig.fake.borrow().sent.is_empty(), "nothing sent");
        assert!(rig
            .harness
            .labels()
            .contains(&"At least one display stays on".to_owned()));
        assert!(rig
            .harness
            .ui
            .is_active(rig.harness.switch("Use this display")));
    }

    #[test]
    fn absent_rows() {
        let rig = rig(
            "absent",
            vec![head("eDP-1", 0), head("HDMI-A-1", 1920)],
            true,
        );
        let mut words = rig.harness.labels();
        words.extend(rig.harness.drop_downs());
        for absent in ["Mirror", "Night light", "Display mode", "Brightness"] {
            assert!(
                !words.iter().any(|word| word.contains(absent)),
                "{absent} in {words:?}"
            );
        }
        let target = crate::window::resolve(&rig.harness.registry, "displays/mode");
        assert_eq!(target.page(), Some(PAGE), "the section opens the page");
    }

    #[test]
    fn keep_or_revert_dialog() {
        let mut rig = rig(
            "dialog",
            vec![head("eDP-1", 0), head("HDMI-A-1", 1920)],
            false,
        );
        let before = Configuration::of(&rig.fake.borrow().heads);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        let labels = rig.harness.labels();
        assert!(
            labels.contains(&"Keep these display settings?".to_owned()),
            "{labels:?}"
        );
        assert!(
            labels.contains(&"Reverting in 15 seconds".to_owned()),
            "{labels:?}"
        );
        let focus = rig.harness.ui.focus().expect("a focus");
        assert!(
            matches!(&rig.harness.ui.widget(focus).kind, Kind::Button(text) if text == "Revert")
        );
        rig.clock.set(rig.clock.get() + 4_000);
        assert_eq!(rig.harness.turn(&mut rig.page), Turn::Updated);
        assert!(rig
            .harness
            .labels()
            .contains(&"Reverting in 11 seconds".to_owned()));
        // Escape reverts: the configuration of before is sent again.
        rig.harness.event(&mut rig.page, &Event::Escape);
        rig.redraw();
        assert_eq!(rig.last_sent(), before);
        assert!(!rig
            .harness
            .labels()
            .contains(&"Keep these display settings?".to_owned()));
        // A position alone asks nothing.
        let mut moved = before.clone();
        moved.heads[1].x = 1280;
        rig.page.apply("HDMI-A-1", moved);
        assert!(!rig.page.keeper.borrow().waiting());
        // The countdown's end reverts as Revert does.
        rig.harness.draw(&mut rig.page);
        rig.harness.choose(&mut rig.page, "Scale", 4);
        let kept = rig.fake.borrow().sent.len();
        rig.clock.set(rig.clock.get() + 15_000);
        assert_eq!(rig.harness.turn(&mut rig.page), Turn::Rebuild);
        assert_eq!(rig.fake.borrow().sent.len(), kept + 1, "the previous sent");
        assert_eq!(rig.fake.borrow().heads[0].scale, 1.0);
    }

    #[test]
    fn revert_file_before_apply() {
        let mut rig = rig("file", vec![head("eDP-1", 0)], false);
        rig.fake.borrow_mut().watched = Some((rig.file.clone(), Vec::new()));
        rig.harness.choose(&mut rig.page, "Scale", 2);
        let text = std::fs::read_to_string(&rig.file).expect("written before the apply");
        let pending = Pending::decode(&text).expect("a pending apply");
        assert_eq!(pending.deadline_ms, rig.clock.get() + 15_000);
        assert_eq!(
            Configuration::parse(&pending.previous),
            Some(Configuration::of(&[head("eDP-1", 0)]))
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&rig.file)
            .expect("the file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        rig.click("Revert");
        assert!(!rig.file.exists(), "removed at the answer");
        let seen = rig.fake.borrow_mut().watched.take().expect("watched").1;
        assert_eq!(
            seen,
            [true, true],
            "there at the trial, and until its revert holds"
        );

        // A Settings restarted before the deadline reverts at it; one after, at once.
        let model = Model::new(Some(Box::new(FakeLink(rig.fake.clone()))));
        for (late, waits) in [(4_000u64, true), (20_000, false)] {
            let heads = [head("eDP-1", 0)];
            let pending = Pending::begin(Configuration::of(&heads).text(), displays(&heads), 1_000);
            std::fs::create_dir_all(rig.file.parent().expect("dir")).expect("dir");
            std::fs::write(&rig.file, pending.encode()).expect("left by a crash");
            let now = Rc::new(Cell::new(1_000 + late));
            let at = now.clone();
            let mut keeper = Keeper::new(
                model.clone(),
                Some(rig.file.clone()),
                Rc::new(move || at.get()),
            );
            assert!(keeper.waiting());
            let sent = rig.fake.borrow().sent.len();
            assert_eq!(!keeper.tick(None), waits);
            if waits {
                now.set(16_000);
                assert!(keeper.tick(None), "reverted at the deadline");
            }
            assert_eq!(rig.fake.borrow().sent.len(), sent + 1);
            assert!(!rig.file.exists());
        }
        // A file that does not decode is removed.
        std::fs::write(&rig.file, "soon\n").expect("torn");
        let keeper = Keeper::new(model, Some(rig.file.clone()), Rc::new(|| 0));
        assert!(!keeper.waiting());
        assert!(!rig.file.exists(), "removed");
    }

    /// A second trial during the countdown reverts to the configuration from before the first,
    /// and one that fails leaves the first trial's revert state on disk.
    #[test]
    fn a_second_trial_reverts_to_before_the_first() {
        let mut rig = rig("second-trial", vec![head("eDP-1", 0)], false);
        let before = Configuration::of(&rig.fake.borrow().heads);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        let first = Pending::decode(&std::fs::read_to_string(&rig.file).expect("written"))
            .expect("the first trial");
        rig.fake.borrow_mut().answers.push_back(Outcome::Failed);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        assert!(
            rig.page.keeper.borrow().waiting(),
            "the first trial still waits"
        );
        let kept = Pending::decode(&std::fs::read_to_string(&rig.file).expect("kept"))
            .expect("the first trial's state");
        assert_eq!(kept, first, "the failed trial leaves the first one's file");
        rig.harness.choose(&mut rig.page, "Scale", 3);
        assert_eq!(
            Configuration::parse(
                &rig.page
                    .keeper
                    .borrow()
                    .pending
                    .as_ref()
                    .expect("pending")
                    .previous
            ),
            Some(before.clone()),
        );
        rig.click("Revert");
        assert_eq!(rig.last_sent(), before, "back to before the first trial");
        assert!(!rig.file.exists());
    }

    /// The focus goes to Revert once for each trial (SE12): a second one takes it again from
    /// the menu that began it, and a redraw of the same trial leaves it where the person put it.
    #[test]
    fn each_trial_focuses_revert_once() {
        let mut rig = rig("trial-focus", vec![head("eDP-1", 0)], false);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        rig.redraw();
        let revert = |rig: &Rig| button(&rig.harness.ui, "Revert");
        assert_eq!(rig.harness.ui.focus(), revert(&rig), "the first trial");

        let keep = button(&rig.harness.ui, "Keep");
        rig.harness.ui.set_focus(keep);
        rig.harness.draw(&mut rig.page);
        let keep = button(&rig.harness.ui, "Keep");
        assert_eq!(rig.harness.ui.focus(), keep, "the same trial drawn again");

        let scale = rig
            .page
            .controls
            .iter()
            .find(|(_, control)| matches!(control, Control::Scale(_)))
            .map(|(id, _)| *id);
        rig.harness.ui.set_focus(scale);
        assert_eq!(rig.harness.ui.focus(), scale);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.redraw();
        assert_eq!(rig.harness.ui.focus(), revert(&rig), "a second trial");
    }

    #[test]
    fn the_page_come_back_to_while_a_trial_waits_focuses_revert() {
        let mut rig = rig("trial-return", vec![head("eDP-1", 0)], false);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        rig.redraw();
        let keep = button(&rig.harness.ui, "Keep");
        rig.harness.ui.set_focus(keep);
        rig.page.leave();
        rig.harness.draw(&mut rig.page);
        let revert = button(&rig.harness.ui, "Revert");
        assert!(revert.is_some() && rig.harness.ui.focus() == revert);
    }

    /// A stale serial is tried once more; an apply refused before anything is sent changes
    /// nothing and is said; neither resets the heads to their preferred modes.
    #[test]
    fn revert_falls_back_only_on_a_refusal() {
        let mut rig = rig("revert-cancelled", vec![head("eDP-1", 0)], false);
        let before = Configuration::of(&rig.fake.borrow().heads);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.fake.borrow_mut().answers.push_back(Outcome::Cancelled);
        rig.click("Revert");
        let sent = rig.fake.borrow().sent.clone();
        assert_eq!(
            sent.len(),
            3,
            "trial, cancelled revert, revert on the new serial"
        );
        assert_eq!(sent[1..], [before.clone(), before.clone()]);
        assert_eq!(rig.fake.borrow().heads[0].scale, 1.0);

        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.fake.borrow_mut().refusals = 1;
        rig.click("Revert");
        assert_eq!(rig.fake.borrow().sent.len(), 4, "nothing more sent");
        assert_eq!(
            rig.fake.borrow().heads[0].scale,
            1.5,
            "the trial stays, unchanged"
        );
        let said = "The displays do not answer: the previous settings return once they do";
        assert!(rig.harness.labels().contains(&said.to_owned()));
        assert_eq!(
            rig.harness.ui.announcement().map(|(text, _)| text),
            Some(said)
        );
        assert!(rig.file.exists(), "the revert is still owed");
        rig.harness.turn(&mut rig.page);
        assert_eq!(rig.sent(), 4, "not tried again while nothing changed");
        let heads = rig.fake.borrow().heads.clone();
        rig.plugged(heads);
        rig.harness.turn(&mut rig.page);
        assert_eq!(rig.last_sent(), before, "reverted at the next change");
        assert!(!rig.file.exists());
    }

    /// The compositor keeps a trial as the configuration of its displays, so one that cannot be
    /// reverted, a display unplugged, is reverted once the same displays are back: also by a
    /// Settings started again meanwhile, and never on another display at the same connector.
    #[test]
    fn a_revert_waits_for_the_displays_of_its_trial() {
        let displays = vec![head("eDP-1", 0), head("HDMI-A-1", 1920)];
        let mut rig = rig("revert-owed", displays.clone(), false);
        let before = Configuration::of(&displays);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        let trial = rig.fake.borrow().heads.clone();
        rig.plugged(trial[..1].to_vec());
        rig.harness.draw(&mut rig.page);
        rig.click("Revert");
        assert_eq!(rig.sent(), 1, "nothing to send without the display");
        assert!(rig.file.exists(), "the revert is still owed");
        let said = "The displays changed meanwhile: the previous settings return once they are connected as before";
        assert_eq!(
            rig.harness.ui.announcement().map(|(text, _)| text),
            Some(said)
        );
        assert!(!rig.has_button("Keep"), "no question that has its answer");

        let mut other = trial.clone();
        other[1].serial = "another".into();
        rig.plugged(other);
        rig.harness.turn(&mut rig.page);
        assert_eq!(rig.sent(), 1, "another display keeps its configuration");
        rig.plugged(trial[..1].to_vec());
        rig.harness.turn(&mut rig.page);

        let at = rig.clock.clone();
        let restarted = Keeper::new(
            rig.page.model.clone(),
            Some(rig.file.clone()),
            Rc::new(move || at.get()),
        );
        *rig.page.keeper.borrow_mut() = restarted;
        rig.clock.set(rig.clock.get() + 60_000);
        rig.harness.turn(&mut rig.page);
        assert_eq!(rig.sent(), 1);
        assert!(rig.file.exists(), "owed by the Settings started again");

        rig.plugged(trial);
        rig.harness.turn(&mut rig.page);
        assert_eq!(rig.last_sent(), before);
        assert!(!rig.file.exists());
        rig.harness.draw(&mut rig.page);
        assert!(!rig.harness.labels().contains(&said.to_owned()));
    }

    /// A trial made while other displays than an earlier trial's are plugged in goes back to the
    /// configuration of these.
    #[test]
    fn a_trial_on_other_displays_reverts_to_theirs() {
        let displays = vec![head("eDP-1", 0), head("HDMI-A-1", 1920)];
        let mut rig = rig("other-displays", displays, false);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        rig.plugged(vec![head("eDP-1", 0)]);
        rig.harness.draw(&mut rig.page);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.click("Revert");
        assert_eq!(rig.last_sent(), Configuration::of(&[head("eDP-1", 0)]));
        assert!(!rig.file.exists());
    }

    /// A head enabled from off is placed right of the enabled ones, not at the origin they
    /// cover; a connection that fails is dropped once, and the model asks to connect again.
    #[test]
    fn an_enabled_head_goes_right_of_the_others() {
        let mut off = head("HDMI-A-1", 0);
        off.enabled = false;
        off.current = None;
        let mut panel = head("eDP-1", 0);
        panel.scale = 1.25;
        let mut rig = rig("enable-placed", vec![panel, off], false);
        let switch = widgets(&rig.harness.ui)
            .into_iter()
            .filter(|&id| {
                matches!(&rig.harness.ui.widget(id).kind,
                    Kind::Switch { label, .. } if label == "Use this display")
            })
            .nth(1)
            .expect("the second output's switch");
        let event = rig
            .harness
            .ui
            .set_active(switch, true)
            .expect("the switch changed");
        rig.harness.event(&mut rig.page, &event);
        let sent = rig.last_sent();
        let hdmi = sent
            .heads
            .iter()
            .find(|head| head.name == "HDMI-A-1")
            .expect("named");
        assert!(hdmi.enabled);
        assert_eq!((hdmi.x, hdmi.y), (1536, 0), "right of 1920 px at 125 %");

        let model = rig.page.model.clone();
        rig.fake.borrow_mut().broken = Some("the compositor went".into());
        assert!(!model.poll(), "the timer stops");
        assert!(model.lazy.get(), "the next reader connects again");
        assert!(!model.poll(), "nothing left to read");
    }

    /// A trial that was sent and not answered may show: it is asked about, and goes back at its
    /// deadline on the next connection.
    #[test]
    fn a_trial_that_is_not_answered_goes_back() {
        let mut rig = rig("not-answered", vec![head("eDP-1", 0)], false);
        let before = Configuration::of(&rig.fake.borrow().heads);
        rig.fake.borrow_mut().answers.push_back(Outcome::Unanswered);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        assert!(rig.has_button("Keep") && rig.file.exists());
        rig.clock.set(rig.clock.get() + 15_000);
        rig.harness.turn(&mut rig.page);
        assert_eq!((rig.sent(), rig.last_sent()), (2, before));
        assert!(!rig.file.exists());
        assert_eq!(rig.page.keeper.borrow().says(), None);
    }

    /// A change that asks nothing says that it may still take effect; one refused before it was
    /// sent begins no trial.
    #[test]
    fn a_change_that_is_not_answered_is_said() {
        let mut rig = rig("not-answered-plain", vec![head("eDP-1", 0)], false);
        rig.fake.borrow_mut().answers.push_back(Outcome::Unanswered);
        let vrr = "Variable refresh rate";
        rig.harness.toggle(&mut rig.page, vrr, true);
        let said = "The display did not answer: the change may still take effect";
        assert_eq!(rig.announced(), Some(said));
        rig.fake.borrow_mut().refusals = 1;
        rig.harness.choose(&mut rig.page, "Scale", 2);
        assert!(!rig.has_button("Keep") && !rig.file.exists());
        assert_eq!(rig.sent(), 1);
    }

    /// A revert that is not answered is owed until a connection shows it made or takes it: said
    /// once, also after the page was left, and gone with the trial.
    #[test]
    fn a_revert_that_is_not_answered_stays_owed() {
        let owed = "The displays do not answer: the previous settings return once they do";
        for made in [true, false] {
            let mut rig = rig("owed-answer", vec![head("eDP-1", 0)], false);
            let before = Configuration::of(&rig.fake.borrow().heads);
            rig.harness.choose(&mut rig.page, "Scale", 2);
            let trial = rig.fake.borrow().heads.clone();
            rig.fake.borrow_mut().answers.push_back(Outcome::Unanswered);
            rig.answering(false);
            rig.click("Revert");
            assert_eq!(rig.announced(), Some(owed));
            assert!(rig.file.exists(), "kept for a Settings started again");
            rig.harness.turn(&mut rig.page);
            rig.page.leave();
            rig.harness.draw(&mut rig.page);
            assert!(rig.harness.labels().contains(&owed.to_owned()));
            assert_eq!(rig.sent(), 2, "nothing sent without a connection");
            if !made {
                rig.fake.borrow_mut().heads = trial;
            }
            rig.answering(true);
            rig.clock.set(rig.clock.get() + RESEND_MS.0);
            rig.harness.turn(&mut rig.page);
            assert_eq!(Configuration::of(&rig.fake.borrow().heads), before);
            assert_eq!(rig.sent(), if made { 2 } else { 3 });
            rig.harness.draw(&mut rig.page);
            assert!(!rig.harness.labels().contains(&owed.to_owned()));
            assert!(!rig.file.exists());
        }
    }

    /// A compositor that takes connections and answers no configuration is asked less and less
    /// often, each question holding the page.
    #[test]
    fn a_revert_never_answered_is_sent_less_and_less_often() {
        let mut rig = rig("owed-pause", vec![head("eDP-1", 0)], false);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        let trial = rig.fake.borrow().heads.clone();
        rig.fake.borrow_mut().answers = std::iter::repeat_n(Outcome::Unanswered, 100).collect();
        rig.click("Revert");
        let mut at = Vec::new();
        for second in 1..=200 {
            rig.fake.borrow_mut().heads = trial.clone();
            rig.clock.set(rig.clock.get() + 1_000);
            let sent = rig.sent();
            rig.page.keeper.borrow_mut().tick(None);
            if rig.sent() > sent {
                at.push(second);
            }
        }
        assert_eq!(at, [5, 15, 35, 75, 135, 195]);
    }

    /// Settings starts again while a revert asked for before the deadline is owed: it is made,
    /// and not asked about again.
    #[test]
    fn a_revert_owed_before_the_deadline_is_not_asked_again() {
        let mut rig = rig("owed-restart", vec![head("eDP-1", 0)], false);
        let before = Configuration::of(&rig.fake.borrow().heads);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.fake.borrow_mut().refusals = 1;
        rig.click("Revert");
        assert_eq!(rig.sent(), 1, "not sent");
        let at = rig.clock.clone();
        let model = Model::new(Some(Box::new(FakeLink(rig.fake.clone()))));
        let mut restarted = Keeper::new(model, Some(rig.file.clone()), Rc::new(move || at.get()));
        assert!(restarted.tick(None), "reverted at once");
        assert_eq!((rig.sent(), rig.last_sent()), (2, before));
        assert!(!rig.file.exists());
    }

    /// The deadline passes while no connection is made: the revert follows the first one.
    #[test]
    fn a_revert_with_no_connection_follows_the_next() {
        let mut rig = rig("owed-connection", vec![head("eDP-1", 0)], false);
        let before = Configuration::of(&rig.fake.borrow().heads);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.answering(false);
        rig.fake.borrow_mut().broken = Some("closed".into());
        assert!(!rig.page.model.poll());
        rig.clock.set(rig.clock.get() + 15_000);
        for _second in 0..3 {
            rig.page.keeper.borrow_mut().tick(None);
        }
        assert!(rig.file.exists());
        rig.answering(true);
        assert!(rig.page.keeper.borrow_mut().tick(None), "reverted");
        assert_eq!((rig.sent(), rig.last_sent()), (2, before));
        assert!(!rig.file.exists());
    }

    /// A trial kept, or another made, ends what was owed.
    #[test]
    fn another_trial_ends_what_was_owed() {
        let mut rig = rig("owed-ends", vec![head("eDP-1", 0)], false);
        rig.harness.choose(&mut rig.page, "Scale", 2);
        rig.fake.borrow_mut().refusals = 1;
        rig.click("Revert");
        assert!(rig.page.keeper.borrow().says().is_some());
        rig.harness.choose(&mut rig.page, "Scale", 3);
        assert_eq!(rig.page.keeper.borrow().says(), None);
        rig.click("Keep");
        assert_eq!(rig.page.keeper.borrow().says(), None);
        assert!(!rig.file.exists());
    }

    #[test]
    fn revert_fails() {
        let mut rig = rig("revert-fails", vec![head("eDP-1", 0)], false);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        // The previous mode is gone: the revert fails, the preferred modes are tried once.
        rig.fake.borrow_mut().answers.push_back(Outcome::Failed);
        rig.click("Revert");
        let sent = rig.fake.borrow().sent.clone();
        assert_eq!(sent.len(), 3, "trial, revert, preferred: no loop");
        assert_eq!(sent[2].heads[0].mode, Some((1920, 1080, 60_000)));
        let said =
            "The previous settings could not be restored: each display is at its preferred mode";
        assert!(rig.harness.labels().contains(&said.to_owned()));
        assert_eq!(
            rig.harness.ui.announcement().map(|(text, _)| text),
            Some(said)
        );
    }

    /// An error that was said goes when the page is left.
    #[test]
    fn leaving_forgets_what_was_said() {
        let mut rig = rig("leave-said", vec![head("eDP-1", 0)], false);
        rig.fake.borrow_mut().answers.push_back(Outcome::Failed);
        rig.harness.choose(&mut rig.page, "Refresh rate", 1);
        let refused = "Not applied: the display refused it".to_owned();
        assert!(rig.harness.labels().contains(&refused));
        rig.page.leave();
        rig.harness.draw(&mut rig.page);
        assert!(!rig.harness.labels().contains(&refused));

        rig.harness.choose(&mut rig.page, "Resolution", 1);
        rig.fake.borrow_mut().answers.push_back(Outcome::Failed);
        rig.click("Revert");
        let reverted =
            "The previous settings could not be restored: each display is at its preferred mode"
                .to_owned();
        assert!(rig.harness.labels().contains(&reverted));
        rig.page.leave();
        rig.harness.draw(&mut rig.page);
        assert!(!rig.harness.labels().contains(&reverted));
    }

    /// An error not yet spoken is kept: here the countdown's revert fails with no turn of the
    /// page in between.
    #[test]
    fn leaving_keeps_an_error_not_yet_spoken() {
        let mut rig = rig("leave-unsaid", vec![head("eDP-1", 0)], false);
        assert!(rig.page.keeps_refusal());
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        rig.fake.borrow_mut().answers.push_back(Outcome::Failed);
        rig.page.keeper.borrow_mut().tick(Some(Answer::Revert));
        rig.page.leave();
        rig.harness.draw(&mut rig.page);
        let said =
            "The previous settings could not be restored: each display is at its preferred mode";
        assert!(rig.harness.labels().contains(&said.to_owned()));
        assert_eq!(
            rig.harness.ui.announcement().map(|(text, _)| text),
            Some(said)
        );
    }

    #[test]
    fn a_change_that_applies_drops_a_refusal_not_yet_spoken() {
        // One sent and not answered is a trial as well.
        for answer in [Outcome::Applied, Outcome::Unanswered] {
            let mut rig = rig("applied-unsaid", vec![head("eDP-1", 0)], false);
            rig.page.refuse("eDP-1", "Not applied".to_owned());
            rig.fake.borrow_mut().answers.push_back(answer);
            rig.harness.choose(&mut rig.page, "Refresh rate", 1);
            assert_eq!(rig.sent(), 1);
            assert_eq!(rig.announced(), None, "{answer:?}");
        }
    }

    /// Settings keeps no output file: the state, configuration and data homes stand for the
    /// whole of the user's directories, and only the revert state, in the runtime directory,
    /// is ever written, and removed at the answer.
    #[test]
    fn writes_no_output_file() {
        fn tree(dir: &Path) -> Vec<PathBuf> {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    found.extend(tree(&path));
                }
                found.push(path);
            }
            found.sort();
            found
        }
        let mut rig = rig(
            "no-file",
            vec![head("eDP-1", 0), head("HDMI-A-1", 1920)],
            false,
        );
        let root = rig
            .file
            .parent()
            .and_then(Path::parent)
            .expect("the test's root")
            .to_path_buf();
        for home in ["state", "config", "data", "athanor-settings"] {
            std::fs::create_dir_all(root.join(home)).expect("a home");
        }
        let before = tree(&root);
        rig.harness.choose(&mut rig.page, "Scale", 3);
        rig.click("Keep");
        rig.harness.choose(&mut rig.page, "Scale", 0);
        rig.click("Revert");
        rig.harness
            .toggle(&mut rig.page, "Variable refresh rate", true);
        assert_eq!(tree(&root), before);
    }

    #[test]
    fn identify_calls() {
        let mut rig = rig(
            "identify",
            vec![head("HDMI-A-1", 1920), head("eDP-1", 0)],
            true,
        );
        rig.click("Identify");
        rig.click("Hide numbers");
        rig.click("Identify");
        rig.page.leave();
        assert_eq!(*rig.calls.borrow(), [true, false, true, false]);
        // The arrangement's numbers are OD19's: connector names in order, from 1.
        assert_eq!(
            numbers(&rig.fake.borrow().heads),
            [("HDMI-A-1".to_owned(), 1), ("eDP-1".to_owned(), 2)]
        );
        let labels = rig.harness.labels();
        assert!(labels.contains(&"1. DEL HDMI-A-1".to_owned()), "{labels:?}");
        let absent = rig_absent_osd();
        assert!(!absent.has_button("Identify"));
    }

    fn rig_absent_osd() -> Rig {
        rig("identify-absent", vec![head("eDP-1", 0)], false)
    }

    /// M20f: the "mode" section starts at the first resolution.
    #[test]
    fn the_mode_section_starts_at_the_resolution() {
        let rig = rig("section", vec![head("eDP-1", 0)], true);
        let resolution = rig.harness.drop_down("Resolution");
        assert_eq!(rig.page.section("mode"), Some(resolution));
    }

    /// While a trial waits, a section opened from the search leaves the focus on Revert (SE12).
    #[test]
    fn the_mode_section_of_a_waiting_trial_is_revert() {
        let mut rig = rig("section-trial", vec![head("eDP-1", 0)], true);
        rig.harness.choose(&mut rig.page, "Resolution", 1);
        rig.redraw();
        let revert = button(&rig.harness.ui, "Revert");
        assert!(revert.is_some());
        assert_eq!(rig.page.section("mode"), revert);
    }

    /// A connection that failed is tried again by who follows the heads, not at once.
    #[test]
    fn a_failed_connection_is_tried_again() {
        let fake = Rc::new(RefCell::new(Fake {
            heads: vec![head("eDP-1", 0)],
            silent: true,
            ..Fake::default()
        }));
        let model = connecting(&fake);
        assert!(model.heads().is_empty(), "no compositor answers");
        let seen = model.generation();
        fake.borrow_mut().silent = false;
        assert_eq!(model.generation(), seen, "not before its time");
        model.again.set(Some(Instant::now()));
        assert_ne!(model.generation(), seen, "a page draws again");
        assert_eq!(model.heads().len(), 1);
    }
}
