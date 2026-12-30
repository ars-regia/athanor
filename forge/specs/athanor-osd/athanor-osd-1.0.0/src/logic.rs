//! What a key does and what the overlay shows (doc_osd.md OD2): the steps and their bounds
//! (OD6), the pending target that quick presses build on, the show rule and the timeout (OD5,
//! OD10), the coalesced announcement (OD11) and the rate of the bus (OD4). No Sal, Wayland or
//! D-Bus type: every rule here is tested without a display. The volume keys act through the
//! audio model, the brightness keys through the battery model (OD17 step 2), the airplane key
//! through the network model and the media keys through the media model; the layout and the
//! touchpad switch come from the compositor client (OD17 step 3).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use athanor_services::airplane;
use athanor_services::audio::{self, AudioCommand, AudioState, Device};
use athanor_services::battery::{Backlight, BatteryCommand, BatteryState};
use athanor_services::logind::SessionEnd;
use athanor_services::media::{MediaCommand, MediaState};
use athanor_services::network::NetworkState;

use crate::bus;
use crate::i18n::{tr, tr_with};
use crate::identify::Mode;

/// A volume key moves the volume by this much (OD6).
pub const STEP: f64 = 5.0;
/// The highest volume a key sets without CC5's opt-in.
pub const CEILING: f64 = 100.0;
/// The highest volume a key sets with CC5's opt-in on (doc_control_center.md CC5).
pub const AMPLIFIED_CEILING: f64 = audio::MAX_PERCENT;
/// The overlay hides this long after the last key (OD10).
pub const TIMEOUT: Duration = Duration::from_secs(2);
/// A run of keys is announced once, this long after the last (OD11).
pub const ANNOUNCE_AFTER: Duration = Duration::from_millis(300);
/// How long a command's target stands for the model's state, which has not caught up with it
/// yet (OD6, "each key acts on the state it sees").
pub const PENDING_FOR: Duration = Duration::from_secs(1);
/// How long a key waits for the audio model's first settled state, or a brightness key for the
/// battery model's first state, before it acts on the state as it is (OD13). The bound runs from the first key of a batch of held keys, not per restart.
/// The unit restarts after 100 ms and the next key within 1 s of a kill shows its overlay
/// (ST5), so the wait leaves about 400 ms for the start itself.
pub const SETTLE_WAIT: Duration = Duration::from_millis(500);
/// More calls than this within [`RATE_WINDOW`] from one sender are dropped (OD4).
pub const RATE_LIMIT: u32 = 30;
pub const RATE_WINDOW: Duration = Duration::from_secs(1);
/// The first wait before logind is asked again for the power key's inhibitor (M10).
pub const POWER_KEY_RETRY: Duration = Duration::from_secs(1);
/// The longest wait between two asks for it.
pub const POWER_KEY_RETRY_MAX: Duration = Duration::from_secs(60);

/// The wait after `delay` before logind is asked for the inhibitor again: doubled, at most
/// [`POWER_KEY_RETRY_MAX`], so the power key is never left to logind for the session.
pub fn next_retry(delay: Duration) -> Duration {
    delay.saturating_mul(2).min(POWER_KEY_RETRY_MAX)
}

/// The screen's backlight moves by this share of its maximum, never less than one raw step
/// (OD6).
pub const BRIGHTNESS_STEP: u32 = 5;
/// The icons of the two backlights, as the control center's brightness slider uses the first.
pub const SCREEN_ICON: &str = "display-brightness-symbolic";
pub const KEYBOARD_ICON: &str = "keyboard-brightness-symbolic";
/// The icons of the states of OD9: Adwaita's, as the bar's network module uses the first.
pub const AIRPLANE_ICON: &str = "airplane-mode-symbolic";
pub const AIRPLANE_OFF_ICON: &str = "airplane-mode-disabled-symbolic";
pub const TOUCHPAD_ICON: &str = "input-touchpad-symbolic";
pub const TOUCHPAD_OFF_ICON: &str = "touchpad-disabled-symbolic";
pub const LAYOUT_ICON: &str = "input-keyboard-symbolic";
const FAILED_ICON: &str = "dialog-error-symbolic";

/// A method of `os.athanor.Osd1` that steps 1 to 4 serve (OD4, OD17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    VolumeUp,
    VolumeDown,
    ToggleMute,
    ToggleMicMute,
    BrightnessUp,
    BrightnessDown,
    KeyboardBrightnessUp,
    KeyboardBrightnessDown,
    CycleKeyboardBrightness,
    ToggleAirplane,
    ToggleTouchpad,
    PlayPause,
    Next,
    Previous,
    /// Monitor identification (OD19), which the surfaces carry out (`crate::identify`).
    IdentifyOutputs,
    DismissOutputIdentifiers,
}

/// What reaches the core from the compositor client (OD6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compositor {
    /// The names of the seat's layouts, in group order.
    Layouts(Vec<String>),
    /// The active layout group changed: never the group known at the start.
    Group(u32),
    /// The touchpads were turned on (`true`) or off by athanor-sulphur's switch (K2).
    Touchpad(bool),
    /// The enabled outputs settled into another display mode (OD14, F-osd-07): read from
    /// the outputs the surfaces watch, not from the compositor client.
    DisplayMode(Mode),
}

/// What a state notice is about (OD9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    Airplane,
    Touchpad,
    Layout,
    Media,
    /// The display mode the outputs settled into (OD14, F-osd-07).
    Display,
    /// What was asked for did not happen: a key with no device or whose model ended.
    Unavailable,
    /// A session that could not end: said even after a dialog that had the surface meanwhile.
    NotEnded,
}

/// A model beside the audio one, whose end [`Core::lost`] is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The battery model: the backlights, the charge and the power source.
    Battery,
    /// The connections and airplane mode.
    Network,
    /// The players.
    Media,
}

/// A state on screen (OD9): an icon and a short label.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub topic: Topic,
    pub icon: &'static str,
    /// The label, also the announcement and the surface's name (OD11).
    pub text: String,
}

/// What is on screen until the timeout.
#[derive(Clone, Debug, PartialEq)]
enum Showing {
    Level(Source),
    Notice(Notice),
}

/// The device a level shows: the default sink, the default source, the screen's backlight or
/// the keyboard's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Output,
    Input,
    Screen,
    Keyboard,
}

/// A level on screen (OD9): what it shows, from the state the model confirmed.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub source: Source,
    /// From 0 to [`Level::max`].
    pub percent: f64,
    pub muted: bool,
    /// The end of the bar: 150 while CC5's opt-in is on or the volume is above 100, else 100.
    /// The part beyond 100 is the warning segment.
    pub max: f64,
    /// The bar's and the control center's icon for the same state (`audio::output_icon`,
    /// `audio::input_icon`).
    pub icon: &'static str,
}

impl Level {
    /// The number the overlay shows.
    pub fn number(&self) -> u32 {
        // At most `audio::MAX_PERCENT`, so the cast cannot truncate.
        self.percent.round().clamp(0.0, audio::MAX_PERCENT) as u32
    }

    /// The content in words (OD11): the announcement and the surface's name.
    pub fn text(&self) -> String {
        let number = self.number().to_string();
        match (self.source, self.muted) {
            (Source::Output, true) => tr("Muted"),
            (Source::Output, false) => tr_with("Volume {percent} percent", "percent", &number),
            (Source::Input, true) => tr("Microphone muted"),
            (Source::Input, false) => tr_with("Microphone {percent} percent", "percent", &number),
            (Source::Screen, _) => tr_with("Brightness {percent} percent", "percent", &number),
            (Source::Keyboard, _) => {
                tr_with("Keyboard brightness {percent} percent", "percent", &number)
            }
        }
    }
}

/// What the overlay's surface is asked to do.
#[derive(Clone, Debug, PartialEq)]
pub enum View {
    /// Show this level, or update the one on screen in place (OD5).
    Show(Level),
    /// Show this state, in place of what is on screen (OD5, OD9).
    Notice(Notice),
    /// Leave, after the timeout.
    Hide,
    /// Announce this text at polite priority.
    Announce(String),
}

/// What [`Core`] asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Command(AudioCommand),
    Battery(BatteryCommand),
    /// Airplane mode, which [`athanor_services::airplane`] carries out.
    Airplane(bool),
    Media(MediaCommand),
    View(View),
}

/// The value a command will set on a device, while the model has not reported it yet.
#[derive(Clone, Debug, PartialEq)]
struct Target {
    name: String,
    percent: f64,
    muted: bool,
    at: Instant,
}

/// The volume one step up from `percent`, never past `ceiling` and never lower than
/// `percent`: a key at or above the ceiling leaves the volume where it is (OD5 still shows it).
pub fn step_up(percent: f64, ceiling: f64) -> f64 {
    if percent >= ceiling {
        percent
    } else {
        (percent.round() + STEP).min(ceiling)
    }
}

/// The volume one step down from `percent`, never below 0.
pub fn step_down(percent: f64) -> f64 {
    (percent.round() - STEP).max(0.0)
}

/// The level a backlight command will set, while the model has not reported it yet.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    name: String,
    level: u32,
    at: Instant,
}

/// The screen's raw step: [`BRIGHTNESS_STEP`] % of `max`, rounded, and at least 1.
fn brightness_step(max: u32) -> u32 {
    let step = u64::from(max)
        .saturating_mul(u64::from(BRIGHTNESS_STEP))
        .saturating_add(50)
        / 100;
    u32::try_from(step).unwrap_or(u32::MAX).max(1)
}

/// The screen's level one step up from `level`, never past `max`.
pub fn brightness_up(level: u32, max: u32) -> u32 {
    level.saturating_add(brightness_step(max)).min(max)
}

/// The screen's level one step down from `level`, never below one raw step: the key never
/// turns the panel black, as the slider never does (`Backlight::raw`).
pub fn brightness_down(level: u32, max: u32) -> u32 {
    level.saturating_sub(brightness_step(max)).max(1).min(level)
}

/// The keyboard's level for `key` from `level`: one hardware level, and the cycle wraps from
/// the highest to off (OD6).
pub fn keyboard_level(key: Key, level: u32, max: u32) -> u32 {
    match key {
        Key::KeyboardBrightnessUp => level.saturating_add(1).min(max),
        Key::KeyboardBrightnessDown => level.saturating_sub(1),
        _ if level >= max => 0,
        _ => level.saturating_add(1),
    }
}

