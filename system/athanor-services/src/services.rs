//! The models the pages draw, started once per process.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use crate::battery::{self, BatteryCommand, BatteryState};
use crate::bluetooth::{self, BluetoothCommand, BluetoothState};
use crate::media::{self, MediaCommand, MediaState};
use crate::network::{self, NetworkCommand, NetworkState, PasswordPrompt};
use crate::{audio, Buses};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

/// Each model as its `spawn` returns it: the state it publishes and the queue of commands it
/// takes. A send fails only when the model has ended.
#[derive(Clone)]
pub struct Services {
    pub battery: (
        watch::Receiver<BatteryState>,
        mpsc::UnboundedSender<BatteryCommand>,
    ),
    pub network: (
        watch::Receiver<Option<NetworkState>>,
        mpsc::UnboundedSender<NetworkCommand>,
    ),
    pub bluetooth: (
        watch::Receiver<Option<BluetoothState>>,
        mpsc::UnboundedSender<BluetoothCommand>,
    ),
    pub audio: (
        watch::Receiver<audio::AudioState>,
        mpsc::UnboundedSender<audio::AudioCommand>,
    ),
    pub media: (
        watch::Receiver<MediaState>,
        mpsc::UnboundedSender<MediaCommand>,
    ),
    /// The sysfs directory the backlight is read from again when the battery page opens.
    pub backlight_root: PathBuf,
    /// The password prompts of NetworkManager: the first network page takes the receiver.
    pub password_prompts: Rc<RefCell<Option<mpsc::Receiver<PasswordPrompt>>>>,
}

impl Services {
    /// Starts every model on `handle`'s runtime, sharing the one set of bus connections.
    ///
    /// This registers no agent: NetworkManager takes one secret agent per session, which
    /// belongs to the bar (doc_control_center.md), and BlueZ's one default pairing agent is
    /// athanor-sessiond's (doc_session_daemons.md, SD24), whose `os.athanor.Agents1` a page
    /// asks to pair a device. A surface that reuses the pages calls `start` alone and its pages
    /// work. The Bluetooth model's pairing requests are dropped here: no agent of this process
    /// raises one. [`Services::register_bluetooth_guest_agent`] exists for the design that will
    /// let another process pair; nothing calls it. A NetworkManager password is answered by the
    /// bar's agent when the bar runs.
    pub fn start(handle: &Handle, buses: &Buses, backlight_root: PathBuf) -> Services {
        let battery = battery::spawn(
            handle,
            buses.clone(),
            backlight_root.clone(),
            PathBuf::from(battery::LEDS_ROOT),
        );
        let (network_state, network_commands, prompts) = network::spawn(handle, buses.clone());
        let (bluetooth_state, bluetooth_commands, _requests) =
            bluetooth::spawn(handle, buses.clone());
        Services {
            battery,
            network: (network_state, network_commands),
            bluetooth: (bluetooth_state, bluetooth_commands),
            audio: audio::spawn(handle),
            media: media::spawn(handle, buses.clone()),
            backlight_root,
            password_prompts: Rc::new(RefCell::new(Some(prompts))),
        }
    }

    /// Registers the NetworkManager secret agent. Only the bar calls this.
    pub fn register_network_agent(&self) {
        // A send fails only when the model has ended, and then there is nothing to register.
        self.network.1.send(NetworkCommand::RegisterAgent).ok();
    }

    /// Registers the BlueZ pairing agent without asking to be the default, and leaves the
    /// adapter's `Pairable` alone. For a process other than athanor-sessiond: BlueZ routes a
    /// pairing to the agent of the process that started it.
    pub fn register_bluetooth_guest_agent(&self) {
        self.bluetooth
            .1
            .send(BluetoothCommand::RegisterGuestAgent)
            .ok();
    }
}
