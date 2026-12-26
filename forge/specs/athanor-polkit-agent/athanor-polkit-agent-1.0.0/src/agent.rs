//! The agent on Sal's main loop (doc_lock_and_prompts.md, LP11; the plan of LP18 step 5,
//! sections 3.1 to 3.5): the bus thread's reports, the queue, one dialog at a time and its
//! attempt with polkit's helper.
//!
//! **Start** (D42). `Application::start` runs after Sal's connection and first roundtrip, once
//! Sulphur has read the executable: the process turns non-dumpable there. Then an invisible
//! surface on the overlay layer asks whether the compositor lets this process show a password
//! window ([`Grant`]), and only once it does is the bus thread asked to register, so no cookie
//! reaches the agent before. `READY=1` follows polkitd's acceptance of the registration
//! (doc_session.md, readiness), so it says both; a failure of any step, or any fatal report of the
//! bus thread, ends the run non-zero, and the guard's restart registers the agent again (LP11,
//! SN6): its new connection is checked again by the compositor.
//!
//! **A request** is shown while it is the queue's current one: a dimmed overlay on every output,
//! then the dialog, opened with no output so that Sulphur places it on the active one (plan,
//! section 3.5). Sal does not tell which output a surface entered, so the dialog's own output
//! is dimmed behind it too. The dialog's first attempt starts with it, so that PAM's
//! information and a `SUCCESS` that asks nothing (a fingerprint) come at once. Enter in the
//! field, or Authenticate, answers the waiting prompt (`dialog::submit`), or the next prompt when
//! none waits yet; once an answer is written it does nothing until the helper asks again
//! ([`Turn`]). After a failed or broken attempt it starts a new one, whose prompt the typed text
//! then answers. A failed attempt keeps PAM's own error and information (pam_faillock's lockout
//! is information), and says the agent's generic error only when PAM sent none. Escape or Cancel dismisses the dialog:
//! polkitd is told `Cancelled`, or `Failed` once an attempt failed (plan, section 3.3), and the
//! attempt's connection closes; closed before an answer, polkit's patched helper counts it as no
//! failure (`Patch1`, T8), and an answer already written counts as PAM counts it. The helper's
//! `SUCCESS` completes the request; it grants nothing (plan, section 1, item 2).
//!
//! **While locked** nothing is current (T5): a shown dialog closes and its attempt ends, and the
//! request waits at the front until the session is unlocked.
//!
//! **A network request** (LP12) joins the same queue. Its prompt is a dialog of its own
//! (`dialog::network`) on the same dimmed overlays; Connect, or Enter in the field once the
//! network accepts what it holds, sends the password to the bus thread in a `Zeroizing` buffer
//! and clears the field; Escape or Cancel answers `UserCanceled`. A request the bus thread
//! withdraws leaves the queue wherever it is, and its prompt closes if it was shown.
//!
//! **The keyboard.** Either dialog shows a control active, with its ring and its caret, only while
//! the agent has the keyboard ([`show_focus`]): Super+Escape leaves an open one without it until a
//! click.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use athanor_sal::{Application, Event, IconTheme, Image, Shell, SurfaceId, Ui, WidgetId};
use athanor_unit::notify;
use calloop::ping::Ping;

use crate::bus::{Answer, Bus, Reply, Report};
use crate::dialog::{self, NetworkWidgets, Prompt, View, Widgets};
use crate::helper::{self, AnswerError, Attempt, Event as HelperEvent, Outcome};
use crate::i18n::tr;
use crate::identity::{self, Identity};
use crate::network::{self, Secrets, Security};
use crate::queue::{Cookie, Item, Key, Queue};
use crate::source::Watch;

/// The icon theme the action's icon is looked up in, `hicolor` after it.
const ICON_THEME: &str = "Adwaita";
/// Where the icon is looked up: the system's directories alone, which only root writes. The
/// user's (`~/.icons`, `$XDG_DATA_HOME/icons`) and `$XDG_DATA_DIRS` are not read, so a process
/// of the same uid cannot have a file of its choosing decoded in the process that holds the
/// password.
const ICON_ROOTS: [&str; 2] = ["/usr/share/icons", "/usr/share/pixmaps"];
/// The scale the icon is read at, so that it stays sharp on an output scaled up to 2.
const ICON_SCALE: u16 = 2;
/// The fallback icon shipped with the crate (plan, section 3.5): `data/authentication.svg`
/// rasterised at 96 px.
const FALLBACK: &[u8] = include_bytes!("../data/authentication.png");
/// The network prompt's icon, from the theme alone (LP12).
const NETWORK_ICON: &str = "network-wireless-encrypted";

/// When Enter's text goes to the helper (plan, section 3.4): to the prompt that waits, or to
/// the next one when Enter came before it; never to a prompt that comes after an answer was
/// written, which waits for Enter again.
#[derive(Debug, Default, PartialEq, Eq)]
struct Turn {
    /// Enter came before the prompt: the prompt takes the field's text.
    pending: bool,
    /// An answer was written and the helper has not asked again.
    answered: bool,
}

