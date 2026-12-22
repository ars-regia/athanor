//! The notification history (doc_notification_center.md NC3): what the daemon has received, on
//! disk, so that it outlives a restart and a reboot. One JSON file of the user's alone, replaced
//! whole. No clock and no D-Bus: the caller passes the times, and drives the writes by
//! [`History::due`].

use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::io::{self, Read};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use athanor_unit::{atomic, text};
use jiff::Timestamp;
use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::icon::{self, Icon};
use crate::identity::Identity;
use crate::notifications::{is_action_key, MAX_ACTIONS};
use crate::rules::{self, Group, Retention};
use crate::store::{Notification, Urgency, Visual};

/// The file, beneath the daemon's state directory.
pub const FILE: &str = "notifications.json";
/// Where a file the daemon cannot read is moved, over any earlier one.
pub const CORRUPT: &str = "notifications.json.corrupt";
/// The most entries kept, whatever the retention; the oldest leave first.
pub const CAPACITY: usize = 500;
/// The largest file read. [`CAPACITY`] entries of the largest content take 6 to 7 MiB.
pub const MAX_BYTES: u64 = 8 * 1024 * 1024;
/// The least time between two writes, the one at stop aside.
pub const WRITE_EVERY: Duration = Duration::from_secs(2);
/// The format of the file; another one is a file this daemon cannot read.
const VERSION: u32 = 1;

/// The file as written.
#[derive(Serialize)]
struct Written<'a> {
    version: u32,
    entries: &'a VecDeque<Entry>,
}

/// The file as read.
#[derive(Deserialize)]
struct Kept {
    version: u32,
    #[serde(deserialize_with = "at_most::<_, _, CAPACITY>")]
    entries: Vec<Entry>,
}

/// A list of at most `MAX` items, refused at the first one past them, before the rest is read: a
/// file below [`MAX_BYTES`] can hold a million empty actions, which take many times its size.
fn at_most<'de, D, T, const MAX: usize>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct AtMost<T, const MAX: usize>(PhantomData<T>);

    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for AtMost<T, MAX> {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "at most {MAX} items")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                if items.len() == MAX {
                    return Err(de::Error::custom(format_args!("more than {MAX} items")));
                }
                items.push(item);
            }
            Ok(items)
        }
    }

    deserializer.deserialize_seq(AtMost::<T, MAX>(PhantomData))
}

/// One notification kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The id `Notify` returned.
    pub id: u32,
    /// The sender's identity (NC4): an application id, `:other` or `:system`.
    pub app: String,
    /// The name the sender declared, which names an unproven one (NC4); absent for the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    /// As the notification held it, cleaned and bounded.
    pub summary: String,
    /// As the notification held it, cleaned and bounded.
    pub body: String,
    /// (key, label).
    #[serde(deserialize_with = "at_most::<_, _, MAX_ACTIONS>")]
    pub actions: Vec<(String, String)>,
    /// The specification's number.
    pub urgency: u8,
    /// When it arrived, or was last replaced, in UTC milliseconds.
    pub time: i64,
    /// Whether the user has read it. Always false until `MarkRead` arrives (#1189).
    pub read: bool,
    /// The sender's unique bus name.
    pub sender: String,
    /// The picture, only when it is an icon name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl Entry {
    /// What is kept of `notification`, received at `now` from `sender`.
    fn new(
        notification: &Notification,
        identity: &Identity,
        sender: &str,
        now: Timestamp,
    ) -> Entry {
        let content = &notification.content;
        Entry {
            id: notification.id,
            app: identity.group().name().to_owned(),
            app_name: (!identity.proven()).then(|| content.app_name.clone()),
            summary: content.summary.clone(),
            body: content.body.clone(),
            actions: content.actions.clone(),
            urgency: content.urgency as u8,
            time: now.as_millisecond(),
            read: false,
            sender: sender.to_owned(),
            icon: match &content.visual {
                Visual::Icon(Icon::Name(name)) => Some(name.clone()),
                Visual::Icon(Icon::File(_)) | Visual::Pixels(_) | Visual::None => None,
            },
        }
    }

    /// The entry as the daemon could have written it, each text cleaned and bounded again; `None`
    /// when its id or its application is none the daemon gives. Any process of the user can write
    /// the file.
    fn checked(self) -> Option<Entry> {
        Group::parse(&self.app).filter(|_| self.id != 0)?;
        let sender = zbus::names::UniqueName::try_from(self.sender.as_str()).is_ok();
        Some(Entry {
            app_name: self
                .app_name
                .map(|name| text::line(&name, text::NAME_CHARS)),
            summary: text::line(&self.summary, text::SUMMARY_CHARS),
            body: text::lines(&self.body, text::BODY_CHARS),
            actions: self
                .actions
                .into_iter()
                .filter(|(key, _)| is_action_key(key))
                .map(|(key, label)| (key, text::line(&label, text::NAME_CHARS)))
                .collect(),
            urgency: Urgency::from_hint(Some(self.urgency)) as u8,
            sender: if sender { self.sender } else { String::new() },
            icon: self
                .icon
                .filter(|name| matches!(icon::parse(name), Some(Icon::Name(_)))),
            ..self
        })
    }
}

