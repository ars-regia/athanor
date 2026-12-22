//! The sound server (doc_bar.md, BR3; doc_control_center.md, CC3; doc_settings.md, SE10): output
//! and input volumes, mutes, balances and the default devices, the playback streams of the
//! applications and the profiles of the cards, as the audio pages show them. `pipewire-pulse` serves the
//! PulseAudio protocol; libpulse's threaded main loop runs it on a thread of its own, so no
//! call on the sound server ever waits on a Tokio worker or on the thread that draws.
//!
//! The thread owns the context. A libpulse callback only copies data out: into the state, or
//! as an [`Event`] for the thread. Commands and introspection run under the main loop's lock.
//! A lost server publishes the empty state, and the thread connects again with [`backoff`];
//! while the server is healthy nothing retries.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self as events, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use athanor_style::dconf::{self, Changes, Value};
use athanor_unit::text::{line, NAME_CHARS};
use libpulse_binding::callbacks::ListResult;
use libpulse_binding::channelmap::Map;
use libpulse_binding::context::introspect::{CardInfo, CardPortInfo, SinkInputInfo};
use libpulse_binding::context::subscribe::{Facility, InterestMaskSet};
use libpulse_binding::context::{Context, FlagSet, State};
use libpulse_binding::def::{DevicePortType, PortAvailable};
use libpulse_binding::direction::FlagSet as Direction;
use libpulse_binding::mainloop::threaded::Mainloop;
use libpulse_binding::proplist::{properties, Proplist};
use libpulse_binding::volume::{ChannelVolumes, Volume};
use tokio::io::unix::AsyncFd;
use tokio::io::Interest;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, watch};

use crate::headset::{self, Choice, Plan};

/// The sound server's 100 %, `PA_VOLUME_NORM`.
pub const NORMAL: u32 = 0x10000;
/// The highest volume the model reads or sets, in percent: CC5's opt-in amplifies up to 150 %
/// (doc_control_center.md CC5, doc_osd.md OD6). A surface takes the output's ceiling from
/// [`AudioState::output_ceiling`]; the other sliders stop at 100 %.
pub const MAX_PERCENT: f64 = 150.0;
/// CC5's opt-in, GNOME's key: whether the output may be set above 100 %.
const SOUND_SCHEMA: &str = "org.gnome.desktop.sound";
const AMPLIFY_KEY: &str = "allow-volume-above-100-percent";
pub const MAX_DEVICES: usize = 16;
/// The most playback streams the model lists; the cards are as many as [`MAX_DEVICES`].
pub const MAX_STREAMS: usize = 32;
/// The most profiles the model lists for one card.
pub const MAX_PROFILES: usize = 64;
/// The most ports the model lists for one card.
pub const MAX_PORTS: usize = 32;
/// The introspection calls of one refresh: the two defaults, sinks, sources, streams and cards.
const CALLS: u8 = 6;
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(30);

/// A volume as a percentage, up to [`MAX_PERCENT`].
pub fn percent(raw: u32) -> f64 {
    (f64::from(raw) * 100.0 / f64::from(NORMAL)).clamp(0.0, MAX_PERCENT)
}

pub fn raw(percent: f64) -> u32 {
    let percent = if percent.is_finite() {
        percent.clamp(0.0, MAX_PERCENT)
    } else {
        0.0
    };
    // At most 1.5 NORMAL, so the cast cannot truncate.
    (percent * f64::from(NORMAL) / 100.0).round() as u32
}

pub fn output_icon(percent: f64, muted: bool) -> &'static str {
    match percent {
        _ if muted || percent <= 0.0 => "audio-volume-muted-symbolic",
        p if p < 34.0 => "audio-volume-low-symbolic",
        p if p < 67.0 => "audio-volume-medium-symbolic",
        _ => "audio-volume-high-symbolic",
    }
}

pub fn input_icon(muted: bool) -> &'static str {
    if muted {
        "microphone-disabled-symbolic"
    } else {
        "audio-input-microphone-symbolic"
    }
}

/// The description when there is a usable one, else the device's name. Descriptions come from
/// other processes: they are sanitised here.
pub fn device_label(description: Option<&str>, name: &str) -> String {
    description
        .map(|text| line(text, NAME_CHARS))
        .filter(|text| !text.trim().is_empty())
        .unwrap_or_else(|| line(name, NAME_CHARS))
}

/// One output or input device.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// The sound server's name, to address it.
    pub name: String,
    pub label: String,
    pub percent: f64,
    pub muted: bool,
    /// From -100, all to the left, to 100, all to the right; none for a device without a left
    /// and a right channel, such as a mono one.
    pub balance: Option<f64>,
    /// The [`Card::index`] of the device's card, among [`AudioState::cards`]; none for a device
    /// without one, such as a null sink.
    pub card: Option<u32>,
}

/// One application's playback stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    /// The sound server's index, to address it.
    pub index: u32,
    /// The application's name, else the stream's.
    pub label: String,
    /// The stream's volume, in percent of the server's 100 %.
    pub percent: f64,
    /// Whether the stream is muted.
    pub muted: bool,
}

/// One profile a card offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The sound server's name, to address it.
    pub name: String,
    /// The description, else the name.
    pub label: String,
}

/// A sound card, and the profiles it offers now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    /// The sound server's index, which [`Device::card`] names.
    pub index: u32,
    /// The sound server's name, to address it.
    pub name: String,
    /// The description, else the name: what names the card when it carries no device.
    pub label: String,
    /// The profiles available now, and the active one whether or not it is.
    pub profiles: Vec<Profile>,
    /// The name of the active profile.
    pub active: Option<String>,
    /// The card's ports, for the combo jack's question ([`headset`]).
    pub ports: Vec<Port>,
}

/// What a port is for, as the server types it; only the kinds the combo jack's question reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortKind {
    /// An output for headphones.
    Headphones,
    /// A headset's microphone.
    Headset,
    /// Any other microphone.
    Mic,
    /// Every other kind.
    Other,
}

/// One port of a card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    /// The sound server's name, to select it.
    pub name: String,
    /// An input, else an output.
    pub input: bool,
    /// What the port is for.
    pub kind: PortKind,
    /// Plugged in, or of unknown state: not reported unplugged.
    pub available: bool,
    /// The ports whose availability the server can only report together, a combo jack's.
    pub group: Option<String>,
    /// The profiles that carry the port, from the highest priority down.
    pub profiles: Vec<String>,
}

/// The device the module controls: the default one, else the first.
pub fn chosen(devices: &[Device], default: Option<&str>) -> Option<usize> {
    default
        .and_then(|name| devices.iter().position(|device| device.name == name))
        .or_else(|| (!devices.is_empty()).then_some(0))
}

/// What the audio module shows. Empty while the server is away.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioState {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub default_output: Option<String>,
    pub default_input: Option<String>,
    /// The applications' playback streams whose volume can be set.
    pub streams: Vec<Stream>,
    /// The sound cards.
    pub cards: Vec<Card>,
    /// Counts the commands the sound server refused or could not take: the state is published
    /// again after each, so a reader that sees this change knows its last action did not
    /// complete. Beyond the plan's fields, so the bar keeps its "action did not complete" note.
    pub refused: u32,
    /// The server was reached and listed, or found away: the module shows what it will keep
    /// showing. Beyond the plan's fields, as in the other models.
    pub settled: bool,
    /// Counts the times the server was reached; it changes when the server returns after a
    /// loss, so a reader can apply again what the server forgot (mono audio's message).
    pub connection: u32,
    /// CC5's opt-in, `org.gnome.desktop.sound allow-volume-above-100-percent`: the output may be
    /// set above 100 %. Followed in dconf, whether or not the server is there.
    pub amplified: bool,
}

impl AudioState {
    /// The highest volume a surface may set an output to, in percent: [`MAX_PERCENT`] with
    /// [`AudioState::amplified`], else 100.
    pub fn output_ceiling(&self) -> f64 {
        if self.amplified {
            MAX_PERCENT
        } else {
            100.0
        }
    }

