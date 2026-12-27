//! The rules and settings of notifications (doc_notification_center.md NC5): one file per
//! application, `apps/<id>.conf`, `other.conf` for the senders without a proven identity,
//! `system.conf` for the group "System", and the global `notifications.conf`, all beneath the
//! configuration directory. Each is UTF-8 text of one `key=value` per line, `#` comments and blank
//! lines skipped, at most [`MAX_BYTES`]. A file past that is ignored whole, an unknown key is
//! ignored, a value that does not parse takes its key's default, each with one journal line at
//! warning, and the other keys still apply. The daemon is the files' one writer ([`set_rule`],
//! [`set_setting`]): it replaces a file whole through a temporary file and a rename, keeps every
//! line whose key it does not know, and removes a rule file once nothing but defaults remains.
//! [`Watch`] tells which file changed on disk, so a hand edit applies without a restart.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use athanor_unit::app_id;
use jiff::civil::{Time, Weekday};
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, WatchDescriptor};
use tokio::io::unix::AsyncFd;

use crate::fd::{self, Owned};

use crate::store::{self, Urgency};

/// The largest file read or written, in bytes.
pub const MAX_BYTES: usize = 16 * 1024;
/// The global settings' file.
pub const GLOBAL: &str = "notifications.conf";
/// The rule file of the senders without a proven identity.
pub const OTHER: &str = "other.conf";
/// The rule file of the group "System" (NC4).
pub const SYSTEM: &str = "system.conf";
/// The directory of the applications' rule files.
pub const APPS: &str = "apps";
/// The longest timeout in seconds a file may give.
pub const MAX_TIMEOUT_S: u32 = 120;

/// An application id [`app_id::is_valid`] accepts: made only by [`AppId::parse`], so that no
/// rule file's path is built from an id that could leave `apps/`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AppId(String);

impl AppId {
    /// `id`, when [`app_id::is_valid`] accepts it.
    #[must_use]
    pub fn parse(id: &str) -> Option<AppId> {
        app_id::is_valid(id).then(|| AppId(id.to_owned()))
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whose rule file: an application, or one of the two groups.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Group {
    /// A proven application, by its id.
    App(AppId),
    /// "Other applications": every sender without a proven identity.
    Other,
    /// "System": Athanor's own session services (NC4).
    System,
}

impl Group {
    /// `:other`, `:system`, or an application id [`app_id::is_valid`] accepts; `None` for any
    /// other name. The ids `other` and `system` are applications, whose files lie under `apps/`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Group> {
        match name {
            ":other" => Some(Group::Other),
            ":system" => Some(Group::System),
            id => AppId::parse(id).map(Group::App),
        }
    }

    /// The name [`Group::parse`] reads back.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Group::App(id) => id.as_str(),
            Group::Other => ":other",
            Group::System => ":system",
        }
    }

    /// The group's file beneath `dir`.
    #[must_use]
    pub fn path(&self, dir: &Path) -> PathBuf {
        match self {
            Group::App(id) => dir.join(APPS).join(format!("{}.conf", id.as_str())),
            Group::Other => dir.join(OTHER),
            Group::System => dir.join(SYSTEM),
        }
    }
}

/// How a key's value is read, with its default.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// `true` or `false`.
    Bool(bool),
    /// Whole seconds, 1 to [`MAX_TIMEOUT_S`].
    Seconds(u32),
    /// Seconds as above, or `app`, the default: the application's own.
    SecondsOrApp,
    /// `HH:MM`, in local time.
    Clock(Time),
    /// A comma-separated, non-empty list of `mon` to `sun`; all seven by default.
    Days,
    /// One of [`RETENTIONS`]; seven days by default.
    Retention,
    /// Known, stored, and not applied yet (NC8: they apply with later steps of NC16); kept as
    /// written, with the default given here.
    Later(&'static str),
}

/// The keys of a rule file (NC5's table).
const RULE_KEYS: [(&str, Kind); 6] = [
    ("allowed", Kind::Bool(true)),
    ("popups", Kind::Bool(true)),
    ("bypass_dnd", Kind::Bool(false)),
    ("timeout", Kind::SecondsOrApp),
    ("lock_screen", Kind::Later("none")),
    ("sound", Kind::Later("true")),
];

/// The default start of the do-not-disturb window.
const FROM: Time = Time::constant(22, 0, 0, 0);
/// The default end of the do-not-disturb window.
const TO: Time = Time::constant(7, 0, 0, 0);
/// The popup's time by urgency, in seconds, when the application asks for none.
const TIMEOUT_S: u32 = store::DEFAULT_TIMEOUT_MS / 1000;

/// The keys of `notifications.conf` (NC5's global settings and NC6's schedule and triggers).
const GLOBAL_KEYS: [(&str, Kind); 12] = [
    ("timeout_low", Kind::Seconds(TIMEOUT_S)),
    ("timeout_normal", Kind::Seconds(TIMEOUT_S)),
    ("dnd_schedule", Kind::Bool(false)),
    ("dnd_from", Kind::Clock(FROM)),
    ("dnd_to", Kind::Clock(TO)),
    ("dnd_days", Kind::Days),
    ("dnd_fullscreen", Kind::Bool(true)),
    ("dnd_screen_sharing", Kind::Bool(true)),
    ("retention", Kind::Retention),
    ("sound", Kind::Later("true")),
    ("popup_corner", Kind::Later("bar")),
    ("private_popups", Kind::Later("false")),
];

/// The weekdays of the schedule, a bit each from Monday.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Days(u8);

impl Days {
    /// Every day of the week.
    pub const ALL: Days = Days(0b111_1111);

    /// Whether `day` is chosen.
    #[must_use]
    pub fn has(self, day: Weekday) -> bool {
        self.0 & bit(day) != 0
    }

    /// `mon,tue,…` in any order, at least one, each a name of [`DAY_NAMES`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Days> {
        let mut days = 0u8;
        for name in value.split(',') {
            let day = DAY_NAMES.iter().find(|(known, _)| *known == name.trim())?.1;
            days |= bit(day);
        }
        (days != 0).then_some(Days(days))
    }

    /// The days as [`Days::parse`] reads them, from Monday.
    fn text(self) -> String {
        let names: Vec<&str> = DAY_NAMES
            .iter()
            .filter(|(_, day)| self.has(*day))
            .map(|(name, _)| *name)
            .collect();
        names.join(",")
    }
}

