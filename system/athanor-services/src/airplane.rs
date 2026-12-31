//! Airplane mode, which athanor-osd alone carries out, for its key and for the bar's switch
//! (doc_osd.md OD4, OD6), and Bluetooth's way out of it.
//!
//! The network model switches Wi-Fi and mobile broadband. Bluetooth goes off by the kernel's soft
//! block of each adapter that is on, and comes back when the block is lifted. An adapter that was
//! off is not blocked, so it stays off. The kernel holds the blocks, and systemd-rfkill keeps them
//! over a restart of the computer: nothing is remembered here.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::future::Future;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{spawn_blocking, JoinHandle};
use tokio::time::{timeout, timeout_at};
use zbus::fdo::{self, DBusProxy};
use zbus::names::BusName;
use zbus::Connection;

use crate::bluetooth::{has_input, ADAPTER, BLUEZ};
use crate::mirror::TIMEOUT;
use crate::network::{failure, no_answer, NetworkCommand, NetworkState};
use crate::props::{self, Objects, OBJECT_MANAGER};
use crate::rfkill::{Event, Radios, DEVICE, EVENT_SIZE, OP_CHANGE, OP_CHANGE_ALL, TYPE_BLUETOOTH};
use crate::runtime::{Bus, Buses};

/// How long a request may take before its caller hears an error.
const DEADLINE: Duration = Duration::from_secs(15);
/// How long after it was asked for a request is answered at the latest: the ones before it take
/// of this time too.
pub const LATEST: Duration = Duration::from_secs(19);
/// A request with less time left is not begun, as it would stop halfway. Below what one request
/// that took its whole [`DEADLINE`] leaves to the next.
const LEAST: Duration = Duration::from_secs(3);
/// The requests that wait at most while a radio does not answer.
const QUEUE: usize = 4;
/// The kernel's radios, each a link to its place among the devices.
const CLASS: &str = "/sys/class/rfkill";

/// What is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    /// Airplane mode, on or off.
    Airplane(bool),
    /// The soft block of Bluetooth goes, and airplane mode stays as it is: the person switched
    /// Bluetooth on.
    UnblockBluetooth,
}

/// Why a request was not carried out in full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Something else than Bluetooth, or it too: the network model's state tells whether airplane
    /// mode is on.
    Refused(String),
    /// Airplane mode is as asked for, and only Bluetooth did not follow it, or did not say so in
    /// time.
    OnlyBluetooth(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Failure::Refused(why) | Failure::OnlyBluetooth(why)) = self;
        f.write_str(why)
    }
}

/// When it was asked for, what, and where the outcome goes.
pub type Request = ((Instant, Switch), oneshot::Sender<Result<(), Failure>>);

/// Starts airplane mode over the network model's `states` and `commands`. Requests run one at a
/// time, in their order, so the last one wins that the channel had room for.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
    states: watch::Receiver<Option<NetworkState>>,
    commands: mpsc::UnboundedSender<NetworkCommand>,
) -> mpsc::Sender<Request> {
    let (requests, rx) = mpsc::channel(QUEUE);
    let airplane = Airplane {
        buses,
        states,
        commands,
        open,
        class: CLASS.into(),
        writing: None,
    };
    handle.spawn(airplane.run(rx));
    requests
}

/// The device, for one request. `O_CLOEXEC` is std's own default, and `O_NONBLOCK` tells the end
/// of the events that wait.
fn open() -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(DEVICE)
}

/// `O` opens the device: a test plays the kernel.
struct Airplane<O> {
    buses: Buses,
    states: watch::Receiver<Option<NetworkState>>,
    commands: mpsc::UnboundedSender<NetworkCommand>,
    open: O,
    class: PathBuf,
    /// The last work on the device, which nothing can cancel, also once its request ran out of
    /// time.
    writing: Option<JoinHandle<()>>,
}

impl<O, D> Airplane<O>
where
    O: Fn() -> io::Result<D> + Clone + Send + 'static,
    D: Read + Write + 'static,
{
    async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        while let Some(((asked, switch), answer)) = requests.recv().await {
            let outcome = self.answer(asked, switch).await;
            if let Err(error) = &outcome {
                tracing::warn!(%error, ?switch, "the radios were not switched as asked");
            }
            // A caller that is gone asks for nothing more.
            answer.send(outcome).ok();
        }
    }

    async fn answer(&mut self, asked: Instant, switch: Switch) -> Result<(), Failure> {
        let left = || LATEST.saturating_sub(asked.elapsed()).min(DEADLINE);
        // A block that lands late would undo this request.
        let free = match &mut self.writing {
            Some(writing) => timeout(left(), writing).await.is_ok(),
            None => true,
        };
        if free {
            self.writing = None;
        }
        if !free || left() < LEAST {
            let busy = "the radios were busy for too long";
            return Err(Failure::Refused(busy.to_owned()));
        }
        let now = tokio::time::Instant::now();
        let end = now.checked_add(left()).unwrap_or(now);
        self.carry_out(switch, end).await
    }

    /// Each radio has until `end`, so that one that does not answer is told from the others.
    async fn carry_out(
        &mut self,
        switch: Switch,
        end: tokio::time::Instant,
    ) -> Result<(), Failure> {
        match switch {
            Switch::Airplane(true) => {
                // Bluetooth after it: there is no airplane mode when NetworkManager refuses it.
                let network = within(end, self.network(true)).await;
                network.map_err(Failure::Refused)?;
                let bluetooth = within(end, self.block_bluetooth()).await;
                bluetooth.map_err(Failure::OnlyBluetooth)
            }
            Switch::Airplane(false) => {
                // Together: a device that does not answer holds no other radio back.
                let bluetooth = within(end, self.device(unblock));
                match tokio::join!(bluetooth, within(end, self.network(false))) {
                    (Err(why), Ok(())) => Err(Failure::OnlyBluetooth(why)),
                    (bluetooth, network) => {
                        all([bluetooth, network].into_iter().filter_map(Result::err))
                            .map_err(Failure::Refused)
                    }
                }
            }
            Switch::UnblockBluetooth => {
                let bluetooth = within(end, self.device(unblock)).await;
                bluetooth.map_err(Failure::Refused)
            }
        }
    }

    async fn block_bluetooth(&mut self) -> Result<(), String> {
        let Some(objects) = self.bluez().await? else {
            return Ok(());
        };
        let class = self.class.clone();
        self.device(move |device| block(device, &class, &objects))
            .await
    }

    /// Waits for the commands sent before to end: their refusals are in the state by then.
    async fn network_free(&self) -> Result<(), String> {
        let (answer, ended) = oneshot::channel();
        // A model that stopped drops the question, and so does one without the bus.
        self.commands
            .send(NetworkCommand::Details("/".to_owned(), answer))
            .ok();
        let ended = ended.await.map(|_| ());
        ended.map_err(|_| "NetworkManager stopped".to_owned())
    }

    async fn network(&mut self, on: bool) -> Result<(), String> {
        let lost = || "NetworkManager stopped".to_owned();
        let known = timeout(TIMEOUT, self.states.wait_for(Option::is_some))
            .await
            .is_ok_and(|state| state.is_ok());
        if !known {
            return Err("NetworkManager is not running".to_owned());
        }
        // A command of a request that ran out of time may still be under way.
        self.network_free().await?;
        let refused = self.states.borrow().as_ref().map(|state| state.refused);
        self.commands.send(NetworkCommand::Airplane(on)).ok();
        self.network_free().await?;
        let reached = self.states.wait_for(|state| {
            state
                .as_ref()
                .is_none_or(|state| Some(state.refused) != refused || state.airplane == on)
        });
        let state = timeout(TIMEOUT, reached)
            .await
            .map_err(|_| "NetworkManager did not switch the radios in time".to_owned())?
            .map_err(|_| lost())?;
        match state.as_ref() {
            None => Err(lost()),
            Some(state) if Some(state.refused) != refused => {
                Err("NetworkManager refused to switch a radio".to_owned())
            }
            Some(_) => Ok(()),
        }
    }

    /// BlueZ's objects; `None` where it does not run, so there is no Bluetooth to switch.
    async fn bluez(&self) -> Result<Option<Objects>, String> {
        let read = async { objects(&self.buses.connection(Bus::System).await?).await };
        no_answer(timeout(TIMEOUT, read).await).map_err(|error| format!("BlueZ: {error}"))
    }

    /// Starts `work` on the device, off the runtime's thread: the kernel switches a radio before a
    /// write returns. A computer without the device has no radio to switch. An outcome that no one
    /// awaits any more goes to the log.
    fn device(
        &mut self,
        work: impl FnOnce(D) -> Result<(), String> + Send + 'static,
    ) -> impl Future<Output = Result<(), String>> {
        let open = self.open.clone();
        let (answer, answered) = oneshot::channel();
        self.writing = Some(spawn_blocking(move || {
            let outcome = match open() {
                Ok(device) => work(device),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(format!("{DEVICE}: {error}")),
            };
            match answer.send(outcome) {
                Ok(()) => {}
                Err(Ok(())) => tracing::info!("the radios were switched after its request ended"),
                Err(Err(error)) => {
                    tracing::warn!(%error, "the radios were not switched, after its request ended");
                }
            }
        }));
        async {
            let stopped = |_| Err(format!("{DEVICE}: the work on it stopped"));
            answered.await.unwrap_or_else(stopped)
        }
    }
}

