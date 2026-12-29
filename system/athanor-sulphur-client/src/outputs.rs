//! The outputs as wlr-output-management reports them, and the apply of a whole configuration
//! (doc_settings.md SE12; doc_own_stack.md OS14). Settings' Displays page is the client: the
//! global is privileged, and the allow-list grants it to `athanor-settings.service`.
//!
//! [`Outputs`] holds a connection of its own to the compositor's main socket, on which it binds
//! `zwlr_output_manager_v1` and follows the heads. A [`Configuration`] names every head, enabled
//! or disabled, as the protocol asks; one that does not name every current head is refused
//! before anything is sent. Its text ([`Configuration::text`]) is what Settings keeps as the
//! previous configuration of the keep-or-revert dialog (`athanor_settings_core::revert`).

use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use wayland_client::globals::{registry_queue_init, BindError, GlobalListContents};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{
    event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_configuration_head_v1::ZwlrOutputConfigurationHeadV1,
    zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
    zwlr_output_head_v1::{self, AdaptiveSyncState, ZwlrOutputHeadV1},
    zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
    zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
};

use crate::connection::shut_down;
use crate::Error;

/// The global's name.
const MANAGER: &str = "zwlr_output_manager_v1";

/// How long a call waits for the compositor, on the thread that draws its caller's window.
const TIMEOUT: Duration = Duration::from_secs(2);

/// Runs `wait`, which blocks on the compositor's answers, for at most [`TIMEOUT`]: the socket is
/// then shut down, which ends the wait and leaves `connection` of no use.
fn in_time<T>(
    connection: &Connection,
    wait: impl FnOnce() -> Result<T, Error>,
) -> Result<T, Error> {
    let (answered, waiting) = mpsc::channel::<()>();
    let watched = connection.clone();
    let watch = std::thread::Builder::new()
        .name("outputs-deadline".into())
        .spawn(move || {
            let late = waiting.recv_timeout(TIMEOUT) == Err(RecvTimeoutError::Timeout);
            if late {
                shut_down(&watched);
            }
            late
        })
        .map_err(|error| Error::Connection(error.to_string()))?;
    let answer = wait();
    drop(answered);
    match watch.join() {
        Ok(true) if answer.is_err() => Err(Error::Connection(format!(
            "the compositor did not answer within {TIMEOUT:?}"
        ))),
        _ => answer,
    }
}

/// One mode of a head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    /// The width, in pixels.
    pub width: i32,
    /// The height, in pixels.
    pub height: i32,
    /// Millihertz; 0 when the compositor reports none.
    pub refresh: i32,
    /// The head's preferred mode.
    pub preferred: bool,
}

/// An output's transform, as `wl_output` numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    /// Not turned.
    Normal,
    /// A quarter turn.
    Rotate90,
    /// A half turn.
    Rotate180,
    /// Three quarter turns.
    Rotate270,
    /// Mirrored about the vertical axis.
    Flipped,
    /// Mirrored, then a quarter turn.
    Flipped90,
    /// Mirrored, then a half turn.
    Flipped180,
    /// Mirrored, then three quarter turns.
    Flipped270,
}

impl Transform {
    const ALL: [Transform; 8] = [
        Transform::Normal,
        Transform::Rotate90,
        Transform::Rotate180,
        Transform::Rotate270,
        Transform::Flipped,
        Transform::Flipped90,
        Transform::Flipped180,
        Transform::Flipped270,
    ];

    /// The transform's number in `wl_output`.
    pub fn number(self) -> u32 {
        match self {
            Transform::Normal => 0,
            Transform::Rotate90 => 1,
            Transform::Rotate180 => 2,
            Transform::Rotate270 => 3,
            Transform::Flipped => 4,
            Transform::Flipped90 => 5,
            Transform::Flipped180 => 6,
            Transform::Flipped270 => 7,
        }
    }

    /// The transform numbered `number`, if one is.
    pub fn from_number(number: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.number() == number)
    }

    /// Whether the output is turned a quarter, so that its width and height swap.
    pub fn quarter(self) -> bool {
        matches!(
            self,
            Transform::Rotate90
                | Transform::Rotate270
                | Transform::Flipped90
                | Transform::Flipped270
        )
    }

    fn wire(self) -> wl_output::Transform {
        match self {
            Transform::Normal => wl_output::Transform::Normal,
            Transform::Rotate90 => wl_output::Transform::_90,
            Transform::Rotate180 => wl_output::Transform::_180,
            Transform::Rotate270 => wl_output::Transform::_270,
            Transform::Flipped => wl_output::Transform::Flipped,
            Transform::Flipped90 => wl_output::Transform::Flipped90,
            Transform::Flipped180 => wl_output::Transform::Flipped180,
            Transform::Flipped270 => wl_output::Transform::Flipped270,
        }
    }
}