    /// The volume to send when a person moves an output's slider from `current` to `wanted`: at
    /// most [`AudioState::output_ceiling`], or `current` when it is above already, so that a
    /// volume amplified elsewhere is kept or lowered and never raised.
    pub fn output_percent(&self, wanted: f64, current: f64) -> u32 {
        // Down, so that a volume between two percents is not raised by the rounding. Between 0
        // and `MAX_PERCENT`, so the cast cannot truncate; NaN is 0.
        let top = self.output_ceiling().max(current.min(MAX_PERCENT)).floor();
        wanted.round().clamp(0.0, top) as u32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioCommand {
    /// `percent` of the server's 100 %, from 0 to [`MAX_PERCENT`]; the balance between
    /// channels is kept.
    Volume {
        sink: bool,
        name: String,
        percent: u32,
    },
    Mute {
        sink: bool,
        name: String,
        on: bool,
    },
    Default {
        sink: bool,
        name: String,
    },
    /// A playback stream's volume, as [`AudioCommand::Volume`] sets a device's.
    StreamVolume {
        /// The stream's [`Stream::index`].
        index: u32,
        /// From 0 to [`MAX_PERCENT`].
        percent: u32,
    },
    /// A playback stream's mute.
    StreamMute {
        /// The stream's [`Stream::index`].
        index: u32,
        /// Whether the stream is muted.
        on: bool,
    },
    /// A device's balance; the loudest channel keeps its volume. Refused for a device without
    /// one.
    Balance {
        /// An output device, else an input one.
        sink: bool,
        /// The device's [`Device::name`].
        name: String,
        /// From -100, all to the left, to 100, all to the right.
        percent: i32,
    },
    /// A card's profile; anything but one [`Card::profiles`] lists is refused.
    Profile {
        /// The card's [`Card::name`].
        card: String,
        /// The profile's [`Profile::name`].
        profile: String,
    },
    /// What was plugged into a card's combo jack (doc_session_daemons.md SD15): the ports
    /// [`headset::plan`] selects, after the profile that carries them when the active one does
    /// not. Refused for a card with nothing plugged into such a jack.
    Headset {
        /// The card's [`Card::index`].
        card: u32,
        /// What the person said was plugged in.
        choice: Choice,
    },
    /// Mono output (doc_accessibility.md AX19): pipewire-pulse's `force-mono-output` message,
    /// which mixes what its clients play down to one channel.
    Mono(bool),
}

/// The wait before reconnection number `attempt`, counted from 0: one second, doubling to
/// thirty.
pub fn backoff(attempt: u32) -> Duration {
    FIRST_RETRY
        .checked_mul(1u32.checked_shl(attempt).unwrap_or(u32::MAX))
        .map_or(LAST_RETRY, |delay| delay.min(LAST_RETRY))
}

/// What wakes the audio thread.
enum Event {
    Command(AudioCommand),
    /// The context's state changed.
    Context,
    /// A sink, a source, a stream, a card or the server changed, or a refresh was asked for
    /// while one ran.
    Changed,
    Quit,
}

/// What a volume belongs to: a device, by direction and name, or a stream, by index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Target {
    Device(bool, String),
    Stream(u32),
}

/// A volume and the channel map it is read with.
type Levels = (ChannelVolumes, Map);

/// What the introspection calls of one refresh gather.
#[derive(Default)]
struct Gathering {
    active: bool,
    /// An event arrived during the refresh: refresh again once it ends.
    stale: bool,
    remaining: u8,
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    default_output: Option<String>,
    default_input: Option<String>,
    streams: Vec<Stream>,
    cards: Vec<Card>,
    volumes: HashMap<Target, Levels>,
    /// The ports each device carries.
    ports: HashMap<Target, Vec<String>>,
    /// It began after the server took a balance or a profile, so it reads what that left and
    /// is published whatever it finds ([`Shared::answer`]).
    answered: bool,
}

/// Who the process is to the sound server, as `pactl list clients` and PipeWire's policy see it:
/// each program that starts the model names itself, never the bar on another's behalf (#2074).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientIdentity {
    /// The program's name, libpulse's `application.name`: `athanor-osd`.
    pub name: &'static str,
    /// Its reverse-DNS application id, `application.id`: `os.athanor.Osd`.
    pub id: &'static str,
}

/// The client properties the context of `identity` carries.
fn client_properties(identity: ClientIdentity) -> [(&'static str, &'static str); 2] {
    [
        (properties::APPLICATION_NAME, identity.name),
        (properties::APPLICATION_ID, identity.id),
    ]
}

struct Shared {
    identity: ClientIdentity,
    state: watch::Sender<AudioState>,
    gathering: Mutex<Gathering>,
    /// The volumes of the last refresh, to scale or balance for a command.
    volumes: Mutex<HashMap<Target, Levels>>,
    /// The ports each device carried at the last refresh, to select one on its device.
    ports: Mutex<HashMap<Target, Vec<String>>>,
    /// A headset choice waiting on its card: for the profile it asked for, then for the devices
    /// that carry its ports. Carried out again at each refresh that finds the profile active.
    headset: Mutex<Option<PendingHeadset>>,
    /// The server took a balance or a profile: the next refresh to begin is published even when
    /// it finds nothing changed, so a control the person moved goes back to what stands.
    answered: AtomicBool,
    /// The times the server was reached, published as [`AudioState::connection`].
    connections: AtomicU32,
    events: events::Sender<Event>,
}

/// The refreshes a headset choice whose profile is active waits for the devices that carry its
/// ports, which pipewire-pulse can list a refresh or more after the card reports the profile.
const HEADSET_REFRESHES: u8 = 5;

/// How long after its profile was asked for a headset choice may still be carried out: older,
/// it is dropped and refused, so it never selects ports long after the person answered.
const HEADSET_WAIT: Duration = Duration::from_secs(5);

/// A headset choice that switched its card's profile ([`Shared::headset`]).
#[derive(Clone, Debug, PartialEq)]
struct PendingHeadset {
    card: u32,
    choice: Choice,
    profile: String,
    /// When the profile was asked for; it also tells this choice from a later one.
    since: Instant,
    /// The refreshes it has waited with the profile active, up to [`HEADSET_REFRESHES`].
    refreshes: u8,
}

