//! The session's Bluetooth agent behind `os.athanor.Agents1` (`doc_session_daemons.md` SD24):
//! the daemon's Bluetooth model is BlueZ's default agent and owns the adapter's `Pairable`, and
//! this module serves `PairDevice` and `AttachPrompt` and asks the attached pairing surface,
//! the bar while it is attached and `athanor-osd` otherwise, for the person's answers through
//! `os.athanor.PairingPrompt1` (`athanor_services::agents` names both interfaces).
//!
//! One request is open at a time. A request of Settings asks `Pair with <name>?` before
//! anything reaches BlueZ; a request of the bar is the person's yes. On yes the model pairs,
//! and the six digits BlueZ asks to confirm, or the code to type on the device, are asked of
//! the surface in turn. No, a dismissal, no answer within the time limit, the lock, the device
//! leaving or changing its name, or the surface leaving the bus pairs nothing. `Ask` and
//! `Withdraw` go out on the connection that owns the name, which the surfaces admit; the
//! admission of a caller asks on a connection of its own (#1035).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use athanor_services::agents::{
    Admit, AgentsError, Kind, Reason, BAR, NAME, OSD, PATH, PROMPT, PROMPT_PATH, SETTINGS,
};
use athanor_services::bluetooth::{self, BluetoothCommand, PairingReply, PairingRequest};
use athanor_services::mirror::Snapshot;
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use zbus::fdo::{self, DBusProxy};
use zbus::message::Header;
use zbus::{BoxDBusError, Connection, ObjectPath};

/// How long a `Withdraw` waits for the surface.
const WITHDRAW: Duration = Duration::from_secs(2);
/// The calls the handlers hand the state machine at most while it is behind.
const CALLS: usize = 16;
/// The first wait before the agent starts again, doubled after each stop up to
/// [`RESTART_MAX`], and back to this after an agent that ran [`RESTART_MAX`].
const RESTART: Duration = Duration::from_secs(1);
const RESTART_MAX: Duration = Duration::from_secs(60);

/// The Bluetooth model as the server drives it: its commands, the requests of its agent, and
/// BlueZ's objects, mirrored apart from the model's state, whose nearby list is bounded.
pub struct Model {
    /// The commands to the model, `RegisterAgent` and `Pair` among them.
    pub commands: mpsc::UnboundedSender<BluetoothCommand>,
    /// What the model's agent asks the person, and the end of each pairing.
    pub requests: mpsc::Receiver<PairingRequest>,
    /// BlueZ's objects, for the devices a request names.
    pub objects: watch::Receiver<Snapshot>,
}

/// Who called `PairDevice`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Caller {
    /// Its request is asked of the person first.
    Settings,
    /// A press in its popover is the person's yes.
    Bar,
}

/// Why a `PairDevice` is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    Locked,
    NotADevice,
    Busy,
    NoPrompt,
    Ended,
}

impl Refusal {
    fn into_error(self) -> BoxDBusError {
        match self {
            Refusal::Locked => Box::new(fdo::Error::AccessDenied("the session is locked".into())),
            Refusal::NotADevice => Box::new(fdo::Error::InvalidArgs(
                "not an unpaired device of the adapter".into(),
            )),
            Refusal::Busy => Box::new(AgentsError::Busy("a pairing or a request is open".into())),
            Refusal::NoPrompt => Box::new(AgentsError::NoPrompt(
                "no pairing surface is attached".into(),
            )),
            Refusal::Ended => {
                Box::new(fdo::Error::Failed("the Bluetooth agent has stopped".into()))
            }
        }
    }
}

/// What a handler hands the state machine.
enum Call {
    Pair {
        caller: Caller,
        device: String,
        reply: oneshot::Sender<Result<(), Refusal>>,
    },
    Attach {
        name: String,
        bar: bool,
    },
}

/// `os.athanor.Agents1`.
struct Agents<A> {
    admit: Arc<A>,
    calls: mpsc::Sender<Call>,
}

fn denied(why: &str) -> BoxDBusError {
    Box::new(fdo::Error::AccessDenied(why.into()))
}