impl Turn {
    /// Enter or Authenticate on an attempt: answers the prompt that waits, or arms the next one.
    /// Nothing while the answer written last waits for the helper.
    fn enter(&mut self, ui: &mut Ui, widgets: &Widgets, attempt: &mut Attempt) {
        if !self.answered {
            self.pending = true;
            self.answer(ui, widgets, attempt);
        }
    }

    /// The helper asked for a secret: the field's text answers it if Enter came before.
    fn secret_prompt(&mut self, ui: &mut Ui, widgets: &Widgets, attempt: &mut Attempt) {
        self.answered = false;
        self.answer(ui, widgets, attempt);
    }

    /// The helper asked for a visible answer: what was typed went into the secret field, never
    /// into a visible answer, so it waits for Enter.
    fn visible_prompt(&mut self) {
        *self = Turn::default();
    }

    fn answer(&mut self, ui: &mut Ui, widgets: &Widgets, attempt: &mut Attempt) {
        if !self.pending {
            return;
        }
        let result = dialog::submit(ui, widgets, attempt);
        if result != Err(AnswerError::NotAsked) {
            self.pending = false;
        }
        self.answered = result.is_ok();
    }
}

/// Whether the compositor grants this process the overlay layer, which it settles once for each
/// connection (doc_own_stack.md, OS4) and tells only by closing a surface it refuses. `S` is the
/// surface's id.
#[derive(Debug, PartialEq, Eq)]
enum Grant<S> {
    /// No surface was opened yet.
    Untried,
    /// The surface that asks is open.
    Asked(S),
    /// The compositor accepted it: the agent may register.
    Held,
}

impl<S: Copy + PartialEq> Grant<S> {
    /// Whether to open the surface that asks: not yet done, and with an output to open it on.
    fn untried(&self, outputs: usize) -> bool {
        *self == Grant::Untried && outputs > 0
    }

    /// `surface` was drawn, which follows the compositor's configure: `true` when it is the one
    /// that asks, and the grant is held from now on.
    fn accepted(&mut self, surface: S) -> bool {
        let accepted = *self == Grant::Asked(surface);
        if accepted {
            *self = Grant::Held;
        }
        accepted
    }

    /// Whether the compositor's close of `surface` refuses the grant.
    fn refused_by(&self, surface: S) -> bool {
        *self == Grant::Asked(surface)
    }
}

/// The dialog of the current request.
struct Shown {
    dialog: Option<SurfaceId>,
    dims: Vec<SurfaceId>,
    widgets: Widgets,
    identities: Vec<Identity>,
    selected: usize,
    attempt: Option<Attempt>,
    turn: Turn,
    /// An attempt of this request failed: a dismissal answers `Failed`.
    failed: bool,
}

/// The prompt of the current network request.
struct Asked {
    dialog: Option<SurfaceId>,
    dims: Vec<SurfaceId>,
    widgets: NetworkWidgets,
    security: Security,
}

/// The agent's state on the main loop.
pub struct Agent {
    reports: Receiver<Report>,
    bus: Bus,
    /// Wakes the loop, for the first turn to follow `start` at once.
    ping: Ping,
    watch: Watch,
    /// What ends the run at the next turn: what `start` could not do, or a fatal report.
    failure: Option<String>,
    grant: Grant<SurfaceId>,
    queue: Queue,
    /// The answer polkitd waits for, by request.
    replies: Vec<(Cookie, Reply)>,
    /// The answer NetworkManager waits for, by request.
    network_replies: Vec<(u64, network::Reply)>,
    shown: Option<Shown>,
    asked: Option<Asked>,
    /// The surface the keyboard entered last and has not left: the dialog, or its menu.
    keyboard: Option<SurfaceId>,
    /// The control the open dialog shows active once the agent has the keyboard (`show_focus`).
    resting: Option<WidgetId>,
    registered: bool,
    /// The session's user, preselected among the identities.
    uid: u32,
    /// polkit's helper socket, `helper::SOCKET` outside the tests.
    socket: PathBuf,
    icons: IconTheme,
}

impl Agent {
    /// The agent of the bus thread `bus`, whose reports come on `reports` with `ping`; `watch`
    /// is the event source's handle on the helper's socket.
    #[must_use]
    pub fn new(reports: Receiver<Report>, bus: Bus, ping: Ping, watch: Watch) -> Agent {
        Agent {
            reports,
            bus,
            ping,
            watch,
            failure: None,
            grant: Grant::Untried,
            // Locked until logind's hint is read (plan, section 3.3).
            queue: Queue::new(true),
            replies: Vec::new(),
            network_replies: Vec::new(),
            shown: None,
            asked: None,
            keyboard: None,
            resting: None,
            registered: false,
            uid: nix::unistd::getuid().as_raw(),
            socket: PathBuf::from(helper::SOCKET),
            icons: IconTheme::new(ICON_ROOTS.iter().map(PathBuf::from).collect(), ICON_THEME),
        }
    }

    /// What `start` could not do, if anything: for the test of the start order.
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Opens the surface that asks the compositor for the overlay layer, once an output is known.
    fn ask_grant(&mut self, shell: &mut Shell) {
        if !self.grant.untried(shell.outputs().count()) {
            return;
        }
        match shell.open_layer(dialog::probe(), dialog::probe_options(), None) {
            Ok(probe) => self.grant = Grant::Asked(probe),
            Err(error) => shell
                .fail(format!("cannot ask the compositor for the overlay layer: {error}").into()),
        }
    }