impl PendingHeadset {
    /// Whether it was asked for too long ago to be carried out ([`HEADSET_WAIT`]).
    fn expired(&self) -> bool {
        self.since.elapsed() >= HEADSET_WAIT
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A callback cannot panic while holding it (`panic = "abort"`); the data stays valid.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn refuse(&self, what: &str) {
        tracing::warn!("the sound server refused an action: {what}");
        self.state.send_modify(|state| state.refused += 1);
    }

    /// The server is away: the module hides, and what was gathered is forgotten.
    fn publish_empty(&self) {
        *locked(&self.gathering) = Gathering::default();
        locked(&self.volumes).clear();
        locked(&self.ports).clear();
        *locked(&self.headset) = None;
        self.state.send_if_modified(|state| {
            let next = AudioState {
                refused: state.refused,
                settled: true,
                connection: state.connection,
                amplified: state.amplified,
                ..AudioState::default()
            };
            let changed = *state != next;
            *state = next;
            changed
        });
    }

    /// Starts a refresh's calls; false while one runs, which then runs once more at its end.
    fn begin(&self) -> bool {
        let mut gathering = locked(&self.gathering);
        if gathering.active {
            gathering.stale = true;
            return false;
        }
        *gathering = Gathering {
            active: true,
            remaining: CALLS,
            answered: self.answered.swap(false, Ordering::Relaxed),
            ..Gathering::default()
        };
        true
    }

    /// One of the calls ended; the last one publishes.
    fn finished_one(&self) {
        let mut gathering = locked(&self.gathering);
        gathering.remaining = gathering.remaining.saturating_sub(1);
        if gathering.remaining > 0 {
            return;
        }
        let done = std::mem::take(&mut *gathering);
        drop(gathering);
        *locked(&self.volumes) = done.volumes;
        *locked(&self.ports) = done.ports;
        let answered = done.answered;
        self.state.send_if_modified(|state| {
            let next = AudioState {
                outputs: done.outputs,
                inputs: done.inputs,
                default_output: done.default_output,
                default_input: done.default_input,
                streams: done.streams,
                cards: done.cards,
                refused: state.refused,
                settled: true,
                connection: self.connections.load(Ordering::Relaxed),
                amplified: state.amplified,
            };
            let changed = *state != next;
            *state = next;
            changed || answered
        });
        if done.stale {
            self.events.send(Event::Changed).ok();
        }
        // The profile a headset choice asked for is active: the ports follow, on what this
        // refresh read. The choice stays pending until they are set or it is refused, and one
        // asked for too long ago is refused here, never carried out late.
        let pending = {
            let mut pending = locked(&self.headset);
            if pending.as_ref().is_some_and(PendingHeadset::expired) {
                *pending = None;
                drop(pending);
                return self.refuse("a headset choice whose ports did not come in time");
            }
            pending.clone()
        };
        if let Some(PendingHeadset {
            card,
            choice,
            profile,
            ..
        }) = pending
        {
            let active = self.state.borrow().cards.iter().any(|known| {
                known.index == card && known.active.as_deref() == Some(profile.as_str())
            });
            if active {
                self.events
                    .send(Event::Command(AudioCommand::Headset { card, choice }))
                    .ok();
            }
        }
    }

    fn completion(self: &Arc<Self>, what: &'static str) -> Box<dyn FnMut(bool)> {
        let shared = self.clone();
        Box::new(move |ok| {
            if !ok {
                shared.refuse(what);
            }
        })
    }

    /// As [`Shared::completion`], and a command the server took is followed by a refresh that
    /// is published whatever it finds: a balance at no volume, or a profile already active,
    /// changes nothing the server reports.
    fn answer(self: &Arc<Self>, what: &'static str) -> Box<dyn FnMut(bool)> {
        let shared = self.clone();
        Box::new(move |ok| {
            if !ok {
                return shared.refuse(what);
            }
            shared.answered.store(true, Ordering::Relaxed);
            shared.events.send(Event::Changed).ok();
        })
    }

    /// [`Shared::answer`] for the profile the pending headset choice asked for, built right
    /// after [`Shared::headset_plan`] set it. Refused, that choice is dropped, so a later switch
    /// to the profile by hand selects no ports; a newer choice pending by then is kept.
    fn headset_profile_answer(self: &Arc<Self>) -> Box<dyn FnMut(bool)> {
        let shared = self.clone();
        let asked = locked(&self.headset).as_ref().map(|asked| asked.since);
        let mut answer = self.answer("headset profile");
        Box::new(move |ok| {
            if !ok {
                let mut pending = locked(&shared.headset);
                if pending.as_ref().map(|pending| pending.since) == asked {
                    *pending = None;
                }
            }
            answer(ok);
        })
    }

    /// What a headset choice comes to on what the last refresh read: the card's name and the
    /// plan, or none when it is refused, and counted, or waits. A choice whose profile is
    /// active waits for the devices that carry its ports while the jack stays plugged, up to
    /// [`HEADSET_REFRESHES`] refreshes and [`HEADSET_WAIT`], then is refused once.
    fn headset_plan(&self, (card, choice): (u32, Choice)) -> Option<(String, Plan)> {
        let state = self.state.borrow().clone();
        let Some(known) = state.cards.iter().find(|known| known.index == card) else {
            self.refuse("a headset choice for a card that is not known");
            return None;
        };
        let ports = locked(&self.ports).clone();
        let planned = headset::plan(known, choice, |input, port| {
            carrier(&state, &ports, card, (input, port))
        });
        let mut pending = locked(&self.headset);
        let why = match planned {
            Ok(Plan::Profile(profile)) => {
                *pending = Some(PendingHeadset {
                    card,
                    choice,
                    profile: profile.clone(),
                    since: Instant::now(),
                    refreshes: 0,
                });
                return Some((known.name.clone(), Plan::Profile(profile)));
            }
            Ok(plan) => {
                *pending = None;
                return Some((known.name.clone(), plan));
            }
            Err(why) => why,
        };
        let waiting = pending.as_mut().filter(|waiting| {
            waiting.card == card
                && waiting.choice == choice
                && known.active.as_deref() == Some(waiting.profile.as_str())
        });
        // Unplugged since, the jack asks again: the old choice is dropped at once.
        let plugged = headset::combo(known).is_some();
        match waiting {
            Some(waiting)
                if plugged && waiting.refreshes < HEADSET_REFRESHES && !waiting.expired() =>
            {
                waiting.refreshes = waiting.refreshes.saturating_add(1);
                return None;
            }
            Some(_) => *pending = None,
            None => {}
        }
        drop(pending);
        self.refuse(why);
        None
    }
}

fn device(
    name: &str,
    description: Option<&str>,
    (volume, map): &Levels,
    muted: bool,
    card: Option<u32>,
) -> Device {
    Device {
        name: name.to_owned(),
        label: device_label(description, name),
        percent: percent(volume.max().0),
        muted,
        balance: balance(volume, map),
        card,
    }
}

/// The balance of `volume` from -100, all to the left, to 100, all to the right; none for a
/// map without a left and a right channel.
fn balance(volume: &ChannelVolumes, map: &Map) -> Option<f64> {
    map.can_balance()
        .then(|| (f64::from(volume.get_balance(map)) * 100.0).round())
}

/// Whether a stream is an application's row: it has a volume the person can set, and it is no
/// event sound, whose volume is the event-sounds setting and whose short life would rebuild the
/// pages that list the streams.
fn listed(proplist: &Proplist, has_volume: bool, volume_writable: bool) -> bool {
    has_volume
        && volume_writable
        && proplist.get_str(properties::MEDIA_ROLE).as_deref() != Some("event")
}

/// A stream as its application names it. Names come from other processes: they are sanitised.
fn stream(info: &SinkInputInfo) -> Stream {
    let application = info.proplist.get_str(properties::APPLICATION_NAME);
    Stream {
        index: info.index,
        label: device_label(application.as_deref(), info.name.as_deref().unwrap_or("")),
        percent: percent(info.volume.max().0),
        muted: info.mute,
    }
}

/// A card with a name, and the profiles it offers now.
fn card(info: &CardInfo) -> Option<Card> {
    let name = info.name.as_deref()?;
    let active = info
        .active_profile
        .as_ref()
        .and_then(|profile| profile.name.as_deref());
    let profiles = info
        .profiles
        .iter()
        .filter_map(|profile| {
            let name = profile.name.as_deref()?;
            (profile.available || active == Some(name)).then(|| Profile {
                name: name.to_owned(),
                label: device_label(profile.description.as_deref(), name),
            })
        })
        .take(MAX_PROFILES)
        .collect();
    Some(Card {
        index: info.index,
        name: name.to_owned(),
        label: device_label(
            info.proplist
                .get_str(properties::DEVICE_DESCRIPTION)
                .as_deref(),
            name,
        ),
        profiles,
        active: active.map(str::to_owned),
        ports: info.ports.iter().filter_map(port).take(MAX_PORTS).collect(),
    })
}

/// A card's port with a name: its kind, whether it is plugged in, its availability group and
/// the profiles that carry it, the highest priority first. Names come from the server and are
/// only passed back to it.
fn port(info: &CardPortInfo) -> Option<Port> {
    let name = info.name.as_deref()?;
    let mut profiles: Vec<_> = info.profiles.iter().collect();
    profiles.sort_by_key(|profile| std::cmp::Reverse(profile.priority));
    Some(Port {
        name: name.to_owned(),
        input: info.direction.contains(Direction::INPUT),
        kind: match info.r#type {
            DevicePortType::Headphones => PortKind::Headphones,
            DevicePortType::Headset => PortKind::Headset,
            DevicePortType::Mic => PortKind::Mic,
            _ => PortKind::Other,
        },
        available: info.available != PortAvailable::No,
        group: info
            .availability_group
            .as_deref()
            .filter(|group| !group.is_empty())
            .map(str::to_owned),
        profiles: profiles
            .iter()
            .filter_map(|profile| profile.name.as_deref().map(str::to_owned))
            .take(MAX_PROFILES)
            .collect(),
    })
}

