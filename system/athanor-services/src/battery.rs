//! UPower, the power profiles, the backlight and the keyboard backlight, as the battery module
//! shows them (doc_bar.md, BR3; doc_control_center.md, CC3) and the on-screen display steps
//! them (doc_osd.md, OD6). Both backlights are read from sysfs and written through logind, so
//! the process needs no write access to sysfs and no group. The model follows UPower and the
//! profiles daemon through two mirrors and publishes a [`BatteryState`]; it reads the backlight
//! again when the kernel signals it, and the keyboard backlight when UPower does.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File};
use std::future::Future;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::io::unix::AsyncFd;
use tokio::io::Interest;
use tokio::runtime::Handle;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use zbus::proxy::{MethodFlags, SignalStream};
use zbus::{Connection, Proxy};
use zbus::{OwnedObjectPath, Variant};

use crate::client::{Client, Next};
use crate::mirror::{self, Snapshot, Source, TIMEOUT};
use crate::props::{self, Objects, Props, PROPERTIES};
use crate::retry;
use crate::runtime::{Bus, Buses};

pub const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
pub const DISPLAY_DEVICE: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
pub const DEVICE_IFACE: &str = "org.freedesktop.UPower.Device";
/// Owned by tuned-ppd and by power-profiles-daemon 0.20 and later.
pub const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
pub const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
/// In the order the popover lists them.
pub const PROFILE_NAMES: [&str; 3] = ["power-saver", "balanced", "performance"];
pub const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
pub const LEDS_ROOT: &str = "/sys/class/leds";
/// UPower's keyboard backlight, whose signal names the source of a change (doc_osd.md OD6).
const KBD_BACKLIGHT_PATH: &str = "/org/freedesktop/UPower/KbdBacklight";
const KBD_BACKLIGHT: &str = "org.freedesktop.UPower.KbdBacklight";
/// How long after its command ended a level this model wrote stands for the backlight's
/// notification of that write, which may come before or after logind's reply.
const COMMANDED_FOR: Duration = Duration::from_secs(1);
const LOGIN1: &str = "org.freedesktop.login1";
/// logind resolves `auto` to the caller's session.
const SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const SESSION: &str = "org.freedesktop.login1.Session";

const TYPE_BATTERY: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Charge {
    Charging,
    Discharging,
    Full,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub percent: f64,
    pub charge: Charge,
    /// Until empty while discharging, until full while charging; `None` when UPower does
    /// not know yet.
    pub seconds: Option<u64>,
}

/// The display device's battery; `None` when it is not a present battery, and then the
/// module hides (SH1).
pub fn battery(props: &Props) -> Option<Battery> {
    if props::get_u32(props, "Type") != Some(TYPE_BATTERY)
        || props::get_bool(props, "IsPresent") != Some(true)
    {
        return None;
    }
    let percent = props::get_f64(props, "Percentage")
        .filter(|p| p.is_finite())?
        .clamp(0.0, 100.0);
    let charge = match props::get_u32(props, "State") {
        Some(1) => Charge::Charging,
        Some(2 | 3) => Charge::Discharging,
        Some(4) => Charge::Full,
        _ => Charge::Unknown,
    };
    let key = match charge {
        Charge::Charging => Some("TimeToFull"),
        Charge::Discharging => Some("TimeToEmpty"),
        Charge::Full | Charge::Unknown => None,
    };
    let seconds = key
        .and_then(|key| props::get_i64(props, key))
        .and_then(|seconds| u64::try_from(seconds).ok())
        .filter(|&seconds| seconds > 0);
    Some(Battery {
        percent,
        charge,
        seconds,
    })
}

pub fn icon(battery: &Battery) -> &'static str {
    let charging = battery.charge == Charge::Charging;
    match (battery.charge, battery.percent) {
        (Charge::Full, _) => "battery-full-charged-symbolic",
        (_, p) if p >= 80.0 => {
            if charging {
                "battery-full-charging-symbolic"
            } else {
                "battery-full-symbolic"
            }
        }
        (_, p) if p >= 50.0 => {
            if charging {
                "battery-good-charging-symbolic"
            } else {
                "battery-good-symbolic"
            }
        }
        (_, p) if p >= 20.0 => {
            if charging {
                "battery-low-charging-symbolic"
            } else {
                "battery-low-symbolic"
            }
        }
        (_, p) if p >= 5.0 => {
            if charging {
                "battery-caution-charging-symbolic"
            } else {
                "battery-caution-symbolic"
            }
        }
        _ => {
            if charging {
                "battery-empty-charging-symbolic"
            } else {
                "battery-empty-symbolic"
            }
        }
    }
}

pub fn hours_minutes(seconds: u64) -> (u64, u64) {
    let minutes = seconds / 60;
    (minutes / 60, minutes % 60)
}

/// The profiles the daemon offers, in `PROFILE_NAMES` order, and the active one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profiles {
    pub offered: Vec<&'static str>,
    pub active: String,
}

/// The `Profile` of each entry of `Profiles`, `aa{sv}`; an entry of another shape is skipped.
fn offered_profiles(props: &Props) -> Option<Vec<String>> {
    let Variant::Array(entries) = &**props.get("Profiles")? else {
        return None;
    };
    Some(
        entries
            .iter()
            .filter_map(|entry| {
                let Variant::Dict(dict) = entry else {
                    return None;
                };
                match dict.get::<&str, Variant>(&"Profile") {
                    Ok(Some(Variant::Str(name))) => Some(name.as_str().to_owned()),
                    _ => None,
                }
            })
            .collect(),
    )
}

/// `None` when the reply names no profile the bar knows.
pub fn profiles(props: &Props) -> Option<Profiles> {
    let offered = offered_profiles(props)?;
    let known: Vec<&'static str> = PROFILE_NAMES
        .into_iter()
        .filter(|name| offered.iter().any(|offered| offered == name))
        .collect();
    let active = props::get_str(props, "ActiveProfile")
        .filter(|active| known.contains(active))?
        .to_owned();
    Some(Profiles {
        offered: known,
        active,
    })
}

/// The health of the battery that powers the machine (doc_control_center.md, CC5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Health {
    /// The charge the battery holds when full, in percent of what it held new; `None` when
    /// UPower does not know its design capacity.
    pub capacity: Option<f64>,
    /// `None` when the battery does not report them.
    pub cycles: Option<u32>,
}

/// The battery's health; `None` when UPower knows neither value. UPower reports an unknown
/// capacity as 0 and unknown cycles as -1 or 0 (`up-device-battery.c`).
pub fn health(props: &Props) -> Option<Health> {
    let capacity = props::get_f64(props, "Capacity")
        .filter(|capacity| capacity.is_finite() && *capacity > 0.0)
        .map(|capacity| capacity.min(100.0));
    let cycles = props::get_i32(props, "ChargeCycles")
        .filter(|&cycles| cycles > 0)
        .and_then(|cycles| u32::try_from(cycles).ok());
    (capacity.is_some() || cycles.is_some()).then_some(Health { capacity, cycles })
}

/// The charge limit, which UPower 1.91 turns on or off at the thresholds it reports and offers
/// no way to set (doc_control_center.md, CC5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChargeLimit {
    /// Whether UPower holds the battery between the thresholds.
    pub enabled: bool,
    /// Charging resumes below this level, in percent.
    pub start: u32,
    /// Charging stops at this level, in percent.
    pub end: u32,
}

