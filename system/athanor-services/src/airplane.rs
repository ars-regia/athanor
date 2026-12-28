//! Bluetooth's part in airplane mode, which NetworkManager does not have: the adapters are
//! BlueZ's. The model of the network asks for it with its own two radios, so that the bar's
//! switch, the Network page's and the airplane key turn off the same radios. The control
//! center's tile does not come here: it has the kernel block every radio (`/dev/rfkill`).

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::time::timeout;
use zbus::fdo::{self, DBusProxy};
use zbus::names::BusName;
use zbus::{Connection, Variant};

use crate::mirror::TIMEOUT;
use crate::network::{failure, no_answer};
use crate::props::{self, Objects, OBJECT_MANAGER, PROPERTIES};

const BLUEZ: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";

/// The adapters that airplane mode turned off, to turn on again when it ends: one that the
/// person had off already stays off. What the person does with an adapter afterwards is not
/// followed: one turned on and off by hand while airplane mode is on, or after an airplane mode
/// that a radio refused, is still turned on at the end.
#[derive(Default)]
pub(crate) struct TurnedOff {
    adapters: BTreeSet<String>,
    /// Airplane mode was seen on since they went off. Until then it has not started, as when a
    /// radio refused, and it cannot have ended.
    active: bool,
}

pub(crate) type Adapters = Arc<Mutex<TurnedOff>>;

fn turned_off(adapters: &Adapters) -> MutexGuard<'_, TurnedOff> {
    adapters.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether airplane mode is on, as the model sees it between its commands: once it has ended,
/// whoever ended it, there is nothing left to turn on. An end that falls entirely within one
/// long command of the model is not seen.
pub(crate) fn seen(adapters: &Adapters, airplane: bool) {
    let mut turned_off = turned_off(adapters);
    if airplane {
        turned_off.active = true;
    } else if turned_off.active {
        *turned_off = TurnedOff::default();
    }
}

/// Turns the adapters off as airplane mode starts, and those of `adapters` on as it ends. Each is
/// asked whatever the others answer, and the first failure is returned. A computer whose BlueZ
/// is not running has no adapter to turn off. An adapter that BlueZ does not turn on as airplane
/// mode ends is not asked again: the failure is said, and the person turns it on.
pub(crate) async fn bluetooth(
    connection: &Connection,
    adapters: &Adapters,
    airplane: bool,
) -> zbus::Result<()> {
    if !airplane && turned_off(adapters).adapters.is_empty() {
        return Ok(());
    }
    let Some((owner, objects)) = no_answer(timeout(TIMEOUT, bluez(connection)).await)? else {
        return Ok(());
    };
    // Taken once BlueZ has answered: a bus that closed before leaves them for the next command.
    let to_restore = if airplane {
        BTreeSet::new()
    } else {
        std::mem::take(&mut *turned_off(adapters)).adapters
    };
    let mut outcome = Ok(());
    for (path, interfaces) in &objects {
        let Some(adapter) = interfaces.get(ADAPTER) else {
            continue;
        };
        let powered = props::get_bool(adapter, "Powered") == Some(true);
        let wanted = if airplane {
            powered
        } else {
            to_restore.contains(path)
        };
        if !wanted {
            continue;
        }
        let body = (ADAPTER, "Powered", Variant::from(!airplane));
        let call = connection.call_method(Some(&*owner), &**path, Some(PROPERTIES), "Set", &body);
        let result = no_answer(timeout(TIMEOUT, call).await).map(|_| ());
        // An adapter that has not answered yet may still turn off.
        if airplane && !matches!(result, Err(zbus::Error::MethodError(..))) {
            turned_off(adapters).adapters.insert(path.clone());
        }
        if let Err(err) = &result {
            tracing::warn!(error = %err, path, "a Bluetooth adapter stays as it was");
        }
        outcome = outcome.and(result);
    }
    outcome
}