/// The keys' logic and the overlay's state, driven by the bus, the audio model and the clock.
#[derive(Debug, Default)]
pub struct Core {
    output: Option<Target>,
    input: Option<Target>,
    /// The model's count of refused commands when the targets were set.
    refused: u32,
    /// The battery model's last state, which the brightness keys act on.
    battery: BatteryState,
    screen: Option<Pending>,
    keyboard: Option<Pending>,
    /// The battery model's count of refused commands when the backlights' targets were set.
    battery_refused: u32,
    /// What is on screen, until the timeout.
    shown: Option<Showing>,
    /// The network model's last state; `None` until NetworkManager is on the bus.
    network: Option<NetworkState>,
    /// The airplane mode the last key asked for, and when, while the model has not reported
    /// the change to it (OD6, "each key acts on the state it sees").
    airplane: Option<(bool, Instant)>,
    /// The network model's count of refused commands when the airplane target was set: past a
    /// refusal the key acts on the model's state.
    network_refused: u32,
    /// An airplane state not yet announced, and when to show it if nothing else is to be
    /// announced then.
    outcome_at: Option<Instant>,
    /// The airplane mode of the last key that Bluetooth did not follow, until it changes.
    stayed: Option<bool>,
    /// The media model's last state.
    media: MediaState,
    /// The names of the seat's layouts, in group order.
    layouts: Vec<String>,
    hide_at: Option<Instant>,
    announce_at: Option<Instant>,
    /// Keys that came before the model settled, replayed in order once it does.
    held: Vec<Key>,
    /// When the first held key stops waiting for the model.
    hold_until: Option<Instant>,
    /// The wait ended with the model still unsettled: no key waits again until it settles.
    gave_up: bool,
    /// The battery model published a state, or the wait for its first ended: the brightness
    /// keys no longer wait.
    battery_known: bool,
    /// The models that ended ([`Core::lost`]).
    lost: Vec<Part>,
    /// Brightness keys that came before the battery model's first state, replayed in order
    /// once it comes.
    held_lights: Vec<Key>,
    /// When the first held brightness key stops waiting for the battery model.
    lights_until: Option<Instant>,
}

impl Core {
    /// The pending volume of an audio source; `None` for a backlight.
    fn target(&mut self, source: Source) -> Option<&mut Option<Target>> {
        match source {
            Source::Output => Some(&mut self.output),
            Source::Input => Some(&mut self.input),
            Source::Screen | Source::Keyboard => None,
        }
    }