    fn report(&mut self, shell: &mut Shell, report: Report) {
        match report {
            Report::Locked(locked) => {
                self.queue.set_locked(locked);
                if locked {
                    self.close(shell);
                }
            }
            Report::Registered => {
                if !self.registered {
                    self.registered = true;
                    if let Err(error) = notify::notify_ready() {
                        eprintln!("<4>athanor-polkit-agent: cannot send READY=1: {error}");
                    }
                }
            }
            Report::Begin(begin) => {
                let cookie = Cookie::new(begin.request.cookie.as_str().to_owned());
                match self.queue.push(Item::Polkit(begin.request)) {
                    Ok(()) => self.replies.push((cookie, begin.reply)),
                    Err(refused) => {
                        eprintln!("<4>athanor-polkit-agent: a request refused: {refused:?}");
                        begin.reply.send(Answer::Failed);
                    }
                }
            }
            Report::Cancel(cookie) => {
                let current = self.is_current(Key::Cookie(cookie.as_str()));
                // A cookie the queue no longer holds names a request that has already ended.
                if self.queue.remove(Key::Cookie(cookie.as_str())).is_some() {
                    if current {
                        self.close(shell);
                    }
                    self.answer(&cookie, Answer::Cancelled);
                }
            }
            Report::Network(asked) => {
                let id = asked.request.id;
                match self.queue.push(Item::Network(asked.request)) {
                    Ok(()) => self.network_replies.push((id, asked.reply)),
                    // The reply dropped answers `NoSecrets`.
                    Err(refused) => {
                        eprintln!(
                            "<4>athanor-polkit-agent: a network request refused: {refused:?}"
                        );
                    }
                }
            }
            Report::NetworkWithdrawn(id) => {
                let current = self.is_current(Key::Network(id));
                // An id the queue no longer holds names a request already answered.
                if self.queue.remove(Key::Network(id)).is_some() {
                    if current {
                        self.close(shell);
                    }
                    self.network_replies.retain(|(held, _)| *held != id);
                }
            }
            Report::Fatal(fatal) => {
                self.failure = Some(format!("the bus thread ended: {fatal:?}"));
            }
        }
    }

    /// Sends `answer` to the request of `cookie`.
    fn answer(&mut self, cookie: &Cookie, answer: Answer) {
        if let Some(at) = self
            .replies
            .iter()
            .position(|(held, _)| held.as_str() == cookie.as_str())
        {
            let (_, reply) = self.replies.swap_remove(at);
            if !reply.send(answer) {
                eprintln!(
                    "<4>athanor-polkit-agent: polkitd no longer waits for a request's answer"
                );
            }
        }
    }

    /// Whether the request of `key` is the current one.
    fn is_current(&self, key: Key<'_>) -> bool {
        self.queue.current().is_some_and(|item| item.key() == key)
    }

    /// Ends the current request with `answer`, and closes its dialog.
    fn finish(&mut self, shell: &mut Shell, answer: Answer) {
        self.close(shell);
        let Some(cookie) = self
            .queue
            .current()
            .and_then(Item::polkit)
            .map(|request| Cookie::new(request.cookie.as_str().to_owned()))
        else {
            return;
        };
        self.queue.remove(Key::Cookie(cookie.as_str()));
        self.answer(&cookie, answer);
    }

    /// Ends the current network request with `answer`, `None` for `NoSecrets`, and closes its
    /// prompt.
    fn finish_network(&mut self, shell: &mut Shell, answer: Option<network::Answer>) {
        self.close(shell);
        let Some(id) = self.queue.current().and_then(Item::network).map(|n| n.id) else {
            return;
        };
        self.queue.remove(Key::Network(id));
        if let Some(at) = self
            .network_replies
            .iter()
            .position(|(held, _)| *held == id)
        {
            let (_, reply) = self.network_replies.swap_remove(at);
            if let Some(answer) = answer {
                if !reply.send(answer) {
                    eprintln!(
                        "<4>athanor-polkit-agent: NetworkManager no longer waits for a request's answer"
                    );
                }
            }
        }
    }

    /// Closes the dialog or the network prompt, their overlays, and the dialog's attempt.
    fn close(&mut self, shell: &mut Shell) {
        // No `leave` comes for a closed surface: the next dialog waits for its own `enter`.
        self.keyboard = None;
        self.resting = None;
        if let Some(asked) = self.asked.take() {
            if let Some(dialog) = asked.dialog {
                shell.close(dialog);
            }
            for dim in asked.dims {
                shell.close(dim);
            }
        }
        if let Some(shown) = self.shown.take() {
            if shown.attempt.is_some() {
                self.watch.release();
            }
            if let Some(dialog) = shown.dialog {
                shell.close(dialog);
            }
            for dim in shown.dims {
                shell.close(dim);
            }
        }
    }

