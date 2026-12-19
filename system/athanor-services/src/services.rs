//! The models the pages draw, started once per process.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use crate::battery::{self, BatteryCommand, BatteryState};
use crate::bluetooth::{self, BluetoothCommand, BluetoothState, PairingRequest};
use crate::media::{self, MediaCommand, MediaState};
use crate::network::{self, NetworkCommand, NetworkState, PasswordPrompt};
use crate::{audio, Buses};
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
    /// The password prompts of NetworkManager: the first network page takes the receiver.
    pub password_prompts: Rc<RefCell<Option<mpsc::Receiver<PasswordPrompt>>>>,
    /// The pairing requests of BlueZ's agent: the first Bluetooth page takes the receiver.
    pub pairing_requests: Rc<RefCell<Option<mpsc::Receiver<PairingRequest>>>>,
}

impl Services {
    /// Starts every model on `handle`'s runtime, sharing the one set of bus connections.
    ///
    /// This registers no agent: NetworkManager takes one secret agent and BlueZ one default
    /// pairing agent per session, and those belong to the bar (doc_control_center.md). A
    /// surface that reuses the pages calls `start` alone and its pages work. A surface other
    /// than the bar does not pair yet: its Bluetooth page is `without_pairing`, because a
    /// pairing needs a bondable adapter and the bar's model clears `Pairable`.
    /// [`Services::register_bluetooth_guest_agent`] exists for the design that will let one;
    /// nothing calls it. A NetworkManager password is answered by the bar's agent when the bar
    /// runs.
    pub fn start(handle: &Handle, buses: &Buses, backlight_root: PathBuf) -> Services {
        let battery = battery::spawn(
            handle,
            buses.clone(),
            backlight_root.clone(),
            PathBuf::from(battery::LEDS_ROOT),
        );
        let (network_state, network_commands, prompts) = network::spawn(handle, buses.clone());
        let (bluetooth_state, bluetooth_commands, requests) =
            bluetooth::spawn(handle, buses.clone());
        Services {
            battery,
            network: (network_state, network_commands),
            bluetooth: (bluetooth_state, bluetooth_commands),
            audio: audio::spawn(handle),
            media: media::spawn(handle, buses.clone()),
            backlight_root,
            password_prompts: Rc::new(RefCell::new(Some(prompts))),
            pairing_requests: Rc::new(RefCell::new(Some(requests))),
        }
    }

    /// Models with no bus and no sound server, for the tests of a surface that shows the pages:
    /// the test publishes the audio and media states, and reads the audio commands the pages
    /// send. The other models are ended from the start.
    #[cfg(feature = "testing")]
    pub fn detached() -> Detached {
        let (audio, audio_rx) = watch::channel(audio::AudioState::default());
        let (audio_tx, audio_commands) = mpsc::unbounded_channel();
        let (media, media_rx) = watch::channel(MediaState::default());
        let (media_tx, _) = mpsc::unbounded_channel();
        let (_, battery_rx) = watch::channel(BatteryState::default());
        let (battery_tx, _) = mpsc::unbounded_channel();
        let (_, network_rx) = watch::channel(None);
        let (network_tx, _) = mpsc::unbounded_channel();
        let (_, bluetooth_rx) = watch::channel(None);
        let (bluetooth_tx, _) = mpsc::unbounded_channel();
        let (_, prompts) = mpsc::channel(1);
        let (_, requests) = mpsc::channel(1);
        Detached {
            services: Services {
                battery: (battery_rx, battery_tx),
                network: (network_rx, network_tx),
                bluetooth: (bluetooth_rx, bluetooth_tx),
                audio: (audio_rx, audio_tx),
                media: (media_rx, media_tx),
                backlight_root: PathBuf::from("/nonexistent"),
                password_prompts: Rc::new(RefCell::new(Some(prompts))),
                pairing_requests: Rc::new(RefCell::new(Some(requests))),
            },
            audio,
            audio_commands,
            media,
        }
    }

    /// Registers the NetworkManager secret agent. Only the bar calls this.
    pub fn register_network_agent(&self) {
        // A send fails only when the model has ended, and then there is nothing to register.
        self.network.1.send(NetworkCommand::RegisterAgent).ok();
    }

    /// Registers the BlueZ pairing agent as the default. Only the bar calls this.
    pub fn register_bluetooth_agent(&self) {
        self.bluetooth.1.send(BluetoothCommand::RegisterAgent).ok();
    }

    /// Registers the BlueZ pairing agent without asking to be the default, and leaves the
    /// adapter's `Pairable` alone. For a surface other than the bar: BlueZ routes a pairing to
    /// the agent of the process that started it.
    pub fn register_bluetooth_guest_agent(&self) {
        self.bluetooth
            .1
            .send(BluetoothCommand::RegisterGuestAgent)
            .ok();
    }
}