/// Reads the default sink and source, the sinks, the sources, the streams and the cards; events
/// during a refresh coalesce into one more. The defaults come through the special names, whose callbacks end
/// with `ListResult::Error` when there is none. Call it on a ready context, under the lock.
fn refresh(shared: &Arc<Shared>, context: &Context) {
    if !shared.begin() {
        return;
    }
    let introspect = context.introspect();
    let at = shared.clone();
    introspect.get_sink_info_by_name("@DEFAULT_SINK@", move |result| match result {
        ListResult::Item(info) => {
            locked(&at.gathering).default_output = info.name.as_deref().map(str::to_owned);
        }
        ListResult::End | ListResult::Error => at.finished_one(),
    });
    let at = shared.clone();
    introspect.get_source_info_by_name("@DEFAULT_SOURCE@", move |result| match result {
        ListResult::Item(info) => {
            locked(&at.gathering).default_input = info.name.as_deref().map(str::to_owned);
        }
        ListResult::End | ListResult::Error => at.finished_one(),
    });
    let at = shared.clone();
    introspect.get_sink_info_list(move |result| match result {
        ListResult::Item(info) => {
            if let Some(name) = info.name.as_deref() {
                let mut gathering = locked(&at.gathering);
                if gathering.outputs.len() < MAX_DEVICES {
                    let levels = (info.volume, info.channel_map);
                    gathering.outputs.push(device(
                        name,
                        info.description.as_deref(),
                        &levels,
                        info.mute,
                        info.card,
                    ));
                    gathering
                        .volumes
                        .insert(Target::Device(true, name.to_owned()), levels);
                    let ports = info.ports.iter().filter_map(|p| p.name.as_deref());
                    gathering.ports.insert(
                        Target::Device(true, name.to_owned()),
                        ports.take(MAX_PORTS).map(str::to_owned).collect(),
                    );
                }
            }
        }
        ListResult::End | ListResult::Error => at.finished_one(),
    });
    let at = shared.clone();
    introspect.get_source_info_list(move |result| match result {
        // A monitor is a sink's loopback, not a microphone.
        ListResult::Item(info) if info.monitor_of_sink.is_none() => {
            if let Some(name) = info.name.as_deref() {
                let mut gathering = locked(&at.gathering);
                if gathering.inputs.len() < MAX_DEVICES {
                    let levels = (info.volume, info.channel_map);
                    gathering.inputs.push(device(
                        name,
                        info.description.as_deref(),
                        &levels,
                        info.mute,
                        info.card,
                    ));
                    gathering
                        .volumes
                        .insert(Target::Device(false, name.to_owned()), levels);
                    let ports = info.ports.iter().filter_map(|p| p.name.as_deref());
                    gathering.ports.insert(
                        Target::Device(false, name.to_owned()),
                        ports.take(MAX_PORTS).map(str::to_owned).collect(),
                    );
                }
            }
        }
        ListResult::Item(_) => {}
        ListResult::End | ListResult::Error => at.finished_one(),
    });
    let at = shared.clone();
    introspect.get_sink_input_info_list(move |result| match result {
        ListResult::Item(info) if listed(&info.proplist, info.has_volume, info.volume_writable) => {
            let mut gathering = locked(&at.gathering);
            if gathering.streams.len() < MAX_STREAMS {
                gathering.streams.push(stream(info));
                gathering
                    .volumes
                    .insert(Target::Stream(info.index), (info.volume, info.channel_map));
            }
        }
        ListResult::Item(_) => {}
        ListResult::End | ListResult::Error => at.finished_one(),
    });
    let at = shared.clone();
    introspect.get_card_info_list(move |result| match result {
        ListResult::Item(info) => {
            let mut gathering = locked(&at.gathering);
            if gathering.cards.len() < MAX_DEVICES {
                gathering.cards.extend(card(info));
            }
        }
        ListResult::End | ListResult::Error => at.finished_one(),
    });
}

/// `known` scaled so that its loudest channel is at `percent`, the balance kept; else why not.
fn scaled(known: Option<Levels>, percent: u32) -> Result<ChannelVolumes, &'static str> {
    // An invalid volume would make libpulse return a null operation.
    let Some((mut volume, _)) = known.filter(|(volume, _)| volume.is_valid()) else {
        return Err("a volume for a device or a stream that is not known");
    };
    volume
        .scale(Volume(raw(f64::from(percent))))
        .ok_or("a volume libpulse cannot scale")?;
    Ok(volume)
}

/// `known` with the balance `percent`, from -100 to 100; else why not.
fn balanced(known: Option<Levels>, percent: i32) -> Result<ChannelVolumes, &'static str> {
    let Some((mut volume, map)) =
        known.filter(|(volume, map)| volume.is_valid() && map.can_balance())
    else {
        return Err("a balance for a device that has none");
    };
    // Clamped to a hundred, so the cast is exact.
    let balance = percent.clamp(-100, 100) as f32 / 100.0;
    volume
        .set_balance(&map, balance)
        .ok_or("a balance libpulse cannot set")?;
    Ok(volume)
}

/// Whether the card `card` offers `profile`: only names the server gave reach libpulse, which
/// aborts on one it cannot pass on.
fn offers(state: &AudioState, card: &str, profile: &str) -> bool {
    state.cards.iter().any(|known| {
        known.name == card && known.profiles.iter().any(|offered| offered.name == profile)
    })
}

fn set_device_volume(
    shared: &Arc<Shared>,
    context: &Context,
    (sink, name): (bool, &str),
    volume: Result<ChannelVolumes, &'static str>,
    done: Box<dyn FnMut(bool)>,
) {
    let volume = match volume {
        Ok(volume) => volume,
        Err(why) => return shared.refuse(why),
    };
    let mut introspect = context.introspect();
    let done = Some(done);
    if sink {
        introspect.set_sink_volume_by_name(name, &volume, done);
    } else {
        introspect.set_source_volume_by_name(name, &volume, done);
    }
}

/// Whether the server's answer to `command` is followed by a refresh published whatever it
/// finds ([`Shared::answer`]): a balance, a profile or a port can change nothing the server
/// reports, and a headset choice's profile is followed by its ports.
fn answers(command: &AudioCommand) -> bool {
    matches!(
        command,
        AudioCommand::Balance { .. } | AudioCommand::Profile { .. } | AudioCommand::Headset { .. }
    )
}

/// The device of `card` that carries `port`, among `ports`, an input's or an output's.
fn carrier(
    state: &AudioState,
    ports: &HashMap<Target, Vec<String>>,
    card: u32,
    (input, port): (bool, &str),
) -> Option<String> {
    let devices = if input { &state.inputs } else { &state.outputs };
    devices
        .iter()
        .filter(|device| device.card == Some(card))
        .find(|device| {
            ports
                .get(&Target::Device(!input, device.name.clone()))
                .is_some_and(|carried| carried.iter().any(|name| name == port))
        })
        .map(|device| device.name.clone())
}

/// Carries out a headset choice on a ready context, under the lock: the ports, or the profile
/// that carries them first ([`Shared::headset_plan`]).
fn choose_headset(
    shared: &Arc<Shared>,
    context: &Context,
    choice: (u32, Choice),
    done: impl Fn(&'static str) -> Box<dyn FnMut(bool)>,
) {
    let Some((card, plan)) = shared.headset_plan(choice) else {
        return;
    };
    match plan {
        Plan::Profile(profile) => {
            context.introspect().set_card_profile_by_name(
                &card,
                &profile,
                Some(shared.headset_profile_answer()),
            );
        }
        Plan::Ports { output, input } => {
            let mut introspect = context.introspect();
            if let Some((sink, port)) = output {
                introspect.set_sink_port_by_name(&sink, &port, Some(done("headphones port")));
            }
            if let Some((source, port)) = input {
                introspect.set_source_port_by_name(&source, &port, Some(done("microphone port")));
            }
        }
    }
}

/// Carries out `command` on a ready context, under the lock. A refusal is counted, either now
/// or when the server answers.
fn execute(shared: &Arc<Shared>, context: &mut Context, command: AudioCommand) {
    let answered = answers(&command);
    let callback = |what: &'static str| {
        if answered {
            shared.answer(what)
        } else {
            shared.completion(what)
        }
    };
    match command {
        AudioCommand::Volume {
            sink,
            name,
            percent,
        } => {
            let known = locked(&shared.volumes)
                .get(&Target::Device(sink, name.clone()))
                .copied();
            let volume = scaled(known, percent);
            let done = callback("volume");
            set_device_volume(shared, context, (sink, &name), volume, done);
        }
        AudioCommand::Balance {
            sink,
            name,
            percent,
        } => {
            let known = locked(&shared.volumes)
                .get(&Target::Device(sink, name.clone()))
                .copied();
            let volume = balanced(known, percent);
            let done = callback("balance");
            set_device_volume(shared, context, (sink, &name), volume, done);
        }
        AudioCommand::StreamVolume { index, percent } => {
            let known = locked(&shared.volumes).get(&Target::Stream(index)).copied();
            match scaled(known, percent) {
                Ok(volume) => {
                    let done = Some(callback("stream volume"));
                    context
                        .introspect()
                        .set_sink_input_volume(index, &volume, done);
                }
                Err(why) => shared.refuse(why),
            }
        }
        AudioCommand::StreamMute { index, on } => {
            let done = Some(callback("stream mute"));
            context.introspect().set_sink_input_mute(index, on, done);
        }
        AudioCommand::Profile { card, profile } => {
            if !offers(&shared.state.borrow(), &card, &profile) {
                return shared.refuse("a profile the card does not offer");
            }
            let done = Some(callback("card profile"));
            context
                .introspect()
                .set_card_profile_by_name(&card, &profile, done);
        }
        AudioCommand::Mute { sink, name, on } => {
            let mut introspect = context.introspect();
            let done = Some(callback("mute"));
            if sink {
                introspect.set_sink_mute_by_name(&name, on, done);
            } else {
                introspect.set_source_mute_by_name(&name, on, done);
            }
        }
        AudioCommand::Default { sink, name } => {
            let done = callback("default device");
            if sink {
                context.set_default_sink(&name, done);
            } else {
                context.set_default_source(&name, done);
            }
        }
        AudioCommand::Headset { card, choice } => {
            choose_headset(shared, context, (card, choice), callback);
        }
        AudioCommand::Mono(on) => {
            let at = shared.clone();
            context.introspect().send_message_to_object(
                "/core",
                "pipewire-pulse:force-mono-output",
                if on { "true" } else { "false" },
                move |ok, _| {
                    if !ok {
                        at.refuse("mono output");
                    }
                },
            );
        }
    }
}