/// `None` when the battery does not support a limit, and then no switch is shown.
pub fn charge_limit(props: &Props) -> Option<ChargeLimit> {
    if props::get_bool(props, "ChargeThresholdSupported") != Some(true) {
        return None;
    }
    Some(ChargeLimit {
        enabled: props::get_bool(props, "ChargeThresholdEnabled")?,
        start: props::get_u32(props, "ChargeStartThreshold")?,
        end: props::get_u32(props, "ChargeEndThreshold")?,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Backlight {
    /// The directory's name under its class, `/sys/class/backlight` or `/sys/class/leds`, as
    /// logind's `SetBrightness` takes it.
    pub name: String,
    pub max: u32,
    pub level: u32,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

fn read_u32(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// The panel's backlight: firmware first, then platform, then raw, as the kernel documents
/// the preference; `None` without one, and then the popover shows no brightness.
pub fn read_backlight(root: &Path) -> Option<Backlight> {
    let rank = |kind: &str| match kind {
        "firmware" => Some(0),
        "platform" => Some(1),
        "raw" => Some(2),
        _ => None,
    };
    let mut found: Vec<(u8, Backlight)> = fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| valid_name(name))?;
            let dir = entry.path();
            let kind = fs::read_to_string(dir.join("type")).ok()?;
            let rank = rank(kind.trim())?;
            Some((rank, read_device(&dir, name)?))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    found.into_iter().next().map(|(_, backlight)| backlight)
}

/// The keyboard backlight: the first `*::kbd_backlight` device under `root`, by name, read like
/// the screen's (doc_osd.md OD6); `None` without one.
pub fn read_keyboard_backlight(root: &Path) -> Option<Backlight> {
    let mut found: Vec<Backlight> = fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| valid_name(name) && name.ends_with("::kbd_backlight"))?;
            read_device(&entry.path(), name)
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.into_iter().next()
}

/// A device of the backlight or LED class, with a maximum above 0.
fn read_device(dir: &Path, name: String) -> Option<Backlight> {
    let max = read_u32(&dir.join("max_brightness")).filter(|&max| max > 0)?;
    let level = read_u32(&dir.join("brightness"))?.min(max);
    Some(Backlight { name, max, level })
}

impl Backlight {
    pub fn percent(&self) -> f64 {
        f64::from(self.level) * 100.0 / f64::from(self.max)
    }

    /// The level for `percent`, never 0: a slider at the left end must not turn the panel
    /// black.
    pub fn raw(&self, percent: f64) -> u32 {
        let percent = if percent.is_finite() {
            percent.clamp(0.0, 100.0)
        } else {
            100.0
        };
        // At most `max`, so the cast cannot truncate.
        ((percent * f64::from(self.max) / 100.0).round() as u32).clamp(1, self.max)
    }
}

/// The display device's level alone, in whole percent, for a reader that shows the level and
/// nothing else, and commands nothing (doc_lock_and_prompts.md, LP6): `None` until UPower
/// answers, and while the display device is not a present battery. Only the three properties of
/// the display device that make its level are kept, mirrored on `connection` from `handle`'s
/// runtime, so no time to empty or to full is held, and the receiver changes with the level
/// alone; there is no command channel.
pub fn level(handle: &Handle, connection: Connection) -> watch::Receiver<Option<u8>> {
    let upower = mirror::spawn(
        handle,
        connection,
        UPOWER,
        Source::Only(
            DISPLAY_DEVICE,
            DEVICE_IFACE,
            &["Type", "IsPresent", "Percentage"],
        ),
    );
    mirror::map(handle, upower, |snapshot| {
        let device = props::lookup(&snapshot.objects, DISPLAY_DEVICE, DEVICE_IFACE)?;
        // At most 100, as `battery` clamps it, so the cast cannot truncate.
        battery(device).map(|battery| battery.percent.round() as u8)
    })
}

/// What the battery module shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatteryState {
    pub battery: Option<Battery>,
    pub profiles: Option<Profiles>,
    pub backlight: Option<Backlight>,
    /// The keyboard backlight; its level runs from 0, off, to `max`.
    pub keyboard: Option<Backlight>,
    /// Counts the backlight's changes this model did not command, each a `POLLPRI` of its
    /// `actual_brightness` with no write of the model's to account for it: the firmware's, and
    /// those of any other writer (doc_osd.md OD5, OD6). One that left the level where it was,
    /// as a hotkey at the end of the range, counts too.
    pub backlight_changes: u32,
    /// Counts the keyboard backlight's changes that UPower reports with the source `external`,
    /// the embedded controller's (doc_osd.md OD6).
    pub keyboard_changes: u32,
    /// Counts the commands a service refused or did not answer: the state is published again
    /// after each, so a reader that sees this change knows its last action did not complete.
    /// Beyond the plan's three fields, so the bar keeps its "action did not complete" note.
    pub refused: u32,
    /// Counts the charge-limit commands the model has finished: carried out, refused, not
    /// answered, or replaced by a newer one while waiting, which then never runs. The Battery
    /// page holds its switch until this has counted every limit it sent.
    pub limit_answered: u64,
    /// The health of the battery that powers the machine, which UPower reports on that battery's
    /// device and not on the display device.
    pub health: Option<Health>,
    /// That battery's charge limit, from the same device.
    pub charge_limit: Option<ChargeLimit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatteryCommand {
    SetProfile(String),
    /// Turns the charge limit of the battery that powers the machine on or off, through UPower's
    /// `EnableChargeThreshold` under its `enable-charging-limit` action.
    SetChargeLimit(bool),
    SetBrightness {
        device: String,
        raw: u32,
    },
    /// A level of the keyboard backlight, from 0 to its `max`.
    SetKeyboardBrightness {
        device: String,
        level: u32,
    },
}

/// Starts the model on `handle`'s runtime. `backlight_dir` and `leds_dir` are the sysfs
/// directories the backlight and the keyboard backlight are read from. The receiver ends when
/// the model does. While there is no system bus only the two backlights are shown, and a command
/// is refused.
pub fn spawn(
    handle: &Handle,
    buses: Buses,
    backlight_dir: PathBuf,
    leds_dir: PathBuf,
) -> (
    watch::Receiver<BatteryState>,
    mpsc::UnboundedSender<BatteryCommand>,
) {
    start(handle, buses, backlight_dir, leds_dir, None)
}

/// [`spawn`], with the backlight's notifications from `notices` instead of its
/// `actual_brightness` when they are given, as a test gives them.
fn start(
    handle: &Handle,
    buses: Buses,
    backlight_dir: PathBuf,
    leds_dir: PathBuf,
    notices: Option<mpsc::Receiver<()>>,
) -> (
    watch::Receiver<BatteryState>,
    mpsc::UnboundedSender<BatteryCommand>,
) {
    let (state, rx) = watch::channel(BatteryState::default());
    let (commands, command_rx) = mpsc::unbounded_channel();
    let model = handle.clone();
    handle.spawn(async move {
        let dirs = Dirs {
            backlight: backlight_dir,
            leds: leds_dir,
        };
        let mut kept = Kept::new(&model, dirs, notices);
        let mut client = Client::new(buses, Bus::System, command_rx);
        loop {
            publish(&state, kept.state());
            let next = tokio::select! {
                next = client.connect() => next,
                () = notified(&mut kept.notices) => {
                    kept.backlight = read_backlight(&kept.dirs.backlight);
                    kept.backlight_changes = kept.backlight_changes.wrapping_add(1);
                    continue;
                }
            };
            match next {
                Next::Connection(connection) => {
                    if !run(&model, connection, &mut kept, &state, &mut client).await {
                        return;
                    }
                    tracing::warn!("the system bus closed; the battery module is hidden");
                }
                Next::Refused(command) => kept.refuse(&command),
                Next::Away => {}
                Next::Ended => return,
            }
        }
    });
    (rx, commands)
}

/// The sysfs directories of the two backlights.
struct Dirs {
    backlight: PathBuf,
    leds: PathBuf,
}

/// Sends a notice on each `POLLPRI` of `path`, the backlight's `actual_brightness`, which the
/// kernel raises on every sysfs write and every hotkey change (doc_osd.md OD6). A file that
/// cannot be polled, as one outside sysfs, is logged once and sends nothing.
fn watch_backlight(handle: &Handle, path: PathBuf, notices: mpsc::Sender<()>) {
    handle.spawn(async move {
        let watched = File::open(&path).and_then(|file| {
            rearm(&file)?;
            register(file)
        });
        let file = match watched {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "the backlight's changes are not signalled; a change by the firmware shows no overlay");
                return;
            }
        };
        loop {
            let mut ready = match file.ready(Interest::PRIORITY).await {
                Ok(ready) => ready,
                Err(err) => {
                    tracing::warn!(path = %path.display(), error = %err, "the backlight's signal failed; its changes are no longer followed");
                    return;
                }
            };
            if let Err(err) = rearm(ready.get_inner()) {
                tracing::warn!(path = %path.display(), error = %err, "the backlight cannot be read; its changes are no longer followed");
                return;
            }
            ready.clear_ready();
            // A full queue already holds a notice, and one read of the level serves both.
            if let Err(TrySendError::Closed(())) = notices.try_send(()) {
                return;
            }
        }
    });
}

/// Registers `file` with the reactor for `POLLPRI`, the readiness sysfs raises on a change.
#[allow(unsafe_code)]
fn register(file: File) -> io::Result<AsyncFd<File>> {
    // SAFETY: the `AsyncFd` owns the `File`, which owns its descriptor and closes it only
    // when dropped, so the descriptor stays open and the same for the `AsyncFd`'s lifetime.
    let registered = unsafe { AsyncFd::register_with_interest(file, Interest::PRIORITY) };
    Ok(registered?)
}

/// sysfs raises `POLLPRI` again only once the attribute has been read from its start.
fn rearm(file: &File) -> io::Result<()> {
    let mut buffer = [0; 16];
    file.read_at(&mut buffer, 0).map(|_| ())
}

/// The levels this model wrote to the backlight, each until the backlight's notification of
/// it arrives, or [`COMMANDED_FOR`] after its command ended. Each command and each notification
/// forgets the levels that stood longer, so a backlight that never notifies keeps only the
/// writes of the last [`COMMANDED_FOR`].
#[derive(Debug, Default)]
struct Commanded {
    /// The level and when its command ended; `None` while it runs.
    levels: VecDeque<(u32, Option<Instant>)>,
}

impl Commanded {
    fn start(&mut self, level: u32, now: Instant) {
        self.prune(now);
        self.levels.push_back((level, None));
    }

    /// Forgets the levels whose command ended [`COMMANDED_FOR`] or more before `now`.
    fn prune(&mut self, now: Instant) {
        self.levels.retain(|(_, ended)| {
            ended.is_none_or(|ended| now.duration_since(ended) < COMMANDED_FOR)
        });
    }

    /// The running command ended, carried out or refused.
    fn finish(&mut self, now: Instant) {
        if let Some(entry) = self.levels.iter_mut().find(|(_, ended)| ended.is_none()) {
            entry.1 = Some(now);
        }
    }

    /// Whether a notification that found `level` is the one of a write of this model's. It
    /// takes that write, and the earlier ones, whose notifications the kernel folded into it.
    fn take(&mut self, level: u32, now: Instant) -> bool {
        self.prune(now);
        match self
            .levels
            .iter()
            .position(|(written, _)| *written == level)
        {
            Some(at) => {
                self.levels.drain(..=at);
                true
            }
            None => false,
        }
    }
}

/// UPower's `BrightnessChangedWithSource` of the keyboard backlight, from its owner only;
/// `None`, with one journal line, when it cannot be followed.
async fn keyboard_signals(connection: &Connection) -> Option<SignalStream<'static>> {
    let subscribed = async {
        let proxy = Proxy::new(connection, UPOWER, KBD_BACKLIGHT_PATH, KBD_BACKLIGHT).await?;
        proxy.receive_signal("BrightnessChangedWithSource").await
    };
    match subscribed.await {
        Ok(signals) => Some(signals),
        Err(err) => {
            tracing::warn!(error = %err, "UPower's keyboard backlight is not followed; a change by the embedded controller shows no overlay");
            None
        }
    }
}