/// BlueZ's owner and its objects; `None` while it is not running, which this never starts.
async fn bluez(connection: &Connection) -> zbus::Result<Option<(String, Objects)>> {
    let dbus = DBusProxy::new(connection).await?;
    let owner = match dbus.get_name_owner(BusName::try_from(BLUEZ)?).await {
        Ok(owner) => owner.to_string(),
        Err(fdo::Error::NameHasNoOwner(_)) => return Ok(None),
        Err(err) => return Err(err.into()),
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
        .ok_or_else(|| failure("BlueZ's objects had an unexpected type"))?;
    Ok(Some((owner, objects)))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::runtime::Handle;
    use tokio::sync::{mpsc, oneshot, watch};
    use zbus::Connection;

    use crate::network::{self, NetworkCommand, NetworkState, NM, NM_PATH, NM_ROOT};
    use crate::runtime::{Bus, Buses};
    use crate::testbus::{self, TestBus};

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
        /// The next write of `WirelessEnabled` says that it was asked, waits for the release and
        /// fails.
        hold: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
    }

    impl Radios {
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
        async fn set_wireless_enabled(&mut self, on: bool) -> zbus::fdo::Result<()> {
            let hold = self.0.lock().unwrap().hold.take();
            if let Some((asked, released)) = hold {
                asked.send(()).expect("the test waits for it");
                released.await.expect("the test releases it");
                return Err(zbus::fdo::Error::Failed("held".into()));
            }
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
        /// Refused while the kernel blocks the adapter, as BlueZ's `org.bluez.Error.Blocked`
        /// (`property_set_mode_complete`, src/adapter.c).
        #[zbus(property)]
        fn set_powered(&mut self, on: bool) -> zbus::fdo::Result<()> {
            let mut radios = self.radios.lock().unwrap();
            radios.refused("Powered")?;
            if on && radios.blocked[BLUETOOTH] {
                return Err(zbus::fdo::Error::Failed("blocked through rfkill".into()));
            }
            radios.powered[self.at] = on;
            Ok(())
        }
    }

    /// The network model on a bus with NetworkManager and, unless `bluez` is false, BlueZ. The
    /// first Bluetooth adapter is on and the second off.
    struct Rig {
        _bus: TestBus,
        nm: Connection,
        _bluez: Option<Connection>,
        buses: Buses,
        radios: Shared,
        states: watch::Receiver<Option<NetworkState>>,
        commands: mpsc::UnboundedSender<NetworkCommand>,
    }

    async fn rig(bluez: bool) -> Rig {
        let bus = TestBus::start();
        let radios = Arc::new(Mutex::new(Radios {
            blocked: [false; 3],
            wanted: [true; 2],
            powered: [true, false],
            refuse: None,
            hold: None,
        }));
        let nm = bus
            .builder()
            .serve_at(NM_ROOT, zbus::fdo::ObjectManager)
            .serve_at(NM_PATH, FakeManager(radios.clone()))
            .name(NM)
            .build()
            .await
            .expect("NetworkManager");
        let bluez = if bluez {
            let adapter = |at: usize| FakeAdapter {
                at,
                radios: radios.clone(),
            };
            let service = bus
                .builder()
                .serve_at("/", zbus::fdo::ObjectManager)
                .serve_at(ADAPTERS[0], adapter(0))
                .serve_at(ADAPTERS[1], adapter(1))
                .name("org.bluez")
                .build();
            Some(service.await.expect("BlueZ"))
        } else {
            None
        };
        let buses = Buses::at(Handle::current(), &bus.address);
        let (states, commands) = network::spawn(&Handle::current(), buses.clone());
        let mut rig = Rig {
            _bus: bus,
            nm,
            _bluez: bluez,
            buses,
            radios,
            states,
            commands,
        };
        rig.state(|_| true).await;
        rig
    }

    impl Rig {
        async fn state(&mut self, wanted: impl Fn(&NetworkState) -> bool) -> NetworkState {
            let reached = self
                .states
                .wait_for(|state| state.as_ref().is_some_and(&wanted));
            tokio::time::timeout(testbus::WAIT, reached)
                .await
                .expect("the state in time")
                .expect("the model is running")
                .clone()
                .expect("a state")
        }

        /// The bar's switch, the page's or the key, once the command has ended: commands run in
        /// order, so the question after it has its answer.
        async fn switch(&self, on: bool) {
            self.commands.send(NetworkCommand::Airplane(on)).unwrap();
            let (reply, answer) = oneshot::channel();
            self.commands
                .send(NetworkCommand::Details("/none".into(), reply))
                .unwrap();
            tokio::time::timeout(testbus::WAIT, answer)
                .await
                .expect("the command ended in time")
                .expect("answered");
        }

        /// The model's connection closes, and the model has noticed.
        async fn cut(&mut self) {
            testbus::cut(&self.buses, Bus::System).await;
            let gone = self.states.wait_for(Option::is_none);
            tokio::time::timeout(testbus::WAIT, gone)
                .await
                .expect("hidden in time")
                .expect("the model is running");
        }

        /// The control center's tile, and what NetworkManager says of it.
        async fn tile(&self, on: bool) {
            self.radios.lock().unwrap().tile(on);
            let object = self
                .nm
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

        fn working(&self) -> [bool; 3] {
            self.radios.lock().unwrap().working()
        }

        fn powered(&self) -> [bool; 2] {
            self.radios.lock().unwrap().powered
        }

        fn tile_shows(&self) -> bool {
            self.radios.lock().unwrap().tile_shows()
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_switches_bluetooth_off_and_leaving_it_puts_it_back() {
        let mut rig = rig(true).await;
        rig.switch(true).await;
        assert_eq!(rig.working(), [false; 3]);
        rig.state(|state| state.airplane).await;
        rig.switch(false).await;
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(
            rig.powered(),
            [true, false],
            "an adapter that was off before stays off"
        );
        assert_eq!(rig.state(|state| !state.airplane).await.refused, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_second_command_and_a_new_connection_keep_what_to_put_back() {
        let mut rig = rig(true).await;
        rig.switch(true).await;
        rig.switch(true).await;
        rig.cut().await;
        rig.state(|state| state.airplane).await;
        rig.switch(false).await;
        assert_eq!(rig.powered(), [true, false]);

        // Put back once: the person's own choice stands the next time.
        rig.radios.lock().unwrap().powered = [false; 2];
        rig.switch(true).await;
        rig.switch(false).await;
        assert_eq!(rig.powered(), [false; 2]);
    }

    /// Airplane mode ends too when a program turns Wi-Fi on: what the person did with Bluetooth
    /// since then stands the next time.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_left_another_way_leaves_nothing_to_put_back() {
        let mut rig = rig(true).await;
        rig.switch(true).await;
        rig.commands.send(NetworkCommand::Wireless(true)).unwrap();
        rig.state(|state| !state.airplane).await;
        assert_eq!(rig.powered(), [false; 2], "the person leaves it off");
        rig.switch(true).await;
        rig.switch(false).await;
        assert_eq!(rig.powered(), [false; 2]);
    }

    /// The same, when the person turns Wi-Fi off by itself: mobile broadband stayed off, so the
    /// switch shows airplane mode again without a command for it.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_that_came_back_by_itself_has_nothing_to_put_back() {
        let mut rig = rig(true).await;
        rig.switch(true).await;
        rig.commands.send(NetworkCommand::Wireless(true)).unwrap();
        rig.state(|state| !state.airplane).await;
        rig.commands.send(NetworkCommand::Wireless(false)).unwrap();
        rig.state(|state| state.airplane).await;
        rig.switch(false).await;
        assert_eq!(rig.working(), [true, true, false]);
    }

    /// The bus closes before NetworkManager answers: airplane mode is still on, and the next
    /// command puts the adapter back.
    #[tokio::test(flavor = "current_thread")]
    async fn a_bus_that_closes_as_airplane_mode_ends_keeps_what_to_put_back() {
        let mut rig = rig(true).await;
        rig.switch(true).await;
        let (asked, was_asked) = oneshot::channel();
        let (release, released) = oneshot::channel();
        rig.radios.lock().unwrap().hold = Some((asked, released));
        rig.commands.send(NetworkCommand::Airplane(false)).unwrap();
        tokio::time::timeout(testbus::WAIT, was_asked)
            .await
            .expect("asked in time")
            .expect("NetworkManager is running");
        rig.cut().await;
        release.send(()).expect("the write is still held");
        rig.state(|state| state.airplane).await;
        rig.switch(false).await;
        assert_eq!(rig.powered(), [true, false]);
    }

    /// Wi-Fi refuses, and the person asks again: the same airplane mode, whose adapter is put
    /// back.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_asked_again_after_a_refusal_keeps_what_to_put_back() {
        let mut rig = rig(true).await;
        rig.radios.lock().unwrap().refuse = Some("WirelessEnabled");
        rig.switch(true).await;
        rig.state(|state| state.refused == 1).await;
        rig.radios.lock().unwrap().refuse = None;
        rig.switch(true).await;
        assert_eq!(rig.working(), [false; 3]);
        rig.switch(false).await;
        assert_eq!(rig.powered(), [true, false]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_radio_that_refuses_is_counted_and_leaves_no_other_on() {
        for (property, left) in [
            ("WirelessEnabled", [true, false, false]),
            ("WwanEnabled", [false, true, false]),
            ("Powered", [false, false, true]),
        ] {
            let mut rig = rig(true).await;
            rig.radios.lock().unwrap().refuse = Some(property);
            rig.switch(true).await;
            assert_eq!(rig.working(), left, "{property} refused");
            rig.state(|state| state.refused == 1).await;
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_computer_without_bluez_has_no_bluetooth_to_switch() {
        let mut rig = rig(false).await;
        rig.switch(true).await;
        assert_eq!(rig.state(|state| state.airplane).await.refused, 0);
        rig.switch(false).await;
        assert_eq!(rig.state(|state| !state.airplane).await.refused, 0);
    }

    /// Set with the control center's tile, left with the bar's switch or the key. The kernel's
    /// block of Bluetooth is the tile's, and stays.
    #[tokio::test(flavor = "current_thread")]
    async fn airplane_mode_set_by_the_tile_and_left_by_the_switch() {
        let mut rig = rig(true).await;
        rig.tile(true).await;
        assert_eq!((rig.working(), rig.tile_shows()), ([false; 3], true));
        rig.state(|state| state.airplane).await;

        rig.switch(false).await;
        assert_eq!(rig.working(), [true, true, false]);
        assert!(!rig.tile_shows());
        assert_eq!(rig.state(|state| !state.airplane).await.refused, 0);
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
        let mut rig = rig(true).await;
        rig.switch(true).await;
        rig.state(|state| state.airplane).await;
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
        assert!(rig.state(|_| true).await.airplane);

        rig.switch(false).await;
        assert_eq!(rig.working(), [true; 3]);
        assert_eq!(rig.state(|state| !state.airplane).await.refused, 0);
    }
}
