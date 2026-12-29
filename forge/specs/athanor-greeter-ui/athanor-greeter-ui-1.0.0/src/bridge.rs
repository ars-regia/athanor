//! The greetd conversation's side of the screen (plan of 2026-11-26, section 3.1): the
//! conversation runs on a thread of its own ([`sign_in`]), and Sal's loop on the main thread.
//! What the conversation says crosses to the loop over a channel, and a calloop ping wakes the
//! loop to read it, as the lock's logind thread does
//! (`forge/specs/athanor-lock/athanor-lock-1.0.0/src/main.rs#main`). An answer comes back over a
//! oneshot as a `Zeroizing<String>`: it is moved, never copied.

use std::path::PathBuf;
use std::sync::mpsc::Sender;

use athanor_trust_state::{ReadError, State};
use calloop::ping::Ping;
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

use crate::auth::{authenticate_interactive, unreachable, Conversation, Outcome, Prompt};
use crate::model::Stage;
use crate::power::{Failure, Power};

/// What reaches the screen from the conversation and the worker. A sign-in's messages carry its
/// number (`model::Turn`), so that the screen draws only those of the sign-in that owns the card.
pub enum ToScreen {
    /// The greeter's own line of progress.
    Progress(u64, String),
    /// PAM's PAM_TEXT_INFO.
    Info(u64, String),
    /// PAM's PAM_ERROR_MSG.
    Error(u64, String),
    /// A question of PAM's, and where its answer goes; dropping the sender leaves it unanswered,
    /// which cancels the sign-in.
    Ask(u64, Prompt, oneshot::Sender<Zeroizing<String>>),
    /// How the sign-in ended.
    Ended(u64, Result<Outcome, String>),
    /// greetd has had this turn, by its number, for as long as the card stays silent about it.
    Slow(u64),
    /// The time of the text in the password field may be over.
    Typed,
    /// A power request that did not succeed.
    Power(Power, Failure),
    /// The clock's minute changed.
    Tick,
    /// An answer of the update service about the seal, boxed: it is the largest by far.
    Seal(Box<Result<State, ReadError>>),
}

/// The way to the screen: the channel and the ping that wakes Sal's loop.
#[derive(Clone)]
pub struct Screen {
    sender: Sender<ToScreen>,
    ping: Ping,
}

impl Screen {
    pub fn new(sender: Sender<ToScreen>, ping: Ping) -> Self {
        Screen { sender, ping }
    }

    /// Sends `message` and wakes the loop; false when the loop is gone, as the process ends.
    pub fn send(&self, message: ToScreen) -> bool {
        let sent = self.sender.send(message).is_ok();
        if sent {
            self.ping.ping();
        }
        sent
    }
}

/// Starts sign-in `attempt` of `username` at the greetd on the socket `greetd`; how it ends
/// reaches `screen` as [`ToScreen::Ended`]. greetd takes as long as PAM does, so it waits on a
/// thread of its own: `runtime` has one worker, which the clock, the seal and the power buttons
/// need, and would wait for a blocking task of its own when dropped.
pub fn sign_in(
    runtime: &Handle,
    screen: &Screen,
    greetd: PathBuf,
    (attempt, stage): (u64, Stage),
    username: String,
    password: Option<Zeroizing<String>>,
) {
    let runtime = runtime.clone();
    let bridge = Bridge::new(attempt, screen.clone());
    let thread = std::thread::Builder::new().name("greetd".into());
    let started = thread.spawn(move || {
        let typed = password.as_ref().map(|password| password.as_str());
        let login = authenticate_interactive(&greetd, &stage, &username, typed, &bridge);
        let outcome = runtime.block_on(login);
        drop(password);
        bridge.screen.send(ToScreen::Ended(attempt, outcome));
    });
    if let Err(error) = started {
        tracing::error!(%error, "the sign-in's thread cannot start");
        screen.send(ToScreen::Ended(attempt, Err(unreachable())));
    }
}

/// One sign-in's conversation, as its thread plays it for the screen.
pub struct Bridge {
    attempt: u64,
    screen: Screen,
}

impl Bridge {
    pub fn new(attempt: u64, screen: Screen) -> Self {
        Bridge { attempt, screen }
    }
}

impl Conversation for Bridge {
    fn progress(&self, text: &str) {
        self.screen
            .send(ToScreen::Progress(self.attempt, text.to_string()));
    }

    fn info(&self, text: &str) {
        self.screen
            .send(ToScreen::Info(self.attempt, text.to_string()));
    }

    fn error(&self, text: &str) {
        self.screen
            .send(ToScreen::Error(self.attempt, text.to_string()));
    }

    /// The question goes to the screen; the answer is None when the screen drops the sender:
    /// the person went back, cancelled, or the loop is gone.
    fn ask(&self, prompt: Prompt) -> impl std::future::Future<Output = Option<Zeroizing<String>>> {
        let (reply, answer) = oneshot::channel();
        self.screen.send(ToScreen::Ask(self.attempt, prompt, reply));
        async move { answer.await.ok() }
    }
}