#[zbus::interface(name = "os.athanor.Agents1")]
impl<A: Admit> Agents<A> {
    async fn pair_device(
        &self,
        device: ObjectPath<'_>,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), BoxDBusError> {
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| denied("no sender"))?;
        let caller = match self.admit.admit(&sender, &[SETTINGS, BAR]).await {
            Ok(service) if service.unit == BAR.unit => Caller::Bar,
            Ok(_) => Caller::Settings,
            Err(why) => {
                tracing::warn!(%sender, %why, "PairDevice from a process that is neither Settings nor the bar was refused");
                return Err(denied("only Settings and the bar may pair a device"));
            }
        };
        let (reply, answer) = oneshot::channel();
        let call = Call::Pair {
            caller,
            device: device.to_string(),
            reply,
        };
        if self.calls.send(call).await.is_err() {
            return Err(Refusal::Ended.into_error());
        }
        match answer.await {
            Ok(taken) => taken.map_err(Refusal::into_error),
            Err(_) => Err(Refusal::Ended.into_error()),
        }
    }

    async fn attach_prompt(&self, #[zbus(header)] header: Header<'_>) -> Result<(), BoxDBusError> {
        let sender = header
            .sender()
            .map(ToString::to_string)
            .ok_or_else(|| denied("no sender"))?;
        let bar = match self.admit.admit(&sender, &[BAR, OSD]).await {
            Ok(service) => service.unit == BAR.unit,
            Err(why) => {
                tracing::warn!(%sender, %why, "a pairing surface that is neither the bar nor athanor-osd was refused");
                return Err(denied("only the bar and athanor-osd draw pairing prompts"));
            }
        };
        let call = Call::Attach { name: sender, bar };
        if self.calls.send(call).await.is_err() {
            return Err(Refusal::Ended.into_error());
        }
        Ok(())
    }
}

/// A prompt asked of a surface and not answered yet.
struct Asked {
    id: u32,
    surface: String,
    kind: Kind,
    code: String,
    /// The agent's reply, for the six digits to confirm; `None` for the question to pair and
    /// a code to type.
    reply: Option<oneshot::Sender<PairingReply>>,
}

/// The one request of the session.
enum Open {
    Idle,
    /// Settings asked: the surface asks `Pair with <name>?`, and nothing reached BlueZ.
    Asking {
        asked: Asked,
        device: String,
        label: String,
    },
    /// The model pairs `device`, until it says it finished. Once `cancelled`, by the person or
    /// by an end of the request, a request of BlueZ's is declined and never asked.
    Pairing {
        device: String,
        label: String,
        asked: Option<Asked>,
        cancelled: bool,
    },
}

/// How a surface answered.
#[derive(Debug)]
enum Outcome {
    Yes,
    No,
    /// No answer within the time limit.
    Late,
    /// The call failed: the surface left, or refused it.
    Failed(String),
}

struct Answered {
    id: u32,
    surface: String,
    outcome: Outcome,
}

/// Runs the session's Bluetooth agent for as long as the daemon runs: `start` builds it on
/// `connection` and returns why it stopped. An agent that stops, or cannot start, is logged
/// as an error and started again after [`RESTART`], doubled at each stop up to
/// [`RESTART_MAX`], while the daemon serves its other roles. Returns once `connection` has
/// closed, which ends the daemon, since its watchdog pings through it.
pub async fn supervise<F, Fut>(connection: Connection, mut start: F)
where
    F: FnMut(Connection) -> Fut,
    Fut: Future<Output = String>,
{
    let mut wait = RESTART;
    loop {
        let started = tokio::time::Instant::now();
        let why = start(connection.clone()).await;
        if connection.is_closed() {
            tracing::error!(%why, "the session's Bluetooth agent stopped with the session bus");
            return;
        }
        if started.elapsed() >= RESTART_MAX {
            wait = RESTART;
        }
        tracing::error!(%why, retry_in = ?wait, "the session's Bluetooth agent stopped; it starts again, and the daemon serves its other roles meanwhile");
        tokio::time::sleep(wait).await;
        wait = wait.saturating_mul(2).min(RESTART_MAX);
    }
}

