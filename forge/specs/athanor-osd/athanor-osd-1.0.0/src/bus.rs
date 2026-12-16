//! `os.athanor.Osd1` (doc_osd.md OD4), with the methods of steps 1 to 4: `VolumeUp`,
//! `VolumeDown`, `ToggleMute`, `ToggleMicMute`, `BrightnessUp`, `BrightnessDown`,
//! `KeyboardBrightnessUp`, `KeyboardBrightnessDown`, `CycleKeyboardBrightness`,
//! `ToggleAirplane`, `ToggleTouchpad`, `PlayPause`, `Next`, `Previous`, and the dialogs of
//! OD18, `AskLogOut`, `AskRestart` and `AskPowerOff`, and those of OD19's monitor
//! identification, `IdentifyOutputs` and `DismissOutputIdentifiers`. Any peer on
//! the session bus may call; more than
//! [`logic::RATE_LIMIT`] calls a second from one sender are dropped, and each caller is logged
//! once by its unique name and user. A key's method only hands its key
//! to the core and returns: it awaits nothing, on any connection. The core's queue holds
//! [`KEYS`] keys: past that, while the core is behind, a key is dropped here.
//! The core holds keys only until the audio state settles. An `Ask` method answers once the
//! core has opened its dialog, or with an error that says why it did not: dropped by the rate
//! limit or a full queue, while the session is locked or its lock state is unknown (M25), so a
//! caller such as the bar's menu knows the dialog is not coming (OD18, BR3). It awaits the core
//! on a channel, never a reply on a connection.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::mpsc::{error::TrySendError, Sender};
use tokio::sync::oneshot;
use zbus::fdo::{self, DBusProxy};
use zbus::message::Header;
use zbus::names::OwnedUniqueName;
use zbus::{connection, interface, Connection};

use crate::dialog::Ask;
use crate::logic::{self, Admit, Key, Rate};

pub const NAME: &str = "os.athanor.Osd1";
pub const PATH: &str = "/os/athanor/Osd1";

/// The bus's answer to the credentials of a caller, at most.
const ASK: Duration = Duration::from_secs(2);
/// Callers checked once each; past this many the set starts again, so a peer that opens
/// connection after connection cannot grow it.
const CHECKED: usize = 256;
/// The keys queued for the core at most.
pub const KEYS: usize = 16;
/// The dialogs asked of the core at most, while it is behind.
pub const ASKS: usize = 4;

/// What the core answers a dialog's call: `Ok` once the dialog is open, else why it is not.
pub type Opened = Result<(), String>;
/// A dialog asked of the core, and where the core answers it.
pub type Asked = (Ask, oneshot::Sender<Opened>);

struct Osd {
    keys: Sender<Key>,
    asks: Sender<Asked>,
    admission: Mutex<Admission>,
    /// Serves nothing, subscribes to nothing and owns no name: the caller checks ask the bus
    /// on it, so a reply is never awaited on the connection that serves (issue #1035).
    query: Connection,
    runtime: Handle,
}

/// The callers' state the methods share: a dialog's call awaits the core with `&self`, so a key
/// pressed meanwhile is not held behind it.
#[derive(Default)]
struct Admission {
    /// The queue was full at the last key: the drop was logged.
    full: bool,
    rate: Rate,
    checked: HashSet<OwnedUniqueName>,
}

#[interface(name = "os.athanor.Osd1")]
impl Osd {
    fn volume_up(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::VolumeUp, &header);
    }

    fn volume_down(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::VolumeDown, &header);
    }

    fn toggle_mute(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::ToggleMute, &header);
    }

    fn toggle_mic_mute(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::ToggleMicMute, &header);
    }

    fn brightness_up(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::BrightnessUp, &header);
    }

    fn brightness_down(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::BrightnessDown, &header);
    }

    fn keyboard_brightness_up(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::KeyboardBrightnessUp, &header);
    }

    fn keyboard_brightness_down(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::KeyboardBrightnessDown, &header);
    }

    fn cycle_keyboard_brightness(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::CycleKeyboardBrightness, &header);
    }

    fn toggle_airplane(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::ToggleAirplane, &header);
    }

    fn toggle_touchpad(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::ToggleTouchpad, &header);
    }

    fn play_pause(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::PlayPause, &header);
    }

    fn next(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::Next, &header);
    }

    fn previous(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::Previous, &header);
    }

    async fn ask_log_out(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        self.ask(Ask::LogOut, &header).await
    }

    async fn ask_restart(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        self.ask(Ask::Restart, &header).await
    }

    async fn ask_power_off(&self, #[zbus(header)] header: Header<'_>) -> fdo::Result<()> {
        self.ask(Ask::PowerOff, &header).await
    }

    fn identify_outputs(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::IdentifyOutputs, &header);
    }

    fn dismiss_output_identifiers(&self, #[zbus(header)] header: Header<'_>) {
        self.key(Key::DismissOutputIdentifiers, &header);
    }
}