/// A head as the compositor last reported it.
#[derive(Clone, Debug, PartialEq)]
pub struct Head {
    /// The connector's name, such as `eDP-1`, which names the head in a configuration.
    pub name: String,
    /// The compositor's description of the head.
    pub description: String,
    /// The monitor's make, empty when it reports none.
    pub make: String,
    /// The monitor's model, empty when it reports none.
    pub model: String,
    /// The monitor's serial number, empty when it reports none.
    pub serial: String,
    /// Whether the head shows the desktop.
    pub enabled: bool,
    /// The modes it lists, in the compositor's order.
    pub modes: Vec<Mode>,
    /// The index in `modes` of the current mode, while the head is enabled.
    pub current: Option<usize>,
    /// The left edge, in the compositor's logical pixels.
    pub x: i32,
    /// The top edge, in the compositor's logical pixels.
    pub y: i32,
    /// The scale.
    pub scale: f64,
    /// The transform.
    pub transform: Transform,
    /// Whether adaptive sync is on, as the head reports it; none when it reports nothing.
    pub adaptive_sync: Option<bool>,
}

impl Head {
    /// The current mode, while the head is enabled.
    pub fn mode(&self) -> Option<Mode> {
        self.current
            .and_then(|index| self.modes.get(index).copied())
    }
}

/// What one head of a configuration sets.
#[derive(Clone, Debug, PartialEq)]
pub struct HeadConfig {
    /// The connector's name of the head.
    pub name: String,
    /// Whether the head is to show the desktop.
    pub enabled: bool,
    /// Width, height and refresh in millihertz: a mode the head lists, or a custom mode.
    pub mode: Option<(i32, i32, i32)>,
    /// The left edge, in logical pixels.
    pub x: i32,
    /// The top edge, in logical pixels.
    pub y: i32,
    /// The scale.
    pub scale: f64,
    /// The transform.
    pub transform: Transform,
    /// None leaves adaptive sync as it is.
    pub adaptive_sync: Option<bool>,
}

/// A whole configuration: every head, enabled or disabled.
#[derive(Clone, Debug, PartialEq)]
pub struct Configuration {
    /// Every head, each once.
    pub heads: Vec<HeadConfig>,
}

impl Configuration {
    /// The configuration the heads have now.
    pub fn of(heads: &[Head]) -> Self {
        Self {
            heads: heads
                .iter()
                .map(|head| HeadConfig {
                    name: head.name.clone(),
                    enabled: head.enabled,
                    mode: head.mode().map(|m| (m.width, m.height, m.refresh)),
                    x: head.x,
                    y: head.y,
                    scale: head.scale,
                    transform: head.transform,
                    adaptive_sync: head.adaptive_sync,
                })
                .collect(),
        }
    }

    /// The head named `name`.
    pub fn head_mut(&mut self, name: &str) -> Option<&mut HeadConfig> {
        self.heads.iter_mut().find(|head| head.name == name)
    }

    /// The configuration as one line of JSON, which [`Configuration::parse`] reads back whole.
    pub fn text(&self) -> String {
        let heads = self
            .heads
            .iter()
            .map(|head| {
                serde_json::json!({
                    "name": head.name,
                    "enabled": head.enabled,
                    "mode": head.mode.map(|(w, h, r)| [w, h, r]),
                    "position": [head.x, head.y],
                    "scale": head.scale,
                    "transform": head.transform.number(),
                    "adaptive-sync": head.adaptive_sync,
                })
            })
            .collect::<Vec<_>>();
        serde_json::Value::Array(heads).to_string()
    }

    /// The configuration of `text`, if it is one [`Configuration::text`] wrote.
    pub fn parse(text: &str) -> Option<Self> {
        let heads = serde_json::from_str::<serde_json::Value>(text).ok()?;
        let heads = heads
            .as_array()?
            .iter()
            .map(parse_head)
            .collect::<Option<Vec<_>>>()?;
        Some(Self { heads })
    }
}

