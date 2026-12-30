//! The models the pages draw, started once per process.

use std::path::PathBuf;

use crate::audio::{self, ClientIdentity};
use crate::battery::{self, BatteryCommand, BatteryState};
use crate::bluetooth::{self, BluetoothCommand, BluetoothState};
use crate::media::{self, MediaCommand, MediaState};
use crate::network::{self, NetworkCommand, NetworkState};
use crate::Buses;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

/// The models of [`Services::detached`], with the ends the test holds.
#[cfg(feature = "testing")]
pub struct Detached {
    /// What the pages are given.
    pub services: Services,
    /// Publishes the audio model's state.
    pub audio: watch::Sender<audio::AudioState>,
    /// The audio commands the pages send.
    pub audio_commands: mpsc::UnboundedReceiver<audio::AudioCommand>,
    /// Publishes the media model's state.
    pub media: watch::Sender<MediaState>,
    /// Publishes the battery model's state.
    pub battery: watch::Sender<BatteryState>,
    /// Publishes the network model's state.
    pub network: watch::Sender<Option<NetworkState>>,
    /// Publishes the Bluetooth model's state.
    pub bluetooth: watch::Sender<Option<BluetoothState>>,
}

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
}

impl Services {
    /// Starts every model on `handle`'s runtime, sharing the one set of bus connections. The
    /// sound server knows the process as `identity`, which each program passes for itself.
    ///
    /// This registers no agent: NetworkManager's secret agent is athanor-polkit-agent's
    /// (doc_lock_and_prompts.md, LP12), which asks for every Wi-Fi password, and BlueZ's one
    /// default pairing agent is athanor-sessiond's (doc_session_daemons.md, SD24), whose
    /// `os.athanor.Agents1` a page asks to pair a device. A surface that reuses the pages calls
    /// `start` alone and its pages work. The Bluetooth model's pairing requests are dropped
    /// here: no agent of this process raises one. `Services::register_bluetooth_guest_agent`
    /// exists for the design that will let another process pair; nothing calls it.
    pub fn start(
        handle: &Handle,
        buses: &Buses,
        backlight_root: PathBuf,
        identity: ClientIdentity,
    ) -> Services {
        let battery = battery::spawn(
            handle,
            buses.clone(),
            backlight_root.clone(),
            PathBuf::from(battery::LEDS_ROOT),
        );
        let (network_state, network_commands) = network::spawn(handle, buses.clone());
        let (bluetooth_state, bluetooth_commands, _requests) =
            bluetooth::spawn(handle, buses.clone());
        Services {
            battery,
            network: (network_state, network_commands),
            bluetooth: (bluetooth_state, bluetooth_commands),
            audio: audio::spawn(handle, identity),
            media: media::spawn(handle, buses.clone()),
            backlight_root,
        }
    }

    /// Models with no bus and no sound server, for the tests of a surface that shows the pages:
    /// the test publishes each model's state, and reads the audio commands the pages send. The
    /// other models take no command.
    #[cfg(feature = "testing")]
    pub fn detached() -> Detached {
        let (audio, audio_rx) = watch::channel(audio::AudioState::default());
        let (audio_tx, audio_commands) = mpsc::unbounded_channel();
        let (media, media_rx) = watch::channel(MediaState::default());
        let (media_tx, _) = mpsc::unbounded_channel();
        let (battery, battery_rx) = watch::channel(BatteryState::default());
        let (battery_tx, _) = mpsc::unbounded_channel();
        let (network, network_rx) = watch::channel(None);
        let (network_tx, _) = mpsc::unbounded_channel();
        let (bluetooth, bluetooth_rx) = watch::channel(None);
        let (bluetooth_tx, _) = mpsc::unbounded_channel();
        Detached {
            services: Services {
                battery: (battery_rx, battery_tx),
                network: (network_rx, network_tx),
                bluetooth: (bluetooth_rx, bluetooth_tx),
                audio: (audio_rx, audio_tx),
                media: (media_rx, media_tx),
                backlight_root: PathBuf::from("/nonexistent"),
            },
            audio,
            audio_commands,
            media,
            battery,
            network,
            bluetooth,
        }
    }

    /// Registers the BlueZ pairing agent without asking to be the default, and leaves the
    /// adapter's `Pairable` alone. For a process other than athanor-sessiond: BlueZ routes a
    /// pairing to the agent of the process that started it.
    #[cfg(feature = "agents")]
    pub fn register_bluetooth_guest_agent(&self) {
        self.bluetooth
            .1
            .send(BluetoothCommand::RegisterGuestAgent)
            .ok();
    }
}