    /// The device `source` names in `state`, and its volume and mute as the next key sees
    /// them: the pending target, while it stands, else the model's.
    fn seen<'a>(
        &mut self,
        source: Source,
        state: &'a AudioState,
        now: Instant,
    ) -> Option<(&'a Device, f64, bool)> {
        let device = device(state, source)?;
        let target = self.target(source)?;
        if target
            .as_ref()
            .is_some_and(|t| t.name != device.name || now.duration_since(t.at) >= PENDING_FOR)
        {
            *target = None;
        }
        Some(match target {
            Some(t) => (device, t.percent, t.muted),
            None => (device, device.percent, device.muted),
        })
    }

    /// Whether keys wait for the model: it has not settled and [`SETTLE_WAIT`], counted from
    /// the first key held, has not ended. Once it has, no key waits until the model settles.
    fn holding(&mut self, state: &AudioState, now: Instant) -> bool {
        if state.settled {
            self.gave_up = false;
            return false;
        }
        if !self.gave_up && now < *self.hold_until.get_or_insert(now + SETTLE_WAIT) {
            return true;
        }
        self.gave_up = true;
        false
    }

    /// Replays the held keys, in order, against `state`.
    fn release(&mut self, state: &AudioState, now: Instant) -> Vec<Effect> {
        self.hold_until = None;
        std::mem::take(&mut self.held)
            .into_iter()
            .flat_map(|key| self.act(key, state, now))
            .collect()
    }

    /// A key: a brightness key held until the battery model's first state, a volume key
    /// while the audio model has not settled, each for at most [`SETTLE_WAIT`] (OD13), else
    /// carried out at once.
    pub fn key(&mut self, key: Key, state: &AudioState, now: Instant) -> Vec<Effect> {
        match key {
            Key::ToggleAirplane => return self.airplane(now),
            // athanor-sulphur owns the switch and binds the key itself (OD3).
            Key::ToggleTouchpad => {
                tracing::info!(
                    "the compositor owns the touchpad switch; ToggleTouchpad does nothing"
                );
                return Vec::new();
            }
            Key::PlayPause | Key::Next | Key::Previous => return self.media_key(key, now),
            Key::IdentifyOutputs | Key::DismissOutputIdentifiers => return Vec::new(),
            _ => {}
        }
        if matches!(
            key,
            Key::BrightnessUp
                | Key::BrightnessDown
                | Key::KeyboardBrightnessUp
                | Key::KeyboardBrightnessDown
                | Key::CycleKeyboardBrightness
        ) {
            // An instant past the clock's end waits for nothing.
            let until = now.checked_add(SETTLE_WAIT).unwrap_or(now);
            if !self.battery_known && now < *self.lights_until.get_or_insert(until) {
                if self.held_lights.len() < bus::KEYS {
                    self.held_lights.push(key);
                } else {
                    tracing::warn!(
                        ?key,
                        "too many keys wait for the battery state; one is dropped"
                    );
                }
                return Vec::new();
            }
            let mut effects = self.release_lights(state, now);
            effects.extend(self.light(key, state, now));
            return effects;
        }
        if self.holding(state, now) {
            if self.held.len() < bus::KEYS {
                self.held.push(key);
            } else {
                tracing::warn!(
                    ?key,
                    "too many keys wait for the audio state; one is dropped"
                );
            }
            return Vec::new();
        }
        let mut effects = self.release(state, now);
        effects.extend(self.act(key, state, now));
        effects
    }

    /// Replays the held brightness keys, in order, against the battery model's last state;
    /// from now on no brightness key waits.
    fn release_lights(&mut self, state: &AudioState, now: Instant) -> Vec<Effect> {
        self.battery_known = true;
        self.lights_until = None;
        std::mem::take(&mut self.held_lights)
            .into_iter()
            .flat_map(|key| self.light(key, state, now))
            .collect()
    }

    /// A key against a state: the commands it sends and the overlay it shows. No device to
    /// act on, as while the sound server is away, sends nothing and says so.
    fn act(&mut self, key: Key, state: &AudioState, now: Instant) -> Vec<Effect> {
        let source = match key {
            Key::ToggleMicMute => Source::Input,
            _ => Source::Output,
        };
        let Some((device, percent, muted)) = self.seen(source, state, now) else {
            tracing::info!(?key, "no default device for the key");
            let (icon, text) = match source {
                Source::Input => (audio::input_icon(true), tr("No microphone")),
                _ => (audio::output_icon(0.0, true), tr("No audio output device")),
            };
            return vec![self.unavailable(icon, text, now)];
        };
        let sink = source == Source::Output;
        let (new_percent, new_muted) = match key {
            Key::VolumeUp => (step_up(percent, state.output_ceiling()), false),
            Key::VolumeDown => (step_down(percent), muted),
            Key::ToggleMute | Key::ToggleMicMute => (percent, !muted),
            // `key` sends the other keys elsewhere and never holds them.
            Key::BrightnessUp
            | Key::BrightnessDown
            | Key::KeyboardBrightnessUp
            | Key::KeyboardBrightnessDown
            | Key::CycleKeyboardBrightness
            | Key::ToggleAirplane
            | Key::ToggleTouchpad
            | Key::PlayPause
            | Key::Next
            | Key::Previous
            | Key::IdentifyOutputs
            | Key::DismissOutputIdentifiers => return Vec::new(),
        };
        let mut effects = Vec::new();
        if new_percent != percent {
            effects.push(Effect::Command(AudioCommand::Volume {
                sink,
                name: device.name.clone(),
                // At most `audio::MAX_PERCENT`, so the cast cannot truncate.
                percent: new_percent.round().clamp(0.0, audio::MAX_PERCENT) as u32,
            }));
        }
        if new_muted != muted {
            effects.push(Effect::Command(AudioCommand::Mute {
                sink,
                name: device.name.clone(),
                on: new_muted,
            }));
        }
        let name = device.name.clone();
        if !effects.is_empty() {
            self.refused = state.refused;
            if let Some(target) = self.target(source) {
                *target = Some(Target {
                    name,
                    percent: new_percent,
                    muted: new_muted,
                    at: now,
                });
            }
        }
        // A key always shows, at the ceiling too (OD5), the value the model confirmed.
        effects.extend(self.show(source, state, now));
        effects
    }

    /// Shows `source` until the timeout and announces it after the run of keys.
    fn show(&mut self, source: Source, state: &AudioState, now: Instant) -> Option<Effect> {
        self.display(Showing::Level(source), now);
        self.level(state)
            .map(|level| Effect::View(View::Show(level)))
    }

    /// Shows `notice` until the timeout and announces it after the run of keys.
    fn notify(&mut self, notice: Notice, now: Instant) -> Effect {
        self.display(Showing::Notice(notice.clone()), now);
        Effect::View(View::Notice(notice))
    }

    /// Puts `showing` on screen until the timeout, with its announcement after the run of keys.
    fn display(&mut self, showing: Showing, now: Instant) {
        self.shown = Some(showing);
        self.hide_at = Some(now + TIMEOUT);
        self.announce_at = Some(now + ANNOUNCE_AFTER);
    }

    /// The airplane key: both radios off, or on again, from the state the key sees (OD6). The
    /// overlay shows the state the model confirms, in place as it changes. With no network
    /// state, the key says that airplane mode is not available: without NetworkManager, after
    /// its model ended, and in the moment before the model's first state.
    fn airplane(&mut self, now: Instant) -> Vec<Effect> {
        let Some(network) = &self.network else {
            let text = tr("Airplane mode is not available");
            return vec![self.unavailable(AIRPLANE_OFF_ICON, text, now)];
        };
        let seen = match self.airplane {
            Some((target, at))
                if now.duration_since(at) < PENDING_FOR
                    && network.refused == self.network_refused =>
            {
                target
            }
            _ => network.airplane,
        };
        self.airplane = Some((!seen, now));
        self.network_refused = network.refused;
        self.outcome_at = None;
        self.stayed = None;
        let notice = airplane_notice(network, None);
        let shown = self.notify(notice, now);
        // The outcome is announced as it comes; this state only when none has come by then.
        self.announce_at = now.checked_add(PENDING_FOR);
        vec![Effect::Airplane(!seen), shown]
    }

    /// A media key on the current player, shown with the action and the player's name (OD5).
    /// Without a player nothing is done and nothing shows.
    fn media_key(&mut self, key: Key, now: Instant) -> Vec<Effect> {
        if self.lost.contains(&Part::Media) {
            let text = tr("Media controls are not available");
            return vec![self.unavailable("media-playback-start-symbolic", text, now)];
        }
        let Some(player) = self.media.current.and_then(|i| self.media.players.get(i)) else {
            tracing::info!(?key, "no media player for the key; nothing is done");
            return Vec::new();
        };
        let name = player.identity.as_str();
        let (command, icon, text) = match key {
            Key::PlayPause if player.playing => (
                MediaCommand::PlayPause,
                "media-playback-pause-symbolic",
                tr_with("Pause {player}", "player", name),
            ),
            Key::PlayPause => (
                MediaCommand::PlayPause,
                "media-playback-start-symbolic",
                tr_with("Play {player}", "player", name),
            ),
            Key::Next => (
                MediaCommand::Next,
                "media-skip-forward-symbolic",
                tr_with("Next track in {player}", "player", name),
            ),
            _ => (
                MediaCommand::Previous,
                "media-skip-backward-symbolic",
                tr_with("Previous track in {player}", "player", name),
            ),
        };
        let notice = Notice {
            topic: Topic::Media,
            icon,
            text,
        };
        vec![Effect::Media(command), self.notify(notice, now)]
    }

    /// A new state of the network model. A change of the hardware switch shows (OD5), and so
    /// does the outcome of the airplane key, which a slow radio can bring after the overlay has
    /// left; a change made elsewhere does not, but the airplane state on screen follows the
    /// model.
    pub fn observe_network(&mut self, network: Option<&NetworkState>, now: Instant) -> Vec<Effect> {
        let before = std::mem::replace(&mut self.network, network.cloned());
        let Some(network) = network else {
            self.airplane = None;
            self.outcome_at = None;
            self.stayed = None;
            return Vec::new();
        };
        // Past its request's time a change is not the key's.
        let asked = self
            .airplane
            .filter(|(_, at)| now.duration_since(*at) < airplane::LATEST);
        let reached = asked.is_some_and(|(target, _)| target == network.airplane)
            && before
                .as_ref()
                .is_some_and(|before| before.airplane != network.airplane);
        // The first refusal since the key. It may be of an earlier request for airplane mode, which
        // the count does not tell, so the change is still awaited.
        let refused = asked.is_some()
            && network.refused != self.network_refused
            && before
                .as_ref()
                .is_some_and(|before| before.refused == self.network_refused);
        if reached {
            self.airplane = None;
        }
        let answered = reached || refused;
        let switched = before
            .as_ref()
            .is_some_and(|before| before.hardware_blocked != network.hardware_blocked);
        self.stayed = self
            .stayed
            .filter(|on| *on == network.airplane && !switched);
        let notice = airplane_notice(network, self.stayed);
        if switched || answered {
            self.outcome(notice, now)
        } else if self.airplane_on_screen() {
            self.shown = Some(Showing::Notice(notice.clone()));
            vec![Effect::View(View::Notice(notice))]
        } else {
            Vec::new()
        }
    }

    /// Bluetooth did not follow the airplane mode `on` that the last key asked for. Shown with
    /// that mode, which the network model may still have to report.
    pub fn bluetooth_stayed(&mut self, on: bool, now: Instant) -> Vec<Effect> {
        let Some(network) = &self.network else {
            return Vec::new();
        };
        if network.airplane == on {
            self.stayed = Some(on);
            let notice = airplane_notice(network, self.stayed);
            return self.outcome(notice, now);
        }
        // Another control may have changed the mode since.
        if self.airplane.is_some_and(|(target, _)| target == on) {
            self.stayed = Some(on);
        }
        Vec::new()
    }

    /// Shows the airplane state to announce, after the announcement of another overlay.
    fn outcome(&mut self, notice: Notice, now: Instant) -> Vec<Effect> {
        self.outcome_at = Some(now);
        if !self.airplane_on_screen() && self.announce_at.is_some() {
            // In its place now, the other overlay would never be announced.
            return Vec::new();
        }
        vec![self.notify(notice, now)]
    }

    fn airplane_on_screen(&self) -> bool {
        matches!(
            &self.shown,
            Some(Showing::Notice(Notice {
                topic: Topic::Airplane,
                ..
            }))
        )
    }

    /// The model of `part` ended: what it told is forgotten, a level of it leaves, and its
    /// keys say from now on that it is not available. `audio` is the audio model's state.
    pub fn lost(&mut self, part: Part, audio: &AudioState, now: Instant) -> Vec<Effect> {
        self.lost.push(part);
        match part {
            Part::Battery => self.observe_battery(&BatteryState::default(), audio, now),
            Part::Network => self.observe_network(None, now),
            Part::Media => {
                self.observe_media(&MediaState::default());
                Vec::new()
            }
        }
    }

    /// The session did not end as the person confirmed: logind failed, or polkit refused. The
    /// bar says the same of its own power menu.
    pub fn not_ended(&mut self, end: SessionEnd, now: Instant) -> Vec<Effect> {
        let action = match end {
            SessionEnd::LogOut => tr("Log Out"),
            SessionEnd::Reboot => tr("Restart"),
            SessionEnd::PowerOff => tr("Shut Down"),
            SessionEnd::RebootToFirmware => tr("Restart to Firmware Setup"),
        };
        let notice = Notice {
            topic: Topic::NotEnded,
            icon: FAILED_ICON,
            text: tr_with("“{action}” did not work", "action", &action),
        };
        vec![self.notify(notice, now)]
    }

    /// The notice of what was asked for and did not happen.
    fn unavailable(&mut self, icon: &'static str, text: String, now: Instant) -> Effect {
        let notice = Notice {
            topic: Topic::Unavailable,
            icon,
            text,
        };
        self.notify(notice, now)
    }

    /// The level on screen again, from the models' states, or its leaving once its device is
    /// gone. Nothing while no level is shown.
    fn refresh(&mut self, audio: &AudioState) -> Option<Effect> {
        if !matches!(self.shown, Some(Showing::Level(_))) {
            return None;
        }
        if let Some(level) = self.level(audio) {
            return Some(Effect::View(View::Show(level)));
        }
        self.shown = None;
        self.hide_at = None;
        self.announce_at = None;
        Some(Effect::View(View::Hide))
    }

    /// A new state of the media model, which the media keys act on.
    pub fn observe_media(&mut self, media: &MediaState) {
        self.media = media.clone();
    }

    /// What the compositor client reports: a change of the layout group or of the touchpads
    /// shows (OD5), from any origin.
    pub fn compositor(&mut self, event: Compositor, now: Instant) -> Vec<Effect> {
        match event {
            Compositor::Layouts(names) => {
                self.layouts = names;
                Vec::new()
            }
            Compositor::Group(group) => {
                let name = usize::try_from(group)
                    .ok()
                    .and_then(|group| self.layouts.get(group))
                    .filter(|name| !name.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| {
                        tr_with(
                            "Layout {number}",
                            "number",
                            &(u64::from(group) + 1).to_string(),
                        )
                    });
                let notice = Notice {
                    topic: Topic::Layout,
                    icon: LAYOUT_ICON,
                    text: name,
                };
                vec![self.notify(notice, now)]
            }
            Compositor::Touchpad(on) => {
                let notice = Notice {
                    topic: Topic::Touchpad,
                    icon: if on { TOUCHPAD_ICON } else { TOUCHPAD_OFF_ICON },
                    text: if on {
                        tr("Touchpad on")
                    } else {
                        tr("Touchpad off")
                    },
                };
                vec![self.notify(notice, now)]
            }
            Compositor::DisplayMode(mode) => vec![self.notify(display_notice(mode), now)],
        }
    }

    /// A brightness key against the battery model's last state. No backlight, as on a desktop
    /// without a keyboard backlight, does nothing and shows nothing, and logs nothing per key:
    /// the start said it once (doc_osd.md, section 9).
    fn light(&mut self, key: Key, state: &AudioState, now: Instant) -> Vec<Effect> {
        let screen = matches!(key, Key::BrightnessUp | Key::BrightnessDown);
        if self.lost.contains(&Part::Battery) {
            let (icon, text) = if screen {
                (SCREEN_ICON, tr("Brightness is not available"))
            } else {
                (KEYBOARD_ICON, tr("Keyboard brightness is not available"))
            };
            return vec![self.unavailable(icon, text, now)];
        }
        let (source, device, pending) = if screen {
            (
                Source::Screen,
                self.battery.backlight.as_ref(),
                &mut self.screen,
            )
        } else {
            (
                Source::Keyboard,
                self.battery.keyboard.as_ref(),
                &mut self.keyboard,
            )
        };
        let Some(Backlight { name, max, level }) = device.cloned() else {
            return Vec::new();
        };
        if pending
            .as_ref()
            .is_some_and(|p| p.name != name || now.duration_since(p.at) >= PENDING_FOR)
        {
            *pending = None;
        }
        let seen = pending.as_ref().map_or(level, |p| p.level);
        let next = match key {
            Key::BrightnessUp => brightness_up(seen, max),
            Key::BrightnessDown => brightness_down(seen, max),
            _ => keyboard_level(key, seen, max),
        };
        let mut effects = Vec::new();
        if next != seen {
            effects.push(Effect::Battery(if screen {
                BatteryCommand::SetBrightness {
                    device: name.clone(),
                    raw: next,
                }
            } else {
                BatteryCommand::SetKeyboardBrightness {
                    device: name.clone(),
                    level: next,
                }
            }));
            *pending = Some(Pending {
                name,
                level: next,
                at: now,
            });
            self.battery_refused = self.battery.refused;
        }
        // A key always shows, at either end too (OD5).
        effects.extend(self.show(source, state, now));
        effects
    }

    /// A new state of the battery model: the backlights' targets it reached or refused are
    /// dropped, and a change the model did not command shows (OD5, OD6). `audio` is the audio
    /// model's state, for a level of the volume that stays on screen.
    pub fn observe_battery(
        &mut self,
        battery: &BatteryState,
        audio: &AudioState,
        now: Instant,
    ) -> Vec<Effect> {
        let before = std::mem::replace(&mut self.battery, battery.clone());
        if battery.refused != self.battery_refused {
            self.battery_refused = battery.refused;
            self.screen = None;
            self.keyboard = None;
        }
        let mut effects = self.release_lights(audio, now);
        let reached = |pending: &Option<Pending>, device: &Option<Backlight>| {
            pending.as_ref().is_some_and(|p| {
                device
                    .as_ref()
                    .is_some_and(|d| d.name == p.name && d.level == p.level)
            })
        };
        if reached(&self.screen, &battery.backlight) {
            self.screen = None;
        }
        if reached(&self.keyboard, &battery.keyboard) {
            self.keyboard = None;
        }
        let mut changed = None;
        if battery.backlight_changes != before.backlight_changes && battery.backlight.is_some() {
            changed = Some(Source::Screen);
        }
        if battery.keyboard_changes != before.keyboard_changes && battery.keyboard.is_some() {
            changed = Some(Source::Keyboard);
        }
        if let Some(source) = changed {
            effects.extend(self.show(source, audio, now));
        } else if matches!(
            self.shown,
            Some(Showing::Level(Source::Screen | Source::Keyboard))
        ) {
            effects.extend(self.refresh(audio));
        }
        effects
    }

    /// A new state of the model: the targets it reached or refused are dropped, and the level
    /// on screen follows it. A change nobody pressed a key for shows nothing (OD5).
    pub fn observe(&mut self, state: &AudioState, now: Instant) -> Vec<Effect> {
        if state.refused != self.refused {
            self.refused = state.refused;
            self.output = None;
            self.input = None;
        }
        if state.settled {
            self.gave_up = false;
        }
        let mut effects = if state.settled {
            self.release(state, now)
        } else {
            Vec::new()
        };
        for source in [Source::Output, Source::Input] {
            let device = device(state, source);
            if let Some(target) = self.target(source) {
                let reached = device.is_some_and(|device| {
                    target.as_ref().is_some_and(|t| {
                        t.name == device.name
                            && t.percent.round() == device.percent.round()
                            && t.muted == device.muted
                    })
                });
                if reached {
                    *target = None;
                }
            }
        }
        effects.extend(self.refresh(state));
        effects
    }

    /// When [`Core::tick`] has something to do next; `None` while hidden and announced, so
    /// an idle overlay holds no timer (OD13).
    pub fn deadline(&self) -> Option<Instant> {
        let hold = self.hold_until.filter(|_| !self.held.is_empty());
        let lights = self.lights_until.filter(|_| !self.held_lights.is_empty());
        let outcome = self.outcome_at.filter(|_| self.announce_at.is_none());
        [self.hide_at, self.announce_at, outcome, hold, lights]
            .into_iter()
            .flatten()
            .min()
    }

    /// The clock reached `now`: the coalesced announcement, then the timeout.
    pub fn tick(&mut self, state: &AudioState, now: Instant) -> Vec<Effect> {
        let mut effects = Vec::new();
        if !self.held.is_empty() && self.hold_until.is_some_and(|at| at <= now) {
            tracing::warn!(
                keys = self.held.len(),
                "the audio state did not settle in time; the held keys act on it as it is"
            );
            self.gave_up = true;
            effects = self.release(state, now);
        }
        if !self.held_lights.is_empty() && self.lights_until.is_some_and(|at| at <= now) {
            tracing::warn!(
                keys = self.held_lights.len(),
                "the battery state did not come in time; the held brightness keys act on none"
            );
            effects.extend(self.release_lights(state, now));
        }
        if self.announce_at.is_some_and(|at| at <= now) {
            self.announce_at = None;
            let text = match &self.shown {
                Some(Showing::Notice(notice)) => Some(notice.text.clone()),
                _ => self.level(state).map(|level| level.text()),
            };
            if let Some(text) = text {
                effects.push(Effect::View(View::Announce(text)));
            }
            // Another overlay was announced: the outcome shows later, as a notice in the same turn
            // of the surface would drop that announcement.
            let said = self.airplane_on_screen();
            self.outcome_at = self
                .outcome_at
                .filter(|_| !said)
                .and_then(|_| now.checked_add(ANNOUNCE_AFTER));
        }
        if self.hide_at.is_some_and(|at| at <= now) {
            self.hide_at = None;
            self.shown = None;
            effects.push(Effect::View(View::Hide));
        }
        if self.announce_at.is_none() && self.outcome_at.is_some_and(|at| at <= now) {
            if let Some(network) = &self.network {
                let notice = airplane_notice(network, self.stayed);
                effects.push(self.notify(notice, now));
            }
        }
        effects
    }

    /// The level on screen, from `state` or the battery model's last state; `None` while
    /// hidden or once its device left.
    fn level(&self, state: &AudioState) -> Option<Level> {
        let Some(Showing::Level(source)) = self.shown else {
            return None;
        };
        let light = match source {
            Source::Screen => Some((self.battery.backlight.as_ref(), SCREEN_ICON)),
            Source::Keyboard => Some((self.battery.keyboard.as_ref(), KEYBOARD_ICON)),
            Source::Output | Source::Input => None,
        };
        if let Some((light, icon)) = light {
            let light = light?;
            return Some(Level {
                source,
                percent: light.percent().clamp(0.0, CEILING),
                muted: false,
                max: CEILING,
                icon,
            });
        }
        let device = device(state, source)?;
        let amplified = source == Source::Output && state.amplified;
        let max = if amplified || device.percent > CEILING {
            AMPLIFIED_CEILING
        } else {
            CEILING
        };
        let icon = match source {
            Source::Output => audio::output_icon(device.percent, device.muted),
            _ => audio::input_icon(device.muted),
        };
        Some(Level {
            source,
            percent: device.percent.clamp(0.0, max),
            muted: device.muted,
            max,
            icon,
        })
    }
}