impl Osd {
    /// The shared state; a panic aborts the process, so a poisoned lock is never seen.
    fn admission(&self) -> MutexGuard<'_, Admission> {
        self.admission.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Admits the call by its sender's rate (OD4), and logs a new sender once.
    fn admit(&self, header: &Header<'_>) -> fdo::Result<()> {
        let Some(sender) = header.sender() else {
            tracing::warn!("a call with no sender; dropped");
            return Err(fdo::Error::Failed("a call with no sender".into()));
        };
        let mut admission = self.admission();
        if let Admit::Dropped { first } = admission.rate.admit(sender.as_str(), Instant::now()) {
            if first {
                tracing::warn!(%sender, limit = logic::RATE_LIMIT, "more calls a second than the limit; the rest of the second is dropped");
            }
            return Err(fdo::Error::LimitsExceeded(format!(
                "more than {} calls a second",
                logic::RATE_LIMIT
            )));
        }
        let sender = OwnedUniqueName::from(sender.to_owned());
        if !admission.checked.contains(&sender) {
            if admission.checked.len() >= CHECKED {
                admission.checked.clear();
            }
            admission.checked.insert(sender.clone());
            self.runtime
                .spawn(log_caller(self.query.clone(), sender));
        }
        Ok(())
    }

    fn key(&self, key: Key, header: &Header<'_>) {
        if self.admit(header).is_err() {
            return;
        }
        let queued = queue(&self.keys, key, &mut self.admission().full);
        match queued {
            Queued::Yes | Queued::Dropped { first: false } => {}
            Queued::Dropped { first: true } => {
                tracing::warn!(limit = KEYS, "the core is behind; keys are dropped until it catches up");
            }
            Queued::Closed => tracing::error!(?key, "the overlay's core stopped; the key is lost"),
        }
    }

    /// Asks the core for `ask`'s dialog and answers once it is open, or with why it is not.
    async fn ask(&self, ask: Ask, header: &Header<'_>) -> fdo::Result<()> {
        self.admit(header)?;
        let answer = offer(&self.asks, ask)?;
        reply(answer.await)
    }
}

/// Hands `ask` to the core without waiting: a full queue or a stopped core is an error the
/// caller sees, never a call dropped in silence.
fn offer(asks: &Sender<Asked>, ask: Ask) -> fdo::Result<oneshot::Receiver<Opened>> {
    let (answer, answered) = oneshot::channel();
    match asks.try_send((ask, answer)) {
        Ok(()) => Ok(answered),
        Err(TrySendError::Full(_)) => {
            tracing::warn!(?ask, limit = ASKS, "the core is behind; the dialog's call is refused");
            Err(fdo::Error::LimitsExceeded(
                "the overlay is behind; the dialog was not asked".into(),
            ))
        }
        Err(TrySendError::Closed(_)) => {
            tracing::error!(?ask, "the overlay's core stopped; the dialog's call is refused");
            Err(fdo::Error::Failed("the overlay's core stopped".into()))
        }
    }
}

/// The method's reply to the core's answer.
fn reply(answer: Result<Opened, oneshot::error::RecvError>) -> fdo::Result<()> {
    match answer {
        Ok(Ok(())) => Ok(()),
        Ok(Err(why)) => Err(fdo::Error::Failed(why)),
        Err(_) => Err(fdo::Error::Failed(
            "the overlay's core stopped before it answered".into(),
        )),
    }
}

/// What became of a key offered to the core.
#[derive(Debug, PartialEq, Eq)]
enum Queued {
    Yes,
    /// The queue is full; `first` when the key before was queued.
    Dropped { first: bool },
    Closed,
}

