//! Airplane mode, which athanor-osd alone carries out, for its key and for the bar's switch
//! (doc_osd.md OD4, OD6).
//!
//! The network model switches Wi-Fi and mobile broadband. Bluetooth goes off through BlueZ, and
//! the adapters that went off here are listed in a file until they are back on or airplane mode
//! ends, so leaving it powers those on again and no others, after a restart too.

use std::collections::BTreeSet;
use std::future::Future;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use athanor_unit::atomic;
use athanor_unit::crash_loop::boottime;
use futures_util::stream::{FuturesUnordered, StreamExt};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;
use zbus::fdo::{self, DBusProxy};
use zbus::names::BusName;
use zbus::{Connection, Variant};

use crate::bluetooth::{has_input, ADAPTER, BLUEZ};
use crate::mirror::TIMEOUT;
use crate::network::{failure, no_answer, NetworkCommand, NetworkState};
use crate::props::{self, Objects, Props, OBJECT_MANAGER, PROPERTIES};
use crate::runtime::{Bus, Buses};

/// How long a request may take before its caller hears an error.
const DEADLINE: Duration = Duration::from_secs(15);
/// How long after it was asked for a request is answered at the latest: the ones before it take
/// of this time too.
pub const LATEST: Duration = Duration::from_secs(19);
/// A request with less time left is not begun, as it would stop halfway. Below what one request
/// that took its whole [`DEADLINE`] leaves to the next.
const LEAST: Duration = Duration::from_secs(3);
/// Between two writes to an adapter that is busy with an earlier one.
const BUSY: Duration = Duration::from_millis(100);
/// The requests that wait at most while a radio does not answer.
const QUEUE: usize = 4;
/// The list's file at most.
const MAX_BYTES: usize = 4096;

/// When it was asked for, airplane mode on or off, and where the outcome goes.
pub type Request = ((Instant, bool), oneshot::Sender<Result<(), String>>);

/// Starts airplane mode over the network model's `states` and `commands`. Without a `file` the
/// list stays in memory. Requests run one at a time, in their order, so the last one wins that the
/// channel had room for.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
    states: watch::Receiver<Option<NetworkState>>,
    commands: mpsc::UnboundedSender<NetworkCommand>,
    file: Option<PathBuf>,
) -> mpsc::Sender<Request> {
    let (requests, rx) = mpsc::channel(QUEUE);
    handle.spawn(Airplane::new(buses, states, commands, file).run(rx));
    requests
}

struct Airplane {
    buses: Buses,
    states: watch::Receiver<Option<NetworkState>>,
    commands: mpsc::UnboundedSender<NetworkCommand>,
    file: Option<PathBuf>,
    /// BlueZ's paths of the adapters that went off here.
    adapters: BTreeSet<String>,
    /// Airplane mode was seen on: only then is a state without it its end, and not a state of
    /// before it.
    active: bool,
    /// The list is of before the computer started, and BlueZ switches on what it finds then.
    rebooted: bool,
}

impl Airplane {
    fn new(
        buses: Buses,
        states: watch::Receiver<Option<NetworkState>>,
        commands: mpsc::UnboundedSender<NetworkCommand>,
        file: Option<PathBuf>,
    ) -> Airplane {
        Airplane {
            buses,
            states,
            commands,
            file,
            adapters: BTreeSet::new(),
            active: false,
            rebooted: false,
        }
    }

    async fn run(mut self, mut requests: mpsc::Receiver<Request>) {
        self.load().await;
        loop {
            self.observe().await;
            tokio::select! {
                changed = self.states.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                request = requests.recv() => {
                    let Some(((asked, on), answer)) = request else {
                        return;
                    };
                    let left = LATEST.saturating_sub(asked.elapsed()).min(DEADLINE);
                    let outcome = if left < LEAST {
                        Err("the radios were busy for too long".to_owned())
                    } else {
                        timeout(left, self.set(on))
                            .await
                            .unwrap_or_else(|_| Err("the radios did not answer in time".to_owned()))
                    };
                    if let Err(error) = &outcome {
                        // The key has no one to answer.
                        tracing::warn!(%error, on, "airplane mode was not set whole");
                    }
                    // A caller that is gone asks for nothing more.
                    answer.send(outcome).ok();
                }
            }
        }
    }

    /// Airplane mode that ended by another way leaves nothing to put back. One that outlived a
    /// restart of the computer switches its adapters off again.
    async fn observe(&mut self) {
        let airplane = self
            .states
            .borrow_and_update()
            .as_ref()
            .map(|state| state.airplane);
        match airplane {
            Some(true) => {
                self.active = true;
                if std::mem::take(&mut self.rebooted) {
                    self.off_again().await;
                }
            }
            Some(false) if self.active => self.clear().await,
            _ => {}
        }
    }