fn parse_head(value: &serde_json::Value) -> Option<HeadConfig> {
    let int = |value: &serde_json::Value| i32::try_from(value.as_i64()?).ok();
    let mode = match value.get("mode")? {
        serde_json::Value::Null => None,
        serde_json::Value::Array(mode) => match mode.as_slice() {
            [w, h, r] => Some((int(w)?, int(h)?, int(r)?)),
            _ => return None,
        },
        _ => return None,
    };
    let [x, y] = match value.get("position")?.as_array()?.as_slice() {
        [x, y] => [int(x)?, int(y)?],
        _ => return None,
    };
    let adaptive_sync = match value.get("adaptive-sync")? {
        serde_json::Value::Null => None,
        sync => Some(sync.as_bool()?),
    };
    let transform = u32::try_from(value.get("transform")?.as_u64()?).ok()?;
    Some(HeadConfig {
        name: value.get("name")?.as_str()?.to_owned(),
        enabled: value.get("enabled")?.as_bool()?,
        mode,
        x,
        y,
        scale: value
            .get("scale")?
            .as_f64()
            .filter(|s| s.is_finite() && *s > 0.0)?,
        transform: Transform::from_number(transform)?,
        adaptive_sync,
    })
}

/// What came of a configuration that was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The compositor applied it.
    Applied,
    /// The compositor refused it: nothing changed.
    Failed,
    /// The outputs changed since the serial it was made on: nothing changed, and it is not
    /// tried again.
    Cancelled,
    /// It was sent, and the connection ended or two seconds passed before an answer: the
    /// compositor may still apply it, and only a new connection tells.
    Unanswered,
}

/// A head as the events build it.
struct HeadState {
    proxy: ZwlrOutputHeadV1,
    head: Head,
    modes: Vec<ZwlrOutputModeV1>,
    current: Option<ZwlrOutputModeV1>,
}

/// A mode as the events build it, and its head.
struct ModeState {
    proxy: ZwlrOutputModeV1,
    mode: Mode,
}

/// Everything the events have said.
#[derive(Default)]
struct State {
    heads: Vec<HeadState>,
    modes: Vec<ModeState>,
    serial: Option<u32>,
    /// A `done` came since the last [`Outputs::dispatch`].
    changed: bool,
    finished: bool,
    outcome: Option<Outcome>,
}

impl State {
    fn head(&mut self, proxy: &ZwlrOutputHeadV1) -> Option<&mut HeadState> {
        self.heads.iter_mut().find(|head| &head.proxy == proxy)
    }

    fn mode(&mut self, proxy: &ZwlrOutputModeV1) -> Option<&mut ModeState> {
        self.modes.iter_mut().find(|mode| &mode.proxy == proxy)
    }

    /// The heads, each with its modes in the order they were sent.
    fn snapshot(&self) -> Vec<Head> {
        self.heads
            .iter()
            .map(|state| {
                let modes: Vec<(&ZwlrOutputModeV1, Mode)> = state
                    .modes
                    .iter()
                    .filter_map(|proxy| {
                        let mode = self.modes.iter().find(|m| &m.proxy == proxy)?;
                        Some((proxy, mode.mode))
                    })
                    .collect();
                let current = state.current.as_ref().filter(|_| state.head.enabled);
                Head {
                    current: current.and_then(|c| modes.iter().position(|(p, _)| *p == c)),
                    modes: modes.into_iter().map(|(_, mode)| mode).collect(),
                    ..state.head.clone()
                }
            })
            .collect()
    }
}

/// A connection to the compositor that follows its outputs.
pub struct Outputs {
    connection: Connection,
    queue: EventQueue<State>,
    manager: ZwlrOutputManagerV1,
    state: State,
    heads: Vec<Head>,
}

impl Outputs {
    /// Connects to the compositor `WAYLAND_DISPLAY` names and reads the heads. A compositor
    /// that does not grant the global is [`Error::Unavailable`]; one that does not answer in two
    /// seconds, [`Error::Connection`].
    pub fn connect() -> Result<Self, Error> {
        let connection =
            Connection::connect_to_env().map_err(|error| Error::Connection(error.to_string()))?;
        Self::on(connection)
    }

    /// As [`Outputs::connect`], on a socket already connected, as a test's fake compositor's.
    pub fn connect_to(socket: UnixStream) -> Result<Self, Error> {
        let connection = Connection::from_socket(socket)
            .map_err(|error| Error::Connection(error.to_string()))?;
        Self::on(connection)
    }