    /// Shows the current request, if one is current and none is shown.
    fn show(&mut self, shell: &mut Shell) {
        while self.shown.is_none() && self.asked.is_none() {
            let request = match self.queue.current() {
                None => return,
                Some(Item::Network(request)) => {
                    let request = request.clone();
                    self.ask(shell, &request);
                    continue;
                }
                Some(Item::Polkit(request)) => request,
            };
            let Some(choice) = identity::choose(&request.identities, self.uid, identity::nss_name)
            else {
                eprintln!(
                    "<4>athanor-polkit-agent: no identity offered for {} has a name; the request fails",
                    request.action_id
                );
                self.finish(shell, Answer::Failed);
                continue;
            };
            let names: Vec<&str> = choice.identities.iter().map(|i| i.name.as_str()).collect();
            let view = View::new(
                &request.message,
                &request.action_id,
                request.details.get("command_line").map(String::as_str),
                request.details.get("program").map(String::as_str),
                &names,
                choice.selected,
            );
            let icon = self.icon(&request.icon_name);
            let (mut ui, widgets) = dialog::dialog(&view, icon);
            widgets.layout(
                &mut ui,
                shell
                    .keyboard_layout()
                    .as_ref()
                    .map(|(_, name)| name.as_str()),
            );
            let dims = dims(shell);
            let dialog = match shell.open_layer(ui, dialog::dialog_options(), None) {
                Ok(dialog) => dialog,
                Err(error) => {
                    eprintln!("<3>athanor-polkit-agent: cannot open the dialog: {error}");
                    for dim in dims {
                        shell.close(dim);
                    }
                    self.finish(shell, Answer::Failed);
                    continue;
                }
            };
            self.shown = Some(Shown {
                dialog: Some(dialog),
                dims,
                widgets,
                identities: choice.identities,
                selected: choice.selected,
                attempt: None,
                turn: Turn::default(),
                failed: false,
            });
            self.start_attempt(shell);
        }
    }

    /// Shows the prompt of network request `request`, or answers it `NoSecrets` when it cannot
    /// be shown.
    fn ask(&mut self, shell: &mut Shell, request: &Secrets) {
        // Never the authentication icon: the prompt looks unlike the authentication dialog.
        let (mut ui, widgets) = dialog::network(request, self.themed(NETWORK_ICON));
        widgets.layout(
            &mut ui,
            shell
                .keyboard_layout()
                .as_ref()
                .map(|(_, name)| name.as_str()),
        );
        let dims = dims(shell);
        match shell.open_layer(ui, dialog::dialog_options(), None) {
            Ok(dialog) => {
                self.asked = Some(Asked {
                    dialog: Some(dialog),
                    dims,
                    widgets,
                    security: request.security,
                });
            }
            Err(error) => {
                eprintln!("<3>athanor-polkit-agent: cannot open the network prompt: {error}");
                for dim in dims {
                    shell.close(dim);
                }
                self.finish_network(shell, None);
            }
        }
    }

    /// A press of Connect, or Enter in the field: the password, when the network accepts it.
    fn connect(&mut self, shell: &mut Shell) {
        let Some(asked) = &self.asked else {
            return;
        };
        let Some(ui) = asked.dialog.and_then(|dialog| shell.ui_mut(dialog)) else {
            return;
        };
        if let Some(password) = asked.widgets.take(ui, asked.security) {
            self.finish_network(shell, Some(network::Answer::Password(password)));
        }
    }