/// Queues `key` without waiting, or drops it when the queue is full: a method never blocks
/// the connection that serves, and a burst holds no more than the queue.
fn queue(keys: &Sender<Key>, key: Key, full: &mut bool) -> Queued {
    match keys.try_send(key) {
        Ok(()) => {
            *full = false;
            Queued::Yes
        }
        Err(TrySendError::Full(_)) => Queued::Dropped {
            first: !std::mem::replace(full, true),
        },
        Err(TrySendError::Closed(_)) => Queued::Closed,
    }
}

/// Logs `sender` once with its user, from the bus's credentials (OD4). Informative: the call
/// was taken either way. Nothing is read beneath `/proc`, which the overlay is not granted.
async fn log_caller(query: Connection, sender: OwnedUniqueName) {
    let credentials = tokio::time::timeout(ASK, async {
        DBusProxy::new(&query)
            .await?
            .get_connection_credentials((&sender).into())
            .await
    })
    .await;
    match credentials {
        Ok(Ok(credentials)) => tracing::info!(
            %sender,
            uid = ?credentials.unix_user_id(),
            "a caller of os.athanor.Osd1"
        ),
        Ok(Err(error)) => {
            tracing::info!(%sender, %error, "a caller of os.athanor.Osd1, whose credentials are unavailable")
        }
        Err(_) => tracing::info!(
            %sender,
            "a caller of os.athanor.Osd1; the bus did not give its credentials in time"
        ),
    }
}

/// Serves `os.athanor.Osd1` on the session bus and takes its name, which a second instance
/// cannot (`zbus::Error::NameTaken`). The returned connections must live as long as the
/// service.
pub async fn serve(keys: Sender<Key>, asks: Sender<Asked>) -> zbus::Result<(Connection, Connection)> {
    let query = connection::Builder::session().build().await?;
    let osd = Osd {
        keys,
        asks,
        admission: Mutex::new(Admission::default()),
        query: query.clone(),
        runtime: Handle::current(),
    };
    // The builder requests the name with DoNotQueue: taken, the build fails.
    let served = connection::Builder::session()
        .serve_at(PATH, osd)
        .name(NAME)
        .build()
        .await?;
    Ok((served, query))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_drops_the_key_and_says_so_once() {
        let (keys, mut rx) = tokio::sync::mpsc::channel(2);
        let mut full = false;
        let found: Vec<Queued> = (0..4)
            .map(|_| queue(&keys, Key::VolumeUp, &mut full))
            .collect();
        assert_eq!(
            found,
            [Queued::Yes, Queued::Yes, Queued::Dropped { first: true }, Queued::Dropped { first: false }]
        );
        assert_eq!(rx.try_recv(), Ok(Key::VolumeUp));
        assert_eq!(queue(&keys, Key::VolumeDown, &mut full), Queued::Yes);
        assert_eq!(queue(&keys, Key::VolumeDown, &mut full), Queued::Dropped { first: true });
        drop(rx);
        assert_eq!(queue(&keys, Key::ToggleMute, &mut full), Queued::Closed);
    }

    /// A dialog's call is answered: open, or an error with the core's reason, a full queue's or
    /// a stopped core's; none is dropped without a reply (OD18, BR3).
    #[test]
    fn a_dialogs_call_is_answered_whatever_becomes_of_it() {
        let (asks, mut rx) = tokio::sync::mpsc::channel(1);
        let answered = offer(&asks, Ask::PowerOff);
        assert!(answered.is_ok());
        assert!(matches!(
            offer(&asks, Ask::LogOut),
            Err(fdo::Error::LimitsExceeded(_))
        ));
        let Ok((ask, answer)) = rx.try_recv() else {
            panic!("the call reached no core");
        };
        assert_eq!(ask, Ask::PowerOff);
        assert!(answer
            .send(Err("the session is locked".into()))
            .is_ok());
        let Ok(answered) = answered else {
            panic!("the call was refused");
        };
        assert!(matches!(
            reply(answered.blocking_recv()),
            Err(fdo::Error::Failed(why)) if why == "the session is locked"
        ));
        let (opened, receiver) = oneshot::channel::<Opened>();
        assert!(opened.send(Ok(())).is_ok());
        assert!(reply(receiver.blocking_recv()).is_ok());
        let (gone, receiver) = oneshot::channel::<Opened>();
        drop(gone);
        assert!(matches!(
            reply(receiver.blocking_recv()),
            Err(fdo::Error::Failed(_))
        ));
        drop(rx);
        assert!(matches!(
            offer(&asks, Ask::Restart),
            Err(fdo::Error::Failed(_))
        ));
    }
}