/// The battery that powers the machine, followed from its `PropertiesChanged`. Health and the
/// charge limit live on this device: UPower copies only the charge, its time and the limit's
/// state to the display device (`up_daemon_update_display_battery`, `up-daemon.c`), and only a
/// battery's device carries out `EnableChargeThreshold`.
struct PowerBattery {
    path: String,
    objects: Objects,
    signals: SignalStream<'static>,
}

impl PowerBattery {
    fn props(&self) -> Option<&Props> {
        props::lookup(&self.objects, &self.path, DEVICE_IFACE)
    }
}

/// A search for the battery that powers the machine.
type Finding = Pin<Box<dyn Future<Output = Option<PowerBattery>> + Send>>;

/// The first device UPower lists that is a battery powering the machine, or `Some(None)` when
/// there is none, as on a desktop; `None`, with a journal line, when UPower or a device that may
/// be the battery did not answer.
// shortcut: a battery added after UPower started is followed only from UPower's next start;
// follow `DeviceAdded` when a machine with a hot-swapped battery needs it.
async fn power_battery(connection: Connection) -> Option<Option<PowerBattery>> {
    let listed = async {
        let upower = Proxy::new(&connection, UPOWER, UPOWER_PATH, UPOWER).await?;
        let paths: Vec<OwnedObjectPath> = upower.call("EnumerateDevices", &()).await?;
        Ok::<_, zbus::Error>(paths)
    };
    let paths = match timeout(TIMEOUT, listed).await {
        Ok(Ok(paths)) => paths,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "UPower's devices could not be read");
            return None;
        }
        Err(_) => {
            tracing::warn!("UPower did not list its devices within 5 s");
            return None;
        }
    };
    let mut skipped = false;
    for path in paths {
        let read = async {
            let device = Proxy::new(&connection, UPOWER, path.clone(), PROPERTIES).await?;
            // Subscribed before the read, so no change falls between the two.
            let signals = device.receive_signal("PropertiesChanged").await?;
            let props: Props = device.call("GetAll", &(DEVICE_IFACE,)).await?;
            Ok::<_, zbus::Error>((signals, props))
        };
        // A peripheral can leave, or hang, between the list and the read: each device has its
        // own bound, and the battery may come after it.
        let (signals, props) = match timeout(TIMEOUT, read).await {
            Ok(Ok(read)) => read,
            Ok(Err(err)) => {
                tracing::warn!(device = %path.as_str(), error = %err, "a device of UPower could not be read; it is skipped");
                skipped = true;
                continue;
            }
            Err(_) => {
                tracing::warn!(device = %path.as_str(), "a device of UPower did not answer within 5 s; it is skipped");
                skipped = true;
                continue;
            }
        };
        if props::get_u32(&props, "Type") == Some(TYPE_BATTERY)
            && props::get_bool(&props, "PowerSupply") == Some(true)
        {
            let path = path.as_str().to_owned();
            let interfaces = BTreeMap::from([(DEVICE_IFACE.to_owned(), props)]);
            return Some(Some(PowerBattery {
                objects: BTreeMap::from([(path.clone(), interfaces)]),
                path,
                signals,
            }));
        }
    }
    (!skipped).then_some(None)
}

/// What outlives a connection. The backlights are read from sysfs, which needs no bus, and no
/// count ever goes back: a reader compares it with the last one it saw.
struct Kept {
    dirs: Dirs,
    /// The backlight's notifications, or none without a backlight.
    notices: Option<mpsc::Receiver<()>>,
    backlight: Option<Backlight>,
    keyboard: Option<Backlight>,
    backlight_changes: u32,
    keyboard_changes: u32,
    refused: u32,
    limit_answered: u64,
}

impl Kept {
    /// Both backlights are read at start, and then only when something signals that they
    /// changed, so the idle model wakes for no backlight (doc_osd.md OD13).
    fn new(handle: &Handle, dirs: Dirs, notices: Option<mpsc::Receiver<()>>) -> Kept {
        let backlight = read_backlight(&dirs.backlight);
        let notices = notices.or_else(|| {
            let (notify, notices) = mpsc::channel(1);
            let device = dirs.backlight.join(&backlight.as_ref()?.name);
            watch_backlight(handle, device.join("actual_brightness"), notify);
            Some(notices)
        });
        Kept {
            notices,
            backlight,
            keyboard: read_keyboard_backlight(&dirs.leds),
            backlight_changes: 0,
            keyboard_changes: 0,
            refused: 0,
            limit_answered: 0,
            dirs,
        }
    }

    /// Reads both backlights after a write, also a refused one: a reader that sees `refused`
    /// change puts its controls back to the level that stands.
    fn read(&mut self) {
        self.backlight = read_backlight(&self.dirs.backlight);
        self.keyboard = read_keyboard_backlight(&self.dirs.leds);
    }

    /// Counts a command that has no bus to go to.
    fn refuse(&mut self, command: &BatteryCommand) {
        self.refused = self.refused.wrapping_add(1);
        if matches!(command, BatteryCommand::SetChargeLimit(_)) {
            self.limit_answered = self.limit_answered.wrapping_add(1);
        }
        self.read();
    }

    /// The state without a bus.
    fn state(&self) -> BatteryState {
        BatteryState {
            backlight: self.backlight.clone(),
            keyboard: self.keyboard.clone(),
            backlight_changes: self.backlight_changes,
            keyboard_changes: self.keyboard_changes,
            refused: self.refused,
            limit_answered: self.limit_answered,
            ..BatteryState::default()
        }
    }
}

/// The backlight's next notification; never, once there are no more.
async fn notified(notices: &mut Option<mpsc::Receiver<()>>) {
    if let Some(receiver) = notices {
        if receiver.recv().await.is_some() {
            return;
        }
        *notices = None;
    }
    std::future::pending().await
}

fn publish(state: &watch::Sender<BatteryState>, next: BatteryState) {
    state.send_if_modified(|state| {
        let changed = *state != next;
        *state = next;
        changed
    });
}