    fn on(connection: Connection) -> Result<Self, Error> {
        in_time(&connection.clone(), || Self::read(connection))
    }

    fn read(connection: Connection) -> Result<Self, Error> {
        let failed = |error: &dyn std::fmt::Display| Error::Connection(error.to_string());
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|e| failed(&e))?;
        let manager = globals
            .bind::<ZwlrOutputManagerV1, _, _>(&queue.handle(), 1..=4, ())
            .map_err(|error| match error {
                BindError::NotPresent | BindError::UnsupportedVersion => {
                    Error::Unavailable(MANAGER)
                }
            })?;
        let mut state = State::default();
        while state.serial.is_none() && !state.finished {
            queue
                .blocking_dispatch(&mut state)
                .map_err(|e| failed(&e))?;
        }
        state.changed = false;
        let heads = state.snapshot();
        Ok(Self {
            connection,
            queue,
            manager,
            state,
            heads,
        })
    }

    /// The heads as of the last `done`.
    pub fn list(&self) -> &[Head] {
        &self.heads
    }

    /// The serial of the last `done`, which a configuration is made on.
    pub fn serial(&self) -> Option<u32> {
        self.state.serial
    }

    /// The socket, to wait on with the caller's loop before [`Outputs::dispatch`].
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.connection.as_fd()
    }

    /// Reads what the compositor sent, without blocking; whether the heads changed.
    pub fn dispatch(&mut self) -> Result<bool, Error> {
        let failed = |error: &dyn std::fmt::Display| Error::Connection(error.to_string());
        self.queue.flush().map_err(|e| failed(&e))?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(error))
                    if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(failed(&error)),
            }
        }
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| failed(&e))?;
        if self.state.finished {
            return Err(Error::Closed);
        }
        Ok(self.refresh())
    }

    /// Takes the heads of the last `done`; whether they changed.
    fn refresh(&mut self) -> bool {
        if !std::mem::take(&mut self.state.changed) {
            return false;
        }
        self.heads = self.state.snapshot();
        true
    }

    /// Sends `configuration` and waits for the compositor's answer. An error is one met before
    /// anything is sent, as for a configuration that does not name every current head, and only
    /// those; after that no answer is [`Outcome::Unanswered`], and the connection is over.
    pub fn apply(&mut self, configuration: &Configuration) -> Result<Outcome, Error> {
        let named = |name: &str| {
            configuration
                .heads
                .iter()
                .filter(|h| h.name == name)
                .count()
        };
        let every = self.state.heads.len() == configuration.heads.len()
            && self.state.heads.iter().all(|h| named(&h.head.name) == 1);
        if !every {
            return Err(Error::InvalidArgument(
                "a configuration names every current head once",
            ));
        }
        let serial = self.state.serial.ok_or(Error::Unavailable(MANAGER))?;
        let qh = self.queue.handle();
        let sent = self.manager.create_configuration(serial, &qh, ());
        for wanted in &configuration.heads {
            let Some(state) = self.state.heads.iter().find(|h| h.head.name == wanted.name) else {
                continue;
            };
            if !wanted.enabled {
                sent.disable_head(&state.proxy);
                continue;
            }
            let head = sent.enable_head(&state.proxy, &qh, ());
            if let Some((width, height, refresh)) = wanted.mode {
                let listed = state.modes.iter().find(|proxy| {
                    self.state.modes.iter().any(|m| {
                        &m.proxy == *proxy
                            && (m.mode.width, m.mode.height, m.mode.refresh)
                                == (width, height, refresh)
                    })
                });
                match listed {
                    Some(mode) => head.set_mode(mode),
                    None => head.set_custom_mode(width, height, refresh),
                }
            }
            head.set_position(wanted.x, wanted.y);
            head.set_transform(wanted.transform.wire());
            head.set_scale(wanted.scale);
            if let Some(on) = wanted.adaptive_sync.filter(|_| head.version() >= 4) {
                head.set_adaptive_sync(if on {
                    AdaptiveSyncState::Enabled
                } else {
                    AdaptiveSyncState::Disabled
                });
            }
        }
        self.state.outcome = None;
        in_time(&self.connection, || {
            sent.apply();
            while self.state.outcome.is_none() && !self.state.finished {
                if let Err(error) = self.queue.blocking_dispatch(&mut self.state) {
                    tracing::warn!(%error, "a display configuration was sent and not answered");
                    break;
                }
            }
            Ok(())
        })?;
        sent.destroy();
        self.refresh();
        Ok(self.state.outcome.take().unwrap_or(Outcome::Unanswered))
    }
}