/// The file's names of the weekdays.
const DAY_NAMES: [(&str, Weekday); 7] = [
    ("mon", Weekday::Monday),
    ("tue", Weekday::Tuesday),
    ("wed", Weekday::Wednesday),
    ("thu", Weekday::Thursday),
    ("fri", Weekday::Friday),
    ("sat", Weekday::Saturday),
    ("sun", Weekday::Sunday),
];

/// `day`'s bit in [`Days`].
fn bit(day: Weekday) -> u8 {
    match day {
        Weekday::Monday => 1,
        Weekday::Tuesday => 1 << 1,
        Weekday::Wednesday => 1 << 2,
        Weekday::Thursday => 1 << 3,
        Weekday::Friday => 1 << 4,
        Weekday::Saturday => 1 << 5,
        Weekday::Sunday => 1 << 6,
    }
}

/// The values of `retention`, each with the days it keeps; `cleared` keeps an entry until the
/// user clears it.
const RETENTIONS: [(&str, Option<i64>); 4] = [
    ("1", Some(1)),
    ("7", Some(7)),
    ("30", Some(30)),
    ("cleared", None),
];

/// How long the history keeps an entry (NC3): `None`, until it is cleared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retention(Option<i64>);

impl Default for Retention {
    fn default() -> Retention {
        Retention(Some(7))
    }
}

impl Retention {
    /// A value of [`RETENTIONS`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Retention> {
        let (_, days) = RETENTIONS.iter().find(|(name, _)| *name == value)?;
        Some(Retention(*days))
    }

    /// The value as [`Retention::parse`] reads it.
    fn text(self) -> String {
        self.0
            .map_or_else(|| "cleared".to_owned(), |days| days.to_string())
    }

    /// The age at which an entry leaves; `None` for never.
    #[must_use]
    pub fn milliseconds(self) -> Option<i64> {
        self.0.map(|days| days.saturating_mul(24 * 3600 * 1000))
    }
}

/// One parsed value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Bool(bool),
    Seconds(Option<u32>),
    Clock(Time),
    Days(Days),
    Retention(Retention),
    Later,
}

impl Kind {
    /// `value` read as this kind; `None` when it does not parse. A later key is not read.
    fn parse(self, value: &str) -> Option<Value> {
        match self {
            Kind::Bool(_) => match value {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            Kind::Seconds(_) => seconds(value).map(|s| Value::Seconds(Some(s))),
            Kind::SecondsOrApp if value == "app" => Some(Value::Seconds(None)),
            Kind::SecondsOrApp => seconds(value).map(|s| Value::Seconds(Some(s))),
            Kind::Clock(_) => clock(value).map(Value::Clock),
            Kind::Days => Days::parse(value).map(Value::Days),
            Kind::Retention => Retention::parse(value).map(Value::Retention),
            Kind::Later(_) => Some(Value::Later),
        }
    }

    /// The default value.
    fn default(self) -> Value {
        match self {
            Kind::Bool(on) => Value::Bool(on),
            Kind::Seconds(s) => Value::Seconds(Some(s)),
            Kind::SecondsOrApp => Value::Seconds(None),
            Kind::Clock(time) => Value::Clock(time),
            Kind::Days => Value::Days(Days::ALL),
            Kind::Retention => Value::Retention(Retention::default()),
            Kind::Later(_) => Value::Later,
        }
    }

    /// Whether `value` is the default as written.
    fn is_default(self, value: &str) -> bool {
        match self {
            Kind::Later(default) => value == default,
            kind => kind.parse(value) == Some(kind.default()),
        }
    }
}

/// 1 to [`MAX_TIMEOUT_S`] seconds, in decimal digits only.
fn seconds(value: &str) -> Option<u32> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value
        .parse()
        .ok()
        .filter(|s| (1..=MAX_TIMEOUT_S).contains(s))
}

/// `HH:MM`, two digits each, a time of day.
fn clock(value: &str) -> Option<Time> {
    let (hour, minute) = value.split_once(':')?;
    let two = |part: &str| {
        (part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse::<i8>().ok())
            .flatten()
    };
    Time::new(two(hour)?, two(minute)?, 0, 0).ok()
}

/// The `key=value` lines of one file, in order, each key once with its last value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lines(Vec<(String, String)>);

impl Lines {
    /// Parses `text`, both sides of each `=` trimmed; a line with no `=` is dropped with one
    /// journal line naming `file`.
    fn parse(text: &str, file: &Path) -> Lines {
        let mut lines = Lines::default();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match line.split_once('=') {
                Some((key, value)) => lines.set(key.trim(), value.trim()),
                None => tracing::warn!(file = %file.display(), "a line with no '=' is ignored"),
            }
        }
        lines
    }

    /// The value of `key`.
    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(known, _)| known == key)
            .map(|(_, value)| value.as_str())
    }

    /// Sets `key` where it stands, or at the end.
    fn set(&mut self, key: &str, value: &str) {
        match self.0.iter_mut().find(|(known, _)| known == key) {
            Some(line) => value.clone_into(&mut line.1),
            None => self.0.push((key.to_owned(), value.to_owned())),
        }
    }

    /// The file's text.
    fn render(&self) -> String {
        self.0
            .iter()
            .map(|(key, value)| format!("{key}={value}\n"))
            .collect()
    }

    /// The times of NC6's window, one missing or bad at its default.
    fn window(&self) -> (Time, Time) {
        let time = |key, default| self.get(key).and_then(clock).unwrap_or(default);
        (time("dnd_from", FROM), time("dnd_to", TO))
    }

    /// Every key's value under `keys`, a key missing or bad at its default; one journal line per
    /// unknown key and per bad value, naming `file`.
    fn values(&self, keys: &[(&'static str, Kind)], file: &Path) -> HashMap<&'static str, Value> {
        for (key, _) in &self.0 {
            if !keys.iter().any(|(known, _)| known == key) {
                tracing::warn!(file = %file.display(), key, "an unknown key is ignored");
            }
        }
        keys.iter()
            .map(|&(key, kind)| {
                let value = match self.get(key).map(|value| (value, kind.parse(value))) {
                    None => kind.default(),
                    Some((_, Some(parsed))) => parsed,
                    Some((value, None)) => {
                        tracing::warn!(file = %file.display(), key, value, "a value that does not parse takes the key's default");
                        kind.default()
                    }
                };
                (key, value)
            })
            .collect()
    }
}

/// A file's text, at most [`MAX_BYTES`]; `Ok(None)` when it does not exist.
///
/// # Errors
///
/// A file past [`MAX_BYTES`], one that is not UTF-8, or any error reading it.
fn read_text(path: &Path) -> io::Result<Option<String>> {
    let Some(file) = open_regular(path)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    // One byte past the bound tells a file at the bound from a larger one.
    file.take(
        u64::try_from(MAX_BYTES)
            .unwrap_or(u64::MAX)
            .saturating_add(1),
    )
    .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other(format!("past {MAX_BYTES} bytes")));
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "not UTF-8"))
}