/// The model on one connection: whether it goes on with a new one, once this one closed.
async fn run(
    handle: &Handle,
    connection: Connection,
    kept: &mut Kept,
    state: &watch::Sender<BatteryState>,
    client: &mut Client<BatteryCommand>,
) -> bool {
    let mut upower = mirror::spawn(
        handle,
        connection.clone(),
        UPOWER,
        Source::Fixed(vec![(DISPLAY_DEVICE, DEVICE_IFACE)]),
    );
    let mut daemon = mirror::spawn(
        handle,
        connection.clone(),
        PROFILES,
        Source::Fixed(vec![(PROFILES_PATH, PROFILES)]),
    );
    // What UPower signalled of it with no bus was missed.
    kept.keyboard = read_keyboard_backlight(&kept.dirs.leds);
    let mut keyboard_signals = match kept.keyboard {
        Some(_) => keyboard_signals(&connection).await,
        None => None,
    };
    let mut commanded = Commanded::default();
    // Commands wait here while one runs, so the channel is read at once; a new level of a
    // backlight replaces a waiting one of the same backlight, so a drag of the slider ends on
    // its last level and logind is not asked for every step.
    let mut waiting: VecDeque<BatteryCommand> = VecDeque::new();
    let mut running: Option<Running> = None;
    // The charge limit runs in a slot of its own, since polkit's prompt may hold it for minutes:
    // the brightness and the power mode keep flowing meanwhile. A newer limit replaces a
    // waiting one.
    let mut limit: Option<BatteryCommand> = None;
    let mut authorising: Option<Running> = None;
    // The battery that powers the machine, searched for again at each start of UPower.
    let mut power: Option<PowerBattery> = None;
    let mut finding: Option<Finding> = None;
    let mut searched = 0;
    loop {
        let (owned, generation) = {
            let snapshot = upower.borrow();
            (snapshot.owner.is_some(), snapshot.generation)
        };
        if generation != searched {
            searched = generation;
            power = None;
            finding = owned.then(|| {
                let connection = connection.clone();
                let search = retry::retried(move || power_battery(connection.clone()));
                Box::pin(async {
                    let found = search.await;
                    if found.is_none() {
                        tracing::warn!("the battery's health and charge limit are not shown until UPower restarts");
                    }
                    found.flatten()
                }) as Finding
            });
        }
        let next = BatteryState {
            battery: current(&upower, DISPLAY_DEVICE, DEVICE_IFACE, battery),
            profiles: current(&daemon, PROFILES_PATH, PROFILES, profiles),
            health: power
                .as_ref()
                .and_then(PowerBattery::props)
                .and_then(health),
            charge_limit: power
                .as_ref()
                .and_then(PowerBattery::props)
                .and_then(charge_limit),
            ..kept.state()
        };
        publish(state, next);
        let mut alive = true;
        tokio::select! {
            changed = upower.changed() => alive = changed.is_ok(),
            changed = daemon.changed() => alive = changed.is_ok(),
            command = client.command() => match command {
                Some(command @ BatteryCommand::SetChargeLimit(_)) => {
                    if limit.replace(command).is_some() {
                        kept.limit_answered = kept.limit_answered.wrapping_add(1);
                    }
                }
                Some(command) => {
                    if matches!(
                        command,
                        BatteryCommand::SetBrightness { .. } | BatteryCommand::SetKeyboardBrightness { .. }
                    ) {
                        let kind = std::mem::discriminant(&command);
                        waiting.retain(|queued| std::mem::discriminant(queued) != kind);
                    }
                    waiting.push_back(command);
                }
                None => return false,
            },
            result = async {
                match running.as_mut() {
                    Some(call) => call.await,
                    None => std::future::pending().await,
                }
            }, if running.is_some() => {
                running = None;
                commanded.finish(Instant::now());
                count_refusal(result, &mut kept.refused);
                kept.read();
            }
            () = notified(&mut kept.notices) => {
                kept.backlight = read_backlight(&kept.dirs.backlight);
                let level = kept.backlight.as_ref().map(|backlight| backlight.level);
                if !level.is_some_and(|level| commanded.take(level, Instant::now())) {
                    kept.backlight_changes = kept.backlight_changes.wrapping_add(1);
                }
            }
            signal = async {
                match keyboard_signals.as_mut() {
                    Some(signals) => signals.next().await,
                    None => std::future::pending().await,
                }
            }, if keyboard_signals.is_some() => match signal {
                Some(message) => {
                    kept.keyboard = read_keyboard_backlight(&kept.dirs.leds);
                    match message.body().deserialize::<(i32, &str)>() {
                        Ok((_, "external")) => kept.keyboard_changes = kept.keyboard_changes.wrapping_add(1),
                        Ok(_) => {}
                        Err(err) => tracing::warn!(error = %err, "UPower's keyboard backlight signal had an unexpected type"),
                    }
                }
                None => keyboard_signals = None,
            },
            result = async {
                match authorising.as_mut() {
                    Some(call) => call.await,
                    None => std::future::pending().await,
                }
            }, if authorising.is_some() => {
                authorising = None;
                kept.limit_answered = kept.limit_answered.wrapping_add(1);
                count_refusal(result, &mut kept.refused);
            }
            found = async {
                match finding.as_mut() {
                    Some(search) => search.await,
                    None => std::future::pending().await,
                }
            }, if finding.is_some() => {
                finding = None;
                power = found;
            }
            signal = async {
                match power.as_mut() {
                    Some(battery) => battery.signals.next().await,
                    None => std::future::pending().await,
                }
            }, if power.is_some() => match (signal, power.as_mut()) {
                (Some(message), Some(battery)) => {
                    if let Some(change) = props::change(&message) {
                        props::apply(&mut battery.objects, change);
                    }
                }
                _ => power = None,
            },
        }
        if !alive {
            for command in waiting.iter().chain(&limit) {
                kept.refuse(command);
            }
            if running.is_some() {
                kept.refused = kept.refused.wrapping_add(1);
                // logind may have written the level before its answer was lost.
                kept.read();
            }
            if authorising.is_some() {
                kept.refused = kept.refused.wrapping_add(1);
                kept.limit_answered = kept.limit_answered.wrapping_add(1);
            }
            return true;
        }
        if running.is_none() {
            running = waiting.pop_front().map(|command| {
                if let BatteryCommand::SetBrightness { raw, .. } = &command {
                    commanded.start(*raw, Instant::now());
                }
                let battery = power.as_ref().map(|battery| battery.path.clone());
                Box::pin(execute(connection.clone(), command, battery)) as Running
            });
        }
        if authorising.is_none() {
            authorising = limit.take().map(|command| {
                let battery = power.as_ref().map(|battery| battery.path.clone());
                Box::pin(execute(connection.clone(), command, battery)) as Running
            });
        }
    }
}

/// Counts a command a system service refused or did not answer.
fn count_refusal(result: zbus::Result<()>, refused: &mut u32) {
    if let Err(err) = result {
        tracing::warn!(error = %err, "a system service refused or did not answer");
        *refused = refused.wrapping_add(1);
    }
}

fn current<T>(
    mirror: &watch::Receiver<Snapshot>,
    path: &str,
    interface: &str,
    decode: impl Fn(&Props) -> Option<T>,
) -> Option<T> {
    decode(props::lookup(&mirror.borrow().objects, path, interface)?)
}

/// A command being carried out.
type Running = Pin<Box<dyn Future<Output = zbus::Result<()>> + Send>>;

/// How long the charge limit may take: UPower's polkit action asks for a password, and the
/// prompt waits for the person, who takes longer than [`TIMEOUT`]. The brightness goes to logind
/// and the power mode to power-profiles-daemon, which allow an active session without a prompt:
/// they keep [`TIMEOUT`], so a service that hangs does not hold them.
const INTERACTIVE: Duration = Duration::from_secs(120);

/// A proxy within [`TIMEOUT`]: making one reads nothing the person is asked for.
async fn bounded(
    made: impl Future<Output = zbus::Result<Proxy<'static>>>,
) -> zbus::Result<Proxy<'static>> {
    timeout(TIMEOUT, made)
        .await
        .map_err(|_| zbus::Error::Failure("no answer within 5 s".into()))?
}