    async fn set(&mut self, on: bool) -> Result<(), String> {
        let known = timeout(TIMEOUT, self.states.wait_for(Option::is_some))
            .await
            .is_ok_and(|state| state.is_ok());
        if !known {
            return Err("NetworkManager is not running".to_owned());
        }
        // What the person asks for now takes the place of what was left to do.
        self.rebooted = false;
        self.observe().await;
        if on {
            // Bluetooth after it: the list is only ever of an airplane mode that is on.
            self.network(on).await?;
            self.active = true;
            return self.power_off().await;
        }
        let bluetooth = self.power_on().await;
        let network = self.network(on).await;
        let ended = self
            .states
            .borrow()
            .as_ref()
            .is_some_and(|state| !state.airplane);
        if ended {
            self.clear().await;
        }
        bluetooth.and(network)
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

    async fn power_off(&mut self) -> Result<(), String> {
        let Some(bluez) = self.bluez().await? else {
            return Ok(());
        };
        let (mut spared, others) = bluez.on();
        let off = self.switch_off(&bluez, others).await;
        // A listed one that stays on is not ours to put back any more.
        spared.retain(|path| self.adapters.contains(path));
        off.and(self.put_back(&bluez, spared).await)
    }

    /// Switches off the listed adapters that BlueZ switched on as the computer started. One that
    /// is spared stays listed, for the next start of the computer.
    async fn off_again(&mut self) {
        // The list's new date tells the next start of the program that this was done: from now on
        // the person switches an adapter on.
        self.save().await;
        let outcome = match self.bluez().await {
            Ok(Some(bluez)) => {
                let (_, mut others) = bluez.on();
                others.retain(|path| self.adapters.contains(path));
                self.switch_off(&bluez, others).await
            }
            Ok(None) => Err("BlueZ is not running".to_owned()),
            Err(error) => Err(error),
        };
        if let Err(error) = outcome {
            tracing::warn!(%error, "Bluetooth may be on in airplane mode after a restart of the computer");
        }
    }

    async fn switch_off(&mut self, bluez: &Bluez, powered: Vec<String>) -> Result<(), String> {
        if powered.is_empty() {
            return Ok(());
        }
        let before = self.adapters.clone();
        self.adapters.extend(powered.iter().cloned());
        // Before the first adapter goes off: a stop in between must not lose it.
        self.save().await;
        let mut outcome = Ok(());
        let mut answers = bluez.power_all(powered, false);
        while let Some((path, answer)) = answers.next().await {
            if let Err(error) = answer {
                // A refusal leaves the list as it was. One that did not answer may still go off,
                // and stays listed.
                if refused(&error) && !before.contains(&path) {
                    self.adapters.remove(&path);
                    self.save().await;
                }
                outcome = Err(format!("{path}: {error}"));
            }
        }
        outcome
    }

    async fn power_on(&mut self) -> Result<(), String> {
        if self.adapters.is_empty() {
            return Ok(());
        }
        let Some(bluez) = self.bluez().await? else {
            return Err("BlueZ is not running".to_owned());
        };
        // The list only chooses among BlueZ's own objects: no path of the file is called.
        let mut listed = bluez.adapters(|_| true);
        listed.retain(|path| self.adapters.contains(path));
        self.put_back(&bluez, listed).await
    }

    /// Switches the `listed` adapters on. BlueZ is asked for one that shows as on too: it may
    /// still be going off, and only the answer tells. An adapter that is on leaves the list at
    /// once: airplane mode may go on, when NetworkManager refuses to leave it.
    async fn put_back(&mut self, bluez: &Bluez, listed: Vec<String>) -> Result<(), String> {
        let mut outcome = Ok(());
        let mut answers = bluez.power_all(listed, true);
        while let Some((path, answer)) = answers.next().await {
            if let Err(error) = answer {
                outcome = Err(format!("{path}: {error}"));
                continue;
            }
            self.adapters.remove(&path);
            self.save().await;
        }
        outcome
    }

    /// BlueZ and its objects; `None` where it does not run, so there is no Bluetooth to switch.
    async fn bluez(&self) -> Result<Option<Bluez>, String> {
        let open = async {
            let connection = self.buses.connection(Bus::System).await?;
            Bluez::open(connection).await
        };
        no_answer(timeout(TIMEOUT, open).await).map_err(|error| format!("BlueZ: {error}"))
    }

    async fn clear(&mut self) {
        self.adapters.clear();
        self.active = false;
        self.rebooted = false;
        self.save().await;
    }

    async fn load(&mut self) {
        let Some(file) = self.file.clone() else {
            return;
        };
        match blocking(move || read(&file)).await {
            Ok((text, written)) => {
                let lines = text.lines().filter(|line| !line.is_empty());
                self.adapters = lines.map(str::to_owned).collect();
                self.active = true;
                self.rebooted = before_boot(written);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, "airplane mode's list is not readable; no Bluetooth adapter will be powered on for it");
            }
        }
    }

    /// Writes the list, or removes the file of an empty one. On a failure airplane mode goes on
    /// with the list in memory.
    // shortcut: a write that outlives its request's deadline may land after the next one; give
    // the file a thread of its own if a disk is ever that slow.
    async fn save(&self) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let text: String = self.adapters.iter().flat_map(|path| [path, "\n"]).collect();
        let saved = blocking(move || {
            if !text.is_empty() {
                return atomic::write_atomically_mode(&file, &text, 0o600);
            }
            match std::fs::remove_file(&file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        });
        if let Err(error) = saved.await {
            tracing::warn!(%error, "airplane mode's list is not saved; it stays in memory");
        }
    }
}

/// BlueZ as one request finds it.
struct Bluez {
    connection: Connection,
    owner: String,
    objects: Objects,
}

impl Bluez {
    async fn open(connection: Connection) -> zbus::Result<Option<Bluez>> {
        let dbus = DBusProxy::new(&connection).await?;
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
        Ok(Some(Bluez {
            connection,
            owner,
            objects,
        }))
    }

    /// The paths of the adapters whose properties are `wanted`.
    fn adapters(&self, wanted: impl Fn(&Props) -> bool) -> Vec<String> {
        let adapters = self
            .objects
            .iter()
            .filter(|(_, interfaces)| interfaces.get(ADAPTER).is_some_and(&wanted));
        adapters.map(|(path, _)| path.clone()).collect()
    }

    /// The adapters that are on, or that BlueZ is still switching on: first those that stay on in
    /// airplane mode, because a keyboard or a mouse is connected through them and the person may
    /// have no other to leave it with, then the others.
    fn on(&self) -> (Vec<String>, Vec<String>) {
        let on = self.adapters(|adapter| {
            props::get_bool(adapter, "Powered") == Some(true)
                || props::get_str(adapter, "PowerState") == Some("off-enabling")
        });
        on.into_iter()
            .partition(|path| has_input(&self.objects, path))
    }

    /// Asks all of `paths` at once, so that those that never answer take no longer than one.
    /// Each comes with its answer, in the order in which they answer.
    fn power_all(
        &self,
        paths: Vec<String>,
        on: bool,
    ) -> FuturesUnordered<impl Future<Output = (String, zbus::Result<()>)> + '_> {
        let asked = paths.into_iter().map(move |path| async move {
            let answer = self.power(&path, on).await;
            (path, answer)
        });
        asked.collect()
    }

    /// Writes `Powered`. BlueZ refuses with `Busy` while an earlier write is under way, which may
    /// be one of ours that ran out of time: it is asked again until it takes this one.
    async fn power(&self, path: &str, on: bool) -> zbus::Result<()> {
        let body = (ADAPTER, "Powered", Variant::from(on));
        let write = async {
            loop {
                let call = self.connection.call_method(
                    Some(&*self.owner),
                    path,
                    Some(PROPERTIES),
                    "Set",
                    &body,
                );
                match call.await {
                    Err(zbus::Error::MethodError(name, ..))
                        if name.as_str() == "org.bluez.Error.Busy" =>
                    {
                        tokio::time::sleep(BUSY).await;
                    }
                    answer => return answer.map(|_| ()),
                }
            }
        };
        no_answer(timeout(TIMEOUT, write).await)
    }
}

/// Whether `error` is an answer to the call, rather than the bus's word that none came.
fn refused(error: &zbus::Error) -> bool {
    match error {
        zbus::Error::MethodError(..) => true,
        zbus::Error::FDO(error) => !matches!(
            **error,
            fdo::Error::NoReply(_)
                | fdo::Error::Timeout(_)
                | fdo::Error::TimedOut(_)
                | fdo::Error::Disconnected(_)
        ),
        _ => false,
    }
}

/// File work, off the runtime's thread.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work).await?
}

/// Whether a file `written` then is of before the computer started: older than it has been up.
fn before_boot(written: SystemTime) -> bool {
    match boottime() {
        Ok(up) => {
            let up = Duration::from_secs(up.unsigned_abs());
            // A date in the future is a clock set back since.
            written.elapsed().is_ok_and(|age| age > up)
        }
        Err(error) => {
            tracing::warn!(%error, "cannot read CLOCK_BOOTTIME; airplane mode's list counts as of this start");
            false
        }
    }
}