/// The display mode on screen (OD14, F-osd-07), with GNOME's icon for each.
fn display_notice(mode: Mode) -> Notice {
    let (icon, text) = match mode {
        Mode::Internal => ("computer-symbolic", tr("Built-in display only")),
        Mode::External => ("video-single-display-symbolic", tr("External display only")),
        Mode::Mirror => ("view-mirror-symbolic", tr("Displays mirrored")),
        Mode::Extend => ("video-joined-displays-symbolic", tr("Displays extended")),
    };
    Notice {
        topic: Topic::Display,
        icon,
        text,
    }
}

/// The airplane state on screen: on while both radios are off or a hardware switch blocks
/// them, which shows as the same state (OD5, OD9). `stayed` is the mode that Bluetooth did not
/// follow.
fn airplane_notice(network: &NetworkState, stayed: Option<bool>) -> Notice {
    let (icon, text) = match (network.airplane, network.hardware_blocked) {
        (true, _) if stayed == Some(true) => (
            AIRPLANE_ICON,
            tr("Airplane mode on, but Bluetooth did not turn off"),
        ),
        (_, true) => (
            AIRPLANE_ICON,
            tr("Airplane mode on, by the hardware switch"),
        ),
        (true, false) => (AIRPLANE_ICON, tr("Airplane mode on")),
        (false, false) if stayed == Some(false) => (
            AIRPLANE_OFF_ICON,
            tr("Airplane mode off, but Bluetooth did not turn back on"),
        ),
        (false, false) => (AIRPLANE_OFF_ICON, tr("Airplane mode off")),
    };
    Notice {
        topic: Topic::Airplane,
        icon,
        text,
    }
}

/// The default device of `source`, as the bar and the control center choose it.
fn device(state: &AudioState, source: Source) -> Option<&Device> {
    let (devices, default) = match source {
        Source::Output => (&state.outputs, state.default_output.as_deref()),
        Source::Input => (&state.inputs, state.default_input.as_deref()),
        Source::Screen | Source::Keyboard => return None,
    };
    audio::chosen(devices, default).map(|i| &devices[i])
}

/// Whether a call is taken (OD4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    Yes,
    /// Dropped; `first` for the first drop of the window, the one that is logged.
    Dropped {
        first: bool,
    },
}

/// The bus's rate: at most [`RATE_LIMIT`] calls per sender in each window of [`RATE_WINDOW`]
/// that starts at the sender's first call (OD4).
#[derive(Debug, Default)]
pub struct Rate {
    senders: HashMap<String, (Instant, u32)>,
}