/// The history in memory, and what its file still lacks.
#[derive(Debug)]
pub struct History {
    dir: PathBuf,
    /// Oldest first.
    entries: VecDeque<Entry>,
    /// The file does not hold `entries`.
    unsaved: bool,
    /// A change since the last write, failed ones included: a failed write is made again with the
    /// next change, not by itself.
    changed: bool,
    /// The last write, failed ones included.
    written: Option<Instant>,
    /// The last write failed, which is in the journal once.
    failing: bool,
}

impl History {
    /// The history kept beneath `dir`, without what `retention` no longer keeps at `now`. A file
    /// that is a link, not a regular file, larger than [`MAX_BYTES`], unparsable, of another
    /// version or of more entries or actions than the daemon keeps is moved to [`CORRUPT`], with
    /// one journal line at warning, and the history starts empty.
    #[must_use]
    pub fn load(dir: PathBuf, now: Timestamp, retention: Retention) -> History {
        let entries = read(&dir.join(FILE)).unwrap_or_else(|err| {
            // nosemgrep: state-write-outside-atomic (moves aside a file that cannot be read; no state is written)
            match std::fs::rename(dir.join(FILE), dir.join(CORRUPT)) {
                Ok(()) => {
                    tracing::warn!(dir = %dir.display(), error = %err, "the notification history cannot be read: moved to {CORRUPT}, and it starts empty");
                }
                Err(moved) => {
                    tracing::warn!(dir = %dir.display(), error = %err, %moved, "the notification history cannot be read nor moved to {CORRUPT}, and it starts empty");
                }
            }
            VecDeque::new()
        });
        let mut history = History {
            dir,
            entries,
            unsaved: false,
            changed: false,
            written: None,
            failing: false,
        };
        history.prune(now, retention);
        history
    }

    /// Removes the temporary files that writers killed before their rename left beside the file:
    /// they hold notifications outside any retention. Only the daemon that owns the names calls
    /// it, before its first write, so none of them is in use.
    pub fn remove_leftovers(&self) {
        let failed = |err: io::Error| {
            tracing::warn!(dir = %self.dir.display(), error = %err, "cannot remove a temporary file of the notification history");
        };
        let files = match std::fs::read_dir(&self.dir) {
            Ok(files) => files,
            // Made at the first write.
            Err(err) if err.kind() == io::ErrorKind::NotFound => return,
            Err(err) => return failed(err),
        };
        for file in files {
            let removed = file.and_then(|file| {
                // Neither the type nor the removal follows a link.
                if file.file_name().to_str().is_some_and(is_leftover) && file.file_type()?.is_file()
                {
                    std::fs::remove_file(file.path())?;
                }
                Ok(())
            });
            if let Err(err) = removed {
                failed(err);
            }
        }
    }

    /// The highest id kept, 0 for none: new ids continue above it.
    #[must_use]
    pub fn last_id(&self) -> u32 {
        self.entries.iter().map(|entry| entry.id).max().unwrap_or(0)
    }

    /// Whether an entry has `id`, which a new notification would otherwise replace.
    #[must_use]
    pub fn holds(&self, id: u32) -> bool {
        self.entries.iter().any(|entry| entry.id == id)
    }