    /// An event on the network prompt.
    fn network_event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        let Some(asked) = &self.asked else {
            return;
        };
        let (widgets, security) = (asked.widgets, asked.security);
        match event {
            Event::Escape => self.finish_network(shell, Some(network::Answer::Cancelled)),
            Event::Clicked(id) if id == widgets.cancel => {
                self.finish_network(shell, Some(network::Answer::Cancelled));
            }
            Event::Clicked(id) if id == widgets.connect => self.connect(shell),
            Event::Activated(id) if id == widgets.secret => self.connect(shell),
            Event::Edited(id) if id == widgets.secret => {
                if let Some(ui) = shell.ui_mut(surface) {
                    widgets.edited(ui, security);
                }
            }
            _ => {}
        }
    }

    /// The icon `name` from the theme, by name only.
    fn themed(&self, name: &str) -> Option<Image> {
        let px = dialog::ICON_SIZE.saturating_mul(ICON_SCALE);
        self.icons
            .lookup(name, dialog::ICON_SIZE, ICON_SCALE)
            .and_then(|path| Image::from_file(&path, px).ok())
    }

    /// The action's icon from the theme, by name only, or the one shipped with the crate.
    fn icon(&self, name: &str) -> Option<Image> {
        self.themed(name)
            .or_else(|| match Image::from_png(FALLBACK) {
                Ok(image) => Some(image),
                Err(error) => {
                    eprintln!("<4>athanor-polkit-agent: the shipped icon cannot be read: {error}");
                    None
                }
            })
    }

    /// Connects a new attempt for the chosen identity, in place of any before it.
    fn start_attempt(&mut self, shell: &mut Shell) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        if shown.attempt.take().is_some() {
            self.watch.release();
        }
        // What PAM said in an attempt before, a fingerprint state or a lockout, is not this one's.
        if let Some(ui) = shown.dialog.and_then(|dialog| shell.ui_mut(dialog)) {
            shown.widgets.info(ui, "");
            shown.widgets.error(ui, "");
        }
        let (Some(identity), Some(request)) = (
            shown.identities.get(shown.selected),
            self.queue.current().and_then(Item::polkit),
        ) else {
            return;
        };
        let attempt = Attempt::connect(&self.socket, &identity.name, &request.cookie)
            .and_then(|attempt| self.watch.socket(&attempt).map(|()| attempt));
        match attempt {
            Ok(attempt) => shown.attempt = Some(attempt),
            Err(error) => {
                eprintln!("<3>athanor-polkit-agent: cannot reach polkit's helper: {error}");
                shown.turn = Turn::default();
                if let Some(ui) = shown.dialog.and_then(|dialog| shell.ui_mut(dialog)) {
                    shown.widgets.error(
                        ui,
                        &tr("The authentication service cannot be reached. Try again."),
                    );
                }
            }
        }
    }

    /// Enter in the field, or Authenticate: answers the waiting prompt, or starts an attempt
    /// whose prompt will take the field's text.
    fn authenticate(&mut self, shell: &mut Shell) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        let ui = shown.dialog.and_then(|dialog| shell.ui_mut(dialog));
        match (&mut shown.attempt, ui) {
            (Some(attempt), Some(ui)) => shown.turn.enter(ui, &shown.widgets, attempt),
            (Some(_), None) => {}
            (None, _) => {
                // The new attempt's first prompt takes the field's text.
                shown.turn = Turn {
                    pending: true,
                    answered: false,
                };
                self.start_attempt(shell);
            }
        }
    }

    /// Reads what the helper sent since the last turn.
    fn step(&mut self, shell: &mut Shell) {
        loop {
            let Some(shown) = &mut self.shown else {
                return;
            };
            let Some(event) = shown.attempt.as_mut().and_then(Attempt::step) else {
                return;
            };
            let ui = shown.dialog.and_then(|dialog| shell.ui_mut(dialog));
            match (event, ui) {
                (HelperEvent::SecretPrompt(text), Some(ui)) => {
                    shown.widgets.prompt(ui, Prompt::Secret, &text);
                    if let Some(attempt) = &mut shown.attempt {
                        shown.turn.secret_prompt(ui, &shown.widgets, attempt);
                    }
                }
                (HelperEvent::VisiblePrompt(text), Some(ui)) => {
                    shown.turn.visible_prompt();
                    shown.widgets.prompt(ui, Prompt::Visible, &text);
                }
                (HelperEvent::Error(text), Some(ui)) => shown.widgets.error(ui, &text),
                (HelperEvent::Info(text), Some(ui)) => shown.widgets.info(ui, &text),
                (HelperEvent::Ended(Outcome::Completed), _) => {
                    return self.finish(shell, Answer::Completed);
                }
                (HelperEvent::Ended(outcome), ui) => {
                    shown.attempt = None;
                    shown.turn = Turn::default();
                    self.watch.release();
                    shown.failed |= outcome == Outcome::Failed;
                    if let Some(ui) = ui {
                        failed(ui, &shown.widgets, outcome);
                    }
                    return;
                }
                // The dialog is gone: `closed` ends the request.
                (_, None) => return,
            }
        }
    }

    /// The identity chosen in the drop-down: a new attempt for it.
    fn identity_changed(&mut self, shell: &mut Shell) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        let Some(ui) = shown.dialog.and_then(|dialog| shell.ui_mut(dialog)) else {
            return;
        };
        let selected = shown.widgets.selected(ui);
        if selected == shown.selected {
            return;
        }
        shown.selected = selected;
        shown.turn = Turn::default();
        let (field, _) = shown.widgets.field(ui);
        ui.set_field_text(field, "");
        shown.widgets.info(ui, "");
        shown.widgets.error(ui, "");
        self.start_attempt(shell);
    }

    /// The open dialog shows a control active while the agent has the keyboard, and none without
    /// it.
    fn follow_keyboard(&mut self, shell: &mut Shell) {
        let shown = self.shown.as_ref().and_then(|shown| shown.dialog);
        let asked = self.asked.as_ref().and_then(|asked| asked.dialog);
        let Some(dialog) = shown.or(asked) else {
            return;
        };
        // The dialog's menu closed with the keyboard: it is the dialog's again at once, as Sal has
        // it, before the compositor's `enter`. Shown without a control until then, the dialog
        // would hide the text its menu's Show Text has just shown.
        if self.keyboard.is_some_and(|on| shell.ui(on).is_none()) {
            self.keyboard = Some(dialog);
        }
        let keyboard = self.keyboard.is_some();
        // `ui_mut` has the dialog drawn again: only when what it shows changes.
        let changes = if keyboard {
            self.resting.is_some()
        } else {
            shell.ui(dialog).is_some_and(|ui| ui.focus().is_some())
        };
        if !changes {
            return;
        }
        if let Some(ui) = shell.ui_mut(dialog) {
            show_focus(ui, &mut self.resting, keyboard);
        }
    }

    /// Escape or Cancel.
    fn dismiss(&mut self, shell: &mut Shell) {
        let answer = match &self.shown {
            Some(shown) if shown.failed => Answer::Failed,
            _ => Answer::Cancelled,
        };
        self.finish(shell, answer);
    }
}