/// Every call allows interactive authorisation, so polkit can ask. `battery` is the path of the
/// battery that powers the machine, which takes the charge limit.
async fn execute(
    connection: Connection,
    command: BatteryCommand,
    battery: Option<String>,
) -> zbus::Result<()> {
    let interactive = MethodFlags::ALLOW_INTERACTIVE_AUTH;
    let bound = match command {
        BatteryCommand::SetChargeLimit(_) => INTERACTIVE,
        _ => TIMEOUT,
    };
    let call = async {
        let (class, device, level) = match &command {
            BatteryCommand::SetChargeLimit(enabled) => {
                let path = battery.ok_or_else(|| {
                    zbus::Error::Failure("no battery takes a charge limit".into())
                })?;
                let proxy = bounded(Proxy::new(&connection, UPOWER, path, DEVICE_IFACE)).await?;
                return proxy
                    .call_with_flags::<_, _, ()>("EnableChargeThreshold", interactive, &(*enabled,))
                    .await;
            }
            BatteryCommand::SetProfile(profile) => {
                let proxy =
                    bounded(Proxy::new(&connection, PROFILES, PROFILES_PATH, PROPERTIES)).await?;
                return proxy
                    .call_with_flags::<_, _, ()>(
                        "Set",
                        interactive,
                        &(PROFILES, "ActiveProfile", Variant::from(profile.as_str())),
                    )
                    .await;
            }
            BatteryCommand::SetBrightness { device, raw } => ("backlight", device, *raw),
            BatteryCommand::SetKeyboardBrightness { device, level } => ("leds", device, *level),
        };
        let proxy = bounded(Proxy::new(&connection, LOGIN1, SESSION_PATH, SESSION)).await?;
        proxy
            .call_with_flags::<_, _, ()>(
                "SetBrightness",
                interactive,
                &(class, device.as_str(), level),
            )
            .await
    };
    timeout(bound, call)
        .await
        .map_err(|_| zbus::Error::Failure(format!("no answer within {} s", bound.as_secs())))?
        .map(|_| ())
}
#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use tokio::runtime::Handle;
    use zbus::{OwnedObjectPath, OwnedVariant, Variant};

    use super::*;
    use crate::testbus::{self, TestBus};

    fn device(entries: &[(&str, Variant<'_>)]) -> Props {
        entries
            .iter()
            .map(|(name, value)| {
                (
                    (*name).to_owned(),
                    value.try_to_owned().expect("owned value"),
                )
            })
            .collect()
    }

    fn profile_list(names: &[&str]) -> Variant<'static> {
        Variant::new(
            names
                .iter()
                .map(|name| HashMap::from([("Profile", Variant::from(name.to_string()))]))
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn a_present_battery_is_read_and_anything_else_hides_the_module() {
        let on_battery = device(&[
            ("Type", Variant::from(2u32)),
            ("IsPresent", Variant::from(true)),
            ("Percentage", Variant::from(72.0f64)),
            ("State", Variant::from(2u32)),
            ("TimeToEmpty", Variant::from(12300i64)),
            ("TimeToFull", Variant::from(0i64)),
        ]);
        assert_eq!(
            battery(&on_battery),
            Some(Battery {
                percent: 72.0,
                charge: Charge::Discharging,
                seconds: Some(12300)
            })
        );
        assert_eq!(
            icon(&battery(&on_battery).unwrap()),
            "battery-good-symbolic"
        );
        assert_eq!(hours_minutes(12300), (3, 25));
        let absent = device(&[
            ("Type", Variant::from(2u32)),
            ("IsPresent", Variant::from(false)),
            ("Percentage", Variant::from(0.0f64)),
        ]);
        assert_eq!(battery(&absent), None);
        let ups = device(&[
            ("Type", Variant::from(3u32)),
            ("IsPresent", Variant::from(true)),
            ("Percentage", Variant::from(50.0f64)),
        ]);
        assert_eq!(battery(&ups), None);
        let charging = device(&[
            ("Type", Variant::from(2u32)),
            ("IsPresent", Variant::from(true)),
            ("Percentage", Variant::from(130.0f64)),
            ("State", Variant::from(1u32)),
            ("TimeToFull", Variant::from(-5i64)),
        ]);
        let charging = battery(&charging).unwrap();
        assert_eq!((charging.percent, charging.seconds), (100.0, None));
        assert_eq!(icon(&charging), "battery-full-charging-symbolic");
    }

    #[test]
    fn a_property_of_the_wrong_type_hides_the_battery_instead_of_panicking() {
        let wrong = device(&[
            ("Type", Variant::from(2u32)),
            ("IsPresent", Variant::from("yes")),
            ("Percentage", Variant::from(50u32)),
        ]);
        assert_eq!(battery(&wrong), None);
        assert_eq!(
            profiles(&device(&[("Profiles", Variant::from(3u32))])),
            None
        );
        let wrong = device(&[
            ("Capacity", Variant::from(90u32)),
            ("ChargeCycles", Variant::from(4u32)),
            ("ChargeThresholdSupported", Variant::from(true)),
            ("ChargeThresholdEnabled", Variant::from(1u32)),
            ("ChargeStartThreshold", Variant::from(75u32)),
            ("ChargeEndThreshold", Variant::from(80u32)),
        ]);
        assert_eq!(health(&wrong), None);
        assert_eq!(charge_limit(&wrong), None);
    }

    #[test]
    fn profiles_keep_the_known_ones_in_order() {
        let props = device(&[
            ("ActiveProfile", Variant::from("balanced")),
            (
                "Profiles",
                profile_list(&["performance", "balanced", "turbo"]),
            ),
        ]);
        assert_eq!(
            profiles(&props),
            Some(Profiles {
                offered: vec!["balanced", "performance"],
                active: "balanced".into()
            })
        );
        let unknown = device(&[
            ("ActiveProfile", Variant::from("turbo")),
            ("Profiles", profile_list(&["turbo"])),
        ]);
        assert_eq!(profiles(&unknown), None);
        assert_eq!(
            profiles(&device(&[("ActiveProfile", Variant::from("balanced"))])),
            None
        );
    }

    #[test]
    fn the_backlight_prefers_firmware_and_never_goes_to_zero() {
        let root =
            std::env::temp_dir().join(format!("athanor-services-backlight-{}", std::process::id()));
        let make = |name: &str, kind: &str, max: &str, level: &str| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("type"), kind).unwrap();
            fs::write(dir.join("max_brightness"), max).unwrap();
            fs::write(dir.join("brightness"), level).unwrap();
        };
        make("intel_backlight", "raw\n", "1000\n", "600\n");
        make("acpi_video0", "firmware\n", "0\n", "0\n");
        make(".hidden", "firmware\n", "10\n", "5\n");
        make("nv_backlight", "platform\n", "100\n", "250\n");
        let backlight = read_backlight(&root).unwrap();
        assert_eq!(
            backlight,
            Backlight {
                name: "nv_backlight".into(),
                max: 100,
                level: 100
            }
        );
        assert_eq!(backlight.raw(0.0), 1);
        assert_eq!(backlight.raw(50.0), 50);
        assert_eq!(backlight.raw(f64::NAN), 100);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(read_backlight(&root), None);
    }

    /// UPower's display device, with the properties the model reads.
    struct FakeDevice;

    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl FakeDevice {
        #[zbus(property, name = "Type")]
        fn kind(&self) -> u32 {
            2
        }
        #[zbus(property)]
        fn is_present(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn percentage(&self) -> f64 {
            55.0
        }
        #[zbus(property)]
        fn state(&self) -> u32 {
            2
        }
    }

    /// The power profiles daemon, with a writable `ActiveProfile` that refuses `turbo`.
    struct FakeProfiles {
        active: String,
    }

    #[zbus::interface(name = "org.freedesktop.UPower.PowerProfiles")]
    impl FakeProfiles {
        #[zbus(property)]
        fn active_profile(&self) -> String {
            self.active.clone()
        }
        #[zbus(property)]
        fn set_active_profile(&mut self, profile: String) -> zbus::fdo::Result<()> {
            if profile == "turbo" {
                return Err(zbus::fdo::Error::InvalidArgs("no such profile".into()));
            }
            self.active = profile;
            Ok(())
        }
        #[zbus(property)]
        fn profiles(&self) -> Vec<HashMap<String, OwnedVariant>> {
            ["power-saver", "balanced", "performance"]
                .into_iter()
                .map(|name| {
                    HashMap::from([(
                        "Profile".to_owned(),
                        Variant::from(name).try_to_owned().expect("owned value"),
                    )])
                })
                .collect()
        }
    }

    async fn serve(bus: &TestBus) -> Connection {
        bus.builder()
            .serve_at(DISPLAY_DEVICE, FakeDevice)
            .serve_at(
                PROFILES_PATH,
                FakeProfiles {
                    active: "balanced".into(),
                },
            )
            .name(UPOWER)
            .name(PROFILES)
            .build()
            .await
            .expect("server")
    }

    async fn wait_for(
        rx: &mut watch::Receiver<BatteryState>,
        predicate: impl Fn(&BatteryState) -> bool,
    ) -> BatteryState {
        tokio::time::timeout(testbus::WAIT, rx.wait_for(|state| predicate(state)))
            .await
            .expect("the model reached the expected state in time")
            .expect("the model is running")
            .clone()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_display_device_on_the_bus_publishes_its_charge() {
        let bus = TestBus::start();
        let _server = serve(&bus).await;
        let (mut rx, _commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        let state = wait_for(&mut rx, |state| {
            state.battery.is_some() && state.profiles.is_some()
        })
        .await;
        let battery = state.battery.unwrap();
        assert_eq!(
            (battery.percent, battery.charge),
            (55.0, Charge::Discharging)
        );
        assert_eq!(state.profiles.unwrap().active, "balanced");
        assert_eq!(state.backlight, None);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_level_alone_is_published_and_nothing_before_upower_answers() {
        let bus = TestBus::start();
        let client = bus.client().await;
        let mut rx = level(&Handle::current(), client);
        assert_eq!(*rx.borrow(), None, "nothing before UPower answers");
        let _server = serve(&bus).await;
        let level = *tokio::time::timeout(testbus::WAIT, rx.wait_for(Option::is_some))
            .await
            .expect("the level in time")
            .expect("the watcher is running");
        assert_eq!(level, Some(55));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_profile_is_set_and_a_refused_one_is_counted() {
        let bus = TestBus::start();
        let _server = serve(&bus).await;
        let (mut rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        wait_for(&mut rx, |state| state.profiles.is_some()).await;
        commands
            .send(BatteryCommand::SetProfile("performance".into()))
            .unwrap();
        let state = wait_for(&mut rx, |state| {
            state
                .profiles
                .as_ref()
                .is_some_and(|profiles| profiles.active == "performance")
        })
        .await;
        assert_eq!(state.refused, 0);
        commands
            .send(BatteryCommand::SetProfile("turbo".into()))
            .unwrap();
        let state = wait_for(&mut rx, |state| state.refused == 1).await;
        assert_eq!(state.profiles.unwrap().active, "performance");
        assert_eq!(state.limit_answered, 0, "a profile is not a limit");
    }

    /// UPower's root, listing its devices in the order given.
    struct FakeUPower(&'static [&'static str]);

    const MOUSE: &str = "/org/freedesktop/UPower/devices/mouse_hidpp_battery_0";
    const BAT0: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
    /// A device UPower lists that left before it was read: no object answers at its path.
    const GONE: &str = "/org/freedesktop/UPower/devices/mouse_hidpp_battery_1";
    /// A device UPower lists that never answers a read.
    const HUNG: &str = "/org/freedesktop/UPower/devices/keyboard_hidpp_battery_2";

    /// A device whose properties never come.
    struct FakeHung;

    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl FakeHung {
        #[zbus(property, name = "Type")]
        async fn kind(&self) -> u32 {
            std::future::pending().await
        }
    }

    #[zbus::interface(name = "org.freedesktop.UPower")]
    impl FakeUPower {
        fn enumerate_devices(&self) -> Vec<OwnedObjectPath> {
            self.0
                .iter()
                .copied()
                .map(|path| OwnedObjectPath::try_from(path).expect("path"))
                .collect()
        }
    }

    /// A device of UPower with health and a charge limit. It refuses to turn the limit off, as
    /// polkit refuses a session that is not active.
    struct FakeBattery {
        kind: u32,
        power_supply: bool,
        limited: bool,
        /// How long it takes to answer `EnableChargeThreshold`, as polkit's prompt does.
        answers_after: Duration,
    }

    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl FakeBattery {
        #[zbus(property, name = "Type")]
        fn kind(&self) -> u32 {
            self.kind
        }
        #[zbus(property)]
        fn power_supply(&self) -> bool {
            self.power_supply
        }
        #[zbus(property)]
        fn capacity(&self) -> f64 {
            87.5
        }
        #[zbus(property)]
        fn charge_cycles(&self) -> i32 {
            120
        }
        #[zbus(property)]
        fn charge_threshold_supported(&self) -> bool {
            true
        }
        #[zbus(property)]
        fn charge_threshold_enabled(&self) -> bool {
            self.limited
        }
        #[zbus(property)]
        fn charge_start_threshold(&self) -> u32 {
            75
        }
        #[zbus(property)]
        fn charge_end_threshold(&self) -> u32 {
            80
        }
        async fn enable_charge_threshold(
            &mut self,
            enabled: bool,
            #[zbus(signal_emitter)] emitter: zbus::object_server::SignalEmitter<'_>,
        ) -> zbus::fdo::Result<()> {
            tokio::time::sleep(self.answers_after).await;
            if !enabled {
                return Err(zbus::fdo::Error::AccessDenied("not authorised".into()));
            }
            self.limited = enabled;
            self.charge_threshold_enabled_changed(&emitter).await?;
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_battery_that_powers_the_machine_gives_its_health_and_takes_the_charge_limit() {
        let bus = TestBus::start();
        let mouse = FakeBattery {
            kind: 5,
            power_supply: false,
            limited: false,
            answers_after: Duration::ZERO,
        };
        let battery = FakeBattery {
            kind: 2,
            power_supply: true,
            limited: false,
            answers_after: Duration::ZERO,
        };
        let _server = bus
            .builder()
            .serve_at(DISPLAY_DEVICE, FakeDevice)
            .serve_at(UPOWER_PATH, FakeUPower(&[MOUSE, BAT0]))
            .serve_at(MOUSE, mouse)
            .serve_at(BAT0, battery)
            .name(UPOWER)
            .build()
            .await
            .expect("server");
        let (mut rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        let state = wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        assert_eq!(
            state.health,
            Some(Health {
                capacity: Some(87.5),
                cycles: Some(120)
            }),
            "the battery's, not the mouse's"
        );
        assert_eq!(
            state.charge_limit,
            Some(ChargeLimit {
                enabled: false,
                start: 75,
                end: 80
            })
        );
        commands.send(BatteryCommand::SetChargeLimit(true)).unwrap();
        let state = wait_for(&mut rx, |state| {
            state.charge_limit.is_some_and(|limit| limit.enabled)
        })
        .await;
        assert_eq!(state.refused, 0);
        commands
            .send(BatteryCommand::SetChargeLimit(false))
            .unwrap();
        let state = wait_for(&mut rx, |state| state.refused == 1).await;
        assert!(state.charge_limit.is_some_and(|limit| limit.enabled));
        assert_eq!(
            state.limit_answered, 2,
            "the limit on, then the refused one off"
        );
    }

    /// UPower listing `listed`, whose battery answers the charge limit after `answers_after`.
    async fn slow_battery(
        bus: &TestBus,
        listed: &'static [&'static str],
        answers_after: Duration,
    ) -> Connection {
        let battery = FakeBattery {
            kind: 2,
            power_supply: true,
            limited: false,
            answers_after,
        };
        bus.builder()
            .serve_at(DISPLAY_DEVICE, FakeDevice)
            .serve_at(UPOWER_PATH, FakeUPower(listed))
            .serve_at(HUNG, FakeHung)
            .serve_at(BAT0, battery)
            .name(UPOWER)
            .build()
            .await
            .expect("server")
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_device_that_cannot_be_read_does_not_hide_the_battery_after_it() {
        let bus = TestBus::start();
        let _server = slow_battery(&bus, &[GONE, BAT0], Duration::ZERO).await;
        let (mut rx, _commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        let state = wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        assert_eq!(state.health.and_then(|health| health.cycles), Some(120));
    }

    /// UPower owns its name before the battery's object is there.
    #[tokio::test(flavor = "current_thread")]
    async fn a_battery_that_could_not_be_read_at_first_is_searched_for_again() {
        let bus = TestBus::start();
        let server = slow_battery(&bus, &[GONE], Duration::ZERO).await;
        let (mut rx, _commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        // Past the first search, which starts as UPower's owner is known, and before the second.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(rx.borrow().charge_limit.is_none());
        let battery = FakeBattery {
            kind: 2,
            power_supply: true,
            limited: false,
            answers_after: Duration::ZERO,
        };
        server
            .object_server()
            .at(GONE, battery)
            .await
            .expect("the late battery");
        wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_charge_limit_waits_for_the_person_past_five_seconds() {
        let bus = TestBus::start();
        let _server = slow_battery(&bus, &[BAT0], Duration::from_secs(6)).await;
        let (mut rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        commands.send(BatteryCommand::SetChargeLimit(true)).unwrap();
        let state = tokio::time::timeout(
            Duration::from_secs(20),
            rx.wait_for(|state| state.charge_limit.is_some_and(|limit| limit.enabled)),
        )
        .await
        .expect("the limit was set once the slow answer came")
        .expect("the model is running")
        .clone();
        assert_eq!(state.refused, 0, "a slow answer is not a refusal");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_device_that_never_answers_does_not_hide_the_battery_after_it() {
        let bus = TestBus::start();
        let _server = slow_battery(&bus, &[HUNG, BAT0], Duration::ZERO).await;
        let (mut rx, _commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        let state = wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        assert_eq!(state.health.and_then(|health| health.cycles), Some(120));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_brightness_flows_while_a_charge_limit_waits_for_the_person() {
        let bus = TestBus::start();
        let _upower = slow_battery(&bus, &[BAT0], Duration::from_secs(6)).await;
        let levels = Arc::new(Mutex::new(Vec::new()));
        let _logind = bus
            .builder()
            .serve_at(
                SESSION_PATH,
                FakeSession {
                    levels: levels.clone(),
                    sysfs: None,
                },
            )
            .name(LOGIN1)
            .build()
            .await
            .expect("logind");
        let (mut rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        commands.send(BatteryCommand::SetChargeLimit(true)).unwrap();
        commands
            .send(BatteryCommand::SetBrightness {
                device: "intel_backlight".into(),
                raw: 30,
            })
            .unwrap();
        // The limit answers after 6 s; logind takes the level well before.
        tokio::time::timeout(Duration::from_secs(3), async {
            while levels.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the brightness went to logind while the limit waited");
        assert_eq!(*levels.lock().unwrap(), [30]);
        let state = wait_for(&mut rx, |state| {
            state.charge_limit.is_some_and(|limit| limit.enabled)
        })
        .await;
        assert_eq!(state.refused, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_limit_sent_is_answered_once_a_replaced_one_included() {
        let bus = TestBus::start();
        let _server = slow_battery(&bus, &[BAT0], Duration::from_millis(500)).await;
        let (mut rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        // On runs; off waits and is replaced by on, so it never runs.
        for enabled in [true, false, true] {
            commands
                .send(BatteryCommand::SetChargeLimit(enabled))
                .unwrap();
        }
        // The count and the limit come from separate events: wait for both.
        let state = wait_for(&mut rx, |state| {
            state.limit_answered == 3 && state.charge_limit.is_some_and(|limit| limit.enabled)
        })
        .await;
        assert_eq!(state.refused, 0);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn without_a_battery_that_powers_the_machine_a_charge_limit_is_refused() {
        let bus = TestBus::start();
        let _server = serve(&bus).await;
        let (mut rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        let state = wait_for(&mut rx, |state| state.battery.is_some()).await;
        assert_eq!(state.refused, 0, "a failed search refuses nothing");
        commands.send(BatteryCommand::SetChargeLimit(true)).unwrap();
        let state = wait_for(&mut rx, |state| state.refused == 1).await;
        assert_eq!((state.health, state.charge_limit), (None, None));
        assert_eq!(state.limit_answered, 1);
    }

    /// logind's session, which answers the first `SetBrightness` late and records every level.
    /// With `sysfs`, it also writes the level to `<sysfs>/<class>/<name>/brightness`, as logind
    /// writes the device.
    struct FakeSession {
        levels: Arc<Mutex<Vec<u32>>>,
        sysfs: Option<PathBuf>,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        async fn set_brightness(&self, class: String, name: String, level: u32) {
            if let Some(sysfs) = &self.sysfs {
                fs::write(
                    sysfs.join(class).join(name).join("brightness"),
                    level.to_string(),
                )
                .unwrap();
            }
            let first = {
                let mut levels = self.levels.lock().unwrap();
                levels.push(level);
                levels.len() == 1
            };
            if first {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_drag_of_the_slider_ends_on_its_last_position() {
        let bus = TestBus::start();
        let levels = Arc::new(Mutex::new(Vec::new()));
        let _logind = bus
            .builder()
            .serve_at(
                SESSION_PATH,
                FakeSession {
                    levels: levels.clone(),
                    sysfs: None,
                },
            )
            .name(LOGIN1)
            .build()
            .await
            .expect("logind");
        let (_rx, commands) = spawn(
            &Handle::current(),
            Buses::with(bus.client().await),
            PathBuf::from("/nonexistent"),
            PathBuf::from("/nonexistent"),
        );
        for raw in 1..=40 {
            commands
                .send(BatteryCommand::SetBrightness {
                    device: "intel_backlight".into(),
                    raw,
                })
                .unwrap();
        }
        let last = || levels.lock().unwrap().last().copied();
        tokio::time::timeout(testbus::WAIT, async {
            while last() != Some(40) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the last position reached logind");
        let calls = levels.lock().unwrap().len();
        assert!(calls < 40, "{calls} calls for 40 positions");
    }

    #[test]
    fn the_keyboard_backlight_is_the_first_kbd_backlight_led() {
        let root =
            std::env::temp_dir().join(format!("athanor-services-leds-{}", std::process::id()));
        let make = |name: &str, max: &str, level: &str| {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("max_brightness"), max).unwrap();
            fs::write(dir.join("brightness"), level).unwrap();
        };
        make("input3::capslock", "1\n", "0\n");
        make("tpacpi::kbd_backlight", "2\n", "1\n");
        make("dell::kbd_backlight", "0\n", "0\n");
        make("platform::kbd_backlight", "3\n", "5\n");
        assert_eq!(
            read_keyboard_backlight(&root),
            Some(Backlight {
                name: "platform::kbd_backlight".into(),
                max: 3,
                level: 3
            })
        );
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(read_keyboard_backlight(&root), None);
    }

    #[test]
    fn a_notification_is_the_models_own_only_for_a_level_it_wrote() {
        let now = Instant::now();
        let mut commanded = Commanded::default();
        commanded.start(40, now);
        assert!(
            commanded.take(40, now),
            "the notification came before logind's reply"
        );
        assert!(!commanded.take(40, now), "a write is taken once");
        commanded.start(30, now);
        commanded.finish(now);
        assert!(!commanded.take(70, now), "another level is not the model's");
        assert!(commanded.take(30, now + Duration::from_millis(500)));
        commanded.start(10, now);
        commanded.finish(now);
        commanded.start(20, now);
        commanded.finish(now);
        assert!(commanded.take(20, now));
        assert!(
            !commanded.take(10, now),
            "the kernel folded the earlier write's notification into the later one"
        );
        commanded.start(20, now);
        commanded.finish(now);
        assert!(
            !commanded.take(20, now + COMMANDED_FOR),
            "a write stands for no notification after COMMANDED_FOR"
        );
    }

    #[test]
    fn writes_with_no_notification_are_forgotten_on_the_next_command() {
        let now = Instant::now();
        let mut commanded = Commanded::default();
        for i in 0..100 {
            let at = now + COMMANDED_FOR * i;
            commanded.start(i, at);
            commanded.finish(at);
        }
        assert_eq!(commanded.levels.len(), 1, "only the last write stands");
    }

    /// A sysfs of one backlight at 50 of 100 and one keyboard backlight at 0 of 2.
    fn sysfs(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "athanor-services-sysfs-{tag}-{}",
            std::process::id()
        ));
        let backlight = root.join("backlight/intel_backlight");
        fs::create_dir_all(&backlight).unwrap();
        fs::write(backlight.join("type"), "raw\n").unwrap();
        fs::write(backlight.join("max_brightness"), "100\n").unwrap();
        fs::write(backlight.join("brightness"), "50\n").unwrap();
        let keyboard = root.join("leds/tpacpi::kbd_backlight");
        fs::create_dir_all(&keyboard).unwrap();
        fs::write(keyboard.join("max_brightness"), "2\n").unwrap();
        fs::write(keyboard.join("brightness"), "0\n").unwrap();
        root
    }

    async fn logind(bus: &TestBus, sysfs: &Path) -> Connection {
        bus.builder()
            .serve_at(
                SESSION_PATH,
                FakeSession {
                    levels: Arc::default(),
                    sysfs: Some(sysfs.to_owned()),
                },
            )
            .name(LOGIN1)
            .build()
            .await
            .expect("logind")
    }

    /// Hands the model one notification of the backlight and returns once the model has taken
    /// it: the slot frees as the model receives it, and on this one thread the test runs again
    /// only after the model has read the level and waits once more.
    async fn notify(notify: &mpsc::Sender<()>) {
        notify.send(()).await.unwrap();
        drop(notify.reserve().await.unwrap());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_backlight_change_the_model_did_not_write_is_counted() {
        let bus = TestBus::start();
        let root = sysfs("backlight");
        let _logind = logind(&bus, &root).await;
        let (notices_tx, notices) = mpsc::channel(1);
        let (mut rx, commands) = start(
            &Handle::current(),
            Buses::with(bus.client().await),
            root.join("backlight"),
            root.join("leds"),
            Some(notices),
        );
        let level = |state: &BatteryState| state.backlight.as_ref().map(|b| b.level);
        wait_for(&mut rx, |state| level(state) == Some(50)).await;
        commands
            .send(BatteryCommand::SetBrightness {
                device: "intel_backlight".into(),
                raw: 40,
            })
            .unwrap();
        wait_for(&mut rx, |state| level(state) == Some(40)).await;
        // The kernel's notification of the model's own write.
        notify(&notices_tx).await;
        // The firmware's change.
        fs::write(root.join("backlight/intel_backlight/brightness"), "70").unwrap();
        notify(&notices_tx).await;
        let state = wait_for(&mut rx, |state| level(state) == Some(70)).await;
        assert_eq!(
            state.backlight_changes, 1,
            "the model's own write is not counted"
        );
        // A hotkey at the end of the range leaves the level where it is, and counts.
        notify(&notices_tx).await;
        wait_for(&mut rx, |state| state.backlight_changes == 2).await;
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_keyboard_backlight_counts_the_embedded_controllers_changes() {
        let bus = TestBus::start();
        let root = sysfs("keyboard");
        let _logind = logind(&bus, &root).await;
        let upower = serve(&bus).await;
        let (_notices_tx, notices) = mpsc::channel(1);
        let (mut rx, commands) = start(
            &Handle::current(),
            Buses::with(bus.client().await),
            root.join("backlight"),
            root.join("leds"),
            Some(notices),
        );
        let level = |state: &BatteryState| state.keyboard.as_ref().map(|k| k.level);
        wait_for(&mut rx, |state| level(state) == Some(0)).await;
        commands
            .send(BatteryCommand::SetKeyboardBrightness {
                device: "tpacpi::kbd_backlight".into(),
                level: 2,
            })
            .unwrap();
        let state = wait_for(&mut rx, |state| level(state) == Some(2)).await;
        assert_eq!(state.keyboard_changes, 0);
        let changed = |level: i32, source: &'static str| {
            fs::write(
                root.join("leds/tpacpi::kbd_backlight/brightness"),
                level.to_string(),
            )
            .unwrap();
            let upower = &upower;
            async move {
                upower
                    .emit_signal(
                        None::<zbus::names::BusName<'_>>,
                        KBD_BACKLIGHT_PATH,
                        KBD_BACKLIGHT,
                        "BrightnessChangedWithSource",
                        &(level, source),
                    )
                    .await
            }
        };
        changed(1, "external").await.unwrap();
        let state = wait_for(&mut rx, |state| level(state) == Some(1)).await;
        assert_eq!(state.keyboard_changes, 1);
        // A change through UPower's own method, another program's, is read and not counted.
        changed(0, "internal").await.unwrap();
        let state = wait_for(&mut rx, |state| level(state) == Some(0)).await;
        assert_eq!(state.keyboard_changes, 1);
        fs::remove_dir_all(&root).unwrap();
    }

    /// The model on buses it can open again, with the backlights of `root` and their
    /// notifications.
    fn reopening(
        bus: &TestBus,
        root: &Path,
    ) -> (
        Buses,
        watch::Receiver<BatteryState>,
        mpsc::UnboundedSender<BatteryCommand>,
        mpsc::Sender<()>,
    ) {
        let (notices_tx, notices) = mpsc::channel(1);
        let buses = Buses::at(Handle::current(), &bus.address);
        let (rx, commands) = start(
            &Handle::current(),
            buses.clone(),
            root.join("backlight"),
            root.join("leds"),
            Some(notices),
        );
        (buses, rx, commands, notices_tx)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn battery_shows_its_state_again_after_its_connection_closes() {
        let bus = TestBus::start();
        let _server = serve(&bus).await;
        let (buses, mut rx, commands, _notices) = reopening(&bus, Path::new("/nonexistent"));
        let shown = |state: &BatteryState| state.battery.is_some() && state.profiles.is_some();
        wait_for(&mut rx, shown).await;
        commands
            .send(BatteryCommand::SetProfile("turbo".into()))
            .unwrap();
        wait_for(&mut rx, |state| state.refused == 1).await;
        testbus::cut(&buses, Bus::System).await;
        wait_for(&mut rx, |state| {
            state.battery.is_none() && state.profiles.is_none()
        })
        .await;
        let state = wait_for(&mut rx, shown).await;
        assert_eq!(state.refused, 1, "the count never goes back");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_command_sent_without_a_bus_is_counted_and_never_sent_later() {
        let bus = TestBus::start();
        let _server = serve(&bus).await;
        let levels = Arc::new(Mutex::new(Vec::new()));
        let session = FakeSession {
            levels: levels.clone(),
            sysfs: None,
        };
        let _logind = bus
            .builder()
            .serve_at(SESSION_PATH, session)
            .name(LOGIN1)
            .build()
            .await
            .expect("logind");
        let (buses, mut rx, commands, _notices) = reopening(&bus, Path::new("/nonexistent"));
        wait_for(&mut rx, |state| state.battery.is_some()).await;
        testbus::cut(&buses, Bus::System).await;
        wait_for(&mut rx, |state| state.battery.is_none()).await;
        let brightness = |raw| BatteryCommand::SetBrightness {
            device: "intel_backlight".into(),
            raw,
        };
        commands.send(brightness(30)).unwrap();
        wait_for(&mut rx, |state| state.refused == 1).await;
        wait_for(&mut rx, |state| state.battery.is_some()).await;
        commands.send(brightness(40)).unwrap();
        tokio::time::timeout(testbus::WAIT, async {
            while levels.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a level sent with a bus reaches logind");
        assert_eq!(*levels.lock().unwrap(), [40]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_level_written_whose_answer_is_lost_is_read_again() {
        let bus = TestBus::start();
        let root = sysfs("lost");
        let _logind = logind(&bus, &root).await;
        let (buses, mut rx, commands, _notices) = reopening(&bus, &root);
        let level = |state: &BatteryState| state.keyboard.as_ref().map(|k| k.level);
        wait_for(&mut rx, |state| level(state) == Some(0)).await;
        commands
            .send(BatteryCommand::SetKeyboardBrightness {
                device: "tpacpi::kbd_backlight".into(),
                level: 2,
            })
            .unwrap();
        // The fake logind writes at once and answers its first call after 500 ms.
        let written = root.join("leds/tpacpi::kbd_backlight/brightness");
        tokio::time::timeout(testbus::WAIT, async {
            while fs::read_to_string(&written).unwrap().trim() != "2" {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("logind writes the level");
        testbus::cut(&buses, Bus::System).await;
        let state = wait_for(&mut rx, |state| state.refused == 1).await;
        assert_eq!(level(&state), Some(2));
        fs::remove_dir_all(root).unwrap();
    }

    /// One limit waits for polkit, one waits behind it, and one comes with no bus.
    #[tokio::test(flavor = "current_thread")]
    async fn every_charge_limit_is_answered_across_a_closed_connection() {
        let bus = TestBus::start();
        let _server = slow_battery(&bus, &[BAT0], Duration::from_millis(500)).await;
        let (buses, mut rx, commands, _notices) = reopening(&bus, Path::new("/nonexistent"));
        wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        let limit = |on| commands.send(BatteryCommand::SetChargeLimit(on)).unwrap();
        limit(true);
        limit(true);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(rx.borrow().limit_answered, 0, "both still wait");
        testbus::cut(&buses, Bus::System).await;
        wait_for(&mut rx, |state| {
            state.battery.is_none() && state.limit_answered == 2
        })
        .await;
        limit(true);
        let state = wait_for(&mut rx, |state| state.limit_answered == 3).await;
        assert_eq!(state.refused, 3);
        wait_for(&mut rx, |state| state.charge_limit.is_some()).await;
        limit(true);
        let state = wait_for(&mut rx, |state| state.limit_answered == 4).await;
        assert_eq!(state.refused, 3, "the last one is carried out");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_backlight_is_followed_without_a_bus() {
        let bus = TestBus::start();
        let root = sysfs("reopening");
        let upower = serve(&bus).await;
        let (buses, mut rx, _commands, notices) = reopening(&bus, &root);
        let level = |state: &BatteryState| state.backlight.as_ref().map(|b| b.level);
        wait_for(&mut rx, |state| {
            state.battery.is_some() && level(state) == Some(50)
        })
        .await;
        testbus::cut(&buses, Bus::System).await;
        let away = wait_for(&mut rx, |state| state.battery.is_none()).await;
        assert_eq!(level(&away), Some(50), "sysfs needs no bus");
        fs::write(root.join("backlight/intel_backlight/brightness"), "70").unwrap();
        notify(&notices).await;
        let state = wait_for(&mut rx, |state| level(state) == Some(70)).await;
        assert!(state.battery.is_none(), "still without a bus");
        assert_eq!(state.backlight_changes, 1);
        wait_for(&mut rx, |state| state.battery.is_some()).await;
        // Both backlights are followed on the new connection, and the counts go on.
        notify(&notices).await;
        wait_for(&mut rx, |state| state.backlight_changes == 2).await;
        upower
            .emit_signal(
                None::<zbus::names::BusName<'_>>,
                KBD_BACKLIGHT_PATH,
                KBD_BACKLIGHT,
                "BrightnessChangedWithSource",
                &(1i32, "external"),
            )
            .await
            .unwrap();
        wait_for(&mut rx, |state| state.keyboard_changes == 1).await;
        fs::remove_dir_all(&root).unwrap();
    }
}