/// `path` opened for reading, `None` when it does not exist. A link is not followed and a FIFO
/// does not block the open: anything but a regular file is refused.
///
/// # Errors
///
/// A link, a file that is not regular, or any error opening it.
pub(crate) fn open_regular(path: &Path) -> io::Result<Option<fs::File>> {
    use std::os::unix::fs::OpenOptionsExt;
    let flags = nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK;
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits())
        .open(path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(Some(file))
}

/// The lines of `path` as the daemon applies them: a file that is missing is empty, and one
/// [`read_text`] refuses is ignored whole with one journal line at warning.
fn read_lines(path: &Path) -> Lines {
    match read_text(path) {
        Ok(Some(text)) => Lines::parse(&text, path),
        Ok(None) => Lines::default(),
        Err(err) => {
            tracing::warn!(file = %path.display(), error = %err, "the file is ignored");
            Lines::default()
        }
    }
}

/// What a rule file says, every key at its default unless the file says otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// `allowed`: whether the notification is kept and shown at all.
    pub allowed: bool,
    /// `popups`: whether it shows as a popup, or in the list only.
    pub popups: bool,
    /// `bypass_dnd`: whether it pops up under do not disturb; a privilege, applied to proven
    /// senders only ([`decide`]).
    pub bypass_dnd: bool,
    /// `timeout` in seconds; `None` is `app`, the application's own.
    pub timeout_s: Option<u32>,
}

impl Default for Rule {
    fn default() -> Rule {
        Rule {
            allowed: true,
            popups: true,
            bypass_dnd: false,
            timeout_s: None,
        }
    }
}

impl Rule {
    /// The rule `lines` give, read from `file`.
    fn from_lines(lines: &Lines, file: &Path) -> Rule {
        let values = lines.values(&RULE_KEYS, file);
        let flag = |key| matches!(values.get(key), Some(Value::Bool(true)));
        Rule {
            allowed: flag("allowed"),
            popups: flag("popups"),
            bypass_dnd: flag("bypass_dnd"),
            timeout_s: match values.get("timeout") {
                Some(Value::Seconds(seconds)) => *seconds,
                _ => None,
            },
        }
    }

    /// Every key the daemon applies for `group`, with its effective value as the file holds it
    /// (NC8's `Rules`). `bypass_dnd` is absent for "Other applications", where it never applies.
    #[must_use]
    pub fn entries(&self, group: &Group) -> HashMap<String, String> {
        let timeout = self
            .timeout_s
            .map_or_else(|| "app".to_owned(), |s| s.to_string());
        let mut entries = HashMap::from([
            ("allowed".to_owned(), self.allowed.to_string()),
            ("popups".to_owned(), self.popups.to_string()),
            ("timeout".to_owned(), timeout),
        ]);
        if *group != Group::Other {
            entries.insert("bypass_dnd".to_owned(), self.bypass_dnd.to_string());
        }
        entries
    }
}

/// The do-not-disturb schedule of NC6.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// `dnd_schedule`.
    pub on: bool,
    /// `dnd_from`, local time.
    pub from: Time,
    /// `dnd_to`, local time; never equal to `from`.
    pub to: Time,
    /// `dnd_days`: a window belongs to the day on which it starts.
    pub days: Days,
}

/// What `notifications.conf` says that the daemon applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Global {
    /// `timeout_low`, seconds.
    pub timeout_low_s: u32,
    /// `timeout_normal`, seconds.
    pub timeout_normal_s: u32,
    /// The schedule.
    pub schedule: Schedule,
    /// `dnd_fullscreen`: whether a fullscreen window turns do not disturb on.
    pub fullscreen: bool,
    /// `dnd_screen_sharing`: whether screen sharing turns do not disturb on.
    pub screen_sharing: bool,
    /// `retention`: how long the history keeps an entry.
    pub retention: Retention,
}

impl Default for Global {
    fn default() -> Global {
        Global::from_lines(&Lines::default(), Path::new(GLOBAL))
    }
}

impl Global {
    /// The settings `lines` give, read from `file`. A `dnd_from` equal to `dnd_to` is bad:
    /// both take their defaults, with one journal line.
    fn from_lines(lines: &Lines, file: &Path) -> Global {
        let values = lines.values(&GLOBAL_KEYS, file);
        let flag = |key| matches!(values.get(key), Some(Value::Bool(true)));
        let secs = |key| match values.get(key) {
            Some(Value::Seconds(Some(s))) => *s,
            _ => TIMEOUT_S,
        };
        let (mut from, mut to) = lines.window();
        if from == to {
            tracing::warn!(file = %file.display(), "dnd_from equals dnd_to: both take their defaults");
            (from, to) = (FROM, TO);
        }
        Global {
            timeout_low_s: secs("timeout_low"),
            timeout_normal_s: secs("timeout_normal"),
            schedule: Schedule {
                on: flag("dnd_schedule"),
                from,
                to,
                days: match values.get("dnd_days") {
                    Some(Value::Days(days)) => *days,
                    _ => Days::ALL,
                },
            },
            fullscreen: flag("dnd_fullscreen"),
            screen_sharing: flag("dnd_screen_sharing"),
            retention: match values.get("retention") {
                Some(Value::Retention(retention)) => *retention,
                _ => Retention::default(),
            },
        }
    }