impl Rate {
    pub fn admit(&mut self, sender: &str, now: Instant) -> Admit {
        // Windows that ended are forgotten, so the map holds only the senders of the last
        // second.
        self.senders
            .retain(|_, (start, _)| now.duration_since(*start) < RATE_WINDOW);
        let (_, count) = self.senders.entry(sender.to_owned()).or_insert((now, 0));
        *count = count.saturating_add(1);
        match *count {
            n if n <= RATE_LIMIT => Admit::Yes,
            n => Admit::Dropped {
                first: n == RATE_LIMIT + 1,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, percent: f64, muted: bool) -> Device {
        Device {
            name: name.into(),
            label: name.into(),
            percent,
            muted,
            balance: Some(0.0),
            card: None,
        }
    }

    fn state(output: f64, muted: bool) -> AudioState {
        AudioState {
            outputs: vec![device("speakers", output, muted)],
            inputs: vec![device("mic", 80.0, false)],
            default_output: Some("speakers".into()),
            default_input: Some("mic".into()),
            settled: true,
            ..AudioState::default()
        }
    }

    fn commands(effects: &[Effect]) -> Vec<AudioCommand> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Command(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn volume(percent: u32) -> AudioCommand {
        AudioCommand::Volume {
            sink: true,
            name: "speakers".into(),
            percent,
        }
    }

    fn mute(on: bool) -> AudioCommand {
        AudioCommand::Mute {
            sink: true,
            name: "speakers".into(),
            on,
        }
    }

    #[test]
    fn steps_stop_at_the_ceiling_and_at_zero() {
        assert_eq!(step_up(45.0, CEILING), 50.0);
        assert_eq!(step_up(97.0, CEILING), 100.0);
        assert_eq!(step_up(100.0, CEILING), 100.0);
        assert_eq!(step_up(120.0, CEILING), 120.0, "never lowered by a key up");
        assert_eq!(step_up(100.0, AMPLIFIED_CEILING), 105.0);
        assert_eq!(step_up(148.0, AMPLIFIED_CEILING), 150.0);
        assert_eq!(step_up(150.0, AMPLIFIED_CEILING), 150.0);
        assert_eq!(step_up(44.999, CEILING), 50.0, "the model's rounding noise");
        assert_eq!(step_down(3.0), 0.0);
        assert_eq!(step_down(0.0), 0.0);
        assert_eq!(step_down(130.0), 125.0);
    }

    #[test]
    fn five_quick_presses_move_the_volume_by_25() {
        let mut core = Core::default();
        let now = Instant::now();
        let seen = state(40.0, false);
        let mut sent = Vec::new();
        for i in 0..5 {
            sent.extend(commands(&core.key(
                Key::VolumeUp,
                &seen,
                now + Duration::from_millis(50 * i),
            )));
        }
        assert_eq!(
            sent,
            [45, 50, 55, 60, 65].map(volume).to_vec(),
            "each press acts on the last target"
        );
    }

    #[test]
    fn a_target_the_model_reached_refused_or_outlived_is_dropped() {
        let now = Instant::now();
        // Reached, then changed by a mixer: the next key starts from the mixer's value.
        let mut core = Core::default();
        core.key(Key::VolumeUp, &state(40.0, false), now);
        core.observe(&state(45.0, false), Instant::now());
        core.observe(&state(20.0, false), Instant::now());
        let effects = core.key(Key::VolumeUp, &state(20.0, false), now);
        assert_eq!(commands(&effects), vec![volume(25)]);
        // Refused: the next key starts from what the model holds.
        let mut core = Core::default();
        core.key(Key::VolumeUp, &state(40.0, false), now);
        let refused = AudioState {
            refused: 1,
            ..state(40.0, false)
        };
        core.observe(&refused, Instant::now());
        assert_eq!(
            commands(&core.key(Key::VolumeUp, &refused, now)),
            vec![volume(45)]
        );
        // Outlived: a target older than PENDING_FOR no longer stands.
        let mut core = Core::default();
        core.key(Key::VolumeUp, &state(40.0, false), now);
        let later = now + PENDING_FOR;
        let effects = core.key(Key::VolumeUp, &state(40.0, false), later);
        assert_eq!(commands(&effects), vec![volume(45)]);
    }

    #[test]
    fn raising_a_muted_sink_unmutes_it_and_lowering_keeps_it_muted() {
        let now = Instant::now();
        let mut core = Core::default();
        assert_eq!(
            commands(&core.key(Key::VolumeUp, &state(40.0, true), now)),
            vec![volume(45), mute(false)]
        );
        let mut core = Core::default();
        assert_eq!(
            commands(&core.key(Key::VolumeDown, &state(40.0, true), now)),
            vec![volume(35)]
        );
        let mut core = Core::default();
        assert_eq!(
            commands(&core.key(Key::VolumeUp, &state(100.0, true), now)),
            vec![mute(false)],
            "at the ceiling only the mute changes"
        );
    }

    #[test]
    fn the_mute_keys_toggle_their_own_device_and_build_on_the_target() {
        let now = Instant::now();
        let mut core = Core::default();
        let seen = state(40.0, false);
        assert_eq!(
            commands(&core.key(Key::ToggleMute, &seen, now)),
            vec![mute(true)]
        );
        assert_eq!(
            commands(&core.key(Key::ToggleMute, &seen, now)),
            vec![mute(false)]
        );
        assert_eq!(
            commands(&core.key(Key::ToggleMicMute, &seen, now)),
            vec![AudioCommand::Mute {
                sink: false,
                name: "mic".into(),
                on: true,
            }]
        );
    }

    #[test]
    fn a_key_always_shows_and_the_ceiling_follows_the_opt_in() {
        let now = Instant::now();
        for amplified in [false, true] {
            let mut core = Core::default();
            let at = |percent| AudioState {
                amplified,
                ..state(percent, false)
            };
            let effects = core.key(Key::VolumeUp, &at(100.0), now);
            let raised = AudioCommand::Volume {
                sink: true,
                name: "speakers".into(),
                percent: 105,
            };
            assert_eq!(commands(&effects) == [raised], amplified);

            let mut core = Core::default();
            let seen = at(if amplified { 150.0 } else { 100.0 });
            let effects = core.key(Key::VolumeUp, &seen, now);
            assert!(commands(&effects).is_empty(), "amplified {amplified}");
            let shown = effects.iter().find_map(|e| match e {
                Effect::View(View::Show(level)) => Some(level.clone()),
                _ => None,
            });
            let max = if amplified { 150.0 } else { 100.0 };
            assert_eq!(
                shown.map(|level| (level.percent, level.max)),
                Some((max, max)),
                "amplified {amplified}: the full bar at the ceiling"
            );
        }
        let mut core = Core::default();
        let up = core.key(Key::VolumeUp, &state(130.0, false), now);
        assert!(commands(&up).is_empty(), "amplified elsewhere: not raised");
        let mut core = Core::default();
        let effects = core.key(Key::VolumeDown, &state(130.0, false), now);
        assert!(
            effects.contains(&Effect::View(View::Show(Level {
                source: Source::Output,
                percent: 130.0,
                muted: false,
                max: 150.0,
                icon: "audio-volume-high-symbolic",
            }))),
            "a volume above 100 set elsewhere keeps its warning segment"
        );
    }

    #[test]
    fn a_volume_key_without_a_device_says_so() {
        let empty = AudioState {
            settled: true,
            ..AudioState::default()
        };
        for (key, text) in [
            (Key::VolumeUp, "No audio output device"),
            (Key::VolumeDown, "No audio output device"),
            (Key::ToggleMute, "No audio output device"),
            (Key::ToggleMicMute, "No microphone"),
        ] {
            let now = Instant::now();
            let mut core = Core::default();
            let effects = core.key(key, &empty, now);
            assert!(commands(&effects).is_empty());
            assert_eq!(
                notice(&effects).map(|n| (n.0, n.2)),
                Some((Topic::Unavailable, text.to_owned())),
                "{key:?}"
            );
            assert_eq!(core.deadline(), Some(now + ANNOUNCE_AFTER));
        }
    }

    #[test]
    fn a_level_whose_device_left_is_hidden() {
        let now = Instant::now();
        let hide = [Effect::View(View::Hide)];
        let mut core = Core::default();
        core.key(Key::VolumeUp, &state(30.0, false), now);
        let unplugged = AudioState {
            outputs: Vec::new(),
            default_output: None,
            ..state(30.0, false)
        };
        assert_eq!(core.observe(&unplugged, now), hide);
        assert_eq!(core.deadline(), None, "nothing left to announce or hide");

        let audio = state(30.0, false);
        let mut core = Core::default();
        core.observe_battery(&lights(40, 1), &audio, now);
        core.key(Key::BrightnessUp, &audio, now);
        let gone = BatteryState {
            backlight: None,
            ..lights(40, 1)
        };
        assert_eq!(core.observe_battery(&gone, &audio, now), hide);
        assert_eq!(core.deadline(), None);
    }

    #[test]
    fn a_model_that_ended_hides_its_level_and_its_keys_say_so() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        core.observe_battery(&lights(40, 1), &audio, now);
        core.observe_network(Some(&network(false, false)), now);
        core.observe_media(&media(true));
        core.key(Key::BrightnessUp, &audio, now);
        assert_eq!(
            core.lost(Part::Battery, &audio, now),
            [Effect::View(View::Hide)]
        );
        assert!(core.lost(Part::Network, &audio, now).is_empty());
        assert!(core.lost(Part::Media, &audio, now).is_empty());
        for (key, text) in [
            (Key::BrightnessUp, "Brightness is not available"),
            (
                Key::KeyboardBrightnessUp,
                "Keyboard brightness is not available",
            ),
            (Key::ToggleAirplane, "Airplane mode is not available"),
            (Key::PlayPause, "Media controls are not available"),
        ] {
            let effects = core.key(key, &audio, now);
            assert_eq!(effects.len(), 1, "{key:?} sends no command");
            assert_eq!(
                notice(&effects).map(|n| (n.0, n.2)),
                Some((Topic::Unavailable, text.to_owned())),
                "{key:?}"
            );
        }

        // A key that waited for the first battery state is answered too.
        let mut core = Core::default();
        assert!(core.key(Key::BrightnessDown, &audio, now).is_empty());
        let effects = core.lost(Part::Battery, &audio, now);
        assert_eq!(
            notice(&effects).map(|n| n.2),
            Some("Brightness is not available".into())
        );
    }

    #[test]
    fn a_change_shows_only_while_a_key_shows_the_overlay() {
        let now = Instant::now();
        let mut core = Core::default();
        assert!(
            core.observe(&state(30.0, false), Instant::now()).is_empty(),
            "a mixer's change"
        );
        core.key(Key::VolumeUp, &state(30.0, false), now);
        let effects = core.observe(&state(35.0, false), Instant::now());
        assert!(matches!(
            effects.as_slice(),
            [Effect::View(View::Show(Level { percent, .. }))] if *percent == 35.0
        ));
    }

    #[test]
    fn five_presses_are_announced_once_and_the_overlay_hides_after_the_last() {
        let start = Instant::now();
        let mut core = Core::default();
        let mut seen = state(40.0, false);
        let mut announced = Vec::new();
        let mut hidden = 0;
        for i in 0..5u64 {
            let at = start + Duration::from_millis(100 * i);
            core.key(Key::VolumeUp, &seen, at);
            seen = state(45.0 + 5.0 * i as f64, false);
            core.observe(&seen, Instant::now());
        }
        let last = start + Duration::from_millis(400);
        assert_eq!(core.deadline(), Some(last + ANNOUNCE_AFTER));
        let mut now = last;
        while let Some(at) = core.deadline() {
            assert!(at > now, "the deadline moves forward");
            now = at;
            for effect in core.tick(&seen, now) {
                match effect {
                    Effect::View(View::Announce(text)) => announced.push((text, now)),
                    Effect::View(View::Hide) => hidden += 1,
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        assert_eq!(
            announced,
            vec![("Volume 65 percent".to_owned(), last + ANNOUNCE_AFTER)]
        );
        assert_eq!(hidden, 1);
        assert_eq!(now, last + TIMEOUT, "2 s after the last key");
        assert_eq!(core.deadline(), None, "hidden, no timer");
    }

    #[test]
    fn the_text_names_the_state() {
        let level = |source, percent, muted| Level {
            source,
            percent,
            muted,
            max: CEILING,
            icon: "",
        };
        assert_eq!(
            level(Source::Output, 44.6, false).text(),
            "Volume 45 percent"
        );
        assert_eq!(level(Source::Output, 44.6, true).text(), "Muted");
        assert_eq!(
            level(Source::Input, 80.0, false).text(),
            "Microphone 80 percent"
        );
        assert_eq!(level(Source::Input, 80.0, true).text(), "Microphone muted");
    }

    #[test]
    fn more_than_30_calls_a_second_are_dropped_with_one_line() {
        let start = Instant::now();
        let mut rate = Rate::default();
        let outcomes: Vec<Admit> = (0..32).map(|_| rate.admit(":1.5", start)).collect();
        assert!(outcomes[..30].iter().all(|a| *a == Admit::Yes));
        assert_eq!(outcomes[30], Admit::Dropped { first: true });
        assert_eq!(outcomes[31], Admit::Dropped { first: false });
        assert_eq!(rate.admit(":1.6", start), Admit::Yes, "per sender");
        assert_eq!(
            rate.admit(":1.5", start + RATE_WINDOW),
            Admit::Yes,
            "a new window"
        );
    }

    /// The power key's inhibitor is asked again after 1 s, then each wait doubles up to a
    /// minute and stays there (M10).
    #[test]
    fn the_inhibitor_is_asked_again_from_a_second_doubling_to_a_minute() {
        let waits: Vec<u64> =
            std::iter::successors(Some(POWER_KEY_RETRY), |d| Some(next_retry(*d)))
                .take(9)
                .map(|d| d.as_secs())
                .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn keys_before_the_model_settles_wait_and_replay_in_order() {
        let now = Instant::now();
        let mut core = Core::default();
        let unsettled = AudioState::default();
        assert!(core.key(Key::VolumeUp, &unsettled, now).is_empty());
        assert!(core.key(Key::VolumeUp, &unsettled, now).is_empty());
        assert!(core.deadline().is_some(), "the wait has a bound");
        let effects = core.observe(&state(40.0, false), now + Duration::from_millis(50));
        assert_eq!(commands(&effects), [45, 50].map(volume).to_vec());
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::View(View::Show(_)))));
    }

    #[test]
    fn held_keys_act_on_the_state_as_it_is_after_the_wait() {
        let now = Instant::now();
        let mut core = Core::default();
        let unsettled = AudioState::default();
        assert!(core.key(Key::VolumeUp, &unsettled, now).is_empty());
        assert!(core.tick(&unsettled, now).is_empty(), "not yet");
        assert_eq!(
            notice(&core.tick(&unsettled, now + SETTLE_WAIT)).map(|n| n.2),
            Some("No audio output device".into())
        );
        assert!(core.held.is_empty());
        // The wait is over: a key that comes while the state is still unsettled does not
        // start a new one, until the model settles.
        let later = now + SETTLE_WAIT;
        assert!(notice(&core.key(Key::VolumeUp, &unsettled, later)).is_some());
        assert!(core.held.is_empty());
    }

    #[test]
    fn later_keys_do_not_extend_the_wait_from_the_first_key_held() {
        let now = Instant::now();
        let mut core = Core::default();
        let unsettled = AudioState::default();
        assert!(core.key(Key::VolumeUp, &unsettled, now).is_empty());
        let mid = now + SETTLE_WAIT / 2;
        assert!(core.key(Key::VolumeUp, &unsettled, mid).is_empty());
        assert_eq!(core.deadline(), Some(now + SETTLE_WAIT));
        // The first key's bound passed: this key acts on the state as it is, and holds none.
        let end = now + SETTLE_WAIT;
        assert!(notice(&core.key(Key::VolumeUp, &unsettled, end)).is_some());
        assert!(core.held.is_empty());
        // Once the model settles, a later gap waits again.
        core.observe(&state(40.0, false), end);
        assert!(core.key(Key::VolumeUp, &unsettled, end).is_empty());
        assert_eq!(core.held, [Key::VolumeUp]);
    }

    #[test]
    fn no_more_than_the_bus_queue_waits() {
        let now = Instant::now();
        let mut core = Core::default();
        for _ in 0..bus::KEYS + 4 {
            core.key(Key::VolumeUp, &AudioState::default(), now);
        }
        assert_eq!(core.held.len(), bus::KEYS);
    }

    #[test]
    fn held_keys_act_on_an_unsettled_state_that_has_a_device() {
        let now = Instant::now();
        let mut core = Core::default();
        let unsettled = AudioState {
            settled: false,
            ..state(40.0, false)
        };
        assert!(core.key(Key::VolumeUp, &unsettled, now).is_empty());
        assert!(core.key(Key::VolumeUp, &unsettled, now).is_empty());
        assert!(core.tick(&unsettled, now).is_empty(), "not yet");
        let effects = core.tick(&unsettled, now + SETTLE_WAIT);
        assert_eq!(commands(&effects), [45, 50].map(volume).to_vec());
        assert!(core.held.is_empty());
        assert_eq!(core.deadline(), core.hide_at.min(core.announce_at));
    }

    #[test]
    fn a_key_after_the_state_settled_goes_after_the_held_ones() {
        let now = Instant::now();
        let mut core = Core::default();
        assert!(core
            .key(Key::VolumeUp, &AudioState::default(), now)
            .is_empty());
        assert!(core
            .key(Key::VolumeUp, &AudioState::default(), now)
            .is_empty());
        // The state settled, but `observe` has not run: the new key replays the held ones first.
        let effects = core.key(Key::VolumeDown, &state(40.0, false), now);
        assert_eq!(
            commands(&effects),
            [45, 50, 45].map(volume).to_vec(),
            "two held ups, then the new down"
        );
        assert!(core.held.is_empty());
    }

    /// A laptop's battery state: the screen at `screen` of 100, the keyboard at `keyboard`
    /// of 2.
    fn lights(screen: u32, keyboard: u32) -> BatteryState {
        BatteryState {
            backlight: Some(Backlight {
                name: "intel_backlight".into(),
                max: 100,
                level: screen,
            }),
            keyboard: Some(Backlight {
                name: "tpacpi::kbd_backlight".into(),
                max: 2,
                level: keyboard,
            }),
            ..BatteryState::default()
        }
    }

    fn battery_commands(effects: &[Effect]) -> Vec<BatteryCommand> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Battery(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    fn shown(effects: &[Effect]) -> Option<(Source, u32)> {
        effects.iter().find_map(|e| match e {
            Effect::View(View::Show(level)) => Some((level.source, level.number())),
            _ => None,
        })
    }

    fn screen(raw: u32) -> BatteryCommand {
        BatteryCommand::SetBrightness {
            device: "intel_backlight".into(),
            raw,
        }
    }

    #[test]
    fn brightness_steps_never_reach_zero_and_keyboard_levels_wrap() {
        assert_eq!(brightness_up(50, 100), 55);
        assert_eq!(brightness_up(98, 100), 100);
        assert_eq!(brightness_up(100, 100), 100);
        assert_eq!(brightness_down(50, 100), 45);
        assert_eq!(brightness_down(3, 100), 1, "never below one raw step");
        assert_eq!(brightness_down(1, 100), 1);
        assert_eq!(
            brightness_down(0, 100),
            0,
            "a key down never raises the level"
        );
        assert_eq!(brightness_up(5, 10), 6, "at least one raw step");
        assert_eq!(brightness_down(5, 10), 4);
        assert_eq!(brightness_up(0, 120_000), 6000);
        assert_eq!(brightness_up(u32::MAX - 1, u32::MAX), u32::MAX);
        assert_eq!(keyboard_level(Key::KeyboardBrightnessUp, 1, 2), 2);
        assert_eq!(keyboard_level(Key::KeyboardBrightnessUp, 2, 2), 2);
        assert_eq!(keyboard_level(Key::KeyboardBrightnessDown, 0, 2), 0);
        assert_eq!(keyboard_level(Key::CycleKeyboardBrightness, 1, 2), 2);
        assert_eq!(keyboard_level(Key::CycleKeyboardBrightness, 2, 2), 0);
    }

    #[test]
    fn five_quick_brightness_presses_build_on_the_target_and_show() {
        let mut core = Core::default();
        let now = Instant::now();
        core.observe_battery(&lights(40, 0), &state(50.0, false), now);
        let mut sent = Vec::new();
        for i in 0..5 {
            let effects = core.key(
                Key::BrightnessUp,
                &state(50.0, false),
                now + Duration::from_millis(50 * i),
            );
            assert_eq!(
                shown(&effects),
                Some((Source::Screen, 40)),
                "the confirmed level"
            );
            sent.extend(battery_commands(&effects));
        }
        assert_eq!(sent, [45, 50, 55, 60, 65].map(screen).to_vec());
        let effects = core.observe_battery(&lights(65, 0), &state(50.0, false), now);
        assert_eq!(shown(&effects), Some((Source::Screen, 65)));
    }

    #[test]
    fn a_brightness_key_at_either_end_commands_nothing_and_shows() {
        let now = Instant::now();
        let mut core = Core::default();
        core.observe_battery(&lights(100, 2), &state(50.0, false), now);
        let effects = core.key(Key::BrightnessUp, &state(50.0, false), now);
        assert!(battery_commands(&effects).is_empty());
        assert_eq!(shown(&effects), Some((Source::Screen, 100)));
        let effects = core.key(Key::KeyboardBrightnessUp, &state(50.0, false), now);
        assert!(battery_commands(&effects).is_empty());
        assert_eq!(shown(&effects), Some((Source::Keyboard, 100)));
        let effects = core.key(Key::CycleKeyboardBrightness, &state(50.0, false), now);
        assert_eq!(
            battery_commands(&effects),
            [BatteryCommand::SetKeyboardBrightness {
                device: "tpacpi::kbd_backlight".into(),
                level: 0
            }]
        );
    }

    #[test]
    fn without_a_backlight_its_keys_do_nothing() {
        let now = Instant::now();
        let mut core = Core::default();
        let desktop = BatteryState {
            keyboard: None,
            ..lights(50, 0)
        };
        core.observe_battery(&desktop, &state(50.0, false), now);
        for key in [
            Key::KeyboardBrightnessUp,
            Key::KeyboardBrightnessDown,
            Key::CycleKeyboardBrightness,
        ] {
            assert!(core.key(key, &state(50.0, false), now).is_empty());
        }
        assert_eq!(core.deadline(), None);
        assert!(!core
            .key(Key::BrightnessDown, &state(50.0, false), now)
            .is_empty());
    }

    #[test]
    fn a_brightness_key_before_the_first_battery_state_waits_for_it_and_shows() {
        let mut core = Core::default();
        let now = Instant::now();
        assert!(core
            .key(Key::BrightnessUp, &state(50.0, false), now)
            .is_empty());
        assert_eq!(core.deadline(), Some(now + SETTLE_WAIT));
        let effects = core.observe_battery(
            &lights(40, 0),
            &state(50.0, false),
            now + Duration::from_millis(200),
        );
        assert_eq!(battery_commands(&effects), [screen(45)]);
        assert_eq!(shown(&effects), Some((Source::Screen, 40)));
        assert!(core.held_lights.is_empty());

        // Without a state in time, the held key acts on none, and no later key waits.
        let mut core = Core::default();
        assert!(core
            .key(Key::BrightnessUp, &state(50.0, false), now)
            .is_empty());
        assert!(core.tick(&state(50.0, false), now + SETTLE_WAIT).is_empty());
        assert!(core.held_lights.is_empty());
        assert_eq!(core.deadline(), None);
        core.observe_battery(&lights(40, 0), &state(50.0, false), now + SETTLE_WAIT);
        let effects = core.key(Key::BrightnessUp, &state(50.0, false), now + SETTLE_WAIT);
        assert_eq!(battery_commands(&effects), [screen(45)]);
    }

    #[test]
    fn brightness_keys_do_not_wait_for_the_audio_model() {
        let mut core = Core::default();
        let now = Instant::now();
        core.observe_battery(&lights(40, 0), &state(50.0, false), now);
        let unsettled = AudioState::default();
        let effects = core.key(Key::BrightnessDown, &unsettled, now);
        assert_eq!(battery_commands(&effects), [screen(35)]);
    }

    #[test]
    fn a_backlight_change_the_model_did_not_command_shows() {
        let now = Instant::now();
        let audio = state(50.0, false);
        let mut core = Core::default();
        assert!(core.observe_battery(&lights(40, 1), &audio, now).is_empty());
        assert!(
            core.observe_battery(&lights(45, 1), &audio, now).is_empty(),
            "a change the model commanded, or read on its own write, shows nothing"
        );
        let firmware = BatteryState {
            backlight_changes: 1,
            ..lights(60, 1)
        };
        let effects = core.observe_battery(&firmware, &audio, now);
        assert_eq!(shown(&effects), Some((Source::Screen, 60)));
        assert_eq!(core.deadline(), Some(now + ANNOUNCE_AFTER));
        let controller = BatteryState {
            keyboard_changes: 1,
            ..firmware
        };
        let effects = core.observe_battery(&controller, &audio, now);
        assert_eq!(shown(&effects), Some((Source::Keyboard, 50)));
    }

    #[test]
    fn a_refused_brightness_drops_its_target() {
        let now = Instant::now();
        let audio = state(50.0, false);
        let mut core = Core::default();
        core.observe_battery(&lights(40, 0), &audio, now);
        assert_eq!(
            battery_commands(&core.key(Key::BrightnessUp, &audio, now)),
            [screen(45)]
        );
        let refused = BatteryState {
            refused: 1,
            ..lights(40, 0)
        };
        core.observe_battery(&refused, &audio, now);
        assert_eq!(
            battery_commands(&core.key(Key::BrightnessUp, &audio, now)),
            [screen(45)],
            "the next key acts on the level that stands"
        );
    }

    #[test]
    fn the_text_names_the_backlight() {
        let level = |source| Level {
            source,
            percent: 40.0,
            muted: false,
            max: CEILING,
            icon: "",
        };
        assert_eq!(level(Source::Screen).text(), "Brightness 40 percent");
        assert_eq!(
            level(Source::Keyboard).text(),
            "Keyboard brightness 40 percent"
        );
    }

    fn network(airplane: bool, hardware_blocked: bool) -> NetworkState {
        NetworkState {
            wired: None,
            wifi: None,
            vpns: Vec::new(),
            airplane,
            hardware_blocked,
            refused: 0,
        }
    }

    fn notice(effects: &[Effect]) -> Option<(Topic, &'static str, String)> {
        effects.iter().find_map(|e| match e {
            Effect::View(View::Notice(n)) => Some((n.topic, n.icon, n.text.clone())),
            _ => None,
        })
    }

    fn airplanes(effects: &[Effect]) -> Vec<bool> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::Airplane(on) => Some(*on),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_session_that_did_not_end_is_shown_and_read() {
        let mut core = Core::default();
        let now = Instant::now();
        let effects = core.not_ended(SessionEnd::RebootToFirmware, now);
        let text = "“Restart to Firmware Setup” did not work";
        assert_eq!(
            notice(&effects),
            Some((Topic::NotEnded, FAILED_ICON, text.into()))
        );
        let due = core.deadline().expect("an announcement or the timeout");
        let read = core.tick(&state(40.0, false), due);
        assert!(read.contains(&Effect::View(View::Announce(text.into()))));
    }

    #[test]
    fn the_airplane_key_acts_on_the_state_it_sees_and_shows_the_models() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        let effects = core.key(Key::ToggleAirplane, &audio, now);
        assert!(airplanes(&effects).is_empty(), "no radio is switched");
        assert_eq!(
            notice(&effects),
            Some((
                Topic::Unavailable,
                AIRPLANE_OFF_ICON,
                "Airplane mode is not available".into()
            )),
            "without NetworkManager the key says so"
        );
        core.observe_network(Some(&network(false, false)), now);
        let effects = core.key(Key::ToggleAirplane, &audio, now);
        assert_eq!(airplanes(&effects), [true]);
        assert_eq!(
            notice(&effects),
            Some((
                Topic::Airplane,
                AIRPLANE_OFF_ICON,
                "Airplane mode off".into()
            )),
            "the state the model confirmed, until it reports the new one"
        );
        // A quick second press undoes the first, from its target.
        let effects = core.key(
            Key::ToggleAirplane,
            &audio,
            now + Duration::from_millis(100),
        );
        assert_eq!(airplanes(&effects), [false]);
        // The model reports a change: the notice on screen follows it in place.
        let effects = core.observe_network(Some(&network(true, false)), now);
        assert_eq!(
            notice(&effects),
            Some((Topic::Airplane, AIRPLANE_ICON, "Airplane mode on".into()))
        );
        // Past the target's life the key acts on the model's state.
        let later = now + PENDING_FOR + Duration::from_millis(200);
        assert_eq!(
            airplanes(&core.key(Key::ToggleAirplane, &audio, later)),
            [false]
        );
    }

    /// What the key announces is the outcome, however late, and not the state it was pressed in.
    #[test]
    fn the_airplane_key_announces_the_outcome() {
        let audio = state(40.0, false);
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let refused = NetworkState {
            refused: 1,
            ..network(true, false)
        };
        let off = network(false, false);
        // When the model answers, with what, and what is announced by then and after it.
        for (at, answer, before, after) in [
            (600, &off, None, Some("Airplane mode off")),
            (600, &refused, None, Some("Airplane mode on")),
            // The overlay has left, and is back for the outcome.
            (
                5000,
                &off,
                Some("Airplane mode on"),
                Some("Airplane mode off"),
            ),
            // The key's request is over: this is the bar's switch.
            (20_000, &off, Some("Airplane mode on"), None),
        ] {
            let mut core = Core::default();
            core.observe_network(Some(&network(true, false)), start);
            core.key(Key::ToggleAirplane, &audio, start);
            let said = announced(&mut core, ms(at));
            assert_eq!(said, Vec::from_iter(before), "before {at} ms");
            let shows = core.observe_network(Some(answer), ms(at));
            assert_eq!(notice(&shows).map(|n| n.2).as_deref(), after, "at {at} ms");
            let said = announced(&mut core, ms(at + 5000));
            assert_eq!(said, Vec::from_iter(after), "after {at} ms");
        }
    }

    /// Runs the timers up to `until`: what was announced.
    fn announced(core: &mut Core, until: Instant) -> Vec<String> {
        let mut said = Vec::new();
        while let Some(at) = core.deadline().filter(|at| *at < until) {
            let effects = core.tick(&state(40.0, false), at);
            said.extend(effects.into_iter().filter_map(|effect| match effect {
                Effect::View(View::Announce(text)) => Some(text),
                _ => None,
            }));
        }
        said
    }

    /// The outcome is a change to what the last key asked for. Neither a state that was there
    /// already nor the refusal of an earlier request, such as the bar's, ends the wait.
    #[test]
    fn only_the_change_the_airplane_key_asked_for_is_its_outcome() {
        let audio = state(40.0, false);
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);

        // Two presses before the radios answer the first.
        let mut core = Core::default();
        core.observe_network(Some(&network(false, false)), start);
        core.key(Key::ToggleAirplane, &audio, start);
        core.key(Key::ToggleAirplane, &audio, ms(100));
        for (at, on) in [(200, false), (300, true), (5000, false)] {
            announced(&mut core, ms(at));
            core.observe_network(Some(&network(on, false)), ms(at));
        }
        assert_eq!(announced(&mut core, ms(9000)), ["Airplane mode off"]);

        // An earlier request is refused, and the key's own is slow.
        let refused = |airplane| NetworkState {
            refused: 1,
            ..network(airplane, false)
        };
        let mut core = Core::default();
        core.observe_network(Some(&network(true, false)), start);
        core.key(Key::ToggleAirplane, &audio, start);
        core.observe_network(Some(&refused(true)), ms(200));
        assert_eq!(announced(&mut core, ms(5000)), ["Airplane mode on"]);
        core.observe_network(Some(&refused(false)), ms(5000));
        assert_eq!(announced(&mut core, ms(9000)), ["Airplane mode off"]);

        // After a refusal the key asks again, from the state it sees.
        let mut core = Core::default();
        core.observe_network(Some(&network(true, false)), start);
        core.key(Key::ToggleAirplane, &audio, start);
        core.observe_network(Some(&refused(true)), ms(200));
        let effects = core.key(Key::ToggleAirplane, &audio, ms(400));
        assert_eq!(airplanes(&effects), [false]);
    }

    /// The outcome of a slow radio leaves the volume its announcement, and follows it.
    #[test]
    fn the_airplane_outcome_waits_for_the_announcement_of_another_key() {
        let audio = state(40.0, false);
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let mut core = Core::default();
        core.observe(&audio, start);
        core.observe_network(Some(&network(false, false)), start);
        core.key(Key::ToggleAirplane, &audio, start);
        core.key(Key::VolumeUp, &audio, ms(500));
        let effects = core.observe_network(Some(&network(true, false)), ms(600));
        assert!(notice(&effects).is_none(), "the volume is still to be said");
        // Two times: a surface that takes both in one turn draws anew and drops the announcement.
        let effects = core.tick(&audio, ms(800));
        assert_eq!(effects.len(), 1, "{effects:?}");
        assert!(matches!(&effects[0], Effect::View(View::Announce(_))));
        assert_eq!(announced(&mut core, ms(5000)), ["Airplane mode on"]);

        // Without another key in between it shows at once.
        core.key(Key::ToggleAirplane, &audio, ms(6000));
        let effects = core.observe_network(Some(&network(false, false)), ms(6100));
        assert!(notice(&effects).is_some());

        // The volume's device leaves while the outcome waits.
        core.key(Key::ToggleAirplane, &audio, ms(12_000));
        core.key(Key::VolumeUp, &audio, ms(12_500));
        core.observe_network(Some(&network(true, false)), ms(12_600));
        core.observe(&AudioState::default(), ms(12_700));
        assert_eq!(announced(&mut core, ms(20_000)), ["Airplane mode on"]);

        // The other key comes when the outcome is on screen and not yet said.
        core.observe(&audio, ms(21_000));
        core.key(Key::ToggleAirplane, &audio, ms(22_000));
        core.observe_network(Some(&network(false, false)), ms(22_100));
        core.key(Key::VolumeUp, &audio, ms(22_200));
        let said = announced(&mut core, ms(30_000));
        assert_eq!(said.len(), 2, "{said:?}");
        assert_eq!(said.last().map(String::as_str), Some("Airplane mode off"));
        assert_eq!(core.deadline(), None);
    }

    const STAYED_ON: &str = "Airplane mode on, but Bluetooth did not turn off";
    const STAYED_OFF: &str = "Airplane mode off, but Bluetooth did not turn back on";

    /// The key's request ended with Bluetooth not where airplane mode is: the overlay and the
    /// announcement say so, as it enters and as it leaves.
    #[test]
    fn the_airplane_key_says_that_bluetooth_did_not_follow() {
        let audio = state(40.0, false);
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        for (on, icon, plain, text) in [
            (true, AIRPLANE_ICON, "Airplane mode on", STAYED_ON),
            (false, AIRPLANE_OFF_ICON, "Airplane mode off", STAYED_OFF),
        ] {
            let pressed = || {
                let mut core = Core::default();
                core.observe_network(Some(&network(!on, false)), start);
                core.key(Key::ToggleAirplane, &audio, start);
                core
            };
            let said = Some((Topic::Airplane, icon, text.to_owned()));

            // At once: the state without Bluetooth is not announced any more.
            let mut core = pressed();
            core.observe_network(Some(&network(on, false)), ms(100));
            assert_eq!(notice(&core.bluetooth_stayed(on, ms(200))), said);
            // Another change of the network leaves the text there.
            let wifi = NetworkState {
                wired: Some(true),
                ..network(on, false)
            };
            let effects = core.observe_network(Some(&wifi), ms(300));
            assert_eq!(notice(&effects), said);
            assert_eq!(announced(&mut core, ms(9000)), [text]);

            // The overlay had left.
            let mut core = pressed();
            core.observe_network(Some(&network(on, false)), ms(100));
            assert_eq!(announced(&mut core, ms(9000)), [plain]);
            assert_eq!(notice(&core.bluetooth_stayed(on, ms(9000))), said);
            assert_eq!(announced(&mut core, ms(15_000)), [text]);

            // The core hears it before the state of the network.
            let mut core = pressed();
            assert_eq!(notice(&core.bluetooth_stayed(on, ms(100))), None);
            let effects = core.observe_network(Some(&network(on, false)), ms(100));
            assert_eq!(notice(&effects), said);
            assert_eq!(announced(&mut core, ms(9000)), [text]);

            // The volume is announced first.
            let mut core = pressed();
            core.observe(&audio, start);
            core.observe_network(Some(&network(on, false)), ms(100));
            core.key(Key::VolumeUp, &audio, ms(200));
            assert_eq!(notice(&core.bluetooth_stayed(on, ms(300))), None);
            let said = announced(&mut core, ms(9000));
            assert_eq!(said.len(), 2, "{said:?}");
            assert_eq!(said.last().map(String::as_str), Some(text));
        }
    }

    /// What Bluetooth did is of the airplane mode it did not follow, and of no other.
    #[test]
    fn what_bluetooth_did_ends_with_its_airplane_mode() {
        let audio = state(40.0, false);
        let start = Instant::now();
        let ms = |ms| start + Duration::from_millis(ms);
        let stayed = || {
            let mut core = Core::default();
            core.observe_network(Some(&network(false, false)), start);
            core.key(Key::ToggleAirplane, &audio, start);
            core.observe_network(Some(&network(true, false)), ms(100));
            assert!(notice(&core.bluetooth_stayed(true, ms(200))).is_some());
            core
        };
        let text = |effects: Vec<Effect>| notice(&effects).map(|(_, _, text)| text);

        // The key is pressed again.
        let mut core = stayed();
        let shown = text(core.key(Key::ToggleAirplane, &audio, ms(300)));
        assert_eq!(shown.as_deref(), Some("Airplane mode on"));
        let shown = text(core.observe_network(Some(&network(false, false)), ms(400)));
        assert_eq!(shown.as_deref(), Some("Airplane mode off"));

        // Another control leaves airplane mode, and it is set again.
        let mut core = stayed();
        for (at, on, wanted) in [
            (300, false, "Airplane mode off"),
            (400, true, "Airplane mode on"),
        ] {
            let shown = text(core.observe_network(Some(&network(on, false)), ms(at)));
            assert_eq!(shown.as_deref(), Some(wanted));
        }

        // The hardware switch turns every radio off.
        let mut core = stayed();
        let shown = text(core.observe_network(Some(&network(true, true)), ms(300)));
        let wanted = "Airplane mode on, by the hardware switch";
        assert_eq!(shown.as_deref(), Some(wanted));

        // NetworkManager left.
        let mut core = stayed();
        core.observe_network(None, ms(300));
        let shown = text(core.observe_network(Some(&network(true, false)), ms(400)));
        assert_eq!(shown.as_deref(), Some("Airplane mode on"));

        // An answer that comes once the other mode is on changes nothing.
        let mut core = Core::default();
        core.observe_network(Some(&network(false, false)), start);
        core.key(Key::ToggleAirplane, &audio, start);
        core.observe_network(Some(&network(true, false)), ms(100));
        core.observe_network(Some(&network(false, false)), ms(200));
        assert!(core.bluetooth_stayed(true, ms(300)).is_empty());
        let shown = text(core.observe_network(Some(&network(true, false)), ms(400)));
        assert_eq!(shown.as_deref(), Some("Airplane mode on"));
    }

    #[test]
    fn a_hardware_switch_shows_and_a_change_from_a_shell_control_does_not() {
        let now = Instant::now();
        let mut core = Core::default();
        assert!(
            core.observe_network(Some(&network(false, false)), now)
                .is_empty(),
            "the first state"
        );
        assert!(
            core.observe_network(Some(&network(true, false)), now)
                .is_empty(),
            "the bar's airplane switch is its own feedback"
        );
        let effects = core.observe_network(Some(&network(true, true)), now);
        assert_eq!(
            notice(&effects).map(|(topic, icon, _)| (topic, icon)),
            Some((Topic::Airplane, AIRPLANE_ICON))
        );
        let effects = core.observe_network(Some(&network(false, false)), now);
        assert_eq!(
            notice(&effects),
            Some((
                Topic::Airplane,
                AIRPLANE_OFF_ICON,
                "Airplane mode off".into()
            )),
            "the switch let go"
        );
        assert!(
            core.observe_network(None, now).is_empty(),
            "NetworkManager left"
        );
    }

    fn media(playing: bool) -> MediaState {
        MediaState {
            players: vec![athanor_services::media::Player {
                bus_name: "org.mpris.MediaPlayer2.lollypop".into(),
                identity: "Lollypop".into(),
                track: None,
                playing,
                can_next: true,
                can_previous: true,
                can_seek: false,
                position_us: None,
                length_us: None,
                art: None,
            }],
            current: Some(0),
            refused: 0,
            settled: true,
        }
    }

    #[test]
    fn a_media_key_shows_its_action_with_the_players_name() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        assert!(
            core.key(Key::PlayPause, &audio, now).is_empty(),
            "no player: nothing is done"
        );
        core.observe_media(&media(true));
        let effects = core.key(Key::PlayPause, &audio, now);
        assert!(effects.contains(&Effect::Media(MediaCommand::PlayPause)));
        assert_eq!(notice(&effects).map(|n| n.2), Some("Pause Lollypop".into()));
        core.observe_media(&media(false));
        let effects = core.key(Key::PlayPause, &audio, now);
        assert_eq!(notice(&effects).map(|n| n.2), Some("Play Lollypop".into()));
        let effects = core.key(Key::Next, &audio, now);
        assert!(effects.contains(&Effect::Media(MediaCommand::Next)));
        assert_eq!(
            notice(&effects).map(|n| n.2),
            Some("Next track in Lollypop".into())
        );
        let effects = core.key(Key::Previous, &audio, now);
        assert!(effects.contains(&Effect::Media(MediaCommand::Previous)));
    }

    #[test]
    fn the_touchpad_key_does_nothing_and_the_compositors_switch_shows() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        assert!(
            core.key(Key::ToggleTouchpad, &audio, now).is_empty(),
            "athanor-sulphur owns the switch"
        );
        let effects = core.compositor(Compositor::Touchpad(false), now);
        assert_eq!(
            notice(&effects),
            Some((Topic::Touchpad, TOUCHPAD_OFF_ICON, "Touchpad off".into()))
        );
    }