/// How a connection ended.
enum Outcome {
    Quit,
    /// The server was never there, or went away; `ready` tells whether it had answered.
    Lost {
        ready: bool,
    },
}

/// One connection, from the first attempt to its loss.
fn session(inbox: &events::Receiver<Event>, shared: &Arc<Shared>) -> Outcome {
    let Some(mut mainloop) = Mainloop::new() else {
        tracing::error!("libpulse has no threaded main loop; the audio module is hidden");
        return Outcome::Lost { ready: false };
    };
    if let Err(err) = mainloop.start() {
        tracing::error!(error = %err, "libpulse's main loop does not start");
        return Outcome::Lost { ready: false };
    }
    mainloop.lock();
    let context = connect(&mainloop, shared);
    mainloop.unlock();
    let Some(mut context) = context else {
        mainloop.stop();
        return Outcome::Lost { ready: false };
    };
    let mut ready = false;
    let outcome = loop {
        let Ok(event) = inbox.recv() else {
            break Outcome::Quit;
        };
        mainloop.lock();
        let lost = match event {
            Event::Quit => {
                mainloop.unlock();
                break Outcome::Quit;
            }
            Event::Context => match context.get_state() {
                State::Ready if !ready => {
                    ready = true;
                    shared.connections.fetch_add(1, Ordering::Relaxed);
                    // No autospawn, and the session starts the server: nothing here
                    // waits on its answer.
                    context.subscribe(
                        InterestMaskSet::SINK
                            | InterestMaskSet::SOURCE
                            | InterestMaskSet::SINK_INPUT
                            | InterestMaskSet::CARD
                            | InterestMaskSet::SERVER,
                        |_| {},
                    );
                    refresh(shared, &context);
                    false
                }
                State::Failed | State::Terminated => true,
                _ => false,
            },
            Event::Changed => {
                if ready {
                    refresh(shared, &context);
                }
                false
            }
            Event::Command(command) => {
                if ready {
                    execute(shared, &mut context, command);
                } else {
                    shared.refuse("the sound server is away");
                }
                false
            }
        };
        mainloop.unlock();
        if lost {
            break Outcome::Lost { ready };
        }
    };
    // The callbacks go first: they hold the shared state, and none may run on a context
    // that is being closed.
    mainloop.lock();
    context.set_state_callback(None);
    context.set_subscribe_callback(None);
    context.disconnect();
    mainloop.unlock();
    mainloop.stop();
    outcome
}

/// A context connecting to the server, with its callbacks set; under the lock.
fn connect(mainloop: &Mainloop, shared: &Arc<Shared>) -> Option<Context> {
    let mut proplist = Proplist::new()?;
    let identity = shared.identity;
    for (key, value) in client_properties(identity) {
        if proplist.set_str(key, value).is_err() {
            tracing::error!(key, value, "libpulse refused the client's property");
        }
    }
    let mut context = Context::new_with_proplist(mainloop, identity.name, &proplist)?;
    let events = shared.events.clone();
    context.set_state_callback(Some(Box::new(move || {
        events.send(Event::Context).ok();
    })));
    let events = shared.events.clone();
    context.set_subscribe_callback(Some(Box::new(move |facility, _, _| {
        if matches!(
            facility,
            Some(
                Facility::Sink
                    | Facility::Source
                    | Facility::SinkInput
                    | Facility::Card
                    | Facility::Server
            )
        ) {
            events.send(Event::Changed).ok();
        }
    })));
    // No autospawn: the session starts the sound server, never the bar.
    if let Err(err) = context.connect(None, FlagSet::NOAUTOSPAWN, None) {
        tracing::info!(error = %err, "no sound server yet");
        return None;
    }
    Some(context)
}