    /// Reads `notifications.conf` beneath `dir`.
    fn read(dir: &Path) -> Global {
        let path = dir.join(GLOBAL);
        Global::from_lines(&read_lines(&path), &path)
    }

    /// Every key the daemon applies, with its effective value as the file holds it (NC8's
    /// `Settings`).
    #[must_use]
    pub fn entries(&self) -> HashMap<String, String> {
        let time = |time: Time| format!("{:02}:{:02}", time.hour(), time.minute());
        [
            ("timeout_low", self.timeout_low_s.to_string()),
            ("timeout_normal", self.timeout_normal_s.to_string()),
            ("dnd_schedule", self.schedule.on.to_string()),
            ("dnd_from", time(self.schedule.from)),
            ("dnd_to", time(self.schedule.to)),
            ("dnd_days", self.schedule.days.text()),
            ("dnd_fullscreen", self.fullscreen.to_string()),
            ("dnd_screen_sharing", self.screen_sharing.to_string()),
            ("retention", self.retention.text()),
        ]
        .map(|(key, value)| (key.to_owned(), value))
        .into()
    }
}

/// What the daemon decides for one notification from its sender's rule (NC15's decision table).
/// Do not disturb is not decided here: it changes while a notification is held, so
/// [`store::popup_ms_left`] applies it each time it is asked, with `bypass_dnd` from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// `false`: the notification is neither held nor announced, and `Notify` still returns an id.
    pub allowed: bool,
    /// `false`: it is listed, with no popup.
    pub popups: bool,
    /// Its popup shows under do not disturb.
    pub bypass_dnd: bool,
    /// The popup's time; 0 until the user closes it.
    pub timeout_ms: u32,
}

/// The decision for a notification of `urgency` with `expire_timeout`, from a sender whose
/// identity is `proven` or not, under its group's `rule` and the `global` settings.
///
/// `bypass_dnd` applies to a proven sender only, never to "Other applications" (NC4). A critical
/// notification waits for the user whatever the timeouts. A rule's `timeout` in seconds replaces
/// the application's; `app` keeps it, and an application that asks for the server's default
/// (a negative `expire_timeout`) gets `timeout_low` or `timeout_normal` by urgency.
#[must_use]
pub fn decide(
    proven: bool,
    rule: Rule,
    global: &Global,
    urgency: Urgency,
    expire_timeout: i32,
) -> Decision {
    let by_urgency = match urgency {
        Urgency::Low => global.timeout_low_s,
        Urgency::Normal | Urgency::Critical => global.timeout_normal_s,
    };
    let timeout_ms = match (urgency, rule.timeout_s) {
        (Urgency::Critical, _) => 0,
        (_, Some(seconds)) => seconds.saturating_mul(1000),
        (_, None) => store::timeout_ms(expire_timeout, urgency, by_urgency.saturating_mul(1000)),
    };
    Decision {
        allowed: rule.allowed,
        popups: rule.popups,
        bypass_dnd: proven && rule.bypass_dnd,
        timeout_ms,
    }
}

/// The rules in memory: `notifications.conf` read at once, a rule file read when first needed,
/// and each read again by [`Rules::reread`].
#[derive(Debug)]
pub struct Rules {
    /// The configuration directory.
    dir: PathBuf,
    /// The global settings.
    global: Global,
    /// The rule files read so far.
    groups: HashMap<Group, Rule>,
}

impl Rules {
    /// Reads `notifications.conf` beneath `dir`.
    #[must_use]
    pub fn load(dir: PathBuf) -> Rules {
        Rules {
            global: Global::read(&dir),
            dir,
            groups: HashMap::new(),
        }
    }

    /// The global settings.
    #[must_use]
    pub fn global(&self) -> Global {
        self.global
    }

    /// `group`'s rule, read from its file the first time.
    pub fn rule(&mut self, group: &Group) -> Rule {
        if let Some(rule) = self.groups.get(group) {
            return *rule;
        }
        let path = group.path(&self.dir);
        let rule = Rule::from_lines(&read_lines(&path), &path);
        self.groups.insert(group.clone(), rule);
        rule
    }

    /// Reads what `changed` names again and returns the groups whose rule is not the one in
    /// memory before, a group not read before included: so the daemon's own write, already in
    /// memory ([`Rules::set_rule`]), names none when its file event comes.
    pub fn reread(&mut self, changed: &Changed) -> Vec<Group> {
        let groups = match changed {
            Changed::Global => {
                self.global = Global::read(&self.dir);
                return Vec::new();
            }
            Changed::Group(group) => vec![group.clone()],
            Changed::All => {
                self.global = Global::read(&self.dir);
                self.groups.keys().cloned().collect()
            }
        };
        groups
            .into_iter()
            .filter(|group| {
                let before = self.groups.remove(group);
                before != Some(self.rule(group))
            })
            .collect()
    }

    /// [`set_rule`] in this directory; the rule in memory is then the file's.
    ///
    /// # Errors
    ///
    /// [`Refused`]; nothing is written and nothing changes in memory then.
    pub fn set_rule(&mut self, group: &Group, key: &str, value: &str) -> Result<(), Refused> {
        set_rule(&self.dir, group, key, value)?;
        self.groups.remove(group);
        self.rule(group);
        Ok(())
    }

    /// [`set_setting`] in this directory; the settings in memory are then the file's.
    ///
    /// # Errors
    ///
    /// [`Refused`]; nothing is written and nothing changes in memory then.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<(), Refused> {
        set_setting(&self.dir, key, value)?;
        self.global = Global::read(&self.dir);
        Ok(())
    }
}