    #[test]
    fn a_layout_change_shows_the_layouts_name_and_is_announced_once() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        let names = vec![
            "English (US)".to_owned(),
            "Italian".to_owned(),
            String::new(),
        ];
        assert!(core.compositor(Compositor::Layouts(names), now).is_empty());
        let effects = core.compositor(Compositor::Group(1), now);
        assert_eq!(
            notice(&effects),
            Some((Topic::Layout, LAYOUT_ICON, "Italian".into()))
        );
        let effects = core.compositor(Compositor::Group(2), now);
        assert_eq!(
            notice(&effects).map(|n| n.2),
            Some("Layout 3".into()),
            "no name"
        );
        let effects = core.tick(&audio, now + ANNOUNCE_AFTER);
        assert_eq!(effects, [Effect::View(View::Announce("Layout 3".into()))]);
        let effects = core.tick(&audio, now + TIMEOUT);
        assert_eq!(effects, [Effect::View(View::Hide)]);
    }

    #[test]
    fn a_display_mode_shows_as_a_notice_with_the_timeout_and_one_announcement() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        let effects = core.compositor(Compositor::DisplayMode(Mode::Mirror), now);
        assert_eq!(
            notice(&effects),
            Some((
                Topic::Display,
                "view-mirror-symbolic",
                "Displays mirrored".into()
            ))
        );
        let effects = core.tick(&audio, now + ANNOUNCE_AFTER);
        assert_eq!(
            effects,
            [Effect::View(View::Announce("Displays mirrored".into()))]
        );
        let effects = core.tick(&audio, now + TIMEOUT);
        assert_eq!(effects, [Effect::View(View::Hide)]);
        for (mode, text) in [
            (Mode::Internal, "Built-in display only"),
            (Mode::External, "External display only"),
            (Mode::Extend, "Displays extended"),
        ] {
            let effects = core.compositor(Compositor::DisplayMode(mode), now);
            assert_eq!(notice(&effects).map(|n| n.2), Some(text.into()));
        }
    }

    #[test]
    fn a_volume_key_replaces_a_notice_on_screen() {
        let now = Instant::now();
        let audio = state(40.0, false);
        let mut core = Core::default();
        core.compositor(Compositor::Touchpad(true), now);
        let effects = core.key(Key::VolumeUp, &audio, now);
        assert!(effects
            .iter()
            .any(|e| matches!(e, Effect::View(View::Show(_)))));
        let effects = core.tick(&audio, now + ANNOUNCE_AFTER);
        assert_eq!(
            effects,
            [Effect::View(View::Announce("Volume 40 percent".into()))],
            "the level the model confirmed, not the notice it replaced"
        );
    }
}