    /// The entries, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    /// Keeps `notification`, in place of the one with its id, which it replaces. A transient one
    /// is never kept, and what it replaces is no longer.
    pub fn add(
        &mut self,
        notification: &Notification,
        identity: &Identity,
        sender: &str,
        now: Timestamp,
        retention: Retention,
    ) {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != notification.id);
        if !notification.content.transient {
            self.entries
                .push_back(Entry::new(notification, identity, sender, now));
        } else if self.entries.len() == before {
            return;
        }
        self.touch();
        self.prune(now, retention);
    }

    /// Drops what `retention` no longer keeps at `now`, and the oldest past [`CAPACITY`]. An entry
    /// from the future, after the clock went back, is kept.
    pub fn prune(&mut self, now: Timestamp, retention: Retention) {
        let before = self.entries.len();
        if let Some(kept) = retention.milliseconds() {
            let oldest = now.as_millisecond().saturating_sub(kept);
            self.entries.retain(|entry| entry.time > oldest);
        }
        let excess = self.entries.len().saturating_sub(CAPACITY);
        self.entries.drain(..excess);
        if self.entries.len() != before {
            self.touch();
        }
    }

    /// `entries` changed.
    fn touch(&mut self) {
        self.unsaved = true;
        self.changed = true;
    }

    /// When the next write is due, never sooner than [`WRITE_EVERY`] after the last; `None` when
    /// nothing changed since.
    #[must_use]
    pub fn due(&self, now: Instant) -> Option<Instant> {
        self.changed.then(|| {
            self.written
                .and_then(|written| written.checked_add(WRITE_EVERY))
                .map_or(now, |next| next.max(now))
        })
    }

    /// Writes the file now if it lacks anything. A failure keeps the history in memory for the
    /// next change to write, with one journal line until a write succeeds.
    ///
    /// shortcut: written and synced on the daemon's one thread, which answers nothing meanwhile;
    /// a blocking task, with the write at stop waiting for it, if that is ever seen to delay a
    /// popup.
    pub fn save(&mut self, now: Instant) {
        if !self.unsaved {
            return;
        }
        self.changed = false;
        self.written = Some(now);
        match self.write() {
            Ok(()) => {
                self.unsaved = false;
                self.failing = false;
            }
            Err(err) => {
                if !self.failing {
                    tracing::warn!(dir = %self.dir.display(), error = %err, "cannot write the notification history: it stays in memory until a write succeeds");
                }
                self.failing = true;
            }
        }
    }

    /// Replaces the file, of mode 0600.
    fn write(&self) -> io::Result<()> {
        let text = serde_json::to_string(&Written {
            version: VERSION,
            entries: &self.entries,
        })?;
        atomic::write_atomically_mode(&self.dir.join(FILE), &text, 0o600)
    }
}

/// Whether `name` is that of a temporary file of [`FILE`], as `athanor_unit::atomic` names them:
/// `.notifications.json.<pid>.<n>.athanor-tmp`.
fn is_leftover(name: &str) -> bool {
    let number = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix('.')
        .and_then(|name| name.strip_prefix(FILE))
        .and_then(|name| name.strip_prefix('.'))
        .and_then(|name| name.strip_suffix(".athanor-tmp"))
        .and_then(|name| name.split_once('.'))
        .is_some_and(|(pid, n)| number(pid) && number(n))
}