/// Serves `os.athanor.Agents1` on `connection` and owns its name, then runs until the model,
/// the lock's follower or the bus ends, which is an error. `lock` is logind's `LockedHint`,
/// `None` while unknown, which counts as locked; `answer` is how long the person has. However
/// it ends, the name is released and the object removed, so that the next start serves anew.
pub async fn serve<A: Admit>(
    handle: &Handle,
    connection: Connection,
    admit: Arc<A>,
    model: Model,
    lock: watch::Receiver<Option<bool>>,
    answer: Duration,
) -> Result<(), String> {
    let served = serve_on(handle, connection.clone(), admit, model, lock, answer).await;
    // A connection that closed holds neither.
    if !connection.is_closed() {
        if let Err(err) = connection.release_name(NAME).await {
            tracing::warn!(error = %err, "{NAME} could not be released");
        }
        if let Err(err) = connection
            .object_server()
            .remove::<Agents<A>, _>(PATH)
            .await
        {
            tracing::warn!(error = %err, "{PATH} could not be removed");
        }
    }
    served
}

async fn serve_on<A: Admit>(
    handle: &Handle,
    connection: Connection,
    admit: Arc<A>,
    model: Model,
    lock: watch::Receiver<Option<bool>>,
    answer: Duration,
) -> Result<(), String> {
    let (calls, call_rx) = mpsc::channel(CALLS);
    // Subscribed before the name is taken, so a surface that leaves at once is seen leaving.
    let owners = DBusProxy::new(&connection)
        .await
        .map_err(|err| err.to_string())?
        .receive_name_owner_changed()
        .await
        .map_err(|err| err.to_string())?;
    connection
        .object_server()
        .at(PATH, Agents { admit, calls })
        .await
        .map_err(|err| format!("cannot serve {PATH}: {err}"))?;
    // Without `ALLOW_REPLACEMENT`, which zbus asks by default: no process of the session takes
    // the name from the daemon.
    connection
        .request_name_with_flags(NAME, fdo::RequestNameFlags::DO_NOT_QUEUE)
        .await
        .map_err(|err| format!("cannot own {NAME}: {err}"))?;
    let (answers, answer_rx) = mpsc::unbounded_channel();
    let mut core = Core {
        handle: handle.clone(),
        connection,
        commands: model.commands,
        objects: model.objects,
        lock,
        bar: None,
        osd: None,
        open: Open::Idle,
        next: 0,
        answers,
        answer,
    };
    core.run(call_rx, model.requests, answer_rx, owners).await
}

struct Core {
    handle: Handle,
    connection: Connection,
    commands: mpsc::UnboundedSender<BluetoothCommand>,
    objects: watch::Receiver<Snapshot>,
    lock: watch::Receiver<Option<bool>>,
    /// The attached surfaces, by unique name.
    bar: Option<String>,
    osd: Option<String>,
    open: Open,
    next: u32,
    answers: mpsc::UnboundedSender<Answered>,
    answer: Duration,
}

impl Core {
    async fn run(
        &mut self,
        mut calls: mpsc::Receiver<Call>,
        mut requests: mpsc::Receiver<PairingRequest>,
        mut answers: mpsc::UnboundedReceiver<Answered>,
        mut owners: fdo::NameOwnerChangedStream,
    ) -> Result<(), String> {
        loop {
            tokio::select! {
                call = calls.recv() => match call {
                    Some(Call::Pair { caller, device, reply }) => {
                        let taken = self.pair(caller, device);
                        if reply.send(taken).is_err() {
                            tracing::info!("the caller of PairDevice left before its answer");
                        }
                    }
                    Some(Call::Attach { name, bar }) => self.attach(name, bar),
                    None => return Err("the interface stopped".into()),
                },
                request = requests.recv() => match request {
                    Some(request) => self.request(request),
                    None => return Err("the Bluetooth model stopped".into()),
                },
                answered = answers.recv() => {
                    if let Some(answered) = answered {
                        self.answered(answered);
                    }
                }
                changed = self.lock.changed() => {
                    changed.map_err(|_| "the lock's follower stopped")?;
                    if self.locked() {
                        self.end("the session locked", Some(Reason::Locked));
                    }
                }
                changed = self.objects.changed() => {
                    changed.map_err(|_| "the mirror of BlueZ stopped")?;
                    self.device_changed();
                }
                change = owners.next() => {
                    let change = change.ok_or("the bus's name signals ended")?;
                    match change.args() {
                        Ok(args) if args.new_owner().is_none() => self.left(args.name().as_str()),
                        Ok(_) => {}
                        Err(err) => tracing::warn!(error = %err, "NameOwnerChanged had an unexpected type"),
                    }
                }
            }
        }
    }