/// The list and when it was written, from a regular file, no link, of [`MAX_BYTES`] at most.
/// Opened without blocking and judged by its descriptor, so a FIFO in its place cannot hang the
/// program.
fn read(path: &Path) -> io::Result<(String, SystemTime)> {
    let refused = |why| Err(io::Error::new(io::ErrorKind::InvalidData, why));
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return refused("not a regular file");
    }
    let mut text = String::new();
    // One byte over the cap, which tells a file that is too long.
    let limit = (MAX_BYTES as u64).saturating_add(1);
    file.by_ref().take(limit).read_to_string(&mut text)?;
    if text.len() > MAX_BYTES {
        return refused("too long");
    }
    Ok((text, metadata.modified()?))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::{env, fs, process};

    use tokio::task::JoinHandle;

    use super::*;
    use crate::network::{self, ConnectionInfo, NM, NM_PATH, NM_ROOT};
    use crate::testbus::{self, TestBus, WAIT};

    const WIFI: usize = 0;
    const WWAN: usize = 1;
    const BLUETOOTH: usize = 2;
    const ADAPTERS: [&str; 2] = ["/org/bluez/hci0", "/org/bluez/hci1"];

    /// The radios of one computer, by the rules of the services that share them: the kernel
    /// blocks a kind of radio, NetworkManager remembers what it was told, and BlueZ powers its
    /// adapters. No hardware switch.
    struct Radios {
        /// The kernel's soft block of each kind.
        blocked: [bool; 3],
        /// What NetworkManager was last told of Wi-Fi and of mobile broadband.
        wanted: [bool; 2],
        /// BlueZ's adapters.
        powered: [bool; 2],
        /// The property whose writes are refused.
        refuse: Option<&'static str>,
        /// Each of the next writes of `Powered` takes one: it says that it was asked, waits for
        /// the release and fails.
        hold: Vec<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
        /// BlueZ never answers a write of `Powered`.
        mute: bool,
        /// What each adapter is on its way to, which its `Powered` does not show yet.
        under_way: [Option<bool>; 2],
        /// A write of `Powered` stays under way, and unanswered.
        slow: bool,
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "org.bluez.Error")]
    enum BluezError {
        Busy,
    }

    impl Radios {
        /// Every radio on, but the second Bluetooth adapter.
        fn on() -> Radios {
            Radios {
                blocked: [false; 3],
                wanted: [true; 2],
                powered: [true, false],
                refuse: None,
                hold: Vec::new(),
                mute: false,
                under_way: [None; 2],
                slow: false,
            }
        }

        /// Airplane mode, set before the program started.
        fn airplane() -> Radios {
            Radios {
                blocked: [true, true, false],
                wanted: [false; 2],
                powered: [false; 2],
                ..Radios::on()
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

        /// The control center's tile: one write to `/dev/rfkill` for every kind. BlueZ powers
        /// each adapter whose block is lifted (`btd_adapter_restore_powered`, src/adapter.c),
        /// and hears nothing of a kind whose block did not change.
        fn tile(&mut self, on: bool) {
            if self.blocked[BLUETOOTH] != on {
                self.powered = [!on; 2];
            }
            self.blocked = [on; 3];
        }

        /// What the tile shows: airplane mode is every radio blocked.
        fn tile_shows(&self) -> bool {
            self.blocked == [true; 3]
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
        #[zbus(property)]
        fn power_state(&self) -> &str {
            let radios = self.radios.lock().unwrap();
            match (radios.under_way[self.at], radios.powered[self.at]) {
                (Some(true), _) => "off-enabling",
                (Some(false), _) => "on-disabling",
                (None, true) => "on",
                (None, false) => "off",
            }
        }
        /// Refused while the kernel blocks the adapter, as BlueZ's `org.bluez.Error.Blocked`
        /// (`property_set_mode_complete`, src/adapter.c). While a write is under way, `Busy` to the
        /// opposite one and the same answer to another like it (`property_set_mode`, BlueZ 5.88).
        #[zbus(property)]
        async fn set_powered(&self, on: bool) -> zbus::fdo::Result<()> {
            let waits = {
                let mut radios = self.radios.lock().unwrap();
                match radios.under_way[self.at] {
                    Some(other) if other != on => {
                        let busy = zbus::Error::DBus(Arc::new(BluezError::Busy));
                        return Err(zbus::fdo::Error::ZBus(busy));
                    }
                    Some(_) => true,
                    None if radios.powered[self.at] == on => return Ok(()),
                    None => {
                        if radios.slow {
                            radios.under_way[self.at] = Some(on);
                        }
                        radios.slow
                    }
                }
            };
            if waits {
                while self.radios.lock().unwrap().under_way[self.at].is_some() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                return Ok(());
            }
            let mute = self.radios.lock().unwrap().mute;
            if mute {
                std::future::pending::<()>().await;
            }
            let hold = self.radios.lock().unwrap().hold.pop();
            if let Some((asked, released)) = hold {
                asked.send(()).expect("the test waits for it");
                released.await.expect("the test releases it");
                return Err(zbus::fdo::Error::Failed("held".into()));
            }
            let mut radios = self.radios.lock().unwrap();
            radios.refused("Powered")?;
            if on && radios.blocked[BLUETOOTH] {
                return Err(zbus::fdo::Error::Failed("blocked through rfkill".into()));
            }
            radios.powered[self.at] = on;
            Ok(())
        }
    }

    /// A device of the first adapter: whether it is connected, its `Icon` and its one service.
    struct FakeDevice(bool, &'static str, &'static str);

    const DEVICE_PATH: &str = "/org/bluez/hci0/dev_00";

    /// Each device, and whether it keeps its adapter on in airplane mode.
    fn devices() -> [(FakeDevice, bool); 8] {
        const HID: &str = "00001124-0000-1000-8000-00805f9b34fb";
        const HID_LOW_ENERGY: &str = "00001812-0000-1000-8000-00805f9b34fb";
        const HEADSET: &str = "0000111e-0000-1000-8000-00805f9b34fb";
        [
            (FakeDevice(true, "input-keyboard", HID), true),
            (FakeDevice(true, "input-mouse", HID_LOW_ENERGY), true),
            // BlueZ has no icon for a keyboard with a touchpad.
            (FakeDevice(true, "", HID), true),
            (FakeDevice(true, "unknown", HID_LOW_ENERGY), true),
            (FakeDevice(false, "input-keyboard", HID), false),
            (FakeDevice(true, "input-gaming", HID), false),
            (FakeDevice(true, "audio-headset", HEADSET), false),
            (FakeDevice(true, "", HEADSET), false),
        ]
    }

    #[zbus::interface(name = "org.bluez.Device1")]
    impl FakeDevice {
        #[zbus(property)]
        fn adapter(&self) -> zbus::ObjectPath<'static> {
            zbus::ObjectPath::from_static_str_unchecked(ADAPTERS[0])
        }
        #[zbus(property)]
        fn connected(&self) -> bool {
            self.0
        }
        #[zbus(property)]
        fn icon(&self) -> &str {
            self.1
        }
        #[zbus(property, name = "UUIDs")]
        fn uuids(&self) -> Vec<String> {
            vec![self.2.to_owned()]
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
            .name("org.bluez")
            .build()
            .await
            .expect("BlueZ")
    }

    /// The state directory of one test, removed at its end.
    struct StateDir(PathBuf);

    impl StateDir {
        fn new() -> StateDir {
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let dir = env::temp_dir().join(format!(
                "athanor-airplane-{}-{}",
                process::id(),
                COUNT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("mkdir");
            StateDir(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("list")
        }
    }

    impl Drop for StateDir {
        fn drop(&mut self) {
            // Teardown: a directory already gone is fine.
            fs::remove_dir_all(&self.0).ok();
        }
    }

    /// The program: the network model and airplane mode over it, on a bus with NetworkManager
    /// and BlueZ unless one is absent.
    struct Rig {
        nm: Option<Connection>,
        bluez: Option<Connection>,
        buses: Buses,
        radios: Shared,
        dir: StateDir,
        file: Option<PathBuf>,
        states: watch::Receiver<Option<NetworkState>>,
        commands: mpsc::UnboundedSender<NetworkCommand>,
        requests: mpsc::Sender<Request>,
        task: JoinHandle<()>,
        _bus: TestBus,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Without {
        Nothing,
        NetworkManager,
        Bluez,
    }

    fn start(
        buses: &Buses,
        file: Option<PathBuf>,
    ) -> (
        watch::Receiver<Option<NetworkState>>,
        mpsc::UnboundedSender<NetworkCommand>,
        mpsc::Sender<Request>,
        JoinHandle<()>,
    ) {
        let (states, commands) = network::spawn(&Handle::current(), buses.clone());
        let (requests, rx) = mpsc::channel(QUEUE);
        let airplane = Airplane::new(buses.clone(), states.clone(), commands.clone(), file);
        (states, commands, requests, tokio::spawn(airplane.run(rx)))
    }

    async fn rig(radios: Radios, without: Without, dir: StateDir, file: Option<PathBuf>) -> Rig {
        let bus = TestBus::start();
        let radios = Arc::new(Mutex::new(radios));
        let mut nm = None;
        if without != Without::NetworkManager {
            nm = Some(network_manager(&bus, &radios).await);
        }
        let mut adapters = None;
        if without != Without::Bluez {
            adapters = Some(bluez(&bus, &radios).await);
        }
        let buses = Buses::at(Handle::current(), &bus.address);
        let (states, commands, requests, task) = start(&buses, file.clone());
        Rig {
            nm,
            bluez: adapters,
            buses,
            radios,
            dir,
            file,
            states,
            commands,
            requests,
            task,
            _bus: bus,
        }
    }

    /// The rig of most tests: both services, and the list on disk.
    async fn radios_on() -> Rig {
        let dir = StateDir::new();
        let file = Some(dir.file());
        rig(Radios::on(), Without::Nothing, dir, file).await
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

        async fn ask(&self, on: bool) -> oneshot::Receiver<Result<(), String>> {
            let (answer, answered) = oneshot::channel();
            let asked = self.requests.send(((Instant::now(), on), answer)).await;
            asked.expect("airplane mode is running");
            answered
        }

        /// The key or the bar's switch, and what its caller hears.
        async fn switch(&self, on: bool) -> Result<(), String> {
            timeout(WAIT, self.ask(on).await)
                .await
                .expect("answered in time")
                .expect("answered")
        }

        /// The program ends at once, as at a crash or a log-out.
        async fn stop(&mut self) {
            self.task.abort();
            let ended = (&mut self.task).await;
            assert!(ended.is_err_and(|error| error.is_cancelled()));
        }

        /// The program starts again, and its network model has no state yet.
        fn start(&mut self) {
            let (states, commands, requests, task) = start(&self.buses, self.file.clone());
            self.states = states;
            self.commands = commands;
            self.requests = requests;
            self.task = task;
        }

        /// The control center's tile, and what NetworkManager says of it.
        async fn tile(&self, on: bool) {
            self.radios.lock().unwrap().tile(on);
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

        /// One of the next writes of `Powered` waits: what tells that it came, and what lets it
        /// fail.
        fn hold(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
            let (asked, was_asked) = oneshot::channel();
            let (release, released) = oneshot::channel();
            self.radios.lock().unwrap().hold.push((asked, released));
            (was_asked, release)
        }

        fn refuse(&self, property: Option<&'static str>) {
            self.radios.lock().unwrap().refuse = property;
        }

        /// The person switches the adapters by hand.
        fn power(&self, powered: [bool; 2]) {
            self.radios.lock().unwrap().powered = powered;
        }

        /// BlueZ is slow with every write of `Powered` from now on.
        fn slow(&self) {
            self.radios.lock().unwrap().slow = true;
        }

        /// BlueZ ends the writes that are under way, and is quick again.
        fn catch_up(&self) {
            let mut radios = self.radios.lock().unwrap();
            radios.slow = false;
            for at in 0..ADAPTERS.len() {
                if let Some(on) = radios.under_way[at].take() {
                    radios.powered[at] = on;
                }
            }
        }

        /// The key or the bar's switch, and BlueZ catches up only after that.
        async fn switch_then_catch_up(&self, on: bool) -> Result<(), String> {
            let mut answered = self.ask(on).await;
            let early = timeout(Duration::from_millis(500), &mut answered).await;
            self.catch_up();
            let answer = match early {
                Ok(answer) => answer,
                Err(_) => timeout(WAIT, answered).await.expect("answered in time"),
            };
            answer.expect("answered")
        }

        async fn connect(&self, device: FakeDevice) {
            let bluez = self.bluez.as_ref().expect("BlueZ").object_server();
            let new = bluez.at(DEVICE_PATH, device).await;
            assert!(new.expect("served").is_none(), "one device");
        }

        async fn disconnect(&self) {
            let bluez = self.bluez.as_ref().expect("BlueZ").object_server();
            let gone = bluez.remove::<FakeDevice, _>(DEVICE_PATH).await;
            assert!(gone.expect("the device goes"));
        }

        fn working(&self) -> [bool; 3] {
            self.radios.lock().unwrap().working()
        }

        fn powered(&self) -> [bool; 2] {
            self.radios.lock().unwrap().powered
        }

        fn tile_shows(&self) -> bool {
            self.radios.lock().unwrap().tile_shows()
        }

        fn listed(&self) -> Option<String> {
            fs::read_to_string(self.dir.file()).ok()
        }

        /// The list is of before the computer started, and BlueZ switched every adapter on.
        fn computer_restarts(&self) {
            let list = fs::File::options().write(true).open(self.dir.file());
            let dated = list.and_then(|list| list.set_modified(SystemTime::UNIX_EPOCH));
            dated.expect("a list with an old date");
            self.power([true; 2]);
        }

        /// The program has done what the states seen so far ask for: it answers the second of
        /// two requests that waited too long, which switch nothing.
        async fn idle(&self) {
            let asked = Instant::now().checked_sub(LATEST).expect("a clock");
            for _ in 0..2 {
                let (answer, answered) = oneshot::channel();
                let sent = self.requests.send(((asked, true), answer)).await;
                sent.expect("airplane mode is running");
                let answer = timeout(WAIT, answered).await.expect("in time");
                assert!(answer.expect("answered").is_err());
            }
        }

        /// The list's file goes: airplane mode ended, whoever ended it.
        async fn forgotten(&self) {
            let gone = async {
                while self.dir.file().symlink_metadata().is_ok() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            };
            timeout(WAIT, gone).await.expect("the list goes in time");
        }
    }

    fn list(adapter: &str) -> Option<String> {
        Some(format!("{adapter}\n"))
    }

    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_switches_bluetooth_off_and_leaving_it_puts_it_back() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.working(), [false; 3]);
        assert_eq!(
            rig.listed(),
            list(ADAPTERS[0]),
            "the adapter that was off already is not listed"
        );
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.powered(), [true, false], "and it stays off");
        assert_eq!(rig.listed(), None);
    }

    /// A crash or a log-out: the list is on disk. The request comes before the new network
    /// model's first state.
    #[tokio::test(flavor = "current_thread")]
    async fn a_restart_in_airplane_mode_still_puts_bluetooth_back() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.powered(), [false; 2]);
        rig.stop().await;
        rig.start();
        assert!(rig.states.borrow().is_none(), "no state yet");
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.powered(), [true, false]);
        assert_eq!(rig.listed(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_that_ended_while_the_program_was_down_is_forgotten() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.listed(), list(ADAPTERS[0]));
        rig.stop().await;
        rig.radios.lock().unwrap().tell(WIFI, true);
        rig.start();
        rig.forgotten().await;
        assert_eq!(rig.powered(), [false; 2], "nothing is powered on");
        // The person leaves Bluetooth off, and so does the next airplane mode.
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true, true, false]);
    }

    /// The computer starts again and BlueZ switches on every adapter it finds: the listed one
    /// goes off again, once. After that an adapter that is on was switched on by the person.
    #[tokio::test(flavor = "current_thread")]
    async fn after_a_restart_of_the_computer_the_listed_adapters_go_off_again() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.stop().await;
        rig.computer_restarts();
        rig.start();
        let off = async {
            while rig.powered() != [false, true] {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(WAIT, off).await.expect("only the listed one, off");
        assert_eq!(rig.listed(), list(ADAPTERS[0]), "still to put back");

        // The program alone starts again.
        rig.stop().await;
        rig.power([true; 2]);
        rig.start();
        rig.state(|state| state.airplane).await;
        rig.idle().await;
        assert_eq!(rig.powered(), [true; 2], "the person's choice stays");
    }

    /// The person may have no other keyboard or mouse to leave airplane mode with.
    #[tokio::test(flavor = "current_thread")]
    async fn after_a_restart_of_the_computer_a_connected_keyboard_or_mouse_keeps_its_adapter_on() {
        for (device, stays) in devices() {
            let case = format!("{} {} {}", device.0, device.1, device.2);
            let mut rig = radios_on().await;
            rig.power([true; 2]);
            assert_eq!(rig.switch(true).await, Ok(()));
            rig.connect(device).await;
            // Twice, and then the program alone starts again without the device.
            for _ in 0..2 {
                rig.stop().await;
                rig.computer_restarts();
                rig.start();
                rig.state(|state| state.airplane).await;
                rig.idle().await;
                assert_eq!(rig.powered(), [stays, false], "{case}");
            }
            rig.stop().await;
            rig.disconnect().await;
            rig.start();
            rig.state(|state| state.airplane).await;
            rig.idle().await;
            assert_eq!(rig.powered(), [stays, false], "{case}, then gone");
            assert_eq!(rig.switch(false).await, Ok(()), "{case}");
            assert_eq!(rig.powered(), [true; 2], "{case}");
            assert_eq!(rig.listed(), None, "{case}");
        }
    }

    /// The key and the bar's switch spare the same adapters. One left on is no error, and is not
    /// listed: it was not switched off.
    #[tokio::test(flavor = "current_thread")]
    async fn a_connected_keyboard_or_mouse_keeps_its_adapter_on_when_airplane_mode_is_asked_for() {
        for (device, stays) in devices() {
            let case = format!("{} {} {}", device.0, device.1, device.2);
            let mut rig = radios_on().await;
            rig.power([true; 2]);
            rig.connect(device).await;
            assert_eq!(rig.switch(true).await, Ok(()), "{case}");
            rig.state(|state| state.airplane && state.refused == 0)
                .await;
            assert_eq!(rig.powered(), [stays, false], "{case}");
            let off = if stays { &ADAPTERS[1..] } else { &ADAPTERS[..] };
            let listed = off.iter().map(|path| format!("{path}\n")).collect();
            assert_eq!(rig.listed(), Some(listed), "{case}");
            assert_eq!(rig.switch(false).await, Ok(()), "{case}");
            assert_eq!(rig.powered(), [true; 2], "{case}");
            assert_eq!(rig.listed(), None, "{case}");
        }
    }

    /// Airplane mode has nothing to undo then: the adapter stays on after a restart of the
    /// computer, also while the keyboard sleeps, and off once the person switches it off.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_left_on_as_airplane_mode_was_asked_for_is_the_persons() {
        let mut rig = radios_on().await;
        rig.connect(FakeDevice(true, "input-keyboard", "")).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.powered(), [true, false]);
        assert_eq!(rig.listed(), None);
        rig.stop().await;
        rig.disconnect().await;
        rig.start();
        rig.state(|state| state.airplane).await;
        rig.idle().await;
        assert_eq!(rig.powered(), [true, false], "nothing switches it off");

        rig.power([false; 2]);
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true, true, false]);
    }

    /// Another person ended it while this one was logged out, with a restart of the computer in
    /// between or without.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_that_ended_before_the_start_touches_no_adapter() {
        for restart in [false, true] {
            let mut rig = radios_on().await;
            assert_eq!(rig.switch(true).await, Ok(()));
            rig.stop().await;
            if restart {
                rig.computer_restarts();
            }
            rig.radios.lock().unwrap().tell(WIFI, true);
            rig.start();
            rig.forgotten().await;
            rig.idle().await;
            assert_eq!(rig.powered(), [restart; 2]);
        }
    }

    /// Another program turns Wi-Fi on, which ends airplane mode, and then off: mobile broadband
    /// stayed off, so airplane mode is back without a request.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_left_another_way_leaves_nothing_to_put_back() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.listed(), list(ADAPTERS[0]));
        rig.commands.send(NetworkCommand::Wireless(true)).unwrap();
        rig.forgotten().await;
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        rig.state(|state| state.airplane).await;
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true, true, false]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn of_two_requests_together_the_last_wins() {
        for on in [false, true] {
            let rig = radios_on().await;
            let first = rig.ask(!on).await;
            let last = rig.ask(on).await;
            for answered in [first, last] {
                let answer = timeout(WAIT, answered).await.expect("in time");
                assert_eq!(answer, Ok(Ok(())));
            }
            assert_eq!(rig.working(), [!on; 3], "airplane mode {on}");
            assert_eq!(rig.powered(), [!on, false]);
            assert_eq!(rig.listed().is_some(), on);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_second_request_and_a_new_connection_keep_what_to_put_back() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.switch(true).await, Ok(()));
        testbus::cut(&rig.buses, Bus::System).await;
        let gone = rig.states.wait_for(Option::is_none);
        timeout(WAIT, gone).await.expect("in time").expect("runs");
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.powered(), [true, false]);

        // Put back once: the person's own choice stands the next time.
        rig.power([false; 2]);
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.powered(), [false; 2]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_radio_that_refuses_is_an_error() {
        for (property, left) in [
            ("WirelessEnabled", [true, false, true]),
            ("WwanEnabled", [false, true, true]),
            ("Powered", [false, false, true]),
        ] {
            let rig = radios_on().await;
            rig.refuse(Some(property));
            assert!(rig.switch(true).await.is_err(), "{property} refused");
            assert_eq!(rig.working(), left, "{property} refused");
            assert_eq!(rig.listed(), None, "{property} refused");
            // The person asks again.
            rig.refuse(None);
            assert_eq!(rig.switch(true).await, Ok(()));
            assert_eq!(rig.working(), [false; 3]);
            assert_eq!(rig.switch(false).await, Ok(()));
            assert_eq!(rig.powered(), [true, false], "{property} refused");
        }
    }

    /// There is no airplane mode then, so nothing to put back: Bluetooth stays as it is, and what
    /// the person does with it afterwards stands.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_that_network_manager_refuses_leaves_bluetooth_alone() {
        for restarted in [false, true] {
            let mut rig = radios_on().await;
            rig.refuse(Some("WirelessEnabled"));
            assert!(rig.switch(true).await.is_err());
            rig.refuse(None);
            if restarted {
                rig.stop().await;
                rig.start();
                rig.state(|_| true).await;
            }
            assert_eq!(rig.powered(), [true, false], "restarted: {restarted}");
            rig.power([false; 2]);
            assert_eq!(rig.switch(false).await, Ok(()));
            assert_eq!(rig.powered(), [false; 2], "restarted: {restarted}");
        }
    }

    /// BlueZ stopped meanwhile: what it had switched off cannot be put back, and that is said.
    #[tokio::test(flavor = "current_thread")]
    async fn leaving_airplane_mode_without_bluez_is_an_error_when_an_adapter_waits() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        let bluez = rig.bluez.as_ref().expect("BlueZ");
        assert!(bluez.release_name(BLUEZ).await.expect("asked"));
        assert!(rig.switch(false).await.is_err());
        assert_eq!(rig.working(), [true, true, false], "and no other stays off");
        assert_eq!(rig.listed(), None);
    }

    /// The refusal is said, and keeps no other radio off.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_that_stays_off_as_airplane_mode_ends_is_an_error() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.refuse(Some("Powered"));
        assert!(rig.switch(false).await.is_err());
        assert_eq!(rig.working(), [true, true, false]);
        assert_eq!(rig.listed(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_list_is_on_disk_before_an_adapter_goes_off() {
        let rig = radios_on().await;
        let (was_asked, release) = rig.hold();
        let answered = rig.ask(true).await;
        timeout(WAIT, was_asked)
            .await
            .expect("asked in time")
            .expect("BlueZ is running");
        assert_eq!(rig.listed(), list(ADAPTERS[0]));
        release.send(()).expect("the write is still held");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert_eq!(rig.listed(), None, "it refused: there is nothing to undo");
    }

    /// The write of a request that ran out of time, or of another program, is still under way as
    /// airplane mode ends: `Powered` still says that the adapter is on, and it goes off after that.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_still_going_off_is_put_back_as_airplane_mode_ends() {
        for (ours, ends_before) in [(true, false), (false, false), (true, true)] {
            let case = format!("ours: {ours}, ends before: {ends_before}");
            let rig = radios_on().await;
            if ours {
                rig.slow();
            } else {
                rig.radios.lock().unwrap().under_way[0] = Some(false);
            }
            assert!(rig.switch(true).await.is_err(), "{case}");
            assert_eq!(rig.powered(), [true, false], "{case}");
            assert_eq!(rig.listed(), list(ADAPTERS[0]), "{case}");
            if ends_before {
                rig.catch_up();
                assert_eq!(rig.powered(), [false; 2], "{case}");
            }
            assert_eq!(rig.switch_then_catch_up(false).await, Ok(()), "{case}");
            assert_eq!(rig.working(), [true; 3], "{case}");
            assert_eq!(rig.powered(), [true, false], "{case}");
            assert_eq!(rig.listed(), None, "{case}");
        }
    }

    /// Airplane mode is asked for again while BlueZ still puts the adapter back.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_still_going_on_goes_off_with_airplane_mode() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.slow();
        assert!(rig.switch(false).await.is_err());
        assert_eq!((rig.powered(), rig.listed()), ([false; 2], None));
        assert_eq!(rig.switch_then_catch_up(true).await, Ok(()));
        assert_eq!(rig.working(), [false; 3]);
        assert_eq!(rig.listed(), list(ADAPTERS[0]));
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.powered(), [true, false]);
    }

    /// The person switched a listed adapter on and connected a keyboard. Asked for again, airplane
    /// mode leaves it on, so it is not ours to put back any more.
    #[tokio::test(flavor = "current_thread")]
    async fn a_listed_adapter_left_on_at_the_request_leaves_the_list() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.listed(), list(ADAPTERS[0]));
        rig.power([true, false]);
        rig.connect(FakeDevice(true, "input-keyboard", "")).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.powered(), [true, false]);
        assert_eq!(rig.listed(), None);
    }

    /// It is on in airplane mode then, and goes off after the next restart of the computer.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_that_refuses_after_a_restart_of_the_computer_stays_listed() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        for (refuse, powered) in [(Some("Powered"), [true; 2]), (None, [false, true])] {
            rig.stop().await;
            rig.computer_restarts();
            rig.refuse(refuse);
            rig.start();
            rig.state(|state| state.airplane).await;
            rig.idle().await;
            assert_eq!(rig.powered(), powered, "{refuse:?}");
            assert_eq!(rig.listed(), list(ADAPTERS[0]), "{refuse:?}");
        }
    }

    /// A stop while another adapter is silent must not leave the one that refused in the list.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_that_refused_is_off_the_list_while_another_is_silent() {
        let rig = radios_on().await;
        rig.power([true; 2]);
        let (one_asked, refuse) = rig.hold();
        let (other_asked, release) = rig.hold();
        let answered = rig.ask(true).await;
        for asked in [one_asked, other_asked] {
            timeout(WAIT, asked)
                .await
                .expect("asked in time")
                .expect("BlueZ is running");
        }
        let both = format!("{}\n{}\n", ADAPTERS[0], ADAPTERS[1]);
        assert_eq!(rig.listed(), Some(both.clone()));
        refuse.send(()).expect("the write is still held");
        let shorter = async {
            while rig.listed().as_ref() == Some(&both) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(WAIT, shorter).await.expect("off the list in time");
        let left = rig.listed();
        assert!(ADAPTERS.map(list).contains(&left), "{left:?}");
        release.send(()).expect("the write is still held");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert_eq!(rig.listed(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_stop_halfway_out_of_airplane_mode_keeps_what_to_put_back() {
        let mut rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        let (was_asked, release) = rig.hold();
        let _answered = rig.ask(false).await;
        timeout(WAIT, was_asked)
            .await
            .expect("asked in time")
            .expect("BlueZ is running");
        rig.stop().await;
        release.send(()).expect("the write is still held");
        assert_eq!(rig.listed(), list(ADAPTERS[0]));
        rig.start();
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.listed(), None);
    }

    /// What is in the list's place is no list: airplane mode ends with Bluetooth as it is, and
    /// the next one works.
    #[tokio::test(flavor = "current_thread")]
    async fn a_file_that_is_no_list_powers_nothing_and_stops_nothing() {
        let good = format!("{}\n", ADAPTERS[0]);
        let made = |what: &str, dir: &Path| {
            let file = dir.join("list");
            match what {
                "not text" => fs::write(&file, [good.as_bytes(), b"\xff\n"].concat()),
                "over the cap" => fs::write(&file, good.repeat(MAX_BYTES / good.len() + 1)),
                "a link" => fs::write(dir.join("other"), &good)
                    .and_then(|()| std::os::unix::fs::symlink(dir.join("other"), &file)),
                "a directory" => fs::create_dir(&file),
                _ => process::Command::new("mkfifo")
                    .arg(&file)
                    .status()
                    .map(|status| assert!(status.success(), "mkfifo")),
            }
            .expect(what);
        };
        for what in [
            "not text",
            "over the cap",
            "a link",
            "a directory",
            "a FIFO",
        ] {
            let dir = StateDir::new();
            made(what, &dir.0);
            let file = Some(dir.file());
            let rig = rig(Radios::airplane(), Without::Nothing, dir, file).await;
            assert_eq!(rig.switch(false).await, Ok(()), "{what}");
            assert_eq!(rig.working(), [true, true, false], "{what}");

            rig.power([true, false]);
            assert_eq!(rig.switch(true).await, Ok(()), "{what}");
            assert_eq!(rig.working(), [false; 3], "{what}");
            assert_eq!(rig.switch(false).await, Ok(()), "{what}");
            assert_eq!(rig.working(), [true; 3], "{what}");
            let other = fs::read_to_string(rig.dir.0.join("other")).ok();
            assert_eq!(other, (what == "a link").then(|| good.clone()), "{what}");
        }
    }

    /// The list only chooses among what BlueZ lists: a path of another kind, or of an adapter
    /// that is gone, is not called.
    #[tokio::test(flavor = "current_thread")]
    async fn strange_lines_and_an_adapter_that_is_gone_are_passed_over() {
        let dir = StateDir::new();
        let lines = "\n  \n../../etc/passwd\n/\n/org/bluez/hci9\n/org/bluez/hci0/dev_1\n\u{0}\n";
        fs::write(dir.file(), format!("{lines}{}\n", ADAPTERS[0])).expect("the list");
        let file = Some(dir.file());
        let rig = rig(Radios::airplane(), Without::Nothing, dir, file).await;
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.powered(), [true, false]);
        assert_eq!(rig.listed(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_that_is_on_already_is_no_error() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.powered(), [false; 2]);
        rig.power([true, false]);
        // A write that changes something would be refused, and the refusal said.
        rig.refuse(Some("Powered"));
        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn without_network_manager_it_is_an_error_and_bluetooth_stays() {
        let dir = StateDir::new();
        let file = Some(dir.file());
        let rig = rig(Radios::on(), Without::NetworkManager, dir, file).await;
        assert!(rig.switch(true).await.is_err());
        assert_eq!(rig.powered(), [true, false]);
        assert_eq!(rig.listed(), None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_computer_without_bluez_has_no_bluetooth_to_switch() {
        let dir = StateDir::new();
        let file = Some(dir.file());
        let mut rig = rig(Radios::on(), Without::Bluez, dir, file).await;
        assert_eq!(rig.switch(true).await, Ok(()));
        rig.state(|state| state.airplane && state.refused == 0)
            .await;
        assert_eq!(rig.switch(false).await, Ok(()));
        rig.state(|state| !state.airplane && state.refused == 0)
            .await;
    }

    /// The state directory was refused, or cannot be written: the list stays in memory.
    #[tokio::test(flavor = "current_thread")]
    async fn without_a_place_for_the_list_airplane_mode_works_in_memory() {
        for place in [None, Some("missing/list")] {
            let dir = StateDir::new();
            let file = place.map(|place| dir.0.join(place));
            let rig = rig(Radios::on(), Without::Nothing, dir, file).await;
            assert_eq!(rig.switch(true).await, Ok(()), "{place:?}");
            assert_eq!(rig.working(), [false; 3], "{place:?}");
            assert_eq!(rig.switch(false).await, Ok(()), "{place:?}");
            assert_eq!(rig.powered(), [true, false], "{place:?}");
            assert_eq!(fs::read_dir(&rig.dir.0).expect("list").count(), 0);
        }
    }

    /// Set with the control center's tile, left with the bar's switch or the key. The kernel's
    /// block of Bluetooth is the tile's, and stays.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_set_by_the_tile_and_left_by_the_switch() {
        let mut rig = radios_on().await;
        rig.state(|_| true).await;
        rig.tile(true).await;
        assert_eq!((rig.working(), rig.tile_shows()), ([false; 3], true));
        rig.state(|state| state.airplane).await;

        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true, true, false]);
        assert!(!rig.tile_shows());
        assert!(rig.radios.lock().unwrap().blocked[BLUETOOTH]);

        // The tile lifts its own block.
        rig.tile(true).await;
        rig.tile(false).await;
        assert_eq!(rig.working(), [true; 3]);
    }

    /// Set with the bar's switch or the key, left with the control center's tile. Nothing tells
    /// NetworkManager to want Wi-Fi again, and the bar's switch, which still shows airplane mode,
    /// does.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_set_by_the_switch_and_left_by_the_tile() {
        let rig = radios_on().await;
        assert_eq!(rig.switch(true).await, Ok(()));
        assert_eq!(rig.working(), [false; 3]);
        assert!(
            !rig.tile_shows(),
            "Bluetooth is off, not blocked: the tile shows no airplane mode"
        );

        // So the first press sets it, and the second leaves it.
        rig.tile(true).await;
        assert!(rig.tile_shows());
        rig.tile(false).await;
        assert_eq!(rig.working(), [false, false, true]);
        assert!(!rig.tile_shows());

        assert_eq!(rig.switch(false).await, Ok(()));
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.listed(), None);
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
        dir: StateDir,
        bluez: Connection,
        _bus: TestBus,
    }

    async fn played() -> Played {
        let bus = TestBus::start();
        let radios = Arc::new(Mutex::new(Radios::on()));
        let adapters = bluez(&bus, &radios).await;
        let buses = Buses::at(Handle::current(), &bus.address);
        let (states, states_rx) = watch::channel(Some(network(false)));
        let (commands, commands_rx) = mpsc::unbounded_channel();
        let dir = StateDir::new();
        let file = Some(dir.file());
        Played {
            states,
            commands: commands_rx,
            requests: spawn(&Handle::current(), buses, states_rx, commands, file),
            radios,
            dir,
            bluez: adapters,
            _bus: bus,
        }
    }

    impl Played {
        async fn ask(&self, on: bool) -> oneshot::Receiver<Result<(), String>> {
            self.asked(Instant::now(), on).await
        }

        async fn asked(&self, at: Instant, on: bool) -> oneshot::Receiver<Result<(), String>> {
            let (answer, answered) = oneshot::channel();
            let asked = self.requests.send(((at, on), answer)).await;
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

        fn powered(&self) -> [bool; 2] {
            self.radios.lock().unwrap().powered
        }

        /// Three adapters that are on. The third goes on and off with the first.
        async fn three_adapters(&self) {
            self.radios.lock().unwrap().powered = [true; 2];
            let third = FakeAdapter {
                at: 0,
                radios: self.radios.clone(),
            };
            let served = self.bluez.object_server().at("/org/bluez/hci2", third);
            assert!(served.await.expect("served").is_none(), "a new object");
        }

        fn mute(&self) {
            self.radios.lock().unwrap().mute = true;
        }

        fn listed(&self) -> usize {
            let list = fs::read_to_string(self.dir.file()).unwrap_or_default();
            list.lines().count()
        }
    }

    /// [`WAIT`] is less than three adapters would take one after the other.
    #[tokio::test(flavor = "current_thread")]
    async fn adapters_that_never_answer_do_not_keep_airplane_mode_on() {
        let mut played = played().await;
        played.three_adapters().await;
        let answered = played.ask(true).await;
        let end = played.taken(true).await;
        played.states.send_replace(Some(network(true)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.listed(), 3);

        played.mute();
        let answered = played.ask(false).await;
        let end = played.taken(false).await;
        played.states.send_replace(Some(network(false)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert!(!played.dir.file().exists(), "airplane mode is over");
    }

    /// They may still go off, so they stay listed.
    #[tokio::test(flavor = "current_thread")]
    async fn adapters_that_never_answer_take_no_longer_than_one_to_go_off() {
        let mut played = played().await;
        played.three_adapters().await;
        played.mute();
        let answered = played.ask(true).await;
        let end = played.taken(true).await;
        played.states.send_replace(Some(network(true)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert_eq!(played.listed(), 3);
    }

    /// A state of before airplane mode comes after the request: it is not its end.
    #[tokio::test(flavor = "current_thread")]
    async fn an_old_state_that_comes_late_does_not_end_airplane_mode() {
        let mut played = played().await;
        let mut answered = played.ask(true).await;
        let end = played.taken(true).await;
        end.send(None).expect("awaited");
        played.states.send_replace(Some(NetworkState {
            wired: Some(true),
            ..network(false)
        }));
        let early = timeout(Duration::from_millis(300), &mut answered).await;
        assert!(early.is_err(), "airplane mode is not on yet: {early:?}");
        assert_eq!(played.powered(), [true, false], "nor is Bluetooth off");
        assert!(!played.dir.file().exists());
        played.states.send_replace(Some(network(true)));
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(
            fs::read_to_string(played.dir.file()).ok(),
            list(ADAPTERS[0])
        );

        let answered = played.ask(false).await;
        let end = played.taken(false).await;
        played.states.send_replace(Some(network(false)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.powered(), [true, false]);
    }

    /// NetworkManager refuses to leave airplane mode, so it is still on. The adapter is on again
    /// by then, and what the person does with it from there on stands.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_put_back_is_off_the_list_when_network_manager_refuses_to_leave() {
        let mut played = played().await;
        let answered = played.ask(true).await;
        let end = played.taken(true).await;
        played.states.send_replace(Some(network(true)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.powered(), [false; 2]);

        let answered = played.ask(false).await;
        let end = played.taken(false).await;
        played.states.send_replace(Some(NetworkState {
            refused: 1,
            ..network(true)
        }));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert_eq!(played.powered(), [true, false]);
        assert!(!played.dir.file().exists(), "it was put back");

        played.radios.lock().unwrap().powered = [false; 2];
        let answered = played.ask(false).await;
        let end = played.taken(false).await;
        played.states.send_replace(Some(NetworkState {
            refused: 1,
            ..network(false)
        }));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.powered(), [false; 2]);
    }

    /// The person switches the adapter on, and off again after NetworkManager refused to leave.
    #[tokio::test(flavor = "current_thread")]
    async fn an_adapter_found_on_is_off_the_list_when_network_manager_refuses_to_leave() {
        let mut played = played().await;
        let answered = played.ask(true).await;
        let end = played.taken(true).await;
        played.states.send_replace(Some(network(true)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));

        played.radios.lock().unwrap().powered = [true, false];
        let answered = played.ask(false).await;
        let end = played.taken(false).await;
        played.states.send_replace(Some(NetworkState {
            refused: 1,
            ..network(true)
        }));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert!(!played.dir.file().exists(), "it was already on");
    }

    /// A command that outlived its request is refused as the next one begins.
    #[tokio::test(flavor = "current_thread")]
    async fn a_refusal_of_an_earlier_command_is_not_this_ones() {
        let mut played = played().await;
        let answered = played.ask(true).await;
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
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.powered(), [false; 2]);
    }

    /// Its caller gives up about then, so nothing is switched behind their back.
    #[tokio::test(flavor = "current_thread")]
    async fn a_request_that_waited_too_long_switches_nothing() {
        let mut played = played().await;
        let ago = |waited| Instant::now().checked_sub(waited).expect("a clock");
        for waited in [LATEST, LATEST - Duration::from_secs(1)] {
            let answered = played.asked(ago(waited), true).await;
            let answer = timeout(WAIT, answered).await.expect("in time");
            assert!(answer.expect("answered").is_err());
            assert!(played.commands.try_recv().is_err(), "nothing was asked");
            assert_eq!(played.powered(), [true, false]);
        }

        // Behind one request that took all its time, there is still enough.
        let answered = played.asked(ago(DEADLINE), true).await;
        let end = played.taken(true).await;
        played.states.send_replace(Some(network(true)));
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.powered(), [false; 2]);
    }

    /// NetworkManager never answers: the caller hears so at the deadline, and the next request
    /// is served.
    #[tokio::test(flavor = "current_thread")]
    async fn a_radio_that_never_answers_is_an_error_at_the_deadline() {
        let mut played = played().await;
        let answered = played.ask(true).await;
        let _never = played.taken(true).await;
        let answer = timeout(DEADLINE + WAIT, answered).await.expect("in time");
        assert!(answer.expect("answered").is_err());
        assert_eq!(played.powered(), [true, false], "no airplane mode");

        let answered = played.ask(false).await;
        let end = played.taken(false).await;
        end.send(None).expect("awaited");
        let answer = timeout(WAIT, answered).await.expect("in time");
        assert_eq!(answer, Ok(Ok(())));
        assert_eq!(played.powered(), [true, false]);
    }
}