/// The entries of `path`, each checked, an id kept once; none when it does not exist.
///
/// # Errors
///
/// When it is a link, not a regular file, larger than [`MAX_BYTES`], unparsable, of a version
/// other than [`VERSION`], or of more than [`CAPACITY`] entries or [`MAX_ACTIONS`] actions in one.
fn read(path: &Path) -> io::Result<VecDeque<Entry>> {
    let Some(file) = rules::open_regular(path)? else {
        return Ok(VecDeque::new());
    };
    let mut bytes = Vec::new();
    file.take(MAX_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_BYTES) {
        return Err(io::Error::other(format!("past {MAX_BYTES} bytes")));
    }
    let kept: Kept = serde_json::from_slice(&bytes)?;
    if kept.version != VERSION {
        return Err(io::Error::other(format!(
            "version {}, not {VERSION}",
            kept.version
        )));
    }
    let mut seen = HashSet::new();
    Ok(kept
        .entries
        .into_iter()
        .filter_map(Entry::checked)
        .filter(|entry| seen.insert(entry.id))
        .collect())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;
    use crate::image::Image;
    use crate::rules::AppId;
    use crate::store::Content;

    const DAY: i64 = 24 * 3600 * 1000;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!(
                "athanor-shelld-history-{name}-{}",
                std::process::id()
            ));
            // A directory a crashed run left; none is the ordinary case.
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(&dir).expect("scratch");
            Scratch(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join(FILE)
        }

        fn load(&self, now: i64) -> History {
            History::load(self.0.clone(), at(now), Retention::default())
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // Teardown: a directory already gone is fine.
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn at(ms: i64) -> Timestamp {
        Timestamp::from_millisecond(ms).expect("time")
    }

    fn notification(id: u32, summary: &str) -> Notification {
        Notification {
            id,
            arrived_ms: 0,
            content: Content {
                app_name: "Foo".into(),
                summary: summary.into(),
                body: "a\nb".into(),
                actions: vec![("default".into(), "Open".into())],
                urgency: Urgency::Normal,
                transient: false,
                resident: false,
                desktop_entry: None,
                visual: Visual::None,
                timeout_ms: 0,
                popups: true,
                bypass_dnd: false,
            },
        }
    }

    fn add(history: &mut History, id: u32, now: i64) {
        add_all(history, &notification(id, "s"), now);
    }

    fn add_all(history: &mut History, notification: &Notification, now: i64) {
        history.add(
            notification,
            &Identity::Unproven,
            ":1.7",
            at(now),
            Retention::default(),
        );
    }

    fn ids(history: &History) -> Vec<u32> {
        history.iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn the_file_is_the_user_s_alone_and_says_what_nc3_lists() {
        let dir = Scratch::new("format");
        let mut history = dir.load(1000);
        let app = Identity::App(AppId::parse("org.example.App").expect("id"));
        let mut named = notification(4, "Hello");
        named.content.visual = Visual::Icon(Icon::Name("mail-unread".into()));
        history.add(&named, &app, ":1.42", at(1000), Retention::default());
        add_all(&mut history, &notification(5, "Other"), 2000);
        history.save(Instant::now());
        assert_eq!(
            fs::read_to_string(dir.file()).expect("file"),
            concat!(
                r#"{"version":1,"entries":["#,
                r#"{"id":4,"app":"org.example.App","summary":"Hello","body":"a\nb","actions":[["default","Open"]],"urgency":1,"time":1000,"read":false,"sender":":1.42","icon":"mail-unread"},"#,
                r#"{"id":5,"app":":other","app_name":"Foo","summary":"Other","body":"a\nb","actions":[["default","Open"]],"urgency":1,"time":2000,"read":false,"sender":":1.7"}"#,
                "]}"
            )
        );
        let mode = fs::metadata(dir.file()).expect("stat").permissions().mode();
        assert_eq!(mode & 0o7777, 0o600);
        let names: Vec<_> = fs::read_dir(&dir.0).expect("dir").collect();
        assert_eq!(names.len(), 1, "no temporary file is left");
        let again = dir.load(2000);
        assert_eq!(again.entries, history.entries);
        assert_eq!(again.last_id(), 5);
        assert_eq!(again.due(Instant::now()), None, "nothing to write");
    }

    #[test]
    fn pictures_and_transient_notifications_are_never_kept() {
        let dir = Scratch::new("never");
        let mut history = dir.load(0);
        let mut pixels = notification(1, "pixels");
        pixels.content.visual = Visual::Pixels(Image {
            width: 1,
            height: 1,
            rgba: vec![9; 4],
        });
        let mut file = notification(2, "file");
        file.content.visual = Visual::Icon(Icon::File("/home/user/secret.png".into()));
        add_all(&mut history, &pixels, 1);
        add_all(&mut history, &file, 1);
        let mut passing = notification(3, "passing");
        passing.content.transient = true;
        history.save(Instant::now());
        add_all(&mut history, &passing, 1);
        assert!(!history.unsaved, "a transient one changes nothing");
        assert_eq!(ids(&history), [1, 2]);
        assert!(history.iter().all(|entry| entry.icon.is_none()));
        let text = fs::read_to_string(dir.file()).expect("file");
        assert!(!text.contains("secret") && !text.contains("9,9"), "{text}");
        // One that replaces a kept notification by a transient one takes it away.
        passing.id = 1;
        add_all(&mut history, &passing, 1);
        assert_eq!(ids(&history), [2]);
    }

    #[test]
    fn a_replaced_notification_is_kept_once_as_the_newest() {
        let dir = Scratch::new("replaced");
        let mut history = dir.load(0);
        add(&mut history, 1, 1);
        add(&mut history, 2, 2);
        add_all(&mut history, &notification(1, "again"), 3);
        assert_eq!(ids(&history), [2, 1]);
        assert_eq!(
            history.iter().last().map(|entry| entry.summary.as_str()),
            Some("again")
        );
    }

    #[test]
    fn age_and_number_are_bounded_as_the_retention_says() {
        let dir = Scratch::new("retention");
        for (value, kept) in [("1", 1), ("7", 7), ("30", 30)] {
            let retention = Retention::parse(value).expect("retention");
            let mut history = dir.load(0);
            add(&mut history, 1, 0);
            add(&mut history, 2, 1);
            history.prune(at(kept * DAY - 1), retention);
            assert_eq!(ids(&history), [1, 2], "{value}");
            history.prune(at(kept * DAY), retention);
            assert_eq!(ids(&history), [2], "{value}");
        }
        let cleared = Retention::parse("cleared").expect("retention");
        let mut history = dir.load(0);
        for id in 1..=501 {
            history.add(
                &notification(id, "s"),
                &Identity::System,
                ":1.7",
                at(0),
                cleared,
            );
        }
        history.prune(at(4000 * DAY), cleared);
        assert_eq!(history.entries.len(), CAPACITY);
        assert_eq!(ids(&history).first(), Some(&2), "the oldest left");
        // The default is seven days, at start too.
        history.save(Instant::now());
        assert_eq!(dir.load(7 * DAY - 1).entries.len(), CAPACITY);
        let pruned = dir.load(7 * DAY);
        assert_eq!(pruned.entries.len(), 0);
        assert!(pruned.due(Instant::now()).is_some(), "and the file follows");
    }

    #[test]
    fn writes_are_two_seconds_apart_and_only_after_a_change() {
        let dir = Scratch::new("coalesced");
        let mut history = dir.load(0);
        let start = Instant::now();
        assert_eq!(history.due(start), None);
        add(&mut history, 1, 0);
        assert_eq!(history.due(start), Some(start), "the first at once");
        history.save(start);
        assert_eq!(history.due(start), None);
        add(&mut history, 2, 0);
        let soon = start + Duration::from_millis(300);
        assert_eq!(history.due(soon), Some(start + WRITE_EVERY));
        add(&mut history, 3, 0);
        assert_eq!(history.due(soon), Some(start + WRITE_EVERY), "one for both");
        let late = start + Duration::from_secs(60);
        assert_eq!(history.due(late), Some(late));
        history.save(late);
        assert_eq!(ids(&dir.load(0)), [1, 2, 3]);
    }

    #[test]
    fn a_failed_write_is_kept_in_memory_and_made_again() {
        let dir = Scratch::new("failed");
        let mut history = dir.load(0);
        fs::create_dir(dir.file()).expect("a directory in the file's place");
        add(&mut history, 1, 0);
        let now = Instant::now();
        history.save(now);
        assert!(history.failing && history.unsaved);
        assert_eq!(history.due(now), None, "with the next change, not alone");
        fs::remove_dir(dir.file()).expect("remove");
        add(&mut history, 2, 0);
        assert!(history.due(now).is_some());
        history.save(now + WRITE_EVERY);
        assert!(!history.failing && !history.unsaved);
        assert_eq!(ids(&dir.load(0)), [1, 2]);
        // At stop, with no change since the failure.
        fs::remove_file(dir.file()).expect("remove");
        fs::create_dir(dir.file()).expect("directory");
        add(&mut history, 3, 0);
        history.save(now);
        fs::remove_dir(dir.file()).expect("remove");
        history.save(now);
        assert_eq!(ids(&dir.load(0)), [1, 2, 3]);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_moved_away_and_the_history_starts_empty() {
        let good = r#"{"version":1,"entries":[]}"#;
        let deep = format!(r#"{{"version":1,"entries":{}"#, "[".repeat(100_000));
        for (name, text) in [
            ("empty", String::new()),
            ("cut", good[..good.len() - 1].to_owned()),
            ("other-version", good.replace('1', "2")),
            ("no-version", r#"{"entries":[]}"#.to_owned()),
            (
                "wrong-type",
                r#"{"version":1,"entries":[{"id":-1}]}"#.to_owned(),
            ),
            ("deep", deep),
        ] {
            let dir = Scratch::new(name);
            fs::write(dir.0.join(CORRUPT), "earlier").expect("earlier");
            fs::write(dir.file(), &text).expect("write");
            let mut history = dir.load(0);
            assert_eq!(history.entries.len(), 0, "{name}");
            assert!(!dir.file().exists(), "{name}");
            let moved = fs::read_to_string(dir.0.join(CORRUPT)).expect("corrupt");
            assert_eq!(moved, text, "{name}: in place of the earlier one");
            add(&mut history, 1, 0);
            history.save(Instant::now());
            assert_eq!(ids(&dir.load(0)), [1], "{name}");
        }
    }

    #[test]
    fn a_file_past_the_read_bound_is_moved_away_and_one_at_it_is_read() {
        let good = r#"{"version":1,"entries":[]}"#;
        let bound = usize::try_from(MAX_BYTES).expect("bound");
        for (name, len, moved) in [("at", bound, false), ("past", bound + 1, true)] {
            let dir = Scratch::new(name);
            fs::write(dir.file(), good.to_owned() + &" ".repeat(len - good.len())).expect("write");
            dir.load(0);
            assert_eq!(dir.0.join(CORRUPT).exists(), moved, "{name}");
        }
    }

    #[test]
    fn entries_and_actions_past_what_the_daemon_keeps_are_refused_as_a_whole() {
        for (entries, actions, moved) in [
            (CAPACITY, MAX_ACTIONS, false),
            (CAPACITY + 1, 0, true),
            (1, MAX_ACTIONS + 1, true),
        ] {
            let dir = Scratch::new(&format!("bound-{entries}-{actions}"));
            let actions = vec![r#"["k","l"]"#; actions].join(",");
            let entries: Vec<_> = (1..=entries)
                .map(|id| format!(r#"{{"id":{id},"app":":other","summary":"","body":"","actions":[{actions}],"urgency":1,"time":0,"read":false,"sender":""}}"#))
                .collect();
            let text = format!(r#"{{"version":1,"entries":[{}]}}"#, entries.join(","));
            fs::write(dir.file(), text).expect("write");
            let history = dir.load(0);
            assert_eq!(dir.0.join(CORRUPT).exists(), moved, "{}", entries.len());
            assert_eq!(history.entries.len(), if moved { 0 } else { entries.len() });
        }
    }

    #[test]
    fn a_link_is_never_followed_nor_its_target_written() {
        let dir = Scratch::new("link");
        let target = dir.0.join("target");
        let kept = r#"{"version":1,"entries":[]}"#;
        fs::write(&target, kept).expect("target");
        symlink(&target, dir.file()).expect("link");
        let mut history = dir.load(0);
        assert!(dir.0.join(CORRUPT).is_symlink(), "the link itself is moved");
        add(&mut history, 1, 0);
        history.save(Instant::now());
        assert!(!dir.file().is_symlink());
        assert_eq!(fs::read_to_string(&target).expect("target"), kept);
        // A pipe, which would hold a reader for ever, and a directory.
        fs::remove_file(dir.file()).expect("remove");
        nix::unistd::mkfifo(&dir.file(), nix::sys::stat::Mode::S_IRWXU).expect("pipe");
        assert_eq!(dir.load(0).entries.len(), 0);
        assert!(!dir.file().exists());
    }

    #[test]
    fn only_the_history_s_own_leftovers_are_removed() {
        let dir = Scratch::new("leftovers");
        let history = dir.load(0);
        let ours = [
            ".notifications.json.1.0.athanor-tmp",
            ".notifications.json.4194304.77.athanor-tmp",
        ];
        let others = [
            ".do-not-disturb.1.2.athanor-tmp",
            ".notifications.json.1.athanor-tmp",
            ".notifications.json.1..athanor-tmp",
            ".notifications.json.1.x.athanor-tmp",
            ".notifications.json.1.2.3.athanor-tmp",
            ".notifications.json.1.2.athanor-tmp.bak",
            ".notifications.json.corrupt.1.2.athanor-tmp",
            "notifications.json.1.2.athanor-tmp",
            FILE,
            CORRUPT,
        ];
        for name in ours.iter().chain(&others) {
            fs::write(dir.0.join(name), "text").expect("write");
        }
        let link = dir.0.join(".notifications.json.8.8.athanor-tmp");
        symlink(dir.0.join(CORRUPT), &link).expect("link");
        let directory = dir.0.join(".notifications.json.9.9.athanor-tmp");
        fs::create_dir(&directory).expect("directory");
        history.remove_leftovers();
        for name in ours {
            assert!(!dir.0.join(name).exists(), "{name}");
        }
        for name in others {
            assert!(dir.0.join(name).exists(), "{name}");
        }
        assert!(link.is_symlink() && directory.is_dir());
        // A state directory not made yet.
        fs::remove_dir_all(&dir.0).expect("remove");
        history.remove_leftovers();
    }

    #[test]
    fn what_the_file_holds_is_bounded_again_and_no_number_overflows() {
        let dir = Scratch::new("hostile");
        let entry = |id: &str, app: &str, time: &str| {
            format!(
                r#"{{"id":{id},"app":"{app}","app_name":"n\u0007{long}","summary":"{long}\nx","body":"{long}","actions":[["",""],{actions}["k","{long}"]],"urgency":200,"time":{time},"read":true,"sender":"x","icon":"/etc/passwd"}}"#,
                long = "y".repeat(5000),
                actions = r#"["a","b"],"#.repeat(MAX_ACTIONS - 2),
            )
        };
        let max = i64::MAX.to_string();
        let min = i64::MIN.to_string();
        let entries = [
            entry("4294967295", ":other", &max),
            entry("4294967295", ":other", &max),
            entry("0", ":other", &max),
            entry("5", "../../evil", &max),
            entry("6", ":other", &min),
        ];
        fs::write(
            dir.file(),
            format!(r#"{{"version":1,"entries":[{}]}}"#, entries.join(",")),
        )
        .expect("write");
        let mut history = dir.load(0);
        assert_eq!(ids(&history), [u32::MAX]);
        let kept = history.iter().next().expect("entry");
        assert_eq!(kept.summary.chars().count(), text::SUMMARY_CHARS);
        assert_eq!(kept.body.chars().count(), text::BODY_CHARS);
        assert_eq!(kept.actions.len(), MAX_ACTIONS - 1, "without the empty key");
        let label = kept.actions.last().map(|(_, label)| label.chars().count());
        assert_eq!(label, Some(text::NAME_CHARS));
        assert_eq!(kept.urgency, Urgency::Normal as u8);
        assert_eq!((kept.sender.as_str(), &kept.icon), ("", &None));
        let name = kept.app_name.as_deref().expect("name");
        assert!(name.chars().count() <= text::NAME_CHARS && !name.contains('\u{7}'));
        history.prune(Timestamp::MIN, Retention::default());
        history.prune(Timestamp::MAX, Retention::default());
        // The ids given after it: past the last one, none held is given again.
        let mut store = crate::store::Store::continuing(history.last_id());
        assert_eq!(store.give_id(|id| history.holds(id)), 1);
    }

    #[test]
    fn the_fullest_history_is_read_back() {
        let dir = Scratch::new("fullest");
        let mut history = dir.load(0);
        // Four bytes a character, which is more than one that JSON escapes; the longest sender the
        // bus allows, and an unproven one, whose declared name is kept too.
        let sample = "\u{1f600}";
        let sender = format!(":1.{}", "7".repeat(252));
        for id in u32::MAX - 499..=u32::MAX {
            let mut full = notification(id, &sample.repeat(text::SUMMARY_CHARS));
            full.content.body = sample.repeat(text::BODY_CHARS);
            full.content.app_name = sample.repeat(text::NAME_CHARS);
            full.content.visual = Visual::Icon(Icon::Name("i".repeat(128)));
            full.content.actions = vec![
                (
                    "\"".repeat(crate::notifications::ACTION_KEY_BYTES),
                    sample.repeat(text::NAME_CHARS)
                );
                MAX_ACTIONS
            ];
            history.add(
                &full,
                &Identity::Unproven,
                &sender,
                at(0),
                Retention::default(),
            );
        }
        history.save(Instant::now());
        let len = fs::metadata(dir.file()).expect("stat").len();
        assert!(len < MAX_BYTES, "{len} bytes");
        println!("the fullest history: {len} bytes");
        let again = dir.load(0);
        assert_eq!(again.entries.len(), CAPACITY);
        assert!(again.entries == history.entries, "not what was written");
    }
}