/// The end of a failed or broken attempt on the dialog: PAM's own words stay, the error the
/// dialog still shows, and its information, through which pam_faillock says a lockout
/// (`faillock_message`, `pam_info`; ADR-0090). The generic text is said only when no error is
/// shown: none came, one was emptied as a line, or an accepted answer cleared it (`submit`).
fn failed(ui: &mut Ui, widgets: &Widgets, outcome: Outcome) {
    if widgets.shows_error(ui) {
        return;
    }
    let said = if outcome == Outcome::Failed {
        tr("Sorry, that did not work. Try again.")
    } else {
        tr("The authentication did not finish. Try again.")
    };
    widgets.error(ui, &said);
}

/// Without the `keyboard` a dialog shows no control active, and `resting` keeps the one that was,
/// a field PAM asked for meanwhile included; with it that control is active again.
fn show_focus(ui: &mut Ui, resting: &mut Option<WidgetId>, keyboard: bool) {
    if !keyboard {
        *resting = ui.focus().or(*resting);
        ui.set_focus(None);
    } else if let Some(control) = resting.take() {
        // Cleared first: Sal focuses a surface's first control as the keyboard enters it, with
        // no ring until a key, and setting the focus it already has would leave it so.
        ui.set_focus(None);
        ui.set_focus(Some(control));
    }
}

/// A dimmed overlay on each named output: a solid layer, one pixel scaled to the output, so that
/// its memory does not grow with the output's size (a full buffer per 4K output reached the
/// unit's `MemoryMax`), and with no widgets for an assistive technology to find.
fn dims(shell: &mut Shell) -> Vec<SurfaceId> {
    let names: Vec<String> = shell.outputs().filter_map(|o| o.name.clone()).collect();
    let mut dims = Vec::new();
    for name in names {
        match shell.open_solid_layer(dialog::DIM, dialog::dim_options(), Some(&name)) {
            Ok(dim) => dims.push(dim),
            Err(error) => {
                eprintln!("<4>athanor-polkit-agent: cannot dim {name}: {error}");
            }
        }
    }
    dims
}

impl Application for Agent {
    /// Sal calls it once, after the connection to the compositor and its first roundtrip and
    /// before any surface opens. Sulphur has read the agent's executable by then, so the process
    /// turns non-dumpable here, before the registration that `drawn` asks for (D42). A failure is
    /// fatal at the first turn, which the ping brings at once: the agent never runs dumpable.
    fn start(&mut self) -> Vec<(athanor_sal::Ui, athanor_sal::driver::Role)> {
        if let Err(error) = nix::sys::prctl::set_dumpable(false) {
            self.failure = Some(format!("cannot make the process non-dumpable: {error}"));
        }
        self.ping.ping();
        Vec::new()
    }

    fn event(&mut self, shell: &mut Shell, surface: SurfaceId, event: Event) {
        if self
            .asked
            .as_ref()
            .is_some_and(|asked| asked.dialog == Some(surface))
        {
            return self.network_event(shell, surface, event);
        }
        let Some(shown) = &self.shown else {
            return;
        };
        if shown.dialog != Some(surface) {
            return;
        }
        let widgets = shown.widgets;
        match event {
            Event::Escape => self.dismiss(shell),
            Event::Clicked(id) if id == widgets.cancel => self.dismiss(shell),
            Event::Clicked(id) if id == widgets.authenticate => self.authenticate(shell),
            Event::Activated(id) if id == widgets.secret || id == widgets.visible => {
                self.authenticate(shell);
            }
            Event::Changed(id) if Some(id) == widgets.identity => self.identity_changed(shell),
            Event::Toggled(id) if id == widgets.details => {
                if let Some(ui) = shell.ui_mut(surface) {
                    widgets.details(ui);
                }
            }
            _ => {}
        }
    }

    fn turn(&mut self, shell: &mut Shell) {
        if let Some(failure) = self.failure.take() {
            return shell.fail(failure.into());
        }
        while let Ok(report) = self.reports.try_recv() {
            self.report(shell, report);
        }
        if let Some(failure) = self.failure.take() {
            return shell.fail(failure.into());
        }
        self.ask_grant(shell);
        self.step(shell);
        self.show(shell);
        self.follow_keyboard(shell);
    }

    /// The compositor accepted the surface that asked for the overlay layer: it closes, and the
    /// agent registers.
    fn drawn(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if self.grant.accepted(surface) {
            shell.close(surface);
            if !self.bus.register() {
                shell.fail("the bus thread has ended before the registration".into());
            }
        }
    }

    /// The control is active again as the keyboard enters, before Sal draws it. That it left is
    /// shown at the turn's end: it may have gone to the dialog's own menu.
    fn keyboard(&mut self, shell: &mut Shell, surface: SurfaceId, focused: bool) {
        if focused {
            self.keyboard = Some(surface);
            self.follow_keyboard(shell);
        } else if self.keyboard == Some(surface) {
            self.keyboard = None;
        }
    }