impl Drop for Outputs {
    fn drop(&mut self) {
        self.manager.stop();
        let _flushed = self.connection.flush();
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputManagerV1,
        event: zwlr_output_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_manager_v1::Event::Head { head } => state.heads.push(HeadState {
                proxy: head,
                head: Head {
                    name: String::new(),
                    description: String::new(),
                    make: String::new(),
                    model: String::new(),
                    serial: String::new(),
                    enabled: false,
                    modes: Vec::new(),
                    current: None,
                    x: 0,
                    y: 0,
                    scale: 1.0,
                    transform: Transform::Normal,
                    adaptive_sync: None,
                },
                modes: Vec::new(),
                current: None,
            }),
            zwlr_output_manager_v1::Event::Done { serial } => {
                state.serial = Some(serial);
                state.changed = true;
            }
            zwlr_output_manager_v1::Event::Finished => state.finished = true,
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputManagerV1, [
        zwlr_output_manager_v1::EVT_HEAD_OPCODE => (ZwlrOutputHeadV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputHeadV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputHeadV1,
        event: zwlr_output_head_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_head_v1::Event;
        if let Event::Finished = event {
            state.heads.retain(|head| &head.proxy != proxy);
            if proxy.version() >= 3 {
                proxy.release();
            }
            return;
        }
        if let Event::Mode { mode } = &event {
            state.modes.push(ModeState {
                proxy: mode.clone(),
                mode: Mode {
                    width: 0,
                    height: 0,
                    refresh: 0,
                    preferred: false,
                },
            });
        }
        let Some(head) = state.head(proxy) else {
            return;
        };
        match event {
            Event::Name { name } => head.head.name = name,
            Event::Description { description } => head.head.description = description,
            Event::Make { make } => head.head.make = make,
            Event::Model { model } => head.head.model = model,
            Event::SerialNumber { serial_number } => head.head.serial = serial_number,
            Event::Enabled { enabled } => head.head.enabled = enabled != 0,
            Event::Mode { mode } => head.modes.push(mode),
            Event::CurrentMode { mode } => head.current = Some(mode),
            Event::Position { x, y } => (head.head.x, head.head.y) = (x, y),
            Event::Scale { scale } => head.head.scale = scale,
            Event::Transform {
                transform: WEnum::Value(transform),
            } => {
                head.head.transform =
                    Transform::from_number(transform.into()).unwrap_or(Transform::Normal)
            }
            Event::AdaptiveSync {
                state: WEnum::Value(sync),
            } => head.head.adaptive_sync = Some(sync == AdaptiveSyncState::Enabled),
            _ => {}
        }
    }

    event_created_child!(State, ZwlrOutputHeadV1, [
        zwlr_output_head_v1::EVT_MODE_OPCODE => (ZwlrOutputModeV1, ()),
    ]);
}

impl Dispatch<ZwlrOutputModeV1, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwlrOutputModeV1,
        event: zwlr_output_mode_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_output_mode_v1::Event;
        if let Event::Finished = event {
            state.modes.retain(|mode| &mode.proxy != proxy);
            for head in &mut state.heads {
                head.modes.retain(|mode| mode != proxy);
                if head.current.as_ref() == Some(proxy) {
                    head.current = None;
                }
            }
            if proxy.version() >= 3 {
                proxy.release();
            }
            return;
        }
        let Some(mode) = state.mode(proxy) else {
            return;
        };
        match event {
            Event::Size { width, height } => (mode.mode.width, mode.mode.height) = (width, height),
            Event::Refresh { refresh } => mode.mode.refresh = refresh,
            Event::Preferred => mode.mode.preferred = true,
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrOutputConfigurationV1,
        event: zwlr_output_configuration_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.outcome = match event {
            zwlr_output_configuration_v1::Event::Succeeded => Some(Outcome::Applied),
            zwlr_output_configuration_v1::Event::Failed => Some(Outcome::Failed),
            zwlr_output_configuration_v1::Event::Cancelled => Some(Outcome::Cancelled),
            _ => return,
        };
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrOutputConfigurationHeadV1,
        _: <ZwlrOutputConfigurationHeadV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