/// Why [`set_rule`] or [`set_setting`] wrote nothing.
#[derive(Debug)]
pub enum Refused {
    /// A key the file does not hold, or `bypass_dnd` for "Other applications" (NC8).
    Unknown(String),
    /// A key stored but not applied yet (NC8's `NotSupported`).
    NotApplied(String),
    /// A value that does not parse.
    BadValue(String),
    /// The file could not be read whole or written, or would pass [`MAX_BYTES`].
    Io(io::Error),
}

/// Sets `key` to `value` in `group`'s rule file beneath `dir`, validated as the file is read.
/// When every key it knows then holds its default and no other line remains, the file is
/// removed instead.
///
/// # Errors
///
/// [`Refused`]; nothing is written then.
pub fn set_rule(dir: &Path, group: &Group, key: &str, value: &str) -> Result<(), Refused> {
    if *group == Group::Other && key == "bypass_dnd" {
        return Err(Refused::Unknown(
            "bypass_dnd never applies to other applications".into(),
        ));
    }
    write(&group.path(dir), &RULE_KEYS, key, value, true)
}

/// Sets `key` to `value` in `notifications.conf` beneath `dir`, validated as the file is read: a
/// `dnd_from` or `dnd_to` that leaves the two equal in the file is a bad value (NC6), since both
/// would then be read at their defaults.
///
/// # Errors
///
/// [`Refused`]; nothing is written then.
pub fn set_setting(dir: &Path, key: &str, value: &str) -> Result<(), Refused> {
    write(&dir.join(GLOBAL), &GLOBAL_KEYS, key, value, false)
}

/// The one writer: reads `path` whole, sets the line, and replaces the file through a temporary
/// file and a rename, or removes it when `removable` and only defaults remain.
fn write(
    path: &Path,
    keys: &[(&str, Kind)],
    key: &str,
    value: &str,
    removable: bool,
) -> Result<(), Refused> {
    let kind = keys
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, kind)| *kind)
        .ok_or_else(|| Refused::Unknown(format!("no key {key:?}")))?;
    if matches!(kind, Kind::Later(_)) {
        return Err(Refused::NotApplied(format!("{key} is not applied yet")));
    }
    if kind.parse(value).is_none() || value.contains(['\n', '\r']) {
        return Err(Refused::BadValue(format!("{value:?} for {key}")));
    }
    let mut lines = match read_text(path).map_err(Refused::Io)? {
        Some(text) => Lines::parse(&text, path),
        None => Lines::default(),
    };
    lines.set(key, value);
    if matches!(key, "dnd_from" | "dnd_to") {
        let (from, to) = lines.window();
        if from == to {
            return Err(Refused::BadValue(format!(
                "{value:?} for {key}: the window would start when it ends"
            )));
        }
    }
    let defaults_only = lines.0.iter().all(|(line_key, line_value)| {
        keys.iter()
            .any(|(known, kind)| known == line_key && kind.is_default(line_value))
    });
    if removable && defaults_only {
        return match fs::remove_file(path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(Refused::Io(err)),
            _ => Ok(()),
        };
    }
    let text = lines.render();
    if text.len() > MAX_BYTES {
        return Err(Refused::Io(io::Error::other(format!(
            "the file would pass {MAX_BYTES} bytes"
        ))));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(Refused::Io)?;
    }
    athanor_layout::atomic::write_atomically(path, &text).map_err(Refused::Io)
}

/// A file that changed on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    /// `notifications.conf`.
    Global,
    /// A rule file.
    Group(Group),
    /// Events were lost: everything is read again.
    All,
}

/// The inotify watch of the configuration directory and of its `apps/`.
///
/// Landlock grants the directory by the descriptor checked at start (NC3), so a directory made
/// again at the same path is another inode, one the daemon may not read or write. When the
/// directory is removed or moved away, the watch therefore ends with an error, and the daemon
/// with it, for systemd to restart it, make the directory again (`ConfigurationDirectory=`) and
/// grant it anew. `apps/` lies beneath the grant, and is made and watched again in process.
pub struct Watch {
    /// The configuration directory.
    dir: PathBuf,
    /// The inotify instance, read when the runtime finds it readable.
    inotify: AsyncFd<Owned<Inotify>>,
    /// The watch of the directory itself.
    top: WatchDescriptor,
    /// The watch of `apps/`, `None` while it could not be made.
    apps: Option<WatchDescriptor>,
}

/// What each watch reports: a file written, moved in or out, created or removed, and the watched
/// directory itself moved away. Removing it ends its watch with `IN_IGNORED`, which inotify sends
/// whatever the mask.
const WATCH_FLAGS: AddWatchFlags = AddWatchFlags::IN_CLOSE_WRITE
    .union(AddWatchFlags::IN_MOVED_TO)
    .union(AddWatchFlags::IN_MOVED_FROM)
    .union(AddWatchFlags::IN_DELETE)
    .union(AddWatchFlags::IN_CREATE)
    .union(AddWatchFlags::IN_MOVE_SELF);