    /// The surface that asks for the overlay layer closed: the compositor does not grant it, as
    /// Sulphur does not to a client its allow-list does not name, or its output left before the
    /// answer. The two look the same here, and either ends the run before the agent registers. The
    /// dialog closed later: its output left, since a grant holds for as long as the connection, and
    /// the request fails, a network one with `NoSecrets`.
    fn closed(&mut self, shell: &mut Shell, surface: SurfaceId) {
        if self.grant.refused_by(surface) {
            return shell.fail(
                "the surface that asks for the overlay layer was closed, refused by the compositor or gone with its output: exiting (LP11)"
                    .into(),
            );
        }
        if let Some(asked) = &mut self.asked {
            asked.dims.retain(|&dim| dim != surface);
            if asked.dialog == Some(surface) {
                asked.dialog = None;
                eprintln!("<3>athanor-polkit-agent: the compositor closed the network prompt");
                self.finish_network(shell, None);
            }
            return;
        }
        let Some(shown) = &mut self.shown else {
            return;
        };
        shown.dims.retain(|&dim| dim != surface);
        if shown.dialog == Some(surface) {
            shown.dialog = None;
            eprintln!("<3>athanor-polkit-agent: the compositor closed the dialog");
            self.finish(shell, Answer::Failed);
        }
    }