/// Connects, serves and connects again, until told to quit.
fn run(inbox: events::Receiver<Event>, shared: Arc<Shared>) {
    let mut attempt = 0u32;
    loop {
        match session(&inbox, &shared) {
            Outcome::Quit => return,
            Outcome::Lost { ready } => {
                if ready {
                    tracing::info!(
                        "the sound server went away; the audio module is hidden until it returns"
                    );
                    attempt = 0;
                }
            }
        }
        shared.publish_empty();
        let until = Instant::now() + backoff(attempt);
        attempt = attempt.saturating_add(1);
        // The wait is no sleep: a command is answered, and a quit is heard, at once.
        while let Some(left) = until.checked_duration_since(Instant::now()) {
            match inbox.recv_timeout(left) {
                Ok(Event::Quit) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Event::Command(_)) => shared.refuse("the sound server is away"),
                Ok(Event::Context | Event::Changed) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

/// However the command forwarder ends, the audio thread is told to quit: a dropped task
/// (the runtime shutting down) included. No handle is kept, so nothing can look for an
/// ambient runtime.
struct ExitGuard(events::Sender<Event>);

impl Drop for ExitGuard {
    fn drop(&mut self) {
        self.0.send(Event::Quit).ok();
    }
}

/// Starts the model: a thread of libpulse's own for the sound server, which connects as
/// `identity`, and a task on `handle`'s runtime that hands it the commands. The receiver ends when the model does; without a
/// sound server the state stays empty and settled, and the thread tries again.
pub fn spawn(
    handle: &Handle,
    identity: ClientIdentity,
) -> (
    watch::Receiver<AudioState>,
    mpsc::UnboundedSender<AudioCommand>,
) {
    let (state, rx) = watch::channel(AudioState::default());
    let (commands, mut command_rx) = mpsc::unbounded_channel();
    let (tx, inbox) = events::channel();
    let shared = Arc::new(Shared {
        identity,
        state,
        gathering: Mutex::new(Gathering::default()),
        volumes: Mutex::new(HashMap::new()),
        ports: Mutex::new(HashMap::new()),
        headset: Mutex::new(None),
        answered: AtomicBool::new(false),
        connections: AtomicU32::new(0),
        events: tx.clone(),
    });
    let opt_in = Arc::downgrade(&shared);
    if let Err(err) = thread::Builder::new()
        .name("athanor-audio".to_owned())
        .spawn(move || run(inbox, shared))
    {
        tracing::error!(error = %err, "cannot start the audio thread; the audio module is hidden");
        return (rx, commands);
    }
    handle.spawn(async move {
        let guard = ExitGuard(tx);
        while let Some(command) = command_rx.recv().await {
            if guard.0.send(Event::Command(command)).is_err() {
                return;
            }
        }
    });
    handle.spawn(follow_opt_in(opt_in));
    (rx, commands)
}

/// CC5's opt-in as dconf holds it now; off where its schema is not installed.
fn opted_in() -> bool {
    let store = dconf::Store::system();
    let Some(schema) = store.schema(SOUND_SCHEMA) else {
        return false;
    };
    let value = store.snapshot().read(&schema, AMPLIFY_KEY);
    matches!(value, Some(Value::Flag(true)))
}

/// Registers `changes` with the reactor for its events.
#[allow(unsafe_code)]
fn register(changes: Changes) -> io::Result<AsyncFd<Changes>> {
    // SAFETY: the `AsyncFd` owns the `Changes`, which owns its inotify descriptor and closes it
    // only when dropped, so the descriptor stays open and the same for the `AsyncFd`'s lifetime.
    let registered = unsafe { AsyncFd::register_with_interest(changes, Interest::READABLE) };
    Ok(registered?)
}

/// Publishes CC5's opt-in as [`AudioState::amplified`] at the start and at each change, while
/// the model of `shared` runs.
async fn follow_opt_in(shared: Weak<Shared>) {
    let publish = || {
        let Some(shared) = shared.upgrade() else {
            return false;
        };
        let amplified = opted_in();
        shared.state.send_if_modified(|state| {
            std::mem::replace(&mut state.amplified, amplified) != amplified
        });
        true
    };
    // Watched before the first read, so no change falls between the two.
    let changes = Changes::new().and_then(register);
    if !publish() {
        return;
    }
    let changes = match changes {
        Ok(changes) => changes,
        Err(error) => {
            tracing::warn!(%error, "the volume's ceiling is not followed; a change applies at the next start");
            return;
        }
    };
    loop {
        // `take` answers "nothing" rather than `WouldBlock`, so the readiness is cleared here:
        // events that come later make the descriptor ready again.
        let taken = match changes.readable().await {
            Ok(mut ready) => {
                ready.clear_ready();
                changes.get_ref().take()
            }
            Err(error) => Err(error),
        };
        match taken {
            Ok(false) => {}
            Ok(true) if publish() => {}
            Ok(true) => return,
            Err(error) => {
                tracing::warn!(%error, "the volume's ceiling is no longer followed");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::runtime::Handle;

    use super::*;

    const TEST_CLIENT: ClientIdentity = ClientIdentity {
        name: "athanor-services-test",
        id: "os.athanor.ServicesTest",
    };

    #[test]
    fn the_context_names_the_process_that_started_the_model() {
        let osd = ClientIdentity {
            name: "athanor-osd",
            id: "os.athanor.Osd",
        };
        assert_eq!(
            client_properties(osd),
            [
                ("application.name", "athanor-osd"),
                ("application.id", "os.athanor.Osd"),
            ]
        );
    }

    #[test]
    fn the_output_goes_above_100_only_with_the_opt_in_and_is_never_raised_without() {
        let off = AudioState::default();
        assert_eq!(off.output_ceiling(), 100.0);
        assert_eq!(off.output_percent(130.0, 40.0), 100);
        assert_eq!(off.output_percent(140.0, 130.6), 130, "kept, not raised");
        assert_eq!(off.output_percent(120.0, 130.6), 120, "lowered");
        assert_eq!(off.output_percent(f64::NAN, 130.0), 0);
        let on = AudioState {
            amplified: true,
            ..AudioState::default()
        };
        assert_eq!(on.output_ceiling(), 150.0);
        assert_eq!(on.output_percent(130.4, 40.0), 130);
        assert_eq!(on.output_percent(400.0, 40.0), 150);
        assert_eq!(on.output_percent(-3.0, 40.0), 0);
    }

    #[test]
    fn volumes_round_trip_and_are_bounded() {
        assert_eq!(percent(NORMAL), 100.0);
        assert_eq!(percent(NORMAL / 2), 50.0);
        assert_eq!(
            percent(NORMAL * 3 / 2),
            150.0,
            "amplified, as CC5 lets it be"
        );
        assert_eq!(percent(NORMAL * 2), 150.0, "beyond the opt-in's ceiling");
        assert_eq!(raw(100.0), NORMAL);
        assert_eq!(raw(150.0), NORMAL * 3 / 2);
        assert_eq!(raw(200.0), NORMAL * 3 / 2);
        assert_eq!(raw(-3.0), 0);
        assert_eq!(raw(f64::NAN), 0);
        for p in [0.0, 1.0, 33.0, 50.0, 99.0, 130.0, 150.0] {
            assert!((percent(raw(p)) - p).abs() < 0.01, "{p}");
        }
    }

    #[test]
    fn icons_follow_the_level_and_the_mute() {
        assert_eq!(output_icon(80.0, true), "audio-volume-muted-symbolic");
        assert_eq!(output_icon(0.0, false), "audio-volume-muted-symbolic");
        assert_eq!(output_icon(10.0, false), "audio-volume-low-symbolic");
        assert_eq!(output_icon(50.0, false), "audio-volume-medium-symbolic");
        assert_eq!(output_icon(100.0, false), "audio-volume-high-symbolic");
        assert_eq!(input_icon(true), "microphone-disabled-symbolic");
    }

    #[test]
    fn the_default_device_is_chosen_else_the_first() {
        let device = |name: &str| Device {
            name: name.into(),
            label: name.into(),
            percent: 0.0,
            muted: false,
            balance: None,
            card: None,
        };
        let devices = [device("a"), device("b")];
        assert_eq!(chosen(&devices, Some("b")), Some(1));
        assert_eq!(chosen(&devices, Some("gone")), Some(0));
        assert_eq!(chosen(&[], Some("b")), None);
        assert_eq!(
            device_label(Some("\u{202e}Speakers\n"), "sink.0"),
            "Speakers"
        );
        assert_eq!(device_label(Some(" "), "sink.0"), "sink.0");
    }

    #[test]
    fn the_reconnect_backoff_doubles_from_one_second_to_thirty() {
        let secs: Vec<u64> = (0..8).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(secs, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(backoff(u32::MAX), Duration::from_secs(30), "no overflow");
    }

    /// A refresh publishes the connection it ran on, and the server's loss keeps it, so only a
    /// return changes it.
    #[test]
    fn the_connection_count_changes_only_when_the_server_returns() {
        let (state, rx) = watch::channel(AudioState::default());
        let (events, _inbox) = events::channel();
        let shared = Shared {
            identity: TEST_CLIENT,
            state,
            gathering: Mutex::new(Gathering::default()),
            volumes: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            headset: Mutex::new(None),
            answered: AtomicBool::new(false),
            connections: AtomicU32::new(1),
            events,
        };
        let refresh = || {
            assert!(shared.begin());
            for _ in 0..CALLS {
                shared.finished_one();
            }
        };
        refresh();
        assert_eq!((rx.borrow().settled, rx.borrow().connection), (true, 1));
        shared.publish_empty();
        assert_eq!(rx.borrow().connection, 1, "the loss keeps it");
        shared.connections.fetch_add(1, Ordering::Relaxed);
        refresh();
        assert_eq!(rx.borrow().connection, 2, "the return changes it");
    }

    /// A new default sink announced while a refresh runs, its calls already past the
    /// default, is read by the refresh the first one's end asks for (#2009).
    #[test]
    fn a_default_sink_changed_during_a_refresh_ends_on_the_new_sink() {
        let (state, rx) = watch::channel(AudioState::default());
        let (events, inbox) = events::channel();
        let shared = Shared {
            identity: TEST_CLIENT,
            state,
            gathering: Mutex::new(Gathering::default()),
            volumes: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            headset: Mutex::new(None),
            answered: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            events,
        };
        let sinks = || {
            let sink = |name| device(name, None, &Levels::default(), false, None);
            vec![sink("speakers"), sink("headphones")]
        };
        // The first refresh: the default sink, then the server's event, then the other calls.
        assert!(shared.begin());
        locked(&shared.gathering).default_output = Some("speakers".into());
        shared.finished_one();
        assert!(!shared.begin(), "the event during the refresh is held");
        locked(&shared.gathering).outputs = sinks();
        for _ in 1..CALLS {
            shared.finished_one();
        }
        assert_eq!(rx.borrow().default_output.as_deref(), Some("speakers"));
        // Its end asks for one more, which reads the new default.
        assert!(matches!(inbox.try_recv(), Ok(Event::Changed)));
        assert!(shared.begin());
        locked(&shared.gathering).default_output = Some("headphones".into());
        locked(&shared.gathering).outputs = sinks();
        for _ in 0..CALLS {
            shared.finished_one();
        }
        assert!(inbox.try_recv().is_err(), "nothing else was held");
        let state = rx.borrow();
        assert_eq!(state.default_output.as_deref(), Some("headphones"));
        assert_eq!(
            chosen(&state.outputs, state.default_output.as_deref()),
            Some(1)
        );
    }

    fn stereo(left: u32, right: u32) -> Levels {
        let mut volume = ChannelVolumes::default();
        volume.set_len(2);
        volume
            .get_mut()
            .copy_from_slice(&[Volume(left), Volume(right)]);
        let mut map = Map::default();
        map.init_stereo();
        (volume, map)
    }

    fn mono(level: u32) -> Levels {
        let mut volume = ChannelVolumes::default();
        volume.set(1, Volume(level));
        let mut map = Map::default();
        map.init_mono();
        (volume, map)
    }

    fn raws(volume: &ChannelVolumes) -> Vec<u32> {
        volume.get().iter().map(|volume| volume.0).collect()
    }

    #[test]
    fn a_balance_is_read_and_set_only_where_there_is_a_left_and_a_right() {
        let centred = stereo(NORMAL / 2, NORMAL / 2);
        assert_eq!(balance(&centred.0, &centred.1), Some(0.0));
        let right = stereo(0, NORMAL);
        assert_eq!(balance(&right.0, &right.1), Some(100.0));
        let (volume, map) = mono(NORMAL);
        assert_eq!(balance(&volume, &map), None, "a mono device has none");

        let half_left = balanced(Some(centred), -50).expect("stereo balances");
        assert_eq!(raws(&half_left), [NORMAL / 2, NORMAL / 4]);
        assert_eq!(balance(&half_left, &centred.1), Some(-50.0));
        let beyond = balanced(Some(centred), 400).expect("clamped");
        assert_eq!(raws(&beyond), [0, NORMAL / 2]);
        assert!(balanced(Some(mono(NORMAL)), 30).is_err());
        assert!(
            balanced(None, 30).is_err(),
            "a device the last refresh did not list"
        );
    }

    #[test]
    fn a_volume_is_scaled_on_its_loudest_channel_and_keeps_the_balance() {
        let scaled_to = scaled(Some(stereo(NORMAL, NORMAL / 2)), 50).expect("scales");
        assert_eq!(raws(&scaled_to), [NORMAL / 2, NORMAL / 4]);
        assert!(
            scaled(None, 50).is_err(),
            "a stream the last refresh did not list"
        );
        assert!(scaled(Some(Levels::default()), 50).is_err(), "no channels");
    }

    #[test]
    fn an_event_sound_or_a_stream_without_a_settable_volume_is_not_listed() {
        let role = |role: Option<&str>| {
            let mut proplist = Proplist::new().expect("a property list");
            if let Some(role) = role {
                proplist
                    .set_str(properties::MEDIA_ROLE, role)
                    .expect("a role");
            }
            proplist
        };
        assert!(listed(&role(None), true, true));
        assert!(listed(&role(Some("music")), true, true));
        assert!(!listed(&role(Some("event")), true, true), "an event sound");
        assert!(!listed(&role(Some("music")), false, true), "no volume");
        assert!(
            !listed(&role(Some("music")), true, false),
            "set only by its client"
        );
    }

    #[test]
    fn a_profile_is_set_only_if_the_card_offers_it() {
        let profile = |name: &str| Profile {
            name: name.into(),
            label: name.into(),
        };
        let state = AudioState {
            cards: vec![Card {
                index: 3,
                name: "alsa_card.pci".into(),
                label: "Built-in Audio".into(),
                profiles: vec![profile("output:analog-stereo"), profile("off")],
                active: Some("output:analog-stereo".into()),
                ports: Vec::new(),
            }],
            ..AudioState::default()
        };
        assert!(offers(&state, "alsa_card.pci", "off"));
        assert!(!offers(&state, "alsa_card.pci", "output:hdmi-stereo"));
        assert!(!offers(&state, "alsa_card.usb", "off"));
        assert!(
            !offers(&state, "alsa_card.pci", "off\0"),
            "only the server's names"
        );
    }

    /// The streams and the cards gathered by a refresh are published with the devices.
    #[test]
    fn a_refresh_publishes_the_streams_and_the_cards() {
        let (state, rx) = watch::channel(AudioState::default());
        let (events, _inbox) = events::channel();
        let shared = Shared {
            identity: TEST_CLIENT,
            state,
            gathering: Mutex::new(Gathering::default()),
            volumes: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            headset: Mutex::new(None),
            answered: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            events,
        };
        assert!(shared.begin());
        let music = Stream {
            index: 7,
            label: "Music".into(),
            percent: 60.0,
            muted: false,
        };
        let card = Card {
            index: 3,
            name: "alsa_card.pci".into(),
            label: "Built-in Audio".into(),
            profiles: Vec::new(),
            active: None,
            ports: Vec::new(),
        };
        {
            let mut gathering = locked(&shared.gathering);
            gathering.streams.push(music.clone());
            gathering.cards.push(card.clone());
            gathering
                .volumes
                .insert(Target::Stream(7), stereo(NORMAL, NORMAL));
        }
        for _ in 0..CALLS {
            shared.finished_one();
        }
        let state = rx.borrow();
        assert_eq!(state.streams, [music]);
        assert_eq!(state.cards, [card]);
        assert!(locked(&shared.volumes).contains_key(&Target::Stream(7)));
    }

    /// A balance or a profile the server took is published again though nothing changed; a
    /// plain refresh that finds nothing new is not.
    #[test]
    fn an_answer_is_published_though_nothing_changed() {
        let (state, mut rx) = watch::channel(AudioState::default());
        let (events, inbox) = events::channel();
        let shared = Arc::new(Shared {
            identity: TEST_CLIENT,
            state,
            gathering: Mutex::new(Gathering::default()),
            volumes: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            headset: Mutex::new(None),
            answered: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            events,
        });
        let refresh = |shared: &Shared| {
            assert!(shared.begin());
            for _ in 0..CALLS {
                shared.finished_one();
            }
        };
        refresh(&shared);
        rx.borrow_and_update();
        refresh(&shared);
        assert!(!rx.has_changed().expect("open"), "nothing new");
        (shared.answer("balance"))(true);
        assert!(matches!(inbox.try_recv(), Ok(Event::Changed)));
        refresh(&shared);
        assert!(rx.has_changed().expect("open"), "the answer is published");
        rx.borrow_and_update();
        refresh(&shared);
        assert!(!rx.has_changed().expect("open"), "once");
        (shared.answer("card profile"))(false);
        assert_eq!(
            rx.borrow_and_update().refused,
            1,
            "a refusal is counted as before"
        );
    }

    /// A refresh that began before the server took a balance may have read before it: it is
    /// not forced, and the one after it is.
    #[test]
    fn only_a_refresh_begun_after_an_answer_is_forced() {
        let (state, mut rx) = watch::channel(AudioState::default());
        let (events, _inbox) = events::channel();
        let shared = Arc::new(Shared {
            identity: TEST_CLIENT,
            state,
            gathering: Mutex::new(Gathering::default()),
            volumes: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            headset: Mutex::new(None),
            answered: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            events,
        });
        let finish = |shared: &Shared| {
            for _ in 0..CALLS {
                shared.finished_one();
            }
        };
        assert!(shared.begin());
        finish(&shared);
        rx.borrow_and_update();
        assert!(shared.begin());
        (shared.answer("balance"))(true);
        finish(&shared);
        assert!(!rx.has_changed().expect("open"), "begun before the answer");
        assert!(shared.begin());
        finish(&shared);
        assert!(rx.has_changed().expect("open"), "begun after it");
    }

    /// Only a balance, a profile and a headset choice are answered with a forced refresh.
    #[test]
    fn a_balance_and_a_profile_are_answered() {
        let name = || "speakers".to_owned();
        let answered = [
            AudioCommand::Balance {
                sink: true,
                name: name(),
                percent: -30,
            },
            AudioCommand::Profile {
                card: "pci".into(),
                profile: "off".into(),
            },
            AudioCommand::Headset {
                card: 3,
                choice: Choice::Headset,
            },
        ];
        let not = [
            AudioCommand::Volume {
                sink: true,
                name: name(),
                percent: 50,
            },
            AudioCommand::Mute {
                sink: true,
                name: name(),
                on: true,
            },
            AudioCommand::Default {
                sink: true,
                name: name(),
            },
            AudioCommand::StreamVolume {
                index: 7,
                percent: 50,
            },
            AudioCommand::StreamMute { index: 7, on: true },
            AudioCommand::Mono(true),
        ];
        assert!(answered.iter().all(answers));
        assert!(!not.iter().any(answers));
    }

    /// A port is selected on the device of its card that carries it, never on another card's
    /// device or on one of its own that does not carry it.
    #[test]
    fn a_port_is_selected_on_the_device_that_carries_it() {
        let device = |name: &str, card: u32| Device {
            name: name.into(),
            label: name.into(),
            percent: 50.0,
            muted: false,
            balance: None,
            card: Some(card),
        };
        let state = AudioState {
            outputs: vec![device("hdmi", 3), device("other", 4), device("analog", 3)],
            inputs: vec![device("mic", 3)],
            ..AudioState::default()
        };
        let ports = HashMap::from([
            (
                Target::Device(true, "hdmi".into()),
                vec!["hdmi-output-0".into()],
            ),
            (
                Target::Device(true, "other".into()),
                vec!["analog-output-headphones".into()],
            ),
            (
                Target::Device(true, "analog".into()),
                vec!["analog-output-headphones".into()],
            ),
            (
                Target::Device(false, "mic".into()),
                vec!["analog-input-headset-mic".into()],
            ),
        ]);
        let found = |input, port| carrier(&state, &ports, 3, (input, port));
        assert_eq!(
            found(false, "analog-output-headphones").as_deref(),
            Some("analog")
        );
        assert_eq!(
            found(true, "analog-input-headset-mic").as_deref(),
            Some("mic")
        );
        assert_eq!(
            found(true, "analog-output-headphones"),
            None,
            "an output is no input"
        );
        assert_eq!(found(false, "spdif"), None);
    }

    /// With no server to reach, the model settles on the empty state, refuses what it is
    /// asked and keeps its thread: nothing here may panic or block.
    #[tokio::test(flavor = "current_thread")]
    async fn with_no_sound_server_the_state_is_empty_and_a_command_is_refused() {
        // Only this test reads it; a socket that does not exist fails the connection at once.
        std::env::set_var("PULSE_SERVER", "unix:/nonexistent/athanor-test-pulse");
        let (mut states, commands) = spawn(&Handle::current(), TEST_CLIENT);
        let settled = tokio::time::timeout(
            Duration::from_secs(10),
            states.wait_for(|state| state.settled),
        )
        .await
        .expect("settles")
        .expect("model alive")
        .clone();
        assert_eq!(
            settled,
            AudioState {
                settled: true,
                ..AudioState::default()
            }
        );
        commands
            .send(AudioCommand::Mute {
                sink: true,
                name: "x".into(),
                on: true,
            })
            .expect("send");
        let refused = tokio::time::timeout(
            Duration::from_secs(10),
            states.wait_for(|state| state.refused == 1),
        )
        .await
        .expect("refused")
        .expect("model alive")
        .clone();
        assert!(refused.outputs.is_empty() && refused.inputs.is_empty());
        // The new commands are refused alike.
        for (command, count) in [
            AudioCommand::StreamVolume {
                index: 7,
                percent: 50,
            },
            AudioCommand::StreamMute { index: 7, on: true },
            AudioCommand::Balance {
                sink: true,
                name: "x".into(),
                percent: -20,
            },
            AudioCommand::Profile {
                card: "x".into(),
                profile: "off".into(),
            },
            AudioCommand::Headset {
                card: 0,
                choice: Choice::Headphones,
            },
            AudioCommand::Mono(true),
        ]
        .into_iter()
        .zip(2..)
        {
            commands.send(command).expect("send");
            tokio::time::timeout(
                Duration::from_secs(10),
                states.wait_for(|state| state.refused == count),
            )
            .await
            .expect("refused")
            .expect("model alive");
        }
    }

    /// A model with no server, and the receiver of the events it sends itself.
    fn headset_model() -> (Arc<Shared>, events::Receiver<Event>) {
        let (state, _rx) = watch::channel(AudioState::default());
        let (events, inbox) = events::channel();
        let shared = Arc::new(Shared {
            identity: TEST_CLIENT,
            state,
            gathering: Mutex::new(Gathering::default()),
            volumes: Mutex::new(HashMap::new()),
            ports: Mutex::new(HashMap::new()),
            headset: Mutex::new(None),
            answered: AtomicBool::new(false),
            connections: AtomicU32::new(0),
            events,
        });
        (shared, inbox)
    }

    /// A refresh that reads the laptop's card in its duplex profile and, with `devices`, the
    /// sink and the source that carry the combo jack's ports.
    fn refresh_laptop(shared: &Shared, devices: bool) {
        refresh_card(shared, crate::headset::tests::laptop(), devices);
    }

    /// The laptop's card with nothing in the combo jack.
    fn unplugged() -> Card {
        let mut card = crate::headset::tests::laptop();
        for port in card.ports.iter_mut().filter(|port| port.group.is_some()) {
            port.available = false;
        }
        card
    }

    /// [`refresh_laptop`] with `card` as the refresh reads it.
    fn refresh_card(shared: &Shared, card: Card, devices: bool) {
        assert!(shared.begin());
        {
            let mut gathering = locked(&shared.gathering);
            gathering.cards = vec![card];
            if devices {
                let device = |name: &str| Device {
                    name: name.into(),
                    label: name.into(),
                    percent: 50.0,
                    muted: false,
                    balance: None,
                    card: Some(3),
                };
                gathering.outputs = vec![device("sink")];
                gathering.inputs = vec![device("source")];
                gathering.ports.insert(
                    Target::Device(true, "sink".into()),
                    vec!["analog-output-headphones".into()],
                );
                gathering.ports.insert(
                    Target::Device(false, "source".into()),
                    vec!["analog-input-headset-mic".into()],
                );
            }
        }
        for _ in 0..CALLS {
            shared.finished_one();
        }
    }

    /// The headset choices the refreshes sent the model since the last call.
    fn headset_commands(inbox: &events::Receiver<Event>) -> usize {
        inbox
            .try_iter()
            .filter(|event| matches!(event, Event::Command(AudioCommand::Headset { .. })))
            .count()
    }

    fn waiting() -> Option<PendingHeadset> {
        Some(PendingHeadset {
            card: 3,
            choice: Choice::Headset,
            profile: crate::headset::tests::DUPLEX.into(),
            since: Instant::now(),
            refreshes: 0,
        })
    }

    /// The card reports the profile a headset choice asked for before pipewire-pulse lists its
    /// devices: the choice waits a bounded number of refreshes for them, then is refused once.
    #[test]
    fn a_headset_choice_waits_for_the_devices_of_its_profile_then_is_refused_once() {
        let (shared, inbox) = headset_model();
        let choice = (3, Choice::Headset);
        *locked(&shared.headset) = waiting();
        for _ in 0..HEADSET_REFRESHES {
            refresh_laptop(&shared, false);
            assert_eq!(headset_commands(&inbox), 1, "carried out again");
            assert_eq!(shared.headset_plan(choice), None, "no device yet");
            assert_eq!(shared.state.borrow().refused, 0, "waiting is no refusal");
        }
        refresh_laptop(&shared, false);
        assert_eq!(headset_commands(&inbox), 1);
        assert_eq!(shared.headset_plan(choice), None);
        assert_eq!(shared.state.borrow().refused, 1, "refused once");
        assert_eq!(*locked(&shared.headset), None, "and dropped");
        refresh_laptop(&shared, true);
        assert_eq!(headset_commands(&inbox), 0, "nothing more is carried out");

        *locked(&shared.headset) = waiting();
        refresh_laptop(&shared, false);
        assert_eq!(headset_commands(&inbox), 1);
        assert_eq!(shared.headset_plan(choice), None);
        refresh_laptop(&shared, true);
        assert_eq!(headset_commands(&inbox), 1);
        assert_eq!(
            shared.headset_plan(choice),
            Some((
                "alsa_card.pci-0000_00_1f.3".into(),
                Plan::Ports {
                    output: Some(("sink".into(), "analog-output-headphones".into())),
                    input: Some(("source".into(), "analog-input-headset-mic".into())),
                }
            )),
            "the devices came: the ports are selected"
        );
        assert_eq!(*locked(&shared.headset), None, "done");
        assert_eq!(shared.state.borrow().refused, 1, "no new refusal");
    }

    /// The server refused the profile a headset choice asked for: the choice is dropped, so a
    /// later switch to that profile by hand selects no ports.
    #[test]
    fn a_refused_headset_profile_drops_the_choice() {
        let (shared, inbox) = headset_model();
        *locked(&shared.headset) = waiting();
        (shared.headset_profile_answer())(false);
        assert_eq!(*locked(&shared.headset), None);
        assert_eq!(shared.state.borrow().refused, 1);
        refresh_laptop(&shared, true);
        assert_eq!(headset_commands(&inbox), 0, "no stale choice");

        let asked = waiting();
        *locked(&shared.headset) = asked.clone();
        (shared.headset_profile_answer())(true);
        assert_eq!(*locked(&shared.headset), asked, "a profile taken keeps it");
    }

    /// A refusal that comes after a newer choice was made drops only the choice it answers.
    #[test]
    fn a_late_refused_profile_keeps_a_newer_choice() {
        let (shared, _inbox) = headset_model();
        *locked(&shared.headset) = waiting();
        let mut first = shared.headset_profile_answer();
        let newer = waiting().map(|newer| PendingHeadset {
            choice: Choice::Headphones,
            since: Instant::now()
                .checked_add(Duration::from_millis(1))
                .expect("an instant ahead"),
            ..newer
        });
        *locked(&shared.headset) = newer.clone();
        first(false);
        assert_eq!(*locked(&shared.headset), newer, "the newer choice stays");
        assert_eq!(shared.state.borrow().refused, 1, "the refusal is counted");
    }

    /// The jack emptied while a choice waited for its devices: the choice is dropped and
    /// refused at once, and a later refresh carries nothing out.
    #[test]
    fn an_unplugged_jack_drops_a_waiting_choice_at_once() {
        let (shared, inbox) = headset_model();
        *locked(&shared.headset) = waiting();
        refresh_card(&shared, unplugged(), false);
        assert_eq!(headset_commands(&inbox), 1, "the profile is still active");
        assert_eq!(shared.headset_plan((3, Choice::Headset)), None);
        assert_eq!(shared.state.borrow().refused, 1, "refused once");
        assert_eq!(*locked(&shared.headset), None, "and dropped");
        refresh_laptop(&shared, true);
        assert_eq!(
            headset_commands(&inbox),
            0,
            "a new plug asks again; nothing old fires"
        );
    }

    /// A choice asked for longer ago than [`HEADSET_WAIT`] is refused at the next refresh,
    /// never carried out.
    #[test]
    fn an_old_headset_choice_is_refused_not_carried_out() {
        let (shared, inbox) = headset_model();
        let since = Instant::now()
            .checked_sub(HEADSET_WAIT)
            .expect("an instant in the past");
        *locked(&shared.headset) = waiting().map(|old| PendingHeadset { since, ..old });
        refresh_laptop(&shared, true);
        assert_eq!(headset_commands(&inbox), 0, "not carried out late");
        assert_eq!(*locked(&shared.headset), None);
        assert_eq!(shared.state.borrow().refused, 1, "refused once");
    }
}