impl Watch {
    /// Watches `dir` and `dir/apps`, making both when missing ([`Watch::watch_apps`]).
    ///
    /// # Errors
    ///
    /// When inotify cannot be set up, or `dir` cannot be made or watched.
    pub fn new(dir: &Path) -> io::Result<Watch> {
        fs::create_dir_all(dir)?;
        let inotify = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC)?;
        let top = inotify.add_watch(dir, WATCH_FLAGS)?;
        let mut watch = Watch {
            dir: dir.to_path_buf(),
            inotify: fd::register(inotify)?,
            top,
            apps: None,
        };
        watch.watch_apps();
        Ok(watch)
    }

    /// Makes `apps/` when missing and watches it, each failure logged: until it is watched, a
    /// hand edit in it applies once `apps/` is made again or the daemon restarts.
    fn watch_apps(&mut self) {
        let apps = self.dir.join(APPS);
        if let Err(err) = fs::create_dir_all(&apps) {
            tracing::warn!(dir = %apps.display(), error = %err, "cannot make the applications' rules directory");
        }
        self.apps = self
            .inotify
            .get_ref()
            .get()
            .add_watch(&apps, WATCH_FLAGS)
            .inspect_err(|err| {
                tracing::warn!(dir = %apps.display(), error = %err, "cannot watch the applications' rules");
            })
            .ok();
    }

    /// The next files that changed, once inotify reports any. When `apps/` is removed, moved away
    /// or made while unwatched, it is made and watched again, with one journal line, and every
    /// rule is read again ([`Changed::All`]).
    ///
    /// # Errors
    ///
    /// When the inotify descriptor cannot be read, or the directory itself was removed or moved
    /// away: the grant no longer reaches what is at its path, and only a restart grants it again.
    pub async fn changed(&mut self) -> io::Result<Vec<Changed>> {
        loop {
            let mut ready = self.inotify.readable().await?;
            let events = match self.inotify.get_ref().get().read_events() {
                Ok(events) => events,
                Err(nix::errno::Errno::EAGAIN) => {
                    ready.clear_ready();
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            drop(ready);
            let mut again = false;
            let mut changes = Vec::new();
            for event in &events {
                let in_apps = Some(event.wd) == self.apps;
                let name = event.name.as_ref().and_then(|name| name.to_str());
                let gone = AddWatchFlags::IN_IGNORED | AddWatchFlags::IN_MOVE_SELF;
                if event.mask.contains(AddWatchFlags::IN_Q_OVERFLOW) {
                    changes.push(Changed::All);
                } else if event.wd == self.top && event.mask.intersects(gone) {
                    return Err(io::Error::other(format!(
                        "{} was removed or moved away",
                        self.dir.display()
                    )));
                } else if in_apps && event.mask.contains(AddWatchFlags::IN_MOVE_SELF) {
                    // Moved away: the watch follows the old directory. Ending it sends
                    // `IN_IGNORED`, on which `apps/` is watched again.
                    if let Err(err) = self.inotify.get_ref().get().rm_watch(event.wd) {
                        tracing::warn!(error = %err, "cannot end the watch of a moved applications' rules directory");
                        again = true;
                    }
                } else if (in_apps && event.mask.contains(AddWatchFlags::IN_IGNORED))
                    || (event.wd == self.top
                        && self.apps.is_none()
                        && name == Some(APPS)
                        && event.mask.contains(AddWatchFlags::IN_ISDIR)
                        && event
                            .mask
                            .intersects(AddWatchFlags::IN_CREATE | AddWatchFlags::IN_MOVED_TO))
                {
                    // Removed, or made after a watch of it failed.
                    again = true;
                } else if let Some(change) = name.and_then(|name| changed(in_apps, name)) {
                    changes.push(change);
                }
            }
            if again {
                tracing::warn!(dir = %self.dir.display(), "the applications' rules directory changed under its watch: watching it again and reading every rule again");
                self.watch_apps();
                changes.push(Changed::All);
            }
            if !changes.is_empty() {
                return Ok(changes);
            }
        }
    }
}

/// What a change of the file `name` means, in `apps/` or in the directory itself; `None` for any
/// other file, such as the writer's temporary ones.
fn changed(in_apps: bool, name: &str) -> Option<Changed> {
    let stem = name.strip_suffix(".conf")?;
    match (in_apps, name) {
        (true, _) => AppId::parse(stem).map(|id| Changed::Group(Group::App(id))),
        (false, GLOBAL) => Some(Changed::Global),
        (false, OTHER) => Some(Changed::Group(Group::Other)),
        (false, SYSTEM) => Some(Changed::Group(Group::System)),
        (false, _) => None,
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A directory of its own for each test, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!(
                "athanor-shelld-rules-{name}-{}",
                std::process::id()
            ));
            // A leftover of an earlier run: none, or one that goes now.
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).expect("scratch");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn app(id: &str) -> Group {
        Group::parse(id).expect("an application id")
    }

    #[test]
    fn a_write_round_trips_through_a_read() {
        let dir = Scratch::new("round-trip");
        set_rule(&dir.0, &app("org.example.App"), "popups", "false").expect("write");
        set_rule(&dir.0, &app("org.example.App"), "timeout", "30").expect("write");
        set_setting(&dir.0, "dnd_days", "sat,sun").expect("write");
        set_setting(&dir.0, "dnd_from", "23:30").expect("write");
        let mut rules = Rules::load(dir.0.clone());
        assert_eq!(
            rules.rule(&app("org.example.App")),
            Rule {
                popups: false,
                timeout_s: Some(30),
                ..Rule::default()
            }
        );
        let global = rules.global();
        assert!(global.schedule.days.has(Weekday::Sunday));
        assert!(!global.schedule.days.has(Weekday::Monday));
        assert_eq!(global.schedule.from, Time::constant(23, 30, 0, 0));
        assert_eq!(rules.rule(&app("org.example.Other")), Rule::default());
    }

    #[test]
    fn an_unknown_key_is_ignored_and_kept_on_rewrite() {
        let dir = Scratch::new("unknown");
        let path = app("org.example.App").path(&dir.0);
        fs::create_dir_all(path.parent().expect("apps")).expect("apps");
        fs::write(&path, "# mine\nfuture_key=7\nallowed=false\n").expect("write");
        let mut rules = Rules::load(dir.0.clone());
        assert!(!rules.rule(&app("org.example.App")).allowed);
        set_rule(&dir.0, &app("org.example.App"), "allowed", "true").expect("write");
        let text = fs::read_to_string(&path).expect("kept, not removed");
        assert!(text.contains("future_key=7\n"), "{text}");
        assert!(text.contains("allowed=true\n"), "{text}");
    }

    #[test]
    fn a_bad_value_takes_the_default_and_the_other_keys_apply() {
        let lines = Lines::parse(
            "allowed=maybe\npopups=false\ntimeout=0\nbypass_dnd=true\nno equals sign\n",
            Path::new("x.conf"),
        );
        assert_eq!(
            Rule::from_lines(&lines, Path::new("x.conf")),
            Rule {
                allowed: true,
                popups: false,
                bypass_dnd: true,
                timeout_s: None,
            }
        );
        let global = Global::from_lines(
            &Lines::parse(
                "timeout_low=121\ntimeout_normal=9\ndnd_from=7:00\ndnd_to=25:00\ndnd_days=mon,xyz\ndnd_fullscreen=no\n",
                Path::new(GLOBAL),
            ),
            Path::new(GLOBAL),
        );
        assert_eq!(
            global,
            Global {
                timeout_normal_s: 9,
                ..Global::default()
            }
        );
        let equal = Global::from_lines(
            &Lines::parse("dnd_from=08:00\ndnd_to=08:00\n", Path::new(GLOBAL)),
            Path::new(GLOBAL),
        );
        assert_eq!((equal.schedule.from, equal.schedule.to), (FROM, TO));
    }

    /// Equal times written by hand are read as the defaults, but it is the file's lines that a
    /// setting must leave different.
    #[test]
    fn a_time_equal_to_the_other_line_is_refused_and_a_different_one_mends_the_file() {
        let dir = Scratch::new("equal-times");
        let file = dir.0.join(GLOBAL);
        let equal = "dnd_from=08:00\ndnd_to=08:00\n";
        for (key, mended) in [
            ("dnd_from", "dnd_from=07:00\ndnd_to=08:00\n"),
            ("dnd_to", "dnd_from=08:00\ndnd_to=07:00\n"),
        ] {
            fs::write(&file, equal).expect("hand edit");
            assert!(matches!(
                set_setting(&dir.0, key, "08:00"),
                Err(Refused::BadValue(_))
            ));
            assert_eq!(fs::read_to_string(&file).expect("file"), equal, "{key}");
            // Another key is not held back by them.
            set_setting(&dir.0, key, "07:00").expect("a different time");
            assert_eq!(fs::read_to_string(&file).expect("file"), mended, "{key}");
        }
        fs::write(&file, equal).expect("hand edit");
        set_setting(&dir.0, "dnd_schedule", "true").expect("another key");
    }

    #[test]
    fn the_defaults_are_the_specification_s() {
        let global = Global::default();
        assert_eq!((global.timeout_low_s, global.timeout_normal_s), (5, 5));
        assert_eq!(
            global.schedule,
            Schedule {
                on: false,
                from: Time::constant(22, 0, 0, 0),
                to: Time::constant(7, 0, 0, 0),
                days: Days::ALL,
            }
        );
        assert!(global.fullscreen && global.screen_sharing);
        assert_eq!(Rule::default().timeout_s, None);
    }

    #[test]
    fn a_link_or_a_fifo_is_refused_without_blocking() {
        let dir = Scratch::new("not-regular");
        let target = dir.0.join("target.conf");
        fs::write(&target, "popups=false\n").expect("write");
        std::os::unix::fs::symlink(&target, dir.0.join(OTHER)).expect("link");
        nix::unistd::mkfifo(
            &dir.0.join(SYSTEM),
            nix::sys::stat::Mode::from_bits_truncate(0o600),
        )
        .expect("fifo");
        assert!(read_text(&dir.0.join(OTHER)).is_err(), "a link");
        assert!(read_text(&dir.0.join(SYSTEM)).is_err(), "a FIFO, at once");
        assert!(read_text(&target).expect("a regular file").is_some());
        let mut rules = Rules::load(dir.0.clone());
        assert!(
            rules.rule(&Group::Other).popups,
            "the link's rule is not applied"
        );
    }

    #[test]
    fn a_file_past_sixteen_kib_is_ignored_whole_and_never_written() {
        let dir = Scratch::new("large");
        let path = dir.0.join(OTHER);
        let mut text = "popups=false\n".to_owned();
        text.push_str(&"#".repeat(MAX_BYTES));
        fs::write(&path, &text).expect("write");
        let mut rules = Rules::load(dir.0.clone());
        assert_eq!(rules.rule(&Group::Other), Rule::default());
        assert!(matches!(
            set_rule(&dir.0, &Group::Other, "allowed", "false"),
            Err(Refused::Io(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("unchanged"), text);
        // A change that would take the file past the bound is refused, and nothing is written.
        let near = dir.0.join(SYSTEM);
        // 2 + (MAX_BYTES - 10) + 1 bytes: within the bound, which `popups=false\n` then passes.
        let filler = format!("x={}\n", "y".repeat(MAX_BYTES - 10));
        fs::write(&near, &filler).expect("write");
        assert!(matches!(
            set_rule(&dir.0, &Group::System, "popups", "false"),
            Err(Refused::Io(_))
        ));
        assert_eq!(fs::read_to_string(&near).expect("unchanged"), filler);
    }

    #[test]
    fn files_are_written_through_a_rename_and_a_rule_of_defaults_is_removed() {
        let dir = Scratch::new("mode");
        // The unit's UMask=0077 makes the mode 0600: this checks that the writer creates a new
        // file, not one whose mode survives from before, so the umask decides it.
        let old = nix::sys::stat::umask(nix::sys::stat::Mode::from_bits_truncate(0o077));
        let path = app("org.example.App").path(&dir.0);
        fs::create_dir_all(path.parent().expect("apps")).expect("apps");
        fs::write(&path, "popups=true\n").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        let written = set_rule(&dir.0, &app("org.example.App"), "allowed", "false");
        nix::sys::stat::umask(old);
        written.expect("write");
        let mode = fs::metadata(&path).expect("file").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        set_rule(&dir.0, &app("org.example.App"), "allowed", "true").expect("write");
        assert!(!path.exists(), "a file of defaults only is removed");
        set_rule(&dir.0, &app("org.example.App"), "allowed", "true").expect("again");
        let leftovers: Vec<_> = fs::read_dir(dir.0.join(APPS)).expect("apps").collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn the_writer_refuses_what_the_reader_would_not_take() {
        let dir = Scratch::new("refused");
        let refused = |group: &Group, key, value| set_rule(&dir.0, group, key, value);
        assert!(matches!(
            refused(&Group::Other, "bypass_dnd", "true"),
            Err(Refused::Unknown(_))
        ));
        assert!(matches!(
            refused(&Group::System, "nope", "true"),
            Err(Refused::Unknown(_))
        ));
        assert!(matches!(
            refused(&Group::System, "sound", "true"),
            Err(Refused::NotApplied(_))
        ));
        assert!(matches!(
            refused(&Group::System, "allowed", "yes"),
            Err(Refused::BadValue(_))
        ));
        assert!(matches!(
            refused(&Group::System, "timeout", "121"),
            Err(Refused::BadValue(_))
        ));
        assert!(matches!(
            set_setting(&dir.0, "sound", "false"),
            Err(Refused::NotApplied(_))
        ));
        assert!(matches!(
            set_setting(&dir.0, "retention", "2"),
            Err(Refused::BadValue(_))
        ));
        assert!(matches!(
            set_setting(&dir.0, "dnd_days", ""),
            Err(Refused::BadValue(_))
        ));
        assert!(matches!(
            set_setting(&dir.0, "dnd_from", "24:00"),
            Err(Refused::BadValue(_))
        ));
        assert!(
            fs::read_dir(&dir.0).expect("dir").next().is_none(),
            "nothing written"
        );
    }

    #[test]
    fn group_names_map_to_their_files_and_traversal_is_refused() {
        let dir = Path::new("/c");
        assert_eq!(
            Group::parse(":other").map(|g| g.path(dir)),
            Some(PathBuf::from("/c/other.conf"))
        );
        assert_eq!(
            Group::parse(":system").map(|g| g.path(dir)),
            Some(PathBuf::from("/c/system.conf"))
        );
        assert_eq!(
            Group::parse("other").map(|g| g.path(dir)),
            Some(PathBuf::from("/c/apps/other.conf"))
        );
        assert_eq!(
            Group::parse("system").map(|g| g.path(dir)),
            Some(PathBuf::from("/c/apps/system.conf"))
        );
        let long = "a".repeat(app_id::MAX_BYTES + 1);
        for name in ["../x", "a/b", ".x", "", "a\0b", ":x", long.as_str()] {
            assert_eq!(Group::parse(name), None, "{name:?}");
        }
    }

    #[test]
    fn only_the_rule_files_are_changes() {
        assert_eq!(changed(false, GLOBAL), Some(Changed::Global));
        assert_eq!(changed(false, OTHER), Some(Changed::Group(Group::Other)));
        assert_eq!(
            changed(true, "other.conf"),
            Some(Changed::Group(app("other")))
        );
        assert_eq!(
            changed(true, "org.x.App.conf"),
            Some(Changed::Group(app("org.x.App")))
        );
        assert_eq!(changed(true, ".org.x.App.conf.12.0.athanor-tmp"), None);
        assert_eq!(changed(false, "apps"), None);
        assert_eq!(changed(true, "..conf"), None);
    }

    /// NC15's decision table: every combination of a proven identity, `allowed`, `popups`,
    /// `transient`, do not disturb, a critical urgency and `bypass_dnd`, with the popup's time
    /// as the bar would be told it. `transient` changes nothing here: it keeps a notification out
    /// of the history (NC3), which is not built yet.
    #[test]
    fn the_decision_table() {
        use crate::store::{popup_ms_left, tests::content, Notification};
        let global = Global::default();
        for bits in 0u8..128 {
            let bit = |n: u8| bits & (1 << n) != 0;
            let (proven, allowed, popups, transient, dnd, critical, bypass) =
                (bit(0), bit(1), bit(2), bit(3), bit(4), bit(5), bit(6));
            let rule = Rule {
                allowed,
                popups,
                bypass_dnd: bypass,
                timeout_s: None,
            };
            let urgency = if critical {
                Urgency::Critical
            } else {
                Urgency::Normal
            };
            let decision = decide(proven, rule, &global, urgency, -1);
            let case = format!("{bits:07b}");
            assert_eq!(decision.allowed, allowed, "{case}");
            assert_eq!(decision.popups, popups, "{case}");
            assert_eq!(
                decision.bypass_dnd,
                proven && bypass,
                "{case}: bypass needs a proof"
            );
            let mut held = content("x", urgency, decision.timeout_ms);
            held.transient = transient;
            held.popups = decision.popups;
            held.bypass_dnd = decision.bypass_dnd;
            let left = popup_ms_left(
                &Notification {
                    id: 1,
                    arrived_ms: 0,
                    content: held,
                },
                0,
                dnd,
            );
            let expected = match () {
                () if !popups => 0,
                () if critical => u32::MAX,
                () if dnd && !(proven && bypass) => 0,
                () => 5_000,
            };
            assert_eq!(left, expected, "{case}");
        }
    }

    #[test]
    fn timeouts_follow_the_rule_then_the_application_then_the_urgency() {
        let global = Global {
            timeout_low_s: 3,
            timeout_normal_s: 10,
            ..Global::default()
        };
        let app = Rule::default();
        let fixed = Rule {
            timeout_s: Some(30),
            ..Rule::default()
        };
        let ms = |rule, urgency, expire| decide(true, rule, &global, urgency, expire).timeout_ms;
        assert_eq!(ms(app, Urgency::Low, -1), 3_000);
        assert_eq!(ms(app, Urgency::Normal, -1), 10_000);
        assert_eq!(ms(app, Urgency::Normal, 1_200), 1_200);
        assert_eq!(ms(app, Urgency::Normal, 0), 0);
        assert_eq!(ms(fixed, Urgency::Normal, 1_200), 30_000);
        assert_eq!(ms(fixed, Urgency::Low, 0), 30_000);
        assert_eq!(ms(fixed, Urgency::Critical, -1), 0);
    }

    #[test]
    fn days_and_clock_parse_as_the_specification_says() {
        assert_eq!(Days::parse("sun,mon"), Days::parse("mon,sun"));
        assert_eq!(Days::parse("mon,tue,wed,thu,fri,sat,sun"), Some(Days::ALL));
        assert_eq!(Days::parse(""), None);
        assert_eq!(Days::parse("mon,"), None);
        assert_eq!(clock("07:05"), Some(Time::constant(7, 5, 0, 0)));
        for bad in ["7:05", "07:5", "24:00", "12:60", "+1:00", "07:05:00", ""] {
            assert_eq!(clock(bad), None, "{bad}");
        }
        assert_eq!(seconds("120"), Some(120));
        for bad in ["0", "121", "+5", "", "5s"] {
            assert_eq!(seconds(bad), None, "{bad}");
        }
    }
}