    fn locked(&self) -> bool {
        *self.lock.borrow() != Some(false)
    }

    /// The surface asked now: the bar while it is attached, else `athanor-osd`.
    fn surface(&self) -> Option<String> {
        self.bar.clone().or_else(|| self.osd.clone())
    }

    fn label(&self, device: &str) -> Option<String> {
        bluetooth::device_label(&self.objects.borrow().objects, device)
    }

    fn send(&self, command: BluetoothCommand) -> bool {
        let sent = self.commands.send(command).is_ok();
        if !sent {
            tracing::error!("the Bluetooth model stopped; the command is lost");
        }
        sent
    }

    fn pair(&mut self, caller: Caller, device: String) -> Result<(), Refusal> {
        if self.locked() {
            tracing::info!(
                "PairDevice while the session is locked, or its lock is unknown, was refused"
            );
            return Err(Refusal::Locked);
        }
        if !matches!(self.open, Open::Idle) {
            return Err(Refusal::Busy);
        }
        let label = bluetooth::unpaired_label(&self.objects.borrow().objects, &device)
            .ok_or(Refusal::NotADevice)?;
        let surface = self.surface().ok_or(Refusal::NoPrompt)?;
        match caller {
            Caller::Bar => {
                if !self.send(BluetoothCommand::Pair(device.clone())) {
                    return Err(Refusal::Ended);
                }
                tracing::info!("pairing a device pressed in the bar");
                self.open = Open::Pairing {
                    device,
                    label,
                    asked: None,
                    cancelled: false,
                };
            }
            Caller::Settings => {
                let asked = self.ask(surface, Kind::Pair, &label, "", None, None);
                self.open = Open::Asking {
                    asked,
                    device,
                    label,
                };
            }
        }
        Ok(())
    }

    fn attach(&mut self, name: String, bar: bool) {
        tracing::info!(surface = %name, bar, "a pairing surface attached");
        if bar {
            self.bar = Some(name);
        } else {
            self.osd = Some(name);
        }
    }

    /// Asks `surface` for a prompt, apart from the state machine; the answer comes back
    /// through `answers`. The prompt it `replaces` is withdrawn first, in the same task, since
    /// a surface draws one prompt at a time and answers no to a second.
    fn ask(
        &mut self,
        surface: String,
        kind: Kind,
        label: &str,
        code: &str,
        reply: Option<oneshot::Sender<PairingReply>>,
        replaces: Option<Asked>,
    ) -> Asked {
        self.next = self.next.wrapping_add(1);
        let id = self.next;
        let connection = self.connection.clone();
        let answers = self.answers.clone();
        let (limit, to, body) = (
            self.answer,
            surface.clone(),
            (id, kind.as_str(), label.to_owned(), code.to_owned()),
        );
        let withdrawal =
            replaces.map(|old| self.withdrawal(old.id, old.surface, Reason::Cancelled));
        self.handle.spawn(async move {
            if let Some(withdrawal) = withdrawal {
                withdrawal.await;
            }
            let call =
                connection.call_method(Some(to.as_str()), PROMPT_PATH, Some(PROMPT), "Ask", &body);
            let outcome = match timeout(limit, call).await {
                Err(_) => Outcome::Late,
                Ok(Err(err)) => Outcome::Failed(err.to_string()),
                Ok(Ok(reply)) => match reply.body().deserialize::<bool>() {
                    Ok(true) => Outcome::Yes,
                    Ok(false) => Outcome::No,
                    Err(err) => Outcome::Failed(err.to_string()),
                },
            };
            // The state machine holds the receiver for as long as it runs.
            answers
                .send(Answered {
                    id,
                    surface: to,
                    outcome,
                })
                .ok();
        });
        Asked {
            id,
            surface,
            kind,
            code: code.to_owned(),
            reply,
        }
    }

    /// Closes the prompt `asked` on its surface, which pairs nothing; its reply, if any, is
    /// dropped, which the agent takes as a decline.
    fn withdraw(&self, asked: Asked, reason: Reason) {
        self.handle
            .spawn(self.withdrawal(asked.id, asked.surface, reason));
    }