async fn within(
    end: tokio::time::Instant,
    work: impl Future<Output = Result<(), String>>,
) -> Result<(), String> {
    timeout_at(end, work)
        .await
        .unwrap_or_else(|_| Err("the radios did not answer in time".to_owned()))
}

async fn objects(connection: &Connection) -> zbus::Result<Option<Objects>> {
    let dbus = DBusProxy::new(connection).await?;
    // Its owner, so that no call starts it.
    let owner = match dbus.get_name_owner(BusName::try_from(BLUEZ)?).await {
        Ok(owner) => owner.to_string(),
        Err(fdo::Error::NameHasNoOwner(_)) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let reply = connection
        .call_method(
            Some(&*owner),
            "/",
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
        .await?;
    let objects = props::managed_objects(&reply)
        .ok_or_else(|| failure("the objects had an unexpected type"))?;
    Ok(Some(objects))
}

/// The adapters that airplane mode switches off, each with the command that does, or `None` when
/// the kernel has no radio of its name among `radios`. They are the ones that are on, that BlueZ is
/// still switching on, or that it is about to, as it holds for blocked one that the kernel no
/// longer blocks; but for those a keyboard or a mouse is connected through: the person may have no
/// other to leave airplane mode with.
fn to_block<'a>(
    objects: &'a Objects,
    radios: &BTreeMap<String, Event>,
) -> Vec<(&'a str, Option<Event>)> {
    let name = |path: &'a str| path.rsplit('/').next().unwrap_or(path);
    let free = |path| {
        radios
            .get(name(path))
            .is_some_and(|radio| !radio.soft && !radio.hard)
    };
    objects
        .iter()
        .filter(|(path, interfaces)| {
            interfaces.get(ADAPTER).is_some_and(|adapter| {
                props::get_bool(adapter, "Powered") == Some(true)
                    || match props::get_str(adapter, "PowerState") {
                        Some("off-enabling") => true,
                        Some("off-blocked") => free(path),
                        _ => false,
                    }
            }) && !has_input(objects, path)
        })
        .map(|(path, _)| {
            let name = name(path);
            let command = radios.get(name).map(|radio| Event {
                idx: radio.idx,
                kind: TYPE_BLUETOOTH,
                op: OP_CHANGE,
                soft: true,
                hard: false,
            });
            (name, command)
        })
        .collect()
}

/// The Bluetooth radios among `radios`, by the names of their adapters.
fn named(class: &Path, radios: &Radios) -> BTreeMap<String, Event> {
    let mut names = BTreeMap::new();
    for radio in radios.of(TYPE_BLUETOOTH) {
        match name(class, radio.idx) {
            Ok(name) => {
                names.insert(name, *radio);
            }
            // [`block`] says so of an adapter that it has to block.
            Err(error) => tracing::warn!(%error, idx = radio.idx, "a Bluetooth radio has no name"),
        }
    }
    names
}

/// Blocks the adapters of [`to_block`], and reads back whether each one is, by its name: one that
/// registered again meanwhile has another radio, without the block. So may one that is new.
fn block(mut device: impl Read + Write, class: &Path, objects: &Objects) -> Result<(), String> {
    let mut radios = Radios::default();
    read(&mut device, &mut radios)?;
    let before: Vec<u32> = radios.of(TYPE_BLUETOOTH).map(|radio| radio.idx).collect();
    let commands = to_block(objects, &named(class, &radios));
    let mut errors = Vec::new();
    for (adapter, command) in &commands {
        match command {
            Some(command) => errors.extend(write(&mut device, *command).err()),
            None => errors.push(format!("{adapter} has no radio to block")),
        }
    }
    read(&mut device, &mut radios)?;
    let names = named(class, &radios);
    for (adapter, command) in &commands {
        if command.is_some() && !names.get(*adapter).is_some_and(|radio| radio.soft) {
            errors.push(format!("{adapter} is not blocked"));
        }
    }
    let mut came = radios
        .of(TYPE_BLUETOOTH)
        .filter(|radio| !before.contains(&radio.idx));
    if came.any(|radio| !radio.soft) {
        errors.push("a Bluetooth adapter came meanwhile, and is not blocked".to_owned());
    }
    all(errors)
}

/// Lifts the soft block of every Bluetooth radio, whoever set it, and of those that come later,
/// and reads back whether it went. BlueZ then powers the adapters itself. A hardware switch that
/// keeps one off is the person's, and no error.
fn unblock(mut device: impl Read + Write) -> Result<(), String> {
    let mut radios = Radios::default();
    read(&mut device, &mut radios)?;
    write(
        &mut device,
        Event {
            idx: 0,
            kind: TYPE_BLUETOOTH,
            op: OP_CHANGE_ALL,
            soft: false,
            hard: false,
        },
    )?;
    read(&mut device, &mut radios)?;
    if radios.of(TYPE_BLUETOOTH).any(|radio| radio.soft) {
        return Err("Bluetooth is still blocked".to_owned());
    }
    Ok(())
}

/// The adapter of a radio, `hci0` in `…/bluetooth/hci0/rfkill1`.
fn name(class: &Path, idx: u32) -> io::Result<String> {
    let link = std::fs::read_link(class.join(format!("rfkill{idx}")))?;
    let adapter = link.parent().and_then(Path::file_name);
    adapter
        .map(|adapter| adapter.to_string_lossy().into_owned())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "a link to no adapter"))
}