    fn layout_changed(&mut self, shell: &mut Shell) {
        let layout = shell.keyboard_layout();
        let name = layout.as_ref().map(|(_, name)| name.as_str());
        if let Some(shown) = &self.shown {
            if let Some(ui) = shown.dialog.and_then(|dialog| shell.ui_mut(dialog)) {
                shown.widgets.layout(ui, name);
            }
        }
        if let Some(asked) = &self.asked {
            if let Some(ui) = asked.dialog.and_then(|dialog| shell.ui_mut(dialog)) {
                asked.widgets.layout(ui, name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use super::*;

    #[test]
    fn the_agent_registers_only_once_the_overlay_layer_is_granted() {
        let mut grant = Grant::Untried;
        assert!(!grant.untried(0), "no output, nothing to ask on");
        assert!(grant.untried(1));
        assert!(!grant.accepted(1) && !grant.refused_by(1), "nothing asked");

        grant = Grant::Asked(1);
        assert!(!grant.untried(1), "asked once");
        assert!(grant.refused_by(1), "a close while it asks refuses");
        assert!(
            !grant.refused_by(2) && !grant.accepted(2),
            "another surface"
        );
        assert_eq!(grant, Grant::Asked(1));

        assert!(grant.accepted(1));
        assert_eq!(grant, Grant::Held);
        assert!(!grant.accepted(1), "it registers once");
        assert!(!grant.refused_by(1), "a close once held refuses nothing");
        assert!(!grant.untried(1));
    }

    /// What the helper received since the last read, waiting at most 200 ms for it.
    fn received(helper: &mut UnixStream) -> Vec<u8> {
        helper
            .set_read_timeout(Some(Duration::from_millis(200)))
            .expect("timeout");
        let mut got = vec![0; 4096];
        match helper.read(&mut got) {
            Ok(n) => got.truncate(n),
            Err(_) => got.clear(),
        }
        got
    }

    /// The helper's prompt `line` reaching the agent, as `step` handles a secret prompt.
    fn prompt(
        turn: &mut Turn,
        ui: &mut Ui,
        w: &Widgets,
        a: &mut Attempt,
        helper: &mut UnixStream,
        line: &[u8],
    ) {
        helper.write_all(line).expect("prompt");
        assert!(matches!(a.step(), Some(HelperEvent::SecretPrompt(_))));
        turn.secret_prompt(ui, w, a);
    }

    /// Opens without the keyboard, gets it, loses it as at Super+Escape and has it back: only
    /// with it is `field` active, and what was typed in it stays.
    fn follows_the_keyboard(ui: &mut Ui, field: WidgetId) {
        let mut resting = None;
        show_focus(ui, &mut resting, false);
        assert_eq!(ui.focus(), None, "opened, without the keyboard");
        show_focus(ui, &mut resting, true);
        assert_eq!(ui.focus(), Some(field), "the keyboard entered");
        ui.set_field_text(field, "half");
        for _ in 0..2 {
            show_focus(ui, &mut resting, false);
            assert_eq!(ui.focus(), None, "the keyboard left");
        }
        assert_eq!(ui.password_text(field), Some("half"), "the text stays");
        show_focus(ui, &mut resting, true);
        assert_eq!(ui.focus(), Some(field), "the keyboard is back");
        assert_eq!(resting, None);
    }

    #[test]
    fn the_system_password_dialog_shows_its_field_active_only_with_the_keyboard() {
        let view = View::new("m", "a", None, None, &["ada"], 0);
        let (mut ui, w) = dialog::dialog(&view, None);
        follows_the_keyboard(&mut ui, w.secret);

        // PAM asks for a visible answer while the keyboard is away: its field waits for it.
        let mut resting = None;
        show_focus(&mut ui, &mut resting, false);
        w.prompt(&mut ui, Prompt::Visible, "Code:");
        show_focus(&mut ui, &mut resting, false);
        assert_eq!(ui.focus(), None, "asked without the keyboard");
        show_focus(&mut ui, &mut resting, true);
        assert_eq!(ui.focus(), Some(w.visible), "the field PAM asked for");
    }

    #[test]
    fn the_wifi_password_dialog_shows_its_field_active_only_with_the_keyboard() {
        let request = Secrets {
            id: 1,
            network: "Home".to_owned(),
            security: Security::Wpa,
            retry: false,
        };
        let (mut ui, w) = dialog::network(&request, None);
        follows_the_keyboard(&mut ui, w.secret);
    }

    #[test]
    fn a_second_enter_does_not_answer_the_next_prompt_with_the_field() {
        let view = View::new("m", "a", None, None, &["ada"], 0);
        let (mut ui, w) = dialog::dialog(&view, None);
        let (client, mut helper) = UnixStream::pair().expect("socket pair");
        let mut attempt =
            Attempt::over(client, "ada", &Cookie::new("c00k1e".to_owned())).expect("attempt");
        assert_eq!(received(&mut helper), b"ada\nc00k1e\n");
        // `authenticate` before the attempt's first prompt.
        let mut turn = Turn {
            pending: true,
            answered: false,
        };

        ui.set_field_text(w.secret, "first");
        prompt(
            &mut turn,
            &mut ui,
            &w,
            &mut attempt,
            &mut helper,
            b"PAM_PROMPT_ECHO_OFF Password: \n",
        );
        assert_eq!(received(&mut helper), b"first\n");

        // Enter twice while the helper has not asked again, then its second prompt: nothing is
        // written until Enter comes after it.
        ui.set_field_text(w.secret, "half");
        turn.enter(&mut ui, &w, &mut attempt);
        turn.enter(&mut ui, &w, &mut attempt);
        prompt(
            &mut turn,
            &mut ui,
            &w,
            &mut attempt,
            &mut helper,
            b"PAM_PROMPT_ECHO_OFF Code: \n",
        );
        assert_eq!(
            received(&mut helper),
            b"",
            "the second prompt was answered unasked"
        );
        assert_eq!(ui.password_text(w.secret), Some("half"), "the text stays");

        ui.set_field_text(w.secret, "123456");
        turn.enter(&mut ui, &w, &mut attempt);
        assert_eq!(received(&mut helper), b"123456\n");
    }

    #[test]
    fn a_failure_after_an_answered_prompt_says_the_generic_text() {
        let view = View::new("m", "a", None, None, &["ada"], 0);
        let (mut ui, w) = dialog::dialog(&view, None);
        let generic = "Sorry, that did not work. Try again.";
        let error = |ui: &Ui| match &ui.widget(w.error_text).kind {
            athanor_sal::Kind::Label(text) if ui.is_visible(w.error) => Some(text.clone()),
            _ => None,
        };
        let (client, mut helper) = UnixStream::pair().expect("socket pair");
        let mut attempt =
            Attempt::over(client, "ada", &Cookie::new("c00k1e".to_owned())).expect("attempt");
        received(&mut helper);
        helper
            .write_all(b"PAM_ERROR_MSG Verification timed out\nPAM_PROMPT_ECHO_OFF Password: \n")
            .expect("helper");
        let Some(HelperEvent::Error(text)) = attempt.step() else {
            panic!("no error")
        };
        w.error(&mut ui, &text);
        assert!(matches!(attempt.step(), Some(HelperEvent::SecretPrompt(_))));
        ui.set_field_text(w.secret, "wrong");
        Turn {
            pending: true,
            answered: false,
        }
        .answer(&mut ui, &w, &mut attempt);
        assert_eq!(error(&ui), None, "the accepted answer cleared PAM's error");
        failed(&mut ui, &w, Outcome::Failed);
        assert_eq!(error(&ui), Some(generic.to_owned()));

        // PAM's error at the failure stays; one that is empty as a line does not count.
        w.error(&mut ui, "Authentication failure");
        failed(&mut ui, &w, Outcome::Failed);
        assert_eq!(error(&ui), Some("Authentication failure".to_owned()));
        w.error(&mut ui, "\u{7}");
        failed(&mut ui, &w, Outcome::Failed);
        assert_eq!(error(&ui), Some(generic.to_owned()));
    }

    #[test]
    fn a_refused_answer_lets_enter_again_and_a_visible_prompt_waits() {
        let view = View::new("m", "a", None, None, &["ada"], 0);
        let (mut ui, w) = dialog::dialog(&view, None);
        let (client, mut helper) = UnixStream::pair().expect("socket pair");
        let mut attempt =
            Attempt::over(client, "ada", &Cookie::new("c00k1e".to_owned())).expect("attempt");
        received(&mut helper);
        let mut turn = Turn::default();
        prompt(
            &mut turn,
            &mut ui,
            &w,
            &mut attempt,
            &mut helper,
            b"PAM_PROMPT_ECHO_OFF Password: \n",
        );
        assert_eq!(received(&mut helper), b"", "no Enter yet");

        ui.set_field_text(w.secret, &"a".repeat(511));
        turn.enter(&mut ui, &w, &mut attempt);
        assert_eq!(turn, Turn::default(), "a refused answer is not an answer");
        ui.set_field_text(w.secret, "right");
        turn.enter(&mut ui, &w, &mut attempt);
        assert_eq!(received(&mut helper), b"right\n");

        turn.visible_prompt();
        assert_eq!(
            turn,
            Turn::default(),
            "a visible prompt is never answered unasked"
        );
    }
}