    /// `Withdraw(id, reason)` to `surface`, for a task to await.
    fn withdrawal(
        &self,
        id: u32,
        surface: String,
        reason: Reason,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let connection = self.connection.clone();
        async move {
            let body = (id, reason.as_str());
            let call = connection.call_method(
                Some(surface.as_str()),
                PROMPT_PATH,
                Some(PROMPT),
                "Withdraw",
                &body,
            );
            match timeout(WITHDRAW, call).await {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::warn!(error = %err, "the surface did not close the prompt")
                }
                Err(_) => tracing::warn!("the surface did not answer the withdrawal in time"),
            }
        }
    }

    fn answered(&mut self, answered: Answered) {
        let Answered {
            id,
            surface,
            outcome,
        } = answered;
        if let Outcome::Failed(why) = &outcome {
            tracing::warn!(%surface, %why, "the pairing surface did not answer; it is detached");
            self.detach(&surface);
        }
        match std::mem::replace(&mut self.open, Open::Idle) {
            Open::Asking {
                asked,
                device,
                label,
            } if asked.id == id => {
                let yes = matches!(outcome, Outcome::Yes);
                tracing::info!(?outcome, "the person answered the question to pair");
                if matches!(outcome, Outcome::Late) {
                    self.withdraw(asked, Reason::Timeout);
                }
                // The lock or the device may have changed before this loop took the change.
                if yes && self.locked() {
                    tracing::info!("a yes that came with the lock pairs nothing");
                    return;
                }
                let unpaired = bluetooth::unpaired_label(&self.objects.borrow().objects, &device);
                if yes && unpaired.as_ref() != Some(&label) {
                    tracing::info!("a yes to a device that left or changed pairs nothing");
                    return;
                }
                if yes && self.send(BluetoothCommand::Pair(device.clone())) {
                    self.open = Open::Pairing {
                        device,
                        label,
                        asked: None,
                        cancelled: false,
                    };
                }
            }
            Open::Pairing {
                device,
                label,
                asked: Some(asked),
                cancelled,
            } if asked.id == id => {
                let yes = matches!(outcome, Outcome::Yes);
                tracing::info!(?outcome, "the person answered a pairing's prompt");
                let code = asked.reply.is_none();
                let mut asked = asked;
                if let Some(reply) = asked.reply.take() {
                    let answer = if yes {
                        PairingReply::Accept
                    } else {
                        PairingReply::Decline
                    };
                    // The agent has already stopped waiting when a send fails.
                    reply.send(answer).ok();
                }
                if code && !yes {
                    self.send(BluetoothCommand::CancelPairing(device.clone()));
                }
                if matches!(outcome, Outcome::Late) {
                    self.withdraw(asked, Reason::Timeout);
                }
                self.open = Open::Pairing {
                    device,
                    label,
                    asked: None,
                    cancelled: cancelled || !yes,
                };
            }
            // An answer to a prompt already closed changes nothing.
            open => self.open = open,
        }
    }

    /// A request of the model's agent, during the pairing this module started: the agent
    /// answers only the device the model pairs.
    fn request(&mut self, request: PairingRequest) {
        match request {
            PairingRequest::Confirm { code, reply, .. } => {
                self.prompt(Kind::ConfirmPasskey, &code, Some(reply));
            }
            PairingRequest::Display { code, .. } => self.prompt(Kind::DisplayCode, &code, None),
            PairingRequest::Withdrawn => {
                if let Open::Pairing { asked, .. } = &mut self.open {
                    if let Some(asked) = asked.take() {
                        self.withdraw(asked, Reason::Cancelled);
                    }
                }
            }
            PairingRequest::Finished {
                device,
                paired,
                connected,
            } => {
                if matches!(&self.open, Open::Pairing { device: open, .. } if *open == device) {
                    if let Open::Pairing {
                        asked, cancelled, ..
                    } = std::mem::replace(&mut self.open, Open::Idle)
                    {
                        self.finished(asked, paired && connected, cancelled);
                    }
                }
            }
        }
    }

    /// The model's pairing returned, `done` when the device paired and connected. Its open
    /// prompt is withdrawn; a pairing that did not pair, or paired and did not connect, and was
    /// not cancelled is told to the surface as `failed` also with no prompt open, under an id
    /// no prompt has, so that it shows the failure.
    fn finished(&mut self, asked: Option<Asked>, done: bool, cancelled: bool) {
        let reason = if done {
            Reason::Finished
        } else if cancelled {
            Reason::Cancelled
        } else {
            Reason::Failed
        };
        tracing::info!(reason = reason.as_str(), "the pairing ended");
        match asked {
            Some(asked) => self.withdraw(asked, reason),
            None if reason == Reason::Failed => match self.surface() {
                Some(surface) => {
                    self.next = self.next.wrapping_add(1);
                    self.handle
                        .spawn(self.withdrawal(self.next, surface, reason));
                }
                None => tracing::warn!("no pairing surface is attached to tell of the failure"),
            },
            None => {}
        }
    }

    /// Asks the surface for a pairing's prompt; with no pairing of this module's open, or no
    /// surface, the agent's reply is dropped, a decline.
    fn prompt(&mut self, kind: Kind, code: &str, reply: Option<oneshot::Sender<PairingReply>>) {
        let surface = self.surface();
        let Open::Pairing {
            label,
            asked,
            cancelled,
            ..
        } = &mut self.open
        else {
            return;
        };
        if *cancelled {
            tracing::info!("a request of a cancelled pairing is declined");
            return;
        }
        // BlueZ shows the code to type again at each key typed on the device: the prompt that
        // shows it stays.
        if kind == Kind::DisplayCode
            && asked
                .as_ref()
                .is_some_and(|open| open.kind == kind && open.code == code)
        {
            return;
        }
        let (label, previous) = (label.clone(), asked.take());
        let Some(surface) = surface else {
            if let Some(previous) = previous {
                self.withdraw(previous, Reason::Cancelled);
            }
            tracing::warn!("no pairing surface is attached; the pairing's request is declined");
            return;
        };
        let asked = self.ask(surface, kind, &label, code, reply, previous);
        if let Open::Pairing { asked: slot, .. } = &mut self.open {
            *slot = Some(asked);
        }
    }

    /// BlueZ's objects changed: an open prompt whose device left or changed its name is
    /// withdrawn.
    fn device_changed(&mut self) {
        let (device, label) = match &self.open {
            Open::Asking { device, label, .. }
            | Open::Pairing {
                device,
                label,
                asked: Some(_),
                ..
            } => (device.clone(), label.clone()),
            _ => return,
        };
        match self.label(&device) {
            Some(now) if now == label => {}
            Some(_) => self.end("the device changed its name", Some(Reason::DeviceGone)),
            None => self.end("the device left", Some(Reason::DeviceGone)),
        }
    }

    /// A name left the bus: an attached surface is detached, and its open prompt pairs
    /// nothing.
    fn left(&mut self, name: &str) {
        if !self.detach(name) {
            return;
        }
        let asked_there = match &self.open {
            Open::Asking { asked, .. }
            | Open::Pairing {
                asked: Some(asked), ..
            } => asked.surface == name,
            _ => false,
        };
        if asked_there {
            self.end("the pairing surface left the bus", None);
        }
    }

    fn detach(&mut self, name: &str) -> bool {
        let mut found = false;
        for slot in [&mut self.bar, &mut self.osd] {
            if slot.as_deref() == Some(name) {
                *slot = None;
                found = true;
            }
        }
        if found {
            tracing::info!(surface = name, "a pairing surface detached");
        }
        found
    }

    /// Ends the open request, which pairs nothing: the question is withdrawn, or the pairing's
    /// prompt declined and the pairing cancelled. A pairing stays open until the model says it
    /// finished. `tell` withdraws the prompt on its surface for that reason, which a surface
    /// gone needs not.
    fn end(&mut self, why: &str, tell: Option<Reason>) {
        match std::mem::replace(&mut self.open, Open::Idle) {
            Open::Idle => {}
            Open::Asking { asked, .. } => {
                tracing::info!(why, "the question to pair is withdrawn");
                if let Some(reason) = tell {
                    self.withdraw(asked, reason);
                }
            }
            Open::Pairing {
                device,
                label,
                asked,
                ..
            } => {
                tracing::info!(why, "the pairing is cancelled");
                if let (Some(asked), Some(reason)) = (asked, tell) {
                    self.withdraw(asked, reason);
                }
                self.send(BluetoothCommand::CancelPairing(device.clone()));
                self.open = Open::Pairing {
                    device,
                    label,
                    asked: None,
                    cancelled: true,
                };
            }
        }
    }
}