/// Applies every event that waits. The kernel queues one of each radio as the device is opened,
/// and one of each change; a write that changed nothing brings none, and no error either.
fn read(device: &mut impl Read, radios: &mut Radios) -> Result<(), String> {
    let mut bytes = [0; EVENT_SIZE];
    loop {
        match device.read(&mut bytes) {
            Ok(EVENT_SIZE) => radios.apply(Event::decode(bytes)),
            Ok(read) => return Err(format!("{DEVICE}: an event of {read} bytes")),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("{DEVICE}: {error}")),
        }
    }
}

fn write(device: &mut impl Write, command: Event) -> Result<(), String> {
    device
        .write_all(&command.encode())
        .map_err(|error| format!("{DEVICE}: {error}"))
}

/// One outcome of several.
fn all(errors: impl IntoIterator<Item = String>) -> Result<(), String> {
    let errors: Vec<_> = errors.into_iter().collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::{env, fs, process};

    use zbus::{ObjectPath, OwnedObjectPath, Variant};

    use super::*;
    use crate::bluetooth::DEVICE as BLUEZ_DEVICE;
    use crate::network::{self, ConnectionInfo, NM, NM_PATH, NM_ROOT};
    use crate::props::Interfaces;
    use crate::rfkill::{block_all, OP_ADD, OP_DEL, TYPE_ALL};
    use crate::testbus::{TestBus, WAIT};

    const WIFI: usize = 0;
    const WWAN: usize = 1;
    /// The kernel's radios of the two Bluetooth adapters; between them comes no other.
    const BLUETOOTH: usize = 2;
    /// `RFKILL_TYPE_WLAN`, `RFKILL_TYPE_WWAN`, and Bluetooth twice.
    const KINDS: [u8; 4] = [1, 5, TYPE_BLUETOOTH, TYPE_BLUETOOTH];
    const NAMES: [&str; 4] = ["phy0", "wwan0", "hci0", "hci1"];
    /// The index of the first radio: an index is not a place in a list.
    const FIRST: u32 = 7;
    /// The index of a radio that left and came back: the kernel gives none twice.
    const RENEWED: u32 = 20;
    const ADAPTERS: [&str; 2] = ["/org/bluez/hci0", "/org/bluez/hci1"];

    /// The radios of one computer, by the rules of the services that share them: the kernel
    /// blocks a radio, NetworkManager remembers what it was told, and BlueZ powers its adapters.
    struct Radios {
        /// The index of each radio; `None` while it is away.
        idx: [Option<u32>; 4],
        /// The kernel's soft block of each radio.
        blocked: [bool; 4],
        /// The hardware switch of Bluetooth.
        hard: bool,
        /// What NetworkManager was last told of Wi-Fi and of mobile broadband.
        wanted: [bool; 2],
        /// BlueZ's adapters.
        powered: [bool; 2],
        /// The property whose writes NetworkManager refuses.
        refuse: Option<&'static str>,
        /// The radio whose block a write does not change: the kernel says nothing of it.
        stuck: Option<usize>,
        /// The radio that leaves just before the next write, and the soft block it has as it
        /// comes back, if it does.
        renew: Option<(usize, Option<bool>)>,
        /// Why the device does not open.
        closed: Option<io::ErrorKind>,
        /// The next write to the device lasts until this says so.
        hold: Option<std::sync::mpsc::Receiver<()>>,
        /// The writes to the device.
        writes: usize,
    }

    impl Radios {
        /// Every radio on, but the second Bluetooth adapter, which the person switched off.
        fn on() -> Radios {
            Radios {
                idx: [0, 1, 2, 3].map(|at| Some(FIRST + at)),
                blocked: [false; 4],
                hard: false,
                wanted: [true; 2],
                powered: [true, false],
                refuse: None,
                stuck: None,
                renew: None,
                closed: None,
                hold: None,
                writes: 0,
            }
        }

        /// `WirelessEnabled` and `WwanEnabled` as NetworkManager reads them: what it was told,
        /// unless the kernel blocks the kind (`_rfkill_radio_state_get_enabled`,
        /// src/core/nm-manager.c). A block that another program sets or lifts never changes what
        /// NetworkManager was told (`_rfkill_update_one_type`).
        fn enabled(&self, kind: usize) -> bool {
            self.wanted[kind] && !self.blocked[kind]
        }

        /// A write of either: NetworkManager keeps it, and sets the kernel's block of that kind
        /// when what it read before was the opposite (`_rfkill_update_from_user`).
        fn tell(&mut self, kind: usize, on: bool) {
            let before = self.enabled(kind);
            self.wanted[kind] = on;
            if before != on {
                self.blocked[kind] = !on;
            }
        }

        fn event(&self, at: usize, op: u8) -> Option<Event> {
            Some(Event {
                idx: self.idx[at]?,
                kind: KINDS[at],
                op,
                soft: self.blocked[at],
                hard: self.hard && KINDS[at] == TYPE_BLUETOOTH,
            })
        }

        /// The radio of `renew` leaves, and may come back.
        fn renewed(&mut self) -> Vec<Event> {
            let Some((at, back)) = self.renew.take() else {
                return Vec::new();
            };
            let mut events = Vec::from_iter(self.event(at, OP_DEL));
            self.idx[at] = back.map(|_| RENEWED);
            self.blocked[at] = back == Some(true);
            events.extend(self.event(at, OP_ADD));
            events
        }

        /// A write to the device (`rfkill_fop_write`, net/rfkill/core.c), and the events it
        /// brings: one of each radio that changed. BlueZ powers an adapter whose block is lifted
        /// (`btd_adapter_restore_powered`, src/adapter.c), and hears nothing of one whose block
        /// did not change.
        fn command(&mut self, command: Event) -> Vec<Event> {
            self.writes += 1;
            let mut changed = Vec::new();
            for (at, kind) in KINDS.into_iter().enumerate() {
                let meant = match command.op {
                    OP_CHANGE_ALL => command.kind == TYPE_ALL || command.kind == kind,
                    OP_CHANGE => self.idx[at] == Some(command.idx) && command.kind == kind,
                    op => panic!("the kernel takes no {op}"),
                };
                let there = self.idx[at].is_some() && self.stuck != Some(at);
                if !meant || !there || self.blocked[at] == command.soft {
                    continue;
                }
                self.blocked[at] = command.soft;
                if at >= BLUETOOTH {
                    self.powered[at - BLUETOOTH] = !command.soft && !self.hard;
                }
                changed.extend(self.event(at, OP_CHANGE));
            }
            changed
        }

        /// Wi-Fi, mobile broadband and the first adapter, as they work.
        fn working(&self) -> [bool; 3] {
            [self.enabled(WIFI), self.enabled(WWAN), self.powered[0]]
        }

        fn refused(&self, property: &str) -> zbus::fdo::Result<()> {
            if self.refuse == Some(property) {
                return Err(zbus::fdo::Error::AccessDenied("refused".into()));
            }
            Ok(())
        }
    }

    type Shared = Arc<Mutex<Radios>>;

    /// The device as one request opens it.
    struct FakeRfkill {
        radios: Shared,
        events: VecDeque<Event>,
    }

    impl FakeRfkill {
        fn open(radios: &Shared) -> io::Result<FakeRfkill> {
            let known = radios.lock().unwrap();
            if let Some(kind) = known.closed {
                return Err(kind.into());
            }
            let radios_there = (0..KINDS.len()).filter_map(|at| known.event(at, OP_ADD));
            let events = radios_there.collect();
            Ok(FakeRfkill {
                radios: radios.clone(),
                events,
            })
        }
    }

    impl Read for FakeRfkill {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let event = self.events.pop_front().ok_or(io::ErrorKind::WouldBlock)?;
            bytes[..EVENT_SIZE].copy_from_slice(&event.encode());
            Ok(EVENT_SIZE)
        }
    }

    impl Write for FakeRfkill {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let command = Event::decode(bytes.try_into().expect("one whole event"));
            let hold = self.radios.lock().unwrap().hold.take();
            if let Some(hold) = hold {
                hold.recv().expect("the test releases it");
            }
            let mut radios = self.radios.lock().unwrap();
            self.events.extend(radios.renewed());
            self.events.extend(radios.command(command));
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct FakeManager(Shared);

    #[zbus::interface(name = "org.freedesktop.NetworkManager")]
    impl FakeManager {
        #[zbus(property)]
        fn wireless_enabled(&self) -> bool {
            self.0.lock().unwrap().enabled(WIFI)
        }
        #[zbus(property)]
        fn set_wireless_enabled(&mut self, on: bool) -> zbus::fdo::Result<()> {
            let mut radios = self.0.lock().unwrap();
            radios.refused("WirelessEnabled")?;
            radios.tell(WIFI, on);
            Ok(())
        }
        #[zbus(property)]
        fn wwan_enabled(&self) -> bool {
            self.0.lock().unwrap().enabled(WWAN)
        }
        #[zbus(property)]
        fn set_wwan_enabled(&mut self, on: bool) -> zbus::fdo::Result<()> {
            let mut radios = self.0.lock().unwrap();
            radios.refused("WwanEnabled")?;
            radios.tell(WWAN, on);
            Ok(())
        }
    }

    struct FakeAdapter {
        at: usize,
        radios: Shared,
    }

    #[zbus::interface(name = "org.bluez.Adapter1")]
    impl FakeAdapter {
        #[zbus(property)]
        fn powered(&self) -> bool {
            self.radios.lock().unwrap().powered[self.at]
        }
    }

    /// A BlueZ that owns its name and never answers.
    struct MuteBluez;

    #[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
    impl MuteBluez {
        async fn get_managed_objects(&self) -> HashMap<OwnedObjectPath, Interfaces> {
            std::future::pending().await
        }
    }

    async fn network_manager(bus: &TestBus, radios: &Shared) -> Connection {
        bus.builder()
            .serve_at(NM_ROOT, zbus::fdo::ObjectManager)
            .serve_at(NM_PATH, FakeManager(radios.clone()))
            .name(NM)
            .build()
            .await
            .expect("NetworkManager")
    }

    async fn bluez(bus: &TestBus, radios: &Shared) -> Connection {
        let adapter = |at: usize| FakeAdapter {
            at,
            radios: radios.clone(),
        };
        bus.builder()
            .serve_at("/", zbus::fdo::ObjectManager)
            .serve_at(ADAPTERS[0], adapter(0))
            .serve_at(ADAPTERS[1], adapter(1))
            .name(BLUEZ)
            .build()
            .await
            .expect("BlueZ")
    }

    /// The kernel's links of one test, removed at its end.
    struct Class(PathBuf);

    impl Class {
        fn new() -> Class {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let class = Class(env::temp_dir().join(format!(
                "athanor-airplane-{}-{}",
                process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            )));
            fs::create_dir_all(&class.0).expect("mkdir");
            for (idx, name) in (FIRST..).zip(NAMES) {
                class.add(idx, name);
            }
            class
        }

        fn add(&self, idx: u32, name: &str) {
            let device = format!("../../devices/pci0000:00/{name}/rfkill{idx}");
            symlink(device, self.link(idx)).expect("a link");
        }

        fn link(&self, idx: u32) -> PathBuf {
            self.0.join(format!("rfkill{idx}"))
        }
    }

    impl Drop for Class {
        fn drop(&mut self) {
            // Teardown: a directory already gone is fine.
            fs::remove_dir_all(&self.0).ok();
        }
    }

    /// Airplane mode over `states` and `commands`, with the device of `radios`.
    fn start(
        buses: Buses,
        states: watch::Receiver<Option<NetworkState>>,
        commands: mpsc::UnboundedSender<NetworkCommand>,
        radios: &Shared,
        class: &Class,
    ) -> mpsc::Sender<Request> {
        let (requests, rx) = mpsc::channel(QUEUE);
        let radios = radios.clone();
        let airplane = Airplane {
            buses,
            states,
            commands,
            open: move || FakeRfkill::open(&radios),
            class: class.0.clone(),
            writing: None,
        };
        tokio::spawn(airplane.run(rx));
        requests
    }

    /// The program: the network model and airplane mode over it, on a bus with NetworkManager
    /// and BlueZ unless one is absent.
    struct Rig {
        nm: Option<Connection>,
        _bluez: Option<Connection>,
        radios: Shared,
        class: Class,
        states: watch::Receiver<Option<NetworkState>>,
        requests: mpsc::Sender<Request>,
        _bus: TestBus,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Without {
        Nothing,
        NetworkManager,
        Bluez,
        /// It owns its name and does not answer.
        BluezAnswer,
    }

    async fn rig(without: Without) -> Rig {
        let bus = TestBus::start();
        let radios = Arc::new(Mutex::new(Radios::on()));
        let mut nm = None;
        if without != Without::NetworkManager {
            nm = Some(network_manager(&bus, &radios).await);
        }
        let adapters = match without {
            Without::Bluez => None,
            Without::BluezAnswer => {
                let mute = bus.builder().serve_at("/", MuteBluez).name(BLUEZ);
                Some(mute.build().await.expect("BlueZ"))
            }
            _ => Some(bluez(&bus, &radios).await),
        };
        let buses = Buses::at(Handle::current(), &bus.address);
        let (states, commands) = network::spawn(&Handle::current(), buses.clone());
        let class = Class::new();
        Rig {
            nm,
            _bluez: adapters,
            requests: start(buses, states.clone(), commands, &radios, &class),
            radios,
            class,
            states,
            _bus: bus,
        }
    }

    /// Why airplane mode is not as asked for.
    fn refused(outcome: Result<(), Failure>) -> String {
        match outcome {
            Err(Failure::Refused(why)) => why,
            other => panic!("not refused: {other:?}"),
        }
    }

    /// Why Bluetooth did not follow, while airplane mode is as asked for.
    fn only_bluetooth(outcome: Result<(), Failure>) -> String {
        match outcome {
            Err(Failure::OnlyBluetooth(why)) => why,
            other => panic!("not Bluetooth alone: {other:?}"),
        }
    }

    impl Rig {
        async fn state(&mut self, wanted: impl Fn(&NetworkState) -> bool) {
            let reached = self
                .states
                .wait_for(|state| state.as_ref().is_some_and(&wanted));
            timeout(WAIT, reached)
                .await
                .expect("the state in time")
                .expect("the model is running");
        }

        async fn ask(&self, switch: Switch) -> oneshot::Receiver<Result<(), Failure>> {
            let (answer, answered) = oneshot::channel();
            let asked = self.requests.send(((Instant::now(), switch), answer)).await;
            asked.expect("airplane mode is running");
            answered
        }

        async fn asked(&self, switch: Switch) -> Result<(), Failure> {
            timeout(WAIT, self.ask(switch).await)
                .await
                .expect("answered in time")
                .expect("answered")
        }

        /// The key or the bar's switch, and what its caller hears.
        async fn switch(&self, on: bool) -> Result<(), Failure> {
            self.asked(Switch::Airplane(on)).await
        }

        /// The control center's tile, one write for every radio, and what NetworkManager says of
        /// it.
        async fn tile(&self, on: bool) {
            self.radios.lock().unwrap().command(block_all(on));
            let object = self
                .nm
                .as_ref()
                .expect("NetworkManager")
                .object_server()
                .interface::<_, FakeManager>(NM_PATH)
                .await
                .expect("manager object");
            let manager = object.get().await;
            let emitter = object.signal_emitter();
            let said = manager.wireless_enabled_changed(emitter).await;
            said.expect("PropertiesChanged");
            let said = manager.wwan_enabled_changed(emitter).await;
            said.expect("PropertiesChanged");
        }

        fn refuse(&self, property: Option<&'static str>) {
            self.radios.lock().unwrap().refuse = property;
        }

        /// The person switches the adapters by hand.
        fn power(&self, powered: [bool; 2]) {
            self.radios.lock().unwrap().powered = powered;
        }

        fn working(&self) -> [bool; 3] {
            self.radios.lock().unwrap().working()
        }

        fn powered(&self) -> [bool; 2] {
            self.radios.lock().unwrap().powered
        }

        fn blocked(&self) -> [bool; 4] {
            self.radios.lock().unwrap().blocked
        }
    }

    fn add(objects: &mut Objects, path: &str, interface: &str, entries: Vec<(&str, Variant<'_>)>) {
        let props = entries.into_iter().map(|(name, value)| {
            let value = value.try_to_owned().expect("owned value");
            (name.to_owned(), value)
        });
        objects
            .entry(path.to_owned())
            .or_default()
            .insert(interface.to_owned(), props.collect());
    }

    fn adapter(objects: &mut Objects, path: &str, powered: bool, state: &str) {
        let entries = vec![
            ("Powered", Variant::from(powered)),
            ("PowerState", Variant::from(state)),
        ];
        add(objects, path, ADAPTER, entries);
    }

    /// The kernel's Bluetooth radios by name, none of them blocked.
    fn named(names: &[(&str, u32)]) -> BTreeMap<String, Event> {
        let radio = |idx| Event {
            idx,
            kind: TYPE_BLUETOOTH,
            op: OP_ADD,
            soft: false,
            hard: false,
        };
        names
            .iter()
            .map(|(name, idx)| ((*name).to_owned(), radio(*idx)))
            .collect()
    }

    fn soft_block(idx: u32) -> Option<Event> {
        Some(Event {
            idx,
            kind: TYPE_BLUETOOTH,
            op: OP_CHANGE,
            soft: true,
            hard: false,
        })
    }

    #[test]
    fn the_adapters_that_are_on_or_going_on_are_blocked() {
        let mut objects = Objects::new();
        adapter(&mut objects, "/org/bluez/hci0", true, "on");
        adapter(&mut objects, "/org/bluez/hci1", false, "off");
        adapter(&mut objects, "/org/bluez/hci2", false, "off-enabling");
        let radios = named(&[("hci0", 4), ("hci1", 1), ("hci2", 9)]);
        assert_eq!(
            to_block(&objects, &radios),
            [("hci0", soft_block(4)), ("hci2", soft_block(9))]
        );
    }

    /// Airplane mode asked for again right after it was left: BlueZ has not read yet that the
    /// block went, and would then switch the adapter on.
    #[test]
    fn an_adapter_that_bluez_still_holds_for_blocked_is_blocked_once_the_kernel_freed_it() {
        let mut objects = Objects::new();
        adapter(&mut objects, "/org/bluez/hci0", false, "off-blocked");
        for (soft, hard, taken) in [
            (false, false, vec![("hci0", soft_block(2))]),
            (true, false, vec![]),
            (false, true, vec![]),
        ] {
            let mut radios = named(&[("hci0", 2)]);
            let radio = radios.get_mut("hci0").expect("the radio");
            (radio.soft, radio.hard) = (soft, hard);
            assert_eq!(to_block(&objects, &radios), taken, "{soft} {hard}");
        }
    }

    #[test]
    fn an_adapter_without_a_radio_of_its_name_is_told_apart() {
        let mut objects = Objects::new();
        adapter(&mut objects, "/org/bluez/hci0", true, "on");
        adapter(&mut objects, "/org/bluez/hci1", true, "on");
        assert_eq!(
            to_block(&objects, &named(&[("hci1", 3)])),
            [("hci0", None), ("hci1", soft_block(3))]
        );
    }

    /// The person may have no other keyboard or mouse to leave airplane mode with.
    #[test]
    fn a_connected_keyboard_or_mouse_keeps_its_adapter_on() {
        const HID: &str = "00001124-0000-1000-8000-00805f9b34fb";
        const HID_LOW_ENERGY: &str = "00001812-0000-1000-8000-00805f9b34fb";
        const HEADSET: &str = "0000111e-0000-1000-8000-00805f9b34fb";
        for (connected, icon, service, stays) in [
            (true, "input-keyboard", HID, true),
            (true, "input-mouse", HID_LOW_ENERGY, true),
            // BlueZ has no icon for a keyboard with a touchpad.
            (true, "", HID, true),
            (true, "unknown", HID_LOW_ENERGY, true),
            (false, "input-keyboard", HID, false),
            (true, "input-gaming", HID, false),
            (true, "audio-headset", HEADSET, false),
            (true, "", HEADSET, false),
        ] {
            let mut objects = Objects::new();
            adapter(&mut objects, ADAPTERS[0], true, "on");
            adapter(&mut objects, ADAPTERS[1], true, "on");
            let on = ObjectPath::try_from(ADAPTERS[0]).expect("path");
            let entries = vec![
                ("Adapter", Variant::from(on)),
                ("Connected", Variant::from(connected)),
                ("Icon", Variant::from(icon)),
                ("UUIDs", Variant::from(vec![service])),
            ];
            add(
                &mut objects,
                "/org/bluez/hci0/dev_00",
                BLUEZ_DEVICE,
                entries,
            );
            let radios = named(&[("hci0", 0), ("hci1", 1)]);
            let mut blocked = vec![("hci0", soft_block(0)), ("hci1", soft_block(1))];
            if stays {
                blocked.remove(0);
            }
            assert_eq!(
                to_block(&objects, &radios),
                blocked,
                "{connected} {icon} {service}"
            );
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_blocks_the_adapter_that_is_on_and_leaving_it_lifts_the_block() {
        let rig = rig(Without::Nothing).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.working(), [false; 3]);
        assert_eq!(
            rig.blocked()[BLUETOOTH..],
            [true, false],
            "the adapter that was off already is not blocked"
        );
        // Asked twice, it changes nothing.
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.powered(), [true, false], "and it stays off");
        assert_eq!(rig.blocked(), [false; 4]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn of_two_requests_together_the_last_wins() {
        for on in [false, true] {
            let rig = rig(Without::Nothing).await;
            let first = rig.ask(Switch::Airplane(!on)).await;
            let last = rig.ask(Switch::Airplane(on)).await;
            for answered in [first, last] {
                let answer = timeout(WAIT, answered).await.expect("in time");
                assert_eq!(answer, Ok(Ok(())));
            }
            assert_eq!(rig.working(), [!on; 3], "airplane mode {on}");
            assert_eq!(rig.powered(), [!on, false]);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_that_network_manager_refuses_leaves_bluetooth_alone() {
        for (property, left) in [
            ("WirelessEnabled", [true, false, true]),
            ("WwanEnabled", [false, true, true]),
        ] {
            let rig = rig(Without::Nothing).await;
            rig.refuse(Some(property));
            refused(rig.switch(true).await);
            assert_eq!(rig.working(), left, "{property} refused");
            assert_eq!(rig.radios.lock().unwrap().writes, 0);
            // The person asks again.
            rig.refuse(None);
            assert_eq!(rig.switch(true).await, Ok(()));
            assert_eq!(rig.working(), [false; 3]);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bluetooth_comes_back_also_when_network_manager_refuses_to_leave() {
        let rig = rig(Without::Nothing).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.refuse(Some("WirelessEnabled"));
        let why = refused(rig.switch(false).await);
        assert!(why.contains("NetworkManager"), "{why}");
        assert_eq!(rig.powered(), [true, false]);

        // Both failures are said.
        rig.radios.lock().unwrap().stuck = Some(BLUETOOTH);
        rig.tile(true).await;
        rig.radios.lock().unwrap().blocked[BLUETOOTH] = true;
        let why = refused(rig.switch(false).await);
        assert!(why.contains("NetworkManager"), "{why}");
        assert!(why.contains("Bluetooth"), "{why}");
    }

    /// The kernel answers a write that switched nothing as any other.
    #[tokio::test(flavor = "current_thread")]
    async fn a_write_that_changes_nothing_is_an_error() {
        let rig = rig(Without::Nothing).await;
        rig.power([true; 2]);
        rig.radios.lock().unwrap().stuck = Some(BLUETOOTH);
        only_bluetooth(rig.switch(true).await);
        assert_eq!(rig.powered(), [true, false], "the other one goes off");

        rig.radios.lock().unwrap().stuck = None;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.powered(), [false; 2]);
        rig.radios.lock().unwrap().stuck = Some(BLUETOOTH + 1);
        only_bluetooth(rig.switch(false).await);
        assert_eq!(rig.working(), [true; 3], "and no other stays off");
        refused(rig.asked(Switch::UnblockBluetooth).await);
    }

    /// The switch may be another adapter's than the one asked for: BlueZ answers for that one.
    #[tokio::test(flavor = "current_thread")]
    async fn a_hardware_switch_is_no_error() {
        let rig = rig(Without::Nothing).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.radios.lock().unwrap().hard = true;
        assert_eq!(rig.asked(Switch::UnblockBluetooth).await, Ok(()));
        assert_eq!(rig.blocked()[BLUETOOTH..], [false; 2]);
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.blocked(), [false; 4]);
    }

    /// An adapter that the kernel registers again has another radio, without the block.
    #[tokio::test(flavor = "current_thread")]
    async fn a_radio_that_came_while_the_adapters_were_blocked_is_read_back_too() {
        for (radio, back, fine) in [
            (BLUETOOTH, Some(false), false),
            // systemd-rfkill had blocked it already.
            (BLUETOOTH, Some(true), true),
            // It may be back at any moment, and on.
            (BLUETOOTH, None, false),
            // The adapter that was off.
            (BLUETOOTH + 1, Some(false), false),
            (BLUETOOTH + 1, Some(true), true),
            (BLUETOOTH + 1, None, true),
        ] {
            let rig = rig(Without::Nothing).await;
            rig.class.add(RENEWED, NAMES[radio]);
            rig.radios.lock().unwrap().renew = Some((radio, back));
            let answer = rig.switch(true).await;
            assert_eq!(answer.is_ok(), fine, "{radio} {back:?}: {answer:?}");
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn bluetooth_unblocked_in_airplane_mode_leaves_wifi_off() {
        let rig = rig(Without::Nothing).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.asked(Switch::UnblockBluetooth).await, Ok(()));
        assert_eq!(rig.working(), [false, false, true]);
        assert_eq!(rig.powered(), [true, false]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_whose_radio_is_not_found_is_an_error_and_the_others_go_off() {
        let rig = rig(Without::Nothing).await;
        rig.power([true; 2]);
        fs::remove_file(rig.class.link(FIRST + 2)).expect("a link");
        let error = only_bluetooth(rig.switch(true).await);
        assert!(error.contains("hci0"), "{error}");
        assert_eq!(rig.powered(), [true, false]);
    }

    /// An inactive session may not open the device; a computer without one has nothing to switch.
    #[tokio::test(flavor = "current_thread")]
    async fn a_device_that_does_not_open_is_an_error_unless_there_is_none() {
        let rig = rig(Without::Nothing).await;
        for (kind, fine) in [
            (io::ErrorKind::PermissionDenied, false),
            (io::ErrorKind::NotFound, true),
        ] {
            rig.radios.lock().unwrap().closed = Some(kind);
            for switch in [
                Switch::Airplane(true),
                Switch::Airplane(false),
                Switch::UnblockBluetooth,
            ] {
                assert_eq!(rig.asked(switch).await.is_ok(), fine, "{kind} {switch:?}");
            }
        }
        assert_eq!(rig.working(), [true; 3]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn without_network_manager_only_leaving_switches_bluetooth() {
        let rig = rig(Without::NetworkManager).await;
        refused(rig.switch(true).await);
        assert_eq!(rig.blocked(), [false; 4]);
        rig.radios.lock().unwrap().blocked[BLUETOOTH] = true;
        refused(rig.switch(false).await);
        assert_eq!(rig.blocked(), [false; 4]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_computer_without_bluez_has_no_bluetooth_to_switch() {
        let mut rig = rig(Without::Bluez).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.state(|state| state.airplane && state.refused == 0)
            .await;
        assert_eq!(rig.blocked()[BLUETOOTH..], [false; 2]);
        assert_eq!(rig.switch(false).await, Ok(()));
        rig.state(|state| !state.airplane && state.refused == 0)
            .await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_bluez_that_does_not_answer_is_an_error_and_nothing_is_blocked() {
        let rig = rig(Without::BluezAnswer).await;
        let error = only_bluetooth(rig.switch(true).await);
        assert!(error.contains("BlueZ"), "{error}");
        assert_eq!(rig.radios.lock().unwrap().writes, 0);
        assert_eq!(rig.powered(), [true, false]);
    }

    /// Set with the control center's tile, left with the bar's switch or the key, which lifts the
    /// tile's block of Bluetooth too. The tile blocked the adapter that was off, so BlueZ powers
    /// that one as well.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_set_by_the_tile_and_left_by_the_switch() {
        let mut rig = rig(Without::Nothing).await;
        rig.state(|_| true).await;
        rig.tile(true).await;
        assert_eq!((rig.working(), rig.blocked()), ([false; 3], [true; 4]));
        rig.state(|state| state.airplane).await;

        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.blocked(), [false; 4]);
        assert_eq!(rig.powered(), [true; 2]);
    }

    /// Set with the bar's switch or the key, left with the control center's tile. Nothing tells
    /// NetworkManager to want Wi-Fi again, and the bar's switch, which still shows airplane mode,
    /// does.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_set_by_the_switch_and_left_by_the_tile() {
        let rig = rig(Without::Nothing).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(
            rig.blocked(),
            [true, true, true, false],
            "an adapter that was off is not blocked: the tile shows no airplane mode"
        );

        // So the first press sets it, and the second leaves it.
        rig.tile(true).await;
        assert_eq!(rig.blocked(), [true; 4]);
        rig.tile(false).await;
        assert_eq!(rig.working(), [false, false, true]);

        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
    }

    fn network(airplane: bool) -> NetworkState {
        NetworkState {
            wired: None,
            wifi: None,
            vpns: Vec::new(),
            airplane,
            hardware_blocked: false,
            refused: 0,
        }
    }

    /// Airplane mode over a network model that the test plays.
    struct Played {
        states: watch::Sender<Option<NetworkState>>,
        commands: mpsc::UnboundedReceiver<NetworkCommand>,
        requests: mpsc::Sender<Request>,
        radios: Shared,
        _class: Class,
        _bluez: Connection,
        _bus: TestBus,
    }

    async fn played() -> Played {
        let bus = TestBus::start();
        let radios = Arc::new(Mutex::new(Radios::on()));
        let adapters = bluez(&bus, &radios).await;
        let buses = Buses::at(Handle::current(), &bus.address);
        let (states, states_rx) = watch::channel(Some(network(false)));
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let class = Class::new();
        Played {
            states,
            commands: commands_rx,
            requests: start(buses, states_rx, commands, &radios, &class),
            radios,
            _class: class,
            _bluez: adapters,
            _bus: bus,
        }
    }

    /// A request asked for `waited` before now.
    fn ago(waited: Duration) -> Instant {
        Instant::now().checked_sub(waited).expect("a clock")
    }

    /// Since when a request waits that has enough time to begin, and no more.
    fn long_ago() -> Instant {
        ago(LATEST - LEAST - Duration::from_millis(500))
    }

    impl Played {
        async fn ask(&self, switch: Switch) -> oneshot::Receiver<Result<(), Failure>> {
            self.asked(Instant::now(), switch).await
        }

        async fn asked(
            &self,
            at: Instant,
            switch: Switch,
        ) -> oneshot::Receiver<Result<(), Failure>> {
            let (answer, answered) = oneshot::channel();
            let asked = self.requests.send(((at, switch), answer)).await;
            asked.expect("airplane mode is running");
            answered
        }

        /// The model takes airplane mode `on`: an answer to what it returns ends the command.
        async fn taken(&mut self, on: bool) -> oneshot::Sender<Option<ConnectionInfo>> {
            let free = self.question().await;
            free.send(None).expect("awaited");
            let taken = timeout(WAIT, self.commands.recv()).await.expect("in time");
            assert!(matches!(taken, Some(NetworkCommand::Airplane(found)) if found == on));
            self.question().await
        }

        /// The question that the model answers once the commands before it have ended.
        async fn question(&mut self) -> oneshot::Sender<Option<ConnectionInfo>> {
            let next = timeout(WAIT, self.commands.recv()).await.expect("in time");
            let Some(NetworkCommand::Details(_, ended)) = next else {
                panic!("not the question that is answered after the commands");
            };
            ended
        }

        /// The model does what was asked.
        async fn done(&mut self, on: bool) {
            let end = self.taken(on).await;
            self.states.send_replace(Some(network(on)));
            end.send(None).expect("awaited");
        }

        fn powered(&self) -> [bool; 2] {
            self.radios.lock().unwrap().powered
        }

        /// The next write to the device lasts until the answer is used.
        fn hold(&self) -> std::sync::mpsc::Sender<()> {
            let (release, released) = std::sync::mpsc::channel();
            self.radios.lock().unwrap().hold = Some(released);
            release
        }

        /// The write that was held has begun.
        async fn held(&self) {
            let begun = async {
                while self.radios.lock().unwrap().hold.is_some() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            timeout(WAIT, begun).await.expect("a write in time");
        }
    }

    async fn answer(answered: oneshot::Receiver<Result<(), Failure>>) -> Result<(), Failure> {
        let answer = timeout(DEADLINE + WAIT, answered).await;
        answer.expect("in time").expect("answered")
    }

    /// A write cannot be cancelled. Its caller hears an error in time, and what is asked for next
    /// waits for it: a block that came after the unblock would leave Bluetooth off.
    #[tokio::test(flavor = "current_thread")]
    async fn a_late_write_ends_before_the_next_request_begins() {
        let mut played = played().await;
        let release = played.hold();
        let late = played.asked(long_ago(), Switch::Airplane(true)).await;
        played.done(true).await;
        played.held().await;
        // The write is not over.
        only_bluetooth(answer(late).await);

        // One that waits as long is told so.
        let waited = played.asked(long_ago(), Switch::UnblockBluetooth).await;
        refused(answer(waited).await);
        assert_eq!(played.radios.lock().unwrap().writes, 0);

        let mut next = played.ask(Switch::UnblockBluetooth).await;
        let early = timeout(Duration::from_millis(300), &mut next).await;
        assert!(early.is_err(), "it did not wait: {early:?}");
        release.send(()).expect("the write waits");
        assert_eq!(answer(next).await, Ok(()));
        assert_eq!(played.powered(), [true, false]);
        assert_eq!(played.radios.lock().unwrap().blocked, [false; 4]);
        assert_eq!(played.radios.lock().unwrap().writes, 2);
    }

    /// The warnings of every test of this process.
    static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    struct Warnings;

    impl tracing::Subscriber for Warnings {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() == tracing::Level::WARN
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut line = String::new();
            event.record(
                &mut |_: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                    line += &format!("{value:?} ");
                },
            );
            WARNINGS.lock().unwrap().push(line);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    /// Its request was answered before it ended, and no other may come.
    #[tokio::test(flavor = "current_thread")]
    async fn the_error_of_a_late_write_is_logged() {
        tracing::subscriber::set_global_default(Warnings).expect("the only one");
        let mut played = played().await;
        played.radios.lock().unwrap().stuck = Some(BLUETOOTH);
        let release = played.hold();
        let late = played.asked(long_ago(), Switch::Airplane(true)).await;
        played.done(true).await;
        played.held().await;
        assert!(answer(late).await.is_err(), "the write is not over");
        release.send(()).expect("the write waits");
        let logged = |line: &String| line.contains("after its request") && line.contains("hci0");
        let logged = async {
            while !WARNINGS.lock().unwrap().iter().any(logged) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(WAIT, logged).await.expect("the error is logged");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn wifi_comes_back_while_the_device_does_not_answer() {
        let mut played = played().await;
        played.states.send_replace(Some(network(true)));
        let release = played.hold();
        let answered = played.asked(long_ago(), Switch::Airplane(false)).await;
        played.held().await;
        played.done(false).await;
        only_bluetooth(answer(answered).await);
        release.send(()).expect("the write waits");
    }

    /// A state of before airplane mode comes after the request: it is not its end.
    #[tokio::test(flavor = "current_thread")]
    async fn an_old_state_that_comes_late_does_not_end_airplane_mode() {
        let mut played = played().await;
        let mut answered = played.ask(Switch::Airplane(true)).await;
        let end = played.taken(true).await;
        end.send(None).expect("awaited");
        played.states.send_replace(Some(NetworkState {
            wired: Some(true),
            ..network(false)
        }));
        let early = timeout(Duration::from_millis(300), &mut answered).await;
        assert!(early.is_err(), "airplane mode is not on yet: {early:?}");
        assert_eq!(played.powered(), [true, false], "nor is Bluetooth off");
        played.states.send_replace(Some(network(true)));
        assert_eq!(answer(answered).await, Ok(()));
        assert_eq!(played.powered(), [false; 2]);
    }

    /// A command that outlived its request is refused as the next one begins.
    #[tokio::test(flavor = "current_thread")]
    async fn a_refusal_of_an_earlier_command_is_not_this_ones() {
        let mut played = played().await;
        let answered = played.ask(Switch::Airplane(true)).await;
        let free = played.question().await;
        let before = NetworkState {
            refused: 1,
            ..network(false)
        };
        played.states.send_replace(Some(before));
        assert!(played.commands.try_recv().is_err(), "the model is not free");
        free.send(None).expect("awaited");
        let taken = timeout(WAIT, played.commands.recv()).await;
        let taken = taken.expect("in time");
        assert!(matches!(taken, Some(NetworkCommand::Airplane(true))));
        let end = played.question().await;
        played.states.send_replace(Some(NetworkState {
            refused: 1,
            ..network(true)
        }));
        end.send(None).expect("awaited");
        assert_eq!(answer(answered).await, Ok(()));
        assert_eq!(played.powered(), [false; 2]);
    }

    /// Its caller gives up about then, so nothing is switched behind their back.
    #[tokio::test(flavor = "current_thread")]
    async fn a_request_that_waited_too_long_switches_nothing() {
        let mut played = played().await;
        for waited in [LATEST, LATEST - Duration::from_secs(1)] {
            for switch in [Switch::Airplane(true), Switch::UnblockBluetooth] {
                let answered = played.asked(ago(waited), switch).await;
                refused(answer(answered).await);
                assert!(played.commands.try_recv().is_err(), "nothing was asked");
                assert_eq!(played.radios.lock().unwrap().writes, 0);
            }
        }

        // Behind one request that took all its time, there is still enough.
        let answered = played.asked(ago(DEADLINE), Switch::Airplane(true)).await;
        played.done(true).await;
        assert_eq!(answer(answered).await, Ok(()));
        assert_eq!(played.powered(), [false; 2]);
    }

    /// NetworkManager never answers: the caller hears so at the deadline, and the next request
    /// is served.
    #[tokio::test(flavor = "current_thread")]
    async fn a_radio_that_never_answers_is_an_error_at_the_deadline() {
        let mut played = played().await;
        let answered = played.ask(Switch::Airplane(true)).await;
        let _never = played.taken(true).await;
        refused(answer(answered).await);
        assert_eq!(played.powered(), [true, false], "no airplane mode");

        let answered = played.ask(Switch::Airplane(false)).await;
        let end = played.taken(false).await;
        end.send(None).expect("awaited");
        assert_eq!(answer(answered).await, Ok(()));
        assert_eq!(played.powered(), [true, false]);
    }
}
